//! DirectLlm trusted 4 coding primitives (`read_file`, `grep_files`, `apply_patch`,
//! `run_shell`) with `PrivacyShield`, `AutonomyPolicy` 4-level gating, Shadow Checkpoints,
//! lock-free debounced diagnostics, and zero per-tool LLM reviewer (Unhobbling U1).

pub mod approval_broker;
pub mod bash_tool;
pub mod diag_exec;
pub mod diag_parse;
#[cfg(test)]
mod diag_tests;
pub mod diagnostics;
pub mod fs_tools;
pub mod patch_tool;
pub mod schema;
pub mod shell_risk;

use super::*;
use crate::{spool::REDACTED_OMITTED_SUMMARY, transport::wire::w3_work::files};
use approval_broker::{ApprovalBroker, ApprovalRequestSpec};
use bash_tool::{classify_shell_risk, execute_run_shell, parse_shell_args};
use diagnostics::DiagnosticsCoordinator;
use fs_tools::{execute_grep_files, execute_read_file};
use hex_agent::live::{ToolCallExecution, ToolCallIntent};
use hex_core::{
    PrivacyShield, SecretRedactor, SessionPermissionMode as CoreMode,
    SessionPermissionPolicy as CorePolicy, ToolPermissionVerdict as Verdict, ToolRiskClass as Risk,
};
use patch_tool::{TurnShadowTracker, execute_apply_patch, parse_patch_args};
use std::{sync::mpsc, time::Duration};

pub(in crate::transport::wire::turns) use approval_broker::ApprovalBroker as LiveApprovalBroker;
pub use schema::{
    TOOL_APPLY_PATCH, TOOL_GREP_FILES, TOOL_READ_FILE, TOOL_RUN_SHELL, coding_tools, is_coding_tool,
};

/// Builds a `SecretRedactor` with the active HTTP provider secret registered as a canary.
pub fn redactor_with_canary(secret: &[u8]) -> SecretRedactor {
    let mut redactor = SecretRedactor::new();
    if !secret.is_empty()
        && let Ok(marker) = std::str::from_utf8(secret)
        && !marker.is_empty()
    {
        redactor.register_canary(marker);
    }
    redactor
}

/// Redacts secrets (including active HTTP `self.secret` canary) before text enters model context.
pub fn sanitize_for_model(raw: &str, secret: &[u8]) -> String {
    let redactor = redactor_with_canary(secret);
    let safe = if redactor.inspect(raw).is_ok() {
        raw.to_owned()
    } else {
        let redacted = redactor.redact_for_diagnostic(raw);
        if redactor.inspect(&redacted).is_ok() {
            redacted
        } else {
            return REDACTED_OMITTED_SUMMARY.to_owned();
        }
    };
    if !secret.is_empty() && safe.as_bytes().windows(secret.len()).any(|w| w == secret) {
        return REDACTED_OMITTED_SUMMARY.to_owned();
    }
    safe
}

/// Validates fail-closed `.hexignore` state, all ancestor directories, and the target entry.
pub(super) fn check_ancestors_and_file(
    shield: &PrivacyShield,
    rel_path: &str,
    is_dir: bool,
) -> std::result::Result<(), String> {
    if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
        return Err("PrivacyShield fail-closed: invalid .hexignore".to_owned());
    }
    if let Some((parent, _)) = rel_path.rsplit_once('/') {
        let mut ancestor = String::new();
        for seg in parent.split('/') {
            if !ancestor.is_empty() {
                ancestor.push('/');
            }
            ancestor.push_str(seg);
            if !shield.evaluate(&ancestor, true).is_allowed() {
                return Err(format!("Blocked by PrivacyShield: {ancestor}"));
            }
        }
    }
    if !shield.evaluate(rel_path, is_dir).is_allowed() {
        return Err(format!("Blocked by PrivacyShield: {rel_path}"));
    }
    Ok(())
}

pub(super) struct ToolExecCtx<'a> {
    pub rt: &'a Runtime,
    pub active: &'a Active,
    pub root: &'a files::Root,
    pub secret: &'a [u8],
    pub cancel: &'a TurnCancel,
    pub shadow: &'a TurnShadowTracker,
    pub diagnostics: &'a DiagnosticsCoordinator,
}

