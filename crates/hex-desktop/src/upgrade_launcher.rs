//! D21 + D36-4 trusted desktop atomic app bundle swapper and 30s TrialBoot watchdog.

use crate::{Desktop, Result, denied, invalid, unavailable};
use hex_protocol::{ErrorCode, ProtocolError, Sha256Hex};
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const MAX_STATE_BYTES: usize = 16 * 1024;
const TERM_GRACE: Duration = Duration::from_millis(1500);
pub const TRIAL_BOOT_TIMEOUT: Duration = Duration::from_secs(30);
pub const TRIAL_POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedUpgrade {
    pub target_version: String,
    pub binary_digest: Sha256Hex,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplyUpgradeRequest {
    pub target_version: String,
    pub binary_digest: Sha256Hex,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ApplyUpgradeOutcome {
    Committed { active_version: String },
    RolledBack { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskUpgradeState {
    TrialPrepared { candidate_ver: String },
    Committed { active_ver: String },
    RolledBack { reason: String },
    Idle,
}

pub struct SwapContext<'a> {
    pub current_exe: &'a Path,
    pub run_dir: &'a Path,
    pub require_codesign: bool,
    pub trial_timeout: Duration,
    pub poll_interval: Duration,
}

pub trait SpawnedApp: Send {
    fn try_exited(&mut self) -> Result<Option<i32>>;
    fn terminate(&mut self);
}

pub trait LauncherOps: Send + Sync {
    fn is_readonly_mount(&self, path: &Path) -> bool;
    fn is_dir_writable(&self, dir: &Path) -> bool;
    fn same_volume(&self, a: &Path, b: &Path) -> Result<bool>;
    fn verify_codesign(&self, app_bundle: &Path) -> Result<()>;
    fn rename_path(&self, from: &Path, to: &Path) -> Result<()>;
    fn remove_dir_all(&self, path: &Path) -> Result<()>;
    fn spawn_app(&self, app_bundle: &Path, args: &[&str]) -> Result<Box<dyn SpawnedApp>>;
    fn read_upgrade_state(&self, run_dir: &Path) -> Result<Option<DiskUpgradeState>>;
    fn sleep_poll(&self, duration: Duration);
}

pub trait SwapLifecycle {
    fn suspend_daemon(&self) -> Result<()>;
    fn resume_old_daemon(&self) -> Result<()>;
    fn on_committed_exit(&self);
}

struct OsChild(Child);

impl SpawnedApp for OsChild {
    fn try_exited(&mut self) -> Result<Option<i32>> {
        self.0
            .try_wait()
            .map(|o| o.map(|s| s.code().unwrap_or(-1)))
            .map_err(|_| unavailable())
    }
    fn terminate(&mut self) {
        if !matches!(self.0.try_wait(), Ok(None)) {
            return;
        }
        let pid = self.0.id().to_string();
        let _ = Command::new("/bin/kill")
            .env_clear()
            .args(["-TERM", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + TERM_GRACE;
        while Instant::now() < deadline {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub struct SystemLauncherOps;

impl LauncherOps for SystemLauncherOps {
    fn is_readonly_mount(&self, path: &Path) -> bool {
        path.starts_with("/Volumes")
    }
    fn is_dir_writable(&self, dir: &Path) -> bool {
        let probe = dir.join(format!(".hex-upgrade-probe-{}", std::process::id()));
        File::options()
            .write(true)
            .create_new(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&probe)
            .is_ok_and(|_| fs::remove_file(&probe).is_ok())
    }
    fn same_volume(&self, a: &Path, b: &Path) -> Result<bool> {
        let ma = fs::symlink_metadata(a).map_err(|_| denied())?;
        let mb = fs::symlink_metadata(b).map_err(|_| denied())?;
        Ok(ma.dev() == mb.dev())
    }
    fn verify_codesign(&self, app_bundle: &Path) -> Result<()> {
        Command::new("/usr/bin/codesign")
            .env_clear()
            .args(["--verify", "--deep", "--strict"])
            .arg(app_bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
            .then_some(())
            .ok_or_else(denied)
    }
    fn rename_path(&self, from: &Path, to: &Path) -> Result<()> {
        fs::rename(from, to).map_err(|_| unavailable())
    }
    fn remove_dir_all(&self, path: &Path) -> Result<()> {
        if path.symlink_metadata().is_ok() {
            fs::remove_dir_all(path).map_err(|_| unavailable())?;
        }
        Ok(())
    }
    fn spawn_app(&self, app_bundle: &Path, args: &[&str]) -> Result<Box<dyn SpawnedApp>> {
        let child = Command::new(app_bundle.join("Contents/MacOS/hex-desktop"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        Ok(Box::new(OsChild(child)))
    }
    fn read_upgrade_state(&self, run_dir: &Path) -> Result<Option<DiskUpgradeState>> {
        read_disk_upgrade_state(run_dir)
    }
    fn sleep_poll(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

pub fn read_disk_upgrade_state(run_dir: &Path) -> Result<Option<DiskUpgradeState>> {
    let file = match File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC)
        .open(run_dir.join("upgrade-state.json"))
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(denied()),
    };
    let meta = file.metadata().map_err(|_| denied())?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != geteuid().as_raw()
        || meta.len() > MAX_STATE_BYTES as u64
    {
        return Err(denied());
    }
    let mut buf = Vec::new();
    file.take((MAX_STATE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| denied())?;
    let v: serde_json::Value = (buf.len() <= MAX_STATE_BYTES)
        .then(|| serde_json::from_slice(&buf).ok())
        .flatten()
        .ok_or_else(invalid)?;
    if v["schema_version"].as_u64() != Some(1) {
        return Err(invalid());
    }
    let f = |o: &serde_json::Value, k: &str| o[k].as_str().map(str::to_owned).ok_or_else(invalid);
    Ok(Some(match v["phase"].as_str() {
        Some("TrialPrepared") => DiskUpgradeState::TrialPrepared {
            candidate_ver: f(&v, "candidate_ver")?,
        },
        Some("Committed") => DiskUpgradeState::Committed {
            active_ver: f(&v, "active_ver")?,
        },
        Some("Idle") if v["last_outcome"]["outcome"].as_str() == Some("RolledBack") => {
            DiskUpgradeState::RolledBack {
                reason: f(&v["last_outcome"], "reason")?,
            }
        }
        Some("Idle") => DiskUpgradeState::Idle,
        _ => return Err(invalid()),
    }))
}

fn valid_version(ver: &str) -> bool {
    !ver.trim().is_empty()
        && ver.len() <= 64
        && !ver.chars().any(char::is_control)
        && !ver.contains(['/', '\\'])
        && !ver.contains("..")
}

fn refuse_policy(msg: &str) -> ProtocolError {
    ProtocolError::new(ErrorCode::PolicyHardRefusal, msg)
}

fn check_owned(path: &Path, expect_dir: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path).map_err(|_| denied())?;
    let kind_ok = if expect_dir {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if meta.is_symlink() || !kind_ok || meta.uid() != geteuid().as_raw() {
        return Err(denied());
    }
    (path.canonicalize().map_err(|_| denied())? == path)
        .then_some(())
        .ok_or_else(denied)
}

pub fn validate_install_bundle(current_exe: &Path, ops: &dyn LauncherOps) -> Result<PathBuf> {
    if !current_exe.is_absolute() || !current_exe.ends_with("Contents/MacOS/hex-desktop") {
        return Err(ProtocolError::new(
            ErrorCode::ValidationFailed,
            "App update requires running from an installed Hexagon.app bundle",
        ));
    }
    if ops.is_readonly_mount(current_exe) {
        return Err(refuse_policy(
            "Cannot apply update from a read-only volume; drag Hexagon.app into /Applications first",
        ));
    }
    let app = current_exe
        .ancestors()
        .nth(3)
        .filter(|p| p.extension() == Some("app".as_ref()))
        .ok_or_else(denied)?;
    let meta = fs::symlink_metadata(app).map_err(|_| denied())?;
    if meta.is_symlink() || !meta.is_dir() {
        return Err(denied());
    }
    if !ops.is_dir_writable(app.parent().ok_or_else(denied)?) {
        return Err(refuse_policy(
            "Hexagon.app directory is not writable; move Hexagon.app into /Applications",
        ));
    }
    Ok(app.to_path_buf())
}

fn validate_staged_bundle(
    run_dir: &Path,
    ver: &str,
    active_parent: &Path,
    ops: &dyn LauncherOps,
) -> Result<PathBuf> {
    let staging_root = run_dir.join("upgrade-staging");
    let ver_dir = staging_root.join(ver);
    let staged = ver_dir.join("Hexagon.app");
    for dir in [run_dir, &staging_root, &ver_dir, &staged] {
        check_owned(dir, true)?;
    }
    check_owned(&staged.join("Contents/MacOS/hex-desktop"), false)?;
    if !ops.same_volume(&staged, active_parent)? {
        return Err(refuse_policy(
            "Staged update bundle and installed Hexagon.app must reside on the same volume",
        ));
    }
    Ok(staged)
}

fn rollback(
    active: &Path,
    prev: &Path,
    ops: &dyn LauncherOps,
    lifecycle: &dyn SwapLifecycle,
    reason: &str,
) -> Result<ApplyUpgradeOutcome> {
    let _ = ops.remove_dir_all(active);
    ops.rename_path(prev, active)?;
    let _ = lifecycle.resume_old_daemon();
    Ok(ApplyUpgradeOutcome::RolledBack {
        reason: reason.to_owned(),
    })
}

pub fn execute_swap_sync(
    req: &ApplyUpgradeRequest,
    prepared: Option<&PreparedUpgrade>,
    ctx: &SwapContext<'_>,
    ops: &dyn LauncherOps,
    lifecycle: &dyn SwapLifecycle,
) -> Result<ApplyUpgradeOutcome> {
    let expected = prepared.ok_or_else(denied)?;
    if !valid_version(&req.target_version)
        || !crate::pair::sha256_hex(req.binary_digest.as_str())
        || expected.target_version != req.target_version
        || expected.binary_digest != req.binary_digest
    {
        return Err(denied());
    }
    let active = validate_install_bundle(ctx.current_exe, ops)?;
    let active_parent = active.parent().ok_or_else(denied)?;
    let staged = validate_staged_bundle(ctx.run_dir, &req.target_version, active_parent, ops)?;
    match ops.read_upgrade_state(ctx.run_dir)? {
        Some(DiskUpgradeState::TrialPrepared { candidate_ver })
            if candidate_ver == req.target_version => {}
        _ => return Err(denied()),
    }
    if ctx.require_codesign {
        ops.verify_codesign(&staged)?;
    }
    lifecycle.suspend_daemon()?;
    let prev = active.with_extension("app.prev");
    let _ = ops.remove_dir_all(&prev);
    if let Err(err) = ops.rename_path(&active, &prev) {
        let _ = lifecycle.resume_old_daemon();
        return Err(err);
    }
    if let Err(err) = ops.rename_path(&staged, &active) {
        let _ = ops.rename_path(&prev, &active);
        let _ = lifecycle.resume_old_daemon();
        return Err(err);
    }
    let mut child = match ops.spawn_app(&active, &["--trial-upgrade"]) {
        Ok(c) => c,
        Err(_) => return rollback(&active, &prev, ops, lifecycle, "trial_spawn_failed"),
    };
    let deadline = Instant::now() + ctx.trial_timeout;
    loop {
        match ops.read_upgrade_state(ctx.run_dir) {
            Ok(Some(DiskUpgradeState::Committed { active_ver }))
                if active_ver == req.target_version =>
            {
                let _ = ops.remove_dir_all(&prev);
                lifecycle.on_committed_exit();
                return Ok(ApplyUpgradeOutcome::Committed {
                    active_version: active_ver,
                });
            }
            Ok(Some(DiskUpgradeState::RolledBack { reason })) => {
                child.terminate();
                return rollback(&active, &prev, ops, lifecycle, &reason);
            }
            _ => {}
        }
        let abort_reason = if matches!(child.try_exited(), Ok(Some(_)) | Err(_)) {
            Some("trial_process_exited")
        } else if Instant::now() >= deadline {
            Some("trial_timeout")
        } else {
            None
        };
        if let Some(reason) = abort_reason {
            child.terminate();
            return rollback(&active, &prev, ops, lifecycle, reason);
        }
        ops.sleep_poll(ctx.poll_interval);
    }
}

struct DesktopSwapLifecycle {
    host: std::sync::Arc<crate::host::Host>,
    handle: tokio::runtime::Handle,
    app: tauri::AppHandle,
}

impl SwapLifecycle for DesktopSwapLifecycle {
    fn suspend_daemon(&self) -> Result<()> {
        self.handle.block_on(self.host.suspend_for_upgrade())
    }
    fn resume_old_daemon(&self) -> Result<()> {
        self.handle.block_on(self.host.restart()).map(|_| ())
    }
    fn on_committed_exit(&self) {
        self.host.begin_close();
        let app = self.app.clone();
        drop(self.handle.spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            app.exit(0);
        }));
    }
}

pub async fn apply_restart(
    app: tauri::AppHandle,
    state: &Desktop,
    page: u64,
    req: ApplyUpgradeRequest,
) -> Result<ApplyUpgradeOutcome> {
    let peer_epoch = state.host.current()?.epoch;
    let prepared = state.take_prepared_upgrade(page, peer_epoch);
    let exe = std::env::current_exe().map_err(|_| unavailable())?;
    let run_dir = state.host.home().join(".hexagon/v2/run");
    let lifecycle = DesktopSwapLifecycle {
        host: state.host.clone(),
        handle: tokio::runtime::Handle::current(),
        app,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let ctx = SwapContext {
            current_exe: &exe,
            run_dir: &run_dir,
            require_codesign: crate::trust::EMBEDDED || !cfg!(debug_assertions),
            trial_timeout: TRIAL_BOOT_TIMEOUT,
            poll_interval: TRIAL_POLL_INTERVAL,
        };
        execute_swap_sync(
            &req,
            prepared.as_ref(),
            &ctx,
            &SystemLauncherOps,
            &lifecycle,
        )
    })
    .await
    .map_err(|_| unavailable())?
}
