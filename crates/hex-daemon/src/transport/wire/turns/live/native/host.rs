//! Workspace confinement and A3 native host callbacks.
use super::approval::Operation;
use super::*;
use crate::transport::wire::turns::approval as ledger;
use agent::live::{Cleanup, GroupExit, NativeCall, NativeHost, NativeReceipt};
use hex_core::ToolRiskClass as Risk;
use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    process::{Child, Command},
};

pub(in crate::transport::wire::turns::live) struct RestrictedDir {
    // Close the pinned directory handle before TempDir removes the directory.
    _handle: File,
    dir: tempfile::TempDir,
    path: String,
    identity: (u64, u64),
}

impl RestrictedDir {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let canonical = dir.path().canonicalize()?;
        std::fs::set_permissions(&canonical, Permissions::from_mode(0o500))?;
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC)
            .open(&canonical)?;
        let meta = handle.metadata()?;
        require(meta.is_dir() && meta.mode() & 0o222 == 0)?;
        let path = canonical.to_str().ok_or(Error::Denied)?.to_owned();
        Ok(Self {
            _handle: handle,
            dir,
            path,
            identity: (meta.dev(), meta.ino()),
        })
    }

    fn path(&self) -> Result<&str> {
        let meta = std::fs::symlink_metadata(&self.path)?;
        require(
            meta.is_dir() && meta.mode() & 0o222 == 0 && (meta.dev(), meta.ino()) == self.identity,
        )?;
        Ok(&self.path)
    }
}

impl Drop for RestrictedDir {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.dir.path(), Permissions::from_mode(0o700));
    }
}

pub(in crate::transport::wire::turns::live) struct NativeDirectory {
    directory: Directory,
    pub(in crate::transport::wire::turns::live) samples:
        std::collections::VecDeque<(Arc<providers::Route>, Instant)>,
}

enum Directory {
    EphemeralChat {
        dir: chat_dir::ChatSandboxDir,
        plan: Option<Arc<NativePlan>>,
    },
    Bound {
        root: input::CheckedRoot,
        plan: Option<Arc<NativePlan>>,
        restricted: Option<RestrictedDir>,
    },
    Private(tempfile::TempDir),
    Restricted(RestrictedDir),
}

impl NativeDirectory {
    pub(in crate::transport::wire::turns::live) fn prepare(
        agent: Agent,
        direct: bool,
        root: Option<&input::Root>,
        store: &Store,
        session: &SessionId,
    ) -> Result<Self> {
        let directory = match root {
            Some(root) => Directory::Bound {
                root: root.prepare(store, session)?,
                plan: None,
                restricted: None,
            },
            None if direct => Directory::EphemeralChat {
                dir: chat_dir::ChatSandboxDir::new()?,
                plan: None,
            },
            None if matches!(agent, Agent::Claude | Agent::Gemini) => {
                Directory::Restricted(RestrictedDir::new()?)
            }
            None => Directory::Private(tempfile::tempdir()?),
        };
        Ok(Self {
            directory,
            samples: Default::default(),
        })
    }

    pub(in crate::transport::wire::turns::live) fn path(&self) -> Result<&str> {
        match &self.directory {
            Directory::EphemeralChat { dir, .. } => Ok(dir.path()?),
            Directory::Private(p) => p.path().to_str().ok_or(Error::Denied),
            Directory::Bound {
                root, restricted, ..
            } => {
                let path = root.path()?;
                restricted.as_ref().map_or(Ok(path), RestrictedDir::path)
            }
            Directory::Restricted(dir) => dir.path(),
        }
    }

    pub(in crate::transport::wire::turns::live) fn recheck(
        &self,
    ) -> Result<Option<Arc<NativePlan>>> {
        self.path()?;
        match &self.directory {
            Directory::Bound { plan, .. } | Directory::EphemeralChat { plan, .. } => {
                plan.clone().map(Some).ok_or(Error::Denied)
            }
            _ => Ok(None),
        }
    }
}

