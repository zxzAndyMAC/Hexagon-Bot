//! Native CLI/ACP dispatch and per-turn driver state.
mod approval;
mod approval_parse;
mod chat_dir;
mod host;
mod metadata_guard;
mod private_dir;

use super::*;
use crate::platform::{
    Agent, AgentRef,
    probe_cache::{Checkpoint, Handshake, InferenceLease, InferenceTarget},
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
        Agent::Agy | Agent::OpenCode => (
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

#[cfg(test)]
impl NativePlan {
    pub(super) fn for_tier1_test(
        route: Arc<providers::Route>,
        channel: InferenceLease,
        db: &Connection,
        lane: &Lane,
    ) -> Result<Self> {
        Ok(Self {
            route,
            request: fresh(),
            rights: policy(db, lane)?,
            protocol: NativeProtocol::CodexAppServer,
            channel: Some(channel),
            admitted: AtomicBool::new(false),
        })
    }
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
    controlled_lock: Mutex<()>,
    host_executing: AtomicBool,
    effect_dispatched: AtomicBool,
    unresolved_direct_effect: AtomicBool,
    group_confirmed: AtomicBool,
    clean: AtomicBool,
    prompt: core::ContentDigest,
    pending: Mutex<Option<Approved>>,
    write_paths: Mutex<WritePaths>,
    post_hooks: Mutex<std::collections::HashMap<String, Option<EffectCalls>>>,
    in_flight_receipts: Mutex<VecDeque<(Option<String>, ToolReceiptSummary)>>,
    steer: steer::SteerMailbox,
    wake: Mutex<Option<std::task::Waker>>,
    delta_tx: std::sync::mpsc::Sender<String>,
}

#[derive(Default)]
struct EffectCalls {
    calls: std::collections::BTreeMap<String, Option<crate::hooks::HookEvalRequest>>,
}

#[test]
fn v44_only_committed_call_paths_cover_shadow_changes() {
    let receipt = |id: &str, status| ToolReceiptSummary {
        call_id: id.into(),
        tool_name: "native_write".into(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status,
        summary: String::new(),
        digest: None,
        affected_target: Some("unrelated".into()),
        payload: None,
    };
    let receipts = [
        receipt("second", ToolExecutionStatus::Committed),
        receipt("first", ToolExecutionStatus::Committed),
        receipt("failed", ToolExecutionStatus::Failed),
    ];
    let writes = std::collections::HashMap::from([
        ("first".into(), vec!["a".into()]),
        ("second".into(), vec!["b".into(), "c".into()]),
        ("failed".into(), vec!["d".into()]),
    ]);
    let paths = ["a", "unrelated", "b", "c", "d"].map(str::to_owned);
    assert_eq!(
        uncovered_writes(&paths, &receipts, &writes),
        ["unrelated", "d"]
    );
}

type WritePaths = std::collections::HashMap<String, Vec<String>>;

// Approval labels may be clipped or include a generation. Only committed call IDs cover paths.
fn uncovered_writes(
    paths: &[String],
    receipts: &[ToolReceiptSummary],
    writes: &WritePaths,
) -> Vec<String> {
    let covered: std::collections::HashSet<_> = receipts
        .iter()
        .filter(|r| {
            r.status == ToolExecutionStatus::Committed
                && matches!(r.tool_name.as_str(), "native_write" | "apply_patch")
        })
        .filter_map(|r| writes.get(&r.call_id))
        .flatten()
        .collect();
    paths
        .iter()
        .filter(|p| !covered.contains(p))
        .cloned()
        .collect()
}

fn approved_skill_targets(receipt: &ToolReceiptSummary, generation: u64) -> Option<&str> {
    let ToolReceiptPayload::Approval {
        tool_name,
        target,
        requires_host_approval_receipt: true,
        resolution:
            Some(ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession),
        ..
    } = receipt.payload.as_ref()?
    else {
        return None;
    };
    let suffix = format!(" [{}/{generation}]", receipt.call_id);
    let exact = target.strip_suffix(&suffix).unwrap_or(target);
    // A mixed batch or a partial path cannot attest a skill write.
    (tool_name == "native_write"
        && exact
            .split(", ")
            .all(|p| core::privacy_shield::is_safe_workspace_skill_path(p, false)))
    .then_some(exact)
}

fn preserve_native_failure_state(
    db: &Connection,
    active: &Active,
    through: SafeU64,
    visible: &project::VisibleOutput,
    paths: &[String],
    writes: &WritePaths,
    revoked: bool,
) -> Result<Option<String>> {
    let turn = &active.turn_id;
    let mut receipts = emitted_tool_receipts_for_turn(db, &active.session_id, turn)?;
    receipts.extend(tools::approval_broker::settled_receipts_for_turn(
        db,
        &active.session_id,
        turn,
    )?);
    if revoked
        && paths.is_empty()
        && visible.text.is_empty()
        && receipts.iter().all(|r| {
            r.status == ToolExecutionStatus::Failed
                && matches!(
                    r.payload,
                    Some(ToolReceiptPayload::Approval {
                        resolution: Some(ToolApprovalResolution::Rejected),
                        ..
                    })
                )
        })
    {
        return Ok(None);
    }
    let committed = receipts.iter().find(|r| {
        r.status == ToolExecutionStatus::Committed
            && matches!(r.tool_name.as_str(), "native_write" | "apply_patch")
    });
    let mut extra = Vec::new();
    let notice = if paths.is_empty() {
        committed.map(|r| {
            format!(
                "Turn failed after modifying workspace files (1): {}",
                r.affected_target.as_deref().unwrap_or("[redacted]")
            )
        })
    } else {
        let target = approval_parse::format_batch_approval_paths(paths);
        let uncovered = uncovered_writes(paths, &receipts, writes);
        if !uncovered.is_empty() {
            let target = approval_parse::format_batch_approval_paths(&uncovered);
            extra.push(ToolReceiptSummary {
                call_id: format!("shadow-diff-{}", turn.as_str()),
                tool_name: "native_write".into(),
                tier: ToolExecutionTier::WriteOrCommandCard,
                status: ToolExecutionStatus::Committed,
                summary: format!("Workspace changes: {target}"),
                digest: Some("settled".into()),
                affected_target: Some(target),
                payload: None,
            });
        }
        Some(format!(
            "Turn failed after modifying workspace files ({}): {target}",
            paths.len()
        ))
    };
    // Reuse the terminal projection to subtract persisted text and avoid re-emitting ToolEvents.
    recover_failure_projection(db, active, through, extra, None, visible)?;
    Ok(notice)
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
        let home = channel.direct_home().ok_or(Error::Denied)?;
        let route = &plan.route;
        let rights = plan.rights.clone();
        require(self.lane.utility.is_none() && self.lane.draft.is_none())?;
        let installation = route.native_installation()?;
        let protocol = plan.protocol;
        if self.lane.resources.image_count() > 0
            && !route.accepts_images(
                &self.rt.store,
                home,
                Some(&self.lane.active.summary.model_id),
            )
        {
            return Err(Error::Rpc(ErrorCode::Unsupported));
        }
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
        }

        let meta = path.symlink_metadata()?;
        let fence = spec.fence.clone();
        let mut stamp = self.rt.providers.binding_stamp(&route.id)?;
        stamp.push_str(":direct");
        let scope = core::sha256(
            json(&(
                &self.lane.active.session_id,
                &self.lane.active.summary.bot_id,
                self.lane.identity.soul_rev.get(),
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
        let (sid_e, bid_e) = (
            self.lane.active.session_id.clone(),
            self.lane.active.summary.bot_id.clone(),
        );
        let issuer = match protocol {
            hex_agent::live::NativeProtocol::CodexAppServer
            | hex_agent::live::NativeProtocol::LegacyCodex => Some("openai"),
            hex_agent::live::NativeProtocol::ClaudeStream => Some("anthropic"),
            _ => None,
        };
        if let Some(provider) = issuer {
            p2::accounts_drafts::bind(&self.rt.store, &sid_e, &bid_e, provider)?;
        }
        let skill_root = root.clone();
        let (active_ctx, skills, linked_roots, account) = self.rt.store.db.call(move |db| {
            let session = SessionSummary::get(db, &sid_e)?;
            let bot = Bot::get(db, &bid_e)?;
            let active = context::epochs::active_for_bot(db, &sid_e, &bid_e)?;
            let linked = p2::native_roots(db, &session, skill_root.as_ref().map(|r| r.path()))?;
            let account =
                p2::accounts_drafts::cli_home(db, &sid_e, &bid_e, active.epoch_no, protocol)?;
            Ok((
                active,
                skills::resolve_bound_skills_for_turn(db, &session, &bot, skill_root.as_ref())?,
                linked,
                account,
            ))
        })?;
        let mut scope = core::sha256(json(&(scope, anchor.identity()?))?.as_bytes()).to_hex();
        if !skills.is_empty() {
            let versions: Vec<_> = skills
                .iter()
                .map(|s| (&s.name, s.digest.to_hex()))
                .collect();
            scope = core::sha256(json(&(scope, versions))?.as_bytes()).to_hex();
        }
        if active_ctx.epoch_no >= 2
            && let Some(ref cid) = active_ctx.context_epoch_id
        {
            scope = core::sha256(json(&(scope, cid.as_str()))?.as_bytes()).to_hex();
        }
        if !linked_roots.is_empty() || account.is_some() {
            let versions: Vec<_> = linked_roots
                .iter()
                .map(|r| (&r.alias, r.identity, r.read_only))
                .collect();
            scope = core::sha256(json(&(scope, versions, &account))?.as_bytes()).to_hex();
        }
        let account_home_override = account
            .map(|rel| -> Result<_> {
                let base = crate::upgrade::data_root(&self.rt.store.root)
                    .canonicalize()?
                    .join("account-homes");
                crate::upgrade::private(&base)?;
                let home = base.join(rel);
                crate::upgrade::private(&home)?;
                Ok(home)
            })
            .transpose()?;
        let private = private_dir::Private::new(false)?;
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
        let has_http_utility = self
            .rt
            .providers
            .pick_internal_route(None, providers::InternalRoutePolicy::HttpOnly)
            .is_some();
        use crate::mcp::{
            AdeMcpLauncherGuard,
            ade_server::{AdeMcpServer, AdeMcpSessionBinding},
        };
        let owner = Arc::new(std::sync::OnceLock::<std::sync::Weak<NativeRun>>::new());
        let coord = crate::mcp::ade_server::GroupCoordBinding::capture(
            &self.rt.store,
            &self.lane.active.session_id,
            &self.lane.active.summary.bot_id,
        )?;
        if coord.is_some() && protocol == LegacyCodex {
            return Err(Error::Rpc(ErrorCode::Unsupported));
        }
        let controlled = root.is_some()
            && protocol == CodexAppServer
            && rights.effective() == core::SessionPermissionMode::ControlledApproval;
        require(!controlled || self.shadow_boundary.is_some())?;
        let launcher = route
            .live_probe()
            .filter(|p| controlled || p.direct())
            .and_then(|_| {
                let bot = self.lane.active.summary.bot_id.clone();
                if let Some(root) = root.as_ref()
                    && rights.effective() != core::SessionPermissionMode::ReadOnlyPlan
                {
                    let slot = owner.clone();
                    let binding = AdeMcpSessionBinding {
                        session_id: root.session.clone(),
                        workspace_scope_id: root.scope.clone(),
                        generation: root.generation.clone(),
                        workspace_path: root.path().to_owned(),
                    };
                    let approval = Arc::new(
                        move |target: &str, review: bool, mode, revoked: &AtomicBool| {
                            let run = slot
                                .get()
                                .and_then(std::sync::Weak::upgrade)
                                .ok_or(Error::Denied)?;
                            run.approve_mcp(target, review, mode, revoked)
                        },
                    );
                    let executor = controlled.then(|| {
                        let slot = owner.clone();
                        let shadow = self.shadow.clone();
                        let diagnostics = self.services.diagnostics.clone();
                        let emitted = self.emitted_tool_receipts.clone();
                        let secret = self.secret.clone();
                        let execute: crate::mcp::ade_server::ControlledExecutor =
                            Arc::new(move |name, args, revoked| {
                                let run = slot
                                    .get()
                                    .and_then(std::sync::Weak::upgrade)
                                    .ok_or(Error::Denied)?;
                                let cancel = run.guard.cancel_token();
                                let ctx = tools::ToolExecCtx {
                                    rt: &run.rt,
                                    active: &run.lane.active,
                                    root: run.root.as_ref().ok_or(Error::Denied)?,
                                    secret: &secret,
                                    cancel: &cancel,
                                    shadow: &shadow,
                                    diagnostics: &diagnostics,
                                    emitted_receipts: &emitted,
                                };
                                run.controlled_tool(name, args, revoked, ctx)
                            });
                        let definitions = tools::coding_tools()
                            .into_iter()
                            .filter(|t| {
                                matches!(
                                    t.name.as_str(),
                                    tools::TOOL_APPLY_PATCH | tools::TOOL_RUN_SHELL
                                )
                            })
                            .collect();
                        (definitions, execute)
                    });
                    if let Ok(server) = AdeMcpServer::for_launcher(
                        self.rt.store.clone(),
                        binding,
                        bot.clone(),
                        approval,
                        executor,
                    ) {
                        return AdeMcpLauncherGuard::bind(server, home).ok();
                    }
                }
                if controlled || (has_http_utility && coord.is_none()) {
                    return None;
                }
                crate::mcp::ade_server::SessionControlLauncherGuard::start(
                    self.rt.store.clone(),
                    self.lane.active.session_id.clone(),
                    Some(bot),
                    home,
                )
                .ok()
            });
        if (controlled || coord.is_some()) && launcher.is_none() {
            return Err(Error::Rpc(ErrorCode::Unsupported));
        }
        let ade = launcher.as_ref().map(|g| g.binding_pair());
        let binding = NativeBinding {
            linked_roots,
            account_home_override,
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
            workspace_bound: root.is_some(),
            expires: channel.expires(),
            ade,
        };
        agent::validate_capsule(&spec.prompt, &self.redactor).map_err(|_| Error::Denied)?;
        let payload = self.build_native_prompt_payload(
            &spec.prompt,
            protocol,
            root.is_some(),
            binding.ade.is_some(),
            resume.is_some(),
            &skills.into_iter().map(|s| s.markdown).collect::<Vec<_>>(),
        )?;
        let acp = agent::AcpBackend {
            initialize_id: 1,
            load_session: resume.clone(),
        };
        let acp_mode = matches!(protocol, GeminiAcp | AgyAcp | OpenCodeAcp);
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
        let Transport::Native(install) = self.bind_dispatch(&fence).map_err(|err| match err {
            agent::AgentError::UnknownWrite => Error::OutcomeUnknown,
            agent::AgentError::Unavailable => Error::Rpc(ErrorCode::BackendUnavailable),
            _ => self
                .last_guard_error
                .take()
                .map_or(Error::Denied, Error::Rpc),
        })?
        else {
            return Err(Error::Denied);
        };
        let install = install
            .with_prompt_payload(payload.clone(), &self.redactor)
            .map_err(|_| Error::Denied)?;
        let run = self
            .issuer
            .mint_run_ref(self.run, core::ExecutionHostId::local_host());
        let first = self
            .take(&run, &fence)
            .map_err(|err| match err {
                agent::AgentError::UnknownWrite => Error::OutcomeUnknown,
                agent::AgentError::Unavailable => Error::Rpc(ErrorCode::BackendUnavailable),
                _ => self
                    .last_guard_error
                    .take()
                    .map_or(Error::Denied, Error::Rpc),
            })?
            .ok_or(Error::Denied)?;
        let prompt_digest = payload.turn_digest();
        let prompt_text = payload.user_message;
        let (delta_tx, delta_rx) = std::sync::mpsc::channel();
        let bridge = Arc::new(NativeRun {
            channel,
            rt: self.rt.clone(),
            lane: self.lane.clone(),
            approvals: self.services.approvals.clone(),
            parent: self.token.clone(),
            guard: AgentTreeTeardownGuard::new(TeardownScope::Turn, None),
            root,
            installation,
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
            controlled_lock: Mutex::new(()),
            host_executing: AtomicBool::new(false),
            effect_dispatched: AtomicBool::new(false),
            unresolved_direct_effect: AtomicBool::new(false),
            group_confirmed: AtomicBool::new(false),
            registered: AtomicBool::new(false),
            active: Arc::default(),
            clean: AtomicBool::new(false),
            prompt: prompt_digest,
            pending: Mutex::new(None),
            write_paths: Mutex::default(),
            post_hooks: Mutex::default(),
            in_flight_receipts: Mutex::new(VecDeque::new()),
            steer: self.control.steer(),
            wake: Mutex::new(None),
            delta_tx,
        });
        owner
            .set(Arc::downgrade(&bridge))
            .map_err(|_| Error::Stopped)?;
        let mut seq: u64 = 0;
        require((self.lane.resources.image_count() == 0) == self.images.is_none())?;
        let images = self
            .images
            .as_ref()
            .map(|s| s.dir.path().canonicalize())
            .transpose()?;
        let metadata = bridge
            .root
            .as_ref()
            .filter(|_| bridge.binding.mode() != core::SessionPermissionMode::ReadOnlyPlan)
            .map(|root| (root, metadata_guard::Snapshot::capture(root)));
        let result = bridge.serve(install, prompt_text, images.as_deref(), || {
            while let Ok(chunk) = delta_rx.try_recv() {
                require(bridge.channel.current() && !bridge.parent.is_cancelled())?;
                seq += 1;
                runtime
                    .port(self)
                    .emit(agent::Event {
                        fence: fence.clone(),
                        seq,
                        origin: agent::Origin::Live,
                        payload: agent::Payload::Delta("native".into(), chunk),
                    })
                    .map_err(|_| Error::Stale)?;
            }
            Ok(())
        });
        let mcp_seen = launcher.as_ref().map(|g| g.tool_observed());
        drop(launcher);
        if mcp_seen.is_some_and(|v| v.load(Ordering::Acquire)) {
            bridge.tools_confirmed.store(true, Ordering::Release);
        }
        // serve joins the driver after quiesce/finish, including errors and cancellation.
        if let Some((root, before)) = metadata {
            before.reconcile(&bridge, root)?;
        }
        let bridge = Arc::try_unwrap(bridge).map_err(|_| Error::Stopped)?;
        if bridge.registered.load(Ordering::Acquire) {
            self.native_spawn_attempted = true;
        }
        let result = if bridge.clean.load(Ordering::Acquire) && result.is_ok() {
            // close logs and quarantines a failed removal. The anchor still fences success.
            let _ = bridge.private.close();
            bridge
                .anchor
                .verify(&self.rt.store.root)
                .map_err(|_| Error::Stale)
                .and(result)
        } else {
            bridge.private.finish(result).and_then(|reply| {
                bridge
                    .anchor
                    .verify(&self.rt.store.root)
                    .map_err(|_| Error::Stale)?;
                Ok(reply)
            })
        };
        let revoked_without_effect =
            !bridge.channel.current() && !bridge.effect_dispatched.load(Ordering::Acquire);
        if result.is_err() {
            self.coalescer.close();
            if let Some(proof) = route.live_probe() {
                if matches!(
                    result,
                    Err(Error::Rpc(
                        ErrorCode::AuthExpired | ErrorCode::BackendUnavailable
                    ))
                ) {
                    proof.request_refresh();
                }
                let _ = proof.record(bridge.generation, Handshake::default());
                self.rt.changes.notify();
            }
        }
        if bridge.registered.load(Ordering::Acquire)
            && (!bridge.group_confirmed.load(Ordering::Acquire)
                || bridge.unresolved_direct_effect.load(Ordering::Acquire))
            && result.is_err()
        {
            self.unknown_side_effect.store(true, Ordering::Release);
            if !self.token.is_cancelled() {
                let turn = self.lane.active.turn_id.clone();
                let reason = if bridge.unresolved_direct_effect.load(Ordering::Acquire)
                    || bridge.effect_dispatched.load(Ordering::Acquire)
                {
                    "Unverified native write/command outcome — read-only reconciliation required"
                } else {
                    "Native process group cleanup unconfirmed — read-only reconciliation required"
                };
                let _ = self
                    .rt
                    .store
                    .db
                    .write(move |db| persist_unknown_side_effect_review(db, &turn, reason));
                self.rt.changes.notify();
            }
            self.token.cancel();
            return Err(Error::OutcomeUnknown);
        }
        let reply = match result {
            Err(err) if bridge.registered.load(Ordering::Acquire) => {
                let paths = self.finish_turn_shadow_checkpoint_with_diff(true, "native_failure")?;
                let unchanged = paths.is_empty();
                let writes = bridge.write_paths.into_inner().unwrap_or_default();
                let checkpoint = bridge.checkpoint.clone();
                let active = self.lane.active.clone();
                let through = self.through;
                // Cancellation retires the text channel, not evidence of a completed write.
                if self.token.is_cancelled() || !bridge.channel.current() {
                    self.token.revoke_output();
                }
                let no_output = self.output.is_empty() && !self.token.output_revoked();
                let visible = self.take_visible_output();
                let (notice, has_receipts) = self.rt.store.db.write(move |db| {
                    checkpoint.settle(db, None)?;
                    let current = Active::get(db, &active.turn_id)?;
                    let notice = preserve_native_failure_state(
                        db,
                        &current,
                        through,
                        &visible,
                        &paths,
                        &writes,
                        revoked_without_effect,
                    )?;
                    let has_receipts =
                        !emitted_tool_receipts_for_turn(db, &active.session_id, &active.turn_id)?
                            .is_empty();
                    Ok((notice, has_receipts))
                })?;
                self.native_failure_notice = notice;
                if unchanged
                    && !has_receipts
                    && no_output
                    && seq == 0
                    && delta_rx.try_recv().is_err()
                    && !bridge.effect_dispatched.load(Ordering::Acquire)
                    && !bridge.tools_confirmed.load(Ordering::Acquire)
                    && bridge.in_flight_receipts.lock().is_ok_and(|q| q.is_empty())
                    && !revoked_without_effect
                {
                    return self.native_failure(runtime, err);
                }
                return Err(err);
            }
            other => other?,
        };
        let settled = (|| -> Result<()> {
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
            while let Ok(chunk) = delta_rx.try_recv() {
                require(bridge.channel.current() && !bridge.parent.is_cancelled())?;
                seq += 1;
                runtime
                    .port(self)
                    .emit(agent::Event {
                        fence: fence.clone(),
                        seq,
                        origin: agent::Origin::Live,
                        payload: agent::Payload::Delta("native".into(), chunk),
                    })
                    .map_err(|_| Error::Stale)?;
            }
            if self.output != reply.text {
                let Some(suffix) = reply.text.strip_prefix(&self.output) else {
                    return Err(Error::Stale);
                };
                if !suffix.is_empty() {
                    require(bridge.channel.current() && !bridge.parent.is_cancelled())?;
                    seq += 1;
                    runtime
                        .port(self)
                        .emit(agent::Event {
                            fence: fence.clone(),
                            seq,
                            origin: agent::Origin::Live,
                            payload: agent::Payload::Delta("native".into(), suffix.to_owned()),
                        })
                        .map_err(|_| Error::Stale)?;
                }
            }
            require(bridge.channel.current() && !bridge.parent.is_cancelled())?;
            seq += 1;
            runtime
                .port(self)
                .emit(agent::Event {
                    fence: fence.clone(),
                    seq,
                    origin: agent::Origin::Live,
                    payload: agent::Payload::Terminal(agent::Stop::Completed),
                })
                .map_err(|_| Error::Stale)?;
            Ok(())
        })();
        self.coalescer.close();
        self.lease.take();
        settled?;
        Ok(agent::Stop::Completed)
    }

    fn build_native_prompt_payload(
        &mut self,
        capsule: &core::HandoffCapsule,
        protocol: NativeProtocol,
        workspace_bound: bool,
        ade_tools_enabled: bool,
        resumed: bool,
        active_skills: &[String],
    ) -> Result<agent::NativePromptPayload> {
        let mut input = self.native_prompt.take().unwrap_or_else(|| {
            let compiled = agent::render_capsule_payload(capsule, &self.redactor, false)
                .unwrap_or_else(|_| {
                    core::compile_prompt(&core::PromptCompileInput {
                        user_message: capsule.goal.clone(),
                        ..Default::default()
                    })
                });
            core::PromptCompileInput {
                scenario: compiled.scenario,
                workspace_bound,
                soul_markdown: Some(capsule.identity_header.soul_markdown.clone()),
                memory_snippets: capsule.identity_header.memory_snippets.clone(),
                user_message: capsule.goal.clone(),
                ..Default::default()
            }
        });
        input.workspace_bound = workspace_bound;
        input.include_workspace_rules = false;
        input.ade_tools_enabled = ade_tools_enabled;
        input.include_history = !resumed;
        if let Some(diff) = self
            .lane
            .resources
            .diff_annotations_l3
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            input.untrusted_fragments.push(core::UntrustedFragment {
                label: "diff_annotations".into(),
                content: diff.to_owned(),
            });
        }
        for (idx, item) in self.lane.resources.items.iter().enumerate() {
            let raw_name = self.lane.resources.item_name(idx).unwrap_or("attachment");
            let safe_name = sanitize_attachment_name(raw_name);
            match item {
                agent::Attachment::Text(doc) => {
                    self.redactor
                        .inspect_workspace_source(doc)
                        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                    input.untrusted_fragments.push(core::UntrustedFragment {
                        label: format!("attached_file:{safe_name}"),
                        content: format!(
                            "<attached_file name=\"{safe_name}\">\n{doc}\n</attached_file>"
                        ),
                    });
                }
                agent::Attachment::Folder { entries, truncated } => {
                    for entry in entries {
                        self.redactor
                            .inspect(entry)
                            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                    }
                    input.untrusted_fragments.push(core::UntrustedFragment {
                        label: format!("attached_folder:{safe_name}"),
                        content: format!(
                            "<attached_folder name=\"{safe_name}\" truncated=\"{truncated}\">\n{}\n</attached_folder>",
                            entries.join("\n")
                        ),
                    });
                }
                agent::Attachment::Image { .. } if protocol != NativeProtocol::LegacyCodex => {}
                agent::Attachment::Image { .. } | agent::Attachment::StagedImage { .. } => {
                    return Err(Error::Rpc(ErrorCode::Unsupported));
                }
            }
        }
        let sid = self.lane.active.session_id.clone();
        let bid = self.lane.active.summary.bot_id.clone();
        let through = self.through.get();
        let (active_ctx, capsule_json, room_history, coordination) =
            self.rt.store.db.call(move |db| {
                let act = context::epochs::active_for_bot(db, &sid, &bid)?;
                let cap = match act.capsule_id {
                    Some(ref cid) if act.epoch_no >= 2 => {
                        context::epochs::active_capsule_digest_json(db, cid)?
                    }
                    _ => None,
                };
                let hist = load_group_room_history(db, &sid, &bid, through)?;
                Ok((
                    act,
                    cap,
                    hist,
                    group_tasks::coordinator_prompt::render(
                        db,
                        &SessionSummary::get(db, &sid)?,
                        &bid,
                    )?,
                ))
            })?;
        if !coordination.is_empty() {
            if resumed {
                input.user_message.push_str(&format!("\n\n{coordination}"));
            } else {
                input
                    .soul_markdown
                    .get_or_insert_default()
                    .push_str(&format!("\n\n{coordination}"));
            }
        }
        if !active_ctx.inject_memory {
            input.memory_snippets.clear();
        }
        if !resumed
            && let Some(cap) = capsule_json
            && !cap.trim().is_empty()
        {
            input.untrusted_fragments.push(core::UntrustedFragment {
                label: "context_epoch_handoff_capsule".into(),
                content: cap,
            });
        }
        if !room_history.is_empty() {
            input.scenario = core::PromptScenario::CustomBotOrGroup;
            input.group_room_history = room_history;
        }
        let compiled = core::prompt_engine::compile_prompt_full(
            &input,
            active_skills,
            self.extras.map.as_ref(),
            self.extras.pulse.as_ref(),
        );
        let _audit = compiled.audit;
        let payload = match protocol {
            NativeProtocol::CodexAppServer => {
                agent::project_codex(&compiled, resumed, false, &self.redactor)
            }
            NativeProtocol::ClaudeStream => {
                agent::project_claude(&compiled, resumed, &self.redactor)
            }
            NativeProtocol::GeminiAcp | NativeProtocol::AgyAcp | NativeProtocol::OpenCodeAcp => {
                agent::project_acp(&compiled, resumed, &self.redactor)
            }
            NativeProtocol::LegacyCodex => agent::project_legacy_cli(&compiled, &self.redactor),
        }
        .map_err(|e| match e {
            agent::AgentError::Budget | agent::AgentError::TooLarge => {
                Error::Rpc(ErrorCode::ContextOverflow)
            }
            _ => Error::Denied,
        })?;
        Ok(payload)
    }
}

fn sanitize_attachment_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\'' | '<' | '>' | '&'))
        .take(128)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "attachment".into()
    } else {
        trimmed.to_owned()
    }
}

