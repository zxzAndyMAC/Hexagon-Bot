//! Dedicated terminal for explicit human interaction. There is no history,
//! transcript, or channel from this terminal into an agent conversation.
use super::{
    Agent, AgentRef, Host, Op, Permit, RunRef, StopReport,
    process::{command, ready},
};
use crate::{Error, Result};
use nix::{
    fcntl::{FcntlArg, FdFlag, fcntl},
    poll::PollFlags,
    pty::openpty,
};
use ring::digest::{Context, SHA256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub struct Guide {
    master: File,
    run: RunRef,
    staging: Option<tempfile::NamedTempFile>,
}
impl Guide {
    fn open(cmd: &mut Command) -> Result<Self> {
        let pty = openpty(None, None).map_err(|_| Error::Denied)?;
        for fd in [&pty.master, &pty.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(|_| Error::Denied)?;
        }
        cmd.stdin(pty.slave.try_clone()?)
            .stdout(pty.slave.try_clone()?)
            .stderr(pty.slave);
        Ok(Self {
            master: pty.master.into(),
            run: RunRef::launch(cmd, true)?,
            staging: None,
        })
    }
    pub fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        ready(
            &self.master,
            PollFlags::POLLIN,
            Instant::now() + timeout.min(Duration::from_secs(30)),
        )?;
        match self.master.read(buf)? {
            0 => Err(Error::Eof),
            n => Ok(n),
        }
    }
    pub fn write(&mut self, input: &[u8]) -> Result<usize> {
        if input.len() > 4096 {
            return Err(Error::Invalid);
        }
        ready(
            &self.master,
            PollFlags::POLLOUT,
            Instant::now() + Duration::from_secs(1),
        )?;
        Ok(self.master.write(input)?)
    }
    pub fn stop(&mut self) -> StopReport {
        super::probe::invalidate_cache();
        self.run.stop()
    }
}

/// Human-readable CLI login hint surfaced for unauthenticated local backends.
#[must_use]
pub const fn login_hint(agent: Agent) -> &'static str {
    match agent {
        Agent::Codex => "codex login",
        Agent::Claude => "claude auth login",
        Agent::OpenCode => hex_agent::live::opencode_acp::OPENCODE_LOGIN_HINT,
        Agent::Agy => "agy login",
        Agent::Gemini => "gemini",
        Agent::Devin => hex_agent::live::devin_acp::DEVIN_UNSUPPORTED_REASON,
    }
}

/// Diagnostic guidance explaining why local Devin remains greyed out (`INV-P1BC-11`).
#[must_use]
pub const fn devin_diagnostic_guidance() -> &'static str {
    "Devin local execution is disabled until shared devin daemon isolation is verified; Devin Cloud wss://api.devin.ai/acp/live is never mixed into local Worktree backends."
}

impl Host<'_> {
    pub fn login(&self, agent: &AgentRef, permit: Permit) -> Result<Guide> {
        let args: &[&str] = match agent.agent() {
            Agent::Codex | Agent::Agy => &["login"],
            Agent::Claude => &["auth", "login"],
            Agent::OpenCode => &["acp", "--login"],
            Agent::Devin => {
                return Err(Error::Public(
                    hex_protocol::ErrorCode::Unsupported,
                    hex_agent::live::devin_acp::DEVIN_UNSUPPORTED_REASON,
                ));
            }
            Agent::Gemini => &[],
        };
        let mut cmd = agent.command()?;
        cmd.args(args).current_dir("/");
        if let Some(home) = std::env::var_os("HOME") {
            cmd.env("HOME", home);
        }
        self.gate
            .consume(self.session, agent.id(), Op::Login, permit)?;
        Guide::open(&mut cmd)
    }
}

/// Trusted host catalog input, never accepted on the driver or wire.
/// Only an already staged, signed release is supported. No network install.
pub struct Release {
    version: String,
    sha256: [u8; 32],
}
pub struct Preview {
    id: Uuid,
    staged: PathBuf,
    destination: PathBuf,
    version: String,
    sha256: [u8; 32],
}
impl Release {
    pub fn codex(version: &str, sha256: [u8; 32]) -> Result<Self> {
        if version.split('.').count() != 3
            || version
                .split('.')
                .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            version: version.into(),
            sha256,
        })
    }
    pub fn preview(&self, staged: &Path, home: &Path) -> Result<Preview> {
        let staged = staged.canonicalize()?;
        let dir = home.canonicalize()?.join(".local/bin");
        if dir.canonicalize()? != dir || !dir.is_dir() {
            return Err(Error::Denied);
        }
        let preview = Preview {
            id: Uuid::now_v7(),
            staged,
            destination: dir.join("codex"),
            version: self.version.clone(),
            sha256: self.sha256,
        };
        preview.verify()?;
        Ok(preview)
    }
}
impl Preview {
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn destination(&self) -> &Path {
        &self.destination
    }
    pub fn source(&self) -> String {
        format!(
            "https://github.com/openai/codex/releases/tag/rust-v{}",
            self.version
        )
    }
    pub(crate) fn verify(&self) -> Result<()> {
        let directory = self.destination.parent().ok_or(Error::Invalid)?;
        if directory.canonicalize()? != directory
            || self.destination.symlink_metadata().is_ok()
            || !self.staged.is_file()
        {
            return Err(Error::Denied);
        }
        let mut hash = Context::new(&SHA256);
        let mut f = File::open(&self.staged)?;
        let mut buf = [0; 32768];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if hash.finish().as_ref() != self.sha256
            || !command(Path::new("/usr/bin/codesign"))
                .args(["--verify", "--strict", "-R=anchor apple generic"])
                .arg(&self.staged)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?
                .success()
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl Host<'_> {
    fn stage(&self, preview: &Preview, permit: Permit) -> Result<tempfile::NamedTempFile> {
        use std::os::unix::fs::PermissionsExt;
        self.gate
            .check(self.session, preview.id(), Op::Install, &permit)?;
        preview.verify()?;
        // Verify a private copy on the destination volume. Linking this
        // exact inode publishes atomically and never overwrites an existing CLI.
        let mut stage =
            tempfile::NamedTempFile::new_in(preview.destination.parent().ok_or(Error::Invalid)?)?;
        std::io::copy(&mut File::open(&preview.staged)?, &mut stage)?;
        stage
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
        stage.as_file().sync_all()?;
        let frozen = Preview {
            id: preview.id,
            staged: stage.path().to_path_buf(),
            destination: preview.destination.clone(),
            version: preview.version.clone(),
            sha256: preview.sha256,
        };
        frozen.verify()?;
        self.gate
            .consume(self.session, preview.id(), Op::Install, permit)?;
        Ok(stage)
    }
    /// Public commands may close the socket immediately after the ACK. Publish
    /// the same verified staging inode synchronously without a connection-owned
    /// child. hard_link fails if a competing publisher created the destination.
    pub(crate) fn publish(&self, preview: &Preview, permit: Permit) -> Result<()> {
        let stage = self.stage(preview, permit)?;
        std::fs::hard_link(stage.path(), preview.destination())?;
        Ok(())
    }
    pub fn install(&self, preview: &Preview, permit: Permit) -> Result<Guide> {
        let stage = self.stage(preview, permit)?;
        let mut cmd = command(Path::new("/bin/ln"));
        cmd.arg("-h").arg(stage.path()).arg(&preview.destination);
        let mut guide = Guide::open(&mut cmd)?;
        guide.staging = Some(stage);
        Ok(guide)
    }
}
