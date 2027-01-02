use hex_core::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    pub session_id: SessionId,
}
use crate::{Error, Result};
use ring::digest::{SHA256, digest};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

mod scope_cache;

static GIT_SPAWN_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceScope {
    Unbound,
    GitRepo([u8; 32]),
    Directory([u8; 32]),
}

pub(crate) fn path_digest(path: &Path) -> Result<hex_core::ContentDigest> {
    Ok(hex_core::ContentDigest::from_bytes(
        digest(&SHA256, path.as_os_str().as_bytes())
            .as_ref()
            .try_into()
            .map_err(|_| Error::Invalid)?,
    ))
}

impl WorkspaceScope {
    #[doc(hidden)]
    pub fn git_spawn_count() -> u64 {
        GIT_SPAWN_COUNT.load(Ordering::Relaxed)
    }

    pub fn resolve(cwd: Option<&Path>) -> Result<Self> {
        let Some(cwd) = cwd else {
            return Ok(Self::Unbound);
        };
        if !cwd.is_absolute() || cwd.as_os_str().as_bytes().iter().any(u8::is_ascii_control) {
            return Err(Error::Invalid);
        }
        let root = cwd.canonicalize()?;
        let root_meta = root.symlink_metadata()?;
        if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
            return Err(Error::Invalid);
        }
        if let Some(cached) = scope_cache::lookup(&root, &root_meta) {
            return Ok(cached);
        }
        if scope_cache::is_definitely_non_git(&root) {
            return Ok(Self::Directory(*path_digest(&root)?.as_bytes()));
        }
        let cached_at = std::time::SystemTime::now();
        GIT_SPAWN_COUNT.fetch_add(1, Ordering::Relaxed);
        let mut child = Command::new("/usr/bin/git")
            .env_clear()
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&root)
            .args(["rev-parse", "--git-common-dir", "--absolute-git-dir"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        // Discovery can encounter special files or broken metadata. Bound
        // both its lifetime and output (a full pipe also hits this deadline).
        let started = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if started.elapsed() < std::time::Duration::from_secs(2) => {
                    std::thread::sleep(std::time::Duration::from_millis(2))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    scope_cache::evict(&root);
                    return Err(Error::Timeout);
                }
            }
        }
        let out = child.wait_with_output()?;
        let mut marker = None;
        for ancestor in root.ancestors() {
            let candidate = ancestor.join(".git");
            match candidate.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(meta) if meta.is_dir() || meta.is_file() => {
                    marker = Some((candidate, meta));
                    break;
                }
                _ => {
                    scope_cache::evict(&root);
                    return Err(Error::Invalid);
                }
            }
        }
        if out.status.success() {
            let bytes = out.stdout.strip_suffix(b"\n").ok_or(Error::Invalid)?;
            let mut paths = bytes.split(|&b| b == b'\n');
            let mut next = || -> Result<std::path::PathBuf> {
                let raw = paths
                    .next()
                    .filter(|b| !b.is_empty() && !b.iter().any(u8::is_ascii_control))
                    .ok_or(Error::Invalid)?;
                Ok(root.join(OsStr::from_bytes(raw)).canonicalize()?)
            };
            let common = next()?;
            let git = next()?;
            if !common.is_dir() || !git.is_dir() || paths.next().is_some() || !out.stderr.is_empty()
            {
                scope_cache::evict(&root);
                return Err(Error::Invalid);
            }
            // Git can silently skip an empty nested .git and discover a
            // parent instead. Gitfiles (linked trees) are resolved by Git.
            if let Some((marker_path, meta)) = &marker
                && meta.is_dir()
                && marker_path.canonicalize()? != git
            {
                scope_cache::evict(&root);
                return Err(Error::Invalid);
            }
            let digest = *path_digest(&common)?.as_bytes();
            if let Some((marker_path, _)) = &marker {
                scope_cache::store(&root, marker_path, &git, &common, digest, cached_at);
            } else {
                scope_cache::evict(&root);
            }
            return Ok(Self::GitRepo(digest));
        }
        scope_cache::evict(&root);
        // "not a git repository: <path>" also describes a broken gitfile.
        // A dangling or empty .git can even produce the ordinary miss.
        let miss = out.stderr == b"fatal: not a git repository (or any of the parent directories): .git\n"
            || (out.stderr.starts_with(b"fatal: not a git repository (or any parent up to mount point ")
                && out.stderr.ends_with(b")\nStopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set).\n"));
        if out.status.code() != Some(128) || !out.stdout.is_empty() || !miss {
            return Err(Error::Invalid);
        }
        if marker.is_some() {
            return Err(Error::Invalid);
        }
        Ok(Self::Directory(*path_digest(&root)?.as_bytes()))
    }
    pub fn id(&self) -> Option<String> {
        let (kind, key) = match self {
            Self::Unbound => return None,
            Self::GitRepo(k) => ("git", k),
            Self::Directory(k) => ("dir", k),
        };
        Some(format!(
            "{kind}-{}",
            hex_core::ContentDigest::from_bytes(*key).to_hex()
        ))
    }
}

