//! Local schema activation. Binary download and signature verification belong
//! to the launcher. Never fabricate a DownloadVerified event for a DB change.
pub(crate) mod resume;
use crate::{Error, Result, store::Store};
use hex_core::{ContentDigest, sha256, upgrade_recovery::*};
pub use resume::RecoveryStatus;
pub(crate) use resume::enqueue;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
const VERSION: &str = env!("CARGO_PKG_VERSION");
const FILES: [&str; 3] = ["main.sqlite", "main.sqlite-wal", "main.sqlite-shm"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Published,
    Prepared,
    Migrated,
    Validated,
    WireRecovered,
    Restoring,
    Committed,
    Claimed,
}
/// Observers can reduce available capacity or interrupt boot, never grant
/// extra space or skip the snapshot.
pub trait Observer {
    fn capacity(&self) -> u64 {
        u64::MAX
    }
    fn reached(&self, _: Window) -> Result<()> {
        Ok(())
    }
}
pub struct System;
impl Observer for System {}
#[derive(Serialize, Deserialize)]
struct State {
    schema_version: u8,
    #[serde(flatten)]
    phase: Phase,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "phase")]
enum Phase {
    TrialPrepared {
        candidate_ver: String,
        from_ver: String,
        snapshot_dir: String,
        manifest_sha256: String,
    },
    Committed {
        active_ver: String,
        committed_at_ms: u64,
    },
    Idle {
        last_outcome: Option<Outcome>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "outcome")]