impl Host {
    pub(in crate::transport::wire::turns::live) fn native_plan(
        &mut self,
        route: &Arc<providers::Route>,
    ) -> Result<Option<Arc<NativePlan>>> {
        require(
            !self.dispatched
                && self.bound.is_none()
                && !self.token.is_cancelled()
                && !self.unknown_side_effect.load(Ordering::Acquire),
        )?;
        let direct = route.live_probe().is_some_and(|v| v.direct());
        let (path, plan, restricted) = match &mut self.cwd.as_mut().ok_or(Error::Denied)?.directory
        {
            Directory::Bound {
                root,
                plan,
                restricted,
            } => (root.path()?, plan, Some(restricted)),
            Directory::EphemeralChat { dir, plan } if direct => (dir.path()?, plan, None),
            _ => return Err(Error::Denied),
        };
        require(plan.is_none())?;
        let lane = self.lane.clone();
        let rights = self.rt.store.db.call(move |db| policy(db, &lane))?;
        let request = self.request_id.to_string();
        let agent = route.native().ok_or(Error::Denied)?;
        use NativeProtocol::*;
        let protocol = match agent {
            Agent::Codex if route.live_probe().is_some_and(|v| v.report.legacy_codex) => {
                LegacyCodex
            }
            Agent::Codex => CodexAppServer,
            Agent::Claude => ClaudeStream,
            Agent::Gemini => GeminiAcp,
            Agent::Agy => AgyAcp,
            _ => return Err(Error::Denied),
        };
        let mode = if restricted.is_none() {
            core::SessionPermissionMode::ReadOnlyPlan
        } else {
            rights.effective()
        };
        let channel = if let Some(proof) = route.live_probe() {
            let meta = std::fs::symlink_metadata(path)?;
            let target = InferenceTarget {
                agent,
                backend: route.id.to_string(),
                model: self.lane.active.summary.model_id.clone(),
                session: self.lane.active.session_id.to_string(),
                subject: self.lane.active.summary.bot_id.to_string(),
                request: request.clone(),
                protocol,
                mode,
                binary: proof.installation.binary_sha256(),
                installation: proof.installation.identity_stamp(),
                root: (meta.dev(), meta.ino()),
            };
            let generation = u128::from_be_bytes(*self.run.as_bytes());
            let channel = if direct {
                Some(proof.direct_lease(&target, generation)?)
            } else {
                proof.authorize(&target, generation)?
            };
            self.rt.changes.notify();
            channel
        } else {
            None
        };
        let legacy = channel.is_none() && mode == core::SessionPermissionMode::ReadOnlyPlan;
        if channel.is_none() && !legacy && route.live_probe().is_some() {
            return Err(Error::Rpc(ErrorCode::BackendBlocked));
        }
        let selected = Arc::new(NativePlan {
            route: route.clone(),
            request,
            rights,
            protocol,
            channel,
            admitted: AtomicBool::new(false),
        });
        if legacy {
            let initial = selected.clone();
            let lane = self.lane.clone();
            self.rt.store.db.call(move |db| initial.check(db, &lane))?;
            if matches!(agent, Agent::Claude | Agent::Gemini) {
                *restricted.ok_or(Error::Denied)? = Some(RestrictedDir::new()?);
            }
        }
        *plan = Some(selected.clone());
        Ok((!legacy).then_some(selected))
    }
}

