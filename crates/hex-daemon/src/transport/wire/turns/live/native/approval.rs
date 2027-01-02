//! Effective permission policy, native tool review and single-use commit.
use super::{approval_parse::Operation, *};
use crate::transport::wire::turns::approval as ledger;
use ToolApprovalResolution as Res;
use agent::live::{NativeAuthority, NativeCall, NativeReceipt};
use approval_parse::{MAX_CMD, MAX_PAYLOAD};
use hex_core::PrivacyShield as Shield;
use hex_core::{
    SessionPermissionMode as Mode, ToolPermissionVerdict as Verdict, ToolRiskClass as Risk,
};
use serde_json::Value;
use std::path::PathBuf;
use tools::{readonly_inspect::find, shell_lex, shell_risk};
use w3_work::files::Root;

fn approval_window(delegated_specialist: bool) -> Duration {
    Duration::from_secs(if delegated_specialist { 60 } else { 300 })
}

#[test]
fn inv_v418_sec2_05_specialist_window() {
    assert_eq!(approval_window(true), Duration::from_secs(60));
    assert_eq!(approval_window(false), Duration::from_secs(300));
}

// Cancellation and revocation win even at the exact unattended deadline.
fn approval_open(current: bool, now: Instant, expires: Instant) -> Result<bool> {
    if !current {
        return Err(Error::Stale);
    }
    Ok(now < expires)
}

#[test]
fn inv_v415_sec1_06_unattended_expiry_is_not_revocation() -> Result<()> {
    let start = Instant::now();
    let end = start + Duration::from_secs(300);
    assert!(approval_open(true, start, end)?);
    assert!(!approval_open(true, end, end)?);
    assert!(matches!(approval_open(false, end, end), Err(Error::Stale)));
    Ok(())
}

impl Operation {
    pub(super) fn risk(&self) -> Risk {
        match self {
            Self::Read(_) => Risk::ReadOnlyProbe,
            Self::DirectWrite(_, _, true) => Risk::DestructiveMutation,
            Self::DirectWrite(..) => Risk::WorkspaceWrite,
            Self::DirectCommand(_, _, _, r, _) => *r,
            Self::UnknownMutating(..) => Risk::ExternalSideEffect,
        }
    }

    pub(super) fn is_push_or_hook(&self) -> bool {
        matches!(self, Self::DirectCommand(_, _, _, _, true))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Policy {
    pub(super) requested: Mode,
    pub(super) ancestor: Mode,
    pub(super) organization: Mode,
    pub(super) capability: Mode,
    pub(super) allow_shell: bool,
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
    let (capability, allow_shell) =
        ledger::capability(&bot.tool_permissions, slot.permission_profile.as_deref());
    let org = ledger::level(settings::load(db)?.default_autonomy_tier);
    Ok(Policy {
        requested: ledger::to_core_mode(session.permission_mode),
        ancestor,
        capability,
        allow_shell,
        organization: Mode::from_autonomy_level(org),
    })
}

#[cfg(test)]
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
        recheck_direct_command(cmd, cwd, self.root).is_ok()
    }
}

pub(super) struct Approved {
    hook: Option<crate::hooks::HookEvalRequest>,
    call: NativeCall,
    authority: NativeAuthority,
    expires: Instant,
    operation: Operation,
    request: Value,
    walk: Walk,
    result_key: Option<String>,
    settled_receipt: Option<(Option<String>, ToolReceiptSummary)>,
}

pub(super) fn write_review(
    paths: &[String],
    direct: bool,
    skill: bool,
    destructive: bool,
    edit: bool,
    ask: bool,
) -> (bool, Option<tools::approval_broker::SessionGrantBucket>) {
    // Leased edits and all skill writes need a fresh human receipt.
    let human = skill || destructive || (edit && !direct) || ask;
    let bucket = (!human
        && !paths.is_empty()
        && (direct || paths.len() == 1)
        && !paths.iter().any(|p| Path::new(p).is_absolute()))
    .then_some(tools::approval_broker::SessionGrantBucket::WorkspaceWriteNonDestructive);
    (human, bucket)
}

fn commit_admission(lock: &std::sync::RwLock<()>) -> Result<std::sync::RwLockReadGuard<'_, ()>> {
    lock.try_read().map_err(|error| match error {
        std::sync::TryLockError::WouldBlock => Error::Stale,
        std::sync::TryLockError::Poisoned(_) => Error::Denied,
    })
}

impl NativeRun {
    pub(super) fn operation(&self, request: &Value) -> Result<Operation> {
        let mut walk = Walk::default();
        self.inspect_operation(request, &mut walk).inspect_err(|_| {
            if let Some(reason) = walk.deny_reason {
                self.approvals
                    .policy(&self.lane.active, Tag::Native, Tag::Deny, reason, None);
            }
        })
    }

