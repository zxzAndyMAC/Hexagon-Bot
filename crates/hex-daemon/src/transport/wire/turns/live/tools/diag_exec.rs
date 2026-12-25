//! Isolated diagnostic cache dir (`0700`, no-symlink, 2 GiB LRU), hardened host-only
//! multi-language binary resolver (zero workspace execution / `PATH` hijacking), and
//! `nice -n 15` scale-to-zero `RunRef` process runner with mutex-guarded PGID cancellation.

use super::diag_parse::ToolchainKind;
use crate::{Error, Result, platform::RunRef};
use hex_agent::live::TurnCancel;
use hex_core::diag_budget::{DiagCacheWarmth, DiagToolchainKind};
use hex_protocol::WorkspaceScopeId;
use nix::{
    poll::PollFlags,
    sys::signal::{Signal, killpg},
    unistd::{Pid, geteuid},
};
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

pub const DIAG_LRU_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DIAG_CAPTURE_BYTES: usize = 256 * 1024;
const ALLOWLISTED_DIAG_BINS: [&str; 9] = [
    "oxlint", "biome", "ruff", "cargo", "tsc", "pyright", "go", "swift", "swiftc",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagRunOutcome {
    Output(String),
    TimedOut,
    Unavailable,
}

/// Mutex-guarded `(cancelled, pgid)` handle eliminating PGID-reuse mis-kills and Dekker races.
#[derive(Debug, Default)]
pub struct DiagPgidSlot(Mutex<(bool, i32)>);

impl DiagPgidSlot {
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.lock().map_or(true, |st| st.0)
    }

    /// Binds `pgid` under mutex; returns `false` if already cancelled.
    pub fn bind(&self, pgid: i32) -> bool {
        self.0
            .lock()
            .is_ok_and(|mut st| (!st.0).then(|| st.1 = pgid).is_some())
    }

    /// Clears `pgid` strictly BEFORE `run.stop()` waits so OS PGID reuse can never mis-kill.
    pub fn clear_before_wait(&self) {
        if let Ok(mut st) = self.0.lock() {
            st.1 = 0;
        }
    }

    /// Atomically marks cancelled, drains `pgid` under lock, and `killpg(SIGKILL)`s the group.
    pub fn cancel_and_kill(&self) {
        let pgid = self.0.lock().ok().map_or(0, |mut st| {
            st.0 = true;
            std::mem::replace(&mut st.1, 0)
        });
        if pgid > 1 {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
        }
    }
}

#[derive(Clone, Debug)]
pub struct DiagCommandSpec {
    pub toolchain: ToolchainKind,
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    pub timeout: Duration,
    pub pgid_slot: Option<Arc<DiagPgidSlot>>,
}

/// Joint cancellation view combining a live `TurnCancel` with per-flight `DiagPgidSlot`.
#[derive(Clone, Copy)]
pub struct DiagCancel<'a> {
    pub turn: &'a TurnCancel,
    pub slot: &'a DiagPgidSlot,
}

impl DiagCancel<'_> {
    pub fn is_cancelled(&self) -> bool {
        self.turn.is_cancelled() || self.slot.is_cancelled()
    }
}

