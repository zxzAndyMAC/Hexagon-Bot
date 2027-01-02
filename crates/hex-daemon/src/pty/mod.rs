//! Pull-driven terminal. Status and shell markers are untrusted display data only.
pub mod cli_lease;
mod decode;
pub mod port_scan;
pub mod proc_host;
mod screen;

/// Strict upper bound for retained PTY output bytes during a D61 CLI lease (`4 KiB`).
pub const MAX_CLI_PTY_TAIL_BYTES: usize = 4_096;

/// Bounded ring buffer retaining at most the last `4 KiB` of raw PTY output.
#[derive(Default, Debug)]
pub struct BoundedTailRing(VecDeque<u8>);

impl BoundedTailRing {
    #[must_use]
    pub fn new() -> Self {
        Self(VecDeque::with_capacity(MAX_CLI_PTY_TAIL_BYTES))
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.len() >= MAX_CLI_PTY_TAIL_BYTES {
            self.0.clear();
            self.0
                .extend(&bytes[bytes.len() - MAX_CLI_PTY_TAIL_BYTES..]);
        } else if !bytes.is_empty() {
            let n = (self.0.len() + bytes.len()).saturating_sub(MAX_CLI_PTY_TAIL_BYTES);
            self.0.drain(..n);
            self.0.extend(bytes);
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[must_use]
    pub fn snapshot_utf8(&self) -> String {
        let (a, b) = self.0.as_slices();
        let mut raw = Vec::with_capacity(a.len() + b.len());
        raw.extend_from_slice(a);
        raw.extend_from_slice(b);
        String::from_utf8_lossy(&raw).into_owned()
    }
}

/// Verified direct-exec PTY spawn specification (strict argv array, zero `sh -c`).
#[derive(Clone, Debug)]
pub struct CliSpawnSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    pub env_allowlist: Vec<String>,
    pub title: String,
}

/// Builds a credential-free `ShellEnvPolicy` environment intersected with `env_allowlist`.
pub fn build_cli_pty_env(
    isolated_home: &Path,
    env_allowlist: &[String],
) -> Result<BTreeMap<String, String>> {
    let mut cfg = ShellEnvConfig::for_pty();
    cfg.raw_host_env = Some(Vec::new());
    for key in env_allowlist {
        if matches!(key.as_str(), "LANG" | "LC_ALL")
            && let Ok(val) = std::env::var(key)
        {
            cfg.approved_env_overrides.push((key.clone(), val));
        }
    }
    let mut env = build_sanitized_shell_env(&cfg, isolated_home, &SecretRedactor::new())?;
    env.retain(|k, _| {
        matches!(k.as_str(), "PATH" | "HOME" | "TMPDIR" | "ZDOTDIR" | "TERM")
            || (matches!(k.as_str(), "LANG" | "LC_ALL") && env_allowlist.contains(k))
    });
    Ok(env)
}

fn hardened_git_output(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ])
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| {
        let len = out.stdout.len().min(MAX_CLI_PTY_TAIL_BYTES);
        String::from_utf8_lossy(&out.stdout[..len]).trim().into()
    })
}

#[must_use]
pub fn capture_git_head(root: &Path) -> Option<String> {
    hardened_git_output(root, &["rev-parse", "HEAD"])
        .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[must_use]
pub fn capture_bounded_git_diff_stat(root: &Path, base: Option<&str>) -> String {
    match (base, capture_git_head(root).as_deref()) {
        (Some(b), Some(now)) if b != now => hardened_git_output(root, &["diff", "--stat", b]),
        _ => hardened_git_output(root, &["diff", "--stat"]),
    }
    .unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecVerifyError {
    Missing,
    NonCanonicalOrSymlink,
    Permissions,
    DigestMismatch,
}

/// Verifies an absolute, canonical, non-group/world-writable regular executable and its SHA-256.
pub fn verify_executable_sha256(
    bin_path: &str,
    expected: Option<&hex_protocol::Sha256Hex>,
) -> std::result::Result<(PathBuf, hex_core::ContentDigest), ExecVerifyError> {
    use ExecVerifyError::*;
    use std::os::unix::fs::OpenOptionsExt;
    let p = Path::new(bin_path);
    if !p.is_absolute() || bin_path.contains('\0') {
        return Err(NonCanonicalOrSymlink);
    }
    let initial = p.symlink_metadata().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Missing,
        _ => Permissions,
    })?;
    if initial.is_symlink() {
        return Err(NonCanonicalOrSymlink);
    }
    let canon = p.canonicalize().map_err(|_| Permissions)?;
    if canon.as_os_str() != p.as_os_str() {
        return Err(NonCanonicalOrSymlink);
    }
    let mut f = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&canon)
        .map_err(|_| Permissions)?;
    let m = f.metadata().map_err(|_| Permissions)?;
    let l = canon.symlink_metadata().map_err(|_| Permissions)?;
    if (initial.dev(), initial.ino()) != (m.dev(), m.ino())
        || !m.is_file()
        || m.mode() & 0o111 == 0
        || m.mode() & 0o022 != 0
        || (l.dev(), l.ino()) != (m.dev(), m.ino())
    {
        return Err(Permissions);
    }
    let stamp = |x: &std::fs::Metadata| (x.dev(), x.ino(), x.ctime(), x.ctime_nsec());
    let before = stamp(&m);
    let (mut hasher, mut buf) = (hex_core::Sha256::new(), [0u8; 32768]);
    loop {
        let n = f.read(&mut buf).map_err(|_| Permissions)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    if stamp(&f.metadata().map_err(|_| Permissions)?) != before {
        return Err(Permissions);
    }
    let digest = hasher.finalize();
    if expected.is_some_and(|e| !digest.to_hex().eq_ignore_ascii_case(e.as_str())) {
        return Err(DigestMismatch);
    }
    Ok((canon, digest))
}

/// Captures SHA-256 digests of workspace rule/instruction files for Claude rules-drift detection.
#[must_use]
pub fn capture_rules_fingerprints(root: &Path) -> Vec<(String, String)> {
    use std::os::unix::fs::OpenOptionsExt;
    const FILES: &[&str] = &[
        "CLAUDE.md",
        "AGENTS.md",
        ".claude/settings.json",
        ".hexagon/hooks.json",
        ".hexagon/rules.md",
    ];
    FILES
        .iter()
        .filter_map(|rel| {
            let f = File::options()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(root.join(rel))
                .ok()?;
            let mut buf = Vec::new();
            let ok = f.metadata().ok()?.is_file()
                && f.take(262_145).read_to_end(&mut buf).is_ok()
                && buf.len() <= 262_144;
            ok.then(|| ((*rel).into(), hex_core::sha256(&buf).to_hex()))
        })
        .collect()
}

