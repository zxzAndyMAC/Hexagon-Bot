//! macOS/Unix private process group. Never signal a supplied or reaped PID.
use super::*;
use crate::cli_selection::{Evidence, Product, Target, selection_args, valid_version};
use CliVersion::{ClaudeStreamV1, CodexExecV1, GeminiStreamV1};
use nix::{
    errno::Errno,
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use std::{
    fs::{File, Metadata},
    io::Read,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Instant,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{ChildStdin, ChildStdout},
};
mod gemini;
mod prepare;
mod trust;
#[cfg(test)]
pub(super) use prepare::reserve_all;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    Codex,
    Claude,
    Gemini,
    Agy,
    #[cfg(test)]
    Fixture(&'static str),
}
fn identity(meta: &Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn open_executable(path: &Path) -> Result<File> {
    File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Denied)
}

// Reject env/node shims and implicit shell fallback. The host must attest the
// entire executable, including the body of any fixed system-shell script.
fn check_launcher(file: &mut File, mode: u32) -> Result<()> {
    let mut header = [0; 10];
    file.read_exact(&mut header).map_err(|_| Denied)?;
    let native = if cfg!(target_os = "macos") {
        matches!(
            &header[..4],
            b"\xcf\xfa\xed\xfe" | b"\xca\xfe\xba\xbe" | b"\xca\xfe\xba\xbf"
        )
    } else {
        header.starts_with(b"\x7fELF")
    };
    if mode & 0o111 == 0 || (!native && header != *b"#!/bin/sh\n") {
        return Err(Denied);
    }
    Ok(())
}

struct VerifiedSpec {
    home: Option<PathBuf>,
    expected_sha256: hex_core::ContentDigest,
    node: Option<trust::VerifiedNode>,
}

/// The host verifies the installation fingerprint/version before binding.
/// Only fixed local user installations and fixed commands are supported.
pub struct Installation {
    engine: Engine,
    path: PathBuf,
    identity: (u64, u64, i64, i64),
    selection: Vec<String>,
    verified: Option<VerifiedSpec>,
    #[cfg(test)]
    pub(super) before_ready: Option<Box<dyn FnOnce() + Send>>,
}
impl Installation {
    pub(super) fn draft_source(&self) -> Result<DraftSource> {
        Ok(match self.engine {
            Engine::Codex => DraftSource::Codex,
            Engine::Agy => DraftSource::Agy,
            Engine::Claude | Engine::Gemini => return Err(Denied),
            #[cfg(test)]
            Engine::Fixture(_) => DraftSource::Fixture,
        })
    }
    #[cfg(test)]
    pub(super) fn fixture(script: &'static str) -> Result<Self> {
        Self::pin(Engine::Fixture(script))
    }
    pub fn codex() -> Result<Self> {
        Self::pin(Engine::Codex)
    }
    /// Requires a host-verified build supporting restricted print mode (2.1.248+).
    pub fn claude() -> Result<Self> {
        Self::pin(Engine::Claude)
    }
    /// Host must verify headless plan and deny-policy support, including local overrides.
    pub fn gemini() -> Result<Self> {
        Self::pin(Engine::Gemini)
    }
    pub fn agy() -> Result<Self> {
        Self::pin(Engine::Agy)
    }
    /// Bind a daemon-verified executable inside the controlled trust roots.
    /// `engine` must be `"codex"`, `"claude"`, `"gemini"`, or `"agy"`.
    pub fn from_verified_path(
        engine: &str,
        canonical_path: PathBuf,
        expected_sha256: hex_core::ContentDigest,
        verified_node: Option<(PathBuf, hex_core::ContentDigest)>,
    ) -> Result<Self> {
        let home = std::env::home_dir().ok_or(Denied)?;
        Self::from_verified_path_in(
            engine,
            home,
            false,
            canonical_path,
            expected_sha256,
            verified_node,
        )
    }
    /// Bind a daemon-verified executable against an explicit host home directory.
    pub fn from_verified_path_with_home(
        engine: &str,
        home: PathBuf,
        canonical_path: PathBuf,
        expected_sha256: hex_core::ContentDigest,
        verified_node: Option<(PathBuf, hex_core::ContentDigest)>,
    ) -> Result<Self> {
        Self::from_verified_path_in(
            engine,
            home,
            true,
            canonical_path,
            expected_sha256,
            verified_node,
        )
    }
    fn from_verified_path_in(
        engine: &str,
        home: PathBuf,
        pin_home: bool,
        canonical_path: PathBuf,
        expected_sha256: hex_core::ContentDigest,
        verified_node: Option<(PathBuf, hex_core::ContentDigest)>,
    ) -> Result<Self> {
        let parsed = match engine {
            "codex" => Engine::Codex,
            "claude" => Engine::Claude,
            "gemini" => Engine::Gemini,
            "agy" => Engine::Agy,
            _ => return Err(Denied),
        };
        let node_ref = verified_node.as_ref().map(|(p, h)| (p.as_path(), *h));
        let verified = trust::verify_path(&home, &canonical_path, expected_sha256, node_ref)?;
        Ok(Self {
            engine: parsed,
            path: canonical_path,
            identity: verified.identity,
            selection: Vec::new(),
            verified: Some(VerifiedSpec {
                home: pin_home.then_some(home),
                expected_sha256,
                node: verified.node,
            }),
            #[cfg(test)]
            before_ready: None,
        })
    }
    fn pin(engine: Engine) -> Result<Self> {
        Self::pin_in(engine, &std::env::home_dir().ok_or(Denied)?)
    }
    fn pin_in(engine: Engine, home: &Path) -> Result<Self> {
        let name = match engine {
            Engine::Codex => "codex",
            Engine::Claude => "claude",
            Engine::Gemini => "gemini",
            Engine::Agy => "agy",
            #[cfg(test)]
            Engine::Fixture(_) => "/bin/sh",
        };
        let original = home.join(".local/bin").join(name);
        #[cfg(test)]
        let original = if matches!(engine, Engine::Fixture(_)) {
            original.canonicalize().map_err(|_| Unavailable)?
        } else {
            original
        };
        let path = original.canonicalize().map_err(|_| Unavailable)?;
        if path != original {
            let allowed = match engine {
                Engine::Codex => {
                    path.starts_with(home.join(".codex/packages/standalone"))
                        && path.ends_with("bin/codex")
                }
                Engine::Claude => {
                    path.parent() == Some(&home.join(".local/share/claude/versions"))
                        && path
                            .file_name()
                            .and_then(|v| v.to_str())
                            .is_some_and(valid_version)
                }
                _ => false,
            };
            if !allowed {
                return Err(Denied);
            }
        }
        let mut file = open_executable(&path)?;
        let meta = file.metadata().map_err(|_| Denied)?;
        if !meta.is_file() || meta.mode() & 0o022 != 0 {
            return Err(Denied);
        }
        if matches!(engine, Engine::Claude | Engine::Gemini) {
            check_launcher(&mut file, meta.mode())?;
        }
        Ok(Self {
            engine,
            path,
            identity: identity(&meta),
            selection: Vec::new(),
            verified: None,
            #[cfg(test)]
            before_ready: None,
        })
    }
    /// The host attests the version and capabilities independently. `binary` is
    /// SHA-256 of the executable bytes, distinct from the host's installation pin.
    pub fn with_selection(
        mut self,
        target: Target<'_>,
        requested: Option<EffortLevel>,
        evidence: Option<&Evidence<'_>>,
    ) -> Result<Self> {
        if !matches!(
            (self.engine, target.product),
            (Engine::Codex, Product::Codex)
                | (Engine::Claude, Product::Claude)
                | (Engine::Gemini, Product::Gemini)
        ) {
            return Err(Denied);
        }
        if self.engine == Engine::Claude
            && self.verified.is_none()
            && !self.path.ends_with("bin/claude")
            && self.path.file_name() != Some(target.version.as_ref())
        {
            return Err(Denied);
        }
        self.selection = selection_args(target, requested, evidence)?;
        let mut file = open_executable(&self.path)?;
        if identity(&file.metadata().map_err(|_| Denied)?) != self.identity {
            return Err(Denied);
        }
        let mut hash = hex_core::Sha256::new();
        let mut buf = [0; 32768];
        loop {
            let n = file.read(&mut buf).map_err(|_| Denied)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if hash.finalize() != target.binary
            || identity(&file.metadata().map_err(|_| Denied)?) != self.identity
        {
            return Err(Denied);
        }
        Ok(self)
    }
    fn attach_images(&mut self, model: &str, paths: Vec<PathBuf>) -> Result<()> {
        if self.engine != Engine::Codex || self.selection.get(1).map(String::as_str) != Some(model)
        {
            return Err(AgentError::UnsupportedAttachment);
        }
        for path in paths {
            self.selection.push("--image".into());
            self.selection
                .push(path.into_os_string().into_string().map_err(|_| Denied)?);
        }
        Ok(())
    }
    fn command(
        &self,
        home: &Path,
        cwd: &Path,
        cli: Option<CliVersion>,
    ) -> Result<(Command, Option<gemini::Policy>)> {
        if !cwd.is_absolute() {
            return Err(Denied);
        }
        let mut cmd = if let Some(spec) = &self.verified {
            let effective_home = spec.home.as_deref().unwrap_or(home);
            let node_ref = spec.node.as_ref().map(|n| (n.path.as_path(), n.sha256));
            let rechecked =
                trust::verify_path(effective_home, &self.path, spec.expected_sha256, node_ref)?;
            if rechecked.identity != self.identity {
                return Err(Denied);
            }
            match (&spec.node, &rechecked.node) {
                (Some(expected), Some(actual)) => {
                    if actual.path != expected.path || actual.identity != expected.identity {
                        return Err(Denied);
                    }
                    let mut c = Command::new(&expected.path);
                    c.arg(&self.path);
                    c
                }
                (None, None) => Command::new(&self.path),
                _ => return Err(Denied),
            }
        } else {
            let now = Self::pin_in(self.engine, home)?;
            if self.path != now.path || self.identity != now.identity {
                return Err(Denied);
            }
            Command::new(&self.path)
        };
        let effective_home = self
            .verified
            .as_ref()
            .and_then(|s| s.home.as_deref())
            .unwrap_or(home);
        cmd.current_dir(cwd)
            .env_clear()
            .env("HOME", effective_home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        let mut policy = None;
        match (self.engine, cli) {
            (Engine::Codex, Some(CodexExecV1)) => {
                cmd.args([
                    "--no-daemon",
                    "exec",
                    "--ignore-user-config",
                    "--ignore-rules",
                    "--sandbox",
                    "read-only",
                    "--skip-git-repo-check",
                    "--ephemeral",
                    "--json",
                ])
                .args(&self.selection)
                .arg("-");
            }
            (Engine::Claude, Some(ClaudeStreamV1)) => {
                cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
                    .args(ClaudeStreamV1.args())
                    .args([
                        "--restricted",
                        "--permission-mode",
                        "plan",
                        "--tools",
                        "",
                        "--strict-mcp-config",
                        "--disallowedTools",
                        "mcp__*",
                        "--disable-slash-commands",
                        "--no-session-persistence",
                    ])
                    .args(&self.selection);
            }
            (Engine::Gemini, Some(GeminiStreamV1)) => {
                cmd.args(GeminiStreamV1.args())
                    .args(["--approval-mode", "plan", "--extensions", "none"])
                    .args(&self.selection);
                policy = Some(gemini::Policy::attach(&mut cmd)?);
            }
            (Engine::Agy, None) => {
                cmd.args([
                    "acp",
                    "--sandbox",
                    "--disable-telemetry",
                    "--log-file",
                    "/dev/null",
                ]);
            }
            #[cfg(test)]
            (Engine::Fixture(script), None | Some(CodexExecV1)) => {
                cmd.args(["-c", script]);
            }
            _ => return Err(Denied),
        }
        Ok((cmd, policy))
    }
}

struct Group {
    child: Child,
    id: Pid,
    verified: bool,
    cancel: TurnCancel,
}
impl Group {
    fn start(cmd: &mut Command, cancel: TurnCancel) -> Result<Self> {
        let child = cmd.spawn().map_err(|_| Unavailable)?;
        let id = Pid::from_raw(child.id() as i32);
        let verified = id.as_raw() > 1 && getpgid(Some(id)) == Ok(id);
        let group = Self {
            child,
            id,
            cancel,
            verified,
        };
        if !verified {
            return Err(Denied);
        }
        Ok(group)
    }
    fn owned(&self) -> bool {
        // Darwin returns ESRCH for an exited leader even before wait. Its PID
        // is still reserved, so the originally verified group cannot be reused.
        // The host must leave SIGCHLD and exclusive wait ownership with us.
        self.verified
            && self.child.id() == self.id.as_raw() as u32
            && match getpgid(Some(self.id)) {
                Ok(id) => id == self.id,
                Err(Errno::ESRCH) => true,
                Err(_) => false,
            }
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        self.child.stdin.take();
        self.child.stdout.take();
        // No wait/try_wait until the last signal: the child still owns its PID.
        if self.owned() {
            let _ = killpg(self.id, Signal::SIGTERM);
            std::thread::sleep(Duration::from_millis(30));
        }
        if !self.owned() || killpg(self.id, Signal::SIGKILL).is_err() {
            let _ = self.child.kill();
        }
        let until = Instant::now() + Duration::from_millis(600);
        let mut status = None;
        let group = loop {
            if status.is_none() {
                match self.child.try_wait() {
                    Ok(s) => status = s,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break Cleanup::Unknown,
                }
            }
            // A group probe can be inconclusive while descendants are exiting.
            // After wait, only observe. Never signal again, even on an error.
            let probe = if status.is_some() {
                if !self.verified {
                    break Cleanup::Unknown;
                }
                match killpg(self.id, None) {
                    Err(Errno::ESRCH) => break Cleanup::Confirmed,
                    Err(_) => Cleanup::Unknown,
                    Ok(()) => Cleanup::Partial,
                }
            } else {
                Cleanup::Unknown
            };
            if Instant::now() >= until {
                break probe;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = self.cancel.0.exit.set(GroupExit {
            leader_reaped: status.is_some(),
            code: status.and_then(|s| s.code()),
            signal: status.and_then(|s| s.signal()),
            group,
        });
    }
}

impl<H: LiveHost> LiveTurn<'_, H> {
    pub(super) async fn native(
        &mut self,
        mut installation: Installation,
        mut first: Outbound,
        media: Media,
        observed: &mut Observation,
    ) -> Result<()> {
        let cli = match &mut first {
            Outbound::Cli { profile, stdin } if matches!(self.session.protocol, Protocol::Cli(p) if p == *profile) =>
            {
                media.append_text(stdin)?;
                if !media.paths.is_empty() {
                    let slot = self.lane.current_slot(self.session.dispatch())?;
                    installation.attach_images(&slot.model_id, media.paths)?;
                }
                Some(*profile)
            }
            Outbound::Rpc(_) if self.session.awaiting_initialize() => None,
            _ => return Err(Denied),
        };
        let cwd = self.host.workspace(&self.session.spec.run)?;
        let mut prepared =
            prepare::command(installation, cwd, self.lane.draft.is_some(), cli).await?;
        let current = self.host.workspace(&self.session.spec.run)?;
        if prepared.command.get_current_dir() != Some(Path::new(&current)) {
            return Err(Denied);
        }
        self.check()?;
        let mut group = Group::start(&mut prepared.command, self.cancel.clone())?;
        let mut stdin = Some(
            ChildStdin::from_std(group.child.stdin.take().ok_or(Unavailable)?)
                .map_err(|_| Unavailable)?,
        );
        let mut stdout = ChildStdout::from_std(group.child.stdout.take().ok_or(Unavailable)?)
            .map_err(|_| Unavailable)?;
        let mut next = Some(first);
        let mut buf = Zeroizing::new([0u8; 8192]);
        let steer_notify = self.host.steer_notify();
        let mut acp_steer_deadline: Option<tokio::time::Instant> = None;
        loop {
            while let Some(io) = next.take() {
                self.check()?;
                let input = stdin.as_mut().ok_or(Denied)?;
                match io {
                    Outbound::Cli {
                        profile,
                        stdin: prompt,
                    } if cli == Some(profile) => {
                        input
                            .write_all(prompt.as_bytes())
                            .await
                            .map_err(|_| Unavailable)?;
                        observed.prompted = true;
                        stdin.take(); // One-shot CLI prompts end at EOF.
                    }
                    Outbound::Rpc(line) if cli.is_none() => {
                        let rpc: Value = serde_json::from_slice(&line).map_err(|_| Denied)?;
                        input.write_all(&line).await.map_err(|_| Unavailable)?;
                        if rpc["method"] == "session/prompt" {
                            observed.prompted = true;
                        }
                    }
                    _ => return Err(Denied),
                }
                next = self.take()?;
            }
            self.flush_acp_steer_events(&mut acp_steer_deadline)?;
            let steer_notified = steer_notify.as_ref().map(|n| n.notified());
            tokio::pin!(steer_notified);
            if let Some(fut) = steer_notified.as_mut().as_pin_mut() {
                fut.enable();
            }
            if cli.is_none() {
                self.try_dispatch_acp_steer(&mut stdin, &mut acp_steer_deadline)
                    .await?;
            }
            let can_poll_steer = cli.is_none()
                && steer_notify.is_some()
                && self.session.acp_in_prompt_phase()
                && self.session.steer_capability() == SteerCapability::OverlappingPrompt
                && !self.session.acp_has_pending_steer();
            let count = tokio::select! {
                biased;
                () = async {
                    if let Some(dl) = acp_steer_deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if acp_steer_deadline.is_some() => {
                    acp_steer_deadline = None;
                    if let Some((steer_id, disposition)) = self.session.expire_acp_steer_unknown() {
                        let fence = self.session.dispatch().clone();
                        self.host.resolve_steer(&fence, &steer_id, disposition)?;
                    }
                    continue;
                }
                () = async {
                    if let Some(fut) = steer_notified.as_mut().as_pin_mut() {
                        fut.await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if can_poll_steer => {
                    self.try_dispatch_acp_steer(&mut stdin, &mut acp_steer_deadline)
                        .await?;
                    continue;
                }
                read_res = stdout.read(&mut *buf) => match read_res {
                    Ok(n) => n,
                    Err(_) => {
                        if let Some((steer_id, disposition)) = self.session.expire_acp_steer_unknown() {
                            let fence = self.session.dispatch().clone();
                            let _ = self.host.resolve_steer(&fence, &steer_id, disposition);
                        }
                        return Err(Unavailable);
                    }
                }
            };
            if count == 0 {
                self.eof()?;
                self.flush_acp_steer_events(&mut acp_steer_deadline)?;
                if self.session.terminal() != Some(&Stop::Completed) {
                    return Ok(());
                }
                break;
            }
            self.feed(&buf[..count])?;
            self.flush_acp_steer_events(&mut acp_steer_deadline)?;
            if self.session.terminal().is_some() {
                break;
            }
            next = self.take()?;
            tokio::task::yield_now().await;
        }
        drop(stdin);
        // Completion may precede CLI shutdown by seconds. Drain trailing bytes
        // without dispatching them. Keep the PID reserved through the last signal.
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Ok(1..) = stdout.read(&mut *buf).await {
                tokio::task::yield_now().await;
            }
            // On Darwin an exited, unreaped leader disappears from getpgid.
            // EOF alone does not demonstrate process exit.
            #[cfg(target_os = "macos")]
            while getpgid(Some(group.id)) == Ok(group.id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            #[cfg(not(target_os = "macos"))]
            tokio::time::sleep(Duration::from_millis(50)).await;
        })
        .await;
        drop(group);
        prepared.finish().await
    }
}

#[cfg(test)]
mod tests;