    fn inspect_operation(&self, request: &Value, walk: &mut Walk) -> Result<Operation> {
        let mcp = [&request["tool_name"], &request["toolCall"]["name"]]
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.starts_with("mcp__")));
        if mcp || self.root.is_none() {
            require(self.binding.ade.as_ref().is_some_and(|(p, h)| {
                crate::mcp::ade_server::is_verified_session_control_launcher(p, h)
            }))?;
        }
        let Some(root) = &self.root else {
            return approval_parse::parse_unbound_session_control_mcp(request, &self.redactor)?
                .ok_or(Error::Denied);
        };
        // A pinned inference lease also launches via direct_local_login. Its peer may
        // perform a reviewed file edit, never a shell command or an opaque mutation.
        let direct = self.route.live_probe().is_some_and(|p| p.direct());
        let file = request["item"]["type"] == "fileChange"
            || matches!(
                request["tool_name"].as_str(),
                Some("Read" | "Write" | "Edit")
            )
            || request["toolCall"]["kind"] == "edit";
        let native =
            direct || file && self.channel.direct_home().is_some() && self.channel.current();
        let ctx = action_intent::ParseCtx {
            root,
            red: &self.redactor,
            linked_roots: &self.binding.linked_roots,
            shell: direct && self.policy.allow_shell,
            skill: direct
                && matches!(
                    self.binding.mode(),
                    Mode::ControlledApproval | Mode::WorkspaceAuto
                ),
        };
        require(native || request["toolCall"]["kind"] == "read")?;
        let op = ctx.intent(request, native, walk)?;
        if let Operation::Read(paths) | Operation::UnknownMutating(paths, ..) = &op {
            for path in paths {
                walk.observe(&root.path().join(path))?;
            }
        }
        match &op {
            Operation::Read(_) | Operation::DirectWrite(_, _, false) => {}
            _ => require(direct)?,
        }
        Ok(op)
    }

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
            Operation::UnknownMutating(paths, ..) => ("native_unknown", paths.as_slice()),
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
        self.current()?;
        require(
            self.active.load(Ordering::Acquire) && call.binding == self.binding && call.turn == 1,
        )?;
        let denied = || PolicyDenied {
            reason: "Workspace permission boundary",
        };
        let mut walk = Walk::default();
        let op = match self.inspect_operation(request, &mut walk) {
            Ok(op) if call.risk == op.risk() => op,
            Ok(_) | Err(Error::Denied | Error::Invalid) => return Ok(Err(denied())),
            Err(Error::Public(ErrorCode::PolicyHardRefusal, "CommandPolicyDenied")) => {
                return Ok(Err(CommandPolicyDenied));
            }
            Err(err) => return Err(err),
        };
        let Ok((hook, ask)) = self.check_hook(&op, request) else {
            return Ok(Err(PolicyDenied {
                reason: "Hook denied the request",
            }));
        };
        let mut authority = NativeAuthority::Policy;
        let mut expires = self
            .binding
            .expires
            .min(Instant::now() + approval_window(self.approvals.delegated_specialist));
        let call_id = call.digest.to_hex();
        let eff = self.binding.mode();
        if eff == Mode::ReadOnlyPlan && !matches!(op, Operation::Read(_)) {
            return Ok(Err(ReadOnlyPlanDenied));
        }
        let base_h = ask || call.verdict != Verdict::AutoAllow || eff == Mode::ControlledApproval;
        let clip = |s: &str| s[..s.floor_char_boundary(512.min(s.len()))].to_owned();
        let spec = match &op {
            Operation::Read(_) => {
                self.approvals.policy(
                    &self.lane.active,
                    Tag::NativeRead,
                    Tag::AllowAuto,
                    Tag::Policy,
                    None,
                );
                None
            }
            Operation::UnknownMutating(_, preview, ..) => {
                if !self.policy.allow_shell {
                    return Ok(Err(CommandPolicyDenied));
                }
                Some((
                    "native_unknown",
                    preview.clone(),
                    true,
                    true,
                    "Unknown native action",
                    None,
                ))
            }
            Operation::DirectWrite(paths, summary, destructive) => {
                let is_bound_skill = |path: &str| {
                    core::privacy_shield::is_safe_workspace_skill_path(path, false)
                        || self.binding.linked_roots.iter().any(|link| {
                            !link.read_only
                                && Path::new(path)
                                    .strip_prefix(&link.root)
                                    .ok()
                                    .and_then(Path::to_str)
                                    .is_some_and(|rel| {
                                        core::privacy_shield::is_safe_workspace_skill_path(
                                            rel, false,
                                        )
                                    })
                        })
                };
                let skill = paths.iter().any(|p| is_bound_skill(p));
                if paths
                    .iter()
                    .any(|p| tools::is_protected_workspace_metadata_path(p) && !is_bound_skill(p))
                {
                    return Ok(Err(denied()));
                }
                let summary = if skill {
                    let full = paths.join(", ");
                    if full.len() > 420 {
                        return Ok(Err(denied()));
                    }
                    full
                } else {
                    summary.clone()
                };
                let t = clip(&format!(
                    "{summary} [{call_id}/{}]",
                    self.binding.generation
                ));
                let direct = self.route.live_probe().is_some_and(|p| p.direct());
                let (human, bucket) = write_review(
                    paths,
                    direct,
                    skill,
                    *destructive,
                    request["tool_name"] == "Edit",
                    ask,
                );
                Some((
                    "native_write",
                    t,
                    human || base_h,
                    true,
                    "Native workspace edit",
                    bucket,
                ))
            }
            Operation::DirectCommand(cmd, display_cmd, cwd, risk, hook) => {
                if !self.policy.allow_shell {
                    return Ok(Err(CommandPolicyDenied));
                }
                let high = *risk == Risk::DestructiveMutation || *hook;
                let root = self.root.as_ref().ok_or(Error::Denied)?;
                let links = &self.binding.linked_roots;
                let check = || {
                    matches!(
                        recheck_direct_command_inner(cmd, cwd.as_deref(), root, links),
                        Ok(false)
                    )
                };
                let bucket = tools::is_safe_workspace_shell_for_bucket(
                    root,
                    if links.is_empty() { None } else { Some(&check) },
                    self.binding.protocol == NativeProtocol::CodexAppServer,
                    &[],
                    eff,
                    cmd,
                    cwd.as_deref(),
                    *risk,
                    *hook,
                    false,
                )
                .then_some(tools::approval_broker::SessionGrantBucket::WorkspaceSafeCommand);
                let scoped = self.binding.protocol == NativeProtocol::CodexAppServer
                    && eff == Mode::WorkspaceAuto
                    && !ask
                    && !high
                    && bucket.is_some()
                    && call.verdict == Verdict::RequireScopedApproval;
                if scoped {
                    authority = NativeAuthority::Scoped;
                }
                Some((
                    "native_command",
                    display_cmd.clone(),
                    !scoped && (base_h || high || bucket.is_none()),
                    high,
                    "Native workspace command",
                    bucket,
                ))
            }
        };
        let mut settled_receipt = None;
        if let Some((tool_name, target, human, high_severity, note, bucket)) = spec {
            let root = self.root.as_ref().ok_or(Error::Denied)?;
            let bucket = if ask { None } else { bucket };
            let reused_grant = if human && let Some(bucket) = bucket {
                let (sid, turn, scope, generation, tier) = (
                    self.lane.active.session_id.clone(),
                    self.lane.active.summary.clone(),
                    root.scope.clone(),
                    root.generation.clone(),
                    ledger::tier(eff),
                );
                self.rt.store.db.call(move |db| {
                    tools::approval_broker::find_reusable_session_grant(
                        db,
                        &sid,
                        &turn,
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
            let kind = match tool_name {
                "native_command" => Tag::NativeCommand,
                "native_write" => Tag::NativeWrite,
                _ => Tag::Native,
            };
            let decision = if needs_prompt {
                Tag::EscalateL2
            } else if reused_grant.is_some() || authority == NativeAuthority::Scoped {
                Tag::AllowScoped
            } else {
                Tag::AllowAuto
            };
            let rule = if ask {
                Tag::Hook
            } else if reused_grant.is_some() {
                Tag::SessionGrant
            } else {
                Tag::Policy
            };
            self.approvals
                .policy(&self.lane.active, kind, decision, rule, Some(&target));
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
            let shown = self
                .binding
                .sanitize_failed_effect_text(&target, &self.redactor);
            let mut approval_payload = None;
            if human {
                let req = tools::approval_broker::ApprovalRequestSpec {
                    active: &self.lane.active,
                    scope_id: Some(&root.scope),
                    generation: Some(&root.generation),
                    call_id: &call_id,
                    tool_name,
                    target: &target,
                    receipt_target: Some(shown.clone()),
                    tier: ledger::tier(eff),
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
                    let mut last_check = Instant::now();
                    let key = id.clone();
                    let res = std::future::poll_fn(move |cx| {
                        use std::task::Poll;
                        match approval_open(
                            !self.parent.is_cancelled() && self.channel.current(),
                            Instant::now(),
                            expires,
                        ) {
                            Err(e) => return Poll::Ready(Err(e)),
                            Ok(false) => return Poll::Ready(Ok(None)),
                            Ok(true) => (),
                        }
                        if self.approvals.recheck(&key, &mut last_check).is_err() {
                            return Poll::Ready(Err(Error::Stale));
                        }
                        match rx.try_recv() {
                            Ok(v) => Poll::Ready(Ok(Some(v))),
                            Err(mpsc::TryRecvError::Disconnected) => {
                                Poll::Ready(Ok(Some(Res::Rejected)))
                            }
                            Err(mpsc::TryRecvError::Empty) => {
                                let Ok(mut w) = self.wake.lock() else {
                                    return Poll::Ready(Err(Error::Stale));
                                };
                                *w = Some(cx.waker().clone());
                                Poll::Pending
                            }
                        }
                    })
                    .await;
                    drop(wait);
                    if self.parent.is_cancelled() || !self.channel.current() {
                        self.approvals.retire(&id)?;
                        return Err(Error::Stale);
                    }
                    let Ok(resolution) = res else {
                        self.guard.trigger();
                        self.approvals.retire(&id)?;
                        return Err(Error::Stale);
                    };
                    let Some(resolution) = resolution else {
                        self.approvals.expire(&id)?;
                        self.current()?;
                        return Ok(Err(UserDeclined));
                    };
                    self.approvals.remove(&id)?;
                    expires = self
                        .binding
                        .expires
                        .min(Instant::now() + approval_window(self.approvals.delegated_specialist));
                    if !matches!(resolution, Res::ApprovedOnce | Res::ApprovedSession) {
                        return Ok(Err(UserDeclined));
                    }
                    approval_payload = Some(ToolReceiptPayload::Approval {
                        approval_id: id,
                        tool_name: tool_name.to_owned(),
                        target: shown.clone(),
                        tier: ledger::tier(eff),
                        requires_host_approval_receipt: true,
                        resolution: Some(resolution),
                        guardian_verdict: Some(ann.verdict),
                        guardian_source: Some(ann.source),
                        guardian_risk_note: Some(ann.risk_note),
                    });
                    authority = NativeAuthority::Human;
                }
            }
            settled_receipt = Some((
                extract_direct_effect_key(request),
                ToolReceiptSummary {
                    call_id,
                    tool_name: tool_name.to_owned(),
                    tier: ToolExecutionTier::WriteOrCommandCard,
                    status: ToolExecutionStatus::Committed,
                    summary: format!("{tool_name} approved"),
                    digest: None,
                    affected_target: Some(shown),
                    payload: approval_payload,
                },
            ));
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
            request: request.clone(),
            walk,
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
        let app = self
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
        let revalidate = || {
            let mut current = Walk::default();
            let op = self.inspect_operation(&app.request, &mut current)?;
            require(op == app.operation && current == app.walk)
        };
        if let Operation::Read(paths) = &app.operation {
            revalidate()?;
            if self.root.is_some()
                && !app.request["tool_name"]
                    .as_str()
                    .is_some_and(|n| n.starts_with("mcp__"))
            {
                let op = if app.request["toolCall"]["kind"] == "search"
                    || matches!(app.request["tool_name"].as_str(), Some("Grep" | "Glob"))
                {
                    "search"
                } else {
                    "read_file"
                };
                let key = app
                    .result_key
                    .clone()
                    .unwrap_or_else(|| app.call.digest.to_hex());
                self.observe_native_read(&key, Some(op), paths, None);
            }
            if self.root.is_none() {
                return self.await_result(app.result_key, app.call.digest.to_hex(), app.hook);
            }
        } else {
            let root = self.root.as_ref().ok_or(Error::Denied)?;
            // Serialize admission through receipt enqueue with human-window publication.
            let boundary = self.approvals.boundary()?;
            let segment = boundary
                .as_ref()
                .map(|b| b.lock().map_err(|_| Error::Stopped))
                .transpose()?;
            require(
                segment
                    .as_ref()
                    .is_none_or(|b| b.paused_for_human.is_none()),
            )?;
            // Only a matching, unsealed commit template may enter the in-flight queue.
            let (key, receipt) = app.settled_receipt.as_ref().ok_or(Error::Denied)?;
            require(
                receipt.status == ToolExecutionStatus::Committed
                    && receipt.digest.is_none()
                    && receipt.call_id == app.call.digest.to_hex()
                    && *key == app.result_key,
            )?;
            self.installation.recheck()?;
            let scm = matches!(
                app.operation,
                Operation::UnknownMutating(..) | Operation::DirectWrite(..)
            );
            let _guard = scm
                .then(|| commit_admission(&self.rt.store.scm.admission))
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
            let links = self.binding.linked_roots.clone();
            let human = app.authority == NativeAuthority::Human;
            let paths = match &app.operation {
                Operation::UnknownMutating(paths, ..) => {
                    require(human && expected.allow_shell)?;
                    paths.clone()
                }
                Operation::DirectWrite(paths, ..) => paths.clone(),
                Operation::DirectCommand(..) => {
                    require(expected.allow_shell)?;
                    Vec::new()
                }
                Operation::Read(_) => return Err(Error::Denied),
            };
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
                require(
                    p2::native_roots(
                        db,
                        &SessionSummary::get(db, &lane.active.session_id)?,
                        Some(root.path()),
                    )? == links,
                )?;
                for p in &paths {
                    bound_path(p, &root, &links, true, false, human)?;
                }
                Ok(())
            });
            result?;
            revalidate()?;
            self.effect_dispatched.store(true, Ordering::Release);
            if let Some(entry) = app.settled_receipt {
                self.in_flight_receipts
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .push_back(entry);
            }
        }
        self.await_result(app.result_key, app.call.digest.to_hex(), app.hook)?;
        self.negotiated(true).map_err(|_| Error::Stale)
    }
}

#[cfg(test)]
pub(super) fn recheck_read_paths(ps: &[String], root: &Root) -> Result<()> {
    ps.iter()
        .try_for_each(|p| require(validate_read_path(p, root, false)?.as_ref() == Some(p)))
}
pub(super) fn recheck_direct_paths(
    paths: &[String],
    root: &Root,
    base: &Path,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
) -> Result<()> {
    for path in paths {
        require(!path.is_empty())?;
        let target = base.join(path);
        let raw = target.to_str().ok_or(Error::Denied)?;
        require(!tools::is_protected_workspace_metadata_path(raw))?;
        bound_path(raw, root, links, write, !write, false)?;
    }
    Ok(())
}
pub(super) fn unwrap_heredoc(cmd: &str) -> Result<(String, Vec<(String, String)>)> {
    require(cmd.len() <= MAX_CMD + MAX_PAYLOAD && !cmd.contains('\0'))?;
    let u = shell_lex::unwrap_single_login_shell(cmd);
    let inner = u.as_str().ok_or(Error::Denied)?;
    let (hdr, docs) = shell_lex::strip_quoted_heredocs(inner).ok_or(Error::Denied)?;
    let body_bytes: usize = docs.iter().map(|(_, b)| b.len()).sum();
    require(hdr.len() <= MAX_CMD && body_bytes <= MAX_PAYLOAD)?;
    Ok((hdr, docs))
}
pub(super) fn recheck_direct_command(cmd: &str, cwd: Option<&str>, root: &Root) -> Result<()> {
    recheck_direct_command_inner(cmd, cwd, root, &[]).map(|_| ())
}
fn audit_read_repo(dir: &Path, owner: &Path) -> Result<()> {
    let repo = dir
        .ancestors()
        .take_while(|p| p.starts_with(owner))
        .find(|p| p.join(".git").symlink_metadata().is_ok())
        .ok_or(Error::Denied)?;
    crate::scm::audit_wt_git_config(repo)?;
    Ok(())
}

// Quoted angle brackets are literal regex data. Real redirects consume an operator
// outside argv, including descriptor duplication which the lexer elides.
fn redirected(text: &str, commands: &[shell_lex::StaticBucketCommand]) -> bool {
    let count = |s: &str| s.matches(['<', '>']).count();
    count(text)
        != commands
            .iter()
            .flat_map(|s| &s.args)
            .map(|s| count(s))
            .sum::<usize>()
}

// The strict lexer retains redirect targets but not descriptor numbers. Check the raw
// descriptor boundaries too, without rewriting any quoted data or filename.
fn stderr_only(hdr: &str) -> bool {
    !hdr.contains('<')
        && hdr.match_indices('>').all(|(i, _)| {
            hdr[..i].strip_suffix('2').is_some_and(|s| {
                s.strip_suffix([' ', '\t'])
                    .is_some_and(|prefix| !prefix.ends_with('\\'))
            }) && ["/dev/null", "&1"].iter().any(|dest| {
                hdr[i + 1..].strip_prefix(*dest).is_some_and(|tail| {
                    tail.is_empty() || tail.starts_with([' ', '\t', '\n', '|', ';', '&'])
                })
            })
        })
}

fn leading_cd<'a>(
    hdr: &'a str,
    segments: &[shell_lex::StaticBucketCommand],
    probe: bool,
) -> Result<Option<&'a str>> {
    let Some(first) = segments.first().filter(|s| s.command == "cd") else {
        return Ok(None);
    };
    let [dir] = first.args.as_slice() else {
        return Err(Error::Denied);
    };
    require(
        !dir.is_empty()
            && !dir.starts_with(['-', '~'])
            && first.env_assigns.is_empty()
            && first.redirects.is_empty(),
    )?;
    if segments.len() == 1 {
        return Ok(Some(""));
    }
    if probe
        && !hdr.contains("||")
        && !segments[1..]
            .iter()
            .flat_map(|s| &s.args)
            .any(|p| tools::skill_operand(p) || tools::skill_discovery_operand(p))
        && stderr_only(hdr)
        && segments[1..]
            .iter()
            .all(|s| shell_risk::inspection_paths(s).is_some())
        && let Some(i) = hdr.find([';', '\n', '&'])
    {
        let (head, tail) = hdr.split_at(i);
        require(shell_lex::lex_static_bucket_tokens(head).as_deref() == Some(&segments[..1]))?;
        return Ok(Some(
            tail.strip_prefix("&&")
                .or_else(|| tail.strip_prefix([';', '\n']))
                .ok_or(Error::Denied)?,
        ));
    }
    let (head, tail) = hdr.split_once("&&").ok_or(Error::Denied)?;
    require(shell_lex::lex_static_bucket_tokens(head).as_deref() == Some(&segments[..1]))?;
    require(!tail.contains([';', '\n']) && !tail.contains("||"))?;
    Ok(Some(tail))
}

