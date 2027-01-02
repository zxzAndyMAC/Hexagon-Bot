use super::*;
use std::sync::{Arc, atomic::Ordering};

use hex_telemetry::timing::{Phase, Wait};

struct MeterWaitGuard<'a> {
    host: &'a mut Host,
    wait: Wait,
}

impl<'a> MeterWaitGuard<'a> {
    fn begin(host: &'a mut Host, wait: Wait) -> Self {
        host.meter
            .record(host.lane.clock().as_u64(), Phase::Begin(wait));
        Self { host, wait }
    }
}

impl Drop for MeterWaitGuard<'_> {
    fn drop(&mut self) {
        self.host
            .meter
            .record(self.host.lane.clock().as_u64(), Phase::End(self.wait));
    }
}

pub(super) fn tool_wait(id: &str) -> Wait {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    id.hash(&mut hash);
    Wait::BlockingTool(hash.finish())
}

fn check_plan_route_match(plan: &native::NativePlan, route: &Arc<providers::Route>) -> bool {
    if plan
        .channel
        .as_ref()
        .is_some_and(|c| c.direct_home().is_some())
    {
        std::sync::Arc::ptr_eq(&plan.route, route) || plan.route.same_pinned_direct_route(route)
    } else {
        std::sync::Arc::ptr_eq(&plan.route, route)
    }
}

pub(super) struct StagedImages {
    pub(super) dir: tempfile::TempDir,
    digests: Vec<core::ContentDigest>,
}