fn load_group_room_history(
    db: &Connection,
    session_id: &SessionId,
    own_bot_id: &BotId,
    through: u64,
) -> Result<Vec<core::RoomHistoryMessage>> {
    let session = SessionSummary::get(db, session_id)?;
    if !matches!(session.target, SessionTarget::GroupChat { .. }) {
        return Ok(Vec::new());
    }
    let boundary_seq = context::epochs::active_for_bot(db, session_id, own_bot_id)?.boundary_seq;
    let mut stmt = db.prepare(
        "SELECT seq, body FROM wire_timeline WHERE session=?1 AND seq>?2 AND seq<=?3 ORDER BY seq DESC LIMIT 32",
    )?;
    let rows: Vec<(u64, String)> = stmt
        .query_map(
            rusqlite::params![session_id.as_str(), boundary_seq as i64, through as i64],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let mut entries = Vec::new();
    let mut skipped_triggering_user = false;
    for (_, raw) in rows {
        let entry: TimelineEntry = decode(raw)?;
        if matches!(entry.kind, TimelineEntryKind::WorkspaceChanged { .. }) {
            break;
        }
        match entry.kind {
            TimelineEntryKind::UserMessage { text, .. } => {
                if !skipped_triggering_user {
                    skipped_triggering_user = true;
                    continue;
                }
                if !text.trim().is_empty() {
                    entries.push(core::RoomHistoryMessage {
                        speaker: "User".into(),
                        role: "user".into(),
                        text,
                    });
                }
            }
            TimelineEntryKind::AssistantMessage { bot_id, text, .. }
                if bot_id != *own_bot_id && !text.trim().is_empty() =>
            {
                let speaker = Bot::get(db, &bot_id)
                    .map(|b| b.display_name)
                    .unwrap_or_else(|_| bot_id.to_string());
                entries.push(core::RoomHistoryMessage {
                    speaker,
                    role: "bot".into(),
                    text,
                });
            }
            _ => {}
        }
    }
    entries.reverse();
    Ok(entries)
}

fn wait_live_approval(
    rx: &std::sync::mpsc::Receiver<ToolApprovalResolution>,
    live: impl Fn() -> bool,
) -> bool {
    while live() {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Ok(ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession) => {
                return live();
            }
            _ => return false,
        }
    }
    false
}