/// Walks bounded depth (<= 4) collecting up to 32 watchable telemetry transcript files.
pub fn collect_watchable_transcripts(root: &Path, cache: &Path) -> Vec<(PathBuf, (u64, u64))> {
    fn walk(dir: &Path, cache: &Path, depth: u8, out: &mut Vec<(PathBuf, (u64, u64))>) {
        if depth == 0 || out.len() >= 32 {
            return;
        }
        for p in std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            if out.len() >= 32 {
                break;
            }
            if let Ok(m) = p.symlink_metadata() {
                if m.is_dir() {
                    walk(&p, cache, depth - 1, out);
                } else if m.is_file() && hex_telemetry::local::watchable(&p, cache) {
                    out.push((p, (m.dev(), m.ino())));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, cache, 4, &mut out);
    out.sort();
    out
}

/// Parses a structured JSON distillation response with redaction, falling back to deterministic extraction.
#[must_use]
pub fn parse_or_fallback_distill(
    raw_json: Option<&str>,
    input: &hex_core::cli_interop::DistillationInput,
    turns: u32,
) -> (Option<String>, Vec<String>, Vec<String>, bool) {
    if let Some(raw) = raw_json
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim())
    {
        let red = SecretRedactor::new();
        let list = |key: &str| {
            v[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .take(hex_protocol::MAX_CLI_RECONCILE_ITEMS)
                .map(|x| red.redact_for_diagnostic(x))
                .collect()
        };
        let goal = v["goal"].as_str().map(|g| red.redact_for_diagnostic(g));
        let auth = v["auth_changed"].as_bool().unwrap_or(false);
        return (goal, list("edits"), list("pending"), auth);
    }
    let edits = input
        .diff_stat
        .lines()
        .map(str::trim)
        .filter(|l| l.contains('|'))
        .take(hex_protocol::MAX_CLI_RECONCILE_ITEMS)
        .map(|l| l.chars().take(120).collect())
        .collect();
    let goal = input
        .pty_tail
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| {
            format!(
                "CLI ({turns} turns): {}",
                l.chars().take(120).collect::<String>()
            )
        })
        .or_else(|| Some(format!("CLI reconciled ({turns} new turns)")));
    (goal, edits, Vec::new(), false)
}
use crate::{
    Error, Result,
    auth::{AuthGate, Op, Session},
    platform::{Permit, RunRef, StopReport},
    store::Store,
};
pub use decode::*;
use hex_core::{SecretRedactor, shell_env_policy::ShellEnvPolicy};
use nix::{
    fcntl::{FcntlArg, FdFlag, OFlag, fcntl},
    pty::openpty,
    sys::termios::{self, LocalFlags, SetArg},
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::File,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Allowlisted canonical shell paths permitted for interactive PTY sessions (`P0-4`, `INV-ADE-07`).
pub const ALLOWLISTED_INTERACTIVE_SHELLS: &[&str] = &[
    "/bin/zsh",
    "/bin/bash",
    "/bin/sh",
    "/opt/homebrew/bin/zsh",
    "/opt/homebrew/bin/bash",
    "/opt/homebrew/bin/fish",
];

/// Host-policy configuration for `ShellEnvPolicy` sanitized environment construction (`INV-ADE-07`).
#[derive(Clone, Debug)]
pub struct ShellEnvConfig {
    pub extra_trusted_path_dirs: Vec<String>,
    pub approved_env_overrides: Vec<(String, String)>,
    pub approved_docker_host: Option<String>,
    pub raw_host_env: Option<Vec<(String, String)>>,
    pub term: String,
    pub force_lc_all_c: bool,
}

impl Default for ShellEnvConfig {
    fn default() -> Self {
        Self {
            extra_trusted_path_dirs: Vec::new(),
            approved_env_overrides: Vec::new(),
            approved_docker_host: None,
            raw_host_env: None,
            term: "dumb".to_owned(),
            force_lc_all_c: true,
        }
    }
}

impl ShellEnvConfig {
    pub fn for_pty() -> Self {
        Self {
            term: "xterm-256color".to_owned(),
            force_lc_all_c: false,
            ..Self::default()
        }
    }
}

/// Input specification for starting a managed background dev server (`P0-3`).
#[derive(Clone)]
pub struct StartProcRequest {
    pub session_id: hex_protocol::SessionId,
    pub workspace_scope_id: hex_protocol::WorkspaceScopeId,
    pub generation: String,
    pub cwd: PathBuf,
    pub cwd_rel: Option<String>,
    pub command: String,
    pub ready_pattern: Option<String>,
    pub port_hint: Option<u16>,
    pub env_config: ShellEnvConfig,
    pub secret_canaries: Vec<String>,
}

/// Output returned immediately by `ManagedProcHost::start_process`.
#[derive(Clone, Debug)]
pub struct StartProcOutcome {
    pub process: hex_protocol::ManagedProcessSummary,
    pub initial_log: String,
    pub ready: bool,
}

/// Incremental redacted log slice returned by `ManagedProcHost::read_log`.
#[derive(Clone, Debug)]
pub struct ProcLogSlice {
    pub session_id: hex_protocol::SessionId,
    pub proc_id: hex_protocol::ManagedProcessId,
    pub cursor: hex_protocol::SafeU64,
    pub next_cursor: hex_protocol::SafeU64,
    pub dropped_bytes: hex_protocol::SafeU64,
    pub log_chunk: String,
    pub redacted: bool,
    pub eof: bool,
}

/// Outcome returned by `ManagedProcHost::stop_process`.
#[derive(Clone, Debug)]
pub struct StopProcOutcome {
    pub session_id: hex_protocol::SessionId,
    pub proc_id: hex_protocol::ManagedProcessId,
    pub cleanup: hex_protocol::ProcessCleanupStatus,
    pub stopped_at_ms: hex_protocol::SafeU64,
}

pub(super) struct ProcSlotMeta {
    pub proc_id: hex_protocol::ManagedProcessId,
    pub run_ref_id: String,
    pub session_id: hex_protocol::SessionId,
    pub workspace_scope_id: hex_protocol::WorkspaceScopeId,
    pub generation: String,
    pub owner_generation: u64,
    pub command_preview: String,
    pub cwd_rel: Option<String>,
    pub port_hint: Option<u16>,
    pub started_at_ms: hex_protocol::SafeU64,
}

impl ProcSlotMeta {
    pub fn from_req(
        req: &StartProcRequest,
        cmd_trim: &str,
        owner_generation: u64,
        started_at_ms: hex_protocol::SafeU64,
    ) -> Self {
        Self {
            proc_id: hex_protocol::ManagedProcessId::new(Uuid::now_v7().to_string()),
            run_ref_id: format!("run-{}", Uuid::now_v7()),
            session_id: req.session_id.clone(),
            workspace_scope_id: req.workspace_scope_id.clone(),
            generation: req.generation.clone(),
            owner_generation,
            command_preview: sanitize_proc_preview(cmd_trim, &req.secret_canaries),
            cwd_rel: req.cwd_rel.clone(),
            port_hint: req.port_hint,
            started_at_ms,
        }
    }

    pub fn summary(
        &self,
        status: hex_protocol::ManagedProcessStatus,
        exit_code: Option<i32>,
        updated_at_ms: hex_protocol::SafeU64,
        listening_ports: Vec<u16>,
    ) -> hex_protocol::ManagedProcessSummary {
        hex_protocol::ManagedProcessSummary {
            proc_id: self.proc_id.clone(),
            session_id: self.session_id.clone(),
            workspace_scope_id: self.workspace_scope_id.clone(),
            run_ref_id: self.run_ref_id.clone(),
            command_preview: self.command_preview.clone(),
            cwd_rel: self.cwd_rel.clone(),
            status,
            port_hint: self.port_hint,
            listening_ports,
            exit_code,
            started_at_ms: self.started_at_ms,
            updated_at_ms,
        }
    }
}

pub(super) fn now_ms() -> Result<hex_protocol::SafeU64> {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis() as u64;
    hex_protocol::SafeU64::new(ms).map_err(|_| Error::Invalid)
}

pub(super) fn sanitize_proc_preview(cmd: &str, canaries: &[String]) -> String {
    let mut redactor = SecretRedactor::new();
    for c in canaries {
        redactor.register_canary(c.clone());
    }
    let clean = redact_text_ansi_aware(&redactor, cmd);
    if clean.len() <= 160 {
        clean
    } else {
        clean[..clean.floor_char_boundary(160)].to_owned()
    }
}

pub(super) fn check_port_hint_available(port: u16) -> Result<()> {
    if port == 0 {
        return Err(Error::Invalid);
    }
    match std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => drop(listener),
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(Error::Rpc(hex_protocol::ErrorCode::Conflict));
        }
        Err(_) => return Err(Error::Rpc(hex_protocol::ErrorCode::Conflict)),
    }
    match std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)) {
        Ok(listener) => drop(listener),
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(Error::Rpc(hex_protocol::ErrorCode::Conflict));
        }
        // Ignore IPv6 unavailable on IPv4-only environments; AddrInUse fails closed above.
        Err(_) => {}
    }
    Ok(())
}

