//! A binding authorizes a memory namespace. Only a separate exact selection
//! may authorize a working directory, even for another tree of the same repo.
use super::*;
use crate::memory::WorkspaceScope as Resolved;
use crate::{ids::SessionId, store::Store};
use hex_protocol::{WorkspaceScope, WorkspaceScopeId};
use rusqlite::Connection;
use std::{os::unix::fs::MetadataExt, path::Path};

fn fingerprint(path: &Path) -> Result<String> {
    let meta = path.metadata()?;
    if !meta.is_dir() {
        return Err(Error::Invalid);
    }
    Ok(format!(
        "{}:{}:{}",
        meta.dev(),
        meta.ino(),
        crate::memory::path_digest(path)?.to_hex()
    ))
}

pub(crate) struct Selection {
    scope: WorkspaceScope,
    directory: String,
}

impl AuthGate {
    pub(crate) fn select(&self, session: &Session, raw: &str) -> Result<Selection> {
        // The local application key proves the host, not a picker gesture.
        // Renderer isolation belongs to the native host before this RPC.
        let permit = self.issue(session, session.id, Op::Write, Duration::from_secs(1))?;
        let path = Path::new(raw);
        if !path.is_absolute() || raw.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        let selected = path.canonicalize().map_err(|_| Error::Invalid)?;
        let directory = fingerprint(&selected).map_err(|_| Error::Invalid)?;
        let resolved = Resolved::resolve(Some(&selected)).map_err(|_| Error::Invalid)?;
        if path.canonicalize()? != selected || directory != fingerprint(&selected)? {
            return Err(Error::Denied);
        }
        let id = resolved.id().ok_or(Error::Invalid)?;
        self.consume(session, session.id, Op::Write, permit)?;
        Ok(Selection {
            directory,
            scope: describe(&id)?,
        })
    }
}

pub(crate) fn describe(id: &str) -> Result<WorkspaceScope> {
    let (prefix, hash) = id.split_once('-').ok_or(Error::Invalid)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid);
    }
    let scope_id = WorkspaceScopeId::new(id);
    let display_name = format!("{prefix}-{}", &hash[..8]);
    match prefix {
        "dir" => Ok(WorkspaceScope::Directory {
            scope_id,
            dir_hash: hash.into(),
            display_name,
        }),
        "git" => Ok(WorkspaceScope::GitRepo {
            scope_id,
            common_dir_hash: hash.into(),
            display_name,
            branch: None,
            dirty_count: 0,
        }),
        _ => Err(Error::Invalid),
    }
}