fn evaluate_policy(
    rt: &Runtime,
    active: &Active,
    tool_name: &'static str,
    risk: Risk,
) -> Result<(AutonomyTier, SessionPermissionMode, Verdict, bool)> {
    let sid = active.session_id.clone();
    let bid = active.summary.bot_id.clone();
    rt.store.db.call(move |db| {
        let session = SessionSummary::get(db, &sid)?;
        let bot = Bot::get(db, &bid)?;
        let global = settings::load(db)?.default_autonomy_tier;
        let requested = match session.permission_mode {
            SessionPermissionMode::ReadOnlyPlan => CoreMode::ReadOnlyPlan,
            SessionPermissionMode::ControlledApproval => CoreMode::ControlledApproval,
            SessionPermissionMode::WorkspaceAuto => CoreMode::WorkspaceAuto,
            SessionPermissionMode::FullAutonomy => CoreMode::FullAutonomy,
        };
        let mode = CorePolicy::new(approval::level(global), None).effective_mode(requested);
        let (tier, effective_mode) = match mode {
            CoreMode::ReadOnlyPlan => (AutonomyTier::L0, SessionPermissionMode::ReadOnlyPlan),
            CoreMode::ControlledApproval => {
                (AutonomyTier::L1, SessionPermissionMode::ControlledApproval)
            }
            CoreMode::WorkspaceAuto => (AutonomyTier::L2, SessionPermissionMode::WorkspaceAuto),
            CoreMode::FullAutonomy => (AutonomyTier::L3, SessionPermissionMode::FullAutonomy),
        };
        let bot_allows = matches!(
            (tool_name, bot.tool_permissions),
            (TOOL_READ_FILE | TOOL_GREP_FILES, _)
                | (TOOL_APPLY_PATCH, ToolPermissionProfile::StandardWorkspace)
                | (
                    TOOL_APPLY_PATCH,
                    ToolPermissionProfile::Custom {
                        allow_write: true,
                        ..
                    },
                )
                | (TOOL_RUN_SHELL, ToolPermissionProfile::StandardWorkspace)
                | (
                    TOOL_RUN_SHELL,
                    ToolPermissionProfile::Custom {
                        allow_shell: true,
                        ..
                    },
                )
        );
        // L0 strictly disables run_shell even for allowlisted read-only commands.
        let verdict = if tool_name == TOOL_RUN_SHELL && mode == CoreMode::ReadOnlyPlan {
            Verdict::DenyReadOnlyPlan
        } else {
            mode.evaluate_tool_risk(risk, false)
        };
        Ok((tier, effective_mode, verdict, bot_allows))
    })
}

fn emit_read_receipt(
    rt: &Runtime,
    active: &Active,
    call_id: &str,
    op: &str,
    target: &str,
    ok: bool,
) {
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: op.to_owned(),
        tier: ToolExecutionTier::ReadChip,
        status: if ok {
            ToolExecutionStatus::Committed
        } else {
            ToolExecutionStatus::Failed
        },
        summary: format!("{op} {target}"),
        digest: None,
        affected_target: Some(target.to_owned()),
        payload: Some(ToolReceiptPayload::Explore {
            op: op.to_owned(),
            path: Some(target.to_owned()),
            pattern: None,
            match_count: None,
            excerpt: None,
        }),
    };
    let a = active.clone();
    let _ = rt
        .store
        .db
        .write(move |db| a.publish_tool(db, receipt, None));
    rt.changes.notify();
}

fn requires_host_receipt(verdict: Verdict, risk: Risk) -> bool {
    verdict == Verdict::RequireHumanApproval
        || (verdict == Verdict::RequireScopedApproval && risk == Risk::CommandExec)
}