pub(super) fn validate_start_proc_req(req: &StartProcRequest) -> Result<&str> {
    let cmd_trim = req.command.trim();
    let bad_cmd = cmd_trim.is_empty()
        || req.command.len() > hex_protocol::MAX_MANAGED_PROCESS_COMMAND_BYTES
        || req.command.contains('\0');
    let bad_pat = req.ready_pattern.as_deref().is_some_and(|p| {
        p.is_empty()
            || p.len() > hex_protocol::MAX_MANAGED_PROCESS_READY_PATTERN_BYTES
            || p.contains('\0')
    });
    if bad_cmd || bad_pat {
        return Err(Error::Invalid);
    }
    if let Some(port) = req.port_hint {
        check_port_hint_available(port)?;
    }
    Ok(cmd_trim)
}

pub(super) fn stop_managed_run(
    mut run: RunRef,
    ring: &Mutex<RedactedRing>,
    grace: Duration,
) -> (hex_protocol::ProcessCleanupStatus, Option<i32>) {
    let pgid = run.owned_group();
    if pgid > 1 {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pgid),
            nix::sys::signal::Signal::SIGTERM,
        );
        let until = Instant::now() + grace;
        while Instant::now() < until && !ring.lock().is_ok_and(|r| r.eof) {
            thread::sleep(Duration::from_millis(20));
        }
    }
    let report = run.stop();
    let cleanup = match report.group_cleanup {
        crate::platform::Cleanup::Confirmed => hex_protocol::ProcessCleanupStatus::Confirmed,
        crate::platform::Cleanup::Partial => hex_protocol::ProcessCleanupStatus::Partial,
        crate::platform::Cleanup::Unknown => hex_protocol::ProcessCleanupStatus::Unknown,
    };
    (cleanup, report.leader_exit.and_then(|s| s.code()))
}

pub(super) fn spawn_managed_child(
    req: &StartProcRequest,
) -> Result<(
    RunRef,
    std::io::PipeReader,
    SecretRedactor,
    tempfile::TempDir,
)> {
    let isolated_home = tempfile::Builder::new()
        .prefix("hex-proc-home-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let mut redactor = SecretRedactor::new();
    for c in &req.secret_canaries {
        redactor.register_canary(c.clone());
    }
    let env_map = build_sanitized_shell_env(&req.env_config, isolated_home.path(), &redactor)?;
    let (reader, writer) = std::io::pipe()?;
    let writer_err = writer.try_clone()?;
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", &req.command])
        .current_dir(&req.cwd)
        .env_clear()
        .envs(&env_map)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(writer))
        .stderr(std::process::Stdio::from(writer_err));
    let run = RunRef::launch(&mut cmd, false)?;
    Ok((run, reader, redactor, isolated_home))
}

pub(super) struct SlotState {
    pub status: hex_protocol::ManagedProcessStatus,
    pub spawning: bool,
    pub stop_requested: bool,
    pub terminal: bool,
    pub cleanup: Option<hex_protocol::ProcessCleanupStatus>,
    pub exit_code: Option<i32>,
    pub updated_at_ms: hex_protocol::SafeU64,
    pub run: Option<RunRef>,
    pub isolated_home: Option<tempfile::TempDir>,
    pub reader: Option<thread::JoinHandle<()>>,
}

pub(super) struct ProcSlot {
    pub meta: ProcSlotMeta,
    pub pid: std::sync::atomic::AtomicU64,
    pub pgid: std::sync::atomic::AtomicU64,
    pub state: Mutex<SlotState>,
    pub terminal_cv: std::sync::Condvar,
    pub ring: Mutex<RedactedRing>,
    pub ready_signal: (Mutex<bool>, std::sync::Condvar),
}

impl ProcSlot {
    pub fn new(meta: ProcSlotMeta, ring_cap: usize) -> Self {
        let started_at_ms = meta.started_at_ms;
        Self {
            meta,
            pid: std::sync::atomic::AtomicU64::new(0),
            pgid: std::sync::atomic::AtomicU64::new(0),
            state: Mutex::new(SlotState {
                status: hex_protocol::ManagedProcessStatus::Starting,
                spawning: true,
                stop_requested: false,
                terminal: false,
                cleanup: None,
                exit_code: None,
                updated_at_ms: started_at_ms,
                run: None,
                isolated_home: None,
                reader: None,
            }),
            terminal_cv: std::sync::Condvar::new(),
            ring: Mutex::new(RedactedRing::new(ring_cap)),
            ready_signal: (Mutex::new(false), std::sync::Condvar::new()),
        }
    }

    pub fn is_active(&self) -> bool {
        use hex_protocol::ManagedProcessStatus as S;
        self.state.lock().is_ok_and(|s| {
            !s.terminal && matches!(s.status, S::Starting | S::Running | S::Ready | S::Stopping)
        })
    }

    pub fn summary(&self, listening_ports: Vec<u16>) -> hex_protocol::ManagedProcessSummary {
        let (status, exit_code, updated_at_ms) = self.state.lock().map_or(
            (
                hex_protocol::ManagedProcessStatus::Failed,
                None,
                self.meta.started_at_ms,
            ),
            |s| (s.status, s.exit_code, s.updated_at_ms),
        );
        self.meta
            .summary(status, exit_code, updated_at_ms, listening_ports)
    }

