//! A binding authorizes a memory namespace. Only a separate exact selection
//! may authorize a working directory, even for another tree of the same repo.
use super::*;
use crate::memory::WorkspaceScope as Resolved;
use crate::{ids::SessionId, store::Store};
use hex_protocol::{WorkspaceScope, WorkspaceScopeId};
use rusqlite::Connection;
use std::{os::unix::fs::MetadataExt, path::Path};

pub(crate) fn fingerprint(path: &Path) -> Result<String> {
    directory_fingerprint(path, &path.metadata()?)
}

pub(crate) fn directory_fingerprint(path: &Path, meta: &std::fs::Metadata) -> Result<String> {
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
    pub(crate) path: std::path::PathBuf,
    scope: WorkspaceScope,
    leaf: Option<String>,
    directory: String,
}

// Compare canonical path components, not raw string prefixes: /var/folders
// and names such as .ssh-project are ordinary project locations.
fn permitted(path: &Path, home: &Path) -> bool {
    path != home
        && !["/", "/var", "/private/var"]
            .iter()
            .any(|p| path == Path::new(p))
        && ![
            "/System",
            "/Library",
            "/etc",
            "/private/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/var/db",
            "/var/root",
            "/private/var/db",
            "/private/var/root",
        ]
        .iter()
        .any(|p| path.starts_with(p))
        && ![".ssh", ".gnupg", ".aws", ".kube", ".hexagon"]
            .iter()
            .any(|p| path.starts_with(home.join(p)))
}
pub(crate) fn allowed(path: &Path) -> Result<bool> {
    let home =
        std::path::PathBuf::from(std::env::var_os("HOME").ok_or(Error::Denied)?).canonicalize()?;
    Ok(permitted(path, &home))
}
impl AuthGate {
    pub(crate) fn select(&self, session: &Session, raw: &str) -> Result<Selection> {
        self.select_with(session, raw, |path| Resolved::resolve(Some(path)))
    }
    fn select_with(
        &self,
        session: &Session,
        raw: &str,
        resolve: impl FnOnce(&Path) -> Result<Resolved>,
    ) -> Result<Selection> {
        // The local application key proves the host, not a picker gesture.
        // Renderer isolation belongs to the native host before this RPC.
        // Discovery has its own two-second deadline. Verify the caller
        // before probing, but never hold a lock or spend a write permit
        // while Git runs. A rotated session must start a fresh selection.
        let generation = self.state(session)?.ok_or(Error::Denied)?;
        if !session.local {
            return Err(Error::Denied);
        }
        let path = Path::new(raw);
        if !path.is_absolute() || raw.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        let selected = path.canonicalize().map_err(|_| Error::Invalid)?;
        let home = std::path::PathBuf::from(std::env::var_os("HOME").ok_or(Error::Denied)?)
            .canonicalize()?;
        if !permitted(&selected, &home) {
            return Err(Error::Denied);
        }
        let directory = fingerprint(&selected).map_err(|_| Error::Invalid)?;
        let resolved = resolve(&selected).map_err(|_| Error::Invalid)?;
        if path.canonicalize()? != selected || directory != fingerprint(&selected)? {
            return Err(Error::Denied);
        }
        let id = resolved.id().ok_or(Error::Invalid)?;
        let permit = self.issue(session, session.id, Op::Write, Duration::from_secs(1))?;
        if permit.generation != generation {
            return Err(Error::Denied);
        }
        self.consume(session, session.id, Op::Write, permit)?;
        let leaf = selected
            .file_name()
            .and_then(|v| v.to_str())
            .filter(|v| safe_leaf(v))
            .map(str::to_owned);
        Ok(Selection {
            leaf,
            path: selected,
            directory,
            scope: describe(&id)?,
        })
    }
}

