use super::*;
use std::sync::atomic::Ordering;

pub(super) struct StagedImages {
    dir: tempfile::TempDir,
    digests: Vec<core::ContentDigest>,
}

impl Host {
    // Called by the synchronous worker before entering the agent's async runtime.
    pub(super) fn stage_images(&mut self) -> Result<()> {
        use std::{
            fs::{OpenOptions, Permissions},
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut images = self
            .lane
            .resources
            .items
            .iter()
            .filter_map(|item| match item {
                agent::Attachment::Image { bytes, .. } => Some(bytes),
                _ => None,
            })
            .peekable();
        if images.peek().is_none() {
            return Ok(());
        }
        require(!self.token.is_cancelled())?;
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let mut digests = Vec::new();
        for bytes in images {
            let chunks = bytes.chunks(MAX_MEDIA_CHUNK_BYTES as usize);
            let mut hash = core::Sha256::new();
            for part in chunks.clone() {
                require(!self.token.is_cancelled())?;
                hash.update(part);
            }
            let digest = hash.finalize();
            if !digests.contains(&digest) {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .custom_flags(nix::libc::O_NOFOLLOW)
                    .mode(0o400)
                    .open(dir.path().join(format!("{digest}.png")))?;
                for part in chunks {
                    require(!self.token.is_cancelled())?;
                    file.write_all(part)?;
                }
            }
            digests.push(digest);
        }
        self.images = Some(StagedImages { dir, digests });
        Ok(())
    }

    fn emit_mcp_receipt(&self, call_id: &str, tool_name: &str, target: &str, ok: bool) {
        let safe_target =
            core::strip_host_home_prefixes(&tools::sanitize_for_model(target, &self.secret));
        let receipt = ToolReceiptSummary {
            call_id: call_id.to_owned(),
            tool_name: tool_name.to_owned(),
            tier: ToolExecutionTier::ReadChip,
            status: if ok {
                ToolExecutionStatus::Committed
            } else {
                ToolExecutionStatus::Failed
            },
            summary: format!("{tool_name} {safe_target}"),
            digest: None,
            affected_target: Some(safe_target),
            payload: None,
        };
        let active = self.lane.active.clone();
        let _ = self
            .rt
            .store
            .db
            .write(move |db| active.publish_tool(db, receipt, None));
        self.rt.changes.notify();
    }

    fn execute_mcp_meta_tool(
        &mut self,
        call: agent::live::ToolCallIntent,
    ) -> Result<agent::live::ToolCallExecution> {
        use crate::mcp::exposure::{MCP_INVOKE_NAME, TOOL_SEARCH_NAME};
        const MAX_MCP_RESULT_BYTES: usize = 16_384;
        let sid = self.lane.active.session_id.as_str().to_owned();
        match call.name.as_str() {
            TOOL_SEARCH_NAME => {
                let Some(query) = call
                    .args
                    .get("query")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    self.emit_mcp_receipt(&call.call_id, TOOL_SEARCH_NAME, "", false);
                    return Ok(agent::live::ToolCallExecution {
                        content: "tool_search requires a non-empty string 'query'".into(),
                        is_error: true,
                    });
                };
                let limit = call
                    .args
                    .get("limit")
                    .and_then(serde_json::Value::as_u64)
                    .map(|n| (n as usize).clamp(1, 5));
                match self.rt.store.mcp_session_search(&sid, query, limit) {
                    Ok(raw) => {
                        let safe = sanitize_search_json(&raw, &self.secret);
                        self.emit_mcp_receipt(&call.call_id, TOOL_SEARCH_NAME, query, true);
                        Ok(agent::live::ToolCallExecution {
                            content: safe,
                            is_error: false,
                        })
                    }
                    Err(_) => {
                        self.emit_mcp_receipt(&call.call_id, TOOL_SEARCH_NAME, query, false);
                        Ok(agent::live::ToolCallExecution {
                            content: "tool_search unavailable for this session".into(),
                            is_error: true,
                        })
                    }
                }
            }
            MCP_INVOKE_NAME => {
                let (Some(server_id), Some(tool_name), Some(arguments)) = (
                    call.args
                        .get("server_id")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty()),
                    call.args
                        .get("tool_name")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty()),
                    call.args.get("arguments").filter(|v| v.is_object()),
                ) else {
                    self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, "", false);
                    return Ok(agent::live::ToolCallExecution {
                        content: "mcp_invoke requires string server_id, string tool_name, and object arguments".into(),
                        is_error: true,
                    });
                };
                let target = format!("{server_id}/{tool_name}");
                let session_id = self.lane.active.session_id.clone();
                let bot_id = self.lane.active.summary.bot_id.clone();
                let (session, bot, global_tier, scope_id, generation) =
                    self.rt.store.db.call(move |db| {
                        let session = SessionSummary::get(db, &session_id)?;
                        let bot = Bot::get(db, &bot_id)?;
                        let global_tier = settings::load(db)?.default_autonomy_tier;
                        let scope_id = session.workspace.scope_id().cloned();
                        let generation = scope_id
                            .as_ref()
                            .map(|id| workspace::generation(db, id))
                            .transpose()?;
                        Ok((session, bot, global_tier, scope_id, generation))
                    })?;
                let ovr = bot_capability_overrides(&bot);
                let (auth, handle) = match self
                    .rt
                    .store
                    .mcp_session_authorize_invoke(&sid, server_id, tool_name, arguments, &ovr)
                {
                    Ok(pair) => pair,
                    Err(Error::Denied) => {
                        self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                        return Ok(agent::live::ToolCallExecution {
                            content: format!(
                                "mcp_invoke denied: '{target}' is not anchored via tool_search or not enabled"
                            ),
                            is_error: true,
                        });
                    }
                    Err(Error::Invalid) => {
                        self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                        return Ok(agent::live::ToolCallExecution {
                            content: format!("mcp_invoke invalid arguments for '{target}'"),
                            is_error: true,
                        });
                    }
                    Err(err) => return Err(err),
                };
                let min_autonomy = auth.minimum_autonomy;
                let risk = match min_autonomy {
                    AutonomyTier::L0 => hex_core::ToolRiskClass::ReadOnlyProbe,
                    AutonomyTier::L1 => hex_core::ToolRiskClass::WorkspaceWrite,
                    AutonomyTier::L2 => hex_core::ToolRiskClass::ExternalSideEffect,
                    AutonomyTier::L3 => hex_core::ToolRiskClass::DestructiveMutation,
                };
                let requested = match session.permission_mode {
                    SessionPermissionMode::ReadOnlyPlan => {
                        hex_core::SessionPermissionMode::ReadOnlyPlan
                    }
                    SessionPermissionMode::ControlledApproval => {
                        hex_core::SessionPermissionMode::ControlledApproval
                    }
                    SessionPermissionMode::WorkspaceAuto => {
                        hex_core::SessionPermissionMode::WorkspaceAuto
                    }
                    SessionPermissionMode::FullAutonomy => {
                        hex_core::SessionPermissionMode::FullAutonomy
                    }
                };
                let core_mode =
                    hex_core::SessionPermissionPolicy::new(approval::level(global_tier), None)
                        .effective_mode(requested);
                let (effective_tier, effective_mode) = match core_mode {
                    hex_core::SessionPermissionMode::ReadOnlyPlan => {
                        (AutonomyTier::L0, SessionPermissionMode::ReadOnlyPlan)
                    }
                    hex_core::SessionPermissionMode::ControlledApproval => {
                        (AutonomyTier::L1, SessionPermissionMode::ControlledApproval)
                    }
                    hex_core::SessionPermissionMode::WorkspaceAuto => {
                        (AutonomyTier::L2, SessionPermissionMode::WorkspaceAuto)
                    }
                    hex_core::SessionPermissionMode::FullAutonomy => {
                        (AutonomyTier::L3, SessionPermissionMode::FullAutonomy)
                    }
                };
                let verdict = core_mode.evaluate_tool_risk(risk, false);
                let bot_readonly_denied = bot.tool_permissions == ToolPermissionProfile::ReadOnly
                    && min_autonomy != AutonomyTier::L0;
                let g_input = guardian::GuardianInput {
                    session_id: &self.lane.active.session_id,
                    turn_id: &self.lane.active.turn_id,
                    tool_call_id: &call.call_id,
                    mode: guardian::to_guardian_mode(effective_mode),
                    tool_name: MCP_INVOKE_NAME,
                    command_or_target: &target,
                    workspace_bound_ok: true,
                    requires_host_receipt: verdict
                        == hex_core::ToolPermissionVerdict::RequireHumanApproval,
                    secret: &self.secret,
                    parent_cancel: &self.token,
                };
                if bot_readonly_denied
                    || verdict == hex_core::ToolPermissionVerdict::DenyReadOnlyPlan
                {
                    let _ = guardian::record_deterministic(
                        &self.rt.store,
                        &g_input,
                        GuardianVerdictKind::DenyPolicy,
                        "mcp_invoke forbidden in ReadOnlyPlan or read-only bot profile",
                    );
                    self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                    return Ok(agent::live::ToolCallExecution {
                        content: format!(
                            "Denied by read-only autonomy policy (L0): '{target}' requires {min_autonomy:?}"
                        ),
                        is_error: true,
                    });
                }
                match verdict {
                    hex_core::ToolPermissionVerdict::AutoAllow => {}
                    hex_core::ToolPermissionVerdict::RequireScopedApproval
                    | hex_core::ToolPermissionVerdict::RequireHumanApproval => {
                        let requires_host_approval_receipt =
                            verdict == hex_core::ToolPermissionVerdict::RequireHumanApproval;
                        let annotation = guardian::record_deterministic(
                            &self.rt.store,
                            &g_input,
                            GuardianVerdictKind::EscalateNeedsYou,
                            if requires_host_approval_receipt {
                                "mcp tool requires human host approval"
                            } else {
                                "mcp tool requires scoped approval"
                            },
                        );
                        let (approval_id, approval_rx) = self.services.approvals.register(
                            &self.rt,
                            tools::approval_broker::ApprovalRequestSpec {
                                active: &self.lane.active,
                                scope_id: scope_id.as_ref(),
                                generation: generation.as_deref(),
                                call_id: &call.call_id,
                                tool_name: MCP_INVOKE_NAME,
                                target: &target,
                                tier: effective_tier,
                                requires_host_approval_receipt,
                                high_severity: requires_host_approval_receipt,
                                guardian: Some(annotation),
                                mcp_min_autonomy: Some(min_autonomy),
                            },
                        )?;
                        let decision = tools::wait_for_approval(
                            &approval_rx,
                            &self.token,
                            &self.services.approvals,
                            &approval_id,
                        )?;
                        if decision == ToolApprovalResolution::Rejected {
                            return Ok(agent::live::ToolCallExecution {
                                content: "User denied tool execution".into(),
                                is_error: true,
                            });
                        }
                    }
                    hex_core::ToolPermissionVerdict::DenyReadOnlyPlan => {
                        return Err(Error::Denied);
                    }
                }
                if self.token.is_cancelled() {
                    return Err(Error::Stale);
                }
                if !handle.is_enabled() {
                    self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                    return Ok(agent::live::ToolCallExecution {
                        content: format!("mcp_invoke denied: '{target}' was disabled"),
                        is_error: true,
                    });
                }
                match handle.client.call(tool_name, arguments.clone()) {
                    Ok(val) => {
                        let raw = serde_json::to_string(&val).map_err(|_| Error::Invalid)?;
                        let safe = core::strip_host_home_prefixes(&tools::sanitize_for_model(
                            &raw,
                            &self.secret,
                        ));
                        let bounded = if safe.len() <= MAX_MCP_RESULT_BYTES {
                            safe
                        } else {
                            safe[..safe.floor_char_boundary(MAX_MCP_RESULT_BYTES)].to_owned()
                        };
                        self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, true);
                        Ok(agent::live::ToolCallExecution {
                            content: bounded,
                            is_error: false,
                        })
                    }
                    Err(err) => {
                        let msg = match err {
                            Error::Timeout => "mcp_invoke timed out",
                            Error::Denied => "mcp_invoke denied by MCP server policy",
                            Error::Invalid => "mcp_invoke rejected invalid payload",
                            _ => "mcp_invoke execution failed",
                        };
                        self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                        Ok(agent::live::ToolCallExecution {
                            content: msg.into(),
                            is_error: true,
                        })
                    }
                }
            }
            _ => Err(Error::Invalid),
        }
    }
}