#[test]
fn inv_v46_cancel_approval_under_500ms() {
    for revoke in [false, true] {
        let (_tx, rx) = std::sync::mpsc::sync_channel(1);
        let guard = AgentTreeTeardownGuard::new(TeardownScope::Turn, None);
        let cancel = guard.cancel_token();
        let revoked = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let flag = &revoked;
            let worker = scope.spawn(move || {
                wait_live_approval(&rx, || {
                    !cancel.is_cancelled() && !flag.load(Ordering::Acquire)
                })
            });
            std::thread::sleep(Duration::from_millis(50));
            let start = Instant::now();
            if revoke {
                revoked.store(true, Ordering::Release);
            } else {
                guard.trigger();
            }
            assert!(matches!(worker.join(), Ok(false)));
            assert!(start.elapsed() <= Duration::from_millis(500));
        });
    }
}

impl NativeRun {
    fn controlled_tool(
        &self,
        name: &str,
        args: &serde_json::Value,
        revoked: &AtomicBool,
        ctx: tools::ToolExecCtx<'_>,
    ) -> Result<String> {
        use crate::hooks::{run_ade_post_tool, run_ade_pre_tool};
        use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
        use tools::{ControlledRequest, approval_broker::*};
        let _serial = self.controlled_lock.try_lock().map_err(|_| Error::Denied)?;
        let mode = Mode::ControlledApproval;
        let active = ctx.active;
        let root = ctx.root;
        let secret = ctx.secret;
        let cancel = ctx.cancel;
        let live = || {
            !self.parent.is_cancelled()
                && !cancel.is_cancelled()
                && !revoked.load(Ordering::Acquire)
                && self.channel.current()
        };
        let check = || {
            require(
                self.binding.protocol == NativeProtocol::CodexAppServer
                    && self.binding.mode() == mode
                    && self.binding.ade.is_some()
                    && self.registered.load(Ordering::Acquire)
                    && self.active.load(Ordering::Acquire)
                    && live(),
            )?;
            self.current()?;
            self.installation.recheck()
        };
        check()?;
        require(
            tools::coding_tools()
                .iter()
                .any(|d| d.name == name && tools::schema::matches_schema(&d.schema, args)),
        )?;
        let red = tools::redactor_with_canary(secret);
        let raw = args.to_string();
        red.inspect_workspace_source(&raw)
            .map_err(|_| Error::Denied)?;
        approval_parse::inspect_fields(args, &red)?;
        let mut patch_paths = None;
        let (request, tool_name, target, high) = match name {
            tools::TOOL_APPLY_PATCH => {
                let patch = tools::patch_tool::parse_patch_args(args).map_err(|_| Error::Denied)?;
                let paths: Vec<_> = patch
                    .ops
                    .iter()
                    .map(|op| op.rel_path().to_owned())
                    .collect();
                let target = approval_parse::format_batch_approval_paths(&paths);
                let skill = paths
                    .iter()
                    .any(|p| core::privacy_shield::is_safe_workspace_skill_path(p, false));
                if skill {
                    require(target == paths.join(", "))?;
                }
                let destructive = skill || patch.has_delete() || target != paths.join(", ");
                patch_paths = Some(paths);
                (
                    ControlledRequest::Patch(patch),
                    "native_write",
                    target,
                    destructive,
                )
            }
            tools::TOOL_RUN_SHELL => {
                require(self.policy.allow_shell)?;
                let shell: tools::bash_tool::RunShellArgs =
                    serde_json::from_value(args.clone()).map_err(|_| Error::Denied)?;
                // Native commands bound the 4 KiB header separately from validated literal heredocs.
                let approval_parse::Operation::DirectCommand(_, display, _, risk, hook) =
                    approval_parse::controlled_command(root, &red, &shell.command)?
                else {
                    return Err(Error::Denied);
                };
                (
                    ControlledRequest::Shell(shell, risk, hook),
                    "native_command",
                    display,
                    risk == Risk::DestructiveMutation || hook,
                )
            }
            _ => return Err(Error::Denied),
        };
        // Every destination and byte, including hidden batch entries, belongs to this one call.
        let call_id = core::sha256(
            &serde_json::to_vec(&(
                fresh(),
                &active.turn_id,
                &root.scope,
                &root.generation,
                name,
                args,
            ))
            .map_err(|_| Error::Denied)?,
        )
        .to_hex();
        let mut pending_grant = None;
        let mut hook = None;
        let mut approval = None;
        let result = tools::execute_controlled(ctx, &call_id, request, |bucket, preflight| {
            // A shortened list never conveys reusable authority for hidden destinations.
            let bucket = bucket.filter(|_| !high);
            let (effective, pre) = run_ade_pre_tool(
                &self.rt.store,
                &active.session_id,
                &root.scope,
                root.path(),
                mode,
                name,
                args.clone(),
            )
            .map_err(|_| Error::Denied)?;
            require(effective == *args)?;
            hook = pre;
            check()?;
            preflight()?;
            let s = active.session_id.clone();
            let bot = active.summary.bot_id.clone();
            let scope = root.scope.clone();
            let generation = root.generation.clone();
            let tier = self.rt.store.db.call(move |db| {
                let session = SessionSummary::get(db, &s)?;
                super::super::approval::effective(db, &session)
            })?;
            let sid = active.session_id.clone();
            let grant = if let Some(bucket) = bucket {
                self.rt.store.db.call(move |db| {
                    find_reusable_session_grant(db, &sid, &bot, &scope, &generation, tier, bucket)
                })?
            } else {
                None
            };
            let input = guardian::GuardianInput {
                session_id: &active.session_id,
                turn_id: &active.turn_id,
                tool_call_id: &call_id,
                mode: mode.into(),
                tool_name,
                command_or_target: &target,
                workspace_bound_ok: true,
                requires_host_receipt: true,
                secret,
                parent_cancel: &self.parent,
            };
            let ann = guardian::record_deterministic(
                &self.rt.store,
                &input,
                if grant.is_some() {
                    GuardianVerdictKind::AllowLowRisk
                } else {
                    GuardianVerdictKind::EscalateNeedsYou
                },
                if grant.is_some() {
                    "Reused approved session grant"
                } else if name == tools::TOOL_RUN_SHELL {
                    "Native workspace command"
                } else {
                    "Native workspace edit"
                },
            );
            let spec = ApprovalRequestSpec {
                active,
                scope_id: Some(&root.scope),
                generation: Some(&root.generation),
                call_id: &call_id,
                tool_name,
                target: &target,
                tier,
                requires_host_approval_receipt: true,
                high_severity: high,
                guardian: Some(ann),
                mcp_min_autonomy: None,
            };
            check()?;
            preflight()?;
            let mut confirmed = None;
            if let Some(id) = grant {
                approval = Some(publish_reused_session_grant(
                    &self.rt,
                    &spec,
                    call_id.clone(),
                    id,
                ));
            } else {
                let _pause = self.channel.pause_for_human()?;
                let (id, rx) = self
                    .approvals
                    .register_with_bucket(&self.rt, spec, bucket)?;
                pending_grant = bucket.map(|_| id.clone());
                let approved = wait_live_approval(&rx, live);
                self.approvals.remove(&id)?;
                if !live() {
                    return Err(Error::Stale);
                }
                require(approved)?;
                confirmed = Some(id);
                let a = active.clone();
                let key = call_id.clone();
                approval = Some(self.rt.store.db.call(move |db| {
                    settled_receipts_for_turn(db, &a.session_id, &a.turn_id)?
                        .into_iter()
                        .find(|r| r.call_id == key)
                        .ok_or(Error::Denied)
                })?);
            }
            check()?;
            preflight()?;
            self.effect_dispatched.store(true, Ordering::Release);
            self.host_executing.store(true, Ordering::Release);
            Ok(confirmed)
        });
        let executing = self.host_executing.swap(false, Ordering::AcqRel);
        // A path or policy can change during the prompt. Retire only this attempt's new grant
        // before releasing the serial gate, even if cancellation raced a human decision.
        if result.is_err()
            && let Some(id) = pending_grant
        {
            self.rt.store.db.write(move |db| {
                db.execute(
                    "UPDATE tool_approvals SET reusable=0 WHERE id=? AND reusable=1",
                    [id.as_str()],
                )?;
                Ok(())
            })?;
        }
        if executing
            && (!self.active.load(Ordering::Acquire) || self.guard.cancel_token().is_cancelled())
        {
            self.unresolved_direct_effect.store(true, Ordering::Release);
        } else if let Some(mut receipt) = approval {
            // Approval is not a commit. Only a successful host executor settles the call.
            let success = result.as_ref().is_ok_and(|r| !r.is_error);
            if success
                && let Some(paths) = patch_paths
                && let Ok(mut writes) = self.write_paths.lock()
            {
                writes.insert(call_id, paths);
            }
            receipt.status = if success {
                ToolExecutionStatus::Committed
            } else {
                ToolExecutionStatus::Failed
            };
            receipt.digest = success.then(|| "settled".into());
            receipt.summary = if success {
                "Workspace action completed"
            } else {
                "Workspace action failed"
            }
            .into();
            let a = active.clone();
            self.rt
                .store
                .db
                .write(move |db| a.publish_tool(db, receipt, None).map(drop))?;
            self.rt.changes.notify();
        }
        let mut out = result
            .and_then(|r| {
                require(!r.is_error)?;
                Ok(tools::sanitize_for_model(&r.content, secret))
            })
            .map_err(|_| (-32003, "Workspace action denied or failed".to_owned()));
        run_ade_post_tool(&self.rt.store, hook.as_ref(), &mut out);
        let mut text = out.map_err(|_| Error::Denied)?;
        check()?;
        red.inspect_workspace_source(&text)
            .map_err(|_| Error::Denied)?;
        text.truncate(text.floor_char_boundary(8192.min(text.len())));
        Ok(text)
    }