mod redact;
use crate::store::Store;
pub use redact::validate;
pub(crate) use redact::validate_workspace_leaf;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::io::Write;
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Domain {
    Instruction,
    Soul,
    Workspace,
    GroupConvention,
    BotExperience,
    UserPreference,
}
#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub id: Uuid,
    pub body: String,
}
pub struct Memory {
    workspace_scope: Option<String>,
    generation: Option<String>,
    store: Store,
    fence: Option<crate::store::Fence>,
    owners: [Option<String>; 6],
}

// Validate every visible row before publishing either projection. Legacy
// rows and a resurrected tombstone need the same checks as fresh writes.
fn projection(db: &Connection) -> Result<Vec<u8>> {
    let mut file = Vec::new();
    let mut q = db.prepare("SELECT domain,owner,body FROM visible_memory ORDER BY domain,idx")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let body = row.get::<_, String>(2)?;
        validate(&body)?;
        let domain = [
            "Instruction",
            "Soul",
            "Workspace",
            "Group convention",
            "Bot experience",
            "User preference",
        ]
        .get(row.get::<_, u32>(0)? as usize)
        .ok_or(Error::Invalid)?;
        let owner = row.get::<_, String>(1)?;
        let scope = owner
            .strip_prefix("git-")
            .or_else(|| owner.strip_prefix("dir-"));
        if owner != "local"
            && !Uuid::try_parse(&owner).is_ok_and(|id| id.get_version_num() == 7)
            && !scope.is_some_and(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(Error::Denied);
        }
        writeln!(file, "## {} · {}\n\n{}\n", domain, owner, body)?;
    }
    Ok(file)
}
fn publish(root: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let dest = root.join("memory.md");
    match dest.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && bytes.is_empty() => return Ok(()),
        Ok(meta) if !meta.is_file() => return Err(Error::Denied),
        Ok(meta) if meta.len() == bytes.len() as u64 && meta.mode() & 0o077 == 0 => {
            let mut old = std::fs::File::options()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW)
                .open(&dest)?;
            let mut current = vec![0; bytes.len()];
            std::io::Read::read_exact(&mut old, &mut current)?;
            if current == bytes && old.metadata()?.len() == bytes.len() as u64 {
                return Ok(());
            }
        }
        _ => {}
    }
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(root.join("memory.md")).map_err(|e| e.error)?;
    Ok(())
}
impl Store {
    pub(crate) fn repair_memory(&self) -> Result<()> {
        let root = self.root.clone();
        self.db.call(move |db| publish(&root, &projection(db)?))
    }
    pub fn memory_for(&self, f: crate::store::Fence) -> Result<Memory> {
        let mut view = self.memory(f.session, f.bot)?;
        view.fence = Some(f);
        Ok(view)
    }
    pub fn memory(&self, session: crate::ids::SessionId, bot: crate::ids::BotId) -> Result<Memory> {
        let (group, workspace, generation): (Option<Uuid>, Option<String>, Option<String>) =
            self.db.call(move |db| {
                Ok(db.query_row(
                    "SELECT CASE WHEN target_kind='group' THEN target_id END,workspace_scope_id,
                 (SELECT generation FROM workspace_bindings WHERE scope=sessions.workspace_scope_id)
                 FROM sessions WHERE id=?1 AND ((target_kind='bot' AND target_id=?2) OR
                 (target_kind='group' AND EXISTS(SELECT 1 FROM group_members WHERE
                 group_id=target_id AND bot_id=?2)))",
                    params![session, bot],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })?;
        Ok(Memory {
            workspace_scope: workspace.clone(),
            generation,
            store: self.clone(),
            fence: None,
            owners: [
                Some(session.to_string()),
                Some(bot.to_string()),
                workspace,
                group.map(|g| g.to_string()),
                Some(bot.to_string()),
                Some("local".into()),
            ],
        })
    }
}
impl Memory {
    fn change<T: Send + 'static>(
        &self,
        domain: Domain,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let root = self.store.root.clone();
        let scope = self.workspace_scope.clone();
        let generation = self.generation.clone();
        let fence = self.fence;
        // SQLite is authoritative. Publish a complete projection under the
        // writer lock and repair any interrupted rename on every open.
        self.store.db.write(move |db| {
            if let Some(f) = fence {
                crate::store::check(db, f)?;
            }
            if matches!(domain, Domain::Workspace) && !bound(db, scope, generation)? {
                return Err(Error::Denied);
            }
            let value = f(db)?;
            let bytes = projection(db)?;
            db.execute("DELETE FROM memory_fts", [])?;
            db.execute(
                "INSERT INTO memory_fts(rowid,body) SELECT idx,body FROM visible_memory",
                [],
            )?;
            publish(&root, &bytes)?;
            Ok(value)
        })
    }
    pub fn save(&self, domain: Domain, body: &str, supersedes: Option<Uuid>) -> Result<Uuid> {
        validate(body)?;
        let owner = self.owners[domain as usize].clone().ok_or(Error::Denied)?;
        let body = body.to_owned();
        self.change(domain, move |db| {
            let id = Uuid::now_v7();
            if let Some(old) = supersedes
                && !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM visible_memory WHERE id=? AND domain=? AND
                 owner=?)",
                    params![old, domain as i32, owner],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(Error::Denied);
            }
            db.execute(
                "INSERT INTO memories(id,domain,owner,body,supersedes) VALUES(?,?,?,?,?)",
                params![id, domain as i32, owner, body, supersedes],
            )?;
            Ok(id)
        })
    }
    pub fn search(&self, term: Option<&str>) -> Result<Vec<Entry>> {
        let fence = self.fence;
        let mut owners = self.owners.clone();
        let scope = self.workspace_scope.clone();
        let generation = self.generation.clone();
        let term = term.map(|s| format!("\"{}\"", s.replace('"', "\"\"")));
        self.store.db.call(move |db| {
            if let Some(f) = fence {
                crate::store::check(db, f)?;
            }
            if !bound(db, scope, generation)? {
                owners[2] = None;
            }
            let mut q = db.prepare(
                "SELECT id,body FROM visible_memory WHERE owner=CASE domain WHEN 0 THEN ?1
                 WHEN 1 THEN ?2 WHEN 2 THEN ?3 WHEN 3 THEN ?4 WHEN 4 THEN ?5 WHEN 5 THEN ?6
                 END AND (?7 IS NULL OR idx IN(SELECT rowid FROM memory_fts WHERE memory_fts
                 MATCH ?7)) ORDER BY domain,idx DESC",
            )?;
            let entries: Vec<Entry> = q
                .query_map(
                    params![
                        owners[0], owners[1], owners[2], owners[3], owners[4], owners[5], term
                    ],
                    |r| {
                        Ok(Entry {
                            id: r.get(0)?,
                            body: r.get(1)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<_>>()?;
            for e in &entries {
                validate(&e.body)?;
            }
            Ok(entries)
        })
    }
}
fn now() -> Result<i64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Invalid)
}
pub fn can_undo(deleted: i64, now: i64) -> bool {
    matches!(now.checked_sub(deleted), Some(0..5000))
}
impl Memory {
    pub fn delete(&self, domain: Domain, id: Uuid) -> Result<()> {
        let owner = self.owners[domain as usize].clone().ok_or(Error::Denied)?;
        self.change(domain, move |db| {
            if db.execute(
                "UPDATE memories SET tombstoned_at=? WHERE id=? AND domain=? AND owner=? AND
                 id IN (SELECT id FROM visible_memory)",
                params![now()?, id, domain as i32, owner],
            )? != 1
            {
                return Err(Error::Denied);
            }
            Ok(())
        })
    }
    pub fn undo(&self, domain: Domain, id: Uuid) -> Result<()> {
        let owner = self.owners[domain as usize].clone().ok_or(Error::Denied)?;
        self.change(domain, move |db| {
            let deleted = db.query_row(
                "SELECT tombstoned_at FROM memories WHERE id=? AND domain=? AND owner=?",
                params![id, domain as i32, owner],
                |r| r.get(0),
            )?;
            if !can_undo(deleted, now()?) {
                return Err(Error::Denied);
            }
            db.execute("UPDATE memories SET tombstoned_at=NULL WHERE id=?", [id])?;
            Ok(())
        })
    }
}

fn bound(db: &Connection, scope: Option<String>, generation: Option<String>) -> Result<bool> {
    let (Some(scope), Some(generation)) = (scope, generation) else {
        return Ok(false);
    };
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_bindings WHERE scope=? AND generation=?)",
        [scope, generation],
        |r| r.get(0),
    )?)
}
