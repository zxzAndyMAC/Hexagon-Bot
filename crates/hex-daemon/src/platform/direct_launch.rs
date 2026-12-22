//! Only a current, approved direct lease may use the host login environment.
#![forbid(unsafe_code)]
use super::{Agent, AgentRef, TrustTier};
use super::{
    Auth,
    probe_cache::{Handshake, InferenceLease, InferenceTarget, Live, NativeLaunchMode},
};
use crate::{Error, Result};
use hex_agent::live::{NativeBinding, TurnCancel};
use nix::unistd::{User, geteuid};
use std::time::{Duration, Instant};
use std::{
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, RwLock},
};
pub(crate) type ModeState = Arc<RwLock<(hex_protocol::NativeExecutionMode, TurnCancel)>>;
#[derive(Clone)]
pub(super) struct DirectHome(std::path::PathBuf);
impl InferenceLease {
    pub(crate) fn direct_home(&self) -> Option<&std::path::Path> {
        match self.launch_mode {
            NativeLaunchMode::Tier1Confined => None,
            NativeLaunchMode::Tier2LocalLoginDirect => {
                self.host_home.as_ref().map(|home| home.0.as_path())
            }
        }
    }
    pub(crate) fn direct_revocation(&self) -> Option<&hex_agent::live::TurnCancel> {
        (self.launch_mode == NativeLaunchMode::Tier2LocalLoginDirect).then_some(&self.revoked)
    }
    pub(crate) fn expires(&self) -> Instant {
        self.expires
    }
}
pub(crate) struct Execution {
    pub state: ModeState,
    pub home: std::path::PathBuf,
    pub relay: std::sync::Weak<super::relay_authority::RelayAuthority>,
}
impl AgentRef {
    pub(crate) fn direct_local_login(
        &self,
        binding: &NativeBinding,
        mut cmd: Command,
        home: &Path,
    ) -> Result<Command> {
        self.verify_content()?;
        let program = self.verified_node().map_or(self.path(), |n| &n.path);
        let root = binding.root.symlink_metadata()?;
        let private = binding.private_home.symlink_metadata()?;
        if !self.in_controlled_root()
            || self.trust_tier() == TrustTier::UserLocalUnsigned
            || cmd.get_program() != program.as_os_str()
            || binding.binary != self.binary_sha256()
            || binding.ade.is_some()
            || cmd.get_current_dir() != Some(&binding.root)
            || !root.is_dir()
            || (root.dev(), root.ino()) != binding.identity
            || binding.root.canonicalize()? != binding.root
            || !private.is_dir()
            || private.mode() & 0o7777 != 0o700
            || private.uid() != geteuid().as_raw()
            || binding.private_home.canonicalize()? != binding.private_home
            || home.canonicalize()? != home
            || !home.is_dir()
            || cmd.get_args().any(|v| v == "--bare")
        {
            return Err(Error::Denied);
        }
        let user = User::from_uid(geteuid())
            .map_err(|_| Error::Denied)?
            .ok_or(Error::Denied)?;
        cmd.env_clear()
            .env("HOME", home)
            .env("USER", &user.name)
            .env("LOGNAME", &user.name)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", &binding.private_home)
            .env("NO_COLOR", "1")
            .env("LANG", "en_US.UTF-8");
        if self.agent() == Agent::Claude {
            cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        }
        cmd.current_dir(&binding.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        Ok(cmd)
    }
}

impl Live {
    pub(crate) fn relay_ready(&self) -> bool {
        self.execution.as_ref().is_some_and(|e| {
            e.relay
                .upgrade()
                .is_some_and(|r| r.ready(self.installation.agent()))
        })
    }
    pub(crate) fn direct(&self) -> bool {
        self.execution.as_ref().is_some_and(|e| {
            e.state
                .read()
                .is_ok_and(|s| s.0 == hex_protocol::NativeExecutionMode::Tier2LocalLoginDirect)
        })
    }
    pub(crate) fn direct_lease(
        &self,
        target: &InferenceTarget,
        generation: u128,
    ) -> Result<InferenceLease> {
        let execution = self.execution.as_ref().ok_or(Error::Denied)?;
        let mode = execution.state.read().map_err(|_| Error::Stopped)?;
        if mode.0 != hex_protocol::NativeExecutionMode::Tier2LocalLoginDirect
            || !self.current()
            || self.report.auth != Auth::Authenticated
            || self.installation.agent() != target.agent
            || !matches!(
                target.agent,
                Agent::Agy | Agent::Codex | Agent::Claude | Agent::Gemini
            )
            || !self.installation.in_controlled_root()
            || self.installation.trust_tier() == super::TrustTier::UserLocalUnsigned
        {
            return Err(Error::Denied);
        }
        self.record(generation, Handshake::default())?;
        let mut lease = InferenceLease::new(
            target,
            Instant::now() + Duration::from_secs(180),
            mode.1.clone(),
        );
        lease.launch_mode = NativeLaunchMode::Tier2LocalLoginDirect;
        lease.host_home = Some(DirectHome(execution.home.clone()));
        Ok(lease)
    }
}
