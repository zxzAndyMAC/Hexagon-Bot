//! Effective permission policy, native tool review and single-use commit.
use super::{approval_parse::Operation, *};
use crate::transport::wire::turns::approval as ledger;
use ToolApprovalResolution as Res;
use agent::live::{NativeAuthority, NativeCall, NativeReceipt};
use hex_core::{
    SessionPermissionMode as Mode, ToolPermissionVerdict as Verdict, ToolRiskClass as Risk,
};
use serde_json::Value;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Policy {
    pub(super) requested: Mode,
    pub(super) ancestor: Mode,
    pub(super) organization: Mode,
    pub(super) capability: Mode,
    pub(super) allow_shell: bool,
    tier: AutonomyTier,
}

impl Policy {
    pub(super) fn effective(&self) -> Mode {
        let org = self.organization.to_autonomy_level();
        let anc = Some(self.ancestor.to_autonomy_level());
        self.requested
            .resolve_effective(org, anc)
            .min(self.capability)
    }
}

impl NativePlan {
    pub(in crate::transport::wire::turns::live) fn check(
        &self,
        db: &Connection,
        lane: &Lane,
    ) -> Result<()> {
        require(self.rights == policy(db, lane)?)?;
        if let Some(ch) = &self.channel {
            return require(ch.current());
        }
        let ro = self.rights.effective() == Mode::ReadOnlyPlan
            && !lane.has_tool()
            && lane.pending.is_none();
        require(ro)?;
        let a = &lane.active;
        require(
            !crate::platform::probe_cache::has_blocking_pending_native_turn(
                db,
                a.session_id.as_str(),
                a.summary.bot_id.as_str(),
            )?,
        )?;
        // A permission change invalidates resume, not the history of a privileged channel.
        let q = "SELECT NOT EXISTS(SELECT 1 FROM native_turns WHERE session=?
             AND subject=? AND backend=?)
         AND NOT EXISTS(SELECT 1 FROM live_grants WHERE turn=? AND request<>?)
         AND NOT EXISTS(SELECT 1 FROM resume_checkpoints c WHERE c.turn=?
             AND NOT EXISTS(SELECT 1 FROM live_starts s JOIN live_grants g ON g.run=s.run
                WHERE g.request=? AND s.command=c.command AND c.attempts=0))";
        let args = rusqlite::params![
            a.session_id.as_str(),
            a.summary.bot_id.as_str(),
            self.route.id.as_str(),
            a.turn_id.as_str(),
            self.request,
            parse::<Uuid>(a.turn_id.as_str())?,
            self.request,
        ];
        require(db.query_row(q, args, |r| r.get::<_, bool>(0))?)
    }
}

pub(super) fn policy(db: &Connection, lane: &Lane) -> Result<Policy> {
    lane.check(db)?;
    let session = SessionSummary::get(db, &lane.active.session_id)?;
    require(!session.archived)?;
    let bot = Bot::get(db, &lane.active.summary.bot_id)?;
    let mut parent = session.parent_session_id.clone();
    let mut ancestor = Mode::FullAutonomy;
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = parent {
        require(seen.len() < 64 && seen.insert(id.clone()))?;
        let s = SessionSummary::get(db, &id)?;
        require(!s.archived)?;
        ancestor = ancestor.min(ledger::to_core_mode(s.permission_mode));
        parent = s.parent_session_id;
    }
    let idx = lane.state.active_slot_index().ok_or(Error::Stale)?;
    let slot = lane.state.chain().slot(idx).ok_or(Error::Stale)?;
    let chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
    let t = &lane.active.summary;
    let ok = chain
        .slots
        .iter()
        .filter(|s| {
            s.backend_id == t.backend_id
                && s.model_id == t.model_id
                && s.health == FallbackSlotHealth::Ready
        })
        .all(|s| s.permission_profile == slot.permission_profile);
    require(ok)?;
    use ToolPermissionProfile::{Custom, StandardWorkspace};
    let capability = match bot.tool_permissions {
        StandardWorkspace
        | Custom {
            allow_write: true, ..
        } => match slot.permission_profile.as_deref() {
            None | Some("full_autonomy") => Mode::FullAutonomy,
            Some("workspace_auto" | "standard_workspace") => Mode::WorkspaceAuto,
            Some("controlled_approval") => Mode::ControlledApproval,
            _ => Mode::ReadOnlyPlan,
        },
        _ => Mode::ReadOnlyPlan,
    };
    let allow_shell = matches!(
        bot.tool_permissions,
        StandardWorkspace
            | Custom {
                allow_shell: true,
                ..
            }
    );
    let org = ledger::level(settings::load(db)?.default_autonomy_tier);
    Ok(Policy {
        requested: ledger::to_core_mode(session.permission_mode),
        ancestor,
        capability,
        allow_shell,
        organization: Mode::from_autonomy_level(org),
        tier: ledger::effective(db, &session)?,
    })
}

