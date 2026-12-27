use super::{Agent, AgentRef, Host, Op, Permit};
use crate::{Error, Result};
use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, poll},
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use serde_json::Value;
use std::{
    io::{Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct WorkspaceRef(PathBuf);
impl WorkspaceRef {
    pub fn bind(root: &Path) -> Result<Self> {
        if !root.is_absolute() || !root.is_dir() {
            return Err(Error::Invalid);
        }
        Ok(Self(root.canonicalize()?))
    }
}

#[derive(PartialEq, Eq, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    LocalUser,
    Restricted,
}
#[derive(PartialEq, Eq, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Cleanup {
    Confirmed,
    Partial,
    Unknown,
}
#[derive(PartialEq, Eq, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum ProtocolCancel {
    Unsupported,
    NotRunning,
}
#[derive(PartialEq, Eq, Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum StopReason {
    MayDetach,
    UntrackedDescendants,
    GroupUnconfirmed,
    WaitFailed,
}
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub struct StopReport {
    pub protocol_cancel: ProtocolCancel,
    pub reason: StopReason,
    pub eof: bool,
    pub leader_exit: Option<ExitStatus>,
    /// Confirmation is limited to the owned process group. A process that
    /// creates another session cannot be tracked using a PGID.
    pub group_cleanup: Cleanup,
    /// A vanilla CLI gives no proof about escaped descendants.
    pub cleanup: Cleanup,
}
/// ```compile_fail,E0277
/// fn debug(run:hex_daemon::platform::RunRef){let _=format!("{run:?}");}
/// ```
/// ```compile_fail,E0277
/// fn display(run:hex_daemon::platform::RunRef){let _=format!("{run}");}
/// ```
/// ```compile_fail,E0277
/// fn serialize(run:hex_daemon::platform::RunRef){let _=serde_json::to_string(&run);}
/// ```
pub struct RunRef {
    credential_pipe: bool,
    child: Child,
    group: Pid,
    report: Option<StopReport>,
    may_detach: bool,
}
impl RunRef {
    pub(crate) fn launch(command: &mut Command, may_detach: bool) -> Result<Self> {
        Self::adopt(command.process_group(0).spawn()?, may_detach)
    }
    fn adopt(mut child: Child, may_detach: bool) -> Result<Self> {
        let group = Pid::from_raw(child.id() as i32);
        // process_group(0) succeeded before spawn returned. Darwin may hide the
        // exited leader before our first observation. Keep exclusive wait ownership.
        let observed = getpgid(Some(group));
        if group.as_raw() <= 1 || !(observed == Ok(group) || observed == Err(Errno::ESRCH)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Denied);
        }
        Ok(Self {
            credential_pipe: false,
            child,
            group,
            report: None,
            may_detach,
        })
    }
    pub(crate) fn take_stdio(
        &mut self,
    ) -> Result<(std::process::ChildStdin, std::process::ChildStdout)> {
        Ok((
            self.child.stdin.take().ok_or(Error::Denied)?,
            self.child.stdout.take().ok_or(Error::Denied)?,
        ))
    }
    pub(crate) fn stopped(&self) -> bool {
        self.report.is_some()
    }
    pub(crate) fn owned_group(&self) -> i32 {
        self.group.as_raw()
    }
    // A persisted PGID is never authority to send a signal. Reuse may
    // postpone a restart, but it cannot cause an unrelated process to die.
    pub(crate) fn group_absent(group: i32) -> bool {
        group > 1 && killpg(Pid::from_raw(group), None) == Err(Errno::ESRCH)
    }
    pub fn mode(&self) -> Mode {
        Mode::LocalUser
    }
    fn owns_group(&self) -> bool {
        self.report.is_none()
            && self.child.id() == self.group.as_raw() as u32
            && getpgid(Some(self.group)) == Ok(self.group)
    }
    /// No ACP target session or prompt is negotiated in this host. A
    /// request-level cancel must never masquerade as terminating the CLI.
    pub fn cancel(&mut self) -> ProtocolCancel {
        if self.report.is_some() {
            ProtocolCancel::NotRunning
        } else {
            ProtocolCancel::Unsupported
        }
    }
    fn drain(&mut self, wait: Duration) -> bool {
        let Some(output) = self.child.stdout.as_mut() else {
            return false;
        };
        let until = Instant::now() + wait;
        let mut scratch = zeroize::Zeroizing::new([0u8; 4096]);
        loop {
            match ready(output, PollFlags::POLLIN, until) {
                Err(Error::Eof) => return true,
                Err(_) => return false,
                Ok(()) => match output.read(&mut *scratch) {
                    Ok(0) => return true,
                    Ok(_) => {}
                    Err(_) => return false,
                },
            }
        }
    }
    /// Bound a one-shot hook without releasing wait ownership of its
    /// leader. EOF alone is never success, even after the deadline.
    pub(crate) fn finish_hook(&mut self, wait: Duration) -> Result<()> {
        let drained = self.drain(wait);
        let report = self.stop();
        if drained
            && report.group_cleanup == Cleanup::Confirmed
            && report.leader_exit.is_some_and(|s| s.success())
        {
            Ok(())
        } else {
            Err(Error::OutcomeUnknown)
        }
    }
    pub fn stop(&mut self) -> StopReport {
        if let Some(report) = self.report {
            return report;
        }
        let protocol_cancel = self.cancel();
        let drained = self.drain(Duration::from_millis(10));
        self.child.stdin.take();
        // Do not try_wait during the grace interval. Reaping the leader
        // would release its PID and make a later group signal unsafe.
        let term = self.owns_group() && killpg(self.group, Signal::SIGTERM).is_ok();
        if term {
            thread::sleep(Duration::from_millis(100));
        }
        // On Darwin an exited but unreaped leader may return ESRCH.
        // launch verified the PGID and we still hold exclusive wait ownership.
        let verified = self.owns_group()
            || (self.child.id() == self.group.as_raw() as u32
                && getpgid(Some(self.group)) == Err(Errno::ESRCH));
        if verified {
            let _ = killpg(self.group, Signal::SIGKILL);
        } else {
            // Child still owns this unreaped PID even if its group is lost.
            let _ = self.child.kill();
        }
        let leader_exit = self.child.wait().ok();
        // Only observe after wait. A descendant can remain visible until
        // init reaps it, and the numeric PGID is no longer signal authority.
        let until = Instant::now() + Duration::from_millis(600);
        while verified && !Self::group_absent(self.group.as_raw()) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        let group_cleanup = if leader_exit.is_none() {
            Cleanup::Unknown
        } else if killpg(self.group, None) == Err(Errno::ESRCH) {
            Cleanup::Confirmed
        } else if verified {
            Cleanup::Partial
        } else {
            Cleanup::Unknown
        };
        let eof = drained || self.drain(Duration::from_millis(50));
        self.child.stdout.take();
        let report = StopReport {
            protocol_cancel,
            eof,
            reason: if leader_exit.is_none() {
                StopReason::WaitFailed
            } else if group_cleanup != Cleanup::Confirmed {
                StopReason::GroupUnconfirmed
            } else if self.may_detach {
                StopReason::MayDetach
            } else {
                StopReason::UntrackedDescendants
            },
            leader_exit,
            group_cleanup,
            cleanup: if self.may_detach || group_cleanup == Cleanup::Partial {
                Cleanup::Partial
            } else {
                Cleanup::Unknown
            },
        };
        self.report = Some(report);
        report
    }
    /// Keep stdin alive until the matching JSON-RPC reply. One outstanding
    /// request per run. Neither unsolicited frames nor raw stderr are logged.
    pub fn exchange(&mut self, id: u32, request: &[u8], timeout: Duration) -> Result<Value> {
        if !self.owns_group()
            || request.len() > 65535
            || request.contains(&b'\n')
            || timeout > Duration::from_secs(30)
        {
            return Err(Error::Invalid);
        }
        let end = Instant::now() + timeout;
        let input = self.child.stdin.as_mut().ok_or(Error::Denied)?;
        for chunk in request.chunks(512).chain(std::iter::once(b"\n".as_slice())) {
            ready(input, PollFlags::POLLOUT, end)?;
            input.write_all(chunk)?;
        }
        let output = self.child.stdout.as_mut().ok_or(Error::Denied)?;
        let mut line = Vec::new();
        let mut buf = [0; 4096];
        loop {
            ready(output, PollFlags::POLLIN, end)?;
            let n = output.read(&mut buf)?;
            if n == 0 {
                return Err(Error::Eof);
            }
            for &b in &buf[..n] {
                if b == b'\n' {
                    let response: Value =
                        serde_json::from_slice(&line).map_err(|_| Error::Invalid)?;
                    if response["id"] == id {
                        return Ok(response);
                    }
                    line.clear();
                } else if line.len() >= 65536 {
                    return Err(Error::Invalid);
                } else {
                    line.push(b)
                }
            }
        }
    }
}
pub(crate) fn ready(fd: &impl AsFd, flags: PollFlags, end: Instant) -> Result<()> {
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Timeout);
        }
        let ms = left.as_nanos().div_ceil(1_000_000).min(30_000) as u16;
        let mut fds = [PollFd::new(fd.as_fd(), flags)];
        match poll(&mut fds, ms) {
            Err(Errno::EINTR) | Ok(0) => continue,
            Err(e) => return Err(std::io::Error::from_raw_os_error(e as i32).into()),
            Ok(_) => {}
        }
        let state = fds[0].revents().ok_or(Error::Invalid)?;
        if state.intersects(PollFlags::POLLERR | PollFlags::POLLNVAL) {
            return Err(std::io::Error::other("descriptor error").into());
        }
        if state.contains(flags) {
            return Ok(());
        }
        if state.contains(PollFlags::POLLHUP) {
            return Err(Error::Eof);
        }
        return Err(Error::Invalid);
    }
}
impl Drop for RunRef {
    fn drop(&mut self) {
        self.stop();
    }
}
pub(super) fn command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.env_clear().env("PATH", "/usr/bin:/bin");
    cmd
}
impl Host<'_> {
    pub fn start(
        &self,
        agent: &AgentRef,
        workspace: &WorkspaceRef,
        mode: Mode,
        permit: Permit,
    ) -> Result<RunRef> {
        self.spawn_agent(agent, workspace, mode, permit, None)
    }
    pub fn start_with_credential<B: super::SecretStore>(
        &self,
        agent: &AgentRef,
        workspace: &WorkspaceRef,
        mode: Mode,
        permit: Permit,
        vault: &super::Vault<B>,
        credential: super::CredentialRef,
    ) -> Result<RunRef> {
        if mode != Mode::LocalUser {
            return Err(Error::Denied);
        }
        if agent.agent() == Agent::Devin {
            return Err(Error::Denied);
        }
        self.gate
            .check(self.session, agent.id(), Op::Run, &permit)?;
        vault.use_once(self, agent.id(), credential, |secret| {
            self.spawn_agent(agent, workspace, mode, permit, Some(secret))
        })?
    }
    fn spawn_agent(
        &self,
        agent: &AgentRef,
        workspace: &WorkspaceRef,
        mode: Mode,
        permit: Permit,
        secret: Option<&[u8]>,
    ) -> Result<RunRef> {
        if mode != Mode::LocalUser {
            return Err(Error::Denied);
        }
        let mark = |phase| {
            if let Some(startup) = self.startup {
                startup.mark(phase)
            }
        };
        mark(super::Phase::Recheck);
        agent.recheck()?;
        let mut cmd = command(agent.path());
        cmd.stderr(Stdio::null())
            .current_dir(&workspace.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        match agent.agent() {
            Agent::Devin => return Err(Error::Denied),
            Agent::OpenCode | Agent::Agy => {
                cmd.arg("acp");
            }
            Agent::Gemini => {
                cmd.arg("--acp");
            }
            Agent::Codex | Agent::Claude => {}
        }
        mark(super::Phase::Consume);
        self.gate
            .consume(self.session, agent.id(), Op::Run, permit)?;
        if let Some(bytes) = secret {
            use command_fds::{CommandFdExt, FdMapping};
            if bytes.is_empty() || bytes.len() > 4096 {
                return Err(Error::Denied);
            }
            // Only an explicitly selected pipe-aware adapter may receive
            // FD 3. This pipe is never an ACP stream or a PTY.
            let (reader, mut writer) = std::io::pipe()?;
            writer.write_all(bytes)?;
            drop(writer);
            cmd.fd_mappings(vec![FdMapping {
                parent_fd: reader.into(),
                child_fd: 3,
            }])
            .map_err(|_| Error::Denied)?;
        }
        mark(super::Phase::Spawn);
        let mut run = RunRef::launch(&mut cmd, false)?;
        run.credential_pipe = secret.is_some();
        Ok(run)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Capabilities {
    #[serde(rename = "targetReady")]
    pub target_ready: bool,
    #[serde(rename = "publisherVerified")]
    pub publisher_verified: bool,
    pub mode: Mode,
    pub credential_pipe: bool,
    pub protocol: super::Protocol,
    pub auth: super::Auth,
}
impl RunRef {
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            // ACP initialization alone cannot verify the publisher, user
            // authentication or creation of a vendor target session.
            target_ready: false,
            publisher_verified: false,
            mode: self.mode(),
            credential_pipe: self.credential_pipe,
            protocol: super::Protocol::Unknown,
            auth: super::Auth::Unknown,
        }
    }
}

#[cfg(test)]
#[test]
fn pre_observation_exit_preserves_wait_status() -> Result<()> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 2"])
        .process_group(0)
        .spawn()?;
    let group = Pid::from_raw(child.id() as i32);
    let until = Instant::now() + Duration::from_secs(2);
    while getpgid(Some(group)) != Err(Errno::ESRCH) {
        if Instant::now() >= until {
            let _ = child.wait();
            return Err(Error::Stopped);
        }
        thread::yield_now();
    }
    let mut run = RunRef::adopt(child, false)?;
    assert_eq!(run.stop().leader_exit.and_then(|s| s.code()), Some(2));
    Ok(())
}
