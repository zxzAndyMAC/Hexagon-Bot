//! Native CLI/ACP dispatch and per-turn driver state.
mod approval;
mod chat_dir;
mod host;
mod private_dir;

use super::*;
use crate::platform::{
    Agent, AgentRef,
    probe_cache::{Checkpoint, Handshake, InferenceLease, InferenceTarget},
    relay_issuer::{RelayPlan, ServiceGrant},
    secure_temp_dir,
};
use agent::live::{NativeBinding, NativeProtocol, NativeTurn, native_mailbox};
use approval::{Approved, Policy, policy};
pub(super) use host::NativeDirectory;
use std::{
    fs::Permissions,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use teardown::{AgentTreeTeardownGuard, TeardownScope};

pub(super) fn driver_for(
    agent: Agent,
) -> Result<(Box<dyn agent::AgentDriver>, core::BackendTransport)> {
    Ok(match agent {
        Agent::Codex => (
            Box::new(agent::CliBackend(agent::CliVersion::CodexExecV1)),
            core::BackendTransport::Cli,
        ),
        Agent::Claude => (
            Box::new(agent::CliBackend(agent::CliVersion::ClaudeStreamV1)),
            core::BackendTransport::Cli,
        ),
        Agent::Gemini => (
            Box::new(agent::CliBackend(agent::CliVersion::GeminiStreamV1)),
            core::BackendTransport::Cli,
        ),
        Agent::Agy => (
            Box::new(agent::AcpBackend {
                initialize_id: 1,
                load_session: None,
            }),
            core::BackendTransport::Acp,
        ),
        _ => return Err(Error::Denied),
    })
}

pub(super) struct NativePlan {
    pub(super) route: Arc<providers::Route>,
    pub(super) request: String,
    rights: Policy,
    protocol: NativeProtocol,
    pub(super) channel: Option<InferenceLease>,
    pub(super) admitted: AtomicBool,
}

struct NativeRun {
    channel: InferenceLease,
    rt: Runtime,
    lane: Lane,
    approvals: tools::LiveApprovalBroker,
    parent: TurnCancel,
    guard: AgentTreeTeardownGuard,
    root: Option<w3_work::files::Root>,
    installation: AgentRef,
    staging: tempfile::TempDir,
    private: private_dir::Private,
    anchor: private_dir::Anchor,
    route: Arc<providers::Route>,
    binding: NativeBinding,
    policy: Policy,
    resume: Option<String>,
    checkpoint: Checkpoint,
    acp: Mutex<Option<(agent::Session, agent::Outbound)>>,
    redactor: core::SecretRedactor,
    generation: u128,
    registered: AtomicBool,
    active: Arc<AtomicBool>,
    tools_confirmed: AtomicBool,
    clean: AtomicBool,
    prompt: core::ContentDigest,
    pending: Mutex<Option<Approved>>,
    steer: steer::SteerMailbox,
    wake: Mutex<Option<std::task::Waker>>,
}

impl Kernel {
    // Keep the provider registry out of the lease's ownership graph. Binding a credential
    // uses the same Vault gate and verified service revision as a direct HTTP dispatch.
    pub(in crate::transport::wire) fn relay_plan(
        self: &Arc<Self>,
        target: &InferenceTarget,
        grant: &ServiceGrant,
    ) -> Option<RelayPlan> {
        let native = self
            .providers
            .route(&BackendId::new(target.backend.clone()))?;
        let live = native.live_probe()?;
        if !self.providers.dynamic()
            || !live.current()
            || native.native() != Some(target.agent)
            || !native.matches_model(&target.model)
            || target.binary != live.installation.binary_sha256()
            || target.installation != live.installation.identity_stamp()
        {
            return None;
        }
        #[cfg(test)]
        if grant.fixture.is_some() {
            return grant.offline_plan(Arc::downgrade(live));
        }
        let service = self
            .providers
            .route(&BackendId::new(grant.service_backend.clone()))?;
        if !target
            .protocol
            .supports_relay(service.api, &grant.endpoint, &grant.model)
            || service.model != grant.model
            || service.cache_key_endpoint()? != grant.endpoint
        {
            return None;
        }
        let kernel = Arc::downgrade(self);
        let live = Arc::downgrade(live);
        let stamp = self.providers.binding_stamp(&service.id).ok()?;
        let id = service.id.clone();
        let current = Arc::new(move || {
            live.upgrade().is_some_and(|v| v.current())
                && kernel.upgrade().is_some_and(|k| {
                    k.providers
                        .route(&service.id)
                        .is_some_and(|r| Arc::ptr_eq(&r, &service))
                        && k.providers.valid_now(&service.id).is_ok()
                })
        });
        let kernel = Arc::downgrade(self);
        let valid = current.clone();
        let bind = Box::new(move |scope| {
            let kernel = kernel.upgrade().ok_or(Denied)?;
            if !valid() {
                return Err(Denied);
            }
            let mut secret = zeroize::Zeroizing::default();
            let Transport::Http(http) = kernel
                .providers
                .bind(&id, &mut secret, None)
                .map_err(|_| Denied)?
            else {
                return Err(Denied);
            };
            if !valid() {
                return Err(Denied);
            }
            agent::live::inference_relay::Relay::start(http, scope)
        });
        Some(RelayPlan {
            stamp,
            model: grant.model.clone(),
            current,
            bind,
            reached: Arc::default(),
            started: AtomicBool::new(false),
        })
    }
}

impl Host {
    pub(super) fn request_native(
        &mut self,
        runtime: &mut agent::TurnRuntime,
        mut spec: agent::OpenSpec,
        driver: &dyn agent::AgentDriver,
        attr: agent::Attribution,
        plan: Arc<NativePlan>,
    ) -> Result<agent::Stop> {
        use NativeProtocol::*;
        let channel = plan
            .channel
            .clone()
            .filter(InferenceLease::current)
            .ok_or(Error::Denied)?;
        let route = &plan.route;
        let rights = plan.rights.clone();
        require(
            self.lane.resources.items.is_empty()
                && self.lane.utility.is_none()
                && self.lane.draft.is_none(),
        )?;
        let installation = route.native_installation()?;
        let protocol = plan.protocol;
        let root = self
            .lane
            .resources
            .root
            .as_ref()
            .map(|r| r.to_work_root(self.lane.active.session_id.clone()))
            .transpose()?;
        let path = Path::new(self.cwd.as_ref().ok_or(Error::Denied)?.path()?);
        if let Some(root) = &root {
            require(path == root.path())?;
        } else {
            require(channel.direct_home().is_some())?;
        }

        let meta = path.symlink_metadata()?;
        let fence = spec.fence.clone();
        let mut stamp = self.rt.providers.binding_stamp(&route.id)?;
        if channel.direct_home().is_some() {
            stamp.push_str(":direct");
        }
        if let Some(relay) = &channel.relay_plan {
            stamp.push_str(&relay.stamp);
        }
        let scope = core::sha256(
            json(&(
                &self.lane.active.session_id,
                &self.lane.active.summary.bot_id,
                root.as_ref().map(|r| &r.generation),
                root.as_ref().map(|r| &r.directory),
                meta.dev(),
                meta.ino(),
                installation.identity_stamp(),
                stamp,
                &self.lane.active.summary.model_id,
                rights.requested as u8,
                rights.ancestor as u8,
                rights.organization as u8,
                rights.capability as u8,
                protocol as u8,
            ))?
            .as_bytes(),
        )
        .to_hex();
        let anchor = private_dir::Anchor::open(&self.rt.store.root, path)?;
        let scope = core::sha256(json(&(scope, anchor.identity()?))?.as_bytes()).to_hex();
        let private = private_dir::Private::new(
            protocol == CodexAppServer && channel.direct_home().is_none(),
        )?;
        let private_home = private.path();
        require(!private_home.starts_with(path))?;
        let checkpoint = Checkpoint {
            session: self.lane.active.session_id.to_string(),
            subject: self.lane.active.summary.bot_id.to_string(),
            backend: route.id.to_string(),
            scope,
            request: self.request_id.to_string(),
            through: self.through.get().try_into().map_err(|_| Error::Invalid)?,
        };
        let previous = checkpoint.clone();
        let resume = if root.is_some() {
            self.rt.store.db.call(move |db| previous.resume(db))?
        } else {
            None
        };
        let staging = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&self.rt.store.root)?;
        let binding = NativeBinding {
            subject: fence.token.bot_id,
            session: fence.token.session_id,
            generation: u64::from_be_bytes(
                self.run.as_bytes()[8..]
                    .try_into()
                    .map_err(|_| Error::Invalid)?,
            ),
            root: path.to_owned(),
            identity: (meta.dev(), meta.ino()),
            private_home,
            protocol,
            binary: installation.binary_sha256(),
            requested: rights.requested,
            ancestor: rights.ancestor,
            organization: rights.organization,
            capability: if root.is_none() {
                core::SessionPermissionMode::ReadOnlyPlan
            } else {
                rights.capability
            },
            expires: if channel.direct_home().is_some() {
                channel.expires()
            } else {
                Instant::now() + Duration::from_secs(60)
            },
            ade: None,
        };
        let prompt = agent::render(&spec.prompt, &self.redactor).map_err(|_| Error::Denied)?;
        let acp = agent::AcpBackend {
            initialize_id: 1,
            load_session: resume.clone(),
        };
        let acp_mode = matches!(protocol, GeminiAcp | AgyAcp);
        let driver = if acp_mode {
            spec.backend.transport = core::BackendTransport::Acp;
            spec.backend.protocol = core::ProtocolAxis::Acp;
            &acp as &dyn agent::AgentDriver
        } else {
            driver
        };
        let session = runtime
            .open(self, driver, spec, attr)
            .map_err(|_| Error::Denied)?;
        let Transport::Native(install) = self.bind_dispatch(&fence).map_err(|_| Error::Denied)?
        else {
            return Err(Error::Denied);
        };
        let run = self
            .issuer
            .mint_run_ref(self.run, core::ExecutionHostId::local_host());
        let first = self
            .take(&run, &fence)
            .map_err(|_| Error::Denied)?
            .ok_or(Error::Denied)?;
        let bridge = NativeRun {
            channel,
            rt: self.rt.clone(),
            lane: self.lane.clone(),
            approvals: self.services.approvals.clone(),
            parent: self.token.clone(),
            guard: AgentTreeTeardownGuard::new(TeardownScope::Turn, None),
            root,
            installation,
            staging,
            private,
            anchor,
            route: route.clone(),
            binding,
            policy: rights,
            resume,
            checkpoint,
            acp: Mutex::new(acp_mode.then_some((session, first))),
            redactor: core::SecretRedactor::new(),
            generation: u128::from_be_bytes(*self.run.as_bytes()),
            tools_confirmed: AtomicBool::new(false),
            registered: AtomicBool::new(false),
            active: Arc::default(),
            clean: AtomicBool::new(false),
            prompt: core::sha256(prompt.as_bytes()),
            pending: Mutex::new(None),
            steer: self.control.steer(),
            wake: Mutex::new(None),
        };
        let result = bridge.serve(install, prompt);
        let result = bridge.private.finish(result).and_then(|reply| {
            bridge.anchor.verify(&self.rt.store.root)?;
            Ok(reply)
        });
        if result.is_err()
            && let Some(proof) = route.live_probe()
        {
            let _ = proof.record(bridge.generation, Handshake::default());
            self.rt.changes.notify();
        }
        if result.is_err() {
            self.lease.take();
        }
        if bridge.registered.load(Ordering::Acquire) && !bridge.clean.load(Ordering::Acquire) {
            self.unknown_side_effect.store(true, Ordering::Release);
            if !self.token.is_cancelled() {
                let turn = self.lane.active.turn_id.clone();
                let _ = self.rt.store.db.write(move |db| {
                    let mut active = Active::get(db, &turn)?;
                    if !active.preserve_terminal(db)? {
                        active.pause_unknown(db)?;
                    }
                    Ok(())
                });
                self.rt.changes.notify();
            }
            self.token.cancel();
            return Err(Error::OutcomeUnknown);
        }
        let reply = match result {
            Err(err) if bridge.clean.load(Ordering::Acquire) => {
                let checkpoint = bridge.checkpoint.clone();
                self.rt
                    .store
                    .db
                    .write(move |db| checkpoint.settle(db, None))?;
                return Err(err);
            }
            other => other?,
        };
        require(self.current(&fence) && !self.control.manual_pending())?;
        for (id, disposition) in reply.steering {
            self.resolve_steer(&fence, &id, disposition)
                .map_err(|_| Error::Stale)?;
        }
        let checkpoint = bridge.checkpoint.clone();
        let id = (bridge.root.is_some() && protocol != LegacyCodex).then_some(reply.native_id);
        let lane = self.lane.clone();
        let parent = self.token.clone();
        self.rt.store.db.write(move |db| {
            checkpoint.check(db)?;
            plan.check(db, &lane)?;
            require(!parent.is_cancelled())?;
            checkpoint.settle(db, id.as_deref())
        })?;
        let mut port = runtime.port(self);
        for (seq, payload) in [
            (1, agent::Payload::Delta("native".into(), reply.text)),
            (2, agent::Payload::Terminal(agent::Stop::Completed)),
        ] {
            require(bridge.channel.current() && !bridge.parent.is_cancelled())?;
            port.emit(agent::Event {
                fence: fence.clone(),
                seq,
                origin: agent::Origin::Live,
                payload,
            })
            .map_err(|_| Error::Stale)?;
        }
        self.coalescer.close();
        self.lease.take();
        Ok(agent::Stop::Completed)
    }
}

