//! Native CLI/ACP dispatch and per-turn driver state.
mod action_intent;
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

impl NativePlan {
    pub(super) fn sandboxed_read_only(&self) -> bool {
        // Codex must echo readOnly with no network or writable roots before turn/start.
        cfg!(target_os = "macos")
            && self.protocol == NativeProtocol::CodexAppServer
            && self.rights.effective() == core::SessionPermissionMode::ReadOnlyPlan
            && self
                .channel
                .as_ref()
                .is_some_and(|c| c.direct_home().is_some() && c.current())
    }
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

use hex_telemetry::timing::{Phase, Wait};
use std::sync::mpsc::Sender;

enum NativeBridgeEvent {
    #[cfg(debug_assertions)]
    Drain(Sender<()>),
    ReadTool(Box<ToolReceiptSummary>),
    SteerSettled(String, agent::live::SteerDisposition),
    Delta(String),
    Usage(
        core::TokenCounts,
        core::CounterBasis,
        core::MeasurementSource,
    ),
    ContextUsed(u64),
    RateLimits(serde_json::Value, u64),
    MeterPhase(Phase),
}

struct MeterWaitGuard {
    tx: Sender<NativeBridgeEvent>,
    wait: Wait,
}

impl MeterWaitGuard {
    fn begin(tx: &Sender<NativeBridgeEvent>, wait: Wait) -> Self {
        let _ = tx.send(NativeBridgeEvent::MeterPhase(Phase::Begin(wait)));
        Self {
            tx: tx.clone(),
            wait,
        }
    }
}

impl Drop for MeterWaitGuard {
    fn drop(&mut self) {
        let _ = self
            .tx
            .send(NativeBridgeEvent::MeterPhase(Phase::End(self.wait)));
    }
}

#[test]
fn failed_native_wait_returns_its_own_interval() {
    let (tx, rx) = std::sync::mpsc::channel();
    let fail = || -> Result<()> {
        let _permission = MeterWaitGuard::begin(&tx, Wait::Permission);
        let _tool = MeterWaitGuard::begin(&tx, Wait::BlockingTool(3));
        Err(Error::Stale)
    };
    assert!(fail().is_err());
    let mut meter = Generation::new(0);
    meter.record(0, Phase::Generation);
    for (event, at) in rx.try_iter().zip([100, 101, 10100, 10101]) {
        if let NativeBridgeEvent::MeterPhase(phase) = event {
            meter.record(at, phase);
        }
    }
    meter.record(10201, Phase::Stop);
    assert_eq!(meter.metrics().active_generation_ms, 200);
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
    secret: zeroize::Zeroizing<Vec<u8>>,
    generation: u128,
    registered: AtomicBool,
    active: Arc<AtomicBool>,
    tools_confirmed: AtomicBool,
    driver_error: std::sync::OnceLock<agent::AgentError>,
    acp_diagnostic: std::sync::OnceLock<agent::live::AcpDiagnostic>,
    effect_dispatched: AtomicBool,
    unresolved_direct_effect: AtomicBool,
    external_risk: AtomicBool,
    group_confirmed: AtomicBool,
    clean: AtomicBool,
    prompt: core::ContentDigest,
    pending: Mutex<Option<Approved>>,
    write_paths: Mutex<WritePaths>,
    read_calls: Mutex<Vec<ToolReceiptSummary>>,
    post_hooks: Mutex<std::collections::HashMap<String, Option<EffectCalls>>>,
    in_flight_receipts: DirectEffects,
    steer: steer::SteerMailbox,
    wake: Mutex<Option<std::task::Waker>>,
    event_tx: Sender<NativeBridgeEvent>,
    tool_waits: Mutex<std::collections::BTreeMap<Wait, MeterWaitGuard>>,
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
    changes: (&[String], &WritePaths),
    revoked: bool,
    cause: Option<agent::live::AcpDiagnostic>,
) -> Result<Option<FailureNotice>> {
    let (paths, writes) = changes;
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
    Ok(notice.map(|message| FailureNotice {
        message,
        cause,
        protocol: None,
    }))
}

// Shadow Git omits ignored trees and unreadable entries. Do not infer zero writes from them.
fn complete_shadow_scope(root: &w3_work::files::Root) -> Result<()> {
    use nix::{
        dir::Dir,
        fcntl::{AtFlags, OFlag, openat},
        sys::stat::{Mode, SFlag, fstatat},
    };
    let shield = root.shield()?;
    let flags = OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK;
    let mut dirs = vec![None::<String>];
    while let Some(prefix) = dirs.pop() {
        let base = root.dir(prefix.as_deref())?;
        let mut dir = Dir::openat(&base, ".", flags | OFlag::O_DIRECTORY, Mode::empty())
            .map_err(|_| Error::Denied)?;
        for entry in dir.iter() {
            let item = entry.map_err(|_| Error::Denied)?;
            let name = item.file_name().to_str().map_err(|_| Error::Denied)?;
            if matches!(name, "." | "..") {
                continue;
            }
            let rel = prefix
                .as_ref()
                .map_or_else(|| name.to_owned(), |p| format!("{p}/{name}"));
            let stat =
                fstatat(&base, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
            let kind = SFlag::from_bits_truncate(stat.st_mode);
            if rel == ".git" && kind == SFlag::S_IFDIR {
                continue; // Codex protects the primary Git directory.
            }
            require(name != ".git")?;
            w3_work::files::check_shield(&shield, &rel, kind == SFlag::S_IFDIR)?;
            match kind {
                SFlag::S_IFDIR => {
                    require(name != ".venv" && !core::is_index_noise_dir(name))?;
                    dirs.push(Some(rel));
                }
                SFlag::S_IFREG => {
                    let _file =
                        openat(&base, name, flags, Mode::empty()).map_err(|_| Error::Denied)?;
                }
                _ => return Err(Error::Denied),
            }
        }
    }
    Ok(())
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
        self.control.bind_channel(channel.clone())?;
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
            // Report pre-existing exclusions before starting a native session.
            handoff::TurnFailureDiagnostic::native_shield(
                root.shield()?.state(),
                route.native().ok_or(Error::Denied)?.binary(),
                &self.lane.active.session_id,
            )?;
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
        let turn = self.lane.active.turn_id.clone();
        let (active_ctx, skills, linked_roots, account, delegated_specialist) =
            self.rt.store.db.call(move |db| {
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
                    CoordinatorWaveState::find(db, &sid_e)?.is_some_and(|wave| {
                        wave.batch.iter().any(|p| p.turn.as_ref() == Some(&turn))
                    }),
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
        let launcher = route.live_probe().filter(|p| p.direct()).and_then(|_| {
            if protocol == LegacyCodex {
                return None;
            }
            let changes = self.rt.changes.clone();
            let notify: ask_wizard::Notify = Arc::new(move || changes.notify());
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
                if let Ok(server) = AdeMcpServer::for_launcher(
                    self.rt.store.clone(),
                    binding,
                    bot.clone(),
                    approval,
                ) {
                    return AdeMcpLauncherGuard::bind(
                        server,
                        home,
                        Some(notify),
                        Some(channel.clone()),
                    )
                    .ok();
                }
            }
            if !controlled
                && has_http_utility
                && coord.is_none()
                && !ask_wizard::global_ask_dispatcher().is_enabled()
            {
                return None;
            }
            let server = AdeMcpServer::new_session_control(
                self.rt.store.clone(),
                self.lane.active.session_id.clone(),
                Some(bot),
            )
            .ok()?;
            crate::mcp::ade_server::SessionControlLauncherGuard::bind(
                server,
                home,
                Some(notify),
                Some(channel.clone()),
            )
            .ok()
        });
        if coord.is_some() && launcher.is_none() {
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
        let diagnostics = acp_mode || protocol == CodexAppServer;
        let driver = if acp_mode {
            spec.backend.transport = core::BackendTransport::Acp;
            spec.backend.protocol = core::ProtocolAxis::Acp;
            &acp as &dyn agent::AgentDriver
        } else {
            driver
        };
        let session = runtime.open(self, driver, spec, attr).map_err(|err| {
            if protocol == CodexAppServer && err == agent::AgentError::Denied {
                self.native_failure_notice = Some(FailureNotice {
                    cause: Some(agent::live::AcpDiagnostic::DeniedOpen),
                    ..Default::default()
                });
            }
            native_open_error(err)
        })?;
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
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let mut approvals = self.services.approvals.clone();
        approvals.delegated_specialist = delegated_specialist;
        let bridge = Arc::new(NativeRun {
            channel,
            rt: self.rt.clone(),
            lane: self.lane.clone(),
            approvals,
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
            redactor: tools::redactor_with_canary(&self.secret),
            secret: self.secret.clone(),
            generation: u128::from_be_bytes(*self.run.as_bytes()),
            tools_confirmed: AtomicBool::new(false),
            driver_error: std::sync::OnceLock::new(),
            acp_diagnostic: std::sync::OnceLock::new(),
            effect_dispatched: AtomicBool::new(false),
            unresolved_direct_effect: AtomicBool::new(false),
            external_risk: AtomicBool::new(
                self.rt
                    .store
                    .mcp_session_is_lazy(self.lane.active.session_id.as_str())
                    || crate::hooks::enabled(),
            ),
            group_confirmed: AtomicBool::new(false),
            registered: AtomicBool::new(false),
            active: Arc::default(),
            clean: AtomicBool::new(false),
            prompt: prompt_digest,
            pending: Mutex::new(None),
            write_paths: Mutex::default(),
            read_calls: Mutex::default(),
            post_hooks: Mutex::default(),
            in_flight_receipts: self
                .shadow_boundary
                .as_ref()
                .map(|b| {
                    b.lock()
                        .map(|b| b.in_flight.clone())
                        .map_err(|_| Error::Stopped)
                })
                .transpose()?
                .unwrap_or_default(),
            steer: self.control.steer(),
            wake: Mutex::new(None),
            event_tx,
            tool_waits: Mutex::default(),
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
        let local_scope = cfg!(target_os = "macos")
            && protocol == CodexAppServer
            && bridge.binding.workspace_bound
            && bridge.binding.linked_roots.is_empty()
            && bridge.binding.ade.is_none()
            && !bridge.external_risk.load(Ordering::Acquire)
            && matches!(
                bridge.binding.mode(),
                core::SessionPermissionMode::ControlledApproval
                    | core::SessionPermissionMode::WorkspaceAuto
            )
            && bridge
                .root
                .as_ref()
                .is_some_and(|root| complete_shadow_scope(root).is_ok());
        let emitted_text = std::cell::Cell::new(false);
        let mut permissions = 0_u32;
        let mut drain = |host: &mut Host,
                         runtime: &mut agent::TurnRuntime,
                         seq: &mut u64,
                         channel: &InferenceLease|
         -> Result<()> {
            while let Ok(event) = event_rx.try_recv() {
                require(!channel.is_revoked() && !host.token.is_cancelled())?;
                let payload = match event {
                    #[cfg(debug_assertions)]
                    NativeBridgeEvent::Drain(done) => {
                        let _ = done.send(());
                        continue;
                    }
                    NativeBridgeEvent::ReadTool(receipt) => {
                        let gate = host.coalescer.gate();
                        let _guard = gate.lock().map_err(|_| Error::Stopped)?;
                        let flush =
                            host.coalescer
                                .drain_all(None, None, MeasurementSource::Estimated)?;
                        let turn = host.lane.active.turn_id.clone();
                        let token = host.token.clone();
                        let lease = channel.revocation().clone();
                        host.rt.store.db.write_transaction(move |tx| {
                            let active = Active::get(&tx, &turn)?;
                            let _guards = TurnCancel::publication_guards(
                                &mut vec![&token],
                                &mut vec![&lease],
                            )
                            .ok_or(Error::Stale)?;
                            coalesce::emit_pending_flush(&tx, &active, flush)?;
                            active.publish_tool(&tx, *receipt, None)?;
                            Ok(tx.commit()?)
                        })?;
                        host.rt.changes.notify();
                        continue;
                    }
                    NativeBridgeEvent::SteerSettled(id, d) => {
                        host.resolve_steer(&fence, &id, d)
                            .map_err(|_| Error::Stale)?;
                        continue;
                    }
                    NativeBridgeEvent::Delta(text) => {
                        emitted_text.set(true);
                        agent::Payload::Delta("native".into(), text)
                    }
                    NativeBridgeEvent::Usage(counts, basis, source) => agent::Payload::Usage {
                        counts,
                        basis,
                        source,
                    },
                    NativeBridgeEvent::ContextUsed(n) => agent::Payload::ContextUsed(n),
                    NativeBridgeEvent::RateLimits(payload, at) => {
                        if let Ok(pool) = route.pool.parse() {
                            let changes = host.rt.changes.clone();
                            host.rt.ledger.observe_codex_limits_async(
                                pool,
                                &payload,
                                at,
                                move || changes.notify(),
                            );
                        }
                        continue;
                    }
                    NativeBridgeEvent::MeterPhase(phase) => {
                        match phase {
                            Phase::Begin(Wait::Permission) => {
                                permissions += 1;
                                if permissions > 1 {
                                    continue;
                                }
                            }
                            Phase::End(Wait::Permission) => {
                                permissions = permissions.saturating_sub(1);
                                if permissions > 0 {
                                    continue;
                                }
                            }
                            _ => {}
                        }
                        host.meter.record(host.lane.clock().as_u64(), phase);
                        continue;
                    }
                };
                *seq += 1;
                runtime
                    .port(host)
                    .emit(agent::Event {
                        fence: fence.clone(),
                        seq: *seq,
                        origin: agent::Origin::Live,
                        payload,
                    })
                    .map_err(|err| {
                        let redacted = host.redaction_blocked.replace(false);
                        map_agent_error(err, None, redacted)
                    })?;
            }
            Ok(())
        };
        let mut host_stream = false;
        let mut host_stream_redaction = false;
        let record_drain_err =
            |err: &Error, host_stream: &mut bool, host_stream_redaction: &mut bool| {
                if diagnostics {
                    *host_stream = true;
                    if matches!(err, Error::Rpc(ErrorCode::SecretRedactionBlocked)) {
                        *host_stream_redaction = true;
                    }
                }
            };
        let result = bridge.serve(install, prompt_text, images.as_deref(), || {
            drain(self, runtime, &mut seq, &bridge.channel).inspect_err(|err| {
                record_drain_err(err, &mut host_stream, &mut host_stream_redaction)
            })
        });
        // The driver has joined. Drain accepted frames before sealing any confirmed steer.
        let revoked = bridge.channel.is_revoked()
            || matches!(
                result,
                Err(Error::Rpc(
                    ErrorCode::AuthExpired | ErrorCode::SecretRedactionBlocked
                ))
            )
            || matches!(
                bridge.acp_diagnostic.get(),
                Some(
                    agent::live::AcpDiagnostic::DeniedOutput
                        | agent::live::AcpDiagnostic::HostStreamRedaction
                )
            );
        if revoked {
            self.control.block_partial(&self.token);
        }
        let trusted_exit = bridge.group_confirmed.load(Ordering::Acquire)
            && !bridge.unresolved_direct_effect.load(Ordering::Acquire);
        let result = if !revoked
            && trusted_exit
            && !self.token.is_cancelled()
            && !self.token.output_revoked()
        {
            drain(self, runtime, &mut seq, &bridge.channel)
                .inspect_err(|err| {
                    record_drain_err(err, &mut host_stream, &mut host_stream_redaction)
                })
                .and(result)
        } else {
            result
        };
        if result.is_err() && !trusted_exit {
            self.control.take_partial()?;
        }
        self.control
            .steer
            .flush_confirmed(&self.rt, &self.lane.active, &self.control, None)?;
        self.native_spawn_attempted = bridge.registered.load(Ordering::Acquire);
        let mcp_seen = launcher.as_ref().map(|g| g.tool_observed());
        drop(launcher);
        if mcp_seen.is_some_and(|v| v.load(Ordering::Acquire)) {
            bridge.external_risk.store(true, Ordering::Release);
            bridge.tools_confirmed.store(true, Ordering::Release);
        }
        // serve joins the driver after quiesce/finish, including errors and cancellation.
        if let Some((root, before)) = metadata {
            before.reconcile(&bridge, root)?;
        }
        let bridge = Arc::try_unwrap(bridge).map_err(|_| Error::Stopped)?;
        let confirmed = bridge.group_confirmed.load(Ordering::Acquire);
        let unresolved = bridge.unresolved_direct_effect.load(Ordering::Acquire);
        // A stale local command can be reconciled here only with positive evidence of no change.
        let local_stale = confirmed
            && unresolved
            && matches!(result, Err(Error::OutcomeUnknown))
            && bridge.driver_error.get() == Some(&agent::AgentError::Stale)
            && local_scope
            && !bridge.external_risk.load(Ordering::Acquire)
            && bridge
                .root
                .as_ref()
                .is_some_and(|root| complete_shadow_scope(root).is_ok())
            && bridge.installation.current_identity()
            && bridge.anchor.verify(&self.rt.store.root).is_ok();
        let mut proven_unchanged = false;
        let result = if local_stale {
            proven_unchanged =
                bridge.private.close().is_ok() && self.clear_unchanged_native_shadow();
            if proven_unchanged {
                Err(Error::Stale)
            } else {
                result
            }
        } else if bridge.clean.load(Ordering::Acquire) && result.is_ok() {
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
        let agent_output_redacted = !host_stream
            && matches!(
                bridge.acp_diagnostic.get(),
                Some(
                    agent::live::AcpDiagnostic::DeniedOutput
                        | agent::live::AcpDiagnostic::HostStreamRedaction
                )
            );
        let result = match result {
            Err(Error::Rpc(ErrorCode::PolicyHardRefusal)) if agent_output_redacted => {
                Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
            }
            other => other,
        };
        let revoked_without_effect = revoked && !bridge.effect_dispatched.load(Ordering::Acquire);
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
            && (!confirmed || (unresolved && !proven_unchanged))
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
        // A successful truncation is not the cause of a subsequent host failure.
        let cause = if host_stream_redaction || agent_output_redacted {
            Some(agent::live::AcpDiagnostic::HostStreamRedaction)
        } else if host_stream {
            Some(agent::live::AcpDiagnostic::HostStream)
        } else {
            bridge
                .driver_error
                .get()
                .and_then(|_| bridge.acp_diagnostic.get())
                .copied()
        };
        // An empty message keeps the standard wording. Leave shutdown cancellation to restart recovery.
        let restart_cancel =
            self.token.is_cancelled() && self.services.shutting_down.load(Ordering::Acquire);
        if result.is_err()
            && !restart_cancel
            && let Some(cause) = cause
        {
            self.native_failure_notice = Some(FailureNotice {
                message: String::new(),
                cause: Some(cause),
                protocol: None,
            });
        }
        let reply = match result {
            Err(err) if bridge.registered.load(Ordering::Acquire) => {
                let paths = self.finish_turn_shadow_checkpoint_with_diff(true, "native_failure")?;
                let unchanged = paths.is_empty();
                let writes = bridge.write_paths.into_inner().unwrap_or_default();
                let checkpoint = bridge.checkpoint.clone();
                let active = self.lane.active.clone();
                let through = self.through;
                // The scheduler owns manual cancellation. Logout revokes both copies.
                let cancelled = self.token.is_cancelled();
                let restart = cancelled && self.services.shutting_down.load(Ordering::Acquire);
                let no_output = self.output.is_empty() && !self.token.output_revoked();
                let mut visible = self.take_visible_output();
                if cancelled && !restart {
                    use zeroize::Zeroize;
                    visible.text.zeroize();
                }
                let (notice, has_receipts) = self.write_failure(
                    visible,
                    Some(bridge.channel.revocation()),
                    move |db, visible| {
                        checkpoint.settle(db, None)?;
                        let current = Active::get(db, &active.turn_id)?;
                        let notice = preserve_native_failure_state(
                            db,
                            &current,
                            through,
                            visible,
                            (&paths, &writes),
                            revoked_without_effect,
                            cause,
                        )?;
                        let has_receipts = !emitted_tool_receipts_for_turn(
                            db,
                            &active.session_id,
                            &active.turn_id,
                        )?
                        .is_empty();
                        Ok((notice, has_receipts))
                    },
                )?;
                if notice.is_some() {
                    self.native_failure_notice = notice;
                }
                if unchanged
                    && (!bridge.registered.load(Ordering::Acquire)
                        || bridge.clean.load(Ordering::Acquire))
                    && !has_receipts
                    && no_output
                    && !emitted_text.get()
                    && !event_rx
                        .try_iter()
                        .any(|e| matches!(e, NativeBridgeEvent::Delta(_)))
                    && !bridge.effect_dispatched.load(Ordering::Acquire)
                    && !bridge.tools_confirmed.load(Ordering::Acquire)
                    && bridge.in_flight_receipts.lock().is_ok_and(|q| q.is_empty())
                    && !revoked_without_effect
                {
                    let fallback = self.native_failure_after(runtime, err, seq);
                    if fallback.is_ok() {
                        self.native_failure_notice = None;
                    }
                    return fallback;
                }
                return Err(err);
            }
            other => other?,
        };
        let settled = (|| -> Result<()> {
            let plan = plan.clone();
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
                        .map_err(|err| {
                            let redacted = self.redaction_blocked.replace(false);
                            map_agent_error(err, None, redacted)
                        })?;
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
                .map_err(|err| {
                    let redacted = self.redaction_blocked.replace(false);
                    map_agent_error(err, None, redacted)
                })?;
            Ok(())
        })();
        self.coalescer.close();
        self.lease.take();
        if let Err(err) = settled {
            if bridge.channel.is_revoked()
                || matches!(
                    err,
                    Error::Rpc(ErrorCode::AuthExpired | ErrorCode::SecretRedactionBlocked)
                )
            {
                self.control.block_partial(&self.token);
            }
            let settled_cause = diagnostics.then_some(
                if matches!(err, Error::Rpc(ErrorCode::SecretRedactionBlocked)) {
                    agent::live::AcpDiagnostic::HostStreamRedaction
                } else {
                    agent::live::AcpDiagnostic::HostSettled
                },
            );
            let paths = self.finish_turn_shadow_checkpoint_with_diff(true, "native_failure")?;
            let writes = bridge.write_paths.into_inner().unwrap_or_default();
            let active = self.lane.active.clone();
            let through = self.through;
            let visible = self.take_visible_output();
            let notice = self.write_failure(
                visible,
                Some(bridge.channel.revocation()),
                move |db, visible| {
                    let current = Active::get(db, &active.turn_id)?;
                    preserve_native_failure_state(
                        db,
                        &current,
                        through,
                        visible,
                        (&paths, &writes),
                        false,
                        settled_cause,
                    )
                },
            )?;
            self.native_failure_notice = notice.or_else(|| {
                settled_cause.map(|cause| FailureNotice {
                    message: String::new(),
                    cause: Some(cause),
                    protocol: None,
                })
            });
            return Err(err);
        }
        Ok(agent::Stop::Completed)
    }

    fn clear_unchanged_native_shadow(&mut self) -> bool {
        let Some(boundary) = &self.shadow_boundary else {
            return false;
        };
        let Ok(boundary) = boundary.lock() else {
            return false;
        };
        let id = self.lane.active.turn_id.as_str();
        if boundary.paused_for_human.is_some()
            || !boundary.pre.skipped_paths.is_empty()
            || !boundary.capture_post(id).is_ok_and(|post| {
                !post.changed
                    && post.skipped_paths.is_empty()
                    && post.tree_oid == boundary.pre.tree_oid
            })
        {
            return false;
        }
        let key = id.to_owned();
        let tree = boundary.pre.tree_oid.clone();
        let identity = boundary.root_identity.clone();
        let cleared = self.rt.store.db.write(move |db| {
            require(db.execute(
                "DELETE FROM wire_records WHERE kind=?1 AND id=?2
                 AND json_extract(body,'$.state')='Pending'
                 AND json_extract(body,'$.pre_tree_sha')=?3 AND json_extract(body,'$.root_identity')=?4
                 AND NOT EXISTS(SELECT 1 FROM wire_records WHERE kind='NativeMetadataReview'
                     AND json_extract(body,'$.turn')=?2)",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key, tree, identity],
            )? == 1)
        });
        if cleared.is_err() {
            return false;
        }
        self.shadow.set_host_managed(false);
        drop(boundary);
        self.services.approvals.shadow = None;
        self.shadow_boundary = None;
        true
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
        let entry = sessions::history_entry(db, session_id, raw)?;
        if matches!(entry.kind, TimelineEntryKind::WorkspaceChanged { .. }) {
            break;
        }
        match entry.kind {
            TimelineEntryKind::SystemNotice {
                code: None,
                message,
                ..
            } if context::speculative::wizard_notice_id(&message).is_some() => {
                skipped_triggering_user = true;
            }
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
    mut live: impl FnMut() -> bool,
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
                receipt_target: None,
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
        let meter = MeterWaitGuard::begin(&self.event_tx, Wait::Permission);
        let mut last_check = Instant::now();
        let mut recheck = Ok(());
        let approved = wait_live_approval(&rx, || {
            recheck = self.approvals.recheck(&id, &mut last_check);
            live() && recheck.is_ok()
        });
        drop(meter);
        drop(wait);
        if !live() || recheck.is_err() {
            self.guard.trigger();
            self.approvals.retire(&id)?;
            return Err(Error::Stale);
        }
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
        let revoked = self
            .channel
            .direct_revocation()
            .is_some_and(TurnCancel::is_cancelled);
        if revoked && self.parent.is_cancelled() {
            return Err(Error::Stale);
        }
        if !self.parent.is_cancelled()
            && self.channel.direct_home().is_some()
            && (revoked
                || matches!(
                    host::check_route_liveness(
                        &self.rt.providers,
                        &self.route,
                        &self.installation,
                        &self.channel,
                    ),
                    Err(Error::Rpc(ErrorCode::AuthExpired))
                ))
        {
            return Err(Error::Rpc(ErrorCode::AuthExpired));
        }
        if !self.parent.is_cancelled() && !self.channel.current() {
            return Err(Error::Timeout);
        }
        // Revoking pending text can itself make a concurrent drain stale.
        if let Some(err) = stream_err
            && !(matches!(err, Error::Stale)
                && self.driver_error.get() == Some(&agent::AgentError::AuthExpired))
        {
            return Err(err);
        }
        result.map_err(|err| {
            let cause = self.driver_error.get().copied().unwrap_or(err);
            let unresolved = self.unresolved_direct_effect.load(Ordering::Acquire);
            let confirmed = !self.registered.load(Ordering::Acquire)
                || self.group_confirmed.load(Ordering::Acquire);
            if !unresolved && confirmed && self.binding.protocol == NativeProtocol::CodexAppServer
                && matches!(cause, agent::AgentError::Incompatible)
                && matches!(self.binding.mode(), core::SessionPermissionMode::ControlledApproval
                    | core::SessionPermissionMode::WorkspaceAuto)
            {
                return Error::Public(ErrorCode::Unsupported,
                    "Cannot verify Codex workspace approvals. Use read-only mode or a supported engine.");
            }
            driver_failure(cause, unresolved, confirmed)
        })?;
        on_tick()?;
        require(self.clean.load(Ordering::Acquire) && !self.parent.is_cancelled())?;
        done.try_recv().map_err(|_| Error::Stale)
    }
}

#[test]
fn inv_v46_sec3_settled_eof_retains_driver_failure() {
    use agent::AgentError::*;
    for (cause, expected) in [
        (Unavailable, ErrorCode::BackendUnavailable),
        (TooLarge, ErrorCode::ContextOverflow),
        (Budget, ErrorCode::QuotaExhausted),
        (AuthExpired, ErrorCode::AuthExpired),
        (Timeout, ErrorCode::BackendUnavailable),
        (InvalidFrame, ErrorCode::InvalidFrame),
    ] {
        assert!(matches!(driver_failure(cause, false, true), Error::Rpc(code) if code == expected));
        assert!(matches!(
            driver_failure(cause, true, true),
            Error::OutcomeUnknown
        ));
        assert!(matches!(
            driver_failure(cause, false, false),
            Error::OutcomeUnknown
        ));
    }
    assert!(matches!(driver_failure(Stale, false, true), Error::Stale));
}

fn native_open_error(err: agent::AgentError) -> Error {
    match err {
        agent::AgentError::Timeout => Error::Timeout,
        _ => map_agent_error(err, None, false),
    }
}

fn driver_failure(cause: agent::AgentError, unresolved: bool, confirmed: bool) -> Error {
    use agent::AgentError::*;
    if unresolved || !confirmed {
        return Error::OutcomeUnknown;
    }
    match cause {
        UnsupportedAttachment => Error::Rpc(ErrorCode::Unsupported),
        TooLarge => Error::Rpc(ErrorCode::ContextOverflow),
        Budget => Error::Rpc(ErrorCode::QuotaExhausted),
        InvalidFrame => Error::Rpc(ErrorCode::InvalidFrame),
        Stale => Error::Stale,
        Conflict => Error::Rpc(ErrorCode::Conflict),
        UnknownWrite => Error::OutcomeUnknown,
        AuthExpired => Error::Rpc(ErrorCode::AuthExpired),
        Denied => Error::Rpc(ErrorCode::PolicyHardRefusal),
        _ => Error::Rpc(ErrorCode::BackendUnavailable),
    }
}

#[test]
fn inv_v415_sec1_02_native_open_preserves_failure_kind() {
    use agent::AgentError::*;
    assert!(matches!(native_open_error(Timeout), Error::Timeout));
    assert!(matches!(native_open_error(Stale), Error::Stale));
    assert!(matches!(
        native_open_error(Unavailable),
        Error::Rpc(ErrorCode::BackendUnavailable)
    ));
    assert!(matches!(
        native_open_error(UnknownWrite),
        Error::OutcomeUnknown
    ));
    assert_eq!(
        worker_error_code(&native_open_error(Denied)),
        ErrorCode::PolicyHardRefusal
    );
}