    pub fn mark_ready(&self) {
        use hex_protocol::ManagedProcessStatus as S;
        if let Ok(mut st) = self.state.lock()
            && !st.stop_requested
            && !st.terminal
            && matches!(st.status, S::Starting | S::Running)
        {
            st.status = S::Ready;
        }
        if let Ok(mut flag) = self.ready_signal.0.lock() {
            *flag = true;
            self.ready_signal.1.notify_all();
        }
    }

    pub fn finish_terminal(
        &self,
        status: hex_protocol::ManagedProcessStatus,
        cleanup: hex_protocol::ProcessCleanupStatus,
        exit_code: Option<i32>,
    ) {
        if let Ok(mut st) = self.state.lock() {
            st.spawning = false;
            st.terminal = true;
            st.cleanup = Some(cleanup);
            st.exit_code = exit_code.or(st.exit_code);
            st.isolated_home.take();
            st.status = status;
            if let Ok(ts) = now_ms() {
                st.updated_at_ms = ts;
            }
        }
        self.terminal_cv.notify_all();
    }

    pub fn stop_internal(&self, grace: Duration) -> hex_protocol::ProcessCleanupStatus {
        use hex_protocol::{ManagedProcessStatus as S, ProcessCleanupStatus as C};
        let (run_opt, reader_opt) = {
            let Ok(mut st) = self.state.lock() else {
                return C::Unknown;
            };
            if st.terminal {
                return st.cleanup.unwrap_or(C::Unknown);
            }
            st.stop_requested = true;
            if matches!(st.status, S::Starting | S::Running | S::Ready) {
                st.status = S::Stopping;
            }
            if st.spawning {
                let wait = grace + Duration::from_secs(2);
                let Ok((waited, _)) = self
                    .terminal_cv
                    .wait_timeout_while(st, wait, |s| s.spawning && !s.terminal)
                else {
                    return C::Unknown;
                };
                st = waited;
                if st.terminal {
                    return st.cleanup.unwrap_or(C::Unknown);
                }
                if st.spawning {
                    return C::Unknown;
                }
            }
            (st.run.take(), st.reader.take())
        };
        let (cleanup, code) = match run_opt {
            Some(run) => stop_managed_run(run, &self.ring, grace),
            None => {
                if let Ok(s) = self.state.lock()
                    && s.terminal
                {
                    return s.cleanup.unwrap_or(C::Unknown);
                }
                (C::Unknown, None)
            }
        };
        if let Some(t) = reader_opt {
            let _ = t.join();
        }
        self.finish_terminal(S::Terminated, cleanup, code);
        cleanup
    }
}

fn is_safe_trusted_dir(dir: &Path) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let Ok(canon) = dir.canonicalize() else {
        return false;
    };
    canon == dir && meta.permissions().mode() & 0o002 == 0
}

/// Resolves and verifies an allowlisted canonical interactive shell binary (`P0-4`, `INV-ADE-07`).
pub fn resolve_interactive_shell(preferred: Option<&str>) -> Result<PathBuf> {
    let env_shell = std::env::var("SHELL").ok();
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(p) = preferred {
        candidates.push(p);
    } else if let Some(s) = env_shell.as_deref() {
        candidates.push(s);
    }
    candidates.extend_from_slice(ALLOWLISTED_INTERACTIVE_SHELLS);
    let uid = nix::unistd::geteuid().as_raw();
    for raw in candidates {
        if !ALLOWLISTED_INTERACTIVE_SHELLS.contains(&raw) {
            continue;
        }
        let path = Path::new(raw);
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(canon) = path.canonicalize() else {
            continue;
        };
        if canon.as_path() != path {
            continue;
        }
        let mode = meta.permissions().mode();
        let owner_ok = meta.uid() == 0 || meta.uid() == uid;
        if owner_ok && (mode & 0o111 != 0) && (mode & 0o022 == 0) {
            return Ok(canon);
        }
    }
    Err(Error::Denied)
}

/// Rebuilds a deterministic, credential-free toolchain environment using A2 `ShellEnvPolicy`
/// plus isolated `HOME`/`TMPDIR`/`ZDOTDIR` (`P0-3`, `P0-4`, `INV-ADE-07`).
pub fn build_sanitized_shell_env(
    cfg: &ShellEnvConfig,
    isolated_home: &Path,
    redactor: &SecretRedactor,
) -> Result<BTreeMap<String, String>> {
    const SYSTEM_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
    const ALLOWED_KEYS: &[&str] = &[
        "CARGO_HOME",
        "RUSTUP_HOME",
        "GOPATH",
        "GOMODCACHE",
        "NVM_DIR",
        "VOLTA_HOME",
        "PYENV_ROOT",
        "VIRTUAL_ENV",
        "LANG",
        "LC_ALL",
    ];

    let raw_env: Vec<(String, String)> = match &cfg.raw_host_env {
        Some(items) => items.clone(),
        None => std::env::vars().collect(),
    };

    let mut trusted_dirs: Vec<String> = Vec::new();
    for &sys in SYSTEM_DIRS {
        if is_safe_trusted_dir(Path::new(sys)) {
            trusted_dirs.push(sys.to_owned());
        }
    }
    if let Some(real_home) = raw_env
        .iter()
        .find(|(k, _)| k == "HOME")
        .map(|(_, v)| PathBuf::from(v))
    {
        for rel in [".cargo/bin", "go/bin", ".volta/bin", ".local/bin"] {
            let candidate = real_home.join(rel);
            if is_safe_trusted_dir(&candidate)
                && let Some(s) = candidate.to_str()
                && !trusted_dirs.iter().any(|d| d == s)
            {
                trusted_dirs.push(s.to_owned());
            }
        }
    }
    for extra in &cfg.extra_trusted_path_dirs {
        let p = Path::new(extra);
        if is_safe_trusted_dir(p) && !trusted_dirs.iter().any(|d| d == extra) {
            trusted_dirs.push(extra.clone());
        }
    }

    let mut approved_owned: Vec<(String, String)> = Vec::new();
    for (k, v) in &cfg.approved_env_overrides {
        if ALLOWED_KEYS.contains(&k.as_str()) {
            approved_owned.push((k.clone(), v.clone()));
        }
    }
    for (k, v) in &raw_env {
        if ALLOWED_KEYS.contains(&k.as_str()) && !approved_owned.iter().any(|(ak, _)| ak == k) {
            approved_owned.push((k.clone(), v.clone()));
        }
    }

    let mut input_owned: Vec<(String, String)> = raw_env;
    for (k, v) in &cfg.approved_env_overrides {
        if !input_owned.iter().any(|(ik, _)| ik == k) {
            input_owned.push((k.clone(), v.clone()));
        }
    }
    if !cfg.extra_trusted_path_dirs.is_empty()
        || !input_owned
            .iter()
            .any(|(k, v)| k == "PATH" && !v.is_empty())
    {
        let mut combined_path = if cfg.extra_trusted_path_dirs.is_empty() {
            trusted_dirs.join(":")
        } else {
            cfg.extra_trusted_path_dirs.join(":")
        };
        if let Some((_, existing)) = input_owned.iter().find(|(k, _)| k == "PATH")
            && !existing.is_empty()
        {
            combined_path.push(':');
            combined_path.push_str(existing);
        }
        input_owned.retain(|(k, _)| k != "PATH");
        input_owned.push(("PATH".to_owned(), combined_path));
    }

    let trusted_refs: Vec<&str> = trusted_dirs.iter().map(String::as_str).collect();
    let approved_refs: Vec<(&str, &str)> = approved_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let input_refs: Vec<(&str, &str)> = input_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let policy = ShellEnvPolicy {
        trusted_path_dirs: &trusted_refs,
        approved_values: &approved_refs,
        approved_docker_host: cfg.approved_docker_host.as_deref(),
        redactor,
    };
    let mut env = match policy.rebuild(&input_refs) {
        Ok(map) => map,
        Err(_) => {
            let fallback_path = trusted_dirs.join(":");
            let mut fallback_inputs: Vec<(&str, &str)> =
                Vec::with_capacity(approved_refs.len() + 1);
            fallback_inputs.push(("PATH", fallback_path.as_str()));
            fallback_inputs.extend(approved_refs.iter().copied());
            policy
                .rebuild(&fallback_inputs)
                .map_err(|_| Error::Denied)?
        }
    };

    let home_str = isolated_home.to_str().ok_or(Error::Invalid)?.to_owned();
    env.insert("HOME".to_owned(), home_str.clone());
    env.insert("TMPDIR".to_owned(), home_str.clone());
    env.insert("ZDOTDIR".to_owned(), home_str);
    env.insert("ENV".to_owned(), String::new());
    env.insert("BASH_ENV".to_owned(), String::new());
    env.insert("TERM".to_owned(), cfg.term.clone());
    if cfg.force_lc_all_c && !env.contains_key("LC_ALL") {
        env.insert("LC_ALL".to_owned(), "C".to_owned());
    }
    Ok(env)
}