fn inspect_write(
    red: &core::SecretRedactor,
    path: &str,
    text: &str,
    before: Option<&str>,
) -> Result<()> {
    let ok = |h: &str| h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    before.is_none_or(ok).then_some(()).ok_or(Error::Denied)?;
    red.inspect(path).map_err(|_| Error::Denied)?;
    red.inspect(text).map_err(|_| Error::Denied)
}

fn extract_direct_effect_key(request: &Value) -> Option<String> {
    request["toolCall"]["toolCallId"]
        .as_str()
        .or_else(|| request["request"]["params"]["itemId"].as_str())
        .or_else(|| request["item"]["id"].as_str())
        .or_else(|| request["tool_use_id"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl tools::ToolExecCtx<'_> {
    pub(in crate::transport::wire::turns::live) fn private_shell(
        &self,
        cmd: &str,
        cwd: Option<&str>,
    ) -> bool {
        approval_parse::recheck_direct_command(cmd, cwd, self.root).is_ok()
    }
}

pub(super) struct Approved {
    hook: Option<crate::hooks::HookEvalRequest>,
    call: NativeCall,
    authority: NativeAuthority,
    expires: Instant,
    operation: Operation,
    result_key: Option<String>,
    settled_receipt: Option<(Option<String>, ToolReceiptSummary)>,
}

impl NativeRun {
    fn check_hook(
        &self,
        op: &Operation,
        request: &Value,
    ) -> Result<(Option<crate::hooks::HookEvalRequest>, bool)> {
        use crate::hooks::{self, HookEvalRequest, HookPreToolVerdict as V};
        if !hooks::enabled() {
            return Ok((None, false));
        }
        let (tool, paths) = match op {
            Operation::Write(path, ..) => ("native_write", std::slice::from_ref(path)),
            Operation::DirectWrite(paths, ..) => ("native_write", paths.as_slice()),
            Operation::DirectCommand(..) => ("native_command", &[][..]),
            Operation::Read(paths) => ("native_read", paths.as_slice()),
        };
        let mut req = HookEvalRequest {
            session_id: self.lane.active.session_id.clone(),
            workspace_scope_id: self.root.as_ref().map(|r| r.scope.clone()),
            workspace_path: self.root.as_ref().map(|r| r.path().to_owned()),
            permission_mode: self.binding.mode(),
            tool_name: tool.into(),
            target_path: None,
            input_json: String::new(),
        };
        let mut input = request.clone();
        if !paths.is_empty() {
            input = serde_json::json!({"request":request,"files":paths.iter().map(|p|serde_json::json!({"rel_path":p})).collect::<Vec<_>>()});
        }
        req.set_input(&input);
        self.redactor
            .inspect_workspace_source(&req.input_json)
            .map_err(|_| Error::Denied)?;
        match hooks::global_evaluator().pre(&self.rt.store, &req, &self.parent)? {
            V::Allow => Ok((Some(req), false)),
            V::Ask { .. } if !matches!(op, Operation::Read(_)) => Ok((Some(req), true)),
            // The upstream NativeCall digest is immutable, even after a human approval.
            _ => Err(Error::Denied),
        }
    }

    pub(super) fn post_hook(&self, effect: Option<&EffectCalls>, failed: bool) -> Result<()> {
        let Some(effect) = effect else { return Ok(()) };
        // ACP and Claude failures may arrive only through on_tool_result.
        {
            let mut queue = self.in_flight_receipts.lock().map_err(|_| Error::Stopped)?;
            let mut receipts = Vec::new();
            for id in effect.calls.keys() {
                if let Some(i) = queue.iter().position(|(_, r)| &r.call_id == id)
                    && let Some((_, mut receipt)) = queue.remove(i)
                {
                    if failed {
                        receipt.status = ToolExecutionStatus::Failed;
                        receipt.summary = "Native tool failed".into();
                    }
                    receipt.digest = (receipt.status == ToolExecutionStatus::Committed)
                        .then(|| "settled".into());
                    receipts.push(receipt);
                }
            }
            drop(queue);
            if !receipts.is_empty() {
                let turn = self.lane.active.turn_id.clone();
                self.rt.store.db.write(move |db| {
                    Active::get(db, &turn)?.publish_tools_batch(db, receipts, None)
                })?;
                self.rt.changes.notify();
            }
        }
        for hook in effect.calls.values().flatten() {
            self.run_post_hook(Some(hook), failed)?;
        }
        Ok(())
    }
    fn run_post_hook(
        &self,
        hook: Option<&crate::hooks::HookEvalRequest>,
        failed: bool,
    ) -> Result<()> {
        if let Some(req) = hook {
            crate::hooks::global_evaluator().post(
                &self.rt.store,
                req,
                if failed {
                    "Native tool failed"
                } else {
                    "Native tool completed"
                },
                failed,
                &self.parent,
            )?;
        }
        Ok(())
    }

    pub(super) async fn review_operation(
        &self,
        call: &NativeCall,
        request: &Value,
    ) -> Result<agent::live::NativeDecision> {
        use agent::live::AcpRejectionReason::*;
        if self.root.is_none() {
            let ade_verified = self.binding.ade.as_ref().is_some_and(|(p, h)| {
                crate::mcp::ade_server::is_verified_session_control_launcher(p, h)
            });
            if ade_verified
                && let Some(op @ Operation::Read(_)) =
                    approval_parse::parse_unbound_session_control_mcp(request, &self.redactor)?
            {
                self.current()?;
                require(
                    self.active.load(Ordering::Acquire)
                        && call.binding == self.binding
                        && call.turn == 1
                        && call.risk == Risk::ReadOnlyProbe,
                )?;
                let expires = self
                    .binding
                    .expires
                    .min(Instant::now() + Duration::from_secs(300));
                let Ok((hook, _)) = self.check_hook(&op, request) else {
                    return Ok(Err(PolicyDenied {
                        reason: "Hook denied the request",
                    }));
                };
                let mut pending = self.pending.lock().map_err(|_| Error::Stopped)?;
                require(pending.is_none() && Instant::now() < expires)?;
                *pending = Some(Approved {
                    hook,
                    call: call.clone(),
                    authority: NativeAuthority::Policy,
                    expires,
                    operation: op,
                    result_key: extract_direct_effect_key(request),
                    settled_receipt: None,
                });
                return Ok(Ok(NativeReceipt {
                    call: call.clone(),
                    authority: NativeAuthority::Policy,
                    expires,
                }));
            }
        }
        let root = self.root.as_ref().ok_or(Error::Denied)?;
        self.current()?;
        require(
            self.active.load(Ordering::Acquire) && call.binding == self.binding && call.turn == 1,
        )?;
        let direct = self.route.live_probe().is_some_and(|p| p.direct());
        let op = Operation::parse_bound(
            request,
            root,
            &self.redactor,
            direct,
            self.policy.allow_shell,
            Some(&self.binding),
        )?;
        require(call.risk == op.risk())?;
        let Ok((hook, ask)) = self.check_hook(&op, request) else {
            return Ok(Err(PolicyDenied {
                reason: "Hook denied the request",
            }));
        };
        let mut authority = NativeAuthority::Policy;
        let mut expires = self
            .binding
            .expires
            .min(Instant::now() + Duration::from_secs(300));
        let call_id = call.digest.to_hex();
        let eff = self.binding.mode();
        let base_h = ask || call.verdict != Verdict::AutoAllow || eff == Mode::ControlledApproval;
        let clip = |s: &str| s[..s.floor_char_boundary(512.min(s.len()))].to_owned();
        let spec = match &op {
            Operation::Read(_) => None,
            Operation::Write(path, text, before) => {
                require(eff != Mode::ReadOnlyPlan)?;
                inspect_write(&self.redactor, path, text, before.as_deref())?;
                let b = before.as_deref().unwrap_or("new");
                let sha = w3_work::files::sha(text);
                let t = format!("{path} {b} → {sha} [{call_id}/{}]", self.binding.generation);
                require(!tools::is_protected_workspace_metadata_path(path))?;
                let bucket = before.is_none().then_some(
                    tools::approval_broker::SessionGrantBucket::WorkspaceWriteNonDestructive,
                );
                Some((
                    "native_write",
                    t,
                    base_h,
                    true,
                    "Native workspace edit",
                    bucket,
                ))
            }
            Operation::DirectWrite(paths, summary, destructive) => {
                let skill = paths
                    .iter()
                    .any(|p| core::privacy_shield::is_safe_workspace_skill_path(p, false));
                require(paths.iter().all(|p| {
                    !tools::is_protected_workspace_metadata_path(p)
                        || core::privacy_shield::is_safe_workspace_skill_path(p, false)
                }))?;
                let summary = if skill {
                    let full = paths.join(", ");
                    require(full.len() <= 420)?;
                    full
                } else {
                    summary.clone()
                };
                require(eff != Mode::ReadOnlyPlan)?;
                let t = clip(&format!(
                    "{summary} [{call_id}/{}]",
                    self.binding.generation
                ));
                let bucket = (!skill
                    && !*destructive
                    && !paths.iter().any(|p| std::path::Path::new(p).is_absolute()))
                .then_some(
                    tools::approval_broker::SessionGrantBucket::WorkspaceWriteNonDestructive,
                );
                Some((
                    "native_write",
                    t,
                    skill || base_h || *destructive,
                    true,
                    "Native workspace edit",
                    bucket,
                ))
            }
            Operation::DirectCommand(cmd, display_cmd, cwd, risk, hook) => {
                require(eff != Mode::ReadOnlyPlan && self.policy.allow_shell)?;
                let high = *risk == Risk::DestructiveMutation || *hook;
                let bucket = tools::is_safe_workspace_shell_for_bucket(
                    root,
                    &[],
                    eff,
                    cmd,
                    cwd.as_deref(),
                    *risk,
                    *hook,
                    false,
                )
                .then_some(tools::approval_broker::SessionGrantBucket::WorkspaceSafeCommand);
                Some((
                    "native_command",
                    clip(display_cmd),
                    base_h || high,
                    high,
                    "Native workspace command",
                    bucket,
                ))
            }
        };
        let is_direct_async = matches!(
            &op,
            Operation::DirectWrite(..) | Operation::DirectCommand(..)
        );
        let mut settled_receipt = None;
        if let Some((tool_name, target, human, high_severity, note, bucket)) = spec {
            let bucket = if ask { None } else { bucket };
            let reused_grant = if human && let Some(bucket) = bucket {
                let (sid, bid, scope, generation, tier) = (
                    self.lane.active.session_id.clone(),
                    self.lane.active.summary.bot_id.clone(),
                    root.scope.clone(),
                    root.generation.clone(),
                    self.policy.tier,
                );
                self.rt.store.db.call(move |db| {
                    tools::approval_broker::find_reusable_session_grant(
                        db,
                        &sid,
                        &bid,
                        &scope,
                        &generation,
                        tier,
                        bucket,
                    )
                })?
            } else {
                None
            };
            let needs_prompt = human && reused_grant.is_none();
            let input = guardian::GuardianInput {
                session_id: &self.lane.active.session_id,
                turn_id: &self.lane.active.turn_id,
                tool_call_id: &call_id,
                mode: guardian::to_guardian_mode(ledger::from_core_mode(eff)),
                tool_name,
                command_or_target: &target,
                workspace_bound_ok: true,
                requires_host_receipt: needs_prompt,
                secret: &[],
                parent_cancel: &self.parent,
            };
            let dec = if needs_prompt {
                GuardianVerdictKind::EscalateNeedsYou
            } else {
                GuardianVerdictKind::AllowLowRisk
            };
            let ann = guardian::record_deterministic(
                &self.rt.store,
                &input,
                dec,
                if reused_grant.is_some() {
                    "Reused approved session grant"
                } else {
                    note
                },
            );
            let mut approval_payload = None;
            if human {
                let req = tools::approval_broker::ApprovalRequestSpec {
                    active: &self.lane.active,
                    scope_id: Some(&root.scope),
                    generation: Some(&root.generation),
                    call_id: &call_id,
                    tool_name,
                    target: &target,
                    tier: self.policy.tier,
                    requires_host_approval_receipt: true,
                    high_severity,
                    guardian: Some(ann.clone()),
                    mcp_min_autonomy: None,
                };
                if let Some(grant_id) = reused_grant {
                    let receipt = tools::approval_broker::publish_reused_session_grant(
                        &self.rt,
                        &req,
                        call_id.clone(),
                        grant_id,
                    );
                    approval_payload = receipt.payload;
                    authority = if call.verdict == Verdict::RequireScopedApproval {
                        NativeAuthority::Scoped
                    } else {
                        NativeAuthority::Human
                    };
                } else {
                    let wait = self.channel.pause_for_human()?;
                    let (id, rx) = self.approvals.register_with_bucket(&self.rt, req, bucket)?;
                    let res = std::future::poll_fn(move |cx| {
                        use std::task::Poll;
                        if Instant::now() >= expires
                            || self.parent.is_cancelled()
                            || !self.channel.current()
                        {
                            return Poll::Ready(None);
                        }
                        match rx.try_recv() {
                            Ok(v) => Poll::Ready(Some(v)),
                            Err(mpsc::TryRecvError::Disconnected) => Poll::Ready(None),
                            Err(mpsc::TryRecvError::Empty) => {
                                let Ok(mut w) = self.wake.lock() else {
                                    return Poll::Ready(None);
                                };
                                *w = Some(cx.waker().clone());
                                Poll::Pending
                            }
                        }
                    })
                    .await;
                    drop(wait);
                    self.approvals.remove(&id)?;
                    expires = self
                        .binding
                        .expires
                        .min(Instant::now() + Duration::from_secs(300));
                    let Some(resolution @ (Res::ApprovedOnce | Res::ApprovedSession)) = res else {
                        return Ok(Err(if res == Some(Res::Rejected) {
                            UserDeclined
                        } else {
                            PolicyDenied {
                                reason: "Approval expired",
                            }
                        }));
                    };
                    approval_payload = Some(ToolReceiptPayload::Approval {
                        approval_id: id,
                        tool_name: tool_name.to_owned(),
                        target: target.clone(),
                        tier: self.policy.tier,
                        requires_host_approval_receipt: true,
                        resolution: Some(resolution),
                        guardian_verdict: Some(ann.verdict),
                        guardian_source: Some(ann.source),
                        guardian_risk_note: Some(ann.risk_note),
                    });
                    authority = NativeAuthority::Human;
                }
            }
            if is_direct_async || matches!(op, Operation::Write(..)) {
                settled_receipt = Some((
                    extract_direct_effect_key(request),
                    ToolReceiptSummary {
                        call_id,
                        tool_name: tool_name.to_owned(),
                        tier: ToolExecutionTier::WriteOrCommandCard,
                        status: ToolExecutionStatus::Committed,
                        summary: format!("{tool_name} approved"),
                        digest: None,
                        affected_target: Some(target),
                        payload: approval_payload,
                    },
                ));
            }
        }
        self.current()?;
        let mut pending = self.pending.lock().map_err(|_| Error::Stopped)?;
        require(pending.is_none() && Instant::now() < expires)?;
        *pending = Some(Approved {
            hook,
            call: call.clone(),
            authority,
            expires,
            operation: op,
            result_key: extract_direct_effect_key(request),
            settled_receipt,
        });
        Ok(Ok(NativeReceipt {
            call: call.clone(),
            authority,
            expires,
        }))
    }

    fn await_result(
        &self,
        key: Option<String>,
        call_id: String,
        hook: Option<crate::hooks::HookEvalRequest>,
    ) -> Result<()> {
        if let Some(key) = key {
            let mut pending = self.post_hooks.lock().map_err(|_| Error::Stopped)?;
            let effect = pending
                .entry(key)
                .or_default()
                .get_or_insert_with(EffectCalls::default);
            require(effect.calls.insert(call_id, hook).is_none())?;
        }
        Ok(())
    }

    pub(super) fn commit_operation(&self, receipt: NativeReceipt) -> Result<()> {
        let mut app = self
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .take()
            .ok_or(Error::Denied)?;
        let ok = receipt.call == app.call
            && receipt.expires == app.expires
            && receipt.authority == app.authority
            && Instant::now() < app.expires
            && self.active.load(Ordering::Acquire);
        require(ok)?;
        self.current()?;
        if matches!(app.operation, Operation::Read(_)) && self.root.is_none() {
            let ade_verified = self.binding.ade.as_ref().is_some_and(|(p, h)| {
                crate::mcp::ade_server::is_verified_session_control_launcher(p, h)
            });
            require(ade_verified)?;
            return self.await_result(app.result_key, app.call.digest.to_hex(), app.hook);
        }
        let root = self.root.as_ref().ok_or(Error::Denied)?;
        let managed = matches!(app.operation, Operation::Write(..));
        if let Operation::Read(paths) = &app.operation {
            for p in paths {
                approval_parse::bound_path(
                    p,
                    root,
                    &self.binding.linked_roots,
                    false,
                    true,
                    false,
                )?;
            }
        } else {
            self.installation.recheck()?;
            let scm = matches!(
                app.operation,
                Operation::Write(..) | Operation::DirectWrite(..)
            );
            let _guard = scm
                .then(|| {
                    self.rt
                        .store
                        .scm
                        .admission
                        .try_read()
                        .map_err(|_| Error::Denied)
                })
                .transpose()?;
            let inst = self.installation.clone();
            let claim = self.checkpoint.clone();
            let root = root.clone();
            let expected = self.policy.clone();
            let lane = self.lane.clone();
            let token = self.parent.clone();
            let channel = self.channel.clone();
            let providers = self.rt.providers.clone();
            let route = self.route.clone();
            let is_direct_async = matches!(
                app.operation,
                Operation::DirectWrite(..) | Operation::DirectCommand(..)
            );
            let links = self.binding.linked_roots.clone();
            let human = app.authority == NativeAuthority::Human;
            let op = app.operation;
            let started = Arc::new(AtomicBool::new(false));
            let executing = started.clone();
            let result = self.rt.store.db.write(move |db| {
                claim.check(db)?;
                root.check(db)?;
                let cur = policy(db, &lane)?;
                require(cur == expected)?;
                super::host::check_route_liveness(&providers, &route, &inst, &channel)?;
                let live = channel.current()
                    && !token.is_cancelled()
                    && inst.current_identity()
                    && Instant::now() < app.expires;
                require(live)?;
                match op {
                    Operation::Read(_) => Ok(()),
                    Operation::Write(path, text, before) => {
                        tools::check_ancestors_and_file(&root.shield()?, &path, false)
                            .map_err(|_| Error::Denied)?;
                        let mut old = before.map(|sha| root.lock(&path, &sha)).transpose()?;
                        if let Some(lock) = old.as_mut() {
                            root.prepare(&path, &text, lock)?;
                        }
                        executing.store(true, Ordering::Release);
                        root.replace(&path, &text, old.as_mut())
                    }
                    Operation::DirectWrite(paths, ..) => {
                        require(
                            p2::native_roots(
                                db,
                                &SessionSummary::get(db, &lane.active.session_id)?,
                                Some(root.path()),
                            )? == links,
                        )?;
                        for p in &paths {
                            approval_parse::bound_path(p, &root, &links, true, false, human)?;
                        }
                        Ok(())
                    }
                    Operation::DirectCommand(raw_cmd, _, cwd, ..) => {
                        require(cur.allow_shell)?;
                        approval_parse::recheck_direct_command_inner(
                            &raw_cmd,
                            cwd.as_deref(),
                            &root,
                            &links,
                        )
                        .map(drop)
                    }
                }
            });
            if started.load(Ordering::Acquire) {
                self.run_post_hook(app.hook.as_ref(), result.is_err())?;
            }
            if managed && let Some((_, mut receipt)) = app.settled_receipt.take() {
                receipt.digest = (result.is_ok()
                    && receipt.status == ToolExecutionStatus::Committed)
                    .then(|| "settled".into());
                if result.is_err() {
                    receipt.status = ToolExecutionStatus::Failed;
                    receipt.summary = "Native tool failed".into();
                }
                let turn = self.lane.active.turn_id.clone();
                self.rt
                    .store
                    .db
                    .write(move |db| Active::get(db, &turn)?.publish_tool(db, receipt, None))?;
                self.rt.changes.notify();
            }
            result?;
            if is_direct_async {
                self.effect_dispatched.store(true, Ordering::Release);
                if let Some(entry) = app.settled_receipt
                    && let Ok(mut queue) = self.in_flight_receipts.lock()
                {
                    queue.push_back(entry);
                }
            }
        }
        if !managed {
            self.await_result(app.result_key, app.call.digest.to_hex(), app.hook)?;
        }
        self.negotiated(true).map_err(|_| Error::Stale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_write_checks_inputs_before_formatting_host_digests() -> Result<()> {
        let g = core::SecretRedactor::new();
        let sec = "X9kLm2PqR7vW4nZ8yT1cB6dFaB9xK2mN";
        assert!(g.inspect(sec).is_err());
        for (p, t) in [(sec, "ok"), ("note", sec)] {
            assert!(matches!(inspect_write(&g, p, t, None), Err(Error::Denied)));
        }
        for b in [
            "",
            &"a".repeat(63),
            &"a".repeat(65),
            &"A".repeat(64),
            &"g".repeat(64),
            &"é".repeat(32),
        ] {
            assert!(matches!(
                inspect_write(&g, "note", "ok", Some(b)),
                Err(Error::Denied)
            ));
        }
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().canonicalize()?;
        let scope = crate::memory::WorkspaceScope::resolve(Some(&dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let fp = crate::auth::workspace::fingerprint(&dir)?;
        let root = w3_work::files::Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen-1".into(),
            fp,
            dir,
        )?;
        let old = (0..128)
            .map(|i| format!("ordinary line {i}"))
            .find(|s| g.inspect(&w3_work::files::sha(s)).is_err())
            .ok_or(Error::Invalid)?;
        inspect_write(&g, "note", &old, None)?;
        root.replace("note", &old, None)?;
        let req = serde_json::json!({"tool_name":"Write","input":{"file_path":"note","content":"revised"}});
        let Operation::Write(path, text, before) = Operation::parse(&req, &root, &g, false, false)?
        else {
            return Err(Error::Invalid);
        };
        let digest = before.ok_or(Error::Invalid)?;
        assert_eq!(digest, core::sha256(old.as_bytes()).to_hex());
        inspect_write(&g, &path, &text, Some(&digest))?;
        let mut lock = root.lock(&path, &digest)?;
        root.prepare(&path, &text, &mut lock)?;
        root.replace(&path, &text, Some(&mut lock))?;
        assert_eq!(root.text(&path)?, "revised");
        Ok(())
    }
}