fn sanitize_search_json(raw: &str, secret: &[u8]) -> String {
    let Ok(mut items) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return core::strip_host_home_prefixes(&tools::sanitize_for_model(raw, secret));
    };
    for item in &mut items {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        if let Some(sid) = obj.get("server_id").and_then(serde_json::Value::as_str) {
            let safe_sid = crate::mcp::model_safe_server_id(sid);
            obj.insert("server_id".into(), serde_json::Value::String(safe_sid));
        }
        if let Some(sha) = obj.get("schema_sha256").and_then(serde_json::Value::as_str) {
            let short: String = sha.chars().take(16).collect();
            obj.insert("schema_sha256".into(), serde_json::Value::String(short));
        }
        if let Some(desc) = obj.get("description").and_then(serde_json::Value::as_str) {
            let clean = core::strip_host_home_prefixes(&tools::sanitize_for_model(desc, secret));
            obj.insert("description".into(), serde_json::Value::String(clean));
        }
        if let Some(schema) = obj.get("input_schema")
            && let Ok(s) = serde_json::to_string(schema)
        {
            let clean = core::strip_host_home_prefixes(&tools::sanitize_for_model(&s, secret));
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&clean) {
                obj.insert("input_schema".into(), parsed);
            } else {
                obj.insert("input_schema".into(), serde_json::Value::String(clean));
            }
        }
    }
    let out = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
    if !secret.is_empty() && out.as_bytes().windows(secret.len()).any(|w| w == secret) {
        return "[]".into();
    }
    out
}