fn has_unquoted_statement_break(text: &str) -> bool {
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, ';' | '\n' | '\r') => return true,
            (Some(q), c) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None | Some('"'), '\\') if chars.next().is_none() => return true,
            _ => {}
        }
    }
    quote.is_some()
}

fn action_segment(
    text: &str,
    segments: &[shell_lex::StaticBucketCommand],
    start: &mut usize,
    allow_repeat: bool,
    write_hint: bool,
    header: Option<&[shell_lex::LexSeg<'_>]>,
) -> Result<usize> {
    valid(!has_unquoted_statement_break(text))?;
    if let Some(header) = header.filter(|_| segments.is_empty()) {
        valid(write_hint)?;
        // The physical heredoc plan is validated below. Bind hints to exact header spans.
        let index = (*start..header.len())
            .find(|&i| header[i].raw == text.trim())
            .ok_or(Error::Invalid)?;
        *start = index + 1;
        return Ok(index);
    }
    let mut parsed = shell_lex::lex_static_bucket_tokens(text).ok_or(Error::Invalid)?;
    let output = redirected(text, &parsed) && !stderr_only(text);
    valid(write_hint || !output)?;
    let [action] = parsed.as_mut_slice() else {
        return Err(Error::Invalid);
    };
    let first = start.saturating_sub(usize::from(allow_repeat));
    for (index, seg) in segments.iter().enumerate().skip(first) {
        action.after_pipe = seg.after_pipe;
        if *action == *seg {
            // StaticBucketCommand folds append and truncate. Keep the operator bound as well.
            valid(
                !output
                    || header
                        .and_then(|h| h.get(index))
                        .is_some_and(|s| s.raw == text.trim()),
            )?;
            *start = index + 1;
            return Ok(index);
        }
    }
    Err(Error::Invalid)
}

impl action_intent::ParseCtx<'_> {
    pub(super) fn permission_paths(&self, value: &Value) -> Result<Vec<String>> {
        NativeBinding::permission_reads(value)
            .ok_or(Error::Denied)?
            .iter()
            .map(|entry| {
                let path = NativeBinding::permission_path(entry);
                let raw = path.as_str().ok_or(Error::Denied)?;
                require(
                    Path::new(raw).is_absolute() && self.red.inspect_workspace_source(raw).is_ok(),
                )?;
                require(!raw.split('/').any(|part| part == ".."))?;
                self.path(path, false)
            })
            .collect()
    }

    pub(super) fn command(
        &self,
        cmd: &str,
        cwd: Option<&str>,
        codex: Option<(&Value, &Value)>,
        walk: &mut Walk,
    ) -> Result<Operation> {
        use approval_parse::array;
        require(self.shell)?;
        let (hdr, docs) = unwrap_heredoc(cmd)?;
        require(!hdr.trim().is_empty())?;
        if !docs.is_empty()
            && let Some((item, params)) = codex
        {
            // lex_script drops separators. Bind the entire header before tokenization.
            for source in [item, params] {
                let actions = array(&source["commandActions"])?;
                if actions.len() > 1 {
                    let mut rest = hdr.strip_suffix('\n').ok_or(Error::Invalid)?;
                    for (i, action) in actions.iter().enumerate() {
                        rest = rest.trim_start_matches([' ', '\t']);
                        if i != 0 {
                            rest = rest
                                .strip_prefix("&&")
                                .ok_or(Error::Invalid)?
                                .trim_start_matches([' ', '\t']);
                        }
                        let command = action["command"].as_str().ok_or(Error::Invalid)?;
                        rest = rest.strip_prefix(command.trim()).ok_or(Error::Invalid)?;
                    }
                    valid(rest.trim_matches([' ', '\t']).is_empty())?;
                }
            }
        }
        let clean = if docs.is_empty() && codex.is_some() {
            tools::readonly_inspect::strip_static_readonly_comments(&hdr)
        } else {
            None
        };
        let stripped = clean.is_some();
        let hdr = clean.unwrap_or(hdr);
        let git = NativeBinding::status_probe(&hdr);
        let mut hinted = false;
        let mut skill = docs.is_empty() && tools::workspace_skill_reader(&hdr);
        let mut skill_discovery =
            docs.is_empty() && !skill && tools::workspace_skill_discovery(&hdr);
        let links = self.linked_roots;
        let root = self.root;
        {
            let (mut base, mut owner, shield) =
                check_cwd_path(cwd.unwrap_or("."), root, links, false)?;
            // Only the verified primary cwd can supply a primary shield. A fresh
            // walk reloads it and compares the policy at receipt consumption.
            if owner == root.path() {
                require(walk.primary.as_ref().is_none_or(|prior| prior == &shield))?;
                walk.primary = Some(shield);
            }
            let initial = base.clone();
            let (segments, expanded_for, for_stderr_redir) = if docs.is_empty() {
                match shell_lex::lex_static_bucket_tokens(&hdr) {
                    Some(segs) => (segs, false, false),
                    None => match expand_static_readonly_for_loop(&hdr) {
                        Some((segs, has_stderr)) => (segs, true, has_stderr),
                        None => (Vec::new(), false, false),
                    },
                }
            } else {
                (Vec::new(), false, false)
            };
            if segments.is_empty() && docs.is_empty() {
                let commands = shell_lex::split_shell_commands(&hdr).ok_or(Error::Denied)?;
                require(
                    !commands
                        .iter()
                        .flat_map(|(_, words)| words)
                        .any(|(kind, s)| {
                            *kind == shell_lex::ShellTokenKind::Command
                                && matches!(shell_risk::std_bin(s), "grep" | "rg" | "find")
                        }),
                )?;
            }
            let redirection = if expanded_for {
                for_stderr_redir
            } else {
                redirected(&hdr, &segments)
            };
            let mut readonly = (git || codex.is_some())
                && docs.is_empty()
                && !segments.is_empty()
                && (!redirection || expanded_for || stderr_only(&hdr));
            let mut targets = std::collections::BTreeSet::new();
            let mut operands = Vec::new();
            let mut offset = 0;
            if !expanded_for
                && docs.is_empty()
                && let Some(tail) = leading_cd(&hdr, &segments, readonly)?
            {
                let dir = base.join(&segments[0].args[0]);
                (base, owner, _) =
                    check_cwd_path(dir.to_str().ok_or(Error::Denied)?, root, links, false)?;
                skill = base == owner && tools::workspace_skill_reader(tail);
                skill_discovery = base == owner && !skill && tools::workspace_skill_discovery(tail);
                readonly &= !tail.is_empty();
                offset = 1;
                operands.push(vec![base.clone()]);
            }
            if git && docs.is_empty() {
                let mut args = hdr.split_ascii_whitespace().skip(1);
                let dir = if args.next() == Some("-C") {
                    args.next().ok_or(Error::Invalid)?
                } else {
                    "."
                };
                let target = base.join(dir);
                let (dir, owner, _) =
                    check_cwd_path(target.to_str().ok_or(Error::Denied)?, root, links, false)?;
                audit_read_repo(&dir, &owner)?;
                targets.insert(dir);
            } else if docs.is_empty() {
                for seg in &segments[offset..] {
                    let bin = shell_risk::std_bin(&seg.command);
                    let search = matches!(bin, "rg" | "grep" | "find");
                    for arg in seg.redirects.iter().filter(|arg| *arg != "/dev/null") {
                        let path = shell_operand(&base, arg, root, links)?;
                        bound_path(
                            path.to_str().ok_or(Error::Denied)?,
                            root,
                            links,
                            true,
                            false,
                            false,
                        )?;
                        walk.observe(&path)?;
                    }
                    let mut plain;
                    let spec = if !seg.redirects.is_empty() {
                        readonly &= seg.redirects.iter().all(|p| p == "/dev/null");
                        plain = seg.clone();
                        plain.redirects.clear();
                        &plain
                    } else {
                        seg
                    };
                    let find = if bin == "find" {
                        require(seg.env_assigns.is_empty())?;
                        Some(find::parse(&seg.args).ok_or(Error::Denied)?)
                    } else {
                        None
                    };
                    let inspection = match &find {
                        Some(plan) => Some(plan.paths.clone()),
                        None => shell_risk::inspection_paths(spec),
                    };
                    for (i, arg) in seg.args.iter().enumerate() {
                        let exclude = inspection
                            .as_ref()
                            .is_some_and(|paths| !paths.contains(arg))
                            && (find.as_ref().is_some_and(|plan| plan.excluded == Some(i))
                                || tools::readonly_inspect::is_safe_exclude_arg(seg, i));
                        // A pattern or heading is never authority to bypass metadata checks.
                        if skill
                            && tools::skill_operand(arg)
                            && inspection.as_ref().is_some_and(|paths| paths.contains(arg))
                        {
                            continue;
                        }
                        if skill_discovery
                            && tools::skill_discovery_operand(arg)
                            && inspection.as_ref().is_some_and(|paths| paths.contains(arg))
                        {
                            continue;
                        }
                        require(
                            !(skill || skill_discovery) || !shell_risk::has_sensitive_shell(arg),
                        )?;
                        require(!arg.split_whitespace().any(|part| {
                            let part = part.trim_start_matches(['!', '*']);
                            sensitive_operand(part)
                                || part
                                    .split(['/', '='])
                                    .any(|s| s.eq_ignore_ascii_case(".ssh"))
                                || (!exclude && tools::is_protected_workspace_metadata_path(part))
                        }))?;
                    }
                    let git_sub = (bin == "git")
                        .then(|| seg.args.iter().find(|a| *a != "--no-pager"))
                        .flatten()
                        .map(String::as_str);
                    let Some(args) = inspection else {
                        require(!matches!(git_sub, Some("diff" | "show" | "log")))?;
                        require(!search && !tools::unsafe_inspection_options(seg))?;
                        readonly = false;
                        operands.push(vec![]);
                        continue;
                    };
                    if matches!(seg.command.as_str(), "git" | "/usr/bin/git") {
                        audit_read_repo(&base, &owner)?;
                    }
                    let paths = args
                        .iter()
                        .map(|arg| shell_operand(&base, arg, root, links))
                        .collect::<Result<Vec<_>>>()?;
                    if git_sub == Some("diff") {
                        for (arg, path) in args.iter().zip(&paths) {
                            // A single working file must not select a subtree in the index.
                            let out = crate::scm::run_git_bounded(
                                &base,
                                &["ls-files", "-z", "--", arg],
                                None,
                                Duration::from_secs(2),
                            )?;
                            require(
                                out.success
                                    && !out.stdout_truncated
                                    && out.stdout == format!("{arg}\0").as_bytes(),
                            )?;
                            walk.content(path, false, root, links)?;
                        }
                    }
                    if git_sub == Some("show") {
                        let out = crate::scm::run_git_bounded(
                            &base,
                            &["cat-file", "-t", "HEAD"],
                            None,
                            Duration::from_secs(2),
                        )?;
                        require(out.success && out.stdout == b"commit\n")?;
                    }
                    if search && !skill_discovery {
                        walk.check(seg, &paths, root, links, find.as_ref())
                            .inspect_err(|_| walk.deny_reason = Some(Tag::WalkCheck))?;
                    }
                    targets.extend(paths.iter().cloned());
                    operands.push(paths);
                }
            }
            if let Some((item, params)) = codex {
                readonly &= NativeBinding::readonly_actions(params, item);
                let header =
                    if docs.is_empty() && (!redirection || segments.is_empty() || expanded_for) {
                        None
                    } else {
                        Some(shell_lex::lex_script(&hdr, true).ok_or(Error::Invalid)?)
                    };

                for source in [item, params] {
                    let mut start = 0;
                    let mut previous_read = false;
                    let actions = array(&source["commandActions"])?;
                    if !readonly && actions.len() > 1 && docs.is_empty() && !expanded_for {
                        valid(!has_unquoted_statement_break(&hdr))?;
                    }
                    for a in actions {
                        valid(matches!(
                            a["type"].as_str(),
                            Some("unknown" | "read" | "listFiles" | "search")
                        ))?;
                        valid(actions.len() == 1 || a["command"].is_string())?;
                        hinted = true;
                        let is_path_action =
                            matches!(a["type"].as_str(), Some("read" | "listFiles" | "search"))
                                && a["path"].is_string();
                        let mut index = None;
                        if let Some(command) = a.get("command") {
                            let text = command.as_str().ok_or(Error::Invalid)?;
                            valid(!text.trim().is_empty())?;
                            if actions.len() > 1
                                || (text != cmd && text != hdr && command != &source["command"])
                            {
                                let repeat = previous_read && is_path_action;
                                let write_hint =
                                    !readonly && a["type"] == "unknown" && a["path"].is_null();
                                index = Some(
                                    action_segment(
                                        text,
                                        &segments,
                                        &mut start,
                                        repeat,
                                        write_hint,
                                        header.as_deref(),
                                    )
                                    .inspect_err(|_| walk.deny_reason = Some(Tag::ActionSegment))?,
                                );
                            } else if segments.len() == 1 && !git {
                                index = Some(0);
                            }
                        }
                        previous_read = is_path_action && index.is_some();
                        if !a["path"].is_null() {
                            let arg = a["path"].as_str().ok_or(Error::Invalid)?;
                            let cwd = if offset == 1 && index == Some(0) {
                                &initial
                            } else {
                                &base
                            };
                            // A display hint never adds a target or skips its physical checks.
                            let segment =
                                index.or_else(|| (segments.len() == offset + 1).then_some(offset));
                            if readonly
                                && is_path_action
                                && !skill
                                && !skill_discovery
                                && let Some(paths) = segment.and_then(|i| operands.get(i))
                            {
                                if matches_proved_display_hint(arg, paths, cwd, links) {
                                    continue;
                                }
                                // Legacy actions without a command may report cwd or a read in
                                // a listed cwd. Keep those as independent, fully checked paths.
                                let legacy = a.get("command").is_none()
                                    && (matches!(arg, "." | "./")
                                        || a["type"] == "read" && paths.contains(cwd));
                                if !legacy {
                                    index = segment;
                                }
                            }
                            let target = shell_operand(cwd, arg, root, links)?;
                            if (skill || skill_discovery) && index.is_none() {
                                require(segments.len() == 1)?;
                                index = Some(0);
                            }
                            if let Some(paths) = index.and_then(|i| operands.get(i)) {
                                require(if !(skill || skill_discovery) && paths.is_empty() {
                                    !readonly || target == *cwd
                                } else {
                                    paths.contains(&target)
                                })?;
                            }
                            if !(skill || skill_discovery) || offset == 0 || index != Some(0) {
                                targets.insert(target);
                            }
                        }
                    }
                }
            }
            if readonly && offset != 0 && !skill && !skill_discovery {
                targets.insert(base);
            }
            require(targets.len() <= 64)?;
            let mut paths = Vec::new();
            for target in targets {
                let raw = target.to_str().ok_or(Error::Denied)?;
                if skill_discovery && tools::skill_discovery_operand(raw) {
                    paths.push(bound_skill_discovery_dir(raw, root, links)?);
                } else {
                    // An action hint may repeat a walked operand. Reuse only its exact
                    // read binding in this pass, never a redirect or a pruned entry.
                    if let Some(bound) = walk.reads.get(raw) {
                        paths.push(bound.clone());
                    } else {
                        paths.extend(bound_in(
                            raw,
                            root,
                            links,
                            false,
                            true,
                            false,
                            walk.primary.as_ref(),
                        )?);
                    }
                    if !readonly {
                        walk.observe(&target)?;
                    }
                }
            }
            if readonly {
                require(
                    skill
                        || skill_discovery
                        || (!shell_risk::has_sensitive_shell(&hdr)
                            && !shell_risk::has_sensitive_shell(cmd)),
                )?;
                let protected = paths.iter().any(|p| {
                    tools::is_protected_workspace_metadata_path(p)
                        && !(skill && tools::skill_operand(p))
                        && !(skill_discovery && tools::skill_discovery_operand(p))
                });
                require(
                    !protected
                        && (!skill || paths.iter().any(|p| tools::skill_operand(p)))
                        && (!skill_discovery
                            || (!paths.is_empty()
                                && paths.iter().all(|p| tools::skill_discovery_operand(p)))),
                )?;
                return Ok(Operation::Read(paths));
            }
        }
        require(!stripped && !skill && !skill_discovery)?;
        let risky = check_command(cmd, cwd, self.root, self.linked_roots, walk)
            .map_err(|_| Error::Public(ErrorCode::PolicyHardRefusal, "CommandPolicyDenied"))?;
        let risk = if risky {
            Risk::DestructiveMutation
        } else {
            tools::bound_command_risk(&hdr, links)
        };
        let hook = shell_risk::is_push_or_setup_hook(&hdr);
        if hinted && docs.is_empty() && (hook || risk == Risk::DestructiveMutation) {
            return Err(Error::Public(
                ErrorCode::PolicyHardRefusal,
                "CommandPolicyDenied",
            ));
        }
        Ok(Operation::DirectCommand(
            cmd.into(),
            hdr,
            cwd.map(str::to_owned),
            risk,
            hook,
        ))
    }
}

