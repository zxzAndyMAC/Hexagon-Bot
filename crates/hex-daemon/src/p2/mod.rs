//! Host-side engines. The authenticated transport owns dispatch and event delivery.
use crate::{Error, Result};
use rusqlite::Connection;
use std::{fs::File, path::Path};

pub mod account_router;
mod cow_seed;
pub mod doctor;
pub mod lsp_mux;
pub mod repomap_service;
mod rpc_codec;
pub mod safe_clone;
pub mod secret_providers;
pub mod shadow_precompact;
pub mod verify_pulse;
pub mod workspace_set;
pub mod worktree_pool;

pub fn init_p2_tables(db: &Connection) -> Result<()> {
    crate::store::runtime::drafts::migrate(db)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS lsp_symbol_cache (
    workspace_scope_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    mtime_ns INTEGER NOT NULL,
    byte_len INTEGER NOT NULL,
    source_tier TEXT NOT NULL CHECK(source_tier IN ('l0_lexer','l1_lsp')),
    symbols_json TEXT NOT NULL,
    refs_json TEXT NOT NULL,
    approx_bytes INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (workspace_scope_id, rel_path)
);
CREATE INDEX IF NOT EXISTS lsp_symbol_cache_lru
    ON lsp_symbol_cache (workspace_scope_id, updated_at_ms ASC);
CREATE TABLE IF NOT EXISTS shadow_compaction_drafts (
    session_id TEXT NOT NULL,
    bot_id TEXT NOT NULL,
    source_through_seq INTEGER NOT NULL,
    workspace_generation INTEGER NOT NULL,
    plan_fingerprint TEXT NOT NULL,
    provider_profile TEXT NOT NULL,
    cache_expires_at_ms INTEGER NOT NULL,
    digest_json TEXT NOT NULL,
    capsule_sha256 TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, bot_id)
);
CREATE TABLE IF NOT EXISTS worktree_pool_slots (
    slot_id TEXT PRIMARY KEY NOT NULL,
    workspace_scope_id TEXT NOT NULL,
    worktree_path TEXT UNIQUE NOT NULL,
    admin_path TEXT NOT NULL,
    dev_ino_fingerprint TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('standby_warm','leased','releasing','quarantined')),
    leased_worktree_id TEXT,
    cow_seeded INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS worktree_pool_scope_state
    ON worktree_pool_slots (workspace_scope_id, state);
CREATE TABLE IF NOT EXISTS workspace_sets (
    set_id TEXT PRIMARY KEY NOT NULL,
    display_name TEXT NOT NULL,
    primary_scope_id TEXT NOT NULL,
    primary_generation TEXT NOT NULL,
    primary_dev_ino TEXT NOT NULL,
    linked_roots_json TEXT NOT NULL, -- JSON array, len <= 8, each {alias, scope_id, generation, dev_ino, read_only}
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS workspace_sets_primary
    ON workspace_sets (primary_scope_id);
CREATE TABLE IF NOT EXISTS account_profiles (
    account_id TEXT PRIMARY KEY NOT NULL,
    provider TEXT NOT NULL,
    display_label TEXT NOT NULL,
    secret_ref TEXT NOT NULL, -- keychain://... | op://... | env://... (0 plaintext)
    cli_home_rel TEXT,        -- isolated relative subdir under private root for CODEX_HOME / CLAUDE_CONFIG_DIR
    priority INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    health_state TEXT NOT NULL DEFAULT 'healthy',
    cooldown_until_ms INTEGER,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS account_profiles_provider_prio
    ON account_profiles (provider, enabled, priority ASC);
")?;
    Ok(())
}

fn sql_int(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::Invalid)
}
fn directory(path: &Path) -> Result<File> {
    if !path.is_absolute()
        || path.canonicalize()?.as_os_str() != path.as_os_str()
        || !crate::auth::workspace::allowed(path)?
    {
        return Err(Error::Denied);
    }
    crate::scm::open_dir_nofollow(path)
}

pub(crate) fn shield(dir: &File) -> Result<hex_core::PrivacyShield> {
    use nix::{errno::Errno, fcntl::AtFlags, sys::stat::fstatat};
    if matches!(
        fstatat(dir, ".hexignore", AtFlags::AT_SYMLINK_NOFOLLOW),
        Err(Errno::ENOENT)
    ) {
        return Ok(hex_core::PrivacyShield::absent());
    }
    let raw = crate::search::fs_walk::read_regular_utf8_nofollow(
        dir,
        ".hexignore",
        hex_core::MAX_HEXIGNORE_BYTES as u64,
    )
    .ok_or(Error::Denied)?;
    hex_core::PrivacyShield::from_hexignore(&raw).map_err(|_| Error::Denied)
}
fn run_child(
    cmd: std::process::Command,
    stderr: bool,
    seconds: u64,
    consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    run_cancellable(cmd, stderr, seconds, None, consume)
}
fn run_cancellable(
    mut cmd: std::process::Command,
    stderr: bool,
    seconds: u64,
    cancel: Option<&hex_agent::live::TurnCancel>,
    mut consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    use crate::platform::{Cleanup, RunRef, ready};
    use std::{
        io::{Read, pipe},
        process::Stdio,
        time::{Duration, Instant},
    };
    let (mut reader, writer) = pipe()?;
    cmd.stdin(Stdio::null());
    if stderr {
        cmd.stderr(writer).stdout(Stdio::null());
    } else {
        cmd.stdout(writer).stderr(Stdio::null());
    }
    let mut run = RunRef::launch(&mut cmd, false)?;
    drop(cmd);
    let mut buf = zeroize::Zeroizing::new([0u8; 4096]);
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return Err(Error::Stopped);
        }
        let until = if cancel.is_some() {
            end.min(Instant::now() + Duration::from_millis(100))
        } else {
            end
        };
        match ready(&reader, nix::poll::PollFlags::POLLIN, until) {
            Err(Error::Timeout) if until < end => continue,
            Ok(()) => {
                let n = reader.read(&mut *buf)?;
                if n == 0 {
                    break;
                }
                consume(&buf[..n])?;
            }
            Err(Error::Eof) => break,
            Err(e) => return Err(e),
        }
    }
    let report = run.stop();
    if report.group_cleanup != Cleanup::Confirmed
        || !report.leader_exit.is_some_and(|v| v.success())
    {
        return Err(Error::OutcomeUnknown);
    }
    Ok(())
}
