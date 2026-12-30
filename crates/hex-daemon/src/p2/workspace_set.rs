use super::{directory, shield};
use crate::{Error, Result, auth::workspace, search::check_path_allowed};
use hex_core::{CheckedRoot, PrivacyShield, RootAccess, RootFingerprint, WorkspaceSetSpec, sha256};
use hex_protocol::WorkspaceScopeId;
use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
pub struct Grant {
    alias: String,
    scope_id: String,
    generation: String,
    dev_ino: (u64, u64),
    read_only: bool,
}
impl Grant {
    /// Pin only a directory previously authorized by the native picker.
    pub fn pin(
        db: &Connection,
        scope: &WorkspaceScopeId,
        path: &Path,
        alias: &str,
        read_only: bool,
    ) -> Result<Self> {
        let meta = directory(path)?.metadata()?;
        let generation = workspace::generation(db, scope)?;
        if !workspace::selected(
            db,
            scope,
            &generation,
            &workspace::directory_fingerprint(path, &meta)?,
        )? {
            return Err(Error::Denied);
        }
        Ok(Self {
            alias: alias.into(),
            scope_id: scope.as_str().into(),
            generation,
            dev_ino: (meta.dev(), meta.ino()),
            read_only,
        })
    }

    fn open(&self, db: &Connection) -> Result<Root> {
        let scope = WorkspaceScopeId::new(&self.scope_id);
        for r in workspace::persisted_roots(db, &scope)? {
            if r.generation != self.generation {
                continue;
            }
            let Ok(fd) = directory(&r.canonical_path) else {
                continue;
            };
            let m = fd.metadata()?;
            if (m.dev(), m.ino()) == self.dev_ino
                && workspace::directory_fingerprint(&r.canonical_path, &m)? == r.directory
            {
                return Ok(Root {
                    shield: shield(&fd)?,
                    fd,
                    path: r.canonical_path,
                });
            }
        }
        Err(Error::Stale)
    }

    fn checked<'a>(&'a self, r: &'a Root) -> Result<CheckedRoot<'a>> {
        let digest = sha256(self.generation.as_bytes());
        let generation = u64::from_be_bytes(
            digest.as_bytes()[..8]
                .try_into()
                .map_err(|_| Error::Invalid)?,
        );
        Ok(CheckedRoot {
            alias: &self.alias,
            path: r.path.to_str().ok_or(Error::Invalid)?,
            fingerprint: RootFingerprint {
                scope_id: hex_core::WorkspaceScopeId::from_digest(sha256(self.scope_id.as_bytes())),
                generation,
                dev_ino: self.dev_ino,
            },
            read_only: self.read_only,
            shield: &r.shield,
        })
    }
}
struct Root {
    fd: File,
    path: PathBuf,
    shield: PrivacyShield,
}
pub struct WorkspaceSet {
    primary: Grant,
    linked: Vec<Grant>,
}
pub struct NativeRoots {
    pub add_dir_args: Vec<String>,
    pub read_only: Vec<PathBuf>,
    pub writable: Vec<PathBuf>,
}