enum Outcome {
    RolledBack {
        failed_target_ver: String,
        snapshot_dir: String,
        reason: String,
    },
}
pub(crate) fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Invalid)
}
pub(crate) fn data_root(run: &Path) -> &Path {
    if run.ends_with("run") {
        run.parent().unwrap_or(run)
    } else {
        run
    }
}
pub(crate) fn private(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => File::open(path.parent().ok_or(Error::Invalid)?)?.sync_all()?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let m = path.symlink_metadata()?;
    if !m.is_dir() || m.uid() != nix::unistd::geteuid().as_raw() || m.mode() & 0o777 != 0o700 {
        return Err(Error::Denied);
    }
    Ok(())
}
fn checked(path: &Path) -> Result<Option<File>> {
    match File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => {
            let m = f.metadata()?;
            if !m.is_file() || m.nlink() != 1 || m.uid() != nix::unistd::geteuid().as_raw() {
                return Err(Error::Denied);
            }
            Ok(Some(f))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn read(path: &Path) -> Result<Vec<u8>> {
    let mut buf = vec![];
    checked(path)?
        .ok_or(Error::Invalid)?
        .take(16385)
        .read_to_end(&mut buf)?;
    if buf.len() > 16384 {
        return Err(Error::Invalid);
    }
    Ok(buf)
}
fn publish(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut t = tempfile::NamedTempFile::new_in(dir)?;
    t.write_all(bytes)?;
    t.as_file().sync_all()?;
    t.persist(dir.join(name)).map_err(|e| e.error)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn save(run: &Path, phase: Phase) -> Result<()> {
    publish(
        run,
        "upgrade-state.json",
        &serde_json::to_vec(&State {
            schema_version: 1,
            phase,
        })
        .map_err(|_| Error::Invalid)?,
    )
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Entry {
    bytes: u64,
    sha256: String,
}
type Group = std::collections::BTreeMap<String, Entry>;
fn group(dir: &Path, copy: Option<&Path>) -> Result<Group> {
    let mut files = Group::new();
    for name in FILES {
        let Some(mut src) = checked(&dir.join(name))? else {
            continue;
        };
        let mut out = copy
            .map(|dir| {
                File::options()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(dir.join(name))
            })
            .transpose()?;
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buf = [0; 65536];
        let mut bytes = 0;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            bytes += n as u64;
            if let Some(f) = &mut out {
                f.write_all(&buf[..n])?
            }
        }
        if let Some(f) = out {
            f.sync_all()?
        }
        let digest = ContentDigest::from_bytes(
            hash.finish()
                .as_ref()
                .try_into()
                .map_err(|_| Error::Invalid)?,
        );
        files.insert(
            name.into(),
            Entry {
                bytes,
                sha256: digest.to_hex(),
            },
        );
    }
    Ok(files)
}
fn manifest(g: &Group) -> Result<SqliteSnapshotManifest> {
    let sum = |name: &str| {
        g.get(name)
            .map(|e| {
                e.sha256
                    .parse::<ContentDigest>()
                    .map_err(|_| Error::Invalid)
            })
            .transpose()
    };
    Ok(SqliteSnapshotManifest {
        main_db_bytes: g.get(FILES[0]).ok_or(Error::Invalid)?.bytes,
        main_sha256: sum(FILES[0])?.ok_or(Error::Invalid)?,
        wal_sha256: sum(FILES[1])?,
        shm_sha256: sum(FILES[2])?,
    })
}
fn scratch(parent: &Path) -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(parent)?)
}
fn prepare(db: &Path, snaps: &Path, cap: u64, source: &str) -> Result<Phase> {
    private(snaps)?;
    let mut size = 0_u64;
    for name in FILES {
        if let Some(f) = checked(&db.join(name))? {
            size = size
                .checked_add(f.metadata()?.len())
                .ok_or(Error::Invalid)?
        }
    }
    let disk = nix::sys::statvfs::statvfs(snaps).map_err(|_| Error::Denied)?;
    let free = (disk.blocks_available() as u64)
        .saturating_mul(disk.fragment_size() as u64)
        .min(cap);
    if SnapshotPrecheck::required_disk_bytes(size) > u128::from(free) {
        return Err(Error::Exhausted);
    }
    let tmp = scratch(snaps)?;
    let files = group(db, Some(tmp.path()))?;
    let observed = group(tmp.path(), None)?;
    if observed != files || group(db, None)? != files {
        return Err(Error::Invalid);
    }
    let m = manifest(&observed)?;
    let _proof = SnapshotPrecheck::verify(
        &manifest(&files)?,
        &SnapshotObservedFiles {
            old_daemon_stopped: true,
            available_disk_bytes: free,
            main_sha256: m.main_sha256,
            wal_sha256: m.wal_sha256,
            shm_sha256: m.shm_sha256,
        },
    )
    .map_err(|_| Error::Invalid)?;
    let bytes = serde_json::to_vec(&files).map_err(|_| Error::Invalid)?;
    publish(tmp.path(), "manifest.json", &bytes)?;
    if read(&tmp.path().join("manifest.json"))? != bytes {
        return Err(Error::Invalid);
    }
    let snapshot_dir = format!("{source}-{}", now()?);
    let path = snaps.join(&snapshot_dir);
    if path.try_exists()? {
        return Err(Error::Denied);
    }
    fs::rename(tmp.path(), path)?;
    File::open(snaps)?.sync_all()?;
    Ok(Phase::TrialPrepared {
        candidate_ver: VERSION.into(),
        from_ver: source.into(),
        snapshot_dir,
        manifest_sha256: sha256(&bytes).to_hex(),
    })
}
fn restore(run: &Path, db: &Path, phase: &Phase, observer: &dyn Observer) -> Result<()> {
    let Phase::TrialPrepared {
        snapshot_dir,
        manifest_sha256,
        candidate_ver,
        from_ver,
    } = phase
    else {
        return Err(Error::Invalid);
    };
    if !matches!(from_ver.as_str(), "v0" | "v1" | "v2")
        || !snapshot_dir
            .strip_prefix(&format!("{from_ver}-"))
            .is_some_and(|s| s.parse::<u64>().is_ok())
    {
        return Err(Error::Invalid);
    }
    let base = data_root(run).join("snapshots");
    let src = base.join(snapshot_dir);
    private(&base)?;
    private(&src)?;
    let bytes = read(&src.join("manifest.json"))?;
    if sha256(&bytes).to_hex() != *manifest_sha256 {
        return Err(Error::Invalid);
    }
    let files: Group = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    if manifest(&files)?.main_db_bytes == 0 || group(&src, None)? != files {
        return Err(Error::Invalid);
    }
    let stage = scratch(db)?;
    if group(&src, Some(stage.path()))? != files || group(stage.path(), None)? != files {
        return Err(Error::Invalid);
    }
    for name in FILES {
        checked(&db.join(name))?;
    }
    // No SQLite opens between replacements. A crash here leaves TrialPrepared
    // durable and the immutable group intact for a full retry.
    for name in FILES.into_iter().rev() {
        let path = db.join(name);
        if files.contains_key(name) {
            fs::rename(stage.path().join(name), path)?
        } else if path.try_exists()? {
            fs::remove_file(path)?
        }
        if name == FILES[1] {
            observer.reached(Window::Restoring)?
        }
    }
    File::open(db)?.sync_all()?;
    if group(db, None)? != files {
        return Err(Error::Invalid);
    }
    save(
        run,
        Phase::Idle {
            last_outcome: Some(Outcome::RolledBack {
                failed_target_ver: candidate_ver.clone(),
                snapshot_dir: snapshot_dir.clone(),
                reason: "activation interrupted or rejected".into(),
            }),
        },
    )
}
fn version(s: &str) -> Result<[u64; 3]> {
    s.split('.')
        .map(|n| n.parse().map_err(|_| Error::Invalid))
        .collect::<Result<Vec<_>>>()?
        .try_into()
        .map_err(|_| Error::Invalid)
}
// A candidate can share both semver and user_version with an earlier
// build. Detect additive migrations *before* the first writable open.
// Keep this inventory aligned with startup DDL (not lazy telemetry tables).
fn needs_schema(db: &Connection) -> Result<bool> {
    if resume::old_outbox(db)? {
        return Ok(true);
    }
    for table in [
        "workspace_bindings",
        "workspace_paths",
        "workspace_native",
        "workspace_sessions",
        "managed_worktrees",
        "shared_checkouts",
        "worktree_trash",
        "worktree_history",
        "resume_checkpoints",
        "recovery_resolutions",
        "browser_dispatch",
        "command_heads",
        "command_receipts",
        "outbox_effects",
        "message_index",
        "cleanup_barriers",
        "mcp_index",
        "wire_epoch",
        "wire_settings",
        "app_settings",
        "session_context_policy",
        "context_summaries",
        "session_handoffs",
        "tool_approvals",
        "guardian_reviews",
        "turn_spend",
        "wire_drivers",
        "wire_records",
        "services",
        "service_models",
        "route_bindings",
        "background_utility_route",
        "w3_context",
        "w3_plans",
        "w3_edits",
        "wire_timeline",
        "wire_log",
        "wire_subscriptions",
        "wire_handoff_v1",
        "wire_imports_v1",
        "live_starts",
        "live_grants",
        "group_tasks",
        "group_task_comments",
        "session_history_docs",
        "session_history_fts",
        "history_search_meta",
        "session_forks",
        "session_turn_retries",
        "daemon_outbox",
        "speculative_compactions",
        "session_drafts",
        "draft_blob_gc_candidates",
    ] {
        if !db.table_exists(None, table)? {
            return Ok(true);
        }
    }
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name='resume_queue')
       OR EXISTS(SELECT 1 FROM effects e WHERE e.status='OutcomeUnknown' AND NOT EXISTS
          (SELECT 1 FROM resume_checkpoints c WHERE c.turn=e.turn_id AND c.action=e.action_key))",
        [],
        |r| r.get(0),
    )?)
}
fn inspect(db: &Connection) -> Result<bool> {
    let v: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let app: i32 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if !(0..=2).contains(&v) || !(app == i32::from_be_bytes(*b"HXDB") || (app == 0 && v == 0)) {
        return Err(Error::Denied);
    }
    if !db.table_exists(None, "schema_meta")? {
        return Ok(true);
    }
    let (n,p,min,e):(i64,u32,String,i64)=db.query_row(
        "SELECT count(*),max(protocol_version),max(min_daemon_semver),max(app_format_epoch) FROM schema_meta",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    )?;
    if n != 1 || p > hex_protocol::PROTOCOL_VERSION || version(&min)? > version(VERSION)? || e > 1 {
        return Err(Error::Denied);
    }
    Ok(v < 2)
}
pub(crate) fn migrate(tx: &Connection) -> Result<()> {
    if inspect(tx)? {
        tx.pragma_update(None, "application_id", i32::from_be_bytes(*b"HXDB"))?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS schema_meta(protocol_version INTEGER NOT NULL,min_daemon_semver TEXT NOT NULL,app_format_epoch INTEGER NOT NULL);
 DELETE FROM schema_meta;
 CREATE UNIQUE INDEX IF NOT EXISTS singleton_header ON schema_meta((1));
 PRAGMA user_version=2;")?;
        tx.execute(
            "INSERT INTO schema_meta VALUES(?,?,1)",
            rusqlite::params![hex_protocol::PROTOCOL_VERSION, VERSION],
        )?;
    }
    resume::schema(tx)
}
fn validate_run(run: &Path) -> Result<()> {
    let path = run.canonicalize()?;
    // A direct path (including an alias) to db/ must never acquire its
    // own independent lock around the same production database.
    if !run.symlink_metadata()?.is_dir()
        || path.ends_with("db")
        || path.ends_with("run") != run.ends_with("run")
    {
        return Err(Error::Denied);
    }
    Ok(())
}
pub fn open(run: &Path, observer: &dyn Observer) -> Result<Store> {
    validate_run(run)?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(run.join("daemon.lock"))?;
    lock.try_lock().map_err(|_| Error::Denied)?;
    locked(run, lock, observer).map(|boot| boot.store)
}
// Release the advisory lock explicitly after the last writer has joined.
// Waiting for the last descriptor close can couple immediate reopen to a
// concurrent fork's inherited descriptor during the pre-exec window.
pub(crate) struct Lease(File);
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
pub(crate) struct Boot {
    pub store: Store,
    pub epoch: hex_protocol::SafeU64,
    pub enabled: bool,
    pub telemetry: crate::telemetry_store::Telemetry,
}

