//! Local schema activation. Binary download and signature verification belong
//! to the launcher. Never fabricate a DownloadVerified event for a DB change.
pub mod extract;
pub mod fetch;
pub(crate) mod resume;
mod verify;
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
const VERSION: &str = match option_env!("HEX_APP_VERSION") {
    Some(version) => version,
    None => "4.19.0",
};
const TRIAL_TIMEOUT_MS: u64 = 30_000;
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
fn is_false(v: &bool) -> bool {
    !*v
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "phase")]
enum Phase {
    TrialPrepared {
        candidate_ver: String,
        from_ver: String,
        snapshot_dir: String,
        manifest_sha256: String,
        #[serde(default, skip_serializing_if = "is_false")]
        handoff_pending: bool,
    },
    Committed {
        active_ver: String,
        committed_at_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_rolled_back_ver: Option<String>,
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
    copy_group(dir, copy, true)
}
fn copy_group(dir: &Path, copy: Option<&Path>, durable: bool) -> Result<Group> {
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
        if durable && let Some(f) = out {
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
    prepare_for_candidate(db, snaps, cap, source, VERSION, false).map(|(phase, _)| phase)
}
fn prepare_for_candidate(
    db: &Path,
    snaps: &Path,
    cap: u64,
    source: &str,
    candidate_ver: &str,
    handoff_pending: bool,
) -> Result<(Phase, hex_protocol::UpgradeSnapshotPrecheckSummary)> {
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
    let required_u128 = SnapshotPrecheck::required_disk_bytes(size);
    if required_u128 > u128::from(free) {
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
    let safe_u64 = |n: u64| hex_protocol::SafeU64::new(n).map_err(|_| Error::Invalid);
    let required_u64 = u64::try_from(required_u128).map_err(|_| Error::Invalid)?;
    let summary = hex_protocol::UpgradeSnapshotPrecheckSummary {
        verified: true,
        main_db_bytes: safe_u64(m.main_db_bytes)?,
        required_disk_bytes: safe_u64(required_u64)?,
        available_disk_bytes: safe_u64(free)?,
        main_sha256: Some(hex_protocol::Sha256Hex::new(m.main_sha256.to_hex())),
        has_wal_digest: m.wal_sha256.is_some(),
        has_shm_digest: m.shm_sha256.is_some(),
    };
    Ok((
        Phase::TrialPrepared {
            candidate_ver: candidate_ver.into(),
            from_ver: source.into(),
            snapshot_dir,
            manifest_sha256: sha256(&bytes).to_hex(),
            handoff_pending,
        },
        summary,
    ))
}
fn restore(run: &Path, db: &Path, phase: &Phase, observer: &dyn Observer) -> Result<()> {
    let Phase::TrialPrepared {
        snapshot_dir,
        manifest_sha256,
        candidate_ver,
        from_ver,
        ..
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
    let tables = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table'")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
    for table in [
        "workspace_bindings",
        "workspace_paths",
        "workspace_path_roots",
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
        "ui_resume_state",
        "app_audit_events",
        "probe_generations",
        "probe_cache",
        "hiring_sessions",
        "hiring_candidates",
        "speech_credentials",
        "native_turns",
        "session_epoch_state",
        "epoch_rotations",
        "bot_context_epochs",
        "epoch_capsules",
        "epoch_native_bindings",
        "mcp_servers",
        "mcp_workspace_approvals",
        "user_hooks",
        "hook_workspace_approvals",
        "ask_wizards",
        "question_bubbles",
        "cli_interop_leases",
        "cli_adapter_manifests",
        "lsp_symbol_cache",
        "shadow_compaction_drafts",
        "worktree_pool_slots",
        "workspace_sets",
        "account_profiles",
    ] {
        if !tables.contains(table) {
            return Ok(true);
        }
    }
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name='resume_queue')
       OR (SELECT count(*) < 3 FROM pragma_table_info('session_drafts')
           WHERE name IN ('revision','writer_window_id','queued_messages_json'))
       OR EXISTS(SELECT 1 FROM effects e WHERE e.status='OutcomeUnknown' AND NOT EXISTS
          (SELECT 1 FROM resume_checkpoints c WHERE c.turn=e.turn_id AND c.action=e.action_key))",
        [],
        |r| r.get(0),
    )?)
}
fn inspect(db: &Connection) -> Result<bool> {
    inspect_for_version(db, VERSION)
}
fn inspect_for_version(db: &Connection, active_ver: &str) -> Result<bool> {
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
    if n != 1
        || p > hex_protocol::PROTOCOL_VERSION
        || version(&min)? > version(active_ver)?
        || e > 1
    {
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
    open_for_version(run, observer, VERSION)
}
pub fn open_for_version(run: &Path, observer: &dyn Observer, active_ver: &str) -> Result<Store> {
    validate_run(run)?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(run.join("daemon.lock"))?;
    lock.try_lock().map_err(|_| Error::Denied)?;
    locked_for_version(run, lock, observer, active_ver).map(|boot| boot.store)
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
    locked_for_version(run, lock, observer, VERSION)
}
pub(crate) fn locked_for_version(
    run: &Path,
    lock: File,
    observer: &dyn Observer,
    active_ver: &str,
) -> Result<Boot> {
    let lock = Arc::new(Lease(lock));
    let state = run.join("upgrade-state.json");
    let root = data_root(run);
    let dir = database_dir(run)?;
    let db = dir.as_path();
    // A previous rollback still requires the original DB to exist, but
    // only a matching committed candidate authorizes business recovery.
    let mut committed = false;
    let mut prior_rolled_back: Option<String> = None;
    let mut handed_off_trial: Option<Phase> = None;
    let mut initialized = checked(&state)?.is_some();
    if initialized {
        let previous: State = serde_json::from_slice(&read(&state)?).map_err(|_| Error::Invalid)?;
        if previous.schema_version != 1 {
            return Err(Error::Invalid);
        }
        match previous.phase {
            Phase::TrialPrepared {
                candidate_ver,
                from_ver,
                snapshot_dir,
                manifest_sha256,
                handoff_pending: true,
            } if candidate_ver == active_ver => {
                let active_trial = Phase::TrialPrepared {
                    candidate_ver,
                    from_ver,
                    snapshot_dir,
                    manifest_sha256,
                    handoff_pending: false,
                };
                // Flip handoff_pending -> false durably before running trial boot so
                // any mid-trial crash forces automatic restore() on the next boot.
                save(run, active_trial.clone())?;
                handed_off_trial = Some(active_trial);
            }
            p @ Phase::TrialPrepared { .. } => {
                restore(run, db, &p, observer)?;
                return Err(Error::Stopped);
            }
            Phase::Idle {
                last_outcome:
                    Some(Outcome::RolledBack {
                        failed_target_ver, ..
                    }),
            } if failed_target_ver == active_ver => return Err(Error::Stopped),
            Phase::Idle {
                last_outcome:
                    Some(Outcome::RolledBack {
                        failed_target_ver, ..
                    }),
            } => {
                prior_rolled_back = Some(failed_target_ver);
            }
            Phase::Idle { last_outcome: None } => initialized = false,
            Phase::Committed {
                active_ver: prev_ver,
                ..
            } if version(&prev_ver)? > version(active_ver)? => {
                return Err(Error::Denied);
            }
            Phase::Committed {
                active_ver: prev_ver,
                last_rolled_back_ver,
                ..
            } => {
                committed = prev_ver == active_ver;
                if committed {
                    prior_rolled_back = last_rolled_back_ver;
                }
            }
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
            copy_group(db, Some(tmp.path()), false)?;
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
        let needs_migration = inspect_for_version(&conn, active_ver)? || needs_schema(&conn)?;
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
    let (trial, phase) = if let Some(p) = handed_off_trial {
        (true, Some(p))
    } else if let Some(source) = source {
        let p = prepare(db, &root.join("snapshots"), observer.capacity(), &source)?;
        observer.reached(Window::Published)?;
        save(run, p.clone())?;
        (true, Some(p))
    } else {
        (false, None)
    };
    let active_ver_owned = active_ver.to_owned();
    let result = (|| {
        if trial {
            observer.reached(Window::Prepared)?
        }
        let store = Store::start(run, db, lock.clone())?;
        if trial {
            observer.reached(Window::Migrated)?;
            let check_ver = active_ver_owned.clone();
            store.db.call(move |db| {
                let ok: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
                if ok != "ok" || inspect_for_version(db, &check_ver)? {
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
                        active_ver: active_ver_owned,
                        committed_at_ms: now()?,
                        last_rolled_back_ver: prior_rolled_back,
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
            store.db.call(|db| {
                db.flush_prepared_statement_cache();
                Ok(db.execute_batch("PRAGMA shrink_memory;")?)
            })?;
            telemetry.actor().call(|db| {
                db.flush_prepared_statement_cache();
                Ok(db.execute_batch("PRAGMA shrink_memory;")?)
            })?;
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

pub(crate) fn last_rolled_back_version(run: &Path) -> Option<String> {
    let bytes = read(&run.join("upgrade-state.json")).ok()?;
    let state: State = serde_json::from_slice(&bytes).ok()?;
    if state.schema_version != 1 {
        return None;
    }
    match state.phase {
        Phase::Idle {
            last_outcome:
                Some(Outcome::RolledBack {
                    failed_target_ver, ..
                }),
        } => Some(failed_target_ver),
        Phase::Committed {
            last_rolled_back_ver,
            ..
        } => last_rolled_back_ver,
        _ => None,
    }
}

/// Returns the snapshot directory name referenced by `upgrade-state.json` when active or awaiting rollback.
pub(crate) fn active_snapshot_dir(run: &Path) -> Option<String> {
    let bytes = read(&run.join("upgrade-state.json")).ok()?;
    let state: State = serde_json::from_slice(&bytes).ok()?;
    if state.schema_version != 1 {
        return None;
    }
    match state.phase {
        Phase::TrialPrepared { snapshot_dir, .. } => Some(snapshot_dir),
        Phase::Idle {
            last_outcome: Some(Outcome::RolledBack { snapshot_dir, .. }),
        } => Some(snapshot_dir),
        _ => None,
    }
}

/// Flushes committed WAL frames via `PRAGMA wal_checkpoint(TRUNCATE)` strictly outside any
/// SQLite write transaction (`INV-ADE-19`), inspecting `(busy, log, checkpointed)` and
/// failing closed on SQLite errors or persistent WAL contention.
fn checkpoint_wal_truncate(store: &Store) -> Result<()> {
    const MAX_ATTEMPTS: usize = 6;
    for attempt in 0..MAX_ATTEMPTS {
        let (busy, log, checkpointed): (i64, i64, i64) = store.db.call(|db| {
            if !db.is_autocommit() {
                return Err(Error::Invalid);
            }
            let _ = db.busy_timeout(std::time::Duration::from_millis(25));
            let res = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            });
            let _ = db.busy_timeout(std::time::Duration::from_secs(5));
            Ok(res?)
        })?;
        if busy == 0 && checkpointed >= log {
            return Ok(());
        }
        if attempt + 1 < MAX_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    Err(Error::Stale)
}

/// Independently re-opens and streams SHA-256 of `path` with `O_NOFOLLOW` (`INV-ADE-19`).
fn independent_file_sha256_nofollow(path: &Path) -> Result<(u64, ContentDigest)> {
    let mut file = checked(path)?.ok_or(Error::Invalid)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = [0_u8; 65536];
    let mut bytes = 0_u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        bytes = bytes.checked_add(n as u64).ok_or(Error::Invalid)?;
    }
    let digest = ContentDigest::from_bytes(
        hash.finish()
            .as_ref()
            .try_into()
            .map_err(|_| Error::Invalid)?,
    );
    Ok((bytes, digest))
}

/// Independently re-reads on-disk snapshot files (`O_NOFOLLOW`, streaming SHA-256) against
/// `manifest.json` and evaluates `SnapshotPrecheck::verify` with the caller's truthful
/// `old_daemon_stopped` state (`INV-ADE-19`).
///
/// Refuses to report stopped-daemon handoff verified whenever `old_daemon_stopped == false`,
/// and detects any 1-byte snapshot file tamper via independent on-disk SHA-256 recomputation.
pub fn verify_snapshot_handoff(
    snapshot_dir: &Path,
    old_daemon_stopped: bool,
    cap: u64,
) -> Result<std::result::Result<SnapshotPrecheckProof, SnapshotPrecheckError>> {
    let snap_canon = snapshot_dir.canonicalize()?;
    let manifest_bytes = read(&snap_canon.join("manifest.json"))?;
    let expected_group: Group =
        serde_json::from_slice(&manifest_bytes).map_err(|_| Error::Invalid)?;
    let expected = manifest(&expected_group)?;
    let (_, main_sha256) = independent_file_sha256_nofollow(&snap_canon.join(FILES[0]))?;
    let wal_sha256 = if snap_canon.join(FILES[1]).symlink_metadata().is_ok() {
        Some(independent_file_sha256_nofollow(&snap_canon.join(FILES[1]))?.1)
    } else {
        None
    };
    let shm_sha256 = if snap_canon.join(FILES[2]).symlink_metadata().is_ok() {
        Some(independent_file_sha256_nofollow(&snap_canon.join(FILES[2]))?.1)
    } else {
        None
    };
    let disk = nix::sys::statvfs::statvfs(&snap_canon).map_err(|_| Error::Denied)?;
    let free = (disk.blocks_available() as u64)
        .saturating_mul(disk.fragment_size() as u64)
        .min(cap);
    Ok(SnapshotPrecheck::verify(
        &expected,
        &SnapshotObservedFiles {
            old_daemon_stopped,
            available_disk_bytes: free,
            main_sha256,
            wal_sha256,
            shm_sha256,
        },
    ))
}

/// Captures a transactionally-consistent online SQLite snapshot strictly outside `store.db.write`
/// (`INV-ADE-19`) using a dedicated read-only connection and `VACUUM INTO`, followed by
/// `PRAGMA integrity_check`, independent `O_NOFOLLOW` streaming SHA-256 re-verification, and
/// honest separation from stopped-daemon handoff verification (`old_daemon_stopped = false`).
fn prepare_online_snapshot_for_candidate(
    db: &Path,
    snaps: &Path,
    cap: u64,
    source: &str,
    candidate_ver: &str,
    handoff_pending: bool,
) -> Result<(Phase, hex_protocol::UpgradeSnapshotPrecheckSummary)> {
    use std::os::unix::fs::PermissionsExt;
    private(snaps)?;
    let mut size = 0_u64;
    for name in FILES {
        if let Some(f) = checked(&db.join(name))? {
            size = size
                .checked_add(f.metadata()?.len())
                .ok_or(Error::Invalid)?;
        }
    }
    let disk = nix::sys::statvfs::statvfs(snaps).map_err(|_| Error::Denied)?;
    let free = (disk.blocks_available() as u64)
        .saturating_mul(disk.fragment_size() as u64)
        .min(cap);
    let required_u128 = SnapshotPrecheck::required_disk_bytes(size);
    if required_u128 > u128::from(free) {
        return Err(Error::Exhausted);
    }
    let tmp = scratch(snaps)?;
    let tmp_canon = tmp.path().canonicalize()?;
    let dest = tmp_canon.join(FILES[0]);
    let dest_str = dest.to_str().ok_or(Error::Invalid)?;
    let db_canon = db.canonicalize()?;
    let main_src = db_canon.join(FILES[0]);
    let src_conn = Connection::open_with_flags(
        &main_src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    src_conn.execute("VACUUM INTO ?1", [dest_str])?;
    drop(src_conn);
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o600))?;
    File::open(&dest)?.sync_all()?;
    let verify_conn = Connection::open_with_flags(
        &dest,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let integrity: String = verify_conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    drop(verify_conn);
    if integrity != "ok" {
        return Err(Error::Invalid);
    }
    let written = group(&tmp_canon, None)?;
    let m = manifest(&written)?;
    let bytes = serde_json::to_vec(&written).map_err(|_| Error::Invalid)?;
    publish(tmp.path(), "manifest.json", &bytes)?;
    if read(&tmp.path().join("manifest.json"))? != bytes {
        return Err(Error::Invalid);
    }
    // Independently re-open (`O_NOFOLLOW`) and re-hash the on-disk snapshot file against the
    // published manifest rather than reusing the manifest's own digest string (`INV-ADE-19`).
    let (obs_bytes, obs_main_sha256) = independent_file_sha256_nofollow(&dest)?;
    if obs_bytes == 0 || obs_bytes != m.main_db_bytes || obs_main_sha256 != m.main_sha256 {
        return Err(Error::Invalid);
    }
    if u128::from(free) * 2 < u128::from(m.main_db_bytes) * 5 {
        return Err(Error::Exhausted);
    }
    // Honest daemon state: while online writers are live, `old_daemon_stopped == false`, so
    // stopped-daemon handoff verification MUST refuse to report stopped-daemon proof!
    let online_handoff_check = SnapshotPrecheck::verify(
        &m,
        &SnapshotObservedFiles {
            old_daemon_stopped: false,
            available_disk_bytes: free,
            main_sha256: obs_main_sha256,
            wal_sha256: None,
            shm_sha256: None,
        },
    );
    if !matches!(
        online_handoff_check,
        Err(SnapshotPrecheckError::OldDaemonStillRunning)
    ) {
        return Err(Error::Invalid);
    }
    let snapshot_dir = format!("{source}-{}", now()?);
    let path = snaps.join(&snapshot_dir);
    if path.try_exists()? {
        return Err(Error::Denied);
    }
    fs::rename(tmp.path(), path)?;
    File::open(snaps)?.sync_all()?;
    let safe_u64 = |n: u64| hex_protocol::SafeU64::new(n).map_err(|_| Error::Invalid);
    let required_u64 = u64::try_from(required_u128).map_err(|_| Error::Invalid)?;
    let summary = hex_protocol::UpgradeSnapshotPrecheckSummary {
        verified: true,
        main_db_bytes: safe_u64(m.main_db_bytes)?,
        required_disk_bytes: safe_u64(required_u64)?,
        available_disk_bytes: safe_u64(free)?,
        main_sha256: Some(hex_protocol::Sha256Hex::new(obs_main_sha256.to_hex())),
        has_wal_digest: m.wal_sha256.is_some(),
        has_shm_digest: m.shm_sha256.is_some(),
    };
    Ok((
        Phase::TrialPrepared {
            candidate_ver: candidate_ver.into(),
            from_ver: source.into(),
            snapshot_dir,
            manifest_sha256: sha256(&bytes).to_hex(),
            handoff_pending,
        },
        summary,
    ))
}

pub fn prepare_app_update_restart(
    store: &Store,
    target_version: &str,
    cap: u64,
) -> Result<hex_protocol::UpgradeSnapshotPrecheckSummary> {
    let db_dir = database_dir(&store.root)?;
    let snaps = data_root(&store.root).join("snapshots");
    checkpoint_wal_truncate(store)?;
    let (phase, summary) =
        prepare_online_snapshot_for_candidate(&db_dir, &snaps, cap, "v2", target_version, true)?;
    save(&store.root, phase)?;
    Ok(summary)
}

pub fn status(store: &Store) -> Result<hex_protocol::UpgradeStatusSnapshot> {
    status_with_runtime(store, None, None)
}

pub(crate) fn status_with_runtime(
    store: &Store,
    overlay: Option<&fetch::RuntimeOverlay>,
    current_ver_override: Option<&str>,
) -> Result<hex_protocol::UpgradeStatusSnapshot> {
    let safe_u64 = |n: u64| hex_protocol::SafeU64::new(n).map_err(|_| Error::Invalid);
    let current_version = current_ver_override.unwrap_or(VERSION).to_owned();
    let now_ms = safe_u64(now()?)?;
    if let Some(ov) = overlay {
        let (phase, updated_at_ms) = match ov {
            fetch::RuntimeOverlay::Downloading {
                target_version,
                started_at_ms,
                updated_at_ms,
                ..
            } => (
                hex_protocol::UpgradePhase::Downloading {
                    target_version: target_version.clone(),
                    started_at_ms: safe_u64(*started_at_ms)?,
                },
                safe_u64(*updated_at_ms)?,
            ),
            fetch::RuntimeOverlay::StagedVerified {
                target_version,
                binary_digest,
                updated_at_ms,
                ..
            } => (
                hex_protocol::UpgradePhase::StagedVerified {
                    target_version: target_version.clone(),
                    binary_digest: binary_digest.clone(),
                },
                safe_u64(*updated_at_ms)?,
            ),
            fetch::RuntimeOverlay::RolledBack {
                reason,
                rolled_back_at_ms,
                ..
            } => (
                hex_protocol::UpgradePhase::RolledBack {
                    restored_version: current_version.clone(),
                    reason: reason.clone(),
                    rolled_back_at_ms: safe_u64(*rolled_back_at_ms)?,
                },
                safe_u64(*rolled_back_at_ms)?,
            ),
        };
        return Ok(hex_protocol::UpgradeStatusSnapshot {
            current_version,
            phase,
            trial_timeout_ms: safe_u64(TRIAL_TIMEOUT_MS)?,
            snapshot_precheck: None,
            updated_at_ms,
        });
    }
    let path = store.root.join("upgrade-state.json");
    let Some(bytes) = checked(&path)?.map(|_| read(&path)).transpose()? else {
        return Ok(hex_protocol::UpgradeStatusSnapshot {
            current_version,
            phase: hex_protocol::UpgradePhase::Idle,
            trial_timeout_ms: safe_u64(TRIAL_TIMEOUT_MS)?,
            snapshot_precheck: None,
            updated_at_ms: now_ms,
        });
    };
    let state: State = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    if state.schema_version != 1 {
        return Err(Error::Invalid);
    }
    let (phase, trial_timeout_ms, updated_at_ms) = match state.phase {
        Phase::Committed {
            active_ver,
            committed_at_ms,
            ..
        } => {
            let ts = safe_u64(committed_at_ms)?;
            (
                hex_protocol::UpgradePhase::Committed {
                    active_version: active_ver,
                    committed_at_ms: ts,
                },
                hex_protocol::SafeU64::ZERO,
                ts,
            )
        }
        Phase::TrialPrepared {
            candidate_ver,
            snapshot_dir,
            ..
        } => {
            let ts = snapshot_dir
                .rsplit_once('-')
                .and_then(|(_, n)| n.parse::<u64>().ok())
                .map(safe_u64)
                .transpose()?
                .unwrap_or(now_ms);
            (
                hex_protocol::UpgradePhase::TrialBoot {
                    target_version: candidate_ver,
                    trial_started_at_ms: ts,
                    activation_gate_ready: false,
                },
                safe_u64(TRIAL_TIMEOUT_MS)?,
                ts,
            )
        }
        Phase::Idle {
            last_outcome: Some(Outcome::RolledBack { reason, .. }),
        } => (
            hex_protocol::UpgradePhase::RolledBack {
                restored_version: current_version.clone(),
                reason: hex_protocol::UpgradeRollbackReason::TrialFailed { detail: reason },
                rolled_back_at_ms: now_ms,
            },
            safe_u64(TRIAL_TIMEOUT_MS)?,
            now_ms,
        ),
        Phase::Idle { last_outcome: None } => (
            hex_protocol::UpgradePhase::Idle,
            safe_u64(TRIAL_TIMEOUT_MS)?,
            now_ms,
        ),
    };
    Ok(hex_protocol::UpgradeStatusSnapshot {
        current_version,
        phase,
        trial_timeout_ms,
        snapshot_precheck: None,
        updated_at_ms,
    })
}