pub(super) fn recheck_direct_command_inner(
    cmd: &str,
    cwd: Option<&str>,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
) -> Result<bool> {
    check_command(cmd, cwd, root, links, &mut Walk::default())
}

fn check_command(
    cmd: &str,
    cwd: Option<&str>,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
    walk: &mut Walk,
) -> Result<bool> {
    use shell_lex::ShellTokenKind::{Arg, Command};
    let (hdr, docs) = unwrap_heredoc(cmd)?;
    let segments = if !docs.is_empty() {
        vec![]
    } else {
        shell_lex::lex_static_bucket_tokens(&hdr).unwrap_or_default()
    };
    // Descriptor duplication has no path token. Unknown redirect ownership fails closed.
    let stderr = stderr_only(&hdr);
    let accounted = hdr.matches(['<', '>']).count()
        == segments.iter().map(|s| s.redirects.len()).sum::<usize>();
    let mut reads = segments.iter().map(|s| {
        (stderr || accounted && s.redirects.is_empty()) && shell_risk::inspection_paths(s).is_some()
    });
    let write = segments.is_empty() || hdr.contains(['<', '>']) || !reads.clone().all(|r| r);
    let (mut base, mut canon, mut sh) = check_cwd_path(cwd.unwrap_or("."), root, links, write)?;
    let (mut py, mut scan_buf) = (false, String::new());
    if !docs.is_empty() {
        let ds: Vec<&str> = docs.iter().map(|(d, _)| d.as_str()).collect();
        let p: shell_lex::HeredocPlan =
            shell_lex::validate_heredoc_write_sinks(&hdr, &ds).ok_or(Error::Denied)?;
        recheck_direct_paths(&p.write_targets, root, &base, links, true)?;
        recheck_direct_paths(&p.read_paths, root, &base, links, false)?;
        for (arg, generated) in p.search_inputs {
            let target = shell_operand(&base, &arg, root, links)?;
            walk.content(&target, generated, root, links)?;
        }
        (scan_buf, py) = (p.scan_header, p.has_inline_verifier);
    }
    let mut scan = if docs.is_empty() {
        hdr.as_str()
    } else {
        &scan_buf
    };
    let sens = shell_risk::has_sensitive_shell;
    require(!sens(&hdr) && (!docs.is_empty() || !sens(cmd)))?;
    // Only a leading static cd followed by && gives the next command a known directory.
    if let Some(tail) = leading_cd(scan, &segments, false)? {
        let dir = base.join(&segments[0].args[0]);
        (base, canon, sh) = check_cwd_path(dir.to_str().ok_or(Error::Denied)?, root, links, write)?;
        if tail.is_empty() {
            return Ok(false);
        }
        scan = tail;
        let _ = reads.next();
    }
    // Validate literal data at its argument position. Never exempt a matching
    // filename or redirect elsewhere in the pipeline.
    let commands = shell_lex::split_shell_commands(scan).ok_or(Error::Denied)?;
    let mut literals = std::collections::HashMap::new();
    for (_, words) in &commands {
        let Some((_, program)) = words.iter().find(|(k, _)| *k == Command) else {
            continue;
        };
        let args: Vec<_> = words
            .iter()
            .filter(|(k, _)| *k == Arg)
            .map(|(_, s)| s.as_str())
            .collect();
        let bin = program.rsplit('/').next().ok_or(Error::Denied)?;
        match bin {
            "python3" if py && args == ["-c"] => continue, // verifier body was validated by the heredoc plan
            "python" | "python3" => require(!args.iter().any(|a| a.starts_with("-c")))?,
            "node" | "perl" => require(
                !args
                    .iter()
                    .any(|a| a.starts_with("-e") || a.starts_with("--eval")),
            )?,
            "sed" if !shell_risk::is_safe_ro_sed_args(&args) => {
                let tokens = shell_lex::lex_static_bucket_tokens(scan).ok_or(Error::Denied)?;
                let [seg] = tokens.as_slice() else {
                    return Err(Error::Denied);
                };
                require(
                    seg.command == "sed" && seg.env_assigns.is_empty() && seg.redirects.is_empty(),
                )?;
                let [opts @ .., file] = seg.args.as_slice() else {
                    return Err(Error::Denied);
                };
                let opts = if opts.first().is_some_and(|s| s == "-E") {
                    &opts[1..]
                } else {
                    opts
                };
                let [flag, backup, scripts @ ..] = opts else {
                    return Err(Error::Denied);
                };
                require(
                    flag == "-i"
                        && backup.is_empty()
                        && !scripts.is_empty()
                        && !file.starts_with('-'),
                )?;
                for pair in scripts.chunks(2) {
                    let expr = match pair {
                        [expr] if scripts.len() == 1 => expr,
                        [e, expr] if e == "-e" => expr,
                        _ => return Err(Error::Denied),
                    };
                    require(
                        !expr.chars().any(char::is_control)
                            && !expr.contains(['\\', ';', '$', '\x60']),
                    )?;
                    let fields: Vec<_> = expr.split('/').collect();
                    require(matches!(fields.as_slice(),
                        ["s", old, _, "" | "g"] | ["", _, "s", old, _, "" | "g"] if !old.is_empty()))?;
                }
                recheck_direct_paths(std::slice::from_ref(file), root, &base, links, true)?;
                return Ok(py);
            }
            _ => {}
        }
        let plain = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        };
        let literal = match (program.as_str(), args.as_slice()) {
            ("printf", [fmt, ..])
                if *fmt == r"%s\n" || fmt.strip_suffix(r"=%s\n").is_some_and(plain) =>
            {
                Some(*fmt)
            }
            ("rg" | "grep", ["-q", url, file])
                if !file.starts_with('-')
                    && url
                        .strip_prefix("http://")
                        .or_else(|| url.strip_prefix("https://"))
                        .is_some_and(|rest| rest.split(['/', '.']).all(plain)) =>
            {
                Some(*url)
            }
            _ => None,
        };
        if let Some(data) = literal {
            *literals.entry(data).or_insert(0usize) += 1;
        }
    }
    let mut normalized = tools::git_message_scan(scan);
    let words = commands.iter().flat_map(|(_, words)| words);
    for (data, count) in literals {
        let uses = words
            .clone()
            .filter(|(_, word)| word.contains(data))
            .count();
        require(uses == count && scan.matches(data).count() == count)?;
        normalized = normalized.replace(data, "literal").into();
    }
    let cands = shell_risk::expand_command_candidates(&normalized).ok_or(Error::Denied)?;
    let mut readonly = false;
    let mut commands = segments.iter().skip(usize::from(
        segments.first().is_some_and(|s| s.command == "cd"),
    ));
    let mut go = false;
    for (kind, candidate) in cands {
        if kind == Command {
            require(candidate != "cd")?;
            readonly = reads.next().unwrap_or(false);
            go = commands.next().is_some_and(tools::go_package_pattern);
        }
        require(candidate != "./..." || go && kind == Arg)?;
        require(!sensitive_operand(&candidate))?;
        let resolved;
        let operand = if candidate.split('/').any(|c| c == "..") {
            resolved = base.join(&candidate);
            resolved.to_str().ok_or(Error::Denied)?
        } else {
            &candidate
        };
        let mapped = resolve_link(operand, root, links)?;
        let candidate = mapped.to_str().ok_or(Error::Denied)?.to_owned();
        if let Some(link) = links
            .iter()
            .find(|l| Path::new(&candidate).starts_with(&l.root))
        {
            require(!link.read_only || (kind == Arg && readonly))
                .inspect_err(|_| walk.deny_reason = Some(Tag::RoLinkedWrite))?;
            let target = Path::new(&candidate);
            check_link_path(target, link, kind == Arg, false, false)?;
            if kind == shell_lex::ShellTokenKind::RedirectTarget {
                require(!target.symlink_metadata().is_ok_and(|m| !m.is_file()))?;
            }
            continue;
        }
        let primary = (canon != root.path() && Path::new(&candidate).starts_with(root.path()))
            .then(|| root_healthy(root))
            .transpose()?;
        let (canon, sh) = primary.as_ref().map_or((&canon, &sh), |(c, s)| (c, s));
        require(tools::check_shell_candidate(
            kind, &candidate, &base, canon, sh,
        ))?;
        let path: PathBuf = base.join(&candidate).components().collect();
        if let Ok(rel) = path.strip_prefix(canon)
            && !rel.as_os_str().is_empty()
        {
            let path =
                super::super::validate_safe_rel_path(canon, rel.to_str().ok_or(Error::Denied)?)?;
            use std::os::unix::fs::MetadataExt;
            require(
                !path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.nlink() > 1),
            )?;
        }
    }
    Ok(py)
}