// Only persist a bounded, non-sensitive canonical basename. A failed
// account lookup must not disclose the account name as a project label.
pub(crate) fn safe_leaf(name: &str) -> bool {
    static USER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let user = USER.get_or_init(|| {
        nix::unistd::User::from_uid(nix::unistd::geteuid())
            .ok()
            .flatten()
            .map(|u| u.name.to_lowercase())
    });
    let lower = name.to_lowercase();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    name.len() <= 64
        && name.trim() == name
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-".contains(c))
        && !lower.contains("private")
        && !lower
            .split(['-', '_', '.', ' '])
            .any(|part| part.len() >= 8 && part.bytes().all(|c| c.is_ascii_hexdigit()))
        && !lower.ends_with(".env")
        && user.as_ref().is_some_and(|u| !lower.contains(u))
        && !home
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .is_some_and(|s| lower.contains(&s.to_lowercase()))
        && crate::memory::validate_workspace_leaf(name).is_ok()
}
pub(crate) fn describe(id: &str) -> Result<WorkspaceScope> {
    named(id, None)
}
fn named(id: &str, leaf: Option<String>) -> Result<WorkspaceScope> {
    let (prefix, hash) = id.split_once('-').ok_or(Error::Invalid)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid);
    }
    let scope_id = WorkspaceScopeId::new(id);
    let display_name = leaf
        .filter(|s| safe_leaf(s))
        .unwrap_or_else(|| "Workspace".into());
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
        CREATE TABLE IF NOT EXISTS workspace_path_roots(
        generation TEXT NOT NULL,
        directory TEXT NOT NULL,
        canonical_path TEXT NOT NULL,
        selected_at_ms INTEGER NOT NULL,
        PRIMARY KEY(generation, directory),
        FOREIGN KEY(generation, directory)
            REFERENCES workspace_paths(generation, directory) ON DELETE CASCADE);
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
        let canonical = self.path.to_str().ok_or(Error::Invalid)?;
        let selected_at_ms: i64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis()
            .try_into()
            .map_err(|_| Error::Invalid)?;
        db.execute(
            "INSERT INTO workspace_bindings VALUES (?,?) ON CONFLICT(scope) DO NOTHING",
            [id.as_str(), &Uuid::now_v7().to_string()],
        )?;
        db.execute(
            "INSERT INTO workspace_paths SELECT generation,? FROM workspace_bindings WHERE scope=?
            ON CONFLICT(generation,directory) DO NOTHING",
            [self.directory.as_str(), id.as_str()],
        )?;
        db.execute(
            "INSERT INTO workspace_path_roots(generation, directory, canonical_path, selected_at_ms)
             SELECT generation, ?1, ?2, ?3 FROM workspace_bindings WHERE scope=?4
             ON CONFLICT(generation, directory) DO UPDATE
             SET canonical_path=excluded.canonical_path, selected_at_ms=excluded.selected_at_ms",
            rusqlite::params![self.directory.as_str(), canonical, selected_at_ms, id.as_str()],
        )?;
        // One stable label per generation: picking a linked checkout
        // cannot invalidate the canonical DTO used by another session.
        let mut labels = labels(db)?;
        labels.remove(id.as_str());
        let used = labels.into_values().collect();
        let label = unique_label(self.leaf, &used);
        db.execute(
            "INSERT INTO wire_records SELECT 'PickedLeaf',generation,json_quote(?)
             FROM workspace_bindings WHERE scope=? ON CONFLICT(kind,id) DO NOTHING",
            rusqlite::params![label, id.as_str()],
        )?;
        current(db, id)
    }
}
use std::collections::{BTreeMap, HashSet};

fn unique_label(leaf: Option<String>, used: &HashSet<String>) -> String {
    let base = leaf
        .filter(|s| safe_leaf(s))
        .unwrap_or_else(|| "Workspace".into());
    let mut label = base.clone();
    let mut suffix = 1;
    while used.contains(&label) {
        suffix += 1;
        label = format!("{base} {suffix}");
        if !safe_leaf(&label) {
            label = format!("Workspace {suffix}");
        }
    }
    label
}

// Old generations may have identical or absent leaves. Resolve in binding order,
// keeping the public list sorted by scope without rewriting historical records.
pub(crate) fn labels(db: &Connection) -> Result<BTreeMap<String, String>> {
    let mut stmt = db.prepare(
        "SELECT scope,CASE WHEN json_valid(body) THEN
        CASE WHEN json_type(body)='text' THEN json_extract(body,'$') END END
        FROM workspace_bindings LEFT JOIN wire_records ON kind='PickedLeaf' AND id=generation
        ORDER BY workspace_bindings.rowid",
    )?;
    let mut labels = BTreeMap::new();
    let mut used = HashSet::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))? {
        let (id, leaf) = row?;
        let label = unique_label(leaf, &used);
        used.insert(label.clone());
        labels.insert(id, label);
    }
    Ok(labels)
}

pub(crate) fn list(db: &Connection) -> Result<Vec<WorkspaceScope>> {
    labels(db)?
        .into_iter()
        .map(|(id, leaf)| named(&id, Some(leaf)))
        .collect()
}