fn bot_capability_overrides(
    bot: &Bot,
) -> std::collections::BTreeMap<core::CapabilityTarget, core::CapabilityOverride> {
    use hex_core::{CapabilityOverride as Mode, CapabilityTarget as Target};
    let mut map = std::collections::BTreeMap::new();
    for item in &bot.capability_overrides {
        let target = match &item.target {
            CapabilityOverrideTarget::Skill { skill_name } => Target::Skill {
                name: skill_name.clone(),
            },
            CapabilityOverrideTarget::Connector { connector_id } => Target::Connector {
                connector_id: connector_id.to_string(),
            },
            CapabilityOverrideTarget::McpServer { server_id } => Target::McpServer {
                server_name: server_id.to_string(),
            },
            CapabilityOverrideTarget::McpTool {
                server_id,
                tool_name,
            } => Target::McpTool {
                server_name: server_id.to_string(),
                tool_name: tool_name.clone(),
            },
        };
        let mode = match item.mode {
            CapabilityOverrideMode::Inherit => Mode::Inherit,
            CapabilityOverrideMode::ForceDisable => Mode::ForceDisable,
            CapabilityOverrideMode::ForceEnable => Mode::ForceEnable,
        };
        map.insert(target, mode);
    }
    map
}

impl agent::ResourcePort for Host {
    fn attachments(
        &mut self,
        f: &agent::TurnDispatch,
        model: &str,
    ) -> agent::Result<agent::AuthorizedAttachments> {
        use agent::Attachment;
        let t = &self.lane.active.summary;
        if self.bound.as_ref() != Some(f)
            || !self.current(f)
            || model != t.model_id
            || self.dispatched
        {
            return Err(Denied);
        }
        let mut out = agent::AuthorizedAttachments::default();
        let resources = &self.lane.resources;
        resources
            .check(&self.rt.providers, &t.backend_id)
            .map_err(|_| agent::AgentError::UnsupportedAttachment)?;
        let mut staged = self.images.as_ref().into_iter().flat_map(|images| {
            images
                .digests
                .iter()
                .map(move |digest| (images.dir.path(), *digest))
        });
        for item in &resources.items {
            out.items.push(match item {
                Attachment::Image { mime, bytes } => {
                    out.vision_model = Some(model.into());
                    if self.cwd.is_some() {
                        let (dir, digest) = staged.next().ok_or(Denied)?;
                        Attachment::StagedImage {
                            directory: dir.into(),
                            digest,
                            mime: mime.clone(),
                            byte_len: bytes.len(),
                        }
                    } else {
                        Attachment::Image {
                            mime: mime.clone(),
                            bytes: bytes.clone(),
                        }
                    }
                }
                Attachment::Text(s) => Attachment::Text(s.clone()),
                Attachment::Folder { entries, truncated } => Attachment::Folder {
                    entries: entries.clone(),
                    truncated: *truncated,
                },
                Attachment::StagedImage { .. } => return Err(Denied),
            });
        }
        Ok(out)
    }
    fn read(&mut self, _: &agent::TurnDispatch, _: agent::ScopedRead) -> agent::Result<String> {
        Err(Denied)
    }
}
impl AgentHostPort for Host {
    fn verifier(&self) -> &core::PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &core::SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> LogicalTime {
        self.lane.clock()
    }
    fn workspace(&self, r: &agent::RunRef) -> agent::Result<String> {
        if self.run != r.run_id() || self.token.is_cancelled() {
            return Err(Denied);
        }
        self.cwd
            .as_ref()
            .ok_or(Denied)?
            .path()
            .map(String::from)
            .map_err(|_| Denied)
    }
    fn current(&self, f: &agent::TurnDispatch) -> bool {
        let backend = &self.lane.active.summary.backend_id;
        !self.token.is_cancelled()
            && self.bound.as_ref().is_none_or(|x| x == f)
            && f.token.epoch == self.lane.state.epoch()
            && f.token.turn_id == self.lane.state.turn_id()
            && (!self.dispatched
                || (self.lease.as_ref().is_none_or(admission::Lease::admit)
                    && self.rt.providers.observe(LoopbackStage::Admitted).is_ok()
                    && !self.token.is_cancelled()
                    && self.rt.providers.valid_now(backend).is_ok()
                    && self
                        .lane
                        .resources
                        .check(&self.rt.providers, backend)
                        .is_ok()))
    }
    fn claim_start(&mut self, s: &agent::OpenSpec) -> agent::Result<()> {
        if self.bound.is_some()
            || s.run.run_id() != self.run
            || !self.current(&s.fence)
            || self.request_id != s.fence.request
            || s.fence.attempt.to_string() != self.lane.attempt
        {
            return Err(Denied);
        }
        let lane = self.lane.clone();
        let run = self.run.to_string();
        let grant = self.grant().map_err(|_| Denied)?;
        let providers = self.rt.providers.clone();
        let cancel = self.token.clone();
        self.lease = self
            .rt
            .store
            .db
            .write(move |db| {
                grant.advance(db, &lane, "reserved", "claimed")?;
                let lease = providers.register(db, &lane, grant.request.clone(), cancel)?;
                if lane.draft.is_some() || lane.utility.is_some() {
                    return Ok(lease);
                }
                require(
                    db.execute(
                        "UPDATE live_starts SET claimed=1 WHERE run=? AND attempt=? AND claimed=0",
                        [&run, &lane.attempt],
                    )? == 1,
                )?;
                require(
                    db.execute(
                        "UPDATE resume_checkpoints SET state='completed' WHERE state='queued'
                AND command=(SELECT command FROM live_starts WHERE run=?)",
                        [run],
                    )? == 1,
                )?;
                Ok(lease)
            })
            .map_err(|_| Denied)?;
        self.bound = Some(s.fence.clone());
        Ok(())
    }
    fn send(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
        c: Option<&core::SecretHandle>,
        io: agent::Outbound,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f)
            || r.run_id() != self.run
            || c.is_some() != matches!(io, agent::Outbound::Http(_))
            || !self.current(f)
            || self.queue.len() >= 8
        {
            return Err(Denied);
        }
        // Explicit host evidence is revocable between claim and dispatch, and
        // again between ACP messages. Pair each sample with one queued frame.
        if let Some(cwd) = &mut self.cwd {
            let route = self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id)
                .ok_or(Denied)?;
            if route.explicit_native() {
                let sample = route.session_sample().map_err(|_| Denied)?;
                cwd.samples.push_back((route, sample.observed));
            }
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: agent::Event) -> agent::Result<()> {
        Err(Denied)
    }
}
impl Host {
    // A3 has one outbound and binds its transport immediately before
    // dequeue. Commit its durable grant and spend as part of binding.
    // HTTP, legacy CLI and ACP follow-ups still commit at submission.
    fn commit_submission(
        &mut self,
        route: std::sync::Arc<providers::Route>,
        plan: Option<std::sync::Arc<native::NativePlan>>,
    ) -> agent::Result<()> {
        let lane = self.lane.clone();
        let grant = self.grant().map_err(|_| Denied)?;
        let cancel = self.token.clone();
        self.rt
            .providers
            .observe(LoopbackStage::Claimed)
            .map_err(|_| Denied)?;
        let phase = if self.dispatched {
            "dispatched"
        } else {
            "claimed"
        };
        let ledger = self.rt.ledger.clone();
        let pool = route.pool.parse().map_err(|_| Denied)?;
        let providers = self.rt.providers.clone();
        // This is the final durable check before submission. No network work
        // occurs on the SQLite writer, and no grant survives a lost CAS.
        let outcome = self
            .rt
            .store
            .db
            .write(move |db| {
                require(!cancel.is_cancelled())?;
                if let Some(plan) = plan {
                    require(
                        std::sync::Arc::ptr_eq(&plan.route, &route)
                            && plan.request == grant.request,
                    )?;
                    plan.check(db, &lane)?;
                }
                require(!db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_turns WHERE session=? AND pending=1)",
                    [lane.active.session_id.as_str()],
                    |r| r.get::<_, bool>(0),
                )?)?;
                // Recompute expiry after any wait for the main writer.
                // This reads only memory and never calls the telemetry actor.
                let quota = ledger.fresh_subscription(pool)?;
                require(!quota.as_ref().is_some_and(|v| v.hard_skip))?;
                if phase == "dispatched" {
                    grant.advance(db, &lane, phase, "dispatched")?;
                    require(!cancel.is_cancelled())?;
                    return Ok(Ok(None));
                }
                let t = &lane.active.summary;
                let (cost, price) = route.charge(
                    &providers,
                    route.native().is_some() && quota.is_some(),
                    context::input_budget(db, &t.backend_id, &t.model_id)?,
                    context::reserve(db, &t.backend_id, &t.model_id)?,
                )?;
                let visible = lane.utility.is_none() && lane.draft.is_none();
                match spend::reserve(db, &grant.request, cost) {
                    Err(Error::Rpc(ErrorCode::QuotaExhausted)) => {
                        if visible {
                            spend::halt(
                                db,
                                &lane.active,
                                "The spend limit or an unknown price stopped this request.",
                            )?;
                        }
                        return Ok(Err(()));
                    }
                    Err(e) => return Err(e),
                    Ok(true) if visible => {
                        spend::notice(db, &lane.active, "Approaching the daily spend limit.")?
                    }
                    _ => {}
                }
                grant.advance(db, &lane, phase, "dispatched")?;
                require(!cancel.is_cancelled())?;
                Ok(Ok(price))
            })
            .map_err(|_| Denied)?;
        self.rt.changes.notify();
        let price = outcome.map_err(|()| {
            self.lane.halted = true;
            Denied
        })?;
        if !self.dispatched {
            self.price = price;
        }
        Ok(())
    }

    pub(super) fn bind_dispatch(
        &mut self,
        fence: &agent::TurnDispatch,
    ) -> agent::Result<Transport> {
        if self.bound.as_ref() != Some(fence) || !self.current(fence) {
            return Err(Denied);
        }
        let lane = self.lane.clone();
        let grant = self.grant().map_err(|_| Denied)?;
        self.rt
            .store
            .db
            .write(move |db| grant.advance(db, &lane, "claimed", "claimed"))
            .map_err(|_| Denied)?;
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Denied)?;
        let quota = self
            .rt
            .ledger
            .fresh_subscription(route.pool.parse().map_err(|_| Denied)?)
            .map_err(|_| Denied)?;
        if quota.is_some_and(|v| v.hard_skip) {
            return Err(Denied);
        }
        let transport = self
            .rt
            .providers
            .bind_model(
                &self.lane.active.summary.backend_id,
                Some(self.lane.active.summary.model_id.as_str()),
                &mut self.secret,
                self.lane.effort(fence.slot),
            )
            .map_err(|err| match err {
                Error::Rpc(ErrorCode::BackendUnavailable) => agent::AgentError::Unavailable,
                _ => Denied,
            })?;
        if let Some(plan) = self
            .cwd
            .as_ref()
            .map(NativeDirectory::recheck)
            .transpose()
            .map_err(|_| Denied)?
            .flatten()
            .filter(|p| p.channel.is_some())
        {
            if self.dispatched
                || self.queue.len() != 1
                || !matches!(transport, Transport::Native(_))
                || !std::sync::Arc::ptr_eq(&plan.route, &route)
                || !self.current(fence)
            {
                return Err(Denied);
            }
            route.readiness().map_err(|_| Denied)?;
            let start = Instant::now();
            self.commit_submission(route, Some(plan.clone()))?;
            crate::platform::probe::record_admission(start.elapsed());
            self.dispatched = true;
            plan.admitted.store(true, Ordering::Release);
        }
        Ok(transport)
    }
}