pub(crate) fn init(db: &Connection) -> Result<()> {
    // Also runs on existing v1 stores. Never infer consent from historical
    // sessions, memory rows, or directories in the diagnostics tree.
    db.execute_batch("CREATE TABLE IF NOT EXISTS workspace_bindings(
        scope TEXT PRIMARY KEY NOT NULL, generation TEXT UNIQUE NOT NULL);
        CREATE TABLE IF NOT EXISTS workspace_paths(
        generation TEXT NOT NULL REFERENCES workspace_bindings(generation) ON DELETE CASCADE,
        directory TEXT NOT NULL, PRIMARY KEY(generation,directory));
        CREATE TABLE IF NOT EXISTS workspace_native(
        session BLOB PRIMARY KEY NOT NULL REFERENCES sessions(id), generation TEXT NOT NULL, directory TEXT NOT NULL,
        FOREIGN KEY(generation,directory) REFERENCES workspace_paths(generation,directory) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS workspace_sessions(
        id TEXT PRIMARY KEY NOT NULL, generation TEXT NOT NULL REFERENCES workspace_bindings(generation) ON DELETE CASCADE);")?;
    Ok(())
}
impl Selection {
    pub(crate) fn id(&self) -> Result<&WorkspaceScopeId> {
        self.scope.scope_id().ok_or(Error::Invalid)
    }
    pub(crate) fn register(self, db: &Connection) -> Result<WorkspaceScope> {
        let id = self.scope.scope_id().ok_or(Error::Invalid)?;
        db.execute(
            "INSERT INTO workspace_bindings VALUES (?,?) ON CONFLICT(scope) DO NOTHING",
            [id.as_str(), &Uuid::now_v7().to_string()],
        )?;
        db.execute(
            "INSERT INTO workspace_paths SELECT generation,? FROM workspace_bindings WHERE scope=?
            ON CONFLICT(generation,directory) DO NOTHING",
            [self.directory.as_str(), id.as_str()],
        )?;
        Ok(self.scope)
    }
}
pub(crate) fn list(db: &Connection) -> Result<Vec<WorkspaceScope>> {
    let mut stmt = db.prepare("SELECT scope FROM workspace_bindings ORDER BY scope")?;
    stmt.query_map([], |r| r.get::<_, String>(0))?
        .map(|r| describe(&r?))
        .collect()
}

// The writer is the linearization point. A grant references one random
// generation. Deletion cascades even when a client retains its old DTO.
pub(crate) fn generation(db: &Connection, id: &WorkspaceScopeId) -> Result<String> {
    current(db, id)?;
    Ok(db.query_row(
        "SELECT generation FROM workspace_bindings WHERE scope=?",
        [id.as_str()],
        |r| r.get(0),
    )?)
}
pub(crate) fn current(db: &Connection, id: &WorkspaceScopeId) -> Result<WorkspaceScope> {
    let scope = describe(id.as_str())?;
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_bindings WHERE scope=?)",
        [id.as_str()],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::Denied);
    }
    Ok(scope)
}
pub(crate) fn attach(db: &Connection, session: &hex_protocol::SessionSummary) -> Result<()> {
    let key = session.session_id.as_str();
    db.execute("DELETE FROM workspace_sessions WHERE id=?", [key])?;
    if let Some(id) = session.workspace.scope_id() {
        if current(db, id)? != session.workspace {
            return Err(Error::Denied);
        }
        db.execute("INSERT INTO workspace_sessions SELECT ?,generation FROM workspace_bindings WHERE scope=?",
            [key, id.as_str()])?;
    }
    Ok(())
}
pub(crate) fn check(db: &Connection, session: &hex_protocol::SessionSummary) -> Result<()> {
    if let Some(id) = session.workspace.scope_id() {
        check_session(db, session.session_id.as_str(), id)?;
    }
    Ok(())
}
pub(crate) fn check_session(db: &Connection, key: &str, id: &WorkspaceScopeId) -> Result<()> {
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_sessions JOIN workspace_bindings USING(generation)
        WHERE id=? AND scope=?)",
        [key, id.as_str()],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::Denied);
    }
    Ok(())
}
pub(crate) fn revoke(db: &Connection, id: &WorkspaceScopeId) -> Result<()> {
    describe(id.as_str())?;
    crate::store::revoke_native(db, id.as_str())?;
    db.execute(
        "DELETE FROM workspace_bindings WHERE scope=?",
        [id.as_str()],
    )?;
    Ok(())
}

// The private P1 API can only run in the daemon's existing cwd. Never
// convert the public repository hash, label or session into a path.
pub(crate) struct NativeGrant {
    pub(crate) resolved: Resolved,
    generation: String,
    directory: String,
}
impl NativeGrant {
    pub(crate) fn cwd(store: &Store) -> Result<Self> {
        let cwd = std::env::current_dir()?.canonicalize()?;
        let resolved = Resolved::resolve(Some(&cwd))?;
        let directory = fingerprint(&cwd)?;
        let scope = resolved.id().ok_or(Error::Denied)?;
        store.db.call(move |db| {
            let generation = db.query_row(
                "SELECT generation FROM workspace_paths JOIN workspace_bindings USING(generation)
                 WHERE scope=? AND directory=?",
                [&scope, &directory],
                |r| r.get(0),
            ).map_err(|_| Error::Denied)?;
            Ok(Self {
                resolved,
                generation,
                directory,
            })
        })
    }
    pub(crate) fn attach(self, store: &Store, id: SessionId) -> Result<()> {
        store.db.write(move |db| {
            db.execute(
                "INSERT INTO workspace_native VALUES(?,?,?)",
                rusqlite::params![id, self.generation, self.directory],
            )?;
            Ok(())
        })
    }
}

pub(crate) fn native(store: &Store, session: SessionId) -> Result<Option<String>> {
    let (scope, directory) = store.db.call(move |db| {
        db.query_row(
            "SELECT s.workspace_scope_id,p.directory FROM sessions s
          LEFT JOIN workspace_native p ON p.session=s.id
          LEFT JOIN workspace_bindings b ON b.generation=p.generation
          WHERE s.id=? AND (s.workspace_scope_id IS NULL OR s.workspace_scope_id=b.scope)",
            [session],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .map_err(|_| Error::Denied)
    })?;
    if scope.is_some() && directory != Some(fingerprint(&std::env::current_dir()?.canonicalize()?)?)
    {
        return Err(Error::Denied);
    }
    Ok(scope)
}