/// Injectable execution seam so tests verify debounce, adaptive budget, and diff logic offline.
pub trait DiagRunner: Send + Sync {
    fn run(&self, spec: &DiagCommandSpec, cancel: DiagCancel<'_>) -> DiagRunOutcome;
}

/// Production runner executing `nice -n 15` inside a `RunRef` private process group.
pub struct ProcessDiagRunner;

impl DiagRunner for ProcessDiagRunner {
    fn run(&self, spec: &DiagCommandSpec, cancel: DiagCancel<'_>) -> DiagRunOutcome {
        if cancel.is_cancelled() {
            return DiagRunOutcome::TimedOut;
        }
        if !spec.workspace_root.is_dir() {
            return DiagRunOutcome::Unavailable;
        }
        let Some(cmd) = build_command(spec) else {
            return DiagRunOutcome::Unavailable;
        };
        run_bounded_command_with_pgid(cmd, spec.timeout, cancel, spec.pgid_slot.as_deref())
    }
}

/// Runs an arbitrary `Command` inside a `RunRef` private PGID with bounded capture & `killpg`.
#[cfg(test)]
pub fn run_bounded_command(
    cmd: Command,
    timeout: Duration,
    cancel: DiagCancel<'_>,
) -> DiagRunOutcome {
    run_bounded_command_with_pgid(cmd, timeout, cancel, Some(cancel.slot))
}

pub fn run_bounded_command_with_pgid(
    mut cmd: Command,
    timeout: Duration,
    cancel: DiagCancel<'_>,
    pgid_slot: Option<&DiagPgidSlot>,
) -> DiagRunOutcome {
    if cancel.is_cancelled() {
        return DiagRunOutcome::TimedOut;
    }
    let Ok((mut reader, writer)) = std::io::pipe() else {
        return DiagRunOutcome::Unavailable;
    };
    let Ok(writer_err) = writer.try_clone() else {
        return DiagRunOutcome::Unavailable;
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err));
    let Ok(mut run) = RunRef::launch(&mut cmd, false) else {
        return DiagRunOutcome::Unavailable;
    };
    drop(cmd);
    let pgid = run.owned_group();
    let mut interrupted = false;
    if let Some(slot) = pgid_slot
        && (pgid <= 1 || !slot.bind(pgid) || cancel.is_cancelled())
    {
        interrupted = true;
    }
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while !interrupted {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            interrupted = true;
            break;
        }
        let slice = (Instant::now() + Duration::from_millis(20)).min(deadline);
        match crate::platform::ready(&reader, PollFlags::POLLIN, slice) {
            Ok(()) => match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let keep = MAX_DIAG_CAPTURE_BYTES.saturating_sub(out.len());
                    out.extend_from_slice(&buf[..n.min(keep)]);
                }
                Err(_) => break,
            },
            Err(Error::Eof) => break,
            Err(Error::Timeout) => continue,
            Err(_) => break,
        }
    }
    if interrupted && pgid > 1 {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    // Clear PGID strictly BEFORE run.stop() waits so OS PGID reuse can never mis-kill.
    if let Some(slot) = pgid_slot {
        slot.clear_before_wait();
    }
    let _report = run.stop();
    if interrupted {
        return DiagRunOutcome::TimedOut;
    }
    DiagRunOutcome::Output(String::from_utf8_lossy(&out).into_owned())
}

/// Detects whether isolated incremental cache artifacts already exist for `kind`.
pub fn detect_cache_warmth(target_dir: &Path, kind: DiagToolchainKind) -> DiagCacheWarmth {
    let marker = match kind {
        DiagToolchainKind::Rust => target_dir.join("cargo"),
        DiagToolchainKind::TypeScript => target_dir.join("tsbuildinfo"),
        DiagToolchainKind::Go => target_dir.join("go-cache"),
        DiagToolchainKind::Swift => target_dir.join("swift-build"),
        DiagToolchainKind::PythonFast => target_dir.join("ruff-cache"),
        DiagToolchainKind::JsTsFast | DiagToolchainKind::PythonType => {
            return DiagCacheWarmth::Cold;
        }
    };
    if marker.exists() {
        DiagCacheWarmth::Warm
    } else {
        DiagCacheWarmth::Cold
    }
}

/// Fail-closed host-only diagnostic binary resolver (`P0-1`):
/// NEVER executes binaries inside `workspace_root` (`node_modules/.bin`, `.venv/bin`, or symlinks
/// into the workspace); resolves ONLY allowlisted executables in `trusted_host_diag_dirs()`.
pub fn resolve_diag_binary(workspace_root: &Path, name: &str) -> Option<PathBuf> {
    if !ALLOWLISTED_DIAG_BINS.contains(&name) {
        return None;
    }
    let ws_canon = workspace_root.canonicalize().ok()?;
    for dir in trusted_host_diag_dirs() {
        if let Some(resolved) = verify_host_executable(&dir.join(name), &ws_canon) {
            return Some(resolved);
        }
    }
    None
}

fn verify_host_executable(path: &Path, ws_canon: &Path) -> Option<PathBuf> {
    let canon = path.canonicalize().ok()?;
    if canon.starts_with(ws_canon) {
        return None;
    }
    let meta = fs::metadata(&canon).ok()?;
    let mode = meta.permissions().mode();
    let (uid, me) = (meta.uid(), geteuid().as_raw());
    if !meta.is_file() || (mode & 0o111) == 0 || (mode & 0o002) != 0 || (uid != 0 && uid != me) {
        return None;
    }
    Some(canon)
}