// A fresh proof is built for each review and each receipt consumption.
#[derive(Default, PartialEq)]
pub(super) struct Walk {
    deny_reason: Option<Tag>,
    children: usize,
    primary: Option<Shield>,
    reads: std::collections::BTreeMap<String, String>,
    targets: std::collections::BTreeMap<PathBuf, (u64, u64, u32, i64, i64)>,
}
impl Walk {
    fn observe(&mut self, path: &Path) -> Result<()> {
        match path.symlink_metadata() {
            Ok(meta) => self.record(path, &meta),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Denied),
        }
    }
    fn record(&mut self, path: &Path, m: &std::fs::Metadata) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        require(m.is_dir() || m.is_file() && m.nlink() == 1)?;
        let id = (m.dev(), m.ino(), m.mode(), m.ctime(), m.ctime_nsec());
        require(
            self.targets
                .insert(path.into(), id)
                .is_none_or(|old| old == id),
        )
    }

    // A negated ignore rule can explicitly re-include hidden .git even without --hidden.
    fn check_ignore(&mut self, base: &Path, rel: &str) -> Result<()> {
        match crate::scm::wt_guard::read_rel_file_nofollow_bounded(base, rel, 65536) {
            Ok(bytes) => {
                require(!bytes.contains(&b'!'))?;
                self.observe(&base.join(rel))
            }
            Err(Error::Rpc(ErrorCode::NotFound)) if rel == "info/exclude" => Ok(()),
            Err(_) => Err(Error::Denied),
        }
    }

    fn content(
        &mut self,
        path: &Path,
        generated: bool,
        root: &Root,
        links: &[agent::live::LinkedNativeRoot],
    ) -> Result<()> {
        let raw = path.to_str().ok_or(Error::Denied)?;
        let bound = bound_in(
            raw,
            root,
            links,
            generated,
            false,
            false,
            self.primary.as_ref(),
        )?
        .ok_or(Error::Denied)?;
        if !generated {
            self.reads.insert(raw.to_owned(), bound);
        }
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => self.record(path, &meta),
            Err(e) if generated && e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(Error::Denied),
        }
    }

    fn check(
        &mut self,
        seg: &shell_lex::StaticBucketCommand,
        paths: &[PathBuf],
        root: &Root,
        links: &[agent::live::LinkedNativeRoot],
        find: Option<&find::Find>,
    ) -> Result<()> {
        let bin = shell_risk::std_bin(&seg.command);
        let directory = paths
            .iter()
            .any(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()));
        let rg_tree = bin == "rg" && (directory || seg.args.iter().any(|a| a == "--files"));
        let grep_tree = bin == "grep" && directory && tools::readonly_inspect::grep_tree(seg);
        if bin == "rg" {
            require(std::env::var_os("RIPGREP_CONFIG_PATH").is_none_or(|v| v.is_empty()))?;
            // Explicit, verified file operands do not grant directory traversal.
            if rg_tree || paths.is_empty() {
                require(tools::readonly_inspect::is_safe_rg_tree_args(seg))?;
            }
        }
        if bin != "find" && !rg_tree && !grep_tree {
            // Native tools cannot be confined to a snapshot of directory contents.
            require(!paths.is_empty() || tools::readonly_inspect::stdin_search(seg))?;
            for path in paths {
                self.content(path, false, root, links)?;
            }
            return Ok(());
        }
        require(!paths.is_empty())?;
        let prune = rg_tree || grep_tree || find.is_some_and(|f| f.prune);
        let limit = find.and_then(|f| f.max_depth);
        let mut pending: Vec<_> = paths.iter().cloned().map(|path| (path, 0usize)).collect();
        while let Some((path, depth)) = pending.pop() {
            // check_cwd_path has already verified the primary root for this command.
            if path != root.path() {
                let raw = path.to_str().ok_or(Error::Denied)?;
                let bound = bound_in(raw, root, links, false, true, false, self.primary.as_ref())?
                    .ok_or(Error::Denied)?;
                self.reads.insert(raw.to_owned(), bound);
            }
            let meta = path.symlink_metadata().map_err(|_| Error::Denied)?;
            self.record(&path, &meta)?;
            if meta.is_file() || limit == Some(depth) {
                continue;
            }
            require(meta.is_dir())?;
            use nix::{dir::Dir, fcntl::OFlag, sys::stat::Mode};
            let fd = crate::scm::open_dir_nofollow(&path)?;
            self.record(&path, &fd.metadata()?)?;
            let mut dir = Dir::openat(
                &fd,
                ".",
                OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| Error::Denied)?;
            for entry in dir.iter() {
                let entry = entry.map_err(|_| Error::Denied)?;
                let name = entry.file_name().to_str().map_err(|_| Error::Denied)?;
                if matches!(name, "." | "..") {
                    continue;
                }
                self.children += 1;
                require(self.children <= 256)?;
                let child = path.join(name);
                if rg_tree && matches!(name, ".ignore" | ".rgignore") {
                    return Err(Error::Denied);
                }
                if rg_tree && tools::readonly_inspect::RG_METADATA_FILES.contains(&name) {
                    let (_, owner, shield) =
                        check_cwd_path(path.to_str().ok_or(Error::Denied)?, root, links, false)?;
                    let rel = child
                        .strip_prefix(owner)
                        .ok()
                        .and_then(Path::to_str)
                        .ok_or(Error::Denied)?;
                    tools::check_ancestors_and_file(&shield, rel, false)
                        .map_err(|_| Error::Denied)?;
                    let meta = child.symlink_metadata().map_err(|_| Error::Denied)?;
                    require(meta.is_file())?;
                    self.record(&child, &meta)?;
                    if name == ".gitignore" {
                        self.check_ignore(&path, name)?;
                    }
                    continue;
                }
                if prune && name == ".git" {
                    let meta = child.symlink_metadata().map_err(|_| Error::Denied)?;
                    require(meta.is_dir())?;
                    self.record(&child, &meta)?;
                    if rg_tree {
                        self.check_ignore(&child, "info/exclude")?;
                    }
                    continue;
                }
                require(!tools::is_protected_workspace_metadata_path(
                    child.to_str().ok_or(Error::Denied)?,
                ))?;
                pending.push((child, depth + 1));
            }
        }
        Ok(())
    }
}
fn matches_proved_display_hint(
    arg: &str,
    paths: &[PathBuf],
    cwd: &PathBuf,
    links: &[agent::live::LinkedNativeRoot],
) -> bool {
    let proved = if paths.is_empty() {
        std::slice::from_ref(cwd)
    } else {
        paths
    };
    !arg.is_empty()
        && !arg.starts_with(['.', '~'])
        && !arg.contains(['/', '\\', ':', '$', '`'])
        && !arg.chars().any(char::is_control)
        && !sensitive_operand(arg)
        && !tools::is_protected_workspace_metadata_path(arg)
        && proved.iter().any(|p| {
            p.file_name() == Some(arg.as_ref())
                || links
                    .iter()
                    .any(|link| link.alias == arg && *p == link.root)
        })
}