impl LiveHost for Host {
    fn bind(&mut self, s: &agent::OpenSpec) -> agent::Result<Transport> {
        if s.run.run_id() != self.run {
            return Err(Denied);
        }
        self.bind_dispatch(&s.fence)
    }
    fn take(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
    ) -> agent::Result<Option<agent::Outbound>> {
        let _timer = self
            .cwd
            .as_ref()
            .map(|_| crate::platform::probe::DispatchTimer::start());
        if self.bound.as_ref() != Some(f) || r.run_id() != self.run || !self.current(f) {
            return Err(Denied);
        }
        if !self.queue.is_empty() {
            let route = self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id)
                .ok_or(Denied)?;
            if route.explicit_native() {
                let (sampled, at) = self
                    .cwd
                    .as_mut()
                    .and_then(|cwd| cwd.samples.pop_front())
                    .ok_or(Denied)?;
                if !std::sync::Arc::ptr_eq(&sampled, &route)
                    || at.elapsed() >= crate::platform::probe::CACHE_TTL
                {
                    return Err(Denied);
                }
            } else {
                route.readiness().map_err(|_| Denied)?;
            }
            // Reject drift before charging and on each ACP follow-up. The agent
            // checks workspace once more immediately before spawning.
            let plan = self
                .cwd
                .as_ref()
                .map(NativeDirectory::recheck)
                .transpose()
                .map_err(|_| Denied)?
                .flatten();
            if let Some(plan) = plan.as_ref().filter(|p| p.channel.is_some()) {
                // This permit belongs only to the just-bound A3 request.
                // Recheck the live fence, lease, workspace and installation.
                if !plan.admitted.swap(false, Ordering::AcqRel)
                    || !self.dispatched
                    || plan.request != self.request_id.to_string()
                    || !std::sync::Arc::ptr_eq(&plan.route, &route)
                    || !plan.channel.as_ref().is_some_and(|v| v.current())
                    || !route
                        .live_probe()
                        .is_some_and(|v| v.installation.current_identity())
                {
                    return Err(Denied);
                }
            } else {
                self.commit_submission(route, plan)?;
            }
            // Admission belongs to the transport after dequeue, so cancellation can still fence queued work.
            let current = self.current(f);
            self.dispatched = true;
            if !current {
                return Err(Denied);
            }
            if self.cwd.is_none() {
                self.control
                    .steer()
                    .set_phase(core::TurnSteerPhase::StreamingOrToolLoop);
            }
            self.rt
                .providers
                .observe(LoopbackStage::Dequeued)
                .map_err(|_| Denied)?;
        }
        Ok(self.queue.pop_front())
    }
    fn max_tool_steps(&self) -> u16 {
        self.rt
            .store
            .db
            .call(|db| Ok(settings::load(db)?.spend_guardrails.max_tool_steps_per_turn))
            .unwrap_or(32)
            .clamp(1, 200)
    }
    fn next_tool_round_request(
        &mut self,
        f: &agent::TurnDispatch,
    ) -> agent::Result<core::RequestId> {
        if self.bound.as_ref() != Some(f) || !self.current(f) || self.cwd.is_some() {
            return Err(Denied);
        }
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Denied)?;
        route.readiness().map_err(|_| Denied)?;
        let prev_grant = self.grant().map_err(|_| Denied)?;
        let prev_actual = self.actual;
        let prev_request = self.request_id;
        let prev_run = self.run;
        let next_request = core::RequestId::from_uuid(uid());
        let next_run = uid();
        self.request_id = next_request;
        self.run = next_run;
        let next_grant = match self.grant() {
            Ok(g) => g,
            Err(_) => {
                self.request_id = prev_request;
                self.run = prev_run;
                return Err(Denied);
            }
        };
        let lane = self.lane.clone();
        let cancel = self.token.clone();
        let providers = self.rt.providers.clone();
        let ledger = self.rt.ledger.clone();
        let pool = route.pool.parse().map_err(|_| Denied)?;
        let db_res = self.rt.store.db.write(move |db| {
            require(!cancel.is_cancelled())?;
            let quota = ledger.fresh_subscription(pool)?;
            require(!quota.as_ref().is_some_and(|v| v.hard_skip))?;
            // Settle previous round's grant & spend cleanly.
            prev_grant.advance(db, &lane, "dispatched", "completed")?;
            spend::settle(db, &prev_grant.request, prev_actual)?;
            // Reserve next round's distinct live_grants row & spend entry.
            let t = &lane.active.summary;
            let (cost, price) = route.charge(
                &providers,
                false,
                context::input_budget(db, &t.backend_id, &t.model_id)?,
                context::reserve(db, &t.backend_id, &t.model_id)?,
            )?;
            let visible = lane.utility.is_none() && lane.draft.is_none();
            match spend::reserve(db, &next_grant.request, cost) {
                Err(Error::Rpc(ErrorCode::QuotaExhausted)) => {
                    if visible {
                        spend::halt(
                            db,
                            &lane.active,
                            "The spend limit or an unknown price stopped this request.",
                        )?;
                    }
                    return Ok(Err(()));
                }
                Err(e) => return Err(e),
                Ok(true) if visible => {
                    spend::notice(db, &lane.active, "Approaching the daily spend limit.")?
                }
                _ => {}
            }
            next_grant.reserve(db, &lane)?;
            next_grant.advance(db, &lane, "reserved", "dispatched")?;
            require(!cancel.is_cancelled())?;
            Ok(Ok(price))
        });
        let outcome = match db_res {
            Ok(o) => o,
            Err(_) => {
                self.request_id = prev_request;
                self.run = prev_run;
                return Err(Denied);
            }
        };
        self.rt.changes.notify();
        let price = match outcome {
            Ok(p) => p,
            Err(()) => {
                self.request_id = prev_request;
                self.run = prev_run;
                self.lane.halted = true;
                return Err(Denied);
            }
        };
        self.price = price;
        self.actual = None;
        self.round_index = self.round_index.saturating_add(1);
        self.bound = Some(agent::TurnDispatch {
            request: next_request,
            ..f.clone()
        });
        Ok(next_request)
    }
    fn execute_tool(
        &mut self,
        f: &agent::TurnDispatch,
        call: agent::live::ToolCallIntent,
    ) -> agent::Result<agent::live::ToolCallExecution> {
        if self.bound.as_ref() != Some(f) || !self.current(f) {
            return Err(Denied);
        }
        let is_mcp_meta = crate::mcp::exposure::is_mcp_meta_tool(&call.name);
        if !tools::is_coding_tool(&call.name) && !is_mcp_meta {
            // Preserve legacy single-round behavior for `ask_user`, `request_approval`, and `count`.
            return Err(agent::AgentError::Incompatible);
        }
        if self.lane.draft.is_some() || self.lane.utility.is_some() {
            return Err(Denied);
        }
        if is_mcp_meta && !self.mcp_lazy {
            return Err(Denied);
        }
        if !is_mcp_meta && self.work_root.is_none() {
            return Err(Denied);
        }
        let mut lane = self.lane.clone();
        let allowed = self
            .rt
            .store
            .db
            .write(move |db| {
                let ok = lane.step_allowed(db)?;
                Ok((ok, lane))
            })
            .map_err(|_| Denied)?;
        self.lane = allowed.1;
        if !allowed.0 {
            self.token.cancel();
            return Err(Denied);
        }
        if is_mcp_meta {
            return self.execute_mcp_meta_tool(call).map_err(|e| match e {
                Error::Stale => agent::AgentError::Stale,
                _ => Denied,
            });
        }
        let Some(work_root) = self.work_root.as_ref() else {
            return Err(Denied);
        };
        let ctx = tools::ToolExecCtx {
            rt: &self.rt,
            active: &self.lane.active,
            root: work_root,
            secret: &self.secret,
            cancel: &self.token,
            shadow: &self.shadow,
            diagnostics: &self.services.diagnostics,
        };
        tools::dispatch_coding_tool(ctx, &self.services.approvals, call).map_err(|e| match e {
            Error::Stale => agent::AgentError::Stale,
            _ => Denied,
        })
    }
    fn poll_steer(
        &mut self,
        f: &agent::TurnDispatch,
    ) -> agent::Result<Option<agent::live::SteerPayload>> {
        if self.bound.as_ref() != Some(f)
            || !self.current(f)
            || self.control.manual_pending()
            || self.lane.active.summary.state == TurnState::PausedUnknownSideEffect
        {
            return Ok(None);
        }
        Ok(self.control.steer().pop_next())
    }
    fn confirm_steer_injected(
        &mut self,
        f: &agent::TurnDispatch,
        steer_id: &str,
    ) -> agent::Result<()> {
        self.resolve_steer(f, steer_id, agent::live::SteerDisposition::Injected)
    }
    fn report_steer_capability(
        &mut self,
        f: &agent::TurnDispatch,
        capability: core::SteerCapability,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f) {
            return Err(Denied);
        }
        let steer = self.control.steer();
        steer.set_capability(capability);
        steer.set_phase(core::TurnSteerPhase::StreamingOrToolLoop);
        self.services
            .acp_capabilities
            .record(&self.lane.active.summary.backend_id, capability);
        self.rt.changes.notify();
        Ok(())
    }
    fn resolve_steer(
        &mut self,
        f: &agent::TurnDispatch,
        steer_id: &str,
        disposition: agent::live::SteerDisposition,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f) && !self.token.is_cancelled() {
            return Ok(());
        }
        let wire_disp = steer::to_wire_disposition(disposition);
        let preview = self
            .control
            .steer()
            .settle(steer_id, wire_disp)
            .map(|p| steer::format_steer_preview(&p, &self.secret))
            .unwrap_or_default();
        steer::emit_steer_event(
            &self.rt.store,
            &self.rt.changes,
            &self.lane.active.session_id,
            &self.lane.active.turn_id,
            wire_disp,
            preview,
        );
        Ok(())
    }
    fn observe_rate_limit_headers(
        &mut self,
        f: &agent::TurnDispatch,
        headers: &[(String, String)],
    ) {
        if self.bound.as_ref() == Some(f) && !headers.is_empty() {
            self.ingest_rate_limit_headers(headers);
        }
    }
}
impl agent::RuntimeHost for Host {
    fn accepts_rich_tools(&self) -> bool {
        true
    }
    fn timestamp(&self) -> core::TimestampMs {
        core::TimestampMs::new(now().map_or(0, |n| n.get()))
    }
    fn commit(
        &mut self,
        state: &core::SwitchoverState,
        effects: &[Effect],
        event: Option<&agent::Event>,
    ) -> agent::Result<()> {
        self.project(state, effects, event).map_err(|_| Denied)
    }
}