    fn approve_mcp(
        &self,
        target: &str,
        hook_review: bool,
        mode: core::SessionPermissionMode,
        revoked: &AtomicBool,
    ) -> Result<()> {
        use hex_core::{ToolPermissionVerdict as Verdict, ToolRiskClass};
        let root = self.root.as_ref().ok_or(Error::Denied)?;
        let live = || {
            self.active.load(Ordering::Acquire)
                && !revoked.load(Ordering::Acquire)
                && self.channel.current()
                && !self.parent.is_cancelled()
                && !self.guard.is_cancelled()
        };
        require(live() && self.binding.mode() == mode && self.registered.load(Ordering::Acquire))?;
        self.current()?;
        let verdict = mode.evaluate_tool_risk(ToolRiskClass::ExternalSideEffect, false);
        require(matches!(
            verdict,
            Verdict::RequireScopedApproval | Verdict::RequireHumanApproval
        ))?;
        let human = hook_review || verdict == Verdict::RequireHumanApproval;
        let tier = match mode {
            core::SessionPermissionMode::ControlledApproval => AutonomyTier::L1,
            core::SessionPermissionMode::WorkspaceAuto => AutonomyTier::L2,
            core::SessionPermissionMode::FullAutonomy => AutonomyTier::L3,
            _ => return Err(Error::Denied),
        };
        let active = &self.lane.active;
        let call_id = fresh();
        let input = guardian::GuardianInput {
            session_id: &active.session_id,
            turn_id: &active.turn_id,
            tool_call_id: &call_id,
            mode: mode.into(),
            tool_name: "mcp_invoke",
            command_or_target: target,
            workspace_bound_ok: true,
            requires_host_receipt: human,
            secret: &[],
            parent_cancel: &self.parent,
        };
        let review = guardian::review_live_tool(&self.rt, &input);
        require(
            live()
                && !review.deny_hard
                && review.annotation.verdict != GuardianVerdictKind::DenyPolicy,
        )?;
        let wait = self.channel.pause_for_human()?;
        let (id, rx) = self.approvals.register(
            &self.rt,
            tools::approval_broker::ApprovalRequestSpec {
                active,
                scope_id: Some(&root.scope),
                generation: Some(&root.generation),
                call_id: &call_id,
                tool_name: "mcp_invoke",
                target,
                tier,
                requires_host_approval_receipt: human,
                high_severity: human,
                guardian: Some(review.annotation),
                mcp_min_autonomy: Some(AutonomyTier::L2),
            },
        )?;
        let approved = wait_live_approval(&rx, live);
        drop(wait);
        self.approvals.remove(&id)?;
        require(approved && live())?;
        self.current()?;
        self.effect_dispatched.store(true, Ordering::Release);
        Ok(())
    }