// The writer is the linearization point. A grant references one random
// generation. Deletion cascades even when a client retains its old DTO.
pub(crate) fn generation(db: &Connection, id: &WorkspaceScopeId) -> Result<String> {
    use rusqlite::OptionalExtension;
    describe(id.as_str())?;
    db.query_row(
        "SELECT generation FROM workspace_bindings WHERE scope=?",
        [id.as_str()],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::Denied)
}
pub(crate) fn selected(
    db: &Connection,
    id: &WorkspaceScopeId,
    expected: &str,
    directory: &str,
) -> Result<bool> {
    if generation(db, id)? != expected {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_paths WHERE generation=? AND directory=?)",
        [expected, directory],
        |r| r.get(0),
    )?)
}

pub(crate) fn activate_selected_root(
    db: &Connection,
    scope: &WorkspaceScopeId,
    expected_gen: &str,
    directory: &str,
    canonical_path: &std::path::Path,
) -> Result<()> {
    if !selected(db, scope, expected_gen, directory)? {
        return Err(Error::Denied);
    }
    let canonical = canonical_path.to_str().ok_or(Error::Invalid)?;
    let now_ms: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Invalid)?;
    let updated = db.execute(
        "INSERT INTO workspace_path_roots(generation, directory, canonical_path, selected_at_ms)
         VALUES(
             ?1,
             ?2,
             ?3,
             MAX(?4, COALESCE((SELECT MAX(selected_at_ms) + 1 FROM workspace_path_roots WHERE generation = ?1), ?4))
         )
         ON CONFLICT(generation, directory) DO UPDATE SET
             canonical_path = excluded.canonical_path,
             selected_at_ms = MAX(
                 ?4,
                 COALESCE((SELECT MAX(selected_at_ms) + 1 FROM workspace_path_roots WHERE generation = ?1), ?4)
             )",
        rusqlite::params![expected_gen, directory, canonical, now_ms],
    )?;
    if updated != 1 {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) struct PersistedRoot {
    pub(crate) generation: String,
    pub(crate) directory: String,
    pub(crate) canonical_path: std::path::PathBuf,
}