type Master = Arc<Mutex<Option<File>>>;
pub struct Input(std::sync::Weak<Mutex<Option<File>>>);
impl Input {
    pub(crate) fn resize(&self, size: hex_protocol::PtyDimensions) -> Result<()> {
        let owner = self.0.upgrade().ok_or(Error::Stopped)?;
        let fd = owner
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_clone()?;
        // nix has no safe TIOCSWINSZ wrapper. Use the system utility on a
        // duplicate master, never a path or a command supplied by the shell.
        let status = Command::new("/bin/stty")
            .env_clear()
            .args([
                "rows",
                &size.rows.to_string(),
                "cols",
                &size.cols.to_string(),
            ])
            .stdin(fd)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::Stopped)
        }
    }
    /// Independent O_NONBLOCK lane. Never queues input for later delivery.
    /// Widened from `512 B` to `MAX_PTY_INPUT_BYTES` (`16 KiB`, `P0-4`, `INV-ADE-13`).
    pub fn send(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > hex_protocol::MAX_PTY_INPUT_BYTES {
            return Err(Error::Invalid);
        }
        let owner = self.0.upgrade().ok_or(Error::Stopped)?;
        let mut fd = owner.lock().map_err(|_| Error::Stopped)?;
        let n = fd.as_mut().ok_or(Error::Stopped)?.write(bytes)?;
        if n != bytes.len() {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }

    pub(crate) fn send_partial(&self, bytes: &[u8]) -> Result<usize> {
        if bytes.is_empty() || bytes.len() > hex_protocol::MAX_PTY_INPUT_BYTES {
            return Err(Error::Invalid);
        }
        let owner = self.0.upgrade().ok_or(Error::Stopped)?;
        let mut fd = owner.lock().map_err(|_| Error::Stopped)?;
        let n = fd.as_mut().ok_or(Error::Stopped)?.write(bytes)?;
        Ok(n)
    }
}

pub struct RestoredReadonly {
    pub text: String,
}
fn history(store: &Store) -> Result<rusqlite::Connection> {
    use rusqlite::OpenFlags as F;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let root = crate::upgrade::data_root(&store.root);
    let parent = root.symlink_metadata()?;
    let uid = nix::unistd::geteuid().as_raw();
    if !parent.is_dir() || parent.uid() != uid || parent.mode() & 0o7777 != 0o700 {
        return Err(Error::Denied);
    }
    let path = root.canonicalize()?.join("terminal.sqlite");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.uid() != uid || m.mode() & 0o7777 != 0o600 {
        return Err(Error::Denied);
    }
    let db = rusqlite::Connection::open_with_flags(
        &path,
        F::SQLITE_OPEN_READ_WRITE | F::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(500))?;
    let opened = path.symlink_metadata()?;
    if (m.dev(), m.ino()) != (opened.dev(), opened.ino()) {
        return Err(Error::Denied);
    }
    if db.query_row("SELECT count(*) = 0 FROM sqlite_master", [], |r| {
        r.get::<_, bool>(0)
    })? {
        db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
    }
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
    )?;
    if db.query_row("PRAGMA trusted_schema", [], |r| r.get::<_, bool>(0))?
        || db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))? != "wal"
        || db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))? != 2
    {
        return Err(Error::Denied);
    }
    db.execute_batch("CREATE TABLE IF NOT EXISTS tails(id BLOB PRIMARY KEY, text TEXT NOT NULL CHECK(length(CAST(text AS BLOB))<=65536));")?;
    Ok(db)
}
impl RestoredReadonly {
    pub fn load(
        store: &Store,
        gate: &AuthGate,
        s: &Session,
        id: Uuid,
        permit: Permit,
    ) -> Result<Self> {
        gate.consume(s, id, Op::Read, permit)?;
        let text =
            history(store)?.query_row("SELECT text FROM tails WHERE id=?", [id], |r| r.get(0))?;
        Ok(Self { text })
    }
}
#[derive(Default)]
struct Scroll {
    line: Vec<u8>,
    rows: VecDeque<String>,
    size: usize,
    overflow: bool,
}
impl Scroll {
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            match b {
                b'\n' => {
                    if !self.overflow
                        && let Ok(line) = std::str::from_utf8(&self.line)
                        && crate::memory::validate(line).is_ok()
                    {
                        self.size += line.len() + 1;
                        self.rows.push_back(line.to_owned());
                        while self.size > 65536 || self.rows.len() > 1024 {
                            if let Some(old) = self.rows.pop_front() {
                                self.size -= old.len() + 1
                            }
                        }
                    }
                    self.line.clear();
                    self.overflow = false;
                }
                b'\r' => {}
                _ if self.line.len() < 8192 => self.line.push(b),
                _ => self.overflow = true,
            }
        }
    }
    fn snapshot(&self) -> String {
        self.rows.iter().fold(String::new(), |mut a, l| {
            a.push_str(l);
            a.push('\n');
            a
        })
    }
}
struct Writer {
    tx: mpsc::SyncSender<String>,
    join: thread::JoinHandle<Result<()>>,
}
impl Writer {
    fn start(store: &Store, id: Uuid) -> Result<Self> {
        let mut db = history(store)?;
        let (tx, rx) = mpsc::sync_channel::<String>(1);
        let join = thread::Builder::new()
            .name("terminal-history".into())
            .spawn(move || {
                for text in rx {
                    let t =
                        db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    t.execute(
                        "INSERT OR REPLACE INTO tails VALUES(?,?)",
                        rusqlite::params![id, text],
                    )?;
                    t.execute(
                        "DELETE FROM tails WHERE rowid NOT IN
     (SELECT rowid FROM tails ORDER BY rowid DESC LIMIT 64)",
                        [],
                    )?;
                    t.commit()?;
                }
                Ok(())
            })?;
        Ok(Self { tx, join })
    }
}
// script(1) creates a second session. Its outer child PID stays reserved until RunRef waits.
#[derive(Default)]
struct PtyChildren {
    members: BTreeMap<i32, (i32, i32, String)>, // PGID, SID, start time
    groups: std::collections::BTreeSet<i32>,
}