impl Drop for StagedImages {
    fn drop(&mut self) {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if let Ok(file) = std::fs::File::options()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY)
            .open(self.dir.path())
        {
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o700));
        }
    }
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
                agent::Attachment::Image { bytes, mime } => Some((bytes, mime)),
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
        for (bytes, mime) in images {
            let ext = match mime.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                _ => return Err(Error::Invalid),
            };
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
                    .open(dir.path().join(format!("{digest}.{ext}")))?;
                for part in chunks {
                    require(!self.token.is_cancelled())?;
                    file.write_all(part)?;
                }
            }
            digests.push(digest);
        }
        std::fs::set_permissions(dir.path(), Permissions::from_mode(0o500))?;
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
        tools::record_emitted_receipt(&self.emitted_tool_receipts, receipt.clone());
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
        mut call: agent::live::ToolCallIntent,
        hook_review: bool,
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
                let arguments = call
                    .args
                    .as_object_mut()
                    .and_then(|v| v.remove("arguments"));
                let (Some(server_id), Some(tool_name), Some(arguments)) = (
                    call.args
                        .get("server_id")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty()),
                    call.args
                        .get("tool_name")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty()),
                    arguments.filter(serde_json::Value::is_object),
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
                let (bot, core_mode, scope_id, generation) = self.rt.store.db.call(move |db| {
                    let session = SessionSummary::get(db, &session_id)?;
                    let bot = Bot::get(db, &bot_id)?;
                    let core_mode = approval::effective_session_permission(db, &session_id)?;
                    let scope_id = session.workspace.scope_id().cloned();
                    let generation = scope_id
                        .as_ref()
                        .map(|id| workspace::generation(db, id))
                        .transpose()?;
                    Ok((bot, core_mode, scope_id, generation))
                })?;
                let ovr = bot_capability_overrides(&bot);
                let (auth, handle) = match self
                    .rt
                    .store
                    .mcp_session_authorize_invoke(&sid, server_id, tool_name, &arguments, &ovr)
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
                let effective_mode = approval::from_core_mode(core_mode);
                let effective_tier = match core_mode {
                    hex_core::SessionPermissionMode::ReadOnlyPlan => AutonomyTier::L0,
                    hex_core::SessionPermissionMode::ControlledApproval => AutonomyTier::L1,
                    hex_core::SessionPermissionMode::WorkspaceAuto => AutonomyTier::L2,
                    hex_core::SessionPermissionMode::FullAutonomy => AutonomyTier::L3,
                };
                let verdict = core_mode.evaluate_tool_risk(risk, false);
                let bot_readonly_denied = bot.tool_permissions == ToolPermissionProfile::ReadOnly
                    && min_autonomy != AutonomyTier::L0;
                // Authorization only resolves the anchored handle. Policy must run
                // before approval or client.call, including for an L0 MCP tool.
                let bound = self.work_root.as_ref().is_some_and(|root| {
                    root.session == self.lane.active.session_id
                        && scope_id.as_ref() == Some(&root.scope)
                        && generation.as_ref() == Some(&root.generation)
                });
                let plan = core_mode == core::SessionPermissionMode::ReadOnlyPlan;
                let denied = !bound
                    || plan
                    || bot_readonly_denied
                    || verdict == hex_core::ToolPermissionVerdict::DenyReadOnlyPlan;
                let allowed_input = |host: &Self| {
                    host.work_root
                        .as_ref()
                        .is_some_and(|root| tools::mcp_input_allowed(root, &arguments))
                };
                if !denied
                    && hook_review
                    && (auth.spec.truncated
                        || !serde_json::from_str(&auth.spec.input_schema_json)
                            .is_ok_and(|schema| tools::schema::matches_schema(&schema, &arguments))
                        || !allowed_input(self))
                {
                    self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                    return Ok(tools::blocked(
                        "MCP schema or PrivacyShield rejected final arguments",
                    ));
                }
                let binding = (denied
                    || hook_review
                    || verdict != hex_core::ToolPermissionVerdict::AutoAllow)
                    .then(|| tools::LiveApprovalBroker::mcp_target(&auth, &arguments, hook_review))
                    .transpose()?;
                let requires_host_approval_receipt =
                    hook_review || verdict == hex_core::ToolPermissionVerdict::RequireHumanApproval;
                let g_input = guardian::GuardianInput {
                    session_id: &self.lane.active.session_id,
                    turn_id: &self.lane.active.turn_id,
                    tool_call_id: &call.call_id,
                    mode: guardian::to_guardian_mode(effective_mode),
                    tool_name: MCP_INVOKE_NAME,
                    command_or_target: binding.as_deref().unwrap_or(&target),
                    workspace_bound_ok: bound,
                    requires_host_receipt: requires_host_approval_receipt,
                    secret: &self.secret,
                    parent_cancel: &self.token,
                };
                if denied {
                    let _ = guardian::record_deterministic(
                        &self.rt.store,
                        &g_input,
                        GuardianVerdictKind::DenyPolicy,
                        "mcp_invoke requires a bound workspace and sufficient permissions",
                    );
                    self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                    return Ok(agent::live::ToolCallExecution {
                        content: if !bound && !plan {
                            "Denied: mcp_invoke requires a bound workspace".into()
                        } else {
                            format!("Denied by read-only autonomy policy (L0): '{target}'")
                        },
                        is_error: true,
                    });
                }
                if let Some(approval_target) = binding.as_deref() {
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
                            receipt_target: None,
                            active: &self.lane.active,
                            scope_id: scope_id.as_ref(),
                            generation: generation.as_deref(),
                            call_id: &call.call_id,
                            tool_name: MCP_INVOKE_NAME,
                            target: approval_target,
                            tier: effective_tier,
                            requires_host_approval_receipt,
                            high_severity: requires_host_approval_receipt,
                            guardian: Some(annotation),
                            mcp_min_autonomy: Some(min_autonomy),
                        },
                    )?;
                    let wait = MeterWaitGuard::begin(self, Wait::Permission);
                    let decision = tools::wait_for_approval(
                        &approval_rx,
                        &wait.host.token,
                        &wait.host.services.approvals,
                        &approval_id,
                    )?;
                    drop(wait);
                    if decision == ToolApprovalResolution::Rejected {
                        return Ok(agent::live::ToolCallExecution {
                            content: "User denied tool execution".into(),
                            is_error: true,
                        });
                    }
                    let lane = self.lane.clone();
                    let root = self.work_root.clone().ok_or(Error::Denied)?;
                    let call_id = call.call_id.clone();
                    let approved = approval_target.to_owned();
                    let current = self.rt.store.db.call(move |db| {
                        lane.check(db)?;
                        root.check(db)?;
                        tools::LiveApprovalBroker::check_mcp_dispatch(
                            db,
                            &lane.active,
                            &approval_id,
                            &call_id,
                            &approved,
                        )
                    });
                    if current.is_err() || (hook_review && !allowed_input(self)) {
                        self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                        return Ok(tools::blocked("MCP approval or workspace policy changed"));
                    }
                }
                if self.token.is_cancelled() {
                    return Err(Error::Stale);
                }
                if handle.server_id != auth.spec.server_id || !handle.is_enabled() {
                    self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, false);
                    return Ok(agent::live::ToolCallExecution {
                        content: format!("mcp_invoke denied: '{target}' was disabled"),
                        is_error: true,
                    });
                }
                match handle.client.call(tool_name, arguments) {
                    Ok(val) => {
                        let is_error =
                            val.get("isError").and_then(serde_json::Value::as_bool) == Some(true);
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
                        self.emit_mcp_receipt(&call.call_id, MCP_INVOKE_NAME, &target, !is_error);
                        Ok(agent::live::ToolCallExecution {
                            content: bounded,
                            is_error,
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
                    && self
                        .rt
                        .providers
                        .valid_now_for_turn(
                            backend,
                            self.lane.draft.is_some() || self.lane.utility.is_some(),
                        )
                        .is_ok()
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
            .map_err(|err| match err {
                Error::OutcomeUnknown => agent::AgentError::UnknownWrite,
                _ => Denied,
            })?;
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
                        check_plan_route_match(&plan, &route) && plan.request == grant.request,
                    )?;
                    plan.check(db, &lane)?;
                }
                if crate::platform::probe_cache::has_blocking_pending_native_turn(
                    db,
                    lane.active.session_id.as_str(),
                    lane.active.summary.bot_id.as_str(),
                )? {
                    return Err(Error::OutcomeUnknown);
                }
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
            .map_err(|err| match err {
                Error::OutcomeUnknown => agent::AgentError::UnknownWrite,
                _ => Denied,
            })?;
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

    fn map_dispatch_error(&self, err: Error) -> agent::AgentError {
        match err {
            Error::Rpc(code @ ErrorCode::AuthExpired) => {
                self.record_guard_error(code);
                Denied
            }
            Error::Rpc(ErrorCode::BackendUnavailable) => agent::AgentError::Unavailable,
            Error::OutcomeUnknown => agent::AgentError::UnknownWrite,
            _ => Denied,
        }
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
            .bind_model_for_turn(
                &self.lane.active.summary.backend_id,
                Some(self.lane.active.summary.model_id.as_str()),
                &mut self.secret,
                self.lane.effort(fence.slot),
                self.lane.draft.is_some() || self.lane.utility.is_some(),
            )
            .map_err(|err| self.map_dispatch_error(err))?;
        if let Some(plan) = self
            .cwd
            .as_ref()
            .map(NativeDirectory::recheck)
            .transpose()
            .map_err(|_| Denied)?
            .flatten()
            .filter(|p| p.channel.is_some())
        {
            let direct = plan
                .channel
                .as_ref()
                .is_some_and(|c| c.direct_home().is_some());
            route
                .dispatch_readiness(direct)
                .map_err(|err| self.map_dispatch_error(err))?;
            if self.dispatched
                || self.queue.len() != 1
                || !matches!(transport, Transport::Native(_))
                || !check_plan_route_match(&plan, &route)
                || !self.current(fence)
            {
                return Err(Denied);
            }
            let start = Instant::now();
            self.commit_submission(route, Some(plan.clone()))?;
            crate::platform::probe::record_admission(start.elapsed());
            self.dispatched = true;
            plan.admitted.store(true, Ordering::Release);
        }
        Ok(transport)
    }
}

impl Host {
    fn resume_question_writer(&mut self) -> Result<()> {
        let root = self.lane.resources.root.as_ref().ok_or(Error::Denied)?;
        let _pinned = root.prepare(&self.rt.store, &self.lane.active.session_id)?;
        self.begin_turn_shadow_checkpoint(false)?;
        let lane = self.lane.clone();
        self.rt.store.db.call(move |db| lane.check(db))
    }

    pub(super) fn ask(&mut self, arguments: serde_json::Value) -> Result<String> {
        // A parent on the same worktree needs the writer to answer. End the direct
        // tool segment before parking and start a fresh one after intervening edits.
        let resume_writer = self.shadow_boundary.is_some();
        if resume_writer
            && (self.unknown_side_effect.load(Ordering::Acquire)
                || self
                    .finish_turn_shadow_checkpoint(true, "question_wait")
                    .is_err())
        {
            self.token.cancel();
            return Err(Error::OutcomeUnknown);
        }
        let req = ask_wizard::AskQuestionRequest {
            binding: None,
            store: self.rt.store.clone(),
            revoked: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            session_id: self.lane.active.session_id.clone(),
            workspace_scope_id: self.work_root.as_ref().map(|r| r.scope.clone()),
            bot_id: Some(self.lane.active.summary.bot_id.clone()),
            arguments,
        };
        let wait = MeterWaitGuard::begin(self, Wait::Permission);
        let reply = ask_wizard::run(
            &req,
            Some(wait.host.lane.active.turn_id.clone()),
            || wait.host.token.is_cancelled(),
            || wait.host.rt.changes.notify(),
        );
        drop(wait);
        if resume_writer {
            if self.token.is_cancelled() {
                return Err(Error::Stale);
            }
            let answer = reply.inspect_err(|_| self.token.cancel())?;
            self.resume_question_writer()
                .inspect_err(|_| self.token.cancel())?;
            return Ok(answer);
        }
        reply
    }

    fn dispatch(
        &mut self,
        call: agent::live::ToolCallIntent,
        review: bool,
    ) -> Result<agent::live::ToolCallExecution> {
        if call.name == ask_wizard::TOOL_ASK_QUESTION {
            let result = self.ask(call.args);
            return Ok(match result {
                Ok(text) => agent::live::ToolCallExecution {
                    content: tools::sanitize_for_model(&text, &self.secret),
                    is_error: false,
                },
                Err(_) => tools::blocked("Question rejected"),
            });
        }
        if call.name == tools::schema::LIST_BUBBLES {
            let Some(root) = self.work_root.clone() else {
                return Ok(tools::blocked("Workspace required"));
            };
            let list = self.rt.store.db.call(move |db| {
                root.check(db)?;
                let R::QuestionBubbleList { bubbles, .. } =
                    group_tasks::bubbles(db, root.session.clone(), false)?
                else {
                    return Err(Error::Invalid);
                };
                json(&bubbles)
            })?;
            return Ok(agent::live::ToolCallExecution {
                content: tools::sanitize_for_model(&list, &self.secret),
                is_error: false,
            });
        }
        if call.name == tools::schema::ANSWER_BUBBLE {
            let refused = || tools::blocked("Question answer rejected");
            let Some(root) = self.work_root.clone() else {
                return Ok(refused());
            };
            let mut args = call.args;
            args["op"] = "answer_question_bubble".into();
            let command: C = serde_json::from_value(args).map_err(|_| Error::Invalid)?;
            let bubble = match self
                .rt
                .store
                .db
                .write(move |db| group_tasks::answer(db, command, Some(&root)))
            {
                Ok(A::QuestionBubbleUpdated { bubble }) => bubble,
                Err(Error::Denied | Error::Invalid) => return Ok(refused()),
                Err(e) => return Err(e),
                _ => return Err(Error::Invalid),
            };
            ask_wizard::wake(&bubble.bubble_id);
            self.rt.changes.notify();
            return Ok(agent::live::ToolCallExecution {
                content: "Answered".into(),
                is_error: false,
            });
        }
        if tools::is_session_control_tool(&call.name) {
            return tools::dispatch_session_control_tool(
                &self.rt,
                &self.lane.active,
                &self.secret,
                &self.emitted_tool_receipts,
                call,
            );
        }
        if crate::mcp::exposure::is_mcp_meta_tool(&call.name) {
            return self.execute_mcp_meta_tool(call, review);
        }
        let work_root = self.work_root.as_ref().ok_or(Error::Denied)?;
        let ctx = tools::ToolExecCtx {
            rt: &self.rt,
            active: &self.lane.active,
            root: work_root,
            secret: &self.secret,
            cancel: &self.token,
            shadow: &self.shadow,
            diagnostics: &self.services.diagnostics,
            emitted_receipts: &self.emitted_tool_receipts,
        };
        tools::dispatch_coding_tool(ctx, &self.services.approvals, call, review)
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
            // Reject drift before charging and on each ACP follow-up. The agent
            // checks workspace once more immediately before spawning.
            let plan = self
                .cwd
                .as_ref()
                .map(NativeDirectory::recheck)
                .transpose()
                .map_err(|_| Denied)?
                .flatten();
            let direct = plan
                .as_ref()
                .and_then(|p| p.channel.as_ref())
                .is_some_and(|c| c.direct_home().is_some());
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
                route
                    .dispatch_readiness(direct)
                    .map_err(|err| self.map_dispatch_error(err))?;
            }
            if let Some(plan) = plan.as_ref().filter(|p| p.channel.is_some()) {
                // This permit belongs only to the just-bound A3 request.
                // Recheck the live fence, lease, workspace and installation.
                if !plan.admitted.swap(false, Ordering::AcqRel)
                    || !self.dispatched
                    || plan.request != self.request_id.to_string()
                    || !check_plan_route_match(plan, &route)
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
        mut call: agent::live::ToolCallIntent,
    ) -> agent::Result<agent::live::ToolCallExecution> {
        if self.bound.as_ref() != Some(f) || !self.current(f) {
            return Err(Denied);
        }
        call.call_id = self.projected_calls.remove(&call.call_id).ok_or(Denied)?;
        let is_mcp_meta = crate::mcp::exposure::is_mcp_meta_tool(&call.name);
        let is_session_ctrl = tools::is_session_control_tool(&call.name);
        let is_coding = tools::is_coding_tool(&call.name);
        if matches!(
            call.name.as_str(),
            "ask_user" | "request_approval" | "count"
        ) {
            return Err(agent::AgentError::Incompatible);
        }
        if !is_coding && !is_mcp_meta && !is_session_ctrl {
            return Err(Denied);
        }
        if self.lane.draft.is_some() || self.lane.utility.is_some() {
            return Err(Denied);
        }
        if is_mcp_meta && !self.mcp_lazy {
            return Err(Denied);
        }
        if is_coding && self.work_root.is_none() {
            return Err(Denied);
        }
        // These three tools already return structured L0 errors. Patch and
        // shell also record guardian decisions with the validated target.
        let check_mode = is_coding
            && !matches!(
                call.name.as_str(),
                tools::TOOL_APPLY_PATCH
                    | tools::TOOL_RUN_SHELL
                    | tools::browser_tools::TOOL_BROWSER_INTERACT
            );
        let mut lane = self.lane.clone();
        let allowed = self
            .rt
            .store
            .db
            .write(move |db| {
                if check_mode
                    && approval::effective_session_permission(db, &lane.active.session_id)?
                        == core::SessionPermissionMode::ReadOnlyPlan
                {
                    return Err(Error::Denied);
                }
                let ok = lane.step_allowed(db)?;
                Ok((ok, lane))
            })
            .map_err(|err| match err {
                Error::OutcomeUnknown => agent::AgentError::UnknownWrite,
                _ => Denied,
            })?;
        self.lane = allowed.1;
        if !allowed.0 {
            self.token.cancel();
            return Err(Denied);
        }
        if call.name == ask_wizard::TOOL_ASK_QUESTION && !tools::schema::valid_question(&call.args)
        {
            return Ok(tools::blocked("Invalid question"));
        }
        let (hook, review) = if crate::hooks::enabled() {
            match tools::before(self, &mut call) {
                Ok(next) => next,
                Err(reason) => {
                    return Ok(tools::blocked(&tools::sanitize_for_model(
                        &reason,
                        &self.secret,
                    )));
                }
            }
        } else {
            (None, false)
        };
        let wait = MeterWaitGuard::begin(self, tool_wait(&call.call_id));
        let mut exec = wait.host.dispatch(call, review).map_err(|e| match e {
            Error::Stale => agent::AgentError::Stale,
            _ => Denied,
        })?;
        drop(wait);
        if let Some(req) = hook {
            match crate::hooks::global_evaluator().post(
                &self.rt.store,
                &req,
                &exec.content,
                exec.is_error,
                &self.token,
            ) {
                Ok(outcome) => {
                    if let Some(text) = outcome.feedback {
                        exec.content.push_str("\n[hook-feedback] ");
                        exec.content
                            .push_str(&tools::sanitize_for_model(&text, &self.secret));
                    }
                }
                Err(error) => {
                    return Ok(tools::blocked(&tools::sanitize_for_model(
                        &crate::hooks::post_error(error),
                        &self.secret,
                    )));
                }
            }
        }
        Ok(exec)
    }
    fn steer_notify(&self) -> Option<std::sync::Arc<agent::live::SteerNotify>> {
        Some(self.control.steer.wake.clone())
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
        if self.bound.as_ref() != Some(f) || self.token.is_cancelled() {
            return Ok(());
        }
        let wire_disp = steer::to_wire_disposition(disposition);
        if wire_disp == SteerDisposition::Injected {
            self.control
                .steer
                .confirm(steer_id, &self.redactor, &self.secret);
            if self
                .control
                .steer
                .confirmed()
                .map_err(|_| Denied)?
                .first()
                .is_none_or(|ack| ack.id != steer_id)
            {
                return Ok(());
            }
            let gate = self.coalescer.gate();
            let _guard = gate.lock().map_err(|_| Denied)?;
            let mut batch = self
                .coalescer
                .drain_all(None, None, MeasurementSource::Estimated)
                .map_err(|_| Denied)?;
            if !self.pending_text.is_empty() {
                let tail = self.publishable("", true).and_then(|tail| {
                    let tail = tail.ok_or(Error::Denied)?;
                    let text = batch.text.get_or_insert_with(String::new);
                    text.push_str(&tail);
                    project::guard_visible(&self.redactor, &self.secret, text)?;
                    Ok(tail)
                });
                let Ok(tail) = tail else {
                    self.mark_redaction_blocked();
                    // Revalidate and commit the accepted user input without this batch.
                    self.control
                        .steer
                        .flush_confirmed(&self.rt, &self.lane.active, &self.control, None)
                        .map_err(|_| Denied)?;
                    return Err(Denied);
                };
                self.record_partial(&tail).map_err(|_| Denied)?;
            }
            return self
                .control
                .steer
                .flush_confirmed(&self.rt, &self.lane.active, &self.control, Some(batch))
                .map_err(|_| Denied);
        }
        let Some(entry) = self.control.steer.settle(steer_id) else {
            return Ok(());
        };
        steer::emit_steer_event(
            &self.rt.store,
            &self.rt.changes,
            &self.lane.active.session_id,
            &self.lane.active.turn_id,
            wire_disp,
            steer::format_steer_preview(&entry.preview, &self.secret),
        )
        .map_err(|_| Denied)?;
        if let Some(tx) = entry.responder {
            let _ = tx.send(wire_disp);
        }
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
        let completing_direct = self.cwd.is_none()
            && effects.iter().any(|effect| {
                matches!(
                    effect,
                    Effect::TurnTerminated {
                        outcome: core::SwitchoverOutcome::Completed
                    }
                )
            });
        if completing_direct {
            self.finish_turn_shadow_checkpoint(true, "direct_completed")
                .map_err(|_| Denied)?;
        }
        self.project(state, effects, event)
            .map_err(|err| match err {
                Error::Invalid => agent::AgentError::InvalidFrame,
                Error::Stale => agent::AgentError::Stale,
                Error::Timeout => agent::AgentError::Timeout,
                Error::OutcomeUnknown => agent::AgentError::UnknownWrite,
                Error::Database(_) | Error::Stopped => agent::AgentError::Unavailable,
                Error::Denied
                | Error::Rpc(ErrorCode::PolicyHardRefusal | ErrorCode::SecretRedactionBlocked) => {
                    Denied
                }
                _ => agent::AgentError::Unavailable,
            })
    }
}

#[cfg(test)]
mod d78_port_tests {
    use super::*;
    use crate::platform::{
        Agent, Auth, Protocol,
        probe::{ProbeReport, cache_epoch},
        probe_cache::{InferenceLease, InferenceTarget, Live},
    };
    use std::{
        fs::{OpenOptions, Permissions},
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
    };

    // The first answer closes a shared window. A later sibling must not absorb resumed writes.
    fn overlapping_human_waits(rt: &Runtime, lane: &Lane) -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let store = tempfile::tempdir()?;
        let turn = &lane.active.turn_id;
        let mut boundary = TurnShadowBoundary::begin(BeginShadowSpec {
            logs: None,
            lane,
            v2_root: store.path(),
            canonical: &root,
            store_db: &rt.store,
            session_id: &lane.active.session_id,
            turn_id: turn,
            workspace_scope_id: None,
            opaque_exec_occurred: true,
            cancel: &TurnCancel::default(),
        })?;
        std::fs::write(root.join("red"), "agent")?;
        let first = ToolApprovalId::new(fresh());
        let second = ToolApprovalId::new(fresh());
        assert!(boundary.pause_for_human()?);
        boundary.waiters.insert(first.clone());
        std::fs::write(root.join("manual"), "human")?;
        assert!(boundary.pause_for_human()?);
        boundary.waiters.insert(second.clone());
        let id = turn.to_string();
        let sid = lane.active.session_id.clone();
        let aid = second.clone();
        rt.store.db.write(move |db| {
            db.execute(
                "UPDATE wire_records SET body=json_set(body,'$.reason','paused_for_human')
                 WHERE kind=? AND id=?",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, id],
            )?;
            db.execute(
                "INSERT INTO tool_approvals(id,session,scope,body,resolution)
                 VALUES(?,?,NULL,json_object('turn',json_object('turn_id',?)),?)",
                rusqlite::params![
                    aid.as_str(),
                    sid.as_str(),
                    id,
                    json(&ToolApprovalResolution::Rejected)?
                ],
            )?;
            Ok(())
        })?;
        boundary.resume_after_human(second)?;
        std::fs::write(root.join("blue"), "agent")?;
        assert!(!boundary.pause_for_human()?);
        boundary.resume_after_human(first)?;
        boundary.capture_post(turn.as_str())?;
        let diff = boundary.store.diff_turn(turn.as_str())?;
        assert_eq!(
            diff.iter()
                .map(|f| f.entry.relative_path.as_str())
                .collect::<Vec<_>>(),
            ["blue", "red"]
        );
        Ok(())
    }

    fn make_test_route(
        id: Uuid,
        inst: crate::platform::AgentRef,
        direct: bool,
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
        let mut live = Live::new(inst.clone(), report, cache_epoch());
        if direct {
            live.execution = Some(crate::platform::direct_launch::Execution {
                home: home.to_path_buf(),
            });
        }
        let live = Arc::new(live);
        let ev = live.clone();
        let pin = inst.pin();
        let profile = providers::NativeProfile {
            approved_version: "0.177.4".into(),
            probe: Arc::new(move || {
                require(ev.current())?;
                Ok(providers::NativeEvidence {
                    pin,
                    version: "0.177.4".into(),
                    observed: ev.observed()?,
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
            canonical_path: inst.path().to_path_buf(),
            binary_sha256: inst.binary_sha256(),
            verified_node: None,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            home: Some(home.to_path_buf()),
        };
        Ok((
            live,
            Arc::new(providers::Route::native_dynamic(profile, dynamic)?),
        ))
    }

    #[test]
    fn d78_tier2_take_survives_stale_ttl_and_same_pin_swap_while_tier1_fails_closed() -> Result<()>
    {
        let tmp = tempfile::Builder::new()
            .prefix("hx-d78-port-")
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
            fn put(&self, _: Uuid, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn read(&self, _: Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
                Err(Error::Denied)
            }
            fn remove(&self, _: Uuid) -> Result<()> {
                Ok(())
            }
        }
        let vault = Arc::new(crate::platform::Vault::new(
            Box::new(NoopStore) as crate::platform::LocalStore
        ));
        let providers =
            providers::Providers::stored([78u8; 32], &boot.store, vault, Default::default())?;

        let backend_uuid = Uuid::now_v7();
        let backend_id = BackendId::new(backend_uuid.to_string());
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            backend_uuid.try_into()?,
            1,
            None,
        )?
        .selected()?;

        let stale = Instant::now()
            .checked_sub(Duration::from_secs(45))
            .ok_or(Error::Stale)?;
        let (live_stale, route_stale) = make_test_route(
            backend_uuid,
            inst.clone(),
            true,
            Auth::Authenticated,
            stale,
            &home,
        )?;
        assert!(!live_stale.current() && live_stale.direct_live());
        providers.sync_native(vec![route_stale.clone()])?;

        let chain_id = FallbackChainId::new(fresh());
        let bot_id = BotId::new(fresh());
        let session_id = SessionId::new(fresh());
        let turn_id = TurnId::new(fresh());
        let attempt_id = fresh();
        let chain = FallbackChain {
            chain_id: chain_id.clone(),
            name: "port-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "gpt-5.4".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
            updated_at_ms: safe(1)?,
        };
        let bot = Bot {
            bot_id: bot_id.clone(),
            display_name: "PortBot".into(),
            color_token: "accent".into(),
            soul: Soul {
                markdown: "Test".into(),
                soul_rev: safe(core::SoulRev::initial().get())?,
                estimated_tokens: 1,
                updated_at_ms: safe(1)?,
            },
            fallback_chain_id: chain_id.clone(),
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            created_at_ms: safe(1)?,
            updated_at_ms: safe(1)?,
            default_workspace_id: None,
            capability_overrides: vec![],
            estimated_mcp_context_tokens: 0,
            look_around: LookAroundConfig::default(),
            avatar: None,
            persona: None,
        };
        let session = SessionSummary {
            session_id: session_id.clone(),
            host_id: ExecutionHostId::local(),
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            title: "Port test".into(),
            workspace: WorkspaceScope::Unbound,
            permission_mode: SessionPermissionMode::ControlledApproval,
            last_seq: SafeU64::ZERO,
            is_running: true,
            active_cua_state: None,
            has_needs_you: false,
            pinned: false,
            archived: false,
            parent_session_id: None,
            forked_from_seq: None,
            avatar_hash: None,
            is_instant: false,
            created_at_ms: safe(1)?,
            updated_at_ms: safe(1)?,
        };
        let active = Active {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            online: true,
            sent_effort: None,
            summary: TurnSummary {
                turn_id: turn_id.clone(),
                bot_id: bot_id.clone(),
                state: TurnState::Streaming,
                attempt_epoch: safe(core::ExecutionEpoch::initial().get())?,
                backend_id: backend_id.clone(),
                model_id: "gpt-5.4".into(),
                started_at_ms: safe(1)?,
                finished_at_ms: None,
            },
        };
        let c_chain = chain.clone();
        let c_bot = bot.clone();
        let c_sess = session.clone();
        let c_act = active.clone();
        let c_att = attempt_id.clone();
        let c_tid = turn_id.clone();
        boot.store.db.write(move |db| {
            c_chain.save(db)?;
            c_bot.save(db)?;
            c_sess.save(db)?;
            c_act.save(db)?;
            let turn_u: Uuid = parse(c_tid.as_str())?;
            let sess_u: Uuid = parse(c_sess.session_id.as_str())?;
            let bot_u: Uuid = parse(c_bot.bot_id.as_str())?;
            let att_u: Uuid = parse(&c_att)?;
            let back_u: Uuid = parse(c_act.summary.backend_id.as_str())?;
            let chain_u: Uuid = parse(c_chain.chain_id.as_str())?;
            db.execute("INSERT OR IGNORE INTO fallback_chains VALUES(?)", [chain_u])?;
            db.execute(
                "INSERT OR IGNORE INTO bots VALUES(?,?)",
                rusqlite::params![bot_u, chain_u],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO sessions VALUES(?,'bot',?,NULL)",
                rusqlite::params![sess_u, bot_u],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO turns VALUES(?,?,?,1,'live')",
                rusqlite::params![turn_u, sess_u, bot_u],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO attempts VALUES(?,?,1,?,'live',0)",
                rusqlite::params![att_u, turn_u, back_u],
            )?;
            Ok(())
        })?;

        let core_sid: core::SessionId = parse(session_id.as_str())?;
        let core_bid: core::BotId = parse(bot_id.as_str())?;
        let core_tid: core::TurnId = parse(turn_id.as_str())?;
        let core_back: core::BackendId = parse(backend_id.as_str())?;
        let core_chain = core::FallbackChain::new(
            core::FallbackChainId::from_uuid(parse(chain_id.as_str())?),
            core::Revision::initial(),
            vec![core::FallbackSlot {
                backend_id: core_back,
                model_id: "gpt-5.4".into(),
                pool_id: core::PoolId::new(backend_id.as_str()),
                effort: None,
                permission_profile: None,
                context_window_tokens: 32_768,
                allowed_data_egress: core::DataEgressScope::Unrestricted,
                capabilities: core::CapabilityMask::STREAMING,
            }],
            Default::default(),
        );
        let state = core::SwitchoverState::running_on(
            core_sid,
            core_bid,
            core_tid,
            core::ExecutionEpoch::initial(),
            core_chain,
            core::ExecutionMode::Opaque,
            0,
        );
        let lane = Lane {
            explicit_route: None,
            group: core::GroupLoopGuard::new(3, 3).map_err(|_| Error::Invalid)?,
            next: None,
            steps: core::ToolStepGuard::new(32).map_err(|_| Error::Invalid)?,
            halted: false,
            resources: Default::default(),
            rationale: None,
            power: None,
            manual_effort: None,
            reasoning: None,
            utility: None,
            draft: None,
            online: true,
            sent: None,
            attempt: attempt_id,
            state,
            active: active.clone(),
            text: String::new(),
            due: Instant::now(),
            start: Instant::now(),
            meter: core::SpeedMeter::new(LogicalTime::new(0)),
            receipt: None,
            tool_progress: ToolProgress::default(),
            identity: core::CapsuleIdentityHeader {
                bot_id: core_bid,
                soul_rev: core::SoulRev::initial(),
                soul_markdown: "Test".into(),
                memory_snippets: vec![],
            },
            fault: false,
            pending: None,
        };
        let rt = Runtime {
            store: boot.store.clone(),
            changes: Changes::default(),
            ledger: boot.telemetry.clone(),
            providers: providers.clone(),
            spool: None,
        };

        let make_host =
            |route: &Arc<providers::Route>| -> Result<(Host, agent::RunRef, agent::TurnDispatch)> {
                let mut host = Host::new(
                    rt.clone(),
                    lane.clone(),
                    Control::default(),
                    Default::default(),
                );
                host.cwd = Some(NativeDirectory::prepare(
                    Agent::Codex,
                    true,
                    None,
                    &rt.store,
                    &session_id,
                )?);
                let _plan = host.native_plan(route)?.ok_or(Error::Denied)?;
                let fence = agent::TurnDispatch {
                    token: core::FencingToken::new(
                        core_sid,
                        core_bid,
                        core_tid,
                        core::ExecutionEpoch::initial(),
                    ),
                    backend_id: core_back,
                    slot: 0,
                    request: host.request_id,
                    attempt: parse(&host.lane.attempt)?,
                    membership_revision: core::MemberVersion::initial(),
                };
                let grant = host.grant()?;
                let l_clone = host.lane.clone();
                rt.store.db.write(move |db| {
                    grant.reserve(db, &l_clone)?;
                    grant.advance(db, &l_clone, "reserved", "claimed")
                })?;
                host.bound = Some(fence.clone());
                host.queue.push_back(agent::Outbound::Rpc(b"{}".to_vec()));
                let run = host
                    .issuer
                    .mint_run_ref(host.run, core::ExecutionHostId::local_host());
                Ok((host, run, fence))
            };

        // Positive 1: Tier 2 direct past 25s CACHE_TTL passes bind_dispatch + LiveHost::take!
        let (mut host1, run1, fence1) = make_host(&route_stale)?;
        assert!(host1.bind_dispatch(&fence1).is_ok());
        assert!(host1.take(&run1, &fence1).is_ok());

        // INV-V411-SEC1-06: the same malformed sample is optional only for native turns.
        let counts = core::TokenCounts {
            input: Some(1),
            cache_read: Some(2),
            cache_read_included_in_input: true,
            output: Some(3),
            ..Default::default()
        };
        let event = agent::Event {
            fence: fence1.clone(),
            seq: 1,
            origin: agent::Origin::Live,
            payload: agent::Payload::Usage {
                counts,
                basis: core::CounterBasis::Cumulative,
                source: core::MeasurementSource::Exact,
            },
        };
        let effects = [Effect::RecordUsage {
            late_fenced: false,
            delta: Box::new(core::UsageDelta {
                record_id: core::UsageRecordId::from_uuid(uid()),
                session_id: core_sid,
                turn_id: core_tid,
                bot_id: core_bid,
                backend_id: core_back,
                attempt_id: fence1.attempt,
                attempt_epoch: fence1.token.epoch,
                request_id: fence1.request,
                sample_id: Some(core::SampleId::new("1")),
                host_id: core::ExecutionHostId::local_host(),
                model_id: "gpt-5.4".into(),
                accounting_domain: "fixture".into(),
                workspace_scope_id: None,
                attributed_account: None,
                origin: agent::Origin::Live,
                scope: core::CounterScope::Request,
                basis: core::CounterBasis::Cumulative,
                measurement_source: core::MeasurementSource::Exact,
                billing_mode: core::BillingMode::UnknownPricing,
                counts,
                observed_at: core::TimestampMs::new(1),
                incomplete: true,
            }),
        }];
        assert_eq!(
            agent::RuntimeHost::commit(&mut host1, &lane.state, &effects, Some(&event)),
            Ok(())
        );
        assert!(!host1.has_exact_usage);
        let native = host1.cwd.take();
        assert_eq!(
            agent::RuntimeHost::commit(&mut host1, &lane.state, &effects, Some(&event)),
            Err(agent::AgentError::InvalidFrame)
        );
        host1.cwd = native;
        // A bad clock or a retrospective cache reclassification must not consume the next sample.
        let [Effect::RecordUsage { delta, .. }] = &effects else {
            return Err(Error::Invalid);
        };
        for (seq, at, input, cached, expected) in [
            (2, 20, 10, 2, 10),
            (3, 19, 14, 3, 10),
            (4, 21, 14, 9, 10),
            (5, 22, 15, 4, 15),
        ] {
            let mut next = delta.clone();
            next.sample_id = Some(core::SampleId::new(seq.to_string()));
            next.observed_at = core::TimestampMs::new(at);
            next.counts.input = Some(input);
            next.counts.cache_read = Some(cached);
            let sample = agent::Event {
                fence: fence1.clone(),
                seq,
                origin: agent::Origin::Live,
                payload: agent::Payload::Usage {
                    counts: next.counts,
                    basis: next.basis,
                    source: next.measurement_source,
                },
            };
            let usage = Effect::RecordUsage {
                delta: next,
                late_fenced: false,
            };
            assert_eq!(
                agent::RuntimeHost::commit(&mut host1, &lane.state, &[usage], Some(&sample)),
                Ok(())
            );
            assert_eq!(host1.counts.input, Some(expected));
            assert!(host1.current(&fence1));
        }

        // INV-V410-SEC2-02: a blocked frame and a cancelled commit have distinct causes.
        host1.redactor.register_canary("blocked-output");
        let blocked = Effect::EmitVisibleText {
            epoch: core::ExecutionEpoch::initial(),
            text: "blocked-output".into(),
        };
        assert_eq!(
            agent::RuntimeHost::commit(&mut host1, &lane.state, &[blocked], None),
            Err(Denied)
        );
        assert!(host1.output.is_empty());

        // Positive 2: Background probe refreshes to NEW Arc<Route> with identical (pin, path)
        // between native_plan -> bind_dispatch AND again between bind_dispatch -> LiveHost::take!
        let (mut host2, run2, fence2) = make_host(&route_stale)?;
        let (_l_swap1, route_swap1) = make_test_route(
            backend_uuid,
            inst.clone(),
            true,
            Auth::Authenticated,
            Instant::now(),
            &home,
        )?;
        assert!(!Arc::ptr_eq(&route_stale, &route_swap1));
        providers.sync_native(vec![route_swap1.clone()])?;
        assert!(host2.bind_dispatch(&fence2).is_ok());

        let (_l_swap2, route_swap2) = make_test_route(
            backend_uuid,
            inst.clone(),
            true,
            Auth::Authenticated,
            stale,
            &home,
        )?;
        assert!(!Arc::ptr_eq(&route_swap1, &route_swap2));
        providers.sync_native(vec![route_swap2])?;
        assert!(host2.take(&run2, &fence2).is_ok());
        // Use a fresh token so the canary rejection cannot mask cancellation.
        host2.token.cancel();
        assert_eq!(
            agent::RuntimeHost::commit(&mut host2, &lane.state, &[], None),
            Err(agent::AgentError::Stale)
        );

        // Negative 1: Tier 2 auth flips to SignedOut -> take fails honestly with AuthExpired!
        let (mut host3, run3, fence3) = make_host(&route_stale)?;
        providers.sync_native(vec![route_stale.clone()])?;
        assert!(host3.bind_dispatch(&fence3).is_ok());
        let (_l_out, route_out) = make_test_route(
            backend_uuid,
            inst.clone(),
            true,
            Auth::SignedOut,
            stale,
            &home,
        )?;
        providers.sync_native(vec![route_out])?;
        assert!(host3.take(&run3, &fence3).is_err());
        assert_eq!(host3.last_guard_error.take(), Some(ErrorCode::AuthExpired));

        // Negative 2: Tier 2 auth flips to Unknown -> take fails honestly with Unavailable!
        let (mut host4, run4, fence4) = make_host(&route_stale)?;
        providers.sync_native(vec![route_stale.clone()])?;
        assert!(host4.bind_dispatch(&fence4).is_ok());
        let (_l_unk, route_unk) = make_test_route(
            backend_uuid,
            inst.clone(),
            true,
            Auth::Unknown,
            stale,
            &home,
        )?;
        providers.sync_native(vec![route_unk])?;
        assert!(matches!(
            host4.take(&run4, &fence4),
            Err(agent::AgentError::Unavailable)
        ));

        // Negative 3 (INV-D78-04): Tier 1 (!direct) past 25s CACHE_TTL or Arc<Route> swap
        // STRICTLY fails closed!
        let (_l_t1_a, route_t1_stale) = make_test_route(
            backend_uuid,
            inst.clone(),
            false,
            Auth::Authenticated,
            stale,
            &home,
        )?;
        let (_l_t1_b, route_t1_fresh) = make_test_route(
            backend_uuid,
            inst.clone(),
            false,
            Auth::Authenticated,
            Instant::now(),
            &home,
        )?;
        assert!(route_t1_stale.dispatch_readiness(false).is_err());
        let t1_target = InferenceTarget {
            agent: Agent::Codex,
            backend: backend_id.to_string(),
            model: "gpt-5.4".into(),
            session: session_id.to_string(),
            subject: bot_id.to_string(),
            request: fresh(),
            protocol: agent::live::NativeProtocol::CodexAppServer,
            mode: core::SessionPermissionMode::ReadOnlyPlan,
            binary: inst.binary_sha256(),
            installation: inst.identity_stamp(),
            root: (1, 1),
        };
        let l_t1 = lane.clone();
        let r_t1 = route_t1_fresh.clone();
        let t1_plan = rt.store.db.call(move |db| {
            native::NativePlan::for_tier1_test(
                r_t1,
                InferenceLease::new(
                    &t1_target,
                    Instant::now() + Duration::from_secs(60),
                    TurnCancel::default(),
                ),
                db,
                &l_t1,
            )
        })?;
        assert!(check_plan_route_match(&t1_plan, &route_t1_fresh));
        assert!(
            !check_plan_route_match(&t1_plan, &route_t1_stale),
            "INV-D78-04: Tier 1 MUST strictly require Arc::ptr_eq"
        );
        overlapping_human_waits(&rt, &lane)
    }
}