pub(crate) fn bindings_for_checkout(
    db: &Connection,
    primary_scope: &WorkspaceScopeId,
    root: &Path,
) -> Result<Vec<hex_agent::live::LinkedNativeRoot>> {
    // Sibling checkouts share a scope, but each grant pins one directory and generation.
    let primary = Grant::pin(db, primary_scope, root, "primary", false)?;
    let (dev, ino) = primary.dev_ino;
    let mut query = db.prepare(
        "SELECT set_id FROM workspace_sets
         WHERE primary_scope_id=?1 AND primary_generation=?2 AND primary_dev_ino=?3 LIMIT 2",
    )?;
    let ids = query
        .query_map(
            params![primary.scope_id, primary.generation, format!("{dev}:{ino}")],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match ids.as_slice() {
        [] => Ok(vec![]),
        [id] => WorkspaceSet::load(db, id)?.bindings(db, root),
        _ => Err(Error::Denied),
    }
}

impl WorkspaceSet {
    pub fn create(
        db: &Connection,
        id: &str,
        name: &str,
        mut primary: Grant,
        linked: Vec<Grant>,
        now: u64,
    ) -> Result<Self> {
        if linked.len() > 8 || primary.read_only {
            return Err(Error::Invalid);
        }
        primary.alias = "primary".into();
        let set = Self { primary, linked };
        set.native_roots(db, false)?;
        let p = &set.primary;
        db.execute(
            "INSERT INTO workspace_sets VALUES(?,?,?,?,?,?,?,?)",
            params![
                id,
                name,
                p.scope_id,
                p.generation,
                format!("{}:{}", p.dev_ino.0, p.dev_ino.1),
                serde_json::to_string(&set.linked).map_err(|_| Error::Invalid)?,
                super::sql_int(now)?,
                super::sql_int(now)?
            ],
        )?;
        Ok(set)
    }

    pub fn load(db: &Connection, id: &str) -> Result<Self> {
        let (scope_id, generation, pair, json): (String, String, String, String) = db.query_row(
            "SELECT primary_scope_id,primary_generation,primary_dev_ino,linked_roots_json
             FROM workspace_sets WHERE set_id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let (d, i) = pair.split_once(':').ok_or(Error::Invalid)?;
        let dev_ino = (
            d.parse().map_err(|_| Error::Invalid)?,
            i.parse().map_err(|_| Error::Invalid)?,
        );
        let primary = Grant {
            alias: "primary".into(),
            scope_id,
            generation,
            dev_ino,
            read_only: false,
        };
        let set = Self {
            primary,
            linked: serde_json::from_str(&json).map_err(|_| Error::Invalid)?,
        };
        set.native_roots(db, false)?;
        Ok(set)
    }

    pub fn native_roots(&self, db: &Connection, plan_only: bool) -> Result<NativeRoots> {
        self.native_roots_for(db, plan_only, hex_agent::live::NativeProtocol::ClaudeStream)
    }

    pub fn native_roots_for(
        &self,
        db: &Connection,
        plan_only: bool,
        protocol: hex_agent::live::NativeProtocol,
    ) -> Result<NativeRoots> {
        let p = self.primary.open(db)?;
        let roots = self
            .linked
            .iter()
            .map(|g| g.open(db))
            .collect::<Result<Vec<_>>>()?;
        let linked = self
            .linked
            .iter()
            .zip(&roots)
            .map(|(g, r)| g.checked(r))
            .collect::<Result<Vec<_>>>()?;
        WorkspaceSetSpec::new(self.primary.checked(&p)?, linked).ok_or(Error::Denied)?;
        let mut launch = NativeRoots {
            add_dir_args: vec![],
            read_only: vec![],
            writable: vec![],
        };
        for (grant, root) in self.linked.iter().zip(roots) {
            launch.add_dir_args.extend([
                protocol.directory_flag().into(),
                root.path.to_str().ok_or(Error::Invalid)?.into(),
            ]);
            if plan_only || grant.read_only {
                launch.read_only.push(root.path)
            } else {
                launch.writable.push(root.path)
            }
        }
        Ok(launch)
    }

    pub(crate) fn links(&self) -> impl Iterator<Item = (&str, &str, bool)> {
        self.linked
            .iter()
            .map(|g| (g.alias.as_str(), g.scope_id.as_str(), g.read_only))
    }
    pub(crate) fn bindings(
        &self,
        db: &Connection,
        primary: &Path,
    ) -> Result<Vec<hex_agent::live::LinkedNativeRoot>> {
        if self.primary.open(db)?.path != primary {
            return Err(Error::Stale);
        }
        self.linked
            .iter()
            .map(|g| {
                let r = g.open(db)?;
                if !matches!(
                    r.shield.state(),
                    hex_core::HexignoreState::Absent
                        | hex_core::HexignoreState::Active { rule_count: 0 }
                ) {
                    return Err(Error::Denied);
                }
                Ok(hex_agent::live::LinkedNativeRoot {
                    alias: g.alias.clone(),
                    root: r.path,
                    identity: g.dev_ino,
                    read_only: g.read_only,
                })
            })
            .collect()
    }
    pub fn resolve(&self, db: &Connection, uri: &str, access: RootAccess) -> Result<PathBuf> {
        let (alias, _) = uri.split_once("://").ok_or(Error::Invalid)?;
        let grant = std::iter::once(&self.primary)
            .chain(&self.linked)
            .find(|g| g.alias == alias)
            .ok_or(Error::Denied)?;
        let root = grant.open(db)?;
        let spec = WorkspaceSetSpec::new(grant.checked(&root)?, vec![]).ok_or(Error::Denied)?;
        let path = spec
            .resolve(uri, Some(spec.primary().fingerprint), access)
            .ok_or(Error::Denied)?
            .relative;
        let is_dir = matches!(
            access,
            RootAccess::ReadDirectory | RootAccess::WriteDirectory
        );
        if !check_path_allowed(&root.shield, path, is_dir) {
            return Err(Error::Denied);
        }
        let mut parts = path.split('/').peekable();
        let mut dir = root.fd;
        while let Some(name) = parts.next() {
            if parts.peek().is_some() {
                dir = File::from(
                    openat(
                        &dir,
                        name,
                        OFlag::O_CLOEXEC | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW,
                        Mode::empty(),
                    )
                    .map_err(|_| Error::Denied)?,
                );
            } else {
                match fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
                    Ok(m)
                        if (SFlag::from_bits_truncate(m.st_mode) & SFlag::S_IFMT)
                            == if is_dir {
                                SFlag::S_IFDIR
                            } else {
                                SFlag::S_IFREG
                            }
                            && (is_dir || m.st_nlink == 1) => {}
                    Err(Errno::ENOENT)
                        if matches!(access, RootAccess::WriteFile | RootAccess::WriteDirectory) => {
                    }
                    _ => return Err(Error::Denied),
                }
            }
        }
        Ok(root.path.join(path))
    }
}