impl PtyChildren {
    fn snapshot() -> Result<BTreeMap<i32, (i32, i32, String)>> {
        let out = Command::new("/bin/ps")
            .env_clear()
            .env("LC_ALL", "C")
            .args(["-axo", "pid=,ppid=,pgid=,lstart="])
            .output()?;
        if !out.status.success() {
            return Err(Error::OutcomeUnknown);
        }
        std::str::from_utf8(&out.stdout)
            .map_err(|_| Error::Invalid)?
            .lines()
            .map(|line| {
                let mut parts = line.split_ascii_whitespace();
                let mut number = || {
                    parts
                        .next()
                        .and_then(|p| p.parse().ok())
                        .ok_or(Error::Invalid)
                };
                let (pid, parent, group) = (number()?, number()?, number()?);
                let start = parts.collect::<Vec<_>>().join(" ");
                if start.is_empty() {
                    return Err(Error::Invalid);
                }
                Ok((pid, (parent, group, start)))
            })
            .collect()
    }

    fn capture(script: i32) -> Result<Self> {
        use nix::unistd::{Pid, getpgrp, getpid, getsid};
        let me = getpid().as_raw();
        let daemon_pgid = getpgrp().as_raw();
        let mut owned = Self::default();
        let rows = Self::snapshot()?;
        if script <= 1
            || script == me
            || script == daemon_pgid
            || !rows
                .get(&script)
                .is_some_and(|(parent, pg, _)| *parent == me && *pg == script)
        {
            return Ok(owned);
        }
        let mut stack = vec![script];
        while let Some(parent) = stack.pop() {
            for (&pid, (ppid, pgid, start)) in &rows {
                if *ppid != parent
                    || pid <= 1
                    || pid == me
                    || pid == script
                    || owned.members.contains_key(&pid)
                {
                    continue;
                }
                if *pgid <= 1 || *pgid == daemon_pgid || *pgid == script {
                    continue;
                }
                let Ok(sid) = getsid(Some(Pid::from_raw(pid))) else {
                    continue;
                };
                owned
                    .members
                    .insert(pid, (*pgid, sid.as_raw(), start.clone()));
                stack.push(pid);
            }
        }
        for &(pgid, sid, _) in owned.members.values() {
            if pgid > 1
                && pgid != daemon_pgid
                && pgid != script
                && owned.members.contains_key(&sid)
                && owned.members.contains_key(&pgid)
                && rows
                    .iter()
                    .all(|(pid, (_, g, _))| *g != pgid || owned.members.contains_key(pid))
            {
                owned.groups.insert(pgid);
            }
        }
        Ok(owned)
    }