impl NativeRun {
    fn serve(
        &self,
        install: agent::live::Installation,
        prompt: String,
    ) -> Result<agent::live::NativeReply> {
        let (send, turns) = native_mailbox();
        let (turn, steer, mut done) = NativeTurn::prepare(prompt);
        send.try_send(turn).map_err(|_| Error::Denied)?;
        drop(send);
        let cancel = self.guard.cancel_token();
        let result = thread::scope(|scope| {
            let worker = scope.spawn(|| {
                install.serve_blocking(self, self.resume.as_deref(), turns, cancel.clone())
            });
            while !worker.is_finished() {
                if self.parent.is_cancelled()
                    || (self.channel.direct_home().is_none() && !self.channel.current())
                {
                    self.guard.trigger();
                }
                if let Ok(mut wake) = self.wake.lock()
                    && let Some(waker) = wake.take()
                {
                    waker.wake();
                }
                if self.active.load(Ordering::Acquire)
                    && !cancel.is_cancelled()
                    && let Some(payload) = self.steer.pop_next()
                    && steer.try_send(payload).is_err()
                {
                    cancel.cancel();
                }
                thread::sleep(Duration::from_millis(5));
            }
            worker.join().map_err(|_| Error::OutcomeUnknown)
        })?;
        result.map_err(|_| Error::Denied)?;
        require(self.clean.load(Ordering::Acquire) && !self.parent.is_cancelled())?;
        done.try_recv().map_err(|_| Error::Stale)
    }
}