pub(crate) fn persisted_roots(
    db: &Connection,
    id: &WorkspaceScopeId,
) -> Result<Vec<PersistedRoot>> {
    describe(id.as_str())?;
    let mut stmt = db.prepare(
        "SELECT b.generation, r.directory, r.canonical_path
         FROM workspace_bindings b
         JOIN workspace_paths p ON p.generation = b.generation
         JOIN workspace_path_roots r
           ON r.generation = p.generation AND r.directory = p.directory
         WHERE b.scope = ?1
         ORDER BY r.selected_at_ms DESC, r.rowid DESC",
    )?;
    let rows = stmt
        .query_map([id.as_str()], |row| {
            Ok(PersistedRoot {
                generation: row.get(0)?,
                directory: row.get(1)?,
                canonical_path: std::path::PathBuf::from(row.get::<_, String>(2)?),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
pub(crate) fn current(db: &Connection, id: &WorkspaceScopeId) -> Result<WorkspaceScope> {
    let leaf = labels(db)?.remove(id.as_str()).ok_or(Error::Denied)?;
    named(id.as_str(), Some(leaf))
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
        "DELETE FROM wire_records WHERE kind='PickedLeaf'
         AND id=(SELECT generation FROM workspace_bindings WHERE scope=?)",
        [id.as_str()],
    )?;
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
    native_db(&store.db, session)
}
pub(crate) fn native_db(
    actor: &crate::store::actor::Actor,
    session: SessionId,
) -> Result<Option<String>> {
    let (scope, directory) = actor.call(move |db| {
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
    if scope.is_some() {
        // A gitfile can be replaced while the selected directory keeps
        // exactly the same device and inode. Re-resolve outside the writer.
        let cwd = std::env::current_dir()?.canonicalize()?;
        if directory != Some(fingerprint(&cwd)?) || Resolved::resolve(Some(&cwd))?.id() != scope {
            return Err(Error::Denied);
        }
    }
    Ok(scope)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_handle_preserves_the_stored_workspace_fingerprint() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let meta = std::fs::File::open(&path)?.metadata()?;
        let legacy = format!(
            "{}:{}:{}",
            meta.dev(),
            meta.ino(),
            crate::memory::path_digest(&path)?.to_hex()
        );
        assert_eq!(fingerprint(&path)?, legacy);
        assert_eq!(directory_fingerprint(&path, &meta)?, legacy);
        assert!(directory_fingerprint(&path, &tempfile::tempfile()?.metadata()?).is_err());
        Ok(())
    }

    #[test]
    fn slow_discovery_preserves_the_one_second_write_budget() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let path = tmp.path().to_str().ok_or(Error::Invalid)?;
        let gate = AuthGate::new([42; 32]);
        let challenge = gate.challenge()?;
        let proof = AppKey::new([42; 32]).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        let initial = gate.issue(&session, session.id, Op::Write, Duration::from_secs(1))?;
        let selection = gate.select_with(&session, path, |path| {
            let result = Resolved::resolve(Some(path))?;
            // Simulate discovery taking longer than the permit but less than
            // the Git deadline. No race or inter-thread ordering is involved.
            std::thread::sleep(Duration::from_millis(1100));
            Ok(result)
        });
        assert!(
            gate.consume(&session, session.id, Op::Write, initial)
                .is_err()
        );
        assert!(selection?.id()?.as_str().starts_with("dir-"));
        Ok(())
    }

    #[test]
    fn revocation_fences_the_attempt_and_marks_its_checkpoint_for_review() -> Result<()> {
        use crate::{
            ids::{ActionId, BackendId},
            store::Target,
            upgrade::RecoveryStatus,
        };
        let d = tempfile::tempdir()?;
        let root = d.path().canonicalize()?;
        let db = Store::open(&root)?;
        let gate = AuthGate::new([42; 32]);
        let selection = gate.select(&gate.session(true), root.to_str().ok_or(Error::Invalid)?)?;
        let id = selection.id()?.clone();
        db.db.write(move |db| selection.register(db))?;
        let b = db.bot(&[BackendId::fresh()])?;
        let session = db.session(Target::Direct(b), Some(Resolved::resolve(Some(&root))?))?;
        db.db.write(move |db| {
            db.execute(
                "INSERT INTO workspace_native SELECT ?,generation,directory FROM workspace_paths",
                [session],
            )?;
            Ok(())
        })?;
        let f = db.begin(session, b)?;
        let key = ActionId::fresh();
        db.queue_note(f, key, "revoked")?;
        db.db.write(move |db| revoke(db, &id))?;
        assert!(db.append(f, "late").is_err());
        drop(db);
        let db = Store::open(&root)?;
        assert_eq!(db.recovery(f, key)?, (RecoveryStatus::Review, 0));
        assert!(!db.since(session, 0)?.iter().any(|e| e.kind == "note"));
        Ok(())
    }
    #[test]
    fn discovery_requires_the_same_live_local_generation() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let path = tmp.path().to_str().ok_or(Error::Invalid)?;
        let gate = AuthGate::new([42; 32]);
        let session = gate.session(true);
        let remote = gate.remote();
        let reject = |s: &Session| {
            let invoked = std::cell::Cell::new(false);
            assert!(matches!(
                gate.select_with(s, path, |_| {
                    invoked.set(true);
                    Err(Error::Invalid)
                }),
                Err(Error::Denied)
            ));
            assert!(!invoked.get());
        };
        reject(&remote);
        reject(&AuthGate::new([42; 32]).session(true));
        for change in [AuthGate::rotate, AuthGate::revoke] {
            assert!(matches!(
                gate.select_with(&session, path, |path| {
                    change(&gate, &session)?;
                    Resolved::resolve(Some(path))
                }),
                Err(Error::Denied)
            ));
        }
        reject(&session);
        Ok(())
    }

    #[test]
    fn safe_leaf_matrix_accepts_benign_names_and_rejects_sensitive_or_opaque_names() {
        for name in [
            "hex-v374-pelican-project",
            "hexagon-desktop-app",
            "HexagonDesktop-v3.7.4",
            "w35-daemon-hiring-voice",
            "中文项目-hex-v374-pelican",
            "md-check",
        ] {
            assert!(
                safe_leaf(name),
                "expected safe_leaf to accept benign directory name: {name}"
            );
        }
        for name in [
            "private-folder",
            "token-unsafe",
            "dot.env",
            "bad\u{202e}name",
            "A9k7g2Zt5Q1hM3xP",
            "aB9k-7G2z-T5q1-H8mN",
            "550e8400-e29b-41d4-a716-446655440000",
            "9f86-d081-884c-7d65",
            "k9x2-m7q4-p8w3-z6v1",
            "proj-A8b3C9d2E7f1G5h4",
            "AbCdEfGhIjKlMnOpQrSt",
        ] {
            assert!(
                !safe_leaf(name),
                "expected safe_leaf to reject sensitive/opaque directory name: {name}"
            );
        }
    }

    #[test]
    fn bind_directory_uses_basename_for_benign_leaves_and_falls_back_for_unsafe_leaves()
    -> Result<()> {
        let store_dir = tempfile::tempdir()?;
        let store = Store::open(store_dir.path())?;
        let gate = AuthGate::new([42; 32]);
        let session = gate.session(true);
        let parent = tempfile::tempdir()?;

        fn display_name(scope: &WorkspaceScope) -> Result<&str> {
            match scope {
                WorkspaceScope::Directory { display_name, .. }
                | WorkspaceScope::GitRepo { display_name, .. } => Ok(display_name.as_str()),
                WorkspaceScope::Unbound => Err(Error::Invalid),
            }
        }

        for name in [
            "hex-v374-pelican-project",
            "hexagon-desktop-app",
            "HexagonDesktop-v3.7.4",
            "w35-daemon-hiring-voice",
            "中文项目-hex-v374-pelican",
            "md-check",
        ] {
            let dir = parent.path().join(name);
            std::fs::create_dir(&dir)?;
            let bound = store.bind_directory(&gate, &session, &dir)?;
            assert_eq!(display_name(&bound)?, name);
        }

        for (idx, name) in [
            "private-folder",
            "token-unsafe",
            "dot.env",
            "bad\u{202e}name",
            "A9k7g2Zt5Q1hM3xP",
            "aB9k-7G2z-T5q1-H8mN",
            "550e8400-e29b-41d4-a716-446655440000",
            "9f86-d081-884c-7d65",
            "k9x2-m7q4-p8w3-z6v1",
            "proj-A8b3C9d2E7f1G5h4",
            "AbCdEfGhIjKlMnOpQrSt",
        ]
        .into_iter()
        .enumerate()
        {
            let dir = parent.path().join(name);
            std::fs::create_dir(&dir)?;
            let bound = store.bind_directory(&gate, &session, &dir)?;
            let expected = if idx == 0 {
                "Workspace".to_owned()
            } else {
                format!("Workspace {}", idx + 1)
            };
            assert_eq!(display_name(&bound)?, expected);
        }

        // Verify same-generation PickedLeaf stability: re-binding an already-bound
        // directory preserves its existing stored PickedLeaf record in place.
        let existing = parent.path().join("hex-v374-pelican-project");
        let existing_bound = store.bind_directory(&gate, &session, &existing)?;
        assert_eq!(display_name(&existing_bound)?, "hex-v374-pelican-project");
        Ok(())
    }
}

#[cfg(test)]
mod policy {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn component_boundaries() {
        let home = Path::new("/Users/fixture");
        for p in [
            "/",
            "/System",
            "/Library/x",
            "/usr",
            "/etc/x",
            "/private/etc/x",
            "/bin",
            "/sbin/foo",
            "/var",
            "/private/var",
            "/var/db",
            "/private/var/root/x",
            "/Users/fixture",
        ] {
            assert!(!permitted(Path::new(p), home));
        }
        for p in [
            "/var/folders/demo",
            "/private/var/folders",
            "/tmp",
            "/Volumes",
            "/Users/fixture/project",
            "/usr2",
            "/private/var/db2",
        ] {
            assert!(permitted(Path::new(p), home));
        }
    }
    proptest! {
        #![proptest_config(ProptestConfig{cases:64,rng_seed:proptest::test_runner::RngSeed::Fixed(0x21512026),..Default::default()})]
        #[test]
        fn home_alias_neighbours(prefix in prop::sample::select(vec![".ssh",".aws",".gnupg",".hexagon",".kube"]),suffix in "[a-z]{1,8}"){
            let home=Path::new("/Users/fixture");
            prop_assert!(!permitted(&home.join(prefix).join(&suffix),home));
            let near=home.join(format!("{prefix}{suffix}"));prop_assert!(permitted(&near,home));
        }
    }
}

impl Store {
    /// Trusted embedded hosts use the same selection and registration as
    /// the native picker. A scope digest by itself never authorizes a path.
    pub fn bind_directory(
        &self,
        gate: &AuthGate,
        session: &Session,
        path: &Path,
    ) -> Result<WorkspaceScope> {
        let selection = gate.select(session, path.to_str().ok_or(Error::Invalid)?)?;
        self.db.write(move |db| selection.register(db))
    }
}

#[cfg(test)]
#[test]
fn native_rebind_never_revives_memory_or_pool_clients() -> Result<()> {
    use crate::{
        ids::BackendId,
        mcp::{Server, Tool},
        memory::Domain::*,
        store::Target,
    };
    use hex_core::{AutonomyLevel::*, AutonomyPolicy, sha256};
    // The native shared API consumes an actual cwd grant. Isolate cwd from
    // other tests (including parallel user-facing wire tests).
    if std::env::var_os("HX_REBIND_FIXTURE").is_none() {
        let home = tempfile::tempdir()?;
        let work = home.path().join("work");
        std::fs::create_dir(&work)?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .current_dir(work)
            .env("HOME", home.path())
            .env("HX_REBIND_FIXTURE", "1")
            .args([
                "--exact",
                "auth::workspace::native_rebind_never_revives_memory_or_pool_clients",
            ])
            .status()?;
        assert!(result.success());
        return Ok(());
    }
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path())?;
    let gate = AuthGate::new([7; 32]);
    let s = gate.session(true);
    let cwd = std::env::current_dir()?;
    let scope = store.bind_directory(&gate, &s, &cwd)?;
    let id = scope.scope_id().ok_or(Error::Invalid)?.clone();
    let digest = id
        .as_str()
        .strip_prefix("dir-")
        .ok_or(Error::Invalid)?
        .parse()
        .map_err(|_| Error::Invalid)?;
    let bot = store.bot(&[BackendId::fresh()])?;
    let grant = NativeGrant::cwd(&store)?;
    let session = store.session(Target::Direct(bot), Some(Resolved::resolve(Some(&cwd))?))?;
    grant.attach(&store, session)?;
    let m = store.memory(session, bot)?;
    let keep = m.save(Instruction, "keep", None)?;
    let one = m.save(Workspace, "visible", None)?;
    let two = m.save(Workspace, "deleted", None)?;
    m.delete(Workspace, two)?;
    let cfg=Server{program:"/usr/bin/python3".into(),args:vec!["-I".into(),"-u".into(),"-c".into(),r#"import sys,json,os
for line in sys.stdin:
 q=json.loads(line)
 if "id" not in q:continue
 v=dict(protocolVersion="2025-03-26",capabilities=dict(tools={}),serverInfo=dict(name="local",version="1")) if q['method']=='initialize' else os.getpid()
 print(json.dumps(dict(jsonrpc="2.0",id=q["id"],result=v)),flush=True)"#.into()],workspace:Some(hex_core::WorkspaceScopeId::from_digest(digest)),policy:AutonomyPolicy::new(L3,L2),rss_limit:134217728,credential:None};
    let clients = [
        store.mcp(&gate, &s, &cfg)?,
        store.shared_mcp(&gate, &s, session, &cfg)?,
    ];
    let launch = |client: &crate::mcp::Client<'_>| -> Result<_> {
        client.cache(vec![Tool {
            name: "run".into(),
            description: "fixture".into(),
            schema_sha256: sha256(b"{}").to_hex(),
            minimum_tier: 2,
        }])?;
        client.call("run", serde_json::Value::Null)?;
        client.pid()?.ok_or(Error::Stopped)
    };
    let pids = [launch(&clients[0])?, launch(&clients[1])?];
    assert_ne!(pids[0], pids[1]);
    let scope = id.clone();
    let old = store.db.write(move |db| {
        let g = generation(db, &scope)?;
        revoke(db, &scope)?;
        Ok(g)
    })?;
    let denied = || -> Result<()> {
        for c in &clients {
            assert!(c.tools().is_err());
            assert!(c.call("run", serde_json::Value::Null).is_err());
        }
        assert!(m.save(Workspace, "late", None).is_err());
        assert!(m.delete(Workspace, one).is_err());
        assert!(m.undo(Workspace, two).is_err());
        assert_eq!(
            m.search(None)?
                .into_iter()
                .map(|x| x.id)
                .collect::<Vec<_>>(),
            [keep]
        );
        Ok(())
    };
    denied()?;
    assert!(store.mcp(&gate, &s, &cfg).is_err());
    assert!(store.shared_mcp(&gate, &s, session, &cfg).is_err());
    store.bind_directory(&gate, &s, &cwd)?;
    let new = store.mcp(&gate, &s, &cfg)?;
    let fresh = launch(&new)?;
    store.mcp.evict_workspace(id.as_str(), &old)?;
    for pid in pids {
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    assert_eq!(new.pid()?, Some(fresh));
    denied()
}