fn shell_operand(
    base: &Path,
    arg: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
) -> Result<PathBuf> {
    require(
        !arg.is_empty() && !arg.starts_with('~') && !arg.contains('\\') && !sensitive_operand(arg),
    )?;
    if matches!(arg, "." | "./") {
        return Ok(base.to_owned());
    }
    let path = base.join(arg);
    resolve_link(path.to_str().ok_or(Error::Denied)?, root, links)
}

pub(super) fn check_cwd_path(
    c: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
) -> Result<(PathBuf, PathBuf, Shield)> {
    let mapped = resolve_link(c, root, links)?;
    let c = mapped.to_str().ok_or(Error::Denied)?;
    let path = Path::new(c);
    if let Some(link) = links.iter().find(|l| path.starts_with(&l.root)) {
        root_healthy(root)?;
        require(!write || !link.read_only)?;
        let shield = check_link_path(path, link, true, false, false)?;
        require(path.is_dir())?;
        return Ok((path.to_owned(), link.root.clone(), shield));
    }
    let (canon, sh) = root_healthy(root)?;
    if path == canon || c == "." {
        return Ok((canon.clone(), canon, sh));
    }
    let base = validate_path(c, root, true, false, false, &sh)?
        .map_or_else(|| canon.clone(), |p| canon.join(p));
    require(base.is_dir())?;
    Ok((base, canon, sh))
}
fn root_healthy(root: &Root) -> Result<(PathBuf, Shield)> {
    let sh = root.shield()?;
    let c = root.path().canonicalize().map_err(|_| Error::Denied)?;
    require(!matches!(sh.state(), core::HexignoreState::Error { .. }) && c == root.path())?;
    Ok((c, sh))
}
fn check_contained(joined: &Path, canon: &Path, sh: &Shield) -> Result<()> {
    require(tools::path_contained(joined, canon, sh, true))
}
fn sensitive_operand(path: &str) -> bool {
    path.split(['/', '\\', '=']).any(|part| {
        part.eq_ignore_ascii_case("hooks.json")
            || part
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case(".env"))
    })
}

fn check_link_skill_target(base: &std::fs::File, rel: &str, shield: &Shield) -> Result<()> {
    use nix::{
        errno::Errno,
        fcntl::{OFlag, openat},
        sys::stat::Mode,
    };
    use std::{fs::File, os::unix::fs::MetadataExt};
    require(core::privacy_shield::is_safe_workspace_skill_path(
        rel, false,
    ))?;
    clean_service_name(rel.split('/').nth(2).ok_or(Error::Denied)?, 64)?;
    for (offset, _) in rel.match_indices('/') {
        require(
            shield
                .evaluate_skill_readable(&rel[..offset], true)
                .is_allowed(),
        )?;
    }
    require(shield.evaluate_skill_readable(rel, false).is_allowed())?;
    let mut dir = base.try_clone()?;
    let mut parts = rel.split('/').peekable();
    while let Some(name) = parts.next() {
        let leaf = parts.peek().is_none();
        let flags = OFlag::O_NOFOLLOW
            | OFlag::O_NONBLOCK
            | OFlag::O_CLOEXEC
            | if leaf {
                OFlag::O_RDONLY
            } else {
                OFlag::O_DIRECTORY
            };
        dir = match openat(&dir, name, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::ENOENT) => return Ok(()),
            Err(_) => return Err(Error::Denied),
        };
        let metadata = dir.metadata()?;
        require(metadata.uid() == nix::unistd::geteuid().as_raw() && metadata.mode() & 0o022 == 0)?;
        if leaf {
            require(metadata.is_file() && metadata.nlink() == 1)?;
        }
    }
    Ok(())
}

fn check_link_path(
    path: &Path,
    link: &agent::live::LinkedNativeRoot,
    dot: bool,
    read: bool,
    skill: bool,
) -> Result<Shield> {
    use std::{
        fs::File,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let fd = File::options()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(&link.root)?;
    let m = fd.metadata()?;
    require((m.dev(), m.ino()) == link.identity && link.root.canonicalize()? == link.root)?;
    let shield = crate::p2::shield(&fd)?;
    require(!matches!(
        shield.state(),
        core::HexignoreState::Error { .. }
    ))?;
    let rel = path
        .strip_prefix(&link.root)
        .map_err(|_| Error::Denied)?
        .to_str()
        .ok_or(Error::Denied)?;
    if read && core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
        crate::skills::read_workspace_skill(&fd, &link.root, rel, &shield)?;
    } else if skill && core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
        require(!link.read_only)?;
        check_link_skill_target(&fd, rel, &shield)?;
    } else if rel.is_empty() {
        require(dot)?;
    } else {
        require(!sensitive_operand(rel) && !tools::is_protected_workspace_metadata_path(rel))?;
        let target = super::super::validate_safe_rel_path(&link.root, rel)?;
        check_contained(&target, &link.root, &shield)?;
        require(
            !target
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.nlink() != 1),
        )?;
        tools::check_ancestors_and_file(&shield, rel, target.is_dir())
            .map_err(|_| Error::Denied)?;
    }
    Ok(shield)
}
pub(super) fn bound_path(
    raw: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
    dot: bool,
    skill: bool,
) -> Result<Option<String>> {
    bound_in(raw, root, links, write, dot, skill, None)
}

fn bound_in(
    raw: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
    write: bool,
    dot: bool,
    skill: bool,
    primary: Option<&Shield>,
) -> Result<Option<String>> {
    require(
        !raw.is_empty()
            && !raw.starts_with("././")
            && raw.len() <= 4096
            && !raw.chars().any(char::is_control)
            && !raw.starts_with('~')
            && !raw.contains(['$', '`']),
    )?;
    let mapped = resolve_link(raw, root, links)?;
    let raw = mapped.to_str().ok_or(Error::Denied)?;
    let path = Path::new(raw);
    if let Some(link) = links.iter().find(|l| path.starts_with(&l.root)) {
        root_healthy(root)?;
        require(!write || !link.read_only && !path.symlink_metadata().is_ok_and(|m| !m.is_file()))?;
        check_link_path(path, link, dot && !write, !write, write && skill)?;
        return Ok(Some(raw.to_owned()));
    }
    let fresh;
    let shield = match primary {
        Some(shield) => shield,
        None => {
            fresh = root_healthy(root)?.1;
            &fresh
        }
    };
    validate_path(raw, root, dot, write, skill || !write, shield)
}

