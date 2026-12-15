//! Isolated diagnostic cache dir (`0700`, no-symlink, 2 GiB LRU) and `nice -n 15`
//! scale-to-zero `RunRef` process runner (`4,000ms` hard timeout + `killpg`).

use super::diag_parse::ToolchainKind;
use crate::{Error, Result, platform::RunRef};
use hex_agent::live::TurnCancel;
use hex_protocol::WorkspaceScopeId;
use nix::{
    poll::PollFlags,
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime},
};

pub const DIAG_LRU_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DIAG_CAPTURE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagRunOutcome {
    Output(String),
    TimedOut,
    Unavailable,
}

#[derive(Clone, Debug)]
pub struct DiagCommandSpec {
    pub toolchain: ToolchainKind,
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    pub timeout: Duration,
}

/// Joint cancellation view combining a live `TurnCancel` with per-flight debounce supersession.
#[derive(Clone, Copy)]
pub struct DiagCancel<'a> {
    pub turn: &'a TurnCancel,
    pub superseded: &'a AtomicBool,
}

impl DiagCancel<'_> {
    pub fn is_cancelled(&self) -> bool {
        self.turn.is_cancelled() || self.superseded.load(Ordering::Acquire)
    }
}

/// Injectable execution seam so tests verify debounce, timeout, and diff logic offline.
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
        run_bounded_command(cmd, spec.timeout, cancel)
    }
}

/// Runs an arbitrary `Command` inside a `RunRef` private PGID with bounded capture & `killpg`.
pub fn run_bounded_command(
    mut cmd: Command,
    timeout: Duration,
    cancel: DiagCancel<'_>,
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
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let mut interrupted = false;
    loop {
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
    let pgid = run.owned_group();
    if interrupted {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    let _report = run.stop();
    if interrupted {
        return DiagRunOutcome::TimedOut;
    }
    DiagRunOutcome::Output(String::from_utf8_lossy(&out).into_owned())
}

fn build_command(spec: &DiagCommandSpec) -> Option<Command> {
    let mut cmd = Command::new("/usr/bin/nice");
    cmd.args(["-n", "15"])
        .env_clear()
        .env("PATH", safe_diag_path())
        .env("LC_ALL", "C")
        .env("TMPDIR", &spec.target_dir);
    match &spec.toolchain {
        ToolchainKind::Rust {
            manifest_dir,
            package_name,
            has_lock,
        } => {
            cmd.current_dir(manifest_dir)
                .env("CARGO_TARGET_DIR", &spec.target_dir)
                .args(["cargo", "check", "-p", package_name, "--offline"]);
            if *has_lock {
                cmd.arg("--locked");
            }
            cmd.arg("--message-format=short");
        }
        ToolchainKind::TypeScript { tsconfig_dir } => {
            let tsbuild = spec.target_dir.join("tsbuildinfo");
            cmd.current_dir(tsconfig_dir).args([
                "tsc",
                "--noEmit",
                "--pretty",
                "false",
                "--incremental",
                "--tsBuildInfoFile",
            ]);
            cmd.arg(tsbuild);
        }
        ToolchainKind::Python {
            project_dir,
            rel_path,
        } => {
            if !binary_exists("pyright") {
                return None;
            }
            cmd.current_dir(project_dir)
                .args(["pyright", "--outputjson", rel_path]);
        }
    }
    Some(cmd)
}

fn safe_diag_path() -> String {
    let mut parts = vec![
        "/opt/homebrew/bin".to_owned(),
        "/usr/local/bin".to_owned(),
        "/usr/bin".to_owned(),
        "/bin".to_owned(),
    ];
    if let Ok(home) = std::env::var("HOME") {
        parts.insert(0, format!("{home}/.cargo/bin"));
    }
    parts.join(":")
}

fn binary_exists(name: &str) -> bool {
    safe_diag_path()
        .split(':')
        .any(|dir| Path::new(dir).join(name).is_file())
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
