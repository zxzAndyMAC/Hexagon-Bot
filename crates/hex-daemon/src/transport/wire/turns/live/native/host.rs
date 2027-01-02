//! Workspace confinement and A3 native host callbacks.
use super::approval_parse::Operation;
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
        let agent = route.native().ok_or(Error::Denied)?;
        if let Some(root) = &self.lane.resources.root {
            let sid = &self.lane.active.session_id;
            handoff::TurnFailureDiagnostic::native_shield(
                root.to_work_root(sid.clone())?.shield()?.state(),
                agent.binary(),
                sid,
            )?;
        }
        let direct = route.live_probe().is_some_and(|v| v.direct());
        let lane = self.lane.clone();
        let rights = self.rt.store.db.call(move |db| policy(db, &lane))?;
        if direct && rights.effective() != core::SessionPermissionMode::ReadOnlyPlan {
            self.begin_turn_shadow_checkpoint(true)?;
            require(!self.token.is_cancelled())?;
        }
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
        let request = self.request_id.to_string();
        use NativeProtocol::*;
        let protocol = match agent {
            Agent::Codex if route.live_probe().is_some_and(|v| v.report.legacy_codex) => {
                LegacyCodex
            }
            Agent::Codex => CodexAppServer,
            Agent::Claude => ClaudeStream,
            Agent::Gemini => GeminiAcp,
            Agent::Agy => AgyAcp,
            Agent::OpenCode => OpenCodeAcp,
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

pub(super) fn check_route_liveness(
    providers: &providers::Providers,
    route: &Arc<providers::Route>,
    installation: &AgentRef,
    channel: &InferenceLease,
) -> Result<()> {
    if channel.direct_home().is_some() {
        let expired = || Error::Rpc(ErrorCode::AuthExpired);
        let cur = providers.route(&route.id).ok_or_else(expired)?;
        let probe = cur.live_probe().ok_or_else(expired)?;
        // Both an attested inference lease and Tier 2 use a host home. Never switch tiers.
        let original = route.live_probe().ok_or_else(expired)?;
        if probe.direct() != original.direct()
            || probe.installation.pin() != installation.pin()
            || probe.installation.path() != installation.path()
            || !installation.current_identity()
            || !probe.installation.current_identity()
            || probe.report.auth != crate::platform::Auth::Authenticated
        {
            return Err(expired());
        }
    } else {
        require(
            providers
                .route(&route.id)
                .is_some_and(|r| Arc::ptr_eq(&r, route)),
        )?;
        route.readiness()?;
    }
    Ok(())
}

fn check_live_route(
    providers: &providers::Providers,
    route: &Arc<providers::Route>,
    installation: &AgentRef,
    channel: &InferenceLease,
    parent: &TurnCancel,
    guard: &AgentTreeTeardownGuard,
    expires: Instant,
) -> Result<()> {
    if parent.is_cancelled() || guard.is_cancelled() || guard.cancel_token().is_cancelled() {
        return Err(Error::Stale);
    }
    check_route_liveness(providers, route, installation, channel)?;
    if channel
        .direct_revocation()
        .is_some_and(TurnCancel::is_cancelled)
    {
        return Err(Error::Rpc(ErrorCode::AuthExpired));
    }
    if Instant::now() >= expires || !channel.current() {
        return Err(Error::Timeout);
    }
    require(installation.current_identity())
}

const MAX_NATIVE_READ_RECEIPTS: usize = 32;

impl NativeRun {
    // Separate pre-ACK output from boundary events and drain both before the exit check.
    #[cfg(debug_assertions)]
    fn drain_barrier(&self) -> agent::Result<()> {
        #[cfg(debug_assertions)]
        if let Some(barrier) = &self.channel.quiesce_barrier {
            let (tx, rx) = std::sync::mpsc::channel();
            self.event_tx
                .send(NativeBridgeEvent::Drain(tx))
                .map_err(|_| Denied)?;
            rx.recv_timeout(Duration::from_secs(5))
                .map_err(|_| Denied)?;
            barrier
                .send(self.parent.output_revoked())
                .map_err(|_| Denied)?;
        }
        Ok(())
    }

    fn read_target(&self, paths: &[String]) -> Option<String> {
        let root = self.root.as_ref()?;
        if paths.len() > 64 {
            return None;
        }
        let mut first = None;
        for raw in paths {
            if raw
                .split('/')
                .any(|s| matches!(s, ".." | ".hexagon" | ".git" | ".hexignore"))
            {
                return None;
            }
            self.redactor.inspect_workspace_source(raw).ok()?;
            let rel =
                approval::bound_path(raw, root, &self.binding.linked_roots, false, true, false)
                    .ok()??;
            if Path::new(&rel).is_absolute() || tools::is_protected_workspace_metadata_path(&rel) {
                return None;
            }
            project::guard_visible(&self.redactor, &self.secret, &rel).ok()?;
            self.redactor.inspect_canaries(&rel).ok()?;
            first.get_or_insert(rel);
        }
        first
    }

    pub(super) fn observe_native_read(
        &self,
        key: &str,
        op: Option<&'static str>,
        targets: &[String],
        failed: Option<bool>,
    ) {
        use ToolExecutionStatus::{Committed, Failed, Running};
        if key.is_empty() || key.len() > 256 {
            return;
        }
        let Ok(mut calls) = self.read_calls.lock() else {
            return;
        };
        let call_id = format!("read-{}", core::sha256(key.as_bytes()).to_hex());
        let receipt = if let Some(r) = calls.iter_mut().find(|r| r.call_id == call_id) {
            r
        } else {
            let Some(op @ ("search" | "list_dir" | "read_file")) = op else {
                return;
            };
            if calls.len() >= MAX_NATIVE_READ_RECEIPTS {
                return;
            }
            calls.push(ToolReceiptSummary {
                call_id,
                tool_name: op.into(),
                tier: ToolExecutionTier::ReadChip,
                status: Running,
                summary: op.into(),
                digest: None,
                affected_target: None,
                payload: None,
            });
            let Some(r) = calls.last_mut() else { return };
            r
        };
        if receipt.affected_target.is_none() && !targets.is_empty() {
            receipt.affected_target = self.read_target(targets);
        }
        if let Some(failed) = failed
            && receipt.status != Failed
        {
            receipt.status = if failed { Failed } else { Committed };
        }
    }

    fn meter_tool(&self, key: &str, started: bool) {
        if let Ok(mut waits) = self.tool_waits.lock() {
            let id = port::tool_wait(key);
            if started {
                waits
                    .entry(id)
                    .or_insert_with(|| MeterWaitGuard::begin(&self.event_tx, id));
            } else {
                waits.remove(&id);
            }
        }
    }

    pub(super) fn current(&self) -> Result<()> {
        check_live_route(
            &self.rt.providers,
            &self.route,
            &self.installation,
            &self.channel,
            &self.parent,
            &self.guard,
            self.binding.expires,
        )?;
        let lane = self.lane.clone();
        let claim = self
            .registered
            .load(Ordering::Acquire)
            .then(|| self.checkpoint.clone());
        let expected = self.binding.linked_roots.clone();
        let path = self.binding.root.clone();
        let current = self.rt.store.db.call(move |db| {
            let session = SessionSummary::get(db, &lane.active.session_id)?;
            require(p2::native_roots(db, &session, Some(&path))? == expected)?;
            if let Some(claim) = claim {
                claim.check(db)?;
            }
            policy(db, &lane)
        })?;
        self.anchor.verify(&self.rt.store.root)?;
        self.private.verify()?;
        if let Some((path, hash)) = &self.binding.ade {
            require(crate::mcp::ade_server::is_verified_session_control_launcher(path, hash))?;
        }
        // Custom exclusion rules cannot be expressed by the static sandbox profile.
        if let Some(root) = &self.root {
            require(matches!(
                root.shield()?.state(),
                core::HexignoreState::Absent | core::HexignoreState::Active { rule_count: 0 }
            ))?;
        } else {
            require(self.binding.mode() == core::SessionPermissionMode::ReadOnlyPlan)?;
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
        let target_probe = if self.channel.direct_home().is_some() {
            self.rt
                .providers
                .route(&self.route.id)
                .and_then(|r| r.live_probe().cloned())
        } else {
            self.route.live_probe().cloned()
        };
        if let Some(proof) = target_probe {
            let res = proof.record(
                self.generation,
                Handshake {
                    channel: Some(self.channel.clone()),
                    tools: self.tools_confirmed.load(Ordering::Acquire),
                    resume: self.resume.is_some(),
                    mcp: false,
                    steer: codex,
                    acp: matches!(
                        self.binding.protocol,
                        NativeProtocol::GeminiAcp
                            | NativeProtocol::AgyAcp
                            | NativeProtocol::OpenCodeAcp
                    ),
                },
            );
            if self.channel.direct_home().is_none() {
                res.map_err(|_| Denied)?;
            }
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

fn pop_settled_receipt(
    queue: &mut VecDeque<(Option<String>, ToolReceiptSummary)>,
    effect_key: &str,
) -> Option<ToolReceiptSummary> {
    if let Some(pos) = queue
        .iter()
        .position(|(key, _)| key.as_deref() == Some(effect_key))
    {
        queue.remove(pos).map(|(_, receipt)| receipt)
    } else if let Some(pos) = queue.iter().position(|(key, _)| key.is_none()) {
        queue.remove(pos).map(|(_, receipt)| receipt)
    } else {
        None
    }
}

fn map_host_error(err: Error) -> agent::AgentError {
    use agent::AgentError as E;
    match err {
        Error::Stale | Error::Rpc(ErrorCode::StaleAttemptEpoch) => E::Stale,
        Error::Database(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            E::Conflict
        }
        Error::Rpc(ErrorCode::Conflict) => E::Conflict,
        Error::Timeout => E::Timeout,
        Error::OutcomeUnknown => E::UnknownWrite,
        Error::Rpc(ErrorCode::AuthExpired) => E::Unavailable,
        Error::Denied | Error::Rpc(ErrorCode::PolicyHardRefusal) => E::Denied,
        _ => E::Unavailable,
    }
}

impl NativeHost for NativeRun {
    fn binding(&self) -> agent::Result<NativeBinding> {
        self.current().map_err(map_host_error)?;
        Ok(self.binding.clone())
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
            .map_err(|err| match err {
                Error::OutcomeUnknown => agent::AgentError::UnknownWrite,
                _ => Denied,
            })?;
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
        let home = self.channel.direct_home().ok_or(Denied)?;
        let mut cmd = self
            .installation
            .direct_local_login(binding, command, home)
            .map_err(|_| Denied)?;
        self.private.configured().map_err(|_| Denied)?;
        if self.binding()? != *binding
            || !self.channel.current()
            || !self.installation.current_identity()
        {
            return Err(Denied);
        }
        cmd.spawn().map_err(|_| agent::AgentError::Unavailable)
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

    fn on_delta(&self, delta: &str) -> agent::Result<()> {
        if self.parent.is_cancelled() {
            return Err(agent::AgentError::Stale);
        }
        if !self.channel.current() {
            return Err(agent::AgentError::Timeout);
        }
        if !delta.is_empty() {
            self.channel.touch_progress(Duration::from_secs(300));
            self.event_tx
                .send(NativeBridgeEvent::Delta(delta.to_owned()))
                .map_err(|_| agent::AgentError::Unavailable)?;
        }
        Ok(())
    }

    fn on_telemetry(&self, event: agent::live::NativeTelemetryEvent) {
        use agent::live::NativeTelemetryEvent::*;
        if self.parent.is_cancelled()
            || !self.channel.current()
            || (!self.active.load(Ordering::Acquire) && !matches!(event, StreamFinished))
        {
            return;
        }
        if matches!(event, Reasoning | Generation) {
            self.channel.touch_progress(Duration::from_secs(300));
        }
        let event = match event {
            Usage {
                counts,
                basis,
                source,
            } => {
                let normalized = counts.normalize();
                if [
                    normalized.total,
                    normalized.output_total,
                    counts.input,
                    counts.cache_read,
                    counts.cache_write,
                ]
                .into_iter()
                .flatten()
                .any(|n| SafeU64::new(n).is_err())
                {
                    return;
                }
                NativeBridgeEvent::Usage(counts, basis, source)
            }
            ReadTool {
                key,
                op,
                targets,
                failed,
            } => {
                return self.observe_native_read(&key, op, &targets, failed);
            }
            SteerNegotiated(capability) => {
                if capability == core::SteerCapability::OverlappingPrompt {
                    self.steer.set_capability(capability);
                    self.steer
                        .set_phase(core::TurnSteerPhase::StreamingOrToolLoop);
                    self.rt.changes.notify();
                }
                return;
            }
            SteerSettled(id, agent::live::SteerDisposition::Injected) => {
                #[cfg(debug_assertions)]
                let _ = self.drain_barrier();
                return self.steer.confirm(&id, &self.redactor, &self.secret);
            }
            SteerSettled(id, d) => NativeBridgeEvent::SteerSettled(id, d),
            SteerBoundary(id) => {
                NativeBridgeEvent::SteerSettled(id, agent::live::SteerDisposition::Injected)
            }
            ContextUsed(n) => NativeBridgeEvent::ContextUsed(n),
            RateLimits {
                source: "codex_app_server",
                payload,
            } if self.binding.protocol == NativeProtocol::CodexAppServer => {
                let Ok(at) = now() else { return };
                NativeBridgeEvent::RateLimits(payload, at.get())
            }
            RateLimits { .. } => return,
            Reasoning => NativeBridgeEvent::MeterPhase(Phase::Reasoning),
            Generation => NativeBridgeEvent::MeterPhase(Phase::Generation),
            StreamFinished => NativeBridgeEvent::MeterPhase(Phase::Stop),
            Tool { key, started } => {
                self.meter_tool(&key, started);
                return;
            }
        };
        let _ = self.event_tx.send(event);
    }

    fn quiesce(&self, binding: &NativeBinding, turn: u64) -> agent::Result<()> {
        #[cfg(debug_assertions)]
        self.drain_barrier()?;
        if turn != 1
            || self.binding()? != *binding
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
        self.classify_for_review(request, &mut None)
    }

    fn classify_for_review(
        &self,
        request: &Value,
        reason: &mut Option<agent::live::AcpRejectionReason>,
    ) -> agent::Result<(Risk, bool)> {
        let op = self.operation(request).map_err(|error| match error {
            Error::Public(ErrorCode::PolicyHardRefusal, "CommandPolicyDenied") => {
                *reason = Some(agent::live::AcpRejectionReason::CommandPolicyDenied);
                Denied
            }
            Error::Invalid => agent::AgentError::InvalidFrame,
            _ => Denied,
        })?;
        if op.is_push_or_hook()
            || matches!(op, Operation::UnknownMutating(..))
            || crate::hooks::enabled()
        {
            self.external_risk.store(true, Ordering::Release);
        }
        Ok((op.risk(), op.is_push_or_hook()))
    }

    async fn review(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> agent::Result<Option<NativeReceipt>> {
        Ok(self.review_decision(call, request).await?.ok())
    }
    async fn review_decision(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> agent::Result<agent::live::NativeDecision> {
        let wait = MeterWaitGuard::begin(&self.event_tx, Wait::Permission);
        let approved = self
            .review_operation(call, request)
            .await
            .map_err(map_host_error)?;
        drop(wait);
        if let Some(key) = request["toolCall"]["toolCallId"]
            .as_str()
            .or(request["request"]["params"]["itemId"].as_str())
            .or(request["item"]["id"].as_str())
            .or(request["tool_use_id"].as_str())
        {
            self.meter_tool(key, approved.is_ok());
        }
        // Evidence is advisory. Failed revalidation leaves all Shadow paths visible.
        if approved.is_ok()
            && matches!(call.risk, Risk::WorkspaceWrite | Risk::DestructiveMutation)
            && let Ok(Operation::DirectWrite(paths, ..)) = self.operation(request)
            && let Ok(mut writes) = self.write_paths.lock()
        {
            writes.insert(call.digest.to_hex(), paths);
        }
        Ok(approved)
    }

    fn consume(&self, receipt: NativeReceipt) -> agent::Result<()> {
        self.commit_operation(receipt).map_err(map_host_error)
    }

    fn ade_not_ready(&self, err: agent::AgentError) {
        let sid = self.lane.active.session_id.clone();
        let reason = if err == agent::AgentError::Timeout {
            "Readiness timed out"
        } else {
            "Startup failed"
        };
        let _ = self.rt.store.db.write(move |db| {
            crate::transport::wire::audit::append(
                db,
                AuditEventCategory::RecoveryDecision,
                NeedsYouSeverity::Medium,
                Some(&sid),
                "Workspace bridge unavailable",
                reason,
                "blocked",
            )
            .map(drop)
        });
    }

    fn revoke_output(&self) {
        self.parent.revoke_output();
    }
    fn on_tool_observed(&self) {
        self.tools_confirmed.store(true, Ordering::Release);
    }
    fn set_unresolved_direct_effects(&self, unresolved: bool) {
        self.unresolved_direct_effect
            .fetch_or(unresolved, Ordering::AcqRel);
    }

    fn on_driver_error(&self, err: agent::AgentError) {
        let _ = self.driver_error.set(err);
    }

    fn on_acp_diagnostic(&self, turn: u64, cause: agent::live::AcpDiagnostic) {
        // Each daemon bridge owns one mailbox with exactly one turn.
        if turn == 1 {
            let _ = self.acp_diagnostic.set(cause);
        }
    }

    fn on_tool_result(&self, key: &str, failed: bool) -> agent::Result<()> {
        self.channel.touch_progress(Duration::from_secs(300));
        self.meter_tool(key, false);
        self.observe_native_read(key, None, &[], Some(failed));
        let hook = self
            .post_hooks
            .lock()
            .map_err(|_| Denied)?
            .get_mut(key)
            .and_then(Option::take);
        self.post_hook(hook.as_ref(), failed)
            .map_err(map_host_error)
    }

    fn on_acp_rejection(
        &self,
        reason: &agent::live::AcpRejectionReason,
        preview: Option<String>,
    ) -> agent::Result<()> {
        if matches!(reason, agent::live::AcpRejectionReason::UserDeclined) {
            return Ok(());
        }
        use agent::live::AcpRejectionReason::*;
        let rule = match reason {
            ProtectedPathDenied { .. } => Tag::ProtectedPath,
            SchemaRejected { .. } => Tag::CommandActionsMismatch,
            ReadOnlyPlanDenied => Tag::ReadOnly,
            CommandPolicyDenied => Tag::CommandPolicy,
            PolicyDenied { reason } if reason.contains("escalat") => Tag::CodexNoEscalation,
            _ => Tag::Policy,
        };
        self.approvals.policy(
            &self.lane.active,
            Tag::Native,
            Tag::Deny,
            rule,
            preview.as_deref(),
        );
        let clean = |raw: &str| {
            self.binding
                .sanitize_failed_effect_text(raw, &self.redactor)
        };
        let summary = clean(&reason.message());
        let affected_target = preview
            .filter(|_| {
                !matches!(
                    reason,
                    agent::live::AcpRejectionReason::ProtectedPathDenied { .. }
                )
            })
            .map(|text| clean(&text));
        let turn = self.lane.active.turn_id.clone();
        self.rt
            .store
            .db
            .write(move |db| {
                Active::get(db, &turn)?.publish_tool(
                    db,
                    ToolReceiptSummary {
                        call_id: format!("denied:{}", fresh()),
                        tool_name: "native_permission_denied".into(),
                        tier: ToolExecutionTier::WriteOrCommandCard,
                        status: ToolExecutionStatus::Failed,
                        summary,
                        digest: None,
                        affected_target,
                        payload: None,
                    },
                    None,
                )
            })
            .map_err(|_| Denied)?;
        self.rt.changes.notify();
        Ok(())
    }

    fn on_failed_effect(&self, key: &str, summary: &str) -> agent::Result<()> {
        let Some(mut receipt) = pop_settled_receipt(
            &mut *self.in_flight_receipts.lock().map_err(|_| Denied)?,
            key,
        ) else {
            return Ok(());
        };
        receipt.status = ToolExecutionStatus::Failed;
        receipt.digest = None;
        receipt.summary = match summary.split_once(": ") {
            Some((label, detail))
                if label
                    .strip_prefix("Native command failed (exit_code=")
                    .and_then(|s| s.strip_suffix(')'))
                    .is_some_and(|code| code.parse::<i64>().is_ok()) =>
            {
                format!(
                    "{label}: {}",
                    self.binding
                        .sanitize_failed_effect_text(detail, &self.redactor)
                )
            }
            _ => self
                .binding
                .sanitize_failed_effect_text(summary, &self.redactor),
        };
        let turn = self.lane.active.turn_id.clone();
        self.rt
            .store
            .db
            .write(move |db| Active::get(db, &turn)?.publish_tool(db, receipt, None))
            .map_err(|_| Denied)?;
        self.rt.changes.notify();
        Ok(())
    }

    fn on_direct_effect_settled(&self, effect_key: &str) {
        let popped = self
            .in_flight_receipts
            .lock()
            .ok()
            .and_then(|mut queue| pop_settled_receipt(&mut queue, effect_key));
        let Some(mut receipt) = popped else {
            return;
        };
        receipt.status = ToolExecutionStatus::Committed;
        let turn = self.lane.active.turn_id.clone();
        let _ = self.rt.store.db.write(move |db| {
            if let Ok(active) = Active::get(db, &turn) {
                // Approval was only Running. Publish commit and IDE refresh atomically after completion.
                active.publish_tool(db, receipt.clone(), None)?;
                receipt.digest = Some("settled".into());
                active.publish_tool(db, receipt, None)?;
            }
            Ok(())
        });
        self.rt.changes.notify();
    }

    fn finish(&self, _: &NativeBinding, exit: Option<GroupExit>, unresolved: bool) {
        // Join result-only callbacks and path updates before publishing one receipt per key.
        if let Ok(mut calls) = self.read_calls.lock() {
            for receipt in calls
                .drain(..)
                .filter(|r| r.status != ToolExecutionStatus::Running)
            {
                let _ = self
                    .event_tx
                    .send(NativeBridgeEvent::ReadTool(Box::new(receipt)));
            }
        }
        if let Ok(mut waits) = self.tool_waits.lock() {
            waits.clear();
        }
        self.active.store(false, Ordering::Release);
        // A cancelled review or an invalid receipt must never survive teardown.
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
        self.guard.trigger();
        self.approvals.cancel_turn(&self.lane.active.turn_id);
        let active = self.lane.active.clone();
        let cleared = self
            .rt
            .store
            .db
            .write(move |db| ledger::cancel_turn(db, &active));
        let reaped = exit.is_some_and(|g| g.leader_reaped && g.group == Cleanup::Confirmed);
        if !exit.is_some_and(|g| g.code == Some(0) || g.signal == Some(nix::libc::SIGTERM)) {
            self.external_risk.store(true, Ordering::Release);
        }
        self.group_confirmed
            .store(cleared.is_ok() && reaped, Ordering::Release);
        self.clean
            .store(cleared.is_ok() && !unresolved && reaped, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{
        Auth, Protocol,
        probe::{ProbeReport, cache_epoch},
        probe_cache::Live,
    };

    fn make_route(
        id: uuid::Uuid,
        installation: AgentRef,
        auth: Auth,
        observed: Instant,
        home: &std::path::Path,
    ) -> Result<(Arc<Live>, Arc<providers::Route>)> {
        let report = ProbeReport {
            legacy_codex: false,
            version: Some("0.177.4".into()),
            auth,
            protocol: Protocol::Cli,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            observed,
        };
        let mut live = Live::new(installation.clone(), report, cache_epoch());
        live.execution = Some(crate::platform::direct_launch::Execution {
            home: home.to_path_buf(),
        });
        let live = Arc::new(live);
        let pin = installation.pin();
        let evidence = live.clone();
        let profile = providers::NativeProfile {
            approved_version: "0.177.4".into(),
            probe: Arc::new(move || {
                require(evidence.current())?;
                Ok(providers::NativeEvidence {
                    pin,
                    version: "0.177.4".into(),
                    observed: evidence.observed()?,
                    auth: agent::Auth::Authenticated,
                    session_ready: agent::Ready::Ready,
                    protocol: core::ProtocolAxis::Cli,
                })
            }),
            id,
            agent: Agent::Codex,
            pin,
        };
        let dynamic = providers::DynamicNative {
            live: live.clone(),
            canonical_path: installation.path().to_path_buf(),
            binary_sha256: installation.binary_sha256(),
            verified_node: None,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            home: Some(home.to_path_buf()),
        };
        let route = Arc::new(providers::Route::native_dynamic(profile, dynamic)?);
        Ok((live, route))
    }

    fn make_target(id: uuid::Uuid, installation: &AgentRef) -> InferenceTarget {
        InferenceTarget {
            agent: Agent::Codex,
            backend: id.to_string(),
            model: "gpt-5.4".into(),
            session: "s1".into(),
            subject: "b1".into(),
            request: "r1".into(),
            protocol: NativeProtocol::CodexAppServer,
            mode: core::SessionPermissionMode::ReadOnlyPlan,
            binary: installation.binary_sha256(),
            installation: installation.identity_stamp(),
            root: (1, 1),
        }
    }

    #[test]
    fn d72_5_tier2_route_check_survives_ttl_and_same_pin_swap_and_fails_closed() -> Result<()> {
        let tmp = tempfile::Builder::new()
            .prefix("hx-d72-5-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin_dir = home.join(".local/bin");
        let run = home.join(".hexagon/v2/run");
        for dir in [
            &home,
            &home.join(".local"),
            &bin_dir,
            &home.join(".hexagon"),
            &home.join(".hexagon/v2"),
            &run,
        ] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, Permissions::from_mode(0o700))?;
        }
        let codex_bin = bin_dir.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, Permissions::from_mode(0o700))?;

        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(run.join("daemon.lock"))?;
        lock.try_lock().map_err(|_| Error::Denied)?;
        let boot = crate::upgrade::locked(&run, lock, &crate::upgrade::System)?;
        struct NoopStore;
        impl crate::platform::SecretStore for NoopStore {
            fn put(&self, _: uuid::Uuid, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn read(&self, _: uuid::Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
                Err(Error::Denied)
            }
            fn remove(&self, _: uuid::Uuid) -> Result<()> {
                Ok(())
            }
        }
        let vault = Arc::new(crate::platform::Vault::new(
            Box::new(NoopStore) as crate::platform::LocalStore
        ));
        let providers =
            providers::Providers::stored([72u8; 32], &boot.store, vault, Default::default())?;

        let id = uuid::Uuid::now_v7();
        let driver_id: crate::ids::BackendId = id.try_into()?;
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            driver_id,
            1,
            None,
        )?
        .selected()?;

        let (live_initial, route_initial) =
            make_route(id, inst.clone(), Auth::Authenticated, Instant::now(), &home)?;
        let target = make_target(id, &inst);
        let tier2_lease = live_initial.direct_lease(&target, 1)?;
        assert!(tier2_lease.direct_home().is_some());
        let tier1_lease = InferenceLease::new(
            &target,
            Instant::now() + Duration::from_secs(60),
            TurnCancel::default(),
        );
        assert!(tier1_lease.direct_home().is_none());

        let parent = TurnCancel::default();
        let guard = AgentTreeTeardownGuard::new(TeardownScope::Turn, None);
        let expires = Instant::now() + Duration::from_secs(600);

        // Positive 1: Tier 2 returns Ok(()) when cached probe age exceeds 25s CACHE_TTL.
        let expired_at = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .ok_or(Error::Stale)?;
        let (live_stale, route_stale) =
            make_route(id, inst.clone(), Auth::Authenticated, expired_at, &home)?;
        assert!(!live_stale.current(), "probe must be past 25s CACHE_TTL");
        providers.sync_native(vec![route_stale.clone()])?;
        assert!(
            check_route_liveness(&providers, &route_stale, &inst, &tier2_lease).is_ok(),
            "Tier 2 check_route_liveness must survive 25s CACHE_TTL expiry"
        );
        assert!(
            check_route_liveness(&providers, &route_stale, &inst, &tier1_lease).is_err(),
            "Tier 1 check_route_liveness must fail closed on 25s CACHE_TTL expiry"
        );
        assert!(
            check_live_route(
                &providers,
                &route_stale,
                &inst,
                &tier2_lease,
                &parent,
                &guard,
                expires,
            )
            .is_ok(),
            "Tier 2 must survive 25s CACHE_TTL expiry"
        );
        // Tier 1 negative control: MUST STILL fail closed when probe exceeds 25s CACHE_TTL.
        assert!(
            check_live_route(
                &providers,
                &route_stale,
                &inst,
                &tier1_lease,
                &parent,
                &guard,
                expires,
            )
            .is_err(),
            "Tier 1 must still fail closed on 25s CACHE_TTL expiry"
        );

        // Positive 2: Tier 2 returns Ok(()) when providers swaps in a new Arc<Route> with same pin/path.
        providers.sync_native(vec![route_initial.clone()])?;
        let (_live_fresh, route_replaced) =
            make_route(id, inst.clone(), Auth::Authenticated, Instant::now(), &home)?;
        live_initial.retire();
        providers.sync_native(vec![route_replaced.clone()])?;
        assert!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier2_lease,
                &parent,
                &guard,
                expires,
            )
            .is_ok(),
            "Tier 2 must survive same-binary Arc<Route> replacement"
        );
        // Tier 1 negative control: MUST STILL fail closed on Arc<Route> replacement.
        assert!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier1_lease,
                &parent,
                &guard,
                expires,
            )
            .is_err(),
            "Tier 1 must still fail closed when Arc<Route> is replaced"
        );

        // INV-V410-SEC2-05: a real logout is not a cancelled turn.
        let (_l_out, route_signed_out) =
            make_route(id, inst.clone(), Auth::SignedOut, Instant::now(), &home)?;
        providers.sync_native(vec![route_signed_out])?;
        assert!(matches!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier2_lease,
                &parent,
                &guard,
                expires,
            ),
            Err(Error::Rpc(ErrorCode::AuthExpired))
        ));

        // Negative 1b: Auth::Expired immediately fails closed.
        let (_l_exp, route_expired) =
            make_route(id, inst.clone(), Auth::Expired, Instant::now(), &home)?;
        providers.sync_native(vec![route_expired])?;
        assert!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier2_lease,
                &parent,
                &guard,
                expires,
            )
            .is_err(),
            "Tier 2 must fail closed on Auth::Expired"
        );

        // Negative 1c: Route removed from providers immediately fails closed.
        providers.sync_native(vec![])?;
        assert!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier2_lease,
                &parent,
                &guard,
                expires,
            )
            .is_err(),
            "Tier 2 must fail closed when route is removed"
        );

        // Restore healthy route, then test Negative 3: direct_revocation & parent cancel.
        providers.sync_native(vec![route_replaced.clone()])?;
        let cancelled_parent = TurnCancel::default();
        cancelled_parent.cancel();
        // INV-V410-SEC2-04: review_decision and consume share the current-route check.
        let cancelled = || {
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier2_lease,
                &cancelled_parent,
                &guard,
                expires,
            )
        };
        use agent::AgentError as E;
        let review: Result<agent::live::NativeDecision> =
            cancelled().map(|()| Err(agent::live::AcpRejectionReason::UserDeclined));
        assert!(matches!(review.map_err(map_host_error), Err(E::Stale)));
        assert_eq!(cancelled().map_err(map_host_error), Err(E::Stale));
        for (err, expected) in [
            (Error::Denied, E::Denied),
            (Error::Timeout, E::Timeout),
            (Error::OutcomeUnknown, E::UnknownWrite),
            (Error::Stopped, E::Unavailable),
            (Error::Rpc(ErrorCode::Conflict), E::Conflict),
            (Error::Rpc(ErrorCode::StaleAttemptEpoch), E::Stale),
        ] {
            assert_eq!(map_host_error(err), expected);
        }

        let revocable_lease = live_replaced_lease(&route_replaced, &target)?;
        revocable_lease
            .direct_revocation()
            .ok_or(Error::Stale)?
            .cancel();
        assert!(matches!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &revocable_lease,
                &parent,
                &guard,
                expires,
            ),
            Err(Error::Rpc(ErrorCode::AuthExpired))
        ));

        // Negative 2: Binary drifts on disk -> different pin/inode -> immediately fails closed!
        std::fs::remove_file(&codex_bin)?;
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.5\n")?;
        std::fs::set_permissions(&codex_bin, Permissions::from_mode(0o700))?;
        let inst_new = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            driver_id,
            1,
            None,
        )?
        .selected()?;
        let (_l_new, route_new_bin) =
            make_route(id, inst_new, Auth::Authenticated, Instant::now(), &home)?;
        providers.sync_native(vec![route_new_bin])?;
        assert!(
            check_live_route(
                &providers,
                &route_initial,
                &inst,
                &tier2_lease,
                &parent,
                &guard,
                expires,
            )
            .is_err(),
            "Tier 2 must fail closed on binary drift / pin mismatch"
        );
        Ok(())
    }

    fn live_replaced_lease(
        route: &Arc<providers::Route>,
        target: &InferenceTarget,
    ) -> Result<InferenceLease> {
        route
            .live_probe()
            .ok_or(Error::Stale)?
            .direct_lease(target, 2)
    }

    #[test]
    fn d78_pop_settled_receipt_never_steals_mismatched_keyed_receipt() {
        let mk = |call_id: &str| ToolReceiptSummary {
            call_id: call_id.into(),
            tool_name: "native_write".into(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::Committed,
            summary: "native_write approved".into(),
            digest: None,
            affected_target: Some(format!("{call_id}.txt")),
            payload: None,
        };
        let mut queue = VecDeque::from([
            (Some("tc-fail".to_owned()), mk("call-fail")),
            (Some("tc-ok".to_owned()), mk("call-ok")),
        ]);
        // Unknown key MUST NOT pop a keyed (e.g. failed) receipt.
        assert!(pop_settled_receipt(&mut queue, "tc-unknown").is_none());
        assert_eq!(queue.len(), 2);

        // Matching key pops ONLY its exact entry, leaving tc-fail untouched.
        let ok = pop_settled_receipt(&mut queue, "tc-ok");
        assert_eq!(ok.as_ref().map(|r| r.call_id.as_str()), Some("call-ok"));
        assert_eq!(queue.len(), 1);
        assert!(pop_settled_receipt(&mut queue, "tc-other").is_none());
        assert_eq!(queue.len(), 1);

        // Keyless (None) entries still participate in FIFO fallback without touching keyed entries.
        queue.push_back((None, mk("call-keyless")));
        let legacy = pop_settled_receipt(&mut queue, "tc-unmapped");
        assert_eq!(
            legacy.as_ref().map(|r| r.call_id.as_str()),
            Some("call-keyless")
        );
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].0.as_deref(), Some("tc-fail"));
    }

    #[test]
    fn inv_v412_sec2_07_auth_expired_never_collapses_to_denied() {
        assert_eq!(
            map_host_error(Error::Rpc(ErrorCode::AuthExpired)),
            agent::AgentError::Unavailable
        );
        assert_eq!(
            map_host_error(Error::Rpc(ErrorCode::PolicyHardRefusal)),
            agent::AgentError::Denied
        );
        assert_eq!(map_host_error(Error::Denied), agent::AgentError::Denied);
        assert_eq!(
            map_host_error(Error::Stopped),
            agent::AgentError::Unavailable
        );
    }
}