pub(super) fn bound_skill_discovery_dir(
    raw: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
) -> Result<String> {
    use std::{
        fs::File,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    require(
        !raw.is_empty()
            && !raw.starts_with("././")
            && !raw.contains("//")
            && raw.len() <= 4096
            && !raw.chars().any(char::is_control)
            && !raw.starts_with('~')
            && !raw.contains(['$', '`']),
    )?;
    let trimmed = raw.strip_suffix('/').unwrap_or(raw);
    let mapped = resolve_link(trimmed, root, links)?;
    let mapped_str = mapped.to_str().ok_or(Error::Denied)?;
    let path = Path::new(mapped_str);
    if let Some(link) = links.iter().find(|l| path.starts_with(&l.root)) {
        root_healthy(root)?;
        let rel = path
            .strip_prefix(&link.root)
            .map_err(|_| Error::Denied)?
            .to_str()
            .ok_or(Error::Denied)?;
        require(rel == ".hexagon/skills")?;
        let fd = File::options()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
            .open(&link.root)?;
        let m = fd.metadata()?;
        require((m.dev(), m.ino()) == link.identity && link.root.canonicalize()? == link.root)?;
        let shield = crate::p2::shield(&fd)?;
        crate::skills::verify_workspace_skill_discovery_dir(&fd, &link.root, &shield)?;
        return Ok(mapped_str.to_owned());
    }
    let (canon, sh) = root_healthy(root)?;
    let rel = if path.is_absolute() {
        path.strip_prefix(&canon)
            .ok()
            .and_then(Path::to_str)
            .ok_or(Error::Denied)?
    } else {
        require(!mapped_str.starts_with("../"))?;
        mapped_str.strip_prefix("./").unwrap_or(mapped_str)
    };
    require(rel == ".hexagon/skills")?;
    root.check_skill_discovery_dir(&sh)?;
    Ok(".hexagon/skills".to_owned())
}

#[derive(Clone)]
enum ForPart {
    Lit(String),
    Var { name: String, quoted: bool },
}

enum ForTok {
    Word { parts: Vec<ForPart>, quoted: bool },
    Semi,
    Newline,
    AndAnd,
    Pipe,
    StderrNull,
    StderrOut,
}

fn is_posix_for_ident(s: &str) -> bool {
    let mut bs = s.bytes();
    bs.next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bs.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Strict safe-variable policy for static read-only `for <var> in ...` loops:
/// only ordinary lowercase local identifiers (`^[a-z][a-z0-9_]*$`), excluding all
/// POSIX/bash/zsh special or tied variables and dangerous environment names.
fn is_safe_readonly_for_ident(s: &str) -> bool {
    const FORBIDDEN_LOWERCASE_FOR_VARS: &[&str] = &[
        "path",
        "fpath",
        "cdpath",
        "manpath",
        "mailpath",
        "ifs",
        "optind",
        "optarg",
        "reply",
        "status",
        "signals",
        "watch",
        "module_path",
        "argv",
        "prompt",
        "pipestatus",
        "username",
        "histchars",
        "wordchars",
        "nullcmd",
        "readnullcmd",
        "tmpfile",
        "match",
        "mbegin",
        "mend",
        "lbuffer",
        "rbuffer",
        "zsh_eval_context",
        "funcstack",
        "funcfiletrace",
        "functrace",
        "funcsourcetrace",
    ];
    let mut bs = s.bytes();
    !s.is_empty()
        && s.len() <= 64
        && bs.next().is_some_and(|b| b.is_ascii_lowercase())
        && bs.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !FORBIDDEN_LOWERCASE_FOR_VARS.contains(&s)
        && !tools::is_dangerous_bucket_env(s)
}

fn parse_for_var(src: &str, start: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let i = start + 1;
    if bytes.get(i) == Some(&b'{') {
        let rest = src.get(i + 1..)?;
        let close = rest.find('}')?;
        let name = &rest[..close];
        if !is_posix_for_ident(name) {
            return None;
        }
        return Some((name.to_owned(), i + 1 + close + 1));
    }
    let rest = src.get(i..)?;
    let len = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let name = &rest[..len];
    if !is_posix_for_ident(name) {
        return None;
    }
    Some((name.to_owned(), i + len))
}

fn tokenize_for_subset(src: &str) -> Option<Vec<ForTok>> {
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' => {
                i += 1;
                continue;
            }
            b'\n' => {
                out.push(ForTok::Newline);
                i += 1;
                continue;
            }
            b';' => {
                if bytes.get(i + 1) == Some(&b';') {
                    return None;
                }
                out.push(ForTok::Semi);
                i += 1;
                continue;
            }
            b'&' => {
                if bytes.get(i + 1) == Some(&b'&') {
                    out.push(ForTok::AndAnd);
                    i += 2;
                    continue;
                }
                return None;
            }
            b'|' => {
                if bytes.get(i + 1) == Some(&b'|') {
                    return None;
                }
                out.push(ForTok::Pipe);
                i += 1;
                continue;
            }
            _ => {}
        }
        let rest = &src[i..];
        let at_boundary = |len: usize| {
            bytes
                .get(i + len)
                .is_none_or(|b| matches!(b, b' ' | b'\t' | b'\n' | b';' | b'|' | b'&'))
        };
        if rest.starts_with("2>/dev/null") && at_boundary(11) {
            out.push(ForTok::StderrNull);
            i += 11;
            continue;
        }
        if rest.starts_with("2>&1") && at_boundary(4) {
            out.push(ForTok::StderrOut);
            i += 4;
            continue;
        }
        let (mut parts, mut lit, mut any_quoted) = (Vec::new(), String::new(), false);
        while i < bytes.len() && !matches!(bytes[i], b' ' | b'\t' | b'\n' | b';' | b'|' | b'&') {
            match bytes[i] {
                b'\'' => {
                    any_quoted = true;
                    i += 1;
                    let close = src[i..].find('\'')?;
                    let body = &src[i..i + close];
                    if body.contains(['\0', '\r']) {
                        return None;
                    }
                    lit.push_str(body);
                    i += close + 1;
                }
                b'"' => {
                    any_quoted = true;
                    i += 1;
                    let mut closed = false;
                    while i < bytes.len() {
                        match bytes[i] {
                            b'"' => {
                                i += 1;
                                closed = true;
                                break;
                            }
                            b'$' => {
                                if !lit.is_empty() {
                                    parts.push(ForPart::Lit(std::mem::take(&mut lit)));
                                }
                                let (name, next) = parse_for_var(src, i)?;
                                parts.push(ForPart::Var { name, quoted: true });
                                i = next;
                            }
                            b'`' | b'\0' | b'\r' => return None,
                            b'\\' => {
                                if matches!(
                                    bytes.get(i + 1),
                                    None | Some(b'"' | b'\\' | b'$' | b'`' | b'\n')
                                ) {
                                    return None;
                                }
                                lit.push('\\');
                                i += 1;
                            }
                            _ => {
                                let ch = src[i..].chars().next()?;
                                lit.push(ch);
                                i += ch.len_utf8();
                            }
                        }
                    }
                    if !closed {
                        return None;
                    }
                }
                b'$' => {
                    if !lit.is_empty() {
                        parts.push(ForPart::Lit(std::mem::take(&mut lit)));
                    }
                    let (name, next) = parse_for_var(src, i)?;
                    parts.push(ForPart::Var {
                        name,
                        quoted: false,
                    });
                    i = next;
                }
                b'<' | b'>' | b'(' | b')' | b'`' | b'*' | b'?' | b'[' | b']' | b'{' | b'}'
                | b'~' | b'^' | b'!' | b'\\' | b'#' | b'\0' | b'\r' => return None,
                b if b < 0x20 => return None,
                _ => {
                    let ch = src[i..].chars().next()?;
                    lit.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        if !lit.is_empty() || (parts.is_empty() && any_quoted) {
            parts.push(ForPart::Lit(lit));
        }
        if parts.is_empty() {
            return None;
        }
        out.push(ForTok::Word {
            parts,
            quoted: any_quoted,
        });
    }
    Some(out)
}

fn unquoted_for_lit(tok: &ForTok) -> Option<&str> {
    match tok {
        ForTok::Word {
            parts,
            quoted: false,
        } => match parts.as_slice() {
            [ForPart::Lit(s)] => Some(s.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// Pure zero-I/O expander for static read-only `for <ident> in <w1>..<wN>; do <body>; done`
/// loops. Operates strictly on tokenized `Vec<String>` argv (never string re-concatenation).
fn expand_static_readonly_for_loop(
    hdr: &str,
) -> Option<(Vec<shell_lex::StaticBucketCommand>, bool)> {
    let toks = tokenize_for_subset(hdr)?;
    let mut pos = 0;
    while matches!(toks.get(pos), Some(ForTok::Newline)) {
        pos += 1;
    }
    if unquoted_for_lit(toks.get(pos)?) != Some("for") {
        return None;
    }
    pos += 1;
    let ident = unquoted_for_lit(toks.get(pos)?)?;
    if !is_safe_readonly_for_ident(ident) {
        return None;
    }
    pos += 1;
    if unquoted_for_lit(toks.get(pos)?) != Some("in") {
        return None;
    }
    pos += 1;
    let mut items = Vec::new();
    while let Some(tok) = toks.get(pos) {
        match tok {
            ForTok::Semi | ForTok::Newline => {
                pos += 1;
                break;
            }
            ForTok::Word { parts, .. } => {
                let mut word = String::new();
                for part in parts {
                    match part {
                        ForPart::Lit(s) => word.push_str(s),
                        ForPart::Var { .. } => return None,
                    }
                }
                if word.is_empty()
                    || word.contains(['*', '?', '[', '$', '`', '(', ')', '<', '>'])
                    || word.chars().any(char::is_control)
                {
                    return None;
                }
                items.push(word);
                if items.len() > 64 {
                    return None;
                }
                pos += 1;
            }
            _ => return None,
        }
    }
    if items.is_empty() {
        return None;
    }
    while matches!(toks.get(pos), Some(ForTok::Newline)) {
        pos += 1;
    }
    if unquoted_for_lit(toks.get(pos)?) != Some("do") {
        return None;
    }
    pos += 1;
    while matches!(toks.get(pos), Some(ForTok::Newline)) {
        pos += 1;
    }
    let mut end = toks.len();
    while end > pos && matches!(toks.get(end - 1), Some(ForTok::Newline)) {
        end -= 1;
    }
    if end <= pos || unquoted_for_lit(toks.get(end - 1)?) != Some("done") {
        return None;
    }
    end -= 1;
    if end <= pos || !matches!(toks.get(end - 1), Some(ForTok::Semi | ForTok::Newline)) {
        return None;
    }
    end -= 1;
    while end > pos && matches!(toks.get(end - 1), Some(ForTok::Newline)) {
        end -= 1;
    }
    let body_toks = &toks[pos..end];
    if body_toks.is_empty() {
        return None;
    }
    let items_unsafe_unquoted = items.iter().any(|w| {
        w.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '*' | '?'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '~'
                        | '^'
                        | '#'
                        | '\\'
                        | '\''
                        | '"'
                        | ';'
                        | '&'
                        | '|'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '$'
                        | '`'
                        | '!'
                )
        })
    });
    type BodyCmd<'a> = (bool, Vec<&'a [ForPart]>, Vec<String>);
    let mut body_cmds: Vec<BodyCmd<'_>> = Vec::new();
    let mut cur_words: Vec<&[ForPart]> = Vec::new();
    let mut cur_redirs: Vec<String> = Vec::new();
    let mut after_pipe = false;
    let mut has_stderr_redir = false;
    for tok in body_toks {
        match tok {
            ForTok::Word { parts, quoted } => {
                if !quoted
                    && let [ForPart::Lit(s)] = parts.as_slice()
                    && matches!(
                        s.as_str(),
                        "for"
                            | "while"
                            | "until"
                            | "if"
                            | "then"
                            | "elif"
                            | "else"
                            | "fi"
                            | "case"
                            | "esac"
                            | "do"
                            | "done"
                            | "in"
                            | "function"
                            | "{"
                            | "}"
                    )
                {
                    return None;
                }
                let is_cmd_pos = cur_words.is_empty();
                for part in parts {
                    if let ForPart::Var { name, quoted: vq } = part
                        && (is_cmd_pos || name != ident || (!*vq && items_unsafe_unquoted))
                    {
                        return None;
                    }
                }
                cur_words.push(parts.as_slice());
            }
            ForTok::StderrNull => {
                if cur_words.is_empty() {
                    return None;
                }
                cur_redirs.push("/dev/null".to_owned());
                has_stderr_redir = true;
            }
            ForTok::StderrOut => {
                if cur_words.is_empty() {
                    return None;
                }
                has_stderr_redir = true;
            }
            ForTok::Semi | ForTok::Newline => {
                if cur_words.is_empty() {
                    if matches!(tok, ForTok::Semi) {
                        return None;
                    }
                    continue;
                }
                body_cmds.push((
                    after_pipe,
                    std::mem::take(&mut cur_words),
                    std::mem::take(&mut cur_redirs),
                ));
                after_pipe = false;
            }
            ForTok::AndAnd | ForTok::Pipe => {
                if cur_words.is_empty() {
                    return None;
                }
                body_cmds.push((
                    after_pipe,
                    std::mem::take(&mut cur_words),
                    std::mem::take(&mut cur_redirs),
                ));
                after_pipe = matches!(tok, ForTok::Pipe);
            }
        }
    }
    if cur_words.is_empty() {
        return None;
    }
    body_cmds.push((after_pipe, cur_words, cur_redirs));
    if items.len().checked_mul(body_cmds.len())? > 256 {
        return None;
    }
    let mut expanded = Vec::with_capacity(items.len() * body_cmds.len());
    for item in &items {
        for (pipe, words, redirs) in &body_cmds {
            if words
                .first()?
                .iter()
                .any(|part| matches!(part, ForPart::Var { .. }))
            {
                return None;
            }
            let mut argv = Vec::with_capacity(words.len());
            for word_parts in words {
                let mut rendered = String::new();
                for part in *word_parts {
                    match part {
                        ForPart::Lit(s) => rendered.push_str(s),
                        ForPart::Var { .. } => rendered.push_str(item),
                    }
                }
                argv.push(rendered);
            }
            let (cmd, args) = argv.split_first()?;
            let bin = cmd.rsplit('/').next().unwrap_or(cmd);
            if cmd.is_empty()
                || cmd == "cd"
                || cmd.contains('=')
                || matches!(
                    bin,
                    "env"
                        | "command"
                        | "builtin"
                        | "exec"
                        | "nohup"
                        | "nice"
                        | "time"
                        | "timeout"
                        | "xargs"
                        | "sh"
                        | "bash"
                        | "zsh"
                        | "dash"
                        | "ksh"
                        | "fish"
                        | "ash"
                )
            {
                return None;
            }
            expanded.push(shell_lex::StaticBucketCommand {
                after_pipe: *pipe,
                has_input_redir: false,
                has_output_redir: false,
                env_assigns: Vec::new(),
                command: cmd.clone(),
                args: args.to_vec(),
                redirects: redirs.clone(),
            });
        }
    }
    Some((expanded, has_stderr_redir))
}

#[cfg(test)]
pub(super) fn validate_read_path(raw: &str, root: &Root, dot: bool) -> Result<Option<String>> {
    bound_path(raw, root, &[], false, dot, false)
}

fn validate_path(
    raw: &str,
    root: &Root,
    dot: bool,
    write: bool,
    skill: bool,
    sh: &Shield,
) -> Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    require(!raw.is_empty() && !raw.chars().any(char::is_control))?;
    let c = root.path();
    if matches!(raw, "." | "./") || Path::new(raw) == c {
        require(dot)?;
        return Ok(None);
    }
    let t = dot.then(|| raw.strip_suffix('/')).flatten().unwrap_or(raw);
    let rel = if Path::new(t).is_absolute() {
        let s = Path::new(t).strip_prefix(c).ok().and_then(Path::to_str);
        s.ok_or(Error::Denied)?
    } else {
        require(!t.starts_with("../"))?;
        t.strip_prefix("./").unwrap_or(t)
    };
    if skill && core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
        if write {
            root.check_skill_target(rel)?;
        } else {
            root.read_skill(rel, sh).map_err(|_| Error::Denied)?;
        }
        return Ok(Some(rel.to_owned()));
    }
    require(!sensitive_operand(rel) && !tools::is_protected_workspace_metadata_path(rel))?;
    let bad = rel.split('/').any(|s| s.is_empty() || s.starts_with('.'));
    require(!rel.is_empty() && rel.len() <= 240 && !rel.chars().any(char::is_control) && !bad)?;
    let j = super::super::validate_safe_rel_path(c, rel)?;
    if let Ok(meta) = j.symlink_metadata() {
        require((!write || meta.is_file()) && (!meta.is_file() || meta.nlink() == 1))?;
    }
    check_contained(&j, c, sh)?;
    tools::check_ancestors_and_file(sh, rel, dot && j.is_dir()).map_err(|_| Error::Denied)?;
    Ok(Some(rel.to_owned()))
}