    fn serve(
        &self,
        install: agent::live::Installation,
        prompt: String,
        images: Option<&Path>,
        mut on_tick: impl FnMut() -> Result<()>,
    ) -> Result<agent::live::NativeReply> {
        let (send, turns) = native_mailbox();
        let (mut turn, steer, mut done) = NativeTurn::prepare(prompt);
        for item in &self.lane.resources.items {
            if let agent::Attachment::Image { mime, bytes } = item {
                turn.attach_image(images.ok_or(Error::Denied)?, mime, bytes)
                    .map_err(|_| Error::Rpc(ErrorCode::Unsupported))?;
            }
        }
        let image_support = turn.image_support();
        send.try_send(turn).map_err(|_| Error::Denied)?;
        drop(send);
        let cancel = self.guard.cancel_token();
        let mut stream_err = None;
        let result = thread::scope(|scope| {
            let worker = scope.spawn(|| {
                install.serve_blocking(self, self.resume.as_deref(), turns, cancel.clone())
            });
            while !worker.is_finished() {
                if self.parent.is_cancelled() || !self.channel.current() {
                    self.guard.trigger();
                }
                if stream_err.is_none()
                    && let Err(err) = on_tick()
                {
                    self.guard.trigger();
                    cancel.cancel();
                    stream_err = Some(err);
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
        if let Some(&supported) = image_support.get()
            && matches!(
                self.route.native(),
                Some(Agent::Gemini | Agent::Agy | Agent::OpenCode)
            )
            && let Ok(mut proofs) = self.rt.store.p2.acp_vision.lock()
        {
            proofs.insert(
                self.route.id.clone(),
                (
                    Arc::downgrade(&self.route),
                    self.lane.active.summary.model_id.clone(),
                    supported,
                ),
            );
        }
        if let Some(err) = stream_err {
            return Err(err);
        }
        on_tick()?;
        result.map_err(|e| match e {
            agent::AgentError::UnsupportedAttachment => Error::Rpc(ErrorCode::Unsupported),
            agent::AgentError::TooLarge => Error::Rpc(ErrorCode::ContextOverflow),
            agent::AgentError::Timeout | agent::AgentError::Unavailable => {
                Error::Rpc(ErrorCode::BackendUnavailable)
            }
            agent::AgentError::InvalidFrame => Error::Rpc(ErrorCode::InvalidFrame),
            agent::AgentError::Stale => Error::Stale,
            agent::AgentError::UnknownWrite => {
                if !self.unresolved_direct_effect.load(Ordering::Acquire)
                    && self.group_confirmed.load(Ordering::Acquire)
                {
                    // An unexplained disconnect is not evidence of a retryable provider error.
                    Error::Stale
                } else {
                    Error::OutcomeUnknown
                }
            }
            _ => Error::Denied,
        })?;
        require(self.clean.load(Ordering::Acquire) && !self.parent.is_cancelled())?;
        done.try_recv().map_err(|_| Error::Stale)
    }
}