fn trusted_host_diag_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME")
        && home.starts_with('/')
    {
        let h = Path::new(&home);
        dirs.push(h.join(".cargo/bin"));
        dirs.push(h.join("go/bin"));
        dirs.push(h.join(".volta/bin"));
        let nvm_dir = h.join(".nvm/versions/node");
        if let Ok(rd) = fs::read_dir(&nvm_dir) {
            let mut versions: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path().join("bin"))
                .filter(|p| p.is_dir())
                .collect();
            versions.sort();
            versions.reverse();
            dirs.extend(versions.into_iter().take(8));
        }
    }
    for sys in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(PathBuf::from(sys));
    }
    dirs
}

/// Host-only `PATH` for diagnostic child processes (STRICTLY excludes all workspace directories).
pub fn safe_diag_path() -> String {
    trusted_host_diag_dirs()
        .into_iter()
        .filter_map(|d| d.to_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(":")
}

fn is_safe_tool_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with(['-', '/'])
        && !rel.contains(['\\', '\0', '\n', '\r'])
        && !rel.chars().any(char::is_control)
        && rel.split('/').all(|s| !matches!(s, "" | ".."))
}

fn is_safe_go_pkg_rel(rel: &str) -> bool {
    rel == "."
        || (rel.starts_with("./") && rel.strip_prefix("./").is_some_and(is_safe_tool_rel_path))
}

/// Builds the isolated diagnostic command (zero workspace artifact writes, zero workspace binaries).
pub fn build_command(spec: &DiagCommandSpec) -> Option<Command> {
    let mut cmd = Command::new("/usr/bin/nice");
    cmd.args(["-n", "15"])
        .env_clear()
        .env("PATH", safe_diag_path())
        .env("LC_ALL", "C")
        .env("TMPDIR", &spec.target_dir);
    match &spec.toolchain {
        ToolchainKind::JsTsFast {
            project_dir,
            rel_path,
        } => {
            if !is_safe_tool_rel_path(rel_path) {
                return None;
            }
            if let Some(bin) = resolve_diag_binary(&spec.workspace_root, "oxlint") {
                cmd.current_dir(project_dir)
                    .arg(bin)
                    .args(["--format=json", "--", rel_path]);
            } else {
                let bin = resolve_diag_binary(&spec.workspace_root, "biome")?;
                cmd.current_dir(project_dir).arg(bin).args([
                    "check",
                    "--reporter=json",
                    "--",
                    rel_path,
                ]);
            }
        }
        ToolchainKind::PythonFast {
            project_dir,
            rel_path,
        } => {
            if !is_safe_tool_rel_path(rel_path) {
                return None;
            }
            let bin = resolve_diag_binary(&spec.workspace_root, "ruff")?;
            let cache = spec.target_dir.join("ruff-cache");
            cmd.current_dir(project_dir)
                .arg(bin)
                .args(["check", "--output-format=json", "--cache-dir"])
                .arg(cache)
                .args(["--", rel_path]);
        }
        ToolchainKind::Rust {
            manifest_dir,
            package_name,
            has_lock,
        } => {
            let bin = resolve_diag_binary(&spec.workspace_root, "cargo")?;
            let cargo_target = spec.target_dir.join("cargo");
            cmd.current_dir(manifest_dir)
                .env("CARGO_TARGET_DIR", cargo_target)
                .arg(bin)
                .args(["check", "-p", package_name, "--offline"]);
            if *has_lock {
                cmd.arg("--locked");
            }
            cmd.arg("--message-format=short");
        }
        ToolchainKind::TypeScript { tsconfig_dir } => {
            let bin = resolve_diag_binary(&spec.workspace_root, "tsc")?;
            let tsbuild = spec.target_dir.join("tsbuildinfo");
            cmd.current_dir(tsconfig_dir)
                .arg(bin)
                .args([
                    "--noEmit",
                    "--pretty",
                    "false",
                    "--incremental",
                    "--tsBuildInfoFile",
                ])
                .arg(tsbuild);
        }
        ToolchainKind::Python {
            project_dir,
            rel_path,
        } => {
            if !is_safe_tool_rel_path(rel_path) {
                return None;
            }
            let bin = resolve_diag_binary(&spec.workspace_root, "pyright")?;
            cmd.current_dir(project_dir)
                .arg(bin)
                .args(["--outputjson", "--", rel_path]);
        }
        ToolchainKind::Go {
            module_dir,
            pkg_rel_dir,
        } => {
            if !is_safe_go_pkg_rel(pkg_rel_dir) {
                return None;
            }
            let bin = resolve_diag_binary(&spec.workspace_root, "go")?;
            let go_cache = spec.target_dir.join("go-cache");
            let go_tmp = spec.target_dir.join("go-tmp");
            let _ = fs::create_dir_all(&go_tmp);
            cmd.current_dir(module_dir)
                .env("GOCACHE", go_cache)
                .env("GOTMPDIR", go_tmp)
                .arg(bin)
                .args(["vet", "-json", pkg_rel_dir]);
        }
        ToolchainKind::Swift {
            package_dir,
            rel_path,
        } => {
            if let Some(pkg_dir) = package_dir {
                let bin = resolve_diag_binary(&spec.workspace_root, "swift")?;
                let build_path = spec.target_dir.join("swift-build");
                cmd.current_dir(pkg_dir)
                    .arg(bin)
                    .args(["build", "--disable-automatic-resolution", "--build-path"])
                    .arg(build_path);
            } else {
                if !is_safe_tool_rel_path(rel_path) {
                    return None;
                }
                let bin = resolve_diag_binary(&spec.workspace_root, "swiftc")?;
                cmd.current_dir(&spec.workspace_root)
                    .arg(bin)
                    .args(["-typecheck", &format!("./{rel_path}")]);
            }
        }
    }
    Some(cmd)
}

