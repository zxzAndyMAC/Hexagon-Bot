use hex_core::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    pub session_id: SessionId,
}
use crate::{Error, Result};
use ring::digest::{SHA256, digest};
use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path, process::Command};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceScope {
    Unbound,
    GitRepo([u8; 32]),
    Directory([u8; 32]),
}

impl WorkspaceScope {
    pub fn resolve(cwd: Option<&Path>) -> Result<Self> {
        let Some(cwd) = cwd else {
            return Ok(Self::Unbound);
        };
        let root = cwd.canonicalize()?;
        let out = Command::new("/usr/bin/git")
            .env_clear()
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&root)
            .args(["rev-parse", "--git-common-dir"])
            .output()?;
        let hash = |p: &Path| {
            digest(&SHA256, p.as_os_str().as_bytes())
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)
        };
        if out.status.success() {
            let bytes = out.stdout.strip_suffix(b"\n").ok_or(Error::Invalid)?;
            let common = root.join(OsStr::from_bytes(bytes)).canonicalize()?;
            return Ok(Self::GitRepo(hash(&common)?));
        }
        if !out.stderr.starts_with(b"fatal: not a git repository") {
            return Err(Error::Invalid);
        }
        Ok(Self::Directory(hash(&root)?))
    }
    pub fn id(&self) -> Option<String> {
        let (kind, key) = match self {
            Self::Unbound => return None,
            Self::GitRepo(k) => ("git", k),
            Self::Directory(k) => ("dir", k),
        };
        Some(format!(
            "{kind}-{}",
            key.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ))
    }
}

mod redact;
use crate::store::Store;
pub use redact::validate;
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
            if current == bytes {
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
        self.db.write(move |db| publish(&root, &projection(db)?))
    }
    pub fn memory_for(&self, f: crate::store::Fence) -> Result<Memory> {
        let mut view = self.memory(f.session, f.bot)?;
        view.fence = Some(f);
        Ok(view)
    }
    pub fn memory(&self, session: crate::ids::SessionId, bot: crate::ids::BotId) -> Result<Memory> {
        let (group, workspace): (Option<Uuid>, Option<String>) = self.db.call(move |db| {
            Ok(db.query_row(
                "SELECT CASE WHEN target_kind='group' THEN target_id END,workspace_scope_id
                 FROM sessions WHERE id=?1 AND ((target_kind='bot' AND target_id=?2) OR
                 (target_kind='group' AND EXISTS(SELECT 1 FROM group_members WHERE
                 group_id=target_id AND bot_id=?2)))",
                params![session, bot],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })?;
        Ok(Memory {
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
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let root = self.store.root.clone();
        let fence = self.fence;
        // SQLite is authoritative. Publish a complete projection under the
        // writer lock and repair any interrupted rename on every open.
        self.store.db.write(move |db| {
            if let Some(f) = fence {
                crate::store::check(db, f)?;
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
        self.change(move |db| {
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
        let owners = self.owners.clone();
        let term = term.map(|s| format!("\"{}\"", s.replace('"', "\"\"")));
        self.store.db.call(move |db| {
            if let Some(f) = fence {
                crate::store::check(db, f)?;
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
        self.change(move |db| {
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
        self.change(move |db| {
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
