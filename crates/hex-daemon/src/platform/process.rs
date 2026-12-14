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
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum Cleanup {
    Confirmed,
    Partial,
    Unknown,
}
#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub struct StopReport {
    pub leader_exit: Option<ExitStatus>,
    /// Confirmation is limited to the owned process group. A process that
    /// creates another session cannot be tracked using a PGID.
    pub cleanup: Cleanup,
}
pub struct RunRef {
    child: Child,
    group: Pid,
    report: Option<StopReport>,
    may_detach: bool,
}
impl RunRef {
    pub(super) fn launch(command: &mut Command, may_detach: bool) -> Result<Self> {
        let mut child = command.process_group(0).spawn()?;
        let group = Pid::from_raw(child.id() as i32);
        if group.as_raw() <= 1 || getpgid(Some(group)) != Ok(group) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Denied);
        }
        Ok(Self {
            child,
            group,
            report: None,
            may_detach,
        })
    }
    pub fn mode(&self) -> Mode {
        Mode::LocalUser
    }
    fn owns_group(&self) -> bool {
        self.report.is_none()
            && self.child.id() == self.group.as_raw() as u32
            && getpgid(Some(self.group)) == Ok(self.group)
    }
    pub fn cancel(&mut self) -> StopReport {
        self.stop()
    }
    pub fn stop(&mut self) -> StopReport {
        if let Some(report) = self.report {
            return report;
        }
        // Do not try_wait during the grace interval. Reaping the leader
        // would release its PID and make a later group signal unsafe.
        let term = self.owns_group() && killpg(self.group, Signal::SIGTERM).is_ok();
        if term {
            thread::sleep(Duration::from_millis(100));
        }
        let verified = self.owns_group();
        if verified {
            let _ = killpg(self.group, Signal::SIGKILL);
        } else {
            // Child still owns this unreaped PID even if its group is lost.
            let _ = self.child.kill();
        }
        let leader_exit = self.child.wait().ok();
        let cleanup = if leader_exit.is_none() {
            Cleanup::Unknown
        } else if self.may_detach {
            Cleanup::Partial
        } else if killpg(self.group, None) == Err(Errno::ESRCH) {
            Cleanup::Confirmed
        } else if verified {
            Cleanup::Partial
        } else {
            Cleanup::Unknown
        };
        let report = StopReport {
            leader_exit,
            cleanup,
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
                return Err(Error::Stopped);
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
pub(super) fn ready(fd: &impl AsFd, flags: PollFlags, end: Instant) -> Result<()> {
    let ms = end
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min(30000) as u16;
    if ms == 0 || poll(&mut [PollFd::new(fd.as_fd(), flags)], ms).map_err(|_| Error::Stopped)? == 0
    {
        return Err(Error::Stopped);
    }
    Ok(())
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
        if mode != Mode::LocalUser {
            return Err(Error::Denied);
        }
        agent.recheck()?;
        let mut cmd = command(agent.path());
        cmd.stderr(Stdio::null())
            .current_dir(&workspace.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        match agent.agent() {
            Agent::Devin | Agent::OpenCode | Agent::Agy => {
                cmd.arg("acp");
            }
            Agent::Gemini => {
                cmd.arg("--acp");
            }
            Agent::Codex | Agent::Claude => {}
        }
        self.gate
            .consume(self.session, agent.id(), Op::Run, permit)?;
        RunRef::launch(&mut cmd, false)
    }
}