pub(crate) fn database_dir(run: &Path) -> Result<std::path::PathBuf> {
    validate_run(run)?;
    if !run.ends_with("run") {
        return Ok(run.to_owned());
    }
    let modern = data_root(run).join("db");
    // A sidecar alone is evidence too. Never silently split a pair across
    // roots or open a new main on top of a stranded WAL.
    let occupied = |dir: &Path| -> Result<bool> {
        let mut present = false;
        for base in ["main.sqlite", "telemetry.sqlite"] {
            for suffix in ["", "-wal", "-shm"] {
                // Telemetry may ask while the main actor is live. Avoid
                // opening and closing a second descriptor to a locked DB.
                match dir.join(format!("{base}{suffix}")).symlink_metadata() {
                    Ok(m)
                        if m.is_file()
                            && m.nlink() == 1
                            && m.uid() == nix::unistd::geteuid().as_raw() =>
                    {
                        present = true
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => (),
                    _ => return Err(Error::Denied),
                }
            }
        }
        Ok(present)
    };
    let legacy = occupied(run)?;
    if legacy && matches!(modern.symlink_metadata(),Err(e) if e.kind()==ErrorKind::NotFound) {
        return Ok(run.to_owned());
    }
    private(&modern)?;
    match (legacy, occupied(&modern)?) {
        (true, true) => Err(Error::Denied),
        (true, false) => Ok(run.to_owned()),
        _ => Ok(modern),
    }
}
pub(crate) fn locked(run: &Path, lock: File, observer: &dyn Observer) -> Result<Boot> {
    let lock = Arc::new(Lease(lock));
    let state = run.join("upgrade-state.json");
    let root = data_root(run);
    let dir = database_dir(run)?;
    let db = dir.as_path();
    // A previous rollback still requires the original DB to exist, but
    // only a matching committed candidate authorizes business recovery.
    let mut committed = false;
    let mut initialized = checked(&state)?.is_some();
    if initialized {
        let previous: State = serde_json::from_slice(&read(&state)?).map_err(|_| Error::Invalid)?;
        if previous.schema_version != 1 {
            return Err(Error::Invalid);
        }
        match previous.phase {
            p @ Phase::TrialPrepared { .. } => {
                restore(run, db, &p, observer)?;
                return Err(Error::Stopped);
            }
            Phase::Idle {
                last_outcome:
                    Some(Outcome::RolledBack {
                        failed_target_ver, ..
                    }),
            } if failed_target_ver == VERSION => return Err(Error::Stopped),
            Phase::Idle { last_outcome: None } => initialized = false,
            Phase::Committed { active_ver, .. } if version(&active_ver)? > version(VERSION)? => {
                return Err(Error::Denied);
            }
            Phase::Committed { active_ver, .. } => committed = active_ver == VERSION,
            Phase::Idle { .. } => (),
        }
    }
    let path = db.join(FILES[0]);
    let existing = checked(&path)?
        .map(|f| f.metadata())
        .transpose()?
        .is_some_and(|m| m.len() > 0);
    let wal = checked(&db.join(FILES[1]))?.is_some();
    let shm = checked(&db.join(FILES[2]))?.is_some();
    if !existing && (wal || shm || initialized) {
        return Err(Error::Denied);
    }
    let source = if existing {
        // Read-only SQLite may initialize SHM. Inspect a disposable copy when
        // sidecars exist, and immutable main alone otherwise.
        let tmp;
        let conn = if wal || shm {
            tmp = scratch(db)?;
            group(db, Some(tmp.path()))?;
            Connection::open_with_flags(
                tmp.path().join(FILES[0]),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?
        } else {
            let uri = path
                .canonicalize()?
                .to_str()
                .ok_or(Error::Invalid)?
                .replace('%', "%25")
                .replace('?', "%3F")
                .replace('#', "%23");
            Connection::open_with_flags(
                format!("file:{uri}?immutable=1"),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            )?
        };
        let needs_migration = inspect(&conn)? || needs_schema(&conn)?;
        let empty: bool =
            conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_master)", [], |r| {
                r.get(0)
            })?;
        if !empty
            && (!conn.table_exists(None, "sessions")? || !conn.table_exists(None, "memories")?)
        {
            return Err(Error::Invalid);
        }
        // The snapshot describes the source layout, not the daemon
        // semver. W1W databases without the header are contractually v0.
        if needs_migration {
            let layout: i64 = if conn.table_exists(None, "schema_meta")? {
                conn.query_row("PRAGMA user_version", [], |r| r.get(0))?
            } else {
                0
            };
            Some(format!("v{layout}"))
        } else {
            None
        }
    } else {
        None
    };
    let trial = source.is_some();
    let phase = if let Some(source) = source {
        let p = prepare(db, &root.join("snapshots"), observer.capacity(), &source)?;
        observer.reached(Window::Published)?;
        save(run, p.clone())?;
        Some(p)
    } else {
        None
    };
    let result = (|| {
        if trial {
            observer.reached(Window::Prepared)?
        }
        let store = Store::start(run, db, lock.clone())?;
        if trial {
            observer.reached(Window::Migrated)?;
            store.db.call(|db| {
                let ok: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
                if ok != "ok" || inspect(db)? {
                    return Err(Error::Invalid);
                }
                Ok(())
            })?;
        }
        // A healthy SQLite file can still have an incompatible wire schema.
        // The socket, command workers and recovery outbox remain closed.
        crate::transport::wire::prepare(&store)?;
        if trial || (existing && !committed) {
            if store.db.call(|db| needs_schema(db))? {
                return Err(Error::Invalid);
            }
            // Preparing SQL cannot detect a runtime trigger failure. Exercise
            // the identical SQLite-only transaction against an isolated copy.
            // No callbacks, outbox dispatch or writes to the live DB here.
            let tmp = scratch(db)?;
            // VACUUM INTO inherits SQLITE_OPEN_NOFOLLOW. Resolve trusted
            // parent aliases (e.g. macOS /tmp) before appending the fresh
            // basename. The run/db leaves still reject symbolic links.
            let file = tmp.path().canonicalize()?.join("probe.sqlite");
            let switched = store.db.call(move |live| {
                live.execute("VACUUM INTO ?", [file.to_str().ok_or(Error::Invalid)?])?;
                let mut probe = Connection::open(&file)?;
                probe.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF")?;
                // VACUUM INTO inherits auto_vacuum = 0 from legacy DBs; switch staging
                // copy to INCREMENTAL + VACUUM so upgraded DBs reach auto_vacuum == 2.
                if probe.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))? != 2 {
                    probe.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
                }
                let tx =
                    probe.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                crate::transport::wire::activate(&tx)?;
                tx.commit()?;
                if trial && live.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))? == 0 {
                    live.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
                    return Ok(
                        live.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))? == 2,
                    );
                }
                Ok(false)
            })?;
            if switched {
                store.db.set_incremental_vacuum_enabled(true);
            }
        }
        let telemetry = crate::telemetry_store::Telemetry::open_database(db)?;
        observer.reached(Window::Validated)?;
        Ok((store, telemetry))
    })();
    match result {
        Ok((store, telemetry)) => {
            if trial || !committed {
                save(
                    run,
                    Phase::Committed {
                        active_ver: VERSION.into(),
                        committed_at_ms: now()?,
                    },
                )?;
                observer.reached(Window::Committed)?
            }
            // Recovery is a separate, reentrant phase. Never restore over
            // committed business data on a post-commit startup failure.
            let (epoch, enabled) = crate::transport::wire::recover(&store)?;
            observer.reached(Window::WireRecovered)?;
            store.repair_memory()?;
            store.recover_moves()?;
            resume::recover(&store, observer)?;
            Ok(Boot {
                store,
                epoch,
                enabled,
                telemetry,
            })
        }
        Err(e) => {
            if let Some(p) = phase {
                restore(run, db, &p, observer)?
            }
            Err(e)
        }
    }
}

pub(crate) fn status(store: &Store) -> Result<hex_protocol::UpgradeStatusSnapshot> {
    let state: State = serde_json::from_slice(&read(&store.root.join("upgrade-state.json"))?)
        .map_err(|_| Error::Invalid)?;
    // The socket is published only after commit. The launcher does not
    // persist a trial timeout or disk precheck on a committed activation.
    let Phase::Committed {
        active_ver,
        committed_at_ms,
    } = state.phase
    else {
        return Err(Error::Stale);
    };
    if state.schema_version != 1 || active_ver != VERSION {
        return Err(Error::Stale);
    }
    let committed_at_ms =
        hex_protocol::SafeU64::new(committed_at_ms).map_err(|_| Error::Invalid)?;
    Ok(hex_protocol::UpgradeStatusSnapshot {
        current_version: VERSION.into(),
        phase: hex_protocol::UpgradePhase::Committed {
            active_version: active_ver,
            committed_at_ms,
        },
        trial_timeout_ms: hex_protocol::SafeU64::ZERO,
        snapshot_precheck: None,
        updated_at_ms: committed_at_ms,
    })
}