impl NativeRun {
    pub(super) fn current(&self) -> Result<()> {
        require(
            self.channel.current()
                && !self.parent.is_cancelled()
                && !self.guard.is_cancelled()
                && !self.guard.cancel_token().is_cancelled()
                && self.installation.current_identity()
                && Instant::now() < self.binding.expires,
        )?;
        require(
            self.rt
                .providers
                .route(&self.route.id)
                .is_some_and(|r| Arc::ptr_eq(&r, &self.route)),
        )?;
        self.route.readiness()?;
        let lane = self.lane.clone();
        let claim = self
            .registered
            .load(Ordering::Acquire)
            .then(|| self.checkpoint.clone());
        let current = self.rt.store.db.call(move |db| {
            if let Some(claim) = claim {
                claim.check(db)?;
            }
            policy(db, &lane)
        })?;
        self.anchor.verify(&self.rt.store.root)?;
        self.private.verify()?;
        // Custom exclusion rules cannot be expressed by the static sandbox profile.
        if let Some(root) = &self.root {
            require(matches!(
                root.shield()?.state(),
                core::HexignoreState::Absent | core::HexignoreState::Active { rule_count: 0 }
            ))?;
        } else {
            require(
                self.binding.mode() == core::SessionPermissionMode::ReadOnlyPlan
                    && self.binding.ade.is_none(),
            )?;
        }
        let m = self.binding.root.symlink_metadata()?;
        require(current == self.policy && m.is_dir() && (m.dev(), m.ino()) == self.binding.identity)
    }

    pub(super) fn negotiated(&self, tools: bool) -> agent::Result<()> {
        if !self.channel.current() {
            return Err(Denied);
        }
        let codex = self.binding.protocol == NativeProtocol::CodexAppServer;
        if tools {
            self.tools_confirmed.store(true, Ordering::Release);
        }
        if let Some(proof) = self.route.live_probe() {
            proof
                .record(
                    self.generation,
                    Handshake {
                        channel: Some(self.channel.clone()),
                        tools: self.tools_confirmed.load(Ordering::Acquire),
                        resume: self.resume.is_some(),
                        mcp: false,
                        steer: codex,
                        acp: matches!(
                            self.binding.protocol,
                            NativeProtocol::GeminiAcp | NativeProtocol::AgyAcp
                        ),
                    },
                )
                .map_err(|_| Denied)?;
        }
        if codex {
            self.steer
                .set_capability(core::SteerCapability::ActiveToolBoundary);
            self.steer
                .set_phase(core::TurnSteerPhase::StreamingOrToolLoop);
        }
        self.rt.changes.notify();
        Ok(())
    }
}

impl NativeHost for NativeRun {
    fn binding(&self) -> agent::Result<NativeBinding> {
        self.current().map_err(|_| agent::AgentError::Stale)?;
        Ok(self.binding.clone())
    }

    fn codex_relay_model(&self) -> agent::Result<Option<&str>> {
        let Some(plan) = &self.channel.relay_plan else {
            return Ok(None);
        };
        if !plan.started.load(Ordering::Acquire)
            || !self.channel.current()
            || plan.model.trim().is_empty()
        {
            return Err(Denied);
        }
        Ok(Some(&plan.model))
    }

    fn redactor(&self) -> &core::SecretRedactor {
        &self.redactor
    }

    fn register(&self, binding: &NativeBinding, cancel: &TurnCancel) -> agent::Result<()> {
        if self.binding()? != *binding || self.registered.load(Ordering::Acquire) {
            return Err(Denied);
        }
        let cancel = cancel.clone();
        self.guard
            .register_revoker(Box::new(move || cancel.cancel()));
        let checkpoint = self.checkpoint.clone();
        let resume = self.resume.clone();
        self.rt
            .store
            .db
            .write(move |db| checkpoint.register(db, resume.as_deref()))
            .map_err(|_| Denied)?;
        self.registered.store(true, Ordering::Release);
        Ok(())
    }