/// Resolves isolated diagnostic cache directory per W33A §7.2 priority order.
pub fn resolve_diag_target_dir(
    scope_id: &WorkspaceScopeId,
    env_override: Option<&Path>,
    build_cache_root: Option<&Path>,
    tmpdir: Option<&Path>,
) -> PathBuf {
    let hash = hex_core::sha256(scope_id.as_str().as_bytes()).to_hex();
    let short = &hash[..16];
    if let Some(root) = env_override.filter(|p| !p.as_os_str().is_empty()) {
        return root.join(short);
    }
    if let Some(vol) = build_cache_root
        && fs::symlink_metadata(vol).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
    {
        return vol.join("diag-targets").join(short);
    }
    let tmp = tmpdir
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), Path::to_path_buf);
    tmp.join("hexagon-diag").join(short)
}

/// Ensures `0700` private directory rejecting symlinks and enforces bounded LRU pruning.
pub fn ensure_private_diag_dir(dir: &Path, max_bytes: u64) -> Result<()> {
    let Some(parent) = dir.parent() else {
        return Err(Error::Denied);
    };
    ensure_dir_no_symlink(parent)?;
    ensure_dir_no_symlink(dir)?;
    prune_dir_lru(dir, max_bytes)
}

fn ensure_dir_no_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(Error::Denied);
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path)?;
            if fs::symlink_metadata(path)?.file_type().is_symlink() {
                return Err(Error::Denied);
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub fn prune_dir_lru(dir: &Path, max_bytes: u64) -> Result<()> {
    let mut entries: Vec<(SystemTime, PathBuf, u64, bool)> = Vec::new();
    let mut total: u64 = 0;
    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    for item in rd.flatten() {
        let path = item.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let is_dir = meta.is_dir();
        let size = if is_dir { dir_bytes(&path) } else { meta.len() };
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total = total.saturating_add(size);
        entries.push((mtime, path, size, is_dir));
    }
    if total <= max_bytes {
        return Ok(());
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, path, size, is_dir) in entries {
        if total <= max_bytes {
            break;
        }
        let removed = if is_dir {
            fs::remove_dir_all(&path).is_ok()
        } else {
            fs::remove_file(&path).is_ok()
        };
        if removed {
            total = total.saturating_sub(size);
        }
    }
    Ok(())
}

fn dir_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = fs::read_dir(&cur) else { continue };
        for item in rd.flatten() {
            let p = item.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(p);
            } else {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}