/// Dispatches one of the 4 trusted DirectLlm coding primitives with full security gating.
///
/// Called by `LiveHost::execute_tool` after `LiveTurn::http` has already dropped the HTTP
/// response socket, so human approval waits never pin an upstream connection and are
/// preempted immediately on `cancel.is_cancelled()`.
pub(super) fn dispatch_coding_tool(
    ctx: ToolExecCtx<'_>,
    approvals: &ApprovalBroker,
    call: ToolCallIntent,
) -> Result<ToolCallExecution> {
    match call.name.as_str() {
        TOOL_READ_FILE => {
            let target = call.args["rel_path"].as_str().unwrap_or("").to_owned();
            let exec = execute_read_file(&ctx, &call.args);
            emit_read_receipt(
                ctx.rt,
                ctx.active,
                &call.call_id,
                TOOL_READ_FILE,
                &target,
                !exec.is_error,
            );
            Ok(exec)
        }
        TOOL_GREP_FILES => {
            let target = call.args["query"].as_str().unwrap_or("").to_owned();
            let exec = execute_grep_files(&ctx, &call.args);
            emit_read_receipt(
                ctx.rt,
                ctx.active,
                &call.call_id,
                TOOL_GREP_FILES,
                &target,
                !exec.is_error,
            );
            Ok(exec)
        }
        TOOL_APPLY_PATCH => {
            let parsed = match parse_patch_args(&call.args) {
                Ok(p) => p,
                Err(msg) => {
                    return Ok(ToolCallExecution {
                        content: msg,
                        is_error: true,
                    });
                }
            };
            let (tier, effective_mode, verdict, bot_allows) =
                evaluate_policy(ctx.rt, ctx.active, TOOL_APPLY_PATCH, Risk::WorkspaceWrite)?;
            let target = parsed.rel_path.clone();
            let g_input = guardian::GuardianInput {
                session_id: &ctx.active.session_id,
                turn_id: &ctx.active.turn_id,
                tool_call_id: &call.call_id,
                mode: guardian::to_guardian_mode(effective_mode),
                tool_name: TOOL_APPLY_PATCH,
                command_or_target: &target,
                workspace_bound_ok: true,
                requires_host_receipt: verdict == Verdict::RequireHumanApproval,
                secret: ctx.secret,
                parent_cancel: ctx.cancel,
            };
            if !bot_allows || verdict == Verdict::DenyReadOnlyPlan {
                let _ = guardian::record_deterministic(
                    &ctx.rt.store,
                    &g_input,
                    GuardianVerdictKind::DenyPolicy,
                    "mutations forbidden in ReadOnlyPlan",
                );
                return Ok(ToolCallExecution {
                    content: "Denied by read-only autonomy policy (L0)".into(),
                    is_error: true,
                });
            }
            if verdict == Verdict::AutoAllow {
                return Ok(execute_apply_patch(&ctx, &call.call_id, &parsed));
            }
            let annotation = guardian::record_deterministic(
                &ctx.rt.store,
                &g_input,
                GuardianVerdictKind::EscalateNeedsYou,
                "workspace file patch requires human approval",
            );
            let requires_host_approval_receipt =
                requires_host_receipt(verdict, Risk::WorkspaceWrite);
            let (approval_id, approval_rx) = approvals.register(
                ctx.rt,
                ApprovalRequestSpec {
                    active: ctx.active,
                    scope_id: Some(&ctx.root.scope),
                    generation: Some(&ctx.root.generation),
                    call_id: &call.call_id,
                    tool_name: TOOL_APPLY_PATCH,
                    target: &target,
                    tier,
                    requires_host_approval_receipt,
                    high_severity: requires_host_approval_receipt,
                    guardian: Some(annotation),
                    mcp_min_autonomy: None,
                },
            )?;
            let decision = wait_for_approval(&approval_rx, ctx.cancel, approvals, &approval_id)?;
            match decision {
                ToolApprovalResolution::Rejected => Ok(ToolCallExecution {
                    content: "User denied tool execution".into(),
                    is_error: true,
                }),
                ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession => {
                    Ok(execute_apply_patch(&ctx, &call.call_id, &parsed))
                }
            }
        }
        TOOL_RUN_SHELL => {
            let parsed = match parse_shell_args(&call.args) {
                Ok(p) => p,
                Err(msg) => {
                    return Ok(ToolCallExecution {
                        content: msg,
                        is_error: true,
                    });
                }
            };
            let risk = classify_shell_risk(&parsed.command);
            let (tier, effective_mode, verdict, bot_allows) =
                evaluate_policy(ctx.rt, ctx.active, TOOL_RUN_SHELL, risk)?;
            let target = parsed.command.clone();
            let g_input = guardian::GuardianInput {
                session_id: &ctx.active.session_id,
                turn_id: &ctx.active.turn_id,
                tool_call_id: &call.call_id,
                mode: guardian::to_guardian_mode(effective_mode),
                tool_name: TOOL_RUN_SHELL,
                command_or_target: &target,
                workspace_bound_ok: true,
                requires_host_receipt: verdict == Verdict::RequireHumanApproval,
                secret: ctx.secret,
                parent_cancel: ctx.cancel,
            };
            if !bot_allows || verdict == Verdict::DenyReadOnlyPlan {
                let _ = guardian::record_deterministic(
                    &ctx.rt.store,
                    &g_input,
                    GuardianVerdictKind::DenyPolicy,
                    "shell execution forbidden in ReadOnlyPlan",
                );
                return Ok(ToolCallExecution {
                    content: "Denied by read-only autonomy policy (L0)".into(),
                    is_error: true,
                });
            }
            if verdict == Verdict::AutoAllow {
                let _ = guardian::record_deterministic(
                    &ctx.rt.store,
                    &g_input,
                    GuardianVerdictKind::AllowLowRisk,
                    "allowlisted read-only or full-autonomy workspace command",
                );
                return Ok(execute_run_shell(&ctx, &call.call_id, &parsed));
            }
            let outcome = guardian::review_live_tool(ctx.rt, &g_input);
            if outcome.deny_hard {
                return Ok(ToolCallExecution {
                    content: format!("Denied by policy: {}", outcome.annotation.risk_note),
                    is_error: true,
                });
            }
            if outcome.allow_without_approval {
                if ctx.cancel.is_cancelled() {
                    return Err(Error::Stale);
                }
                return Ok(execute_run_shell(&ctx, &call.call_id, &parsed));
            }
            if ctx.cancel.is_cancelled() {
                return Err(Error::Stale);
            }
            let requires_host_approval_receipt = requires_host_receipt(verdict, risk);
            let (approval_id, approval_rx) = approvals.register(
                ctx.rt,
                ApprovalRequestSpec {
                    active: ctx.active,
                    scope_id: Some(&ctx.root.scope),
                    generation: Some(&ctx.root.generation),
                    call_id: &call.call_id,
                    tool_name: TOOL_RUN_SHELL,
                    target: &target,
                    tier,
                    requires_host_approval_receipt,
                    high_severity: requires_host_approval_receipt
                        || risk == Risk::DestructiveMutation
                        || outcome.annotation.verdict == GuardianVerdictKind::DenyPolicy,
                    guardian: Some(outcome.annotation),
                    mcp_min_autonomy: None,
                },
            )?;
            let decision = wait_for_approval(&approval_rx, ctx.cancel, approvals, &approval_id)?;
            match decision {
                ToolApprovalResolution::Rejected => Ok(ToolCallExecution {
                    content: "User denied tool execution".into(),
                    is_error: true,
                }),
                ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession => {
                    Ok(execute_run_shell(&ctx, &call.call_id, &parsed))
                }
            }
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn wait_for_approval(
    rx: &mpsc::Receiver<ToolApprovalResolution>,
    cancel: &TurnCancel,
    broker: &ApprovalBroker,
    approval_id: &ToolApprovalId,
) -> Result<ToolApprovalResolution> {
    loop {
        if cancel.is_cancelled() {
            broker.remove(approval_id);
            return Err(Error::Stale);
        }
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(res) => {
                broker.remove(approval_id);
                return if cancel.is_cancelled() {
                    Err(Error::Stale)
                } else {
                    Ok(res)
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                broker.remove(approval_id);
                return Err(Error::Stale);
            }
        }
    }
}
