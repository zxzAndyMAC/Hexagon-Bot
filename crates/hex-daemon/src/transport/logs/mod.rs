//! Closed field vocabulary for both sinks. No free-form strings, paths,
//! request IDs, raw payloads, command lines or Debug representations.
mod events;
mod files;
use super::{Error, Fence, Result, Uuid};
use crate::platform::{Phase, Startup};
pub(super) use events::{DebugEvent, Tag, sid_hash};
use hex_protocol::SafeU64;
use nix::{
    fcntl::{OFlag, openat},
    sys::stat::{Mode, mkdirat},
    unistd::geteuid,
};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::{
    fs::File,
    io::Write,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    Timeout,
    Eof,
    Denied,
    Invalid,
    Database,
    Io,
    Stale,
    Other,
}
impl From<&Error> for Failure {
    fn from(e: &Error) -> Self {
        match e {
            Error::Timeout => Self::Timeout,
            Error::Eof => Self::Eof,
            Error::Denied => Self::Denied,
            Error::Invalid => Self::Invalid,
            Error::Database(_) => Self::Database,
            Error::Io(_) => Self::Io,
            Error::Stale => Self::Stale,
            _ => Self::Other,
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Component {
    Event,
    Dispatch,
    Query,
    Command,
    Session,
    Switchover,
    Turn,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Level {
    Debug,
    Warn,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event: Option<DebugEvent>,
    ts_ms: SafeU64,
    level: Level,
    component: Component,
    session_id: Option<Uuid>,
    turn_id: Option<Uuid>,
    attempt_epoch: Option<SafeU64>,
    bot_id: Option<Uuid>,
    backend_id: Option<Uuid>,
    seq: Option<SafeU64>,
    elapsed_us: SafeU64,
    phase: Option<Phase>,
    failure: Option<Failure>,
    marks_us: Option<[u64; 12]>,
}
impl Line {
    fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(self).map_err(|_| Error::Invalid)?;
        hex_core::SecretRedactor::new()
            .inspect_bytes(&bytes)
            .map_err(|_| Error::Denied)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}
enum Source<'a> {
    Wire(Option<&'a hex_protocol::WorkspaceScopeId>),
    Native(Fence),
}
#[derive(Clone)]
pub(super) struct Logs {
    path: std::path::PathBuf,
    base: Arc<File>,
    enabled: Arc<AtomicBool>,
    event_time: Arc<Mutex<u64>>,
    lock: Arc<Mutex<()>>,
    store: super::Store,
}
fn sub(dir: &File, name: &str) -> Result<File> {
    match mkdirat(dir, name, Mode::S_IRWXU) {
        Ok(()) | Err(nix::errno::Errno::EEXIST) => {}
        Err(_) => return Err(Error::Denied),
    }
    let file = File::from(
        openat(
            dir,
            name,
            OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| Error::Denied)?,
    );
    let meta = file.metadata()?;
    if meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(Error::Denied);
    }
    Ok(file)
}
fn file(dir: &File, name: &str, flags: OFlag) -> Result<File> {
    let file = File::from(
        openat(
            dir,
            name,
            flags | OFlag::O_NONBLOCK | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(|_| Error::Denied)?,
    );
    let m = file.metadata()?;
    if m.nlink() != 1 || !m.is_file() || m.uid() != geteuid().as_raw() || m.mode() & 0o077 != 0 {
        return Err(Error::Denied);
    }
    Ok(file)
}
impl Logs {
    pub(super) fn new(root: &Path, enabled: bool, store: super::Store) -> Result<Self> {
        let root = root.canonicalize()?;
        let base = if root.ends_with(".hexagon/v2/run") {
            root.parent().ok_or(Error::Invalid)?
        } else {
            &root
        };
        let logs = Self {
            path: base.to_owned(),
            base: Arc::new(File::open(base)?),
            enabled: Arc::new(AtomicBool::new(
                enabled || std::env::var_os("HEX_DEBUG").is_some_and(|s| s == "1"),
            )),
            event_time: Default::default(),
            lock: Default::default(),
            store,
        };
        logs.reopen()?;
        Ok(logs)
    }
    // Always acquire the filesystem lock before queueing writer work.
    // A revocation waits for prior exports, then excludes every later scan.
    pub(super) fn binding_change(
        &self,
        register: Option<&hex_protocol::WorkspaceScopeId>,
    ) -> Result<std::sync::MutexGuard<'_, ()>> {
        let guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        if let Some(id) = register {
            sub(&sub(&sub(&self.base, "logs")?, "workspaces")?, id.as_str())?;
        }
        Ok(guard)
    }
    pub(super) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    pub(super) fn dispatch(&self, f: Fence, timing: &Startup, error: Option<&Error>) {
        let (phase, marks) = timing.sample();
        let Ok(ts_ms) = super::wire::now() else {
            return;
        };
        let row = Line {
            event: None,
            ts_ms,
            level: if error.is_some() {
                Level::Warn
            } else {
                Level::Debug
            },
            component: Component::Dispatch,
            session_id: Some(f.session.into()),
            turn_id: Some(f.turn.into()),
            attempt_epoch: SafeU64::new(f.epoch as u64).ok(),
            bot_id: Some(f.bot.into()),
            backend_id: Some(f.backend.into()),
            seq: None,
            elapsed_us: SafeU64::new(timing.start.elapsed().as_micros() as u64)
                .unwrap_or(SafeU64::MAX),
            phase: Some(phase),
            failure: error.map(Failure::from),
            marks_us: Some(marks),
        };
        let _ = self.write(row, Source::Native(f));
    }
    pub(super) fn trace(
        &self,
        component: Component,
        elapsed: std::time::Duration,
        session: Option<&hex_protocol::SessionSummary>,
        turn: Option<&hex_protocol::TurnSummary>,
    ) {
        if !self.enabled() {
            return;
        }
        let Ok(ts_ms) = super::wire::now() else {
            return;
        };
        let row = Line {
            event: None,
            ts_ms,
            component,
            level: Level::Debug,
            session_id: session.and_then(|s| s.session_id.as_str().parse().ok()),
            turn_id: turn.and_then(|t| t.turn_id.as_str().parse().ok()),
            attempt_epoch: turn.map(|t| t.attempt_epoch),
            bot_id: turn.and_then(|t| t.bot_id.as_str().parse().ok()),
            backend_id: turn.and_then(|t| t.backend_id.as_str().parse().ok()),
            seq: session.map(|s| s.last_seq),
            elapsed_us: SafeU64::new(elapsed.as_micros() as u64).unwrap_or(SafeU64::MAX),
            phase: None,
            failure: None,
            marks_us: None,
        };
        let _ = self.write(
            row,
            Source::Wire(session.and_then(|s| s.workspace.scope_id())),
        );
    }
}

#[cfg(test)]
#[test]
fn fix15_resync_topics_reopen_and_export() -> Result<()> {
    use hex_protocol::CommandResponse;
    let dir = tempfile::tempdir()?;
    let store = crate::store::Store::open(dir.path())?;
    let logs = Logs::new(dir.path(), true, store)?;
    let path = dir.path().join("logs/global/current.jsonl");
    let kinds = "session_timeline compose_draft backend_status usage_micro_card cua_status cua_global_status browser_status pty_output service_events model_selection quota_windows keep_awake backend_update group_tasks app_update stt_model_download active_runs hiring workspace_diagnostics";
    for kind in kinds.split_whitespace() {
        logs.event(|| {
            Some(DebugEvent::StreamResync {
                topic_kind: serde_json::from_value(kind.into()).ok()?,
                subscription_id: sid_hash("fixture"),
                cursor: 1.into(),
                head: 2.into(),
                reason: Tag::LagBudgetExceeded,
            })
        });
    }
    let raw = std::fs::read_to_string(&path)?;
    assert_eq!(raw.lines().count(), 19);
    logs.reopen()?;
    let CommandResponse::DebugBundleExported { archive_path, .. } = logs.export(None)? else {
        return Err(Error::Invalid);
    };
    assert_eq!(std::fs::read_to_string(archive_path)?, raw);
    std::fs::write(&path, raw.replace("usage_micro_card", "private_free_text"))?;
    assert!(matches!(logs.export(None), Err(Error::Denied)));
    logs.reopen()?;
    assert!(!path.exists());
    let CommandResponse::DebugBundleExported { archive_path, .. } = logs.export(None)? else {
        return Err(Error::Invalid);
    };
    assert!(std::fs::read(archive_path)?.is_empty());
    Ok(())
}