    fn stop(&self) -> Result<()> {
        use nix::{
            errno::Errno,
            sys::signal::{Signal, kill, killpg},
            unistd::{Pid, getpgid, getpgrp, getsid},
        };
        let gone = || {
            self.members
                .keys()
                .all(|&pid| kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH))
                && self
                    .groups
                    .iter()
                    .all(|&g| killpg(Pid::from_raw(g), None) == Err(Errno::ESRCH))
        };
        for (signal, wait) in [(Signal::SIGTERM, 100), (Signal::SIGKILL, 600)] {
            if gone() {
                return Ok(());
            }
            // Revalidate both the process incarnation and group membership after hangup/reparenting.
            let current = Self::snapshot()?;
            let valid = |pid: &i32| {
                self.members.get(pid).is_some_and(|(group, sid, start)| {
                    let target = Pid::from_raw(*pid);
                    *group > 1
                        && *group != getpgrp().as_raw()
                        && *pid > 1
                        && target != nix::unistd::getpid()
                        && current
                            .get(pid)
                            .is_some_and(|(_, g, t)| g == group && t == start)
                        && getpgid(Some(target)) == Ok(Pid::from_raw(*group))
                        && getsid(Some(target)) == Ok(Pid::from_raw(*sid))
                })
            };
            let mut signalled = std::collections::BTreeSet::new();
            for &pgid in &self.groups {
                if pgid > 1
                    && pgid != getpgrp().as_raw()
                    && valid(&pgid)
                    && current
                        .iter()
                        .all(|(pid, (_, g, _))| *g != pgid || valid(pid))
                {
                    match killpg(Pid::from_raw(pgid), signal) {
                        Ok(()) => {
                            signalled.insert(pgid);
                        }
                        Err(Errno::ESRCH) => {}
                        Err(_) => return Err(Error::OutcomeUnknown),
                    }
                }
            }
            for (&pid, (group, _, _)) in &self.members {
                if !signalled.contains(group)
                    && valid(&pid)
                    && let Err(e) = kill(Pid::from_raw(pid), signal)
                    && e != Errno::ESRCH
                {
                    return Err(Error::OutcomeUnknown);
                }
            }
            let until = Instant::now() + Duration::from_millis(wait);
            while Instant::now() < until {
                if gone() {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        if gone() {
            Ok(())
        } else {
            Err(Error::OutcomeUnknown)
        }
    }
}

pub struct Terminal {
    run: RunRef,
    scripted: bool,
    master: Master,
    decoder: Decoder,
    born: Instant,
    probe: Option<Instant>,
    scroll: Scroll,
    writer: Option<Writer>,
    saved: Instant,
    statuses: HashMap<String, Status>,
    updated: Option<Instant>,
    _isolated_home: Option<tempfile::TempDir>,
    shell_name: String,
}
impl Terminal {
    pub(crate) fn owned_group(&self) -> i32 {
        self.run.owned_group()
    }

    pub fn open(
        store: &Store,
        gate: &AuthGate,
        s: &Session,
        id: Uuid,
        permit: Permit,
    ) -> Result<Self> {
        gate.consume(s, id, Op::Run, permit)?;
        Self::launch(
            std::path::Path::new("/"),
            None,
            Some(Writer::start(store, id)?),
            false,
            None,
            None,
        )
    }
    pub(crate) fn managed(
        cwd: &std::path::Path,
        size: hex_protocol::PtyDimensions,
    ) -> Result<Self> {
        // The authenticated wire owns a bounded, memory-only ring. No second
        // SQLite writer, scrollback on disk, or restored process identity.
        Self::launch(
            cwd,
            Some(nix::pty::Winsize {
                ws_col: size.cols,
                ws_row: size.rows,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
            None,
            false,
            None,
            Some(ShellEnvConfig::for_pty()),
        )
    }
    /// Launches an allowlisted real interactive login shell with normal `ECHO` / line
    /// discipline, `TERM=xterm-256color`, and `ShellEnvPolicy` sanitized env (`P0-4`, `INV-ADE-07, 13`).
    pub fn managed_interactive(
        cwd: &std::path::Path,
        size: hex_protocol::PtyDimensions,
        shell_override: Option<&str>,
        env_config: Option<ShellEnvConfig>,
    ) -> Result<Self> {
        Self::launch(
            cwd,
            Some(nix::pty::Winsize {
                ws_col: size.cols,
                ws_row: size.rows,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
            None,
            true,
            shell_override,
            Some(env_config.unwrap_or_else(ShellEnvConfig::for_pty)),
        )
    }
    pub fn shell_name(&self) -> &str {
        &self.shell_name
    }
    /// Launches a verified direct-exec CLI binary inside a PTY with `ShellEnvPolicy`
    /// sanitization and strict argv array execution (NEVER invokes `/bin/sh -c`).
    pub fn managed_exec(
        program: &Path,
        args: &[String],
        cwd: &Path,
        home_override: Option<&Path>,
        size: hex_protocol::PtyDimensions,
        env_allowlist: &[String],
        title: String,
    ) -> Result<Self> {
        let winsize = nix::pty::Winsize {
            ws_col: size.cols,
            ws_row: size.rows,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let p = openpty(Some(&winsize), None).map_err(|_| Error::Denied)?;
        for fd in [&p.master, &p.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(|_| Error::Denied)?;
        }
        fcntl(&p.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Denied)?;
        let isolated_home = tempfile::Builder::new()
            .prefix("hex-cli-pty-home-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        // Only built-in CLI leases carry a host home.
        let mut env_map = if home_override.is_some() {
            build_sanitized_shell_env(
                &ShellEnvConfig::for_pty(),
                isolated_home.path(),
                &SecretRedactor::new(),
            )?
        } else {
            build_cli_pty_env(isolated_home.path(), env_allowlist)?
        };
        if let Some(h) = home_override
            && let Some(hs) = h.to_str()
        {
            env_map.insert("HOME".to_owned(), hs.to_owned());
        }
        let parent = program
            .parent()
            .filter(|dir| dir.is_absolute())
            .ok_or(Error::Denied)?;
        let path = env_map.get("PATH").ok_or(Error::Denied)?;
        let path = std::env::join_paths(
            std::iter::once(parent.to_owned()).chain(std::env::split_paths(path)),
        )
        .map_err(|_| Error::Denied)?;
        env_map.insert(
            "PATH".into(),
            path.into_string().map_err(|_| Error::Denied)?,
        );
        // Darwin script allocates a controlling terminal and passes the argv vector to exec.
        #[cfg(target_os = "macos")]
        let mut cmd = {
            let mut cmd = Command::new("/usr/bin/script");
            cmd.args(["-q", "/dev/null"]).arg(program);
            cmd
        };
        #[cfg(not(target_os = "macos"))]
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .envs(&env_map)
            .current_dir(cwd)
            .stdin(p.slave.try_clone()?)
            .stdout(p.slave.try_clone()?)
            .stderr(p.slave);
        let run = RunRef::launch(&mut cmd, true)?;
        Ok(Self {
            run,
            scripted: cfg!(target_os = "macos"),
            master: Arc::new(Mutex::new(Some(p.master.into()))),
            decoder: Default::default(),
            born: Instant::now(),
            probe: None,
            scroll: Default::default(),
            writer: None,
            saved: Instant::now(),
            statuses: Default::default(),
            updated: None,
            _isolated_home: Some(isolated_home),
            shell_name: title,
        })
    }
    fn launch(
        cwd: &std::path::Path,
        size: Option<nix::pty::Winsize>,
        writer: Option<Writer>,
        interactive: bool,
        shell_override: Option<&str>,
        env_config: Option<ShellEnvConfig>,
    ) -> Result<Self> {
        let p = openpty(size.as_ref(), None).map_err(|_| Error::Denied)?;
        for fd in [&p.master, &p.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(|_| Error::Denied)?;
        }
        fcntl(&p.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Denied)?;
        if !interactive {
            let mut attrs = termios::tcgetattr(&p.slave).map_err(|_| Error::Denied)?;
            attrs
                .local_flags
                .remove(LocalFlags::ECHO | LocalFlags::ECHONL);
            termios::tcsetattr(&p.slave, SetArg::TCSANOW, &attrs).map_err(|_| Error::Denied)?;
        }
        let isolated_home = if env_config.is_some() {
            Some(
                tempfile::Builder::new()
                    .prefix("hex-pty-home-")
                    .permissions(std::fs::Permissions::from_mode(0o700))
                    .tempdir()?,
            )
        } else {
            None
        };
        let (shell_path, shell_name) = if interactive {
            let resolved = resolve_interactive_shell(shell_override)?;
            let name = resolved
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sh")
                .to_owned();
            (resolved, name)
        } else {
            (PathBuf::from("/bin/sh"), "sh".to_owned())
        };
        let mut cmd = Command::new(&shell_path);
        if interactive {
            // Isolate user rc/profile scripts (`INV-ADE-07`) while providing real interactive line discipline.
            match shell_name.as_str() {
                "zsh" => {
                    cmd.args(["-i", "-f"]);
                }
                "bash" => {
                    cmd.args(["-i", "--norc", "--noprofile"]);
                }
                "fish" => {
                    cmd.args(["-i", "--no-config"]);
                }
                _ => {
                    cmd.arg("-i");
                }
            }
        } else {
            cmd.arg("/dev/stdin");
        }
        cmd.env_clear();
        if let (Some(cfg), Some(home)) = (env_config.as_ref(), isolated_home.as_ref()) {
            let redactor = SecretRedactor::new();
            let env_map = build_sanitized_shell_env(cfg, home.path(), &redactor)?;
            cmd.envs(&env_map);
            if !interactive {
                cmd.env("PS1", "").env("PS2", "");
            }
        } else {
            cmd.env("PATH", "/usr/bin:/bin")
                .env("PS1", "")
                .env("PS2", "");
        }
        cmd.current_dir(cwd)
            .stdin(p.slave.try_clone()?)
            .stdout(p.slave.try_clone()?)
            .stderr(p.slave);
        let run = RunRef::launch(&mut cmd, true)?;
        Ok(Self {
            run,
            scripted: false,
            master: Arc::new(Mutex::new(Some(p.master.into()))),
            decoder: Default::default(),
            born: Instant::now(),
            probe: None,
            scroll: Default::default(),
            writer,
            saved: Instant::now(),
            statuses: Default::default(),
            updated: None,
            _isolated_home: isolated_home,
            shell_name,
        })
    }
    pub fn input(&self) -> Result<Input> {
        Ok(Input(Arc::downgrade(&self.master)))
    }
    /// Each pull grants at most 64 KiB. No reader, no credits, no queue.
    pub(crate) fn wire_offsets(&self) -> &[usize] {
        &self.decoder.offsets
    }
    pub fn next_frame(&mut self, wait: Duration) -> Result<Option<Frame>> {
        let mut fd = self
            .master
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_clone()?;
        // Reserve room for up to three carried UTF-8 bytes.
        let mut buf = [0; 65533];
        let mut n = match crate::platform::ready(
            &fd,
            nix::poll::PollFlags::POLLIN,
            Instant::now().checked_add(wait).ok_or(Error::Invalid)?,
        ) {
            Err(Error::Eof) => 0,
            e => {
                e?;
                fd.read(&mut buf)?
            }
        };
        if n == 0 {
            self.stop()?;
            return Ok(None);
        }
        // Coalesce burst writes within a 10ms / 65,533 B micro-window without holding `master`.
        let burst_deadline = Instant::now() + Duration::from_millis(10);
        while n < buf.len() && Instant::now() < burst_deadline {
            match crate::platform::ready(&fd, nix::poll::PollFlags::POLLIN, burst_deadline) {
                Ok(()) => match fd.read(&mut buf[n..]) {
                    Ok(0) => break,
                    Ok(read) => n += read,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                },
                Err(Error::Timeout | Error::Eof) => break,
                Err(_) => break,
            }
        }
        let mut frame = self.decoder.parse(
            &buf[..n],
            hex_core::LogicalTime::new(self.born.elapsed().as_millis() as u64),
            self.writer.is_none(),
        );
        self.scroll.push(&frame.text);
        if self.saved.elapsed() >= Duration::from_millis(500)
            && let Some(w) = &self.writer
        {
            let _ = w.tx.try_send(self.scroll.snapshot());
            self.saved = Instant::now();
        }
        let mut commands = vec![];
        // Decoder records only non-probe offsets for the wire, never for scrollback.
        for e in frame.events {
            match e {
                Event::Probe
                    if self
                        .probe
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) =>
                {
                    // Never inject terminal replies into a canonical shell
                    // command line. A probe consumer switches to raw input.
                    let Ok(attrs) = termios::tcgetattr(&fd) else {
                        continue;
                    };
                    if attrs
                        .local_flags
                        .intersects(LocalFlags::ICANON | LocalFlags::ECHO)
                    {
                        continue;
                    }
                    self.probe = Some(Instant::now());
                    self.input()?.send(b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\")?;
                }
                Event::Status(_) if self.writer.is_none() => {
                    commands.push(e);
                }
                Event::Status(s) => {
                    if s.state == "clear" {
                        self.statuses.remove(&s.id);
                    } else if self.statuses.len() < 32 || self.statuses.contains_key(&s.id) {
                        self.statuses.insert(s.id.clone(), s);
                    }
                }
                Event::Finished(_) => {
                    commands.push(e);
                }
                _ => {}
            }
        }
        if self.writer.is_none() && commands.len() != self.decoder.offsets.len() {
            return Err(Error::Invalid);
        }
        frame.events = commands;
        Ok(Some(frame))
    }
    pub fn statuses(&mut self) -> Option<&HashMap<String, Status>> {
        if self
            .updated
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return None;
        }
        self.updated = Some(Instant::now());
        Some(&self.statuses)
    }
    pub fn stop(&mut self) -> Result<StopReport> {
        self.statuses.clear();
        let script = self.run.owned_group();
        let owned = if self.scripted && !self.run.stopped() {
            PtyChildren::capture(script)
        } else {
            Ok(PtyChildren::default())
        };
        self.master.lock().map_err(|_| Error::Stopped)?.take();
        let (report, cleanup) = match owned {
            Ok(children) if !children.members.is_empty() => thread::scope(|scope| {
                let reaper = scope.spawn(|| children.stop());
                (
                    self.run.stop(),
                    reaper.join().unwrap_or(Err(Error::OutcomeUnknown)),
                )
            }),
            rest => (self.run.stop(), rest.map(drop)),
        };
        if let Some(w) = self.writer.take() {
            self.scroll.push(b"\n");
            let _ = w.tx.send(self.scroll.snapshot());
            drop(w.tx);
            w.join.join().map_err(|_| Error::Stopped)??;
        }
        cleanup?;
        Ok(report)
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod ade_p0_proc_host_tests {
    use super::{
        ShellEnvConfig, StartProcRequest, port_scan::PortScanner, proc_host::ManagedProcHost,
    };
    use crate::Error;
    use hex_protocol::{ManagedProcessStatus, ProcessCleanupStatus, SessionId, WorkspaceScopeId};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    #[test]
    fn inv_ade_06_09_startup_vs_stop_waits_for_true_reap_and_never_runs() -> crate::Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let ws = tmp.path().canonicalize()?;
        let host = Arc::new(ManagedProcHost::new(
            Arc::new(PortScanner::default()),
            Duration::from_millis(300),
        ));
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let stop_finished_early = Arc::new(AtomicBool::new(false));

        let entered_tx = std::sync::Mutex::new(Some(entered_tx));
        host.set_pre_install_hook(Some(Arc::new(move || {
            if let Ok(mut tx) = entered_tx.lock()
                && let Some(ch) = tx.take()
            {
                let _ = ch.send(());
            }
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(3));
            }
        })));

        let sid = SessionId::new("sess-race-start-stop");
        let scope = WorkspaceScopeId::new("ws-race-1");
        let h_start = Arc::clone(&host);
        let sid_start = sid.clone();
        let ws_start = ws.clone();
        let start_thread = thread::spawn(move || {
            h_start.start_process(StartProcRequest {
                session_id: sid_start,
                workspace_scope_id: scope,
                generation: "g1".to_owned(),
                cwd: ws_start,
                cwd_rel: None,
                command: "sleep 30".to_owned(),
                ready_pattern: None,
                port_hint: None,
                env_config: ShellEnvConfig::default(),
                secret_canaries: Vec::new(),
            })
        });

        // Wait until spawner has spawned child PGID but has NOT installed RunRef yet.
        assert!(entered_rx.recv_timeout(Duration::from_secs(3)).is_ok());

        let h_stop = Arc::clone(&host);
        let sid_stop = sid.clone();
        let flag = Arc::clone(&stop_finished_early);
        let stop_thread = thread::spawn(move || {
            let res = h_stop.teardown_session(&sid_stop);
            flag.store(true, Ordering::Release);
            res
        });

        // Teardown MUST block waiting for true reclamation — never claim Confirmed early!
        thread::sleep(Duration::from_millis(120));
        assert!(!stop_finished_early.load(Ordering::Acquire));

        let _ = release_tx.send(());
        let start_res = start_thread.join().map_err(|_| Error::Stopped)?;
        let stop_res = stop_thread.join().map_err(|_| Error::Stopped)?;
        assert!(matches!(start_res, Err(Error::Stopped)));
        assert_eq!(stop_res?, ProcessCleanupStatus::Confirmed);

        let procs = host.list_processes(&sid)?;
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0].status, ManagedProcessStatus::Terminated);
        Ok(())
    }
}