    fn direct_revocation(&self) -> Option<&TurnCancel> {
        self.channel.direct_revocation()
    }
    fn launch(&self, binding: &NativeBinding, command: Command) -> agent::Result<Child> {
        if !self.registered.load(Ordering::Acquire) || self.binding()? != *binding {
            return Err(Denied);
        }
        if let Some(home) = self.channel.direct_home() {
            let mut cmd = self
                .installation
                .direct_local_login(binding, command, home)
                .map_err(|_| Denied)?;
            if self.binding()? != *binding || !self.channel.current() {
                return Err(Denied);
            }
            return cmd.spawn().map_err(|_| agent::AgentError::Unavailable);
        }
        let relay = self.channel.open_relay(
            binding,
            self.guard.cancel_token(),
            self.parent.clone(),
            self.active.clone(),
        )?;
        if binding.protocol == NativeProtocol::CodexAppServer
            && self.codex_relay_model()?.is_some() != relay.is_some()
        {
            return Err(Denied);
        }
        if let Some(handle) = relay.clone() {
            self.guard
                .register_revoker(Box::new(move || handle.cancel()));
        }
        if self.binding()? != *binding {
            return Err(Denied);
        }
        let mut sandbox = self
            .installation
            .confined(binding, command, &self.staging, relay.as_deref())
            .map_err(|_| Denied)?;
        if self.binding()? != *binding || !self.channel.current() {
            return Err(Denied);
        }
        if relay.is_some() {
            self.private.configured().map_err(|_| Denied)?;
        }
        sandbox.spawn().map_err(|_| agent::AgentError::Unavailable)
    }

    fn open_acp(
        &self,
        backend: agent::AcpBackend,
    ) -> agent::Result<(agent::Session, agent::Outbound)> {
        if backend.initialize_id != 1 || backend.load_session != self.resume {
            return Err(Denied);
        }
        self.acp.lock().map_err(|_| Denied)?.take().ok_or(Denied)
    }

    fn resume(&self, binding: &NativeBinding, id: &str) -> agent::Result<()> {
        if self.binding()? == *binding && self.resume.as_deref() == Some(id) {
            Ok(())
        } else {
            Err(Denied)
        }
    }

    fn begin_turn(
        &self,
        binding: &NativeBinding,
        turn: u64,
        prompt: core::ContentDigest,
    ) -> agent::Result<()> {
        if turn != 1
            || self.prompt != prompt
            || self.binding()? != *binding
            || !self.registered.load(Ordering::Acquire)
            || self.active.swap(true, Ordering::AcqRel)
        {
            return Err(Denied);
        }
        if matches!(
            binding.protocol,
            NativeProtocol::ClaudeStream | NativeProtocol::LegacyCodex
        ) {
            return Ok(());
        }
        self.negotiated(false)
    }

    fn quiesce(&self, binding: &NativeBinding, turn: u64) -> agent::Result<()> {
        if turn != 1
            || self.binding()? != *binding
            || !self.channel.reached()
            || !self.active.swap(false, Ordering::AcqRel)
            || self.pending.lock().map_err(|_| Denied)?.is_some()
        {
            return Err(Denied);
        }
        if binding.protocol == NativeProtocol::ClaudeStream {
            self.negotiated(false)?;
        }
        Ok(())
    }

    fn classify(&self, request: &Value) -> agent::Result<(Risk, bool)> {
        let op =
            Operation::parse(request, self.root.as_ref().ok_or(Denied)?).map_err(|_| Denied)?;
        Ok((op.risk(), false))
    }

    async fn review(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> agent::Result<Option<NativeReceipt>> {
        if !self.channel.reached() {
            return Err(Denied);
        }
        self.review_operation(call, request)
            .await
            .map_err(|_| Denied)
    }

    fn consume(&self, receipt: NativeReceipt) -> agent::Result<()> {
        self.commit_operation(receipt).map_err(|_| Denied)
    }

    fn finish(&self, _: &NativeBinding, exit: Option<GroupExit>, unresolved: bool) {
        self.active.store(false, Ordering::Release);
        self.guard.trigger();
        self.approvals.cancel_turn(&self.lane.active.turn_id);
        let active = self.lane.active.clone();
        let cleared = self
            .rt
            .store
            .db
            .write(move |db| ledger::cancel_turn(db, &active));
        let reaped = exit.is_some_and(|g| g.leader_reaped && g.group == Cleanup::Confirmed);
        self.clean
            .store(cleared.is_ok() && !unresolved && reaped, Ordering::Release);
    }
}