fn resolve_link(
    raw: &str,
    root: &Root,
    links: &[agent::live::LinkedNativeRoot],
) -> Result<PathBuf> {
    // Native approval accepts the unchanged argv. URI aliases are not OS paths.
    require(!raw.contains("://") && !raw.split('/').any(|s| s.ends_with(':')))?;
    let path = NativeBinding::workspace_path(Path::new(raw));
    use std::path::Component::ParentDir;
    if !path.components().any(|c| c == ParentDir) {
        return Ok(path.into_owned());
    }
    // Check the directory being left before folding. Only a single run of upward
    // steps may cross the gap between pinned roots, never an unverified detour.
    let joined = root.path().join(&path);
    let mut parts = joined.components().peekable();
    let mut prefix: PathBuf = parts.by_ref().take_while(|c| *c != ParentDir).collect();
    check_cwd_path(prefix.to_str().ok_or(Error::Denied)?, root, links, false)?;
    require(prefix.pop())?;
    while parts.next_if_eq(&ParentDir).is_some() {
        require(prefix.pop())?;
    }
    for part in parts {
        require(part != ParentDir)?;
        prefix.push(part);
    }
    require(prefix.starts_with(root.path()) || links.iter().any(|l| prefix.starts_with(&l.root)))?;
    Ok(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv_v410_sec8_03_each_write_path_is_checked_before_reuse() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let dir = tmp.path().canonicalize()?;
        let scope = crate::memory::WorkspaceScope::resolve(Some(&dir))?
            .id()
            .ok_or(Error::Invalid)?;
        let root = Root::from_verified(
            SessionId::new(fresh()),
            scope.into(),
            "gen".into(),
            crate::auth::workspace::fingerprint(&dir)?,
            dir,
        )?;
        std::fs::write(root.path().join("source"), "original")?;
        std::os::unix::fs::symlink("source", root.path().join("sym"))?;
        std::fs::hard_link(root.path().join("source"), root.path().join("hard"))?;
        std::fs::write(root.path().join(".hexignore"), "blocked.txt\n")?;
        let red = core::SecretRedactor::new();
        let ctx = action_intent::ParseCtx {
            root: &root,
            red: &red,
            linked_roots: &[],
            shell: true,
            skill: true,
        };
        let mut seed = 0x410803_u32;
        for bad in [
            ".env",
            ".git/config",
            ".hexagon/hooks.json",
            "sym",
            "hard",
            "blocked.txt",
            ".hexagon/skills/demo/SKILL.md",
            "delete.txt",
        ] {
            let mut batch = ["朝.txt", "暮.txt", bad];
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            batch.rotate_left((seed % 3) as usize);
            for _ in 0..3 {
                let changes: Vec<_> = batch
                    .iter()
                    .map(|&path| {
                        let kind = if path == "delete.txt" {
                            "delete"
                        } else {
                            "add"
                        };
                        serde_json::json!({"path":path,"kind":{"type":kind}})
                    })
                    .collect();
                let req = serde_json::json!({"item":{"type":"fileChange","changes":changes}});
                let op = ctx.parse(&req, true);
                if bad.ends_with("SKILL.md") || bad == "delete.txt" {
                    let Operation::DirectWrite(paths, _, destructive) = op? else {
                        return Err(Error::Invalid);
                    };
                    let skill = paths.iter().any(|path| tools::skill_operand(path));
                    assert_eq!(
                        write_review(&paths, true, skill, destructive, false, false),
                        (true, None)
                    );
                } else {
                    assert!(op.is_err(), "{batch:?} seed={seed}");
                }
                batch.rotate_left(1);
            }
        }
        Ok(())
    }

    #[test]
    fn inv_v410_sec8_03_05_batch_write_bucket_exclusions() {
        let one = vec!["one".into()];
        let batch = vec!["one".into(), "two".into()];
        let bucket = |paths: &[String], direct, skill, delete, edit, ask| {
            write_review(paths, direct, skill, delete, edit, ask).1
        };
        assert!(bucket(&one, false, false, false, false, false).is_some());
        assert!(bucket(&batch, true, false, false, false, false).is_some());
        assert!(bucket(&[], true, false, false, false, false).is_none());
        assert!(bucket(&batch, false, false, false, false, false).is_none());
        assert!(bucket(&one, false, false, false, true, false).is_none());
        assert!(bucket(&batch, true, false, true, false, false).is_none());
        assert!(bucket(&batch, true, false, false, false, true).is_none());
        assert!(bucket(&batch, true, true, false, false, false).is_none());
        let mut linked = vec!["one".into(), "/linked/two".into()];
        for _ in 0..2 {
            assert!(bucket(&linked, true, false, false, false, false).is_none());
            linked.reverse();
        }
    }

    #[test]
    fn inv_v410_sec4_04_busy_scm_admission_is_stale() -> Result<()> {
        let lock = std::sync::RwLock::new(());
        let writer = lock.write().map_err(|_| Error::Stopped)?;
        assert!(matches!(commit_admission(&lock), Err(Error::Stale)));
        drop(writer);
        drop(commit_admission(&lock)?);
        Ok(())
    }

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
        let Operation::DirectWrite(paths, _, false) =
            Operation::parse(&req, &root, &g, true, false)?
        else {
            return Err(Error::Invalid);
        };
        assert_eq!(paths, ["note"]);
        let path = paths[0].clone();
        let text = req["input"]["content"]
            .as_str()
            .ok_or(Error::Invalid)?
            .to_owned();
        let digest = w3_work::files::sha(&root.text(&path)?);
        assert_eq!(digest, core::sha256(old.as_bytes()).to_hex());
        inspect_write(&g, &path, &text, Some(&digest))?;
        let mut lock = root.lock(&path, &digest)?;
        root.prepare(&path, &text, &mut lock)?;
        root.replace(&path, &text, Some(&mut lock))?;
        assert_eq!(root.text(&path)?, "revised");
        Ok(())
    }
}
