//! DirectLlm trusted ADE coding primitives (`read_file`, `list_dir`, `find_files`,
//! `grep_files`, `apply_patch`, `run_shell`, `proc_*`, `hex_browser_*`, `plan_update_step`)
//! with `PrivacyShield`, `AutonomyPolicy` 4-level gating, Shadow Checkpoints, lock-free
//! debounced diagnostics, and zero per-tool LLM reviewer (Unhobbling U1).

pub mod approval_broker;
pub mod bash_tool;
pub mod browser_tools;
pub mod diag_exec;
pub mod diag_parse;
#[cfg(test)]
mod diag_tests;
pub mod diagnostics;
pub mod fs_tools;
pub mod patch_tool;
pub mod plan_tools;
pub mod proc_tools;
pub(super) mod readonly_inspect;
pub mod schema;
pub mod shell_lex;
pub mod shell_risk;

/// Titles and stdin filters grant no path authority. Each reader must name only skills.
pub(crate) fn workspace_skill_reader(cmd: &str) -> bool {
    let Some(segs) = shell_lex::lex_static_bucket_tokens(cmd) else {
        return false;
    };
    if cmd.contains(['<', '>']) || cmd.contains("||") {
        return false;
    }
    let mut read = false;
    for s in &segs {
        let bin = shell_risk::std_bin(&s.command);
        let Some(paths) = shell_risk::inspection_paths(s) else {
            return false;
        };
        if !s.env_assigns.is_empty()
            || !s.redirects.is_empty()
            || bin == "rg" && s.args.iter().any(|a| a == "--files")
        {
            return false;
        }
        if !s.after_pipe && matches!(bin, "echo" | "printf") {
            continue;
        }
        if !matches!(
            bin,
            "cat" | "head" | "tail" | "wc" | "nl" | "sed" | "rg" | "grep"
        ) {
            return false;
        }
        if s.after_pipe {
            if !paths.is_empty() {
                return false;
            }
        } else {
            if paths.is_empty()
                || paths
                    .iter()
                    .any(|p| p.starts_with("././") || !skill_operand(p))
            {
                return false;
            }
            read = true;
        }
    }
    read
}

pub(in crate::transport::wire::turns::live) fn skill_operand(path: &str) -> bool {
    let rel = path.find("/.hexagon/").map_or(path, |i| &path[i + 1..]);
    hex_core::privacy_shield::is_safe_workspace_skill_path(rel, false)
}

pub(in crate::transport::wire::turns::live) fn skill_discovery_operand(path: &str) -> bool {
    if path.is_empty()
        || path.contains("//")
        || path.starts_with("././")
        || path.starts_with('~')
        || path.contains(['$', '`'])
        || path.split('/').any(|p| p == "..")
    {
        return false;
    }
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    let norm = trimmed.strip_prefix("./").unwrap_or(trimmed);
    norm == ".hexagon/skills" || norm.ends_with("/.hexagon/skills")
}

/// Strictly allowlists read-only directory discovery of `.hexagon/skills` without
/// revealing arbitrary non-`SKILL.md` files under `<skill-dir>/*` or `.hexagon/*`.
pub(crate) fn workspace_skill_discovery(cmd: &str) -> bool {
    let Some(segs) = shell_lex::lex_static_bucket_tokens(cmd) else {
        return false;
    };
    if cmd.contains(['<', '>']) || cmd.contains("||") || segs.is_empty() {
        return false;
    }
    let mut discovered = false;
    for s in &segs {
        let bin = shell_risk::std_bin(&s.command);
        let Some(paths) = shell_risk::inspection_paths(s) else {
            return false;
        };
        if !s.env_assigns.is_empty() || !s.redirects.is_empty() {
            return false;
        }
        if s.after_pipe {
            if !matches!(bin, "sort" | "uniq" | "head" | "tail" | "wc") || !paths.is_empty() {
                return false;
            }
            continue;
        }
        if paths.is_empty() || paths.iter().any(|p| !skill_discovery_operand(p)) {
            return false;
        }
        let ok = match bin {
            "ls" => {
                let mut dd = false;
                s.args.iter().all(|a| {
                    if !dd && a == "--" {
                        dd = true;
                        true
                    } else if dd || !a.starts_with('-') {
                        true
                    } else if a == "--recursive" {
                        false
                    } else if a.starts_with("--") {
                        true
                    } else {
                        !a[1..].contains('R')
                    }
                })
            }
            "find" => is_safe_skill_discovery_find(&s.args),
            "rg" => is_safe_skill_discovery_rg(&s.args),
            _ => false,
        };
        if !ok {
            return false;
        }
        discovered = true;
    }
    discovered
}

pub(super) fn is_safe_skill_discovery_find(args: &[String]) -> bool {
    let mut it = args.iter().map(String::as_str).peekable();
    while it.next_if(|a| matches!(*a, "-P" | "-E" | "-x")).is_some() {}
    let mut dirs = 0usize;
    while let Some(p) = it.next_if(|a| !a.starts_with('-') && *a != "!") {
        if !skill_discovery_operand(p) {
            return false;
        }
        dirs += 1;
    }
    if dirs == 0 {
        return false;
    }
    let (mut has_name_skill, mut maxdepth, mut type_arg, mut seen_print) =
        (false, None::<&str>, None::<&str>, false);
    while let Some(arg) = it.next() {
        if seen_print {
            return false;
        }
        match arg {
            "-name" => {
                if it.next() != Some("SKILL.md") {
                    return false;
                }
                has_name_skill = true;
            }
            "-type" => {
                let Some(t @ ("f" | "d")) = it.next() else {
                    return false;
                };
                if type_arg.replace(t).is_some_and(|prev| prev != t) {
                    return false;
                }
            }
            "-maxdepth" => {
                let Some(d @ ("1" | "2")) = it.next() else {
                    return false;
                };
                if maxdepth.replace(d).is_some_and(|prev| prev != d) {
                    return false;
                }
            }
            "-mindepth" => {
                if !matches!(it.next(), Some("1" | "2")) {
                    return false;
                }
            }
            "-print" => {
                let filtered = (has_name_skill && type_arg != Some("d"))
                    || (!has_name_skill && maxdepth == Some("1") && type_arg != Some("f"));
                if !filtered {
                    return false;
                }
                seen_print = true;
            }
            _ => return false,
        }
    }
    (has_name_skill && type_arg != Some("d"))
        || (!has_name_skill && maxdepth == Some("1") && type_arg != Some("f"))
}

fn is_safe_skill_discovery_rg(args: &[String]) -> bool {
    const ALLOWED_GLOBS: &[&str] = &["SKILL.md", "*/SKILL.md", "**/SKILL.md"];
    let (mut has_files, mut globs, mut dd, mut dirs) = (false, 0usize, false, 0usize);
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if !dd && a == "--" {
            dd = true;
            continue;
        }
        if !dd && a.starts_with('-') {
            match a {
                "--files" => has_files = true,
                "--color=never" => {}
                "-g" | "--glob" => {
                    let Some(val) = it.next() else { return false };
                    if !ALLOWED_GLOBS.contains(&val) {
                        return false;
                    }
                    globs += 1;
                }
                "--max-depth" => {
                    if !matches!(it.next(), Some("1" | "2")) {
                        return false;
                    }
                }
                "--sort" | "--sortr" => {
                    if it.next().is_none() {
                        return false;
                    }
                }
                _ if a.starts_with("-g") && a.len() > 2 => {
                    if !ALLOWED_GLOBS.contains(&&a[2..]) {
                        return false;
                    }
                    globs += 1;
                }
                _ if a.starts_with("--glob=") => {
                    if !ALLOWED_GLOBS.contains(&&a["--glob=".len()..]) {
                        return false;
                    }
                    globs += 1;
                }
                _ if a.starts_with("--max-depth=") => {
                    if !matches!(&a["--max-depth=".len()..], "1" | "2") {
                        return false;
                    }
                }
                _ => return false,
            }
        } else {
            if !skill_discovery_operand(a) {
                return false;
            }
            dirs += 1;
        }
    }
    has_files && globs >= 1 && dirs >= 1
}

// Called only after physical validation. An absolute sink inside a writable linked root
// has the same risk as a relative workspace sink. Keep every other escalation.
pub(crate) fn bound_command_risk(cmd: &str, links: &[hex_agent::live::LinkedNativeRoot]) -> Risk {
    if shell_risk::is_destructive(cmd, links) {
        Risk::DestructiveMutation
    } else {
        Risk::CommandExec
    }
}

use super::*;
use crate::{spool::REDACTED_OMITTED_SUMMARY, transport::wire::w3_work::files};
use approval_broker::{
    ApprovalBroker, ApprovalRequestSpec, SessionGrantBucket, find_reusable_session_grant,
    publish_reused_session_grant,
};
use bash_tool::{classify_shell_risk, execute_run_shell, parse_shell_args};
use browser_tools::{
    AdeBrowserGateway, BrowserInvokeRequest, TOOL_BROWSER_DIAGNOSTICS, TOOL_BROWSER_INTERACT,
    TOOL_BROWSER_NAVIGATE, TOOL_BROWSER_OPEN, TOOL_BROWSER_SNAPSHOT,
};
use diagnostics::DiagnosticsCoordinator;
use fs_tools::{execute_find_files, execute_grep_files, execute_list_dir, execute_read_file};
use hex_agent::live::{ToolCallExecution, ToolCallIntent};
use hex_core::{
    PrivacyShield, SecretRedactor, SessionPermissionMode as CoreMode,
    ToolPermissionVerdict as Verdict, ToolRiskClass as Risk, patch_engine::PatchApproval,
};
use patch_tool::{TurnShadowTracker, execute_apply_patch, parse_patch_args};
use plan_tools::{TOOL_PLAN_UPDATE_STEP, execute_plan_update_step};
use proc_tools::{
    TOOL_PROC_LIST_PORTS, TOOL_PROC_READ_LOG, TOOL_PROC_START, TOOL_PROC_STOP,
    execute_proc_list_ports, execute_proc_read_log, execute_proc_start, execute_proc_stop,
    parse_proc_start_args, parse_proc_stop_args,
};
use std::{sync::mpsc, time::Duration};

pub(in crate::transport::wire::turns) use approval_broker::ApprovalBroker as LiveApprovalBroker;
pub use schema::{
    TOOL_APPLY_PATCH, TOOL_FIND_FILES, TOOL_GREP_FILES, TOOL_HEX_SESSION_POLICY_SET,
    TOOL_HEX_SESSION_ROTATE, TOOL_LIST_DIR, TOOL_READ_FILE, TOOL_RUN_SHELL, coding_tools,
    is_coding_tool, is_session_control_tool, session_control_tools,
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

pub(super) fn is_protected_workspace_metadata_path(path: &str) -> bool {
    path.split(['/', '\\', '=']).any(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            ".hexagon" | ".hexignore" | ".git" | ".env" | ".mcp.json" | ".ssh"
        ) || hex_core::is_builtin_high_risk_segment(s)
    })
}

/// Validates fail-closed `.hexignore` state, all ancestor directories, and the target entry.
/// Never echoes blocked or restricted filenames in error messages (`INV-ADE-04`).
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
                return Err("Blocked by PrivacyShield".to_owned());
            }
        }
    }
    if !shield.evaluate(rel_path, is_dir).is_allowed() {
        return Err("Blocked by PrivacyShield".to_owned());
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
    pub emitted_receipts: &'a std::sync::Arc<std::sync::Mutex<Vec<ToolReceiptSummary>>>,
}

pub(super) fn record_emitted_receipt(
    collector: &std::sync::Mutex<Vec<ToolReceiptSummary>>,
    receipt: ToolReceiptSummary,
) {
    let Ok(mut list) = collector.lock() else {
        return;
    };
    if let Some(slot) = list.iter_mut().find(|r| r.call_id == receipt.call_id) {
        *slot = receipt;
    } else {
        list.push(receipt);
    }
}

fn evaluate_policy(
    rt: &Runtime,
    active: &Active,
    tool_name: &'static str,
    risk: Risk,
    is_push_or_hook: bool,
) -> Result<(AutonomyTier, SessionPermissionMode, CoreMode, Verdict, bool)> {
    let sid = active.session_id.clone();
    let bid = active.summary.bot_id.clone();
    let route = (
        active.summary.backend_id.clone(),
        active.summary.model_id.clone(),
    );
    let tid = active.turn_id.clone();
    rt.store.db.call(move |db| {
        let bot = Bot::get(db, &bid)?;
        if let Some(wave) = CoordinatorWaveState::find(db, &sid)?
            && let Some(p) = wave.batch.iter().find(|p| p.turn.as_ref() == Some(&tid))
        {
            require(p.bot == bid && p.bot_rev == bot.soul.soul_rev)?;
        }
        let mode = approval::turn_mode(db, &sid, &bot, Some((&route.0, &route.1)))?;
        let effective_mode = approval::from_core_mode(mode);
        let tier = approval::tier(mode);
        let bot_allows = matches!(
            (tool_name, bot.tool_permissions),
            (
                TOOL_READ_FILE
                    | TOOL_LIST_DIR
                    | TOOL_FIND_FILES
                    | TOOL_GREP_FILES
                    | TOOL_PROC_READ_LOG
                    | TOOL_PROC_LIST_PORTS
                    | TOOL_BROWSER_SNAPSHOT
                    | TOOL_BROWSER_DIAGNOSTICS
                    | TOOL_PLAN_UPDATE_STEP,
                _,
            ) | (
                TOOL_APPLY_PATCH
                    | TOOL_BROWSER_OPEN
                    | TOOL_BROWSER_NAVIGATE
                    | TOOL_BROWSER_INTERACT,
                ToolPermissionProfile::StandardWorkspace,
            ) | (
                TOOL_APPLY_PATCH
                    | TOOL_BROWSER_OPEN
                    | TOOL_BROWSER_NAVIGATE
                    | TOOL_BROWSER_INTERACT,
                ToolPermissionProfile::Custom {
                    allow_write: true,
                    ..
                },
            ) | (
                TOOL_RUN_SHELL | TOOL_PROC_START | TOOL_PROC_STOP,
                ToolPermissionProfile::StandardWorkspace,
            ) | (
                TOOL_RUN_SHELL | TOOL_PROC_START | TOOL_PROC_STOP,
                ToolPermissionProfile::Custom {
                    allow_shell: true,
                    ..
                },
            )
        );
        // L0 strictly disables shell, managed process mutations, and browser interaction.
        let verdict = if mode == CoreMode::ReadOnlyPlan
            && matches!(
                tool_name,
                TOOL_RUN_SHELL
                    | TOOL_PROC_START
                    | TOOL_PROC_STOP
                    | TOOL_APPLY_PATCH
                    | TOOL_BROWSER_INTERACT
            ) {
            Verdict::DenyReadOnlyPlan
        } else {
            mode.evaluate_tool_risk(risk, is_push_or_hook)
        };
        Ok((tier, effective_mode, mode, verdict, bot_allows))
    })
}

fn emit_read_receipt(ctx: &ToolExecCtx<'_>, call_id: &str, op: &str, target: &str, ok: bool) {
    let safe_target = if ok { target } else { "[redacted]" };
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: op.to_owned(),
        tier: ToolExecutionTier::ReadChip,
        status: if ok {
            ToolExecutionStatus::Committed
        } else {
            ToolExecutionStatus::Failed
        },
        summary: format!("{op} {safe_target}"),
        digest: None,
        affected_target: Some(safe_target.to_owned()),
        payload: Some(ToolReceiptPayload::Explore {
            op: op.to_owned(),
            path: ok.then(|| target.to_owned()),
            pattern: None,
            match_count: None,
            excerpt: None,
        }),
    };
    record_emitted_receipt(ctx.emitted_receipts, receipt.clone());
    let a = ctx.active.clone();
    let _ = ctx
        .rt
        .store
        .db
        .write(move |db| a.publish_tool(db, receipt, None));
    ctx.rt.changes.notify();
}

fn execute_browser_tool(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    tool_name: &str,
    args: &serde_json::Value,
    mode: CoreMode,
) -> ToolCallExecution {
    let gw = AdeBrowserGateway::global();
    let _ = gw.ensure_session_bound(
        ctx.active.session_id.clone(),
        ctx.root.scope.clone(),
        ctx.root.generation.clone(),
    );
    let res = gw.invoke(&BrowserInvokeRequest {
        session_id: &ctx.active.session_id,
        workspace_scope_id: &ctx.root.scope,
        generation: &ctx.root.generation,
        mode,
        tool_name,
        args,
        secret: ctx.secret,
    });
    let ok = res.is_ok();
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: tool_name.to_owned(),
        tier: if tool_name == TOOL_BROWSER_INTERACT {
            ToolExecutionTier::WriteOrCommandCard
        } else {
            ToolExecutionTier::ReadChip
        },
        status: if ok {
            ToolExecutionStatus::Committed
        } else {
            ToolExecutionStatus::Failed
        },
        summary: format!("{tool_name} ({})", if ok { "ok" } else { "denied" }),
        digest: None,
        affected_target: None,
        payload: None,
    };
    record_emitted_receipt(ctx.emitted_receipts, receipt.clone());
    let active = ctx.active.clone();
    let _ = ctx
        .rt
        .store
        .db
        .write(move |db| active.publish_tool(db, receipt, None));
    ctx.rt.changes.notify();
    match res {
        Ok(content) => ToolCallExecution {
            content,
            is_error: false,
        },
        Err(err) => ToolCallExecution {
            content: sanitize_for_model(
                &format!("Browser tool blocked (fail-closed): {err}"),
                ctx.secret,
            ),
            is_error: true,
        },
    }
}

fn requires_host_receipt(verdict: Verdict, risk: Risk) -> bool {
    verdict == Verdict::RequireHumanApproval
        || (verdict == Verdict::RequireScopedApproval && risk == Risk::CommandExec)
}

pub(super) fn path_contained(
    joined: &std::path::Path,
    canon: &std::path::Path,
    sh: &PrivacyShield,
    no_dot: bool,
) -> bool {
    use std::{io::ErrorKind, path::Component};
    let Ok(tail) = joined.strip_prefix(canon) else {
        return false;
    };
    let mut path = canon.to_owned();
    let mut missing = false;
    for part in tail.components() {
        let Component::Normal(segment) = part else {
            return false;
        };
        path.push(segment);
        if !missing {
            match path.symlink_metadata() {
                Ok(_) => {
                    let Ok(resolved) = path.canonicalize() else {
                        return false;
                    };
                    path = resolved;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => missing = true,
                Err(_) => return false,
            }
        }
        let Some(rel) = path
            .strip_prefix(canon)
            .ok()
            .and_then(std::path::Path::to_str)
        else {
            return false;
        };
        if !rel.is_empty()
            && ((no_dot && rel.split('/').any(|s| s.starts_with('.')))
                || check_ancestors_and_file(sh, rel, !missing && path.is_dir()).is_err())
        {
            return false;
        }
    }
    true
}

fn valid_shell_path(raw: &str, canon: &std::path::Path, sh: &PrivacyShield, dot: bool) -> bool {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return false;
    }
    if matches!(raw, "." | "./") || std::path::Path::new(raw) == canon {
        return dot;
    }
    let t = if dot {
        raw.strip_suffix('/').unwrap_or(raw)
    } else {
        raw
    };
    let rel = if std::path::Path::new(t).is_absolute() {
        let Some(s) = std::path::Path::new(t)
            .strip_prefix(canon)
            .ok()
            .and_then(std::path::Path::to_str)
        else {
            return false;
        };
        s
    } else if t.starts_with("../") || t.starts_with('~') {
        return false;
    } else {
        t.strip_prefix("./").unwrap_or(t)
    };
    let bad = rel
        .split('/')
        .any(|s| s.is_empty() || s.starts_with('.') || hex_core::is_builtin_high_risk_segment(s));
    let j = canon.join(rel);
    !rel.is_empty()
        && rel.len() <= 240
        && !bad
        && path_contained(&j, canon, sh, true)
        && check_ancestors_and_file(sh, rel, dot && j.is_dir()).is_ok()
}

fn check_ancestors_only(full: &str, sh: &PrivacyShield) -> bool {
    let segs: Vec<&str> = full.split(['/', '\\']).collect();
    if segs
        .iter()
        .any(|s| hex_core::is_builtin_high_risk_segment(s))
    {
        return false;
    }
    let mut anc = String::new();
    for seg in segs.iter().take(segs.len().saturating_sub(1)) {
        if seg.is_empty() || seg.starts_with('.') {
            return false;
        }
        if !anc.is_empty() {
            anc.push('/');
        }
        anc.push_str(seg);
        if !sh.evaluate(&anc, true).is_allowed() {
            return false;
        }
    }
    true
}

fn check_shell_rel(
    rel: &str,
    base: &std::path::Path,
    canon: &std::path::Path,
    sh: &PrivacyShield,
) -> std::result::Result<bool, ()> {
    if rel
        .split(['/', '\\'])
        .any(hex_core::is_builtin_high_risk_segment)
    {
        return Err(());
    }
    let full = match base
        .strip_prefix(canon)
        .ok()
        .and_then(std::path::Path::to_str)
    {
        Some(p) if !p.is_empty() => format!("{p}/{rel}"),
        _ => rel.to_owned(),
    };
    let j = base.join(rel);
    match sh.evaluate(&full, false) {
        hex_core::PrivacyDecision::Allowed => (check_ancestors_and_file(sh, &full, false).is_ok()
            && path_contained(&j, canon, sh, true))
        .then_some(true)
        .ok_or(()),
        hex_core::PrivacyDecision::Blocked(hex_core::PrivacyBlockReason::InvalidPath) => {
            if rel.contains(['/', '\\']) || j.exists() || j.symlink_metadata().is_ok() {
                (check_ancestors_only(&full, sh) && path_contained(&j, canon, sh, true))
                    .then_some(true)
                    .ok_or(())
            } else {
                Ok(false)
            }
        }
        hex_core::PrivacyDecision::Blocked(_) => Err(()),
    }
}

pub(in crate::transport::wire::turns::live) fn is_dangerous_bucket_env(assign: &str) -> bool {
    let n = assign
        .split_once('=')
        .map_or(assign, |(k, _)| k)
        .to_ascii_uppercase();
    matches!(
        n.as_str(),
        "PATH"
            | "MAKEFLAGS"
            | "GNUMAKEFLAGS"
            | "IFS"
            | "ENV"
            | "BASH_ENV"
            | "ZDOTDIR"
            | "FPATH"
            | "CDPATH"
            | "PROMPT_COMMAND"
            | "SHELLOPTS"
            | "BASHOPTS"
            | "HTTP_PROXY"
            | "HTTPS_PROXY"
            | "ALL_PROXY"
            | "NO_PROXY"
            | "EDITOR"
            | "VISUAL"
            | "PAGER"
            | "BROWSER"
    ) || [
        "LD_", "DYLD_", "PYTHON", "NODE_", "RUBY", "PERL", "GIT_", "CARGO_", "RUSTC", "SSH_",
        "SSL_", "CURL_",
    ]
    .iter()
    .any(|p| n.starts_with(p))
}

// An unrecognized option in a reader may supply an output sink or run another program.
// It must not fall back to a scoped shell grant when the read proof fails.
pub(super) fn unsafe_inspection_options(seg: &shell_lex::StaticBucketCommand) -> bool {
    let bin = seg.command.rsplit('/').next().unwrap_or_default();
    if !matches!(
        bin,
        "sort"
            | "ls"
            | "du"
            | "uniq"
            | "diff"
            | "shasum"
            | "sha256sum"
            | "tree"
            | "rg"
            | "grep"
            | "file"
            | "find"
            | "printf"
    ) {
        return false;
    }
    let mut command = seg.clone();
    command.redirects.clear();
    command.env_assigns.clear();
    // Labelled formats go through the existing direct-command literal checks.
    if bin == "printf"
        && let Some(fmt) = command.args.first_mut()
        && let Some((label, value)) = fmt.split_once('=')
        && !label.is_empty()
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        *fmt = value.to_owned();
    }
    shell_risk::inspection_paths(&command).is_none()
}

fn requires_command_review(head: &str, args: &[String]) -> bool {
    let has = |list: &str| {
        args.iter()
            .any(|a| list.split_ascii_whitespace().any(|v| a == v))
    };
    let option = |flag: &str| {
        args.iter()
            .any(|a| a == flag || a.strip_prefix(flag).is_some_and(|v| v.starts_with('=')))
    };
    let short = |flag: char| {
        args.iter().any(|a| {
            a.strip_prefix('-')
                .is_some_and(|v| !v.starts_with('-') && v.contains(flag))
        })
    };
    match head {
        "make" | "gmake" => {
            short('E')
                || option("--eval")
                || args.iter().any(|a| {
                    let key = a
                        .split_once('=')
                        .map(|(k, _)| k.trim_end_matches([':', '+', '?', '!']).trim());
                    matches!(key, Some("SHELL" | "MAKE" | "MAKEFLAGS" | "GNUMAKEFLAGS"))
                        || matches!(a.as_str(), "SHELL" | "MAKE" | "MAKEFLAGS" | "GNUMAKEFLAGS")
                        || a.starts_with("install")
                        || a == "uninstall"
                })
        }
        "cargo" => has("publish install uninstall login logout owner yank"),
        "npm" | "pnpm" | "yarn" | "bun" => {
            has("publish unpublish install login logout adduser token global")
                || short('g')
                || option("--global")
                || option("--location")
                || option("--eval")
        }
        "npx" => true,
        "go" => has("install") || option("-exec") || option("--exec"),
        "swift" => args.iter().any(|a| {
            a.strip_prefix("--configuration=")
                .is_some_and(|v| !matches!(v, "debug" | "release"))
        }),
        "uv" => has("publish") || has("tool") && has("install"),
        "mvn" => args
            .iter()
            .any(|a| a.split(':').any(|p| p.starts_with("deploy"))),
        "gradle" => args
            .iter()
            .any(|a| a.split(':').any(|p| p.starts_with("publish"))),
        "just" => option("--evaluate"),
        h if h.starts_with("python") => args.iter().enumerate().any(|(i, a)| {
            a.strip_prefix('-')
                .is_some_and(|v| !v.starts_with('-') && v.contains('m'))
                && (a != "-m"
                    || !matches!(
                        args.get(i + 1).map(String::as_str),
                        Some(
                            "pytest"
                                | "unittest"
                                | "doctest"
                                | "mypy"
                                | "ruff"
                                | "flake8"
                                | "black"
                                | "isort"
                                | "py_compile"
                                | "compileall"
                                | "json.tool"
                        )
                    ))
        }),
        _ => false,
    }
}

pub(super) fn go_package_pattern(c: &shell_lex::StaticBucketCommand) -> bool {
    shell_risk::std_bin(&c.command) == "go"
        && matches!(c.args.first().map(String::as_str), Some("test" | "vet"))
        && c.args.iter().any(|a| a == "./...")
}

fn is_safe_interp_version_probe(bin: &str, flag: &str) -> bool {
    match bin {
        "node" | "bun" | "ruby" | "perl" | "php" | "ts-node" => matches!(flag, "--version" | "-v"),
        "lua" => flag == "-v",
        "swift" | "tsx" => flag == "--version",
        "python" | "python2" | "python3" | "deno" => matches!(flag, "--version" | "-V"),
        _ => {
            bin.strip_prefix("python3.")
                .is_some_and(readonly_inspect::digits)
                && matches!(flag, "--version" | "-V")
        }
    }
}

fn is_safe_git_bucket_args(mut args: &[String]) -> bool {
    if args.iter().any(|a| a.starts_with("--config-env")) {
        return false;
    }
    let overrides = args.iter().any(|a| a.starts_with("-c"));
    while let [flag, value, rest @ ..] = args {
        match flag.as_str() {
            "--no-pager" => {
                args = &args[1..];
                continue;
            }
            "-C" if !value.is_empty() && !value.starts_with('-') => {}
            "-c" if matches!(
                value.to_ascii_lowercase().as_str(),
                "core.quotepath=false"
                    | "core.quotepath=true"
                    | "color.ui=never"
                    | "color.ui=false"
                    | "color.ui=always"
                    | "color.ui=auto"
                    | "color.status=never"
                    | "color.status=false"
                    | "color.diff=never"
                    | "color.diff=false"
                    | "i18n.logoutputencoding=utf-8"
            ) => {}
            _ => break,
        }
        args = rest;
    }
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    // Never upgrade a failed read proof to an automatic grant via a looser option parser.
    match sub.as_str() {
        "commit" => {
            !overrides
                && !rest.iter().any(|s| {
                    if s.starts_with("--") {
                        s.starts_with("--no-v") && "--no-verify".starts_with(s.as_str())
                    } else {
                        s.strip_prefix('-').is_some_and(|flags| flags.contains('n'))
                    }
                })
        }
        "show" => false, // Only the native read proof checks the object type.
        "status" | "diff" | "log" | "branch" | "rev-parse" => {
            let mut paths = Vec::new();
            readonly_inspect::git_args(sub, rest, &mut paths).is_some()
                && (sub != "diff" || paths.is_empty())
        }
        "ls-files" if overrides => rest.iter().all(|arg| {
            shell_risk::has_word(
                "--cached --modified --others --exclude-standard --stage -s -z --",
                arg,
            ) || !arg.is_empty() && !arg.starts_with('-')
        }),
        _ => !overrides && !sub.starts_with('-'),
    }
}

fn is_allowed_bucket_commands(cmds: &[shell_lex::StaticBucketCommand]) -> bool {
    const DENIED_HEADS: &str = ". source nc ncat netcat ssh scp sftp socat telnet ftp rsync curl wget http httpie dig nslookup host ping \
sh bash zsh dash ksh fish csh tcsh eval exec env xargs nohup sudo su doas osascript command builtin time nice timeout gtimeout chroot stdbuf caffeinate awk gawk nawk mawk";
    let any_out_redir = cmds.iter().any(|c| c.has_output_redir);
    !cmds.is_empty()
        && cmds.iter().all(|c| {
            let h = shell_risk::std_bin(&c.command).to_ascii_lowercase();
            if unsafe_inspection_options(c)
                || c.env_assigns.iter().any(|e| is_dangerous_bucket_env(e))
                || h.is_empty()
                || h.contains(['/', '\\'])
                || requires_command_review(&h, &c.args)
                || c.args.iter().any(|a| a.contains("./...")) && !go_package_pattern(c)
            {
                return false;
            }
            if DENIED_HEADS.split(' ').any(|b| b == h) {
                return false;
            }
            let interp = matches!(
                h.as_str(),
                "python"
                    | "python3"
                    | "python2"
                    | "node"
                    | "deno"
                    | "bun"
                    | "ruby"
                    | "perl"
                    | "php"
                    | "lua"
                    | "swift"
                    | "tsx"
                    | "ts-node"
            ) || ["python", "ruby", "perl", "php", "lua"].iter().any(|p| {
                h.strip_prefix(p).is_some_and(|r| {
                    !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                })
            });
            if interp {
                if c.after_pipe
                    || c.has_input_redir
                    || any_out_redir
                    || c.args.iter().any(|a| a == "-")
                {
                    return false;
                }
                if c.args.iter().any(|a| {
                    (h.starts_with("python") || h == "swift") && a == "-v"
                        || h == "perl" && a == "-V"
                }) {
                    return false;
                }
                if c.args.iter().any(|a| is_safe_interp_version_probe(&h, a)) {
                    return c.env_assigns.is_empty() && c.args.len() == 1 && c.redirects.is_empty();
                }
                if h == "node"
                    && c.args.first().is_some_and(|a| a == "--test")
                    && c.args[1..].iter().all(|a| {
                        matches!(
                            a.as_str(),
                            "--test-reporter=spec"
                                | "--test-reporter=tap"
                                | "--test-reporter=dot"
                                | "--test-only"
                        )
                    })
                {
                    return c.env_assigns.is_empty();
                }
                if !c.args.iter().any(|a| !a.is_empty() && !a.starts_with('-')) {
                    return false;
                }
                return c.args.iter().enumerate().all(|(i, a)| {
                    if h == "swift" && matches!(a.as_str(), "-c" | "--configuration") {
                        return matches!(
                            c.args.first().map(String::as_str),
                            Some("test" | "build")
                        ) && matches!(
                            c.args.get(i + 1).map(String::as_str),
                            Some("debug" | "release")
                        );
                    }
                    let bad_sf = a
                        .strip_prefix('-')
                        .filter(|f| !f.starts_with('-') && !f.is_empty())
                        .is_some_and(|f| {
                            f.chars()
                                .any(|ch| matches!(ch, 'c' | 'e' | 'E' | 'p' | 'r'))
                        });
                    !(bad_sf
                        || matches!(a.as_str(), "--eval" | "--print")
                        || a.starts_with("--eval=")
                        || a.starts_with("--print=")
                        || h == "node"
                            && matches!(
                                a.split('=').next(),
                                Some(
                                    "--require"
                                        | "--import"
                                        | "--loader"
                                        | "--experimental-loader"
                                        | "--experimental_loader"
                                        | "--test-reporter"
                                        | "--test-reporter-destination"
                                )
                            )
                        || (h == "deno" && a == "eval"))
                });
            }
            if h == "find" {
                return !c.args.iter().any(|a| {
                    matches!(
                        a.to_ascii_lowercase().as_str(),
                        "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete"
                    )
                });
            }
            if h == "git" {
                return is_safe_git_bucket_args(&c.args);
            }
            true
        })
}

// Only literal message arguments may span lines. Preserve every word for the path checks.
pub(super) fn git_message_scan(script: &str) -> std::borrow::Cow<'_, str> {
    let mut scan = std::borrow::Cow::Borrowed(script);
    if script.contains('\n')
        && let Some(commands) = shell_lex::lex_static_bucket_tokens(script)
    {
        for cmd in commands {
            if shell_risk::std_bin(&cmd.command) == "git"
                && let [sub, flag, msg, ..] = cmd.args.as_slice()
                && sub == "commit"
                && matches!(flag.as_str(), "-m" | "--message")
                && msg.contains('\n')
                && !msg.contains(['/', '\\', '$', '\x60'])
                && script.matches(msg).count() == 1
                && ['\'', '"']
                    .iter()
                    .any(|q| script.contains(&format!("{q}{msg}{q}")))
            {
                scan = scan.replace(msg, &msg.replace('\n', " ")).into();
            }
        }
    }
    scan
}

pub(super) fn check_shell_candidate(
    kind: shell_lex::ShellTokenKind,
    c: &str,
    base: &std::path::Path,
    canon: &std::path::Path,
    sh: &PrivacyShield,
) -> bool {
    if is_protected_workspace_metadata_path(c)
        || c.chars().any(char::is_control)
        || c.split(['/', '\\']).any(|part| part == "..")
        || c.starts_with('~')
    {
        return false;
    }
    if c == "/dev/null" {
        return true;
    }
    // A real dot entry, including a dangling symlink, is never a package wildcard.
    if c == "./..." && kind == shell_lex::ShellTokenKind::Arg {
        return base
            .join("...")
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    }
    if kind == shell_lex::ShellTokenKind::RedirectTarget {
        let p = std::path::Path::new(c);
        let chk = if p.is_absolute() || base == canon {
            c.to_owned()
        } else {
            base.join(c).to_string_lossy().into_owned()
        };
        return valid_shell_path(&chk, canon, sh, false);
    }
    if c.starts_with('/') {
        return (kind == shell_lex::ShellTokenKind::Command
            && !shell_risk::std_bin(c).contains('/'))
            || valid_shell_path(c, canon, sh, true);
    }
    if c.strip_prefix('$').is_some_and(|s| {
        s.split(['/', '\\'])
            .any(hex_core::is_builtin_high_risk_segment)
    }) {
        return false;
    }
    let cl = c.strip_prefix("./").unwrap_or(c).trim_end_matches('/');
    if c.starts_with('-') || matches!(c, "." | "./") || cl.is_empty() {
        return true;
    }
    let col = |s: &str| {
        s.split('/')
            .filter(|x| !x.is_empty() && *x != ".")
            .collect::<Vec<_>>()
            .join("/")
    };
    match check_shell_rel(cl, base, canon, sh) {
        Ok(true) => true,
        Err(()) => false,
        Ok(false) => {
            let c1 = col(cl);
            let ok1 = c1.is_empty() || c1 == cl || check_shell_rel(&c1, base, canon, sh).is_ok();
            let ok2 = !cl.contains('\\') || {
                let c2 = col(&cl.replace('\\', ""));
                c2.is_empty() || check_shell_rel(&c2, base, canon, sh).is_ok()
            };
            ok1 && ok2
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn is_safe_workspace_shell_for_bucket(
    root: &files::Root,
    native_check: Option<&dyn Fn() -> bool>,
    allow_login_wrapper: bool,
    secret: &[u8],
    core_mode: CoreMode,
    cmd: &str,
    cwd: Option<&str>,
    risk: Risk,
    is_push_or_hook: bool,
    guardian_denied: bool,
) -> bool {
    if risk != Risk::CommandExec
        || is_push_or_hook
        || guardian_denied
        || cmd.contains('\0')
        || shell_risk::has_sensitive_shell(cmd)
        || redactor_with_canary(secret)
            .inspect_workspace_source(cmd)
            .is_err()
    {
        return false;
    }
    let unwrapped = shell_lex::unwrap_single_login_shell(cmd);
    if !allow_login_wrapper && !matches!(unwrapped, shell_lex::UnwrappedShell::Direct(_)) {
        return false;
    }
    let Some((hdr, docs)) = unwrapped
        .as_str()
        .and_then(shell_lex::strip_quoted_heredocs)
    else {
        return false;
    };
    if shell_risk::has_sensitive_shell(&hdr)
        || redactor_with_canary(secret)
            .inspect_workspace_source(&hdr)
            .is_err()
    {
        return false;
    }
    use hex_core::GuardianTriageDecision::{HardDeny, HardEscalate};
    match hex_core::triage_tool_action(
        guardian::to_guardian_mode(approval::from_core_mode(core_mode)),
        TOOL_RUN_SHELL,
        &hdr,
        true,
        false,
    ) {
        HardEscalate(hex_core::GuardianRiskClass::OutOfWorkspace, _)
            if native_check.is_some()
                && !hdr.contains('~')
                && !cmd.contains('~')
                && !cmd.to_ascii_lowercase().contains("/etc/")
                && !hdr.to_ascii_lowercase().contains("/etc/") => {}
        HardEscalate(..) | HardDeny(..) => return false,
        _ => {}
    }
    // Native multiroot approval and commit share the same pinned cwd and operand checks.
    if let Some(check) = native_check {
        return shell_lex::lex_static_bucket_tokens(&hdr)
            .is_some_and(|cmds| is_allowed_bucket_commands(&cmds))
            && check();
    }
    let (Ok(sh), Ok(canon)) = (root.shield(), root.path().canonicalize()) else {
        return false;
    };
    if matches!(sh.state(), hex_core::HexignoreState::Error { .. }) || canon != root.path() {
        return false;
    }
    let base = match cwd {
        Some(c) => {
            if !valid_shell_path(c, &canon, &sh, true) {
                return false;
            }
            let p = std::path::Path::new(c);
            let Ok(b) = (if p.is_absolute() {
                p.to_path_buf()
            } else {
                canon.join(c)
            })
            .canonicalize() else {
                return false;
            };
            if !b.starts_with(&canon) {
                return false;
            }
            b
        }
        None => canon.clone(),
    };
    let scan_buf;
    let scan = if docs.is_empty() {
        hdr.as_str()
    } else {
        let ds: Vec<&str> = docs.iter().map(|(d, _)| d.as_str()).collect();
        let Some(p) = shell_lex::validate_heredoc_write_sinks(&hdr, &ds) else {
            return false;
        };
        if p.has_inline_verifier
            || p.write_targets
                .iter()
                .any(|w| !valid_shell_path(w, &canon, &sh, false))
            || p.read_paths
                .iter()
                .any(|r| !valid_shell_path(r, &canon, &sh, true))
        {
            return false;
        }
        scan_buf = p.scan_header;
        scan_buf.as_str()
    };
    let normalized = git_message_scan(scan);
    let scan = normalized.as_ref();
    let Some(cmds) = shell_lex::lex_static_bucket_tokens(scan) else {
        return false;
    };
    if !is_allowed_bucket_commands(&cmds) {
        return false;
    }
    let Some(cands) = shell_risk::expand_command_candidates(scan) else {
        return false;
    };
    use shell_lex::ShellTokenKind as K;
    cmds.iter().all(|c| {
        check_shell_candidate(K::Command, &c.command, &base, &canon, &sh)
            && c.env_assigns
                .iter()
                .all(|e| check_shell_candidate(K::Arg, e, &base, &canon, &sh))
            && c.args
                .iter()
                .all(|a| check_shell_candidate(K::Arg, a, &base, &canon, &sh))
            && c.redirects
                .iter()
                .all(|r| check_shell_candidate(K::RedirectTarget, r, &base, &canon, &sh))
    }) && cands
        .iter()
        .all(|(k, c)| check_shell_candidate(*k, c, &base, &canon, &sh))
}

fn confirmed_patch(
    ctx: &ToolExecCtx<'_>,
    call: &str,
    p: &patch_tool::ParsedPatch,
    approval_id: Option<ToolApprovalId>,
) -> Result<patch_tool::Grant> {
    use hex_core::{self as h, patch_engine::SkillWriteGrant};
    if !p.has_skill() {
        return Ok((
            if p.has_delete() {
                PatchApproval::Human
            } else {
                PatchApproval::Scoped
            },
            None,
        ));
    }
    let id = approval_id.ok_or(Error::Denied)?;
    let paths = p.paths();
    let target = paths.join(", ");
    let (sid, tid, key) = (
        ctx.active.session_id.clone(),
        ctx.active.turn_id.clone(),
        call.to_owned(),
    );
    // The broker settles only after consuming the host receipt for this chat decision.
    ctx.rt.store.db.call(move |db| {
        require(approval_broker::write_authorizations(db, &sid, &tid)?.into_iter().any(|r|
            r.call_id == key && matches!(r.payload,Some(ToolReceiptPayload::Approval{
                approval_id, tool_name, target: shown, requires_host_approval_receipt: true,
                resolution:Some(ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession), ..
            }) if approval_id==id && matches!(tool_name.as_str(),TOOL_APPLY_PATCH|"native_write") && shown == target)))
    })?;
    let scope = ctx.root.patch_context(&p.ops, &ctx.active.turn_id, call);
    let action_digest = SkillWriteGrant::digest(scope, &paths);
    let subject = ctx
        .active
        .summary
        .bot_id
        .as_str()
        .parse()
        .map_err(|_| Error::Invalid)?;
    let mut seed = crate::auth::EntropySource(true);
    let (issuer, verifier) = h::HumanApprovalPair::bootstrap(&mut seed);
    require(seed.0)?;
    let permit = issuer
        .issue_approval(h::HumanApprovalRequest {
            subject,
            action_digest,
            fencing: None,
            issued_at: h::LogicalTime::ZERO,
            expires_at: h::LogicalTime::new(1),
        })
        .map_err(|_| Error::Denied)?;
    let decision = verifier
        .verify_and_consume(
            permit,
            &h::HumanApprovalVerifyCtx {
                now: h::LogicalTime::ZERO,
                expected_subject: subject,
                expected_action_digest: action_digest,
                expected_fencing: None,
                min_revocation_epoch: 1,
            },
        )
        .map_err(|_| Error::Denied)?;
    let proof = SkillWriteGrant::confirm(decision, scope, &paths).map_err(|_| Error::Denied)?;
    Ok((PatchApproval::Human, Some(proof)))
}

fn preflight_apply_patch_paths(ctx: &ToolExecCtx<'_>, parsed: &patch_tool::ParsedPatch) -> bool {
    let (Ok(sh), Ok(canon)) = (ctx.root.shield(), ctx.root.path().canonicalize()) else {
        return false;
    };
    if matches!(sh.state(), hex_core::HexignoreState::Error { .. }) || canon != ctx.root.path() {
        return false;
    }
    let redactor = redactor_with_canary(ctx.secret);
    parsed.ops.iter().all(|op| {
        let (rel, j) = (op.rel_path(), canon.join(op.rel_path()));
        if core::privacy_shield::is_safe_workspace_skill_path(rel, false) {
            return redactor.inspect(rel).is_ok() && ctx.root.check_skill_target(rel).is_ok();
        }
        !is_protected_workspace_metadata_path(rel)
            && files::validate_rel_path(rel).is_ok()
            && check_ancestors_and_file(&sh, rel, false).is_ok()
            && redactor.inspect(rel).is_ok()
            && !j
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_symlink())
            && path_contained(&j, &canon, &sh, false)
    })
}

fn try_reuse_grant(
    ctx: &ToolExecCtx<'_>,
    spec: &ApprovalRequestSpec<'_>,
    bucket: Option<SessionGrantBucket>,
) -> Result<bool> {
    let Some(bucket) = bucket else {
        return Ok(false);
    };
    let (sid, turn, scope, generation, tier) = (
        ctx.active.session_id.clone(),
        ctx.active.summary.clone(),
        ctx.root.scope.clone(),
        ctx.root.generation.clone(),
        spec.tier,
    );
    let Some(grant_id) = ctx.rt.store.db.call(move |db| {
        find_reusable_session_grant(db, &sid, &turn, &scope, &generation, tier, bucket)
    })?
    else {
        return Ok(false);
    };
    let receipt = publish_reused_session_grant(
        ctx.rt,
        spec,
        format!("{}:session_grant", spec.call_id),
        grant_id,
    );
    record_emitted_receipt(ctx.emitted_receipts, receipt);
    Ok(true)
}

/// Shared Channel B handler for `hex_session_rotate` (Direct HTTP & Pure BYOS `SessionControlOnly` MCP).
/// Enforces same-session binding, `INV-V38-D03` (`OutcomeUnknown`/pending fail-closed), and
/// `INV-V38-D05` (runs through `decide_control_intent(AgentTool)` and NEVER silently force-rotates).
pub(crate) fn invoke_session_rotate_tool(
    store: &Store,
    session_id: &SessionId,
    bot_id: Option<&BotId>,
    args: &serde_json::Value,
) -> std::result::Result<String, (i32, String)> {
    use hex_core::epoch_policy::{
        ControlIntentAction, ControlIntentInput, DIRECT_EXECUTE_CONFIDENCE_BPS, IntentDecision,
        IntentPolarity, IntentTriggerSource, PolicyTargetScope, decide_control_intent,
    };
    let red = SecretRedactor::new();
    let im =
        context::parse_epoch_inherit(args.get("inherit_mode").and_then(serde_json::Value::as_str));
    let focus = args
        .get("focus_hint")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let carry = args
        .get("carry_over_prompt")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let reason = context::sanitize_epoch_reason(
        args.get("reason")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Agent suggested opening a fresh context segment"),
    );
    if focus.as_deref().is_some_and(|h| {
        h.len() > MAX_EPOCH_FOCUS_HINT_BYTES || red.inspect_workspace_source(h).is_err()
    }) || carry.as_deref().is_some_and(|c| {
        c.len() > MAX_EPOCH_CARRY_OVER_PROMPT_BYTES || red.inspect_workspace_source(c).is_err()
    }) {
        return Err((-32602, "focus_hint or carry_over_prompt rejected".into()));
    }
    let scope_kind = args
        .get("scope")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("single_bot")
        .to_owned();
    let (sid, req_bot) = (session_id.clone(), bot_id.cloned());
    store
        .db
        .write(move |db| {
            let sess = SessionSummary::get(db, &sid)?;
            require(!sess.archived)?;
            context::writable(db, &sid)?;
            let all = match &sess.target {
                SessionTarget::DirectBot { bot_id } => vec![bot_id.clone()],
                SessionTarget::GroupChat { group_id } => Group::get(db, group_id)?.member_bot_ids,
            };
            let wire_scope = if scope_kind == "whole_room" {
                EpochRotationScope::WholeRoom
            } else {
                let chosen = req_bot
                    .filter(|b| all.contains(b))
                    .or_else(|| all.first().cloned())
                    .ok_or(Error::Invalid)?;
                EpochRotationScope::SingleBot { bot_id: chosen }
            };
            let target_bots = match &wire_scope {
                EpochRotationScope::SingleBot { bot_id } => vec![bot_id.clone()],
                EpochRotationScope::SelectedBots { bot_ids } => bot_ids.clone(),
                EpochRotationScope::WholeRoom => all,
            };
            for b in &target_bots {
                if let (Ok(su), Ok(bu)) = (
                    uuid::Uuid::parse_str(sid.as_str()),
                    uuid::Uuid::parse_str(b.as_str()),
                ) && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM effects e JOIN turns t ON t.id=e.turn_id
                     WHERE e.status='OutcomeUnknown' AND t.session_id=?1 AND t.bot_id=?2)",
                    rusqlite::params![su, bu],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err(Error::Rpc(ErrorCode::UnknownSideEffectInFlight));
                }
                if crate::platform::probe_cache::has_blocking_pending_native_turn(
                    db,
                    sid.as_str(),
                    b.as_str(),
                )? {
                    return Err(Error::Rpc(ErrorCode::UnknownSideEffectInFlight));
                }
            }
            let (policy, _, _) = context::load_epoch_policy_detail(db, Some(&sid))?;
            let decision = decide_control_intent(&ControlIntentInput {
                raw_text: None,
                polarity: IntentPolarity::Command,
                action: ControlIntentAction::Rotate,
                scope: match &wire_scope {
                    EpochRotationScope::SingleBot { .. } => PolicyTargetScope::SingleBot,
                    EpochRotationScope::SelectedBots { bot_ids } => {
                        PolicyTargetScope::SelectedBots(bot_ids.len())
                    }
                    EpochRotationScope::WholeRoom => PolicyTargetScope::WholeRoom,
                },
                inherit_mode: context::to_core_epoch_inherit(im),
                trigger_source: IntentTriggerSource::AgentTool,
                policy_action: context::to_core_epoch_action(policy.action),
                confidence_bps: DIRECT_EXECUTE_CONFIDENCE_BPS,
                // Active tool invocation runs mid-turn (`is_turn_idle = false`): NEVER silently
                // force-rotate; emit non-blocking `RotationConfirmSuggested` instead (`INV-V38-D05`).
                is_turn_idle: false,
                has_unknown_side_effect: false,
            });
            let seq = context::emit_rotation_confirm_suggestion(
                db,
                context::RotationConfirmSuggestion {
                    session_id: sid,
                    scope: wire_scope,
                    inherit_mode: im,
                    focus_hint: focus.filter(|_| im != EpochInheritMode::CleanSlate),
                    // A tool can propose rotation, never speak on the user's behalf.
                    carry_over_prompt: None,
                    confidence_bps: DIRECT_EXECUTE_CONFIDENCE_BPS,
                    reason,
                },
            )?;
            let status = if decision == IntentDecision::IgnoreAsNormalMessage {
                "ignored"
            } else {
                "confirm_suggested"
            };
            Ok(serde_json::json!({"status": status, "seq": seq.get()}).to_string())
        })
        .map_err(|e| (-32003, format!("hex_session_rotate denied: {e}")))
}

/// Shared Channel B handler for `hex_session_policy_set` (Direct HTTP & Pure BYOS MCP).
/// Fail-closed against prompt-injected privilege escalation: `AgentTool` may ONLY adjust
/// low-risk reminder thresholds for `current_room` (`Remind` / `ManualOnly` + `HandoffCapsule`
/// / `MemoryOnly`). Global scope, `AutoRotate`, and `CleanSlate` ALWAYS require human UI confirm.
pub(crate) fn invoke_session_policy_set_tool(
    store: &Store,
    session_id: &SessionId,
    args: &serde_json::Value,
) -> std::result::Result<String, (i32, String)> {
    use hex_core::epoch_policy::{
        ControlIntentAction, ControlIntentInput, DIRECT_EXECUTE_CONFIDENCE_BPS, IntentDecision,
        IntentPolarity, IntentTriggerSource, PolicyTargetScope, decide_control_intent,
    };
    let target_scope = args
        .get("target_scope")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("current_room");
    if target_scope != "current_room" {
        return Err((
            -32003,
            "Denied: global policy changes require human confirmation in Settings UI".into(),
        ));
    }
    if let Some(a) = args.get("action") {
        let Some(a_str) = a.as_str() else {
            return Err((-32602, "Invalid action field".into()));
        };
        if !matches!(a_str, "remind" | "manual_only") {
            return Err((
                -32003,
                "Denied: auto_rotate requires human confirmation in Settings UI".into(),
            ));
        }
    }
    if let Some(im) = args.get("default_inherit_mode") {
        let Some(im_str) = im.as_str() else {
            return Err((-32602, "Invalid default_inherit_mode field".into()));
        };
        if !matches!(im_str, "handoff_capsule" | "memory_only") {
            return Err((
                -32003,
                "Denied: clean_slate requires human confirmation in Settings UI".into(),
            ));
        }
    }
    let (sid, args_c) = (session_id.clone(), args.clone());
    store
        .db
        .write(move |db| {
            let sess = SessionSummary::get(db, &sid)?;
            require(!sess.archived)?;
            context::writable(db, &sid)?;
            let (mut p, _, _) = context::load_epoch_policy_detail(db, Some(&sid))?;
            if let Some(v) = args_c.get("compaction_limit") {
                p.compaction_limit = if v.is_null() {
                    None
                } else {
                    Some(
                        v.as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or(Error::Invalid)?,
                    )
                };
            }
            if let Some(v) = args_c.get("threshold_pct") {
                p.threshold_pct = if v.is_null() {
                    None
                } else {
                    Some(
                        v.as_u64()
                            .and_then(|n| u8::try_from(n).ok())
                            .ok_or(Error::Invalid)?,
                    )
                };
            }
            if let Some(v) = args_c.get("turn_limit") {
                p.turn_limit = if v.is_null() {
                    None
                } else {
                    Some(
                        v.as_u64()
                            .and_then(|n| u16::try_from(n).ok())
                            .ok_or(Error::Invalid)?,
                    )
                };
            }
            if let Some(m) = args_c
                .get("milestone_remind")
                .and_then(serde_json::Value::as_bool)
            {
                p.milestone_remind = m;
            }
            if let Some(a) = args_c.get("action").and_then(serde_json::Value::as_str) {
                p.action = context::parse_epoch_action(a);
            }
            if let Some(im) = args_c
                .get("default_inherit_mode")
                .and_then(serde_json::Value::as_str)
            {
                p.default_inherit_mode = context::parse_epoch_inherit(Some(im));
            }
            valid(p.is_valid())?;
            let decision = decide_control_intent(&ControlIntentInput {
                raw_text: None,
                polarity: IntentPolarity::Command,
                action: ControlIntentAction::SetPolicy,
                scope: PolicyTargetScope::WholeRoom,
                inherit_mode: context::to_core_epoch_inherit(p.default_inherit_mode),
                trigger_source: IntentTriggerSource::AgentTool,
                policy_action: context::to_core_epoch_action(p.action),
                confidence_bps: DIRECT_EXECUTE_CONFIDENCE_BPS,
                is_turn_idle: false,
                has_unknown_side_effect: false,
            });
            if decision == IntentDecision::IgnoreAsNormalMessage
                || !matches!(
                    p.action,
                    EpochPolicyAction::Remind | EpochPolicyAction::ManualOnly
                )
                || !matches!(
                    p.default_inherit_mode,
                    EpochInheritMode::HandoffCapsule | EpochInheritMode::MemoryOnly
                )
            {
                return Err(Error::Denied);
            }
            db.execute(
                "INSERT INTO session_epoch_state(session_id,room_boundary_seq,epoch_policy_json,updated_at_ms)
                 VALUES(?1,0,?2,?3)
                 ON CONFLICT(session_id) DO UPDATE SET
                   epoch_policy_json=excluded.epoch_policy_json,
                   updated_at_ms=excluded.updated_at_ms",
                rusqlite::params![sid.as_str(), json(&p)?, now()?.get() as i64],
            )?;
            Ok(serde_json::json!({"status": "updated", "policy": p}).to_string())
        })
        .map_err(|e| match e {
            Error::Denied => (
                -32003,
                "Denied: privileged policy mutation requires human confirmation in Settings UI"
                    .into(),
            ),
            other => (-32602, format!("hex_session_policy_set failed: {other}")),
        })
}

/// Internal control tools are scoped to a live turn, including unbound group chats.
pub(super) fn dispatch_session_control_tool(
    rt: &Runtime,
    active: &Active,
    secret: &[u8],
    emitted_receipts: &std::sync::Arc<std::sync::Mutex<Vec<ToolReceiptSummary>>>,
    call: ToolCallIntent,
) -> Result<ToolCallExecution> {
    let outcome = match call.name.as_str() {
        name if schema::GROUP_TOOLS.contains(&name) => {
            use crate::mcp::ade_server::GroupCoordBinding;
            GroupCoordBinding::capture(&rt.store, &active.session_id, &active.summary.bot_id)
                .and_then(|b| {
                    b.filter(|b| {
                        b.turn == active.turn_id && b.attempt == active.summary.attempt_epoch
                    })
                    .ok_or(Error::Denied)
                })
                .and_then(|b| b.call(&rt.store, name, call.args, Default::default()))
                .map_err(|err| GroupCoordBinding::tool_error(name, err))
        }
        TOOL_HEX_SESSION_ROTATE => invoke_session_rotate_tool(
            &rt.store,
            &active.session_id,
            Some(&active.summary.bot_id),
            &call.args,
        ),
        TOOL_HEX_SESSION_POLICY_SET => {
            invoke_session_policy_set_tool(&rt.store, &active.session_id, &call.args)
        }
        _ => return Err(Error::Denied),
    };
    rt.changes.notify();
    let (ok, text) = match outcome {
        Ok(body) => (true, sanitize_for_model(&body, secret)),
        Err((_, msg)) => (false, sanitize_for_model(&msg, secret)),
    };
    let receipt = ToolReceiptSummary {
        call_id: call.call_id,
        tool_name: call.name.clone(),
        tier: ToolExecutionTier::ReadChip,
        status: if ok {
            ToolExecutionStatus::Committed
        } else {
            ToolExecutionStatus::Failed
        },
        summary: format!("{} {}", call.name, if ok { "ok" } else { "denied" }),
        digest: None,
        affected_target: Some(active.session_id.as_str().to_owned()),
        payload: None,
    };
    record_emitted_receipt(emitted_receipts, receipt.clone());
    let a = active.clone();
    let _ = rt
        .store
        .db
        .write(move |db| a.publish_tool(db, receipt, None));
    rt.changes.notify();
    Ok(ToolCallExecution {
        content: text,
        is_error: !ok,
    })
}

pub(super) fn blocked(reason: &str) -> ToolCallExecution {
    ToolCallExecution {
        content: if reason.is_empty() {
            "Blocked by user hook".into()
        } else {
            reason.into()
        },
        is_error: true,
    }
}

// External schemas need not label paths. Treat every replacement string as a potential
// path, including elements of nested arrays and objects, under the same pinned root.
pub(super) fn mcp_input_allowed(root: &files::Root, args: &serde_json::Value) -> bool {
    use serde_json::Value;
    fn allowed(v: &Value, root: &std::path::Path, shield: &PrivacyShield) -> bool {
        match v {
            Value::Object(map) => map
                .iter()
                .all(|(k, v)| valid_shell_path(k, root, shield, false) && allowed(v, root, shield)),
            Value::Array(items) => items.iter().all(|v| allowed(v, root, shield)),
            Value::String(s) => valid_shell_path(s, root, shield, true),
            _ => true,
        }
    }
    root.shield().is_ok_and(|shield| {
        !matches!(shield.state(), hex_core::HexignoreState::Error { .. })
            && allowed(args, root.path(), &shield)
    })
}

pub(super) fn before(
    host: &mut Host,
    call: &mut ToolCallIntent,
) -> std::result::Result<(Option<crate::hooks::HookEvalRequest>, bool), String> {
    use crate::hooks::{HookEvalRequest, HookPreToolVerdict as V, global_evaluator};
    use crate::mcp::exposure::MCP_INVOKE_NAME;
    let sid = host.lane.active.session_id.clone();
    let root = host.work_root.clone();
    let mode = host
        .rt
        .store
        .db
        .call(move |db| {
            if let Some(r) = root {
                r.check(db)?;
            }
            approval::effective_session_permission(db, &sid)
        })
        .map_err(|_| "Hook authorization failed")?;
    let mut req = HookEvalRequest {
        session_id: host.lane.active.session_id.clone(),
        workspace_scope_id: host.work_root.as_ref().map(|r| r.scope.clone()),
        workspace_path: host.work_root.as_ref().map(|r| r.path().to_owned()),
        permission_mode: mode,
        tool_name: call.name.clone(),
        target_path: None,
        input_json: String::new(),
    };
    req.set_input(&call.args);
    let evaluator = global_evaluator();
    let verdict = evaluator
        .pre(&host.rt.store, &req, &host.token)
        .map_err(|_| "Hook evaluation failed closed")?;
    match verdict {
        V::Allow => return Ok((Some(req), false)),
        V::Deny { reason } => return Err(reason),
        V::Ask { .. } if call.name == MCP_INVOKE_NAME => return Ok((Some(req), true)),
        V::Ask { reason } if !matches!(call.name.as_str(), TOOL_APPLY_PATCH | TOOL_RUN_SHELL) => {
            // An extra confirmation never substitutes for the tool's own authorization.
            let mut prompt = format!("Allow {} once with {}? ", call.name, req.input_json);
            if prompt.len() > MAX_ASK_WIZARD_TEXT_BYTES {
                return Err("Approval target too long".into());
            }
            let safe = sanitize_for_model(&reason, &host.secret);
            prompt.extend(safe.chars().map(|c| if c.is_control() { ' ' } else { c }));
            super::truncate_utf8_receipt_field(&mut prompt, MAX_ASK_WIZARD_TEXT_BYTES);
            let input = serde_json::json!({"questions":[{
                "question_id":"confirm","header":"User hook approval","prompt":prompt,
                "options":[{"option_id":"deny","label":"Deny"},{"option_id":"allow","label":"Allow once"}]
            }]});
            let reply = host.ask(input).map_err(|_| "Approval unavailable")?;
            let result: serde_json::Value =
                serde_json::from_str(&reply).map_err(|_| "Invalid approval")?;
            if host.token.is_cancelled()
                || result["answers"][0]["selected_option_ids"] != serde_json::json!(["allow"])
            {
                return Err("User hook approval denied".into());
            }
            return Ok((Some(req), false));
        }
        V::Ask { .. } => {}
        V::RewriteInput { updated_input_json } => {
            let args: serde_json::Value = serde_json::from_str(&updated_input_json)
                .map_err(|_| "Invalid replacement JSON")?;
            let catalog = if call.name == MCP_INVOKE_NAME {
                if args["server_id"] != call.args["server_id"]
                    || args["tool_name"] != call.args["tool_name"]
                {
                    return Err("MCP replacement changed the destination".into());
                }
                // The unchanged server ID has already passed the host's identifier gate.
                host.guard(&args["arguments"].to_string())
                    .map_err(|_| "Unsafe MCP replacement")?;
                crate::mcp::exposure::lazy_meta_tools()
            } else {
                host.guard(&updated_input_json)
                    .map_err(|_| "Unsafe replacement")?;
                coding_tools()
            };
            let schema = catalog
                .into_iter()
                .find(|t| t.name == call.name)
                .ok_or("No replacement schema")?;
            if !schema::matches_schema(&schema.schema, &args) {
                return Err("Replacement schema rejected".into());
            }
            if call.name == TOOL_RUN_SHELL && call.args.get("timeout_ms") != args.get("timeout_ms")
            {
                return Err("Cannot change an approved command timeout".into());
            }
            let changed_paths = {
                let mut prior = Vec::new();
                let mut next = Vec::new();
                crate::hooks::registry::paths(&call.args, &mut prior);
                crate::hooks::registry::paths(&args, &mut next);
                prior != next
            };
            call.args = args;
            req.set_input(&call.args);
            if changed_paths {
                match evaluator.pre(&host.rt.store, &req, &host.token) {
                    Ok(V::Allow | V::Ask { .. }) => {}
                    Ok(V::RewriteInput { updated_input_json })
                        if updated_input_json == req.input_json => {}
                    Ok(V::Deny { reason }) => return Err(reason),
                    _ => return Err("Conflicting hook replacements".into()),
                }
            }
            if call.name == MCP_INVOKE_NAME {
                return Ok((Some(req), true));
            }
        }
    }
    // Only tools supported by the live approval ledger can consume a hook escalation.
    if !matches!(call.name.as_str(), TOOL_APPLY_PATCH | TOOL_RUN_SHELL)
        || req.input_json.len() > 512
    {
        return Err("No exact scoped approval available for this input".into());
    }
    Ok((Some(req), true))
}

/// Dispatches one of the trusted DirectLlm ADE primitives with full security gating.
///
/// Called by `LiveHost::execute_tool` after `LiveTurn::http` has already dropped the HTTP
/// response socket, so human approval waits never pin an upstream connection and are
/// preempted immediately on `cancel.is_cancelled()`.
pub(super) fn dispatch_coding_tool(
    ctx: ToolExecCtx<'_>,
    approvals: &ApprovalBroker,
    call: ToolCallIntent,
    review: bool,
) -> Result<ToolCallExecution> {
    let log =
        |tool, decision, rule, preview| approvals.policy(ctx.active, tool, decision, rule, preview);
    match call.name.as_str() {
        TOOL_READ_FILE => {
            let target = call.args["rel_path"].as_str().unwrap_or("").to_owned();
            let exec = execute_read_file(&ctx, &call.args);
            emit_read_receipt(&ctx, &call.call_id, TOOL_READ_FILE, &target, !exec.is_error);
            Ok(exec)
        }
        TOOL_LIST_DIR => {
            let target = call.args["rel_dir"].as_str().unwrap_or(".").to_owned();
            let exec = execute_list_dir(&ctx, &call.args);
            emit_read_receipt(&ctx, &call.call_id, TOOL_LIST_DIR, &target, !exec.is_error);
            Ok(exec)
        }
        TOOL_FIND_FILES => {
            let target = call.args["glob"].as_str().unwrap_or("").to_owned();
            let exec = execute_find_files(&ctx, &call.args);
            emit_read_receipt(
                &ctx,
                &call.call_id,
                TOOL_FIND_FILES,
                &target,
                !exec.is_error,
            );
            Ok(exec)
        }
        TOOL_GREP_FILES => {
            let target = call.args["query"].as_str().unwrap_or("").to_owned();
            let exec = execute_grep_files(&ctx, &call.args);
            emit_read_receipt(
                &ctx,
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
            let risk = if parsed.has_delete() {
                Risk::DestructiveMutation
            } else {
                Risk::WorkspaceWrite
            };
            let (tier, effective_mode, core_mode, verdict, bot_allows) =
                evaluate_policy(ctx.rt, ctx.active, TOOL_APPLY_PATCH, risk, false)?;
            let skill = parsed.has_skill();
            let review = review || skill;
            let target = if skill {
                let paths = parsed.paths().join(", ");
                require(
                    paths.len() <= 420
                        && matches!(
                            core_mode,
                            CoreMode::ControlledApproval | CoreMode::WorkspaceAuto
                        ),
                )?;
                paths
            } else if review {
                json(&call.args)?
            } else {
                parsed.summary_target()
            };
            let g_input = guardian::GuardianInput {
                session_id: &ctx.active.session_id,
                turn_id: &ctx.active.turn_id,
                tool_call_id: &call.call_id,
                mode: guardian::to_guardian_mode(effective_mode),
                tool_name: TOOL_APPLY_PATCH,
                command_or_target: &target,
                workspace_bound_ok: true,
                requires_host_receipt: review || verdict == Verdict::RequireHumanApproval,
                secret: ctx.secret,
                parent_cancel: ctx.cancel,
            };
            if !bot_allows || verdict == Verdict::DenyReadOnlyPlan {
                log(Tag::ApplyPatch, Tag::Deny, Tag::ReadOnly, None);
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
            if !preflight_apply_patch_paths(&ctx, &parsed) {
                log(Tag::ApplyPatch, Tag::Deny, Tag::ProtectedPath, None);
                return Ok(ToolCallExecution {
                    content: "Denied by workspace privacy/containment policy".into(),
                    is_error: true,
                });
            }
            if !review && verdict == Verdict::AutoAllow {
                log(Tag::ApplyPatch, Tag::AllowAuto, Tag::Policy, None);
                return Ok(execute_apply_patch(
                    &ctx,
                    &call.call_id,
                    &parsed,
                    core_mode,
                    (PatchApproval::None, None),
                ));
            }
            let bucket = (!review && !parsed.has_delete())
                .then_some(SessionGrantBucket::WorkspaceWriteNonDestructive);
            let mut spec = ApprovalRequestSpec {
                receipt_target: None,
                active: ctx.active,
                scope_id: Some(&ctx.root.scope),
                generation: Some(&ctx.root.generation),
                call_id: &call.call_id,
                tool_name: TOOL_APPLY_PATCH,
                target: &target,
                tier,
                requires_host_approval_receipt: review,
                high_severity: skill || parsed.has_delete(),
                guardian: None,
                mcp_min_autonomy: None,
            };
            if try_reuse_grant(&ctx, &spec, bucket)? {
                log(Tag::ApplyPatch, Tag::AllowScoped, Tag::SessionGrant, None);
                let _ = guardian::record_deterministic(
                    &ctx.rt.store,
                    &g_input,
                    GuardianVerdictKind::AllowLowRisk,
                    "reused approved session grant for workspace write",
                );
                return Ok(execute_apply_patch(
                    &ctx,
                    &call.call_id,
                    &parsed,
                    core_mode,
                    (PatchApproval::Scoped, None),
                ));
            }
            spec.guardian = Some(guardian::record_deterministic(
                &ctx.rt.store,
                &g_input,
                GuardianVerdictKind::EscalateNeedsYou,
                "workspace file patch requires human approval",
            ));
            approvals.policy(
                ctx.active,
                Tag::ApplyPatch,
                Tag::EscalateL2,
                Tag::Guardian,
                Some(&target),
            );
            let (approval_id, approval_rx) =
                approvals.register_with_bucket(ctx.rt, spec, bucket)?;
            let decision = wait_for_approval(&approval_rx, ctx.cancel, approvals, &approval_id)?;
            match decision {
                ToolApprovalResolution::Rejected => Ok(ToolCallExecution {
                    content: "User denied tool execution".into(),
                    is_error: true,
                }),
                ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession => {
                    if review && !preflight_apply_patch_paths(&ctx, &parsed) {
                        return Ok(blocked("Workspace privacy changed before execution"));
                    }
                    Ok(execute_apply_patch(
                        &ctx,
                        &call.call_id,
                        &parsed,
                        core_mode,
                        confirmed_patch(&ctx, &call.call_id, &parsed, Some(approval_id))?,
                    ))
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
            if !ctx.private_shell(&parsed.command, None) {
                log(Tag::RunShell, Tag::Deny, Tag::ProtectedPath, None);
                return Ok(blocked("Replacement denied by PrivacyShield"));
            }
            let risk = classify_shell_risk(&parsed.command);
            let is_push_or_hook = shell_risk::is_push_or_setup_hook(&parsed.command);
            let (tier, effective_mode, core_mode, verdict, bot_allows) =
                evaluate_policy(ctx.rt, ctx.active, TOOL_RUN_SHELL, risk, is_push_or_hook)?;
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
                log(Tag::RunShell, Tag::Deny, Tag::ReadOnly, None);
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
            if !review && verdict == Verdict::AutoAllow {
                log(Tag::RunShell, Tag::AllowAuto, Tag::Policy, None);
                let _ = guardian::record_deterministic(
                    &ctx.rt.store,
                    &g_input,
                    GuardianVerdictKind::AllowLowRisk,
                    "allowlisted read-only or full-autonomy workspace command",
                );
                return run_shell_with_shadow_taint(&ctx, &call.call_id, &parsed);
            }
            let outcome = guardian::review_live_tool(ctx.rt, &g_input);
            if outcome.deny_hard {
                log(Tag::RunShell, Tag::Deny, Tag::Guardian, None);
                return Ok(ToolCallExecution {
                    content: format!("Denied by policy: {}", outcome.annotation.risk_note),
                    is_error: true,
                });
            }
            if !review && outcome.allow_without_approval {
                log(Tag::RunShell, Tag::AllowAuto, Tag::Guardian, None);
                if ctx.cancel.is_cancelled() {
                    return Err(Error::Stale);
                }
                return run_shell_with_shadow_taint(&ctx, &call.call_id, &parsed);
            }
            if ctx.cancel.is_cancelled() {
                return Err(Error::Stale);
            }
            let requires_host_approval_receipt = if review {
                // Mirror the ledger's classification for a live run_shell ticket.
                let live_risk = if risk == Risk::DestructiveMutation || tier == AutonomyTier::L3 {
                    Risk::DestructiveMutation
                } else {
                    Risk::CommandExec
                };
                requires_host_receipt(core_mode.evaluate_tool_risk(live_risk, false), live_risk)
            } else {
                requires_host_receipt(verdict, risk)
            };
            let bucket = (!review
                && is_safe_workspace_shell_for_bucket(
                    ctx.root,
                    None,
                    false,
                    ctx.secret,
                    core_mode,
                    &parsed.command,
                    None,
                    risk,
                    is_push_or_hook,
                    outcome.annotation.verdict == GuardianVerdictKind::DenyPolicy,
                ))
            .then_some(SessionGrantBucket::WorkspaceSafeCommand);
            let red = redactor_with_canary(ctx.secret);
            let display = |text: &str| {
                hex_agent::live::NativeBinding::shell_receipt_text(text, &red, ctx.root.path())
            };
            let mut annotation = outcome.annotation;
            annotation.risk_note = display(&annotation.risk_note);
            let spec = ApprovalRequestSpec {
                receipt_target: Some(display(&target)),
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
                    || is_push_or_hook
                    || annotation.verdict == GuardianVerdictKind::DenyPolicy,
                guardian: Some(annotation),
                mcp_min_autonomy: None,
            };
            if try_reuse_grant(&ctx, &spec, bucket)? {
                log(Tag::RunShell, Tag::AllowScoped, Tag::SessionGrant, None);
                return run_shell_with_shadow_taint(&ctx, &call.call_id, &parsed);
            }
            approvals.policy(
                ctx.active,
                Tag::RunShell,
                Tag::EscalateL2,
                Tag::Guardian,
                Some(&target),
            );
            let (approval_id, approval_rx) =
                approvals.register_with_bucket(ctx.rt, spec, bucket)?;
            let decision = wait_for_approval(&approval_rx, ctx.cancel, approvals, &approval_id)?;
            match decision {
                ToolApprovalResolution::Rejected => Ok(ToolCallExecution {
                    content: "User denied tool execution".into(),
                    is_error: true,
                }),
                ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession => {
                    if !ctx.private_shell(&parsed.command, None) {
                        return Ok(blocked("Workspace privacy changed before execution"));
                    }
                    run_shell_with_shadow_taint(&ctx, &call.call_id, &parsed)
                }
            }
        }
        TOOL_PROC_START => {
            let parsed = match parse_proc_start_args(&call.args) {
                Ok(p) => p,
                Err(msg) => {
                    return Ok(ToolCallExecution {
                        content: msg,
                        is_error: true,
                    });
                }
            };
            if !ctx.private_shell(&parsed.command, parsed.cwd_rel.as_deref()) {
                return Ok(blocked("Command denied by workspace privacy policy"));
            }
            let risk = match classify_shell_risk(&parsed.command) {
                Risk::DestructiveMutation => Risk::DestructiveMutation,
                _ => Risk::CommandExec,
            };
            let (tier, effective_mode, _core_mode, verdict, bot_allows) = evaluate_policy(
                ctx.rt,
                ctx.active,
                TOOL_PROC_START,
                risk,
                shell_risk::is_push_or_setup_hook(&parsed.command),
            )?;
            if !bot_allows || verdict == Verdict::DenyReadOnlyPlan {
                return Ok(ToolCallExecution {
                    content: "Denied by read-only autonomy policy (L0)".into(),
                    is_error: true,
                });
            }
            if verdict == Verdict::AutoAllow {
                return proc_start_with_shadow_taint(&ctx, &call.call_id, &parsed);
            }
            let Ok(target) = proc_approval_target(&parsed, ctx.secret) else {
                return Ok(blocked("Process arguments cannot be safely reviewed"));
            };
            let requires_host_approval_receipt = requires_host_receipt(verdict, risk);
            let g_input = guardian::GuardianInput {
                session_id: &ctx.active.session_id,
                turn_id: &ctx.active.turn_id,
                tool_call_id: &call.call_id,
                mode: guardian::to_guardian_mode(effective_mode),
                tool_name: TOOL_PROC_START,
                command_or_target: &parsed.command,
                workspace_bound_ok: true,
                requires_host_receipt: requires_host_approval_receipt,
                secret: ctx.secret,
                parent_cancel: ctx.cancel,
            };
            let annotation = guardian::record_deterministic(
                &ctx.rt.store,
                &g_input,
                GuardianVerdictKind::EscalateNeedsYou,
                "managed background process requires approval",
            );
            let (approval_id, approval_rx) = approvals.register(
                ctx.rt,
                ApprovalRequestSpec {
                    receipt_target: None,
                    active: ctx.active,
                    scope_id: Some(&ctx.root.scope),
                    generation: Some(&ctx.root.generation),
                    call_id: &call.call_id,
                    tool_name: TOOL_PROC_START,
                    target: &target,
                    tier,
                    requires_host_approval_receipt,
                    high_severity: requires_host_approval_receipt
                        || risk == Risk::DestructiveMutation,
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
                    proc_start_with_shadow_taint(&ctx, &call.call_id, &parsed)
                }
            }
        }
        TOOL_PROC_READ_LOG => Ok(execute_proc_read_log(&ctx, &call.call_id, &call.args)),
        TOOL_PROC_LIST_PORTS => Ok(execute_proc_list_ports(&ctx, &call.call_id)),
        TOOL_PROC_STOP => {
            let parsed = match parse_proc_stop_args(&call.args) {
                Ok(p) => p,
                Err(msg) => {
                    return Ok(ToolCallExecution {
                        content: msg,
                        is_error: true,
                    });
                }
            };
            let (_, _, _, verdict, bot_allows) =
                evaluate_policy(ctx.rt, ctx.active, TOOL_PROC_STOP, Risk::CommandExec, false)?;
            if !bot_allows || verdict == Verdict::DenyReadOnlyPlan {
                return Ok(ToolCallExecution {
                    content: "Denied by read-only autonomy policy (L0)".into(),
                    is_error: true,
                });
            }
            Ok(execute_proc_stop(&ctx, &call.call_id, &parsed))
        }
        TOOL_BROWSER_OPEN
        | TOOL_BROWSER_NAVIGATE
        | TOOL_BROWSER_SNAPSHOT
        | TOOL_BROWSER_DIAGNOSTICS
        | TOOL_BROWSER_INTERACT => {
            let name = match call.name.as_str() {
                TOOL_BROWSER_OPEN => TOOL_BROWSER_OPEN,
                TOOL_BROWSER_NAVIGATE => TOOL_BROWSER_NAVIGATE,
                TOOL_BROWSER_SNAPSHOT => TOOL_BROWSER_SNAPSHOT,
                TOOL_BROWSER_DIAGNOSTICS => TOOL_BROWSER_DIAGNOSTICS,
                _ => TOOL_BROWSER_INTERACT,
            };
            let risk = if name == TOOL_BROWSER_INTERACT {
                Risk::WorkspaceWrite
            } else {
                Risk::ReadOnlyProbe
            };
            let (_, _, core_mode, verdict, bot_allows) =
                evaluate_policy(ctx.rt, ctx.active, name, risk, false)?;
            if !bot_allows || verdict == Verdict::DenyReadOnlyPlan {
                return Ok(ToolCallExecution {
                    content: "Denied by read-only autonomy policy (L0)".into(),
                    is_error: true,
                });
            }
            Ok(execute_browser_tool(
                &ctx,
                &call.call_id,
                name,
                &call.args,
                core_mode,
            ))
        }
        TOOL_PLAN_UPDATE_STEP => Ok(execute_plan_update_step(&ctx, &call.call_id, &call.args)),
        _ => Err(Error::Invalid),
    }
}

fn run_shell_with_shadow_taint(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &bash_tool::RunShellArgs,
) -> Result<ToolCallExecution> {
    super::mark_turn_shadow_opaque_exec(&ctx.rt.store, &ctx.active.turn_id)?;
    if !ctx.private_shell(&parsed.command, None) {
        return Ok(blocked("Command denied by workspace privacy policy"));
    }
    Ok(execute_run_shell(ctx, call_id, parsed))
}

// Both admission and settlement must digest the complete, displayable request.
pub(in crate::transport::wire::turns) fn proc_approval_target(
    parsed: &proc_tools::ProcStartArgs,
    secret: &[u8],
) -> Result<String> {
    let target = serde_json::json!({
        "command": parsed.command,
        "cwd_rel": parsed.cwd_rel,
        "ready_pattern": parsed.ready_pattern,
        "port_hint": parsed.port_hint,
    })
    .to_string();
    valid(target.len() <= 512 && parsed.port_hint != Some(0))?;
    let scanner = redactor_with_canary(secret);
    for text in [
        Some(parsed.command.as_str()),
        parsed.cwd_rel.as_deref(),
        parsed.ready_pattern.as_deref(),
        Some(&target),
    ]
    .into_iter()
    .flatten()
    {
        clean_display_label(text, 512)?;
        scanner.inspect(text).map_err(|_| Error::Denied)?;
    }
    Ok(target)
}

fn proc_start_with_shadow_taint(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &proc_tools::ProcStartArgs,
) -> Result<ToolCallExecution> {
    super::mark_turn_shadow_opaque_exec(&ctx.rt.store, &ctx.active.turn_id)?;
    if !ctx.private_shell(&parsed.command, parsed.cwd_rel.as_deref()) {
        return Ok(blocked("Command denied by workspace privacy policy"));
    }
    Ok(execute_proc_start(ctx, call_id, parsed))
}

pub(super) fn wait_for_approval(
    rx: &mpsc::Receiver<ToolApprovalResolution>,
    cancel: &TurnCancel,
    broker: &ApprovalBroker,
    approval_id: &ToolApprovalId,
) -> Result<ToolApprovalResolution> {
    let mut last_check = std::time::Instant::now();
    loop {
        if cancel.is_cancelled() {
            broker.retire(approval_id)?;
            return Err(Error::Stale);
        }
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(res) => {
                broker.remove(approval_id)?;
                return if cancel.is_cancelled() {
                    Err(Error::Stale)
                } else {
                    Ok(res)
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Err(error) = broker.recheck(approval_id, &mut last_check) {
                    cancel.cancel();
                    broker.retire(approval_id)?;
                    return Err(error);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                broker.remove(approval_id)?;
                if cancel.is_cancelled() {
                    return Err(Error::Stale);
                }
                return Ok(ToolApprovalResolution::Rejected);
            }
        }
    }
}

#[cfg(test)]
mod ade_p0_tools_tests {
    use super::browser_tools::*;
    use super::plan_tools::*;
    use super::*;
    use hex_browser::{BrowserError, DevHop};
    use std::{
        net::{IpAddr, Ipv4Addr, Ipv6Addr},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[test]
    fn inv_v49_sec5_02_display_configs_are_case_insensitive() {
        // The separate secret scanner can still veto a mixed-case high-entropy token.
        for key in [
            "i18n.logOutputEncoding=UTF-8",
            "I18N.LOGOUTPUTENCODING=utf-8",
        ] {
            let args = ["-c", key, "log", "--oneline"].map(str::to_owned);
            assert!(is_safe_git_bucket_args(&args));
        }
    }

    struct MockBrowserBackend {
        calls: Arc<AtomicUsize>,
    }

    impl BrowserBackendAdapter for MockBrowserBackend {
        fn open(&self, _session_id: &SessionId, _url: &str) -> Result<()> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn navigate(&self, _s: &SessionId, _a: &str, _u: Option<&str>) -> Result<()> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn snapshot(&self, _s: &SessionId) -> Result<BrowserSnapshotSummary> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Ok(BrowserSnapshotSummary {
                url: "http://127.0.0.1:4100/app".into(),
                title: "Dev App".into(),
                dom_summary: "x".repeat(20_000),
                element_refs: vec!["el-1".into()],
            })
        }
        fn diagnostics(&self, _s: &SessionId) -> Result<serde_json::Value> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Ok(serde_json::json!({
                "console": ["Warning: Each child in a list should have a unique key prop"],
                "secret_leak": "sk-ant-api03-1234567890abcdef1234567890"
            }))
        }
        fn interact(
            &self,
            _s: &SessionId,
            action: &str,
            element_ref: Option<&str>,
            text: Option<&str>,
        ) -> Result<BrowserInteractResult> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Ok(BrowserInteractResult {
                action: action.to_owned(),
                element_ref: element_ref.map(str::to_owned),
                draft_annotation: text.map(str::to_owned),
            })
        }
    }

    #[test]
    fn inv_ade_15_16_17_browser_egress_fail_closed_loopback_and_untrusted_wrapping() -> Result<()> {
        let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
        let other_sid = SessionId::new(uuid::Uuid::now_v7().to_string());
        let scope = WorkspaceScopeId::new("dir-test-scope");

        // 1. Default production gateway fails closed (0 unconstrained outbound bytes).
        let default_gw = AdeBrowserGateway::new(None);
        default_gw.ensure_session_bound(sid.clone(), scope.clone(), "g1".into())?;
        assert!(
            default_gw
                .invoke(&BrowserInvokeRequest {
                    session_id: &sid,
                    workspace_scope_id: &scope,
                    generation: "g1",
                    mode: CoreMode::WorkspaceAuto,
                    tool_name: TOOL_BROWSER_OPEN,
                    args: &serde_json::json!({ "url": "http://127.0.0.1:3000" }),
                    secret: b"",
                })
                .is_err()
        );

        // 2. Production `install_transport` seam on `AdeBrowserGateway::global()` (`INV-ADE-16, 17`).
        let unauthorized_hits = Arc::new(AtomicUsize::new(0));
        let authorized_hits = Arc::new(AtomicUsize::new(0));
        let u_hits = Arc::clone(&unauthorized_hits);
        let a_hits = Arc::clone(&authorized_hits);
        let rebind_evil = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let rebind_flag = Arc::clone(&rebind_evil);

        let proc_host = Arc::new(crate::pty::proc_host::ManagedProcHost::default());
        let connector = SessionLoopbackConnector::with_hooks(
            proc_host,
            Arc::new(move |host| {
                if rebind_flag.load(Ordering::Acquire) {
                    return Ok(vec![
                        IpAddr::V4(Ipv4Addr::LOCALHOST),
                        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
                    ]);
                }
                match host {
                    "localhost" | "127.0.0.1" => Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
                    "[::1]" | "::1" => Ok(vec![IpAddr::V6(Ipv6Addr::LOCALHOST)]),
                    _ => Err(BrowserError::Denied),
                }
            }),
            Arc::new(move |addr, _hop, _url| {
                if addr.ip().is_loopback() && addr.port() == 4100 {
                    a_hits.fetch_add(1, Ordering::AcqRel);
                } else {
                    u_hits.fetch_add(1, Ordering::AcqRel);
                }
                Ok(())
            }),
        );
        connector.register_control_port(9999);
        connector.grant_human_port(sid.clone(), 4100, 1);
        // Control port takes precedence even if human granted!
        connector.grant_human_port(sid.clone(), 9999, 1);

        let backend_calls = Arc::new(AtomicUsize::new(0));
        let gw = AdeBrowserGateway::global();
        struct ResetGlobal;
        impl Drop for ResetGlobal {
            fn drop(&mut self) {
                AdeBrowserGateway::global().install_transport(None);
            }
        }
        let _reset = ResetGlobal;
        gw.install_transport(Some(ControlledBrowserTransport {
            connector: connector.clone(),
            backend: Arc::new(MockBrowserBackend {
                calls: Arc::clone(&backend_calls),
            }),
        }));
        gw.ensure_session_bound(sid.clone(), scope.clone(), "g1".into())?;

        // Open via production `invoke` registers & navigates authorized origin; rejects control port!
        let open_out = gw.invoke(&BrowserInvokeRequest {
            session_id: &sid,
            workspace_scope_id: &scope,
            generation: "g1",
            mode: CoreMode::WorkspaceAuto,
            tool_name: TOOL_BROWSER_OPEN,
            args: &serde_json::json!({ "url": "http://127.0.0.1:4100/home" }),
            secret: b"",
        })?;
        assert!(open_out.contains(UNTRUSTED_WEB_DATA_MARKER));
        assert!(
            gw.invoke(&BrowserInvokeRequest {
                session_id: &sid,
                workspace_scope_id: &scope,
                generation: "g1",
                mode: CoreMode::WorkspaceAuto,
                tool_name: TOOL_BROWSER_OPEN,
                args: &serde_json::json!({ "url": "http://127.0.0.1:9999/control" }),
                secret: b"",
            })
            .is_err()
        );
        gw.register_origin(&sid, "http://[::1]:4100")?;
        gw.register_origin(&sid, "ws://127.0.0.1:4100")?;
        // Control port registration hard-rejected!
        assert!(gw.register_origin(&sid, "http://127.0.0.1:9999").is_err());

        // Authorized IPv4 (via open above + navigate), IPv6, and WebSocket HMR hops succeed!
        let nav_out = gw.invoke(&BrowserInvokeRequest {
            session_id: &sid,
            workspace_scope_id: &scope,
            generation: "g1",
            mode: CoreMode::WorkspaceAuto,
            tool_name: TOOL_BROWSER_NAVIGATE,
            args: &serde_json::json!({ "action": "goto", "url": "http://127.0.0.1:4100/app" }),
            secret: b"",
        })?;
        assert!(nav_out.contains(UNTRUSTED_WEB_DATA_MARKER));
        gw.dispatch_hop(&sid, DevHop::Navigation, "http://[::1]:4100/home")?;
        gw.dispatch_hop(&sid, DevHop::WebSocket, "ws://127.0.0.1:4100/hmr")?;
        assert_eq!(authorized_hits.load(Ordering::Acquire), 4);

        // Unauthorized metadata IP, private LAN, unregistered port, control port -> 0 bytes sent!
        for bad in [
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.1:4100/",
            "http://127.0.0.1:4101/",
            "http://127.0.0.1:9999/control",
        ] {
            assert!(gw.dispatch_hop(&sid, DevHop::Redirect, bad).is_err());
        }
        // Mixed A/AAAA / DNS rebinding to metadata IP -> 0 bytes sent!
        rebind_evil.store(true, Ordering::Release);
        assert!(
            gw.dispatch_hop(&sid, DevHop::Subresource, "http://127.0.0.1:4100/x.js")
                .is_err()
        );
        rebind_evil.store(false, Ordering::Release);
        assert_eq!(unauthorized_hits.load(Ordering::Acquire), 0);

        // INV-ADE-15: Snapshot capped <= 12 KiB, untrusted marker present, diagnostics redacted!
        let snap_out = gw.invoke(&BrowserInvokeRequest {
            session_id: &sid,
            workspace_scope_id: &scope,
            generation: "g1",
            mode: CoreMode::WorkspaceAuto,
            tool_name: TOOL_BROWSER_SNAPSHOT,
            args: &serde_json::json!({}),
            secret: b"",
        })?;
        assert!(snap_out.len() <= MAX_BROWSER_SNAPSHOT_BYTES);
        assert!(snap_out.contains(UNTRUSTED_WEB_DATA_MARKER));

        let diag_out = gw.invoke(&BrowserInvokeRequest {
            session_id: &sid,
            workspace_scope_id: &scope,
            generation: "g1",
            mode: CoreMode::WorkspaceAuto,
            tool_name: TOOL_BROWSER_DIAGNOSTICS,
            args: &serde_json::json!({}),
            secret: b"",
        })?;
        assert!(diag_out.contains(UNTRUSTED_WEB_DATA_MARKER));
        assert!(!diag_out.contains("sk-ant-api03-1234567890abcdef1234567890"));

        // Stale element_ref & ReadOnlyPlan interact & cross-session rejected!
        assert!(matches!(
            gw.invoke(&BrowserInvokeRequest {
                session_id: &sid,
                workspace_scope_id: &scope,
                generation: "g1",
                mode: CoreMode::WorkspaceAuto,
                tool_name: TOOL_BROWSER_INTERACT,
                args: &serde_json::json!({ "action": "click", "element_ref": "stale-99" }),
                secret: b"",
            }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            gw.invoke(&BrowserInvokeRequest {
                session_id: &sid,
                workspace_scope_id: &scope,
                generation: "g1",
                mode: CoreMode::ReadOnlyPlan,
                tool_name: TOOL_BROWSER_INTERACT,
                args: &serde_json::json!({ "action": "click", "element_ref": "el-1" }),
                secret: b"",
            }),
            Err(Error::Denied)
        ));
        assert!(matches!(
            gw.invoke(&BrowserInvokeRequest {
                session_id: &other_sid,
                workspace_scope_id: &scope,
                generation: "g1",
                mode: CoreMode::WorkspaceAuto,
                tool_name: TOOL_BROWSER_SNAPSHOT,
                args: &serde_json::json!({}),
                secret: b"",
            }),
            Err(Error::Denied)
        ));

        // Valid interact annotation stays draft (`requires_human_confirmation: true`).
        let inter = gw.invoke(&BrowserInvokeRequest {
            session_id: &sid,
            workspace_scope_id: &scope,
            generation: "g1",
            mode: CoreMode::WorkspaceAuto,
            tool_name: TOOL_BROWSER_INTERACT,
            args: &serde_json::json!({ "action": "annotate_draft", "element_ref": "el-1", "text": "fix button" }),
            secret: b"",
        })?;
        assert!(inter.contains("\"requires_human_confirmation\":true"));

        // Revocation closes persistent WebSocket stream and rejects further calls (`INV-ADE-16`).
        gw.revoke_session(&sid);
        assert!(connector.closed_stream_count() >= 1);
        assert!(
            gw.dispatch_hop(&sid, DevHop::Navigation, "http://127.0.0.1:4100/home")
                .is_err()
        );

        // Owner/generation change revokes access (`INV-ADE-16`).
        let sid2 = SessionId::new(uuid::Uuid::now_v7().to_string());
        connector.grant_human_port(sid2.clone(), 4100, 1);
        gw.ensure_session_bound(sid2.clone(), scope, "g1".into())?;
        gw.register_origin(&sid2, "http://127.0.0.1:4100")?;
        connector.grant_human_port(sid2.clone(), 4100, 2); // service owner changed!
        assert!(
            gw.dispatch_hop(&sid2, DevHop::Navigation, "http://127.0.0.1:4100/home")
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn inv_ade_24_plan_update_step_cas_idempotency_and_redaction() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE wire_records(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));
             CREATE TABLE w3_plans(plan TEXT PRIMARY KEY, session TEXT NOT NULL, turn TEXT UNIQUE NOT NULL, epoch INTEGER NOT NULL, generation TEXT, body TEXT NOT NULL);",
        )?;
        let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
        let ws = WorkspaceScopeId::new("dir-plan-scope");
        let plan_id = ProposedPlanId::new(uuid::Uuid::now_v7().to_string());
        let summary = SessionSummary {
            session_id: sid.clone(),
            host_id: ExecutionHostId::local(),
            title: "Plan Test".into(),
            target: SessionTarget::DirectBot {
                bot_id: BotId::new("bot-1"),
            },
            workspace: WorkspaceScope::Directory {
                scope_id: ws.clone(),
                dir_hash: Sha256Hex::new("a".repeat(64)),
                display_name: "ws".into(),
            },
            last_seq: SafeU64::ZERO,
            is_running: false,
            active_cua_state: None,
            created_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
            updated_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
            pinned: false,
            archived: false,
            is_instant: false,
            has_needs_you: false,
            permission_mode: SessionPermissionMode::WorkspaceAuto,
            parent_session_id: None,
            forked_from_seq: None,
            avatar_hash: None,
        };
        db.execute(
            "INSERT INTO wire_records VALUES('SessionSummary', ?, ?)",
            rusqlite::params![
                sid.as_str(),
                serde_json::to_string(&summary).map_err(|_| Error::Invalid)?
            ],
        )?;
        let mut card = ProposedPlanCard {
            plan_id: plan_id.clone(),
            session_id: sid.clone(),
            turn_id: Some(TurnId::new("t-1")),
            title: "Build ADE".into(),
            steps: vec![
                ProposedPlanStep {
                    step_id: "1".into(),
                    summary: "Create API".into(),
                    completed: false,
                    evidence_summary: None,
                },
                ProposedPlanStep {
                    step_id: "2".into(),
                    summary: "Run tests".into(),
                    completed: false,
                    evidence_summary: None,
                },
            ],
            status: ProposedPlanStatus::Pending,
            revision_note: None,
            created_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
            updated_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
            workspace_scope_id: Some(ws.clone()),
        };
        db.execute(
            "INSERT INTO w3_plans VALUES(?, ?, 't-1', 1, 'g1', ?)",
            rusqlite::params![
                plan_id.as_str(),
                sid.as_str(),
                serde_json::to_string(&card).map_err(|_| Error::Invalid)?
            ],
        )?;

        // 1. Unapproved plan rejected!
        let req = PlanStepUpdateRequest {
            session_id: sid.clone(),
            workspace_scope_id: Some(ws.clone()),
            plan_id: plan_id.clone(),
            step_id: "1".into(),
            completed: true,
            evidence_summary: Some("tests passed".into()),
            expected_version: Some(1),
            expected_plan_digest: None,
        };
        assert!(matches!(
            update_plan_step(&db, &req, b""),
            Err(Error::Denied)
        ));

        // 2. Approve plan; missing evidence NEVER fabricates "verified" (rejected fail-closed!).
        card.status = ProposedPlanStatus::Approved;
        let approved_body = serde_json::to_string(&card).map_err(|_| Error::Invalid)?;
        db.execute(
            "UPDATE w3_plans SET body=? WHERE plan=?",
            rusqlite::params![approved_body, plan_id.as_str()],
        )?;
        let missing_ev = PlanStepUpdateRequest {
            evidence_summary: None,
            ..req.clone()
        };
        assert!(matches!(
            update_plan_step(&db, &missing_ev, b""),
            Err(Error::Invalid)
        ));
        let blank_ev = PlanStepUpdateRequest {
            evidence_summary: Some("   ".into()),
            ..req.clone()
        };
        assert!(matches!(
            update_plan_step(&db, &blank_ev, b""),
            Err(Error::Invalid)
        ));

        // Wrong CAS version -> Stale; valid update -> version 2 + persisted anchor <= 2048 B!
        let stale_req = PlanStepUpdateRequest {
            expected_version: Some(99),
            ..req.clone()
        };
        assert!(matches!(
            update_plan_step(&db, &stale_req, b""),
            Err(Error::Stale)
        ));

        let v1_digest = hex_core::sha256(format!("v1:{approved_body}").as_bytes()).to_hex();
        let with_secret = PlanStepUpdateRequest {
            evidence_summary: Some("ok sk-ant-api03-1234567890abcdef1234567890".into()),
            expected_plan_digest: Some(v1_digest.clone()),
            ..req.clone()
        };
        let out1 = update_plan_step(&db, &with_secret, b"")?;
        assert!(out1.changed);
        assert_eq!(out1.version, 2);
        assert_eq!(out1.completed_steps, 1);
        assert_ne!(out1.plan_digest, v1_digest);
        assert!(out1.anchor_preview.len() <= hex_core::plan_anchor::MAX_PLAN_ANCHOR_BYTES);
        assert!(out1.anchor_preview.contains("[x] 1 Create API"));
        let stored_body: String = db.query_row(
            "SELECT body FROM w3_plans WHERE plan=?",
            [plan_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(!stored_body.contains("sk-ant-api03-1234567890abcdef1234567890"));
        assert!(!stored_body.contains("\"verified\""));
        let anchor_rec: String = db.query_row(
            "SELECT body FROM wire_records WHERE kind='ApprovedPlanAnchor' AND id=?",
            [plan_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(anchor_rec.contains(&out1.plan_digest));
        assert!(anchor_rec.contains("[x] 1 Create API"));

        // 3. Stale v1 plan digest rejected immediately after advancing to v2!
        let stale_dig_req = PlanStepUpdateRequest {
            step_id: "2".into(),
            expected_version: None,
            expected_plan_digest: Some(v1_digest),
            ..req.clone()
        };
        assert!(matches!(
            update_plan_step(&db, &stale_dig_req, b""),
            Err(Error::Stale)
        ));

        // 4. Duplicate step update is idempotent (version stays 2, changed == false)!
        let dup_req = PlanStepUpdateRequest {
            expected_version: Some(2),
            expected_plan_digest: Some(out1.plan_digest),
            ..req
        };
        let out2 = update_plan_step(&db, &dup_req, b"")?;
        assert!(!out2.changed);
        assert_eq!(out2.version, 2);
        Ok(())
    }

    #[test]
    fn inv_ade_24_plan_l1_speculative_invalidation_and_receipt_rollback() -> Result<()> {
        use crate::transport::wire::{
            context::{
                assemble::{AssembleInput, assemble},
                speculative,
            },
            turns::outbox::{self, EnqueueJob, OutboxLane},
            w3_work,
        };
        let dir = tempfile::TempDir::new_in("/tmp")?;
        let store = crate::store::Store::open(dir.path())?;

        let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
        let ws = WorkspaceScopeId::new(format!("dir-{}", "b".repeat(64)));
        let bot_id = BotId::new("bot-plan-l1");
        let backend_id = BackendId::new("bk-plan-l1");
        let plan_id = ProposedPlanId::new(uuid::Uuid::now_v7().to_string());
        let turn_id = TurnId::new(uuid::Uuid::now_v7().to_string());
        let ts1 = SafeU64::new(1_700_000_000_000).map_err(|_| Error::Invalid)?;

        let bot = Bot {
            bot_id: bot_id.clone(),
            display_name: "Plan Bot".into(),
            color_token: "blue".into(),
            soul: Soul {
                markdown: "Follow approved plans strictly.".into(),
                soul_rev: SafeU64::new(1).map_err(|_| Error::Invalid)?,
                estimated_tokens: 16,
                updated_at_ms: ts1,
            },
            fallback_chain_id: FallbackChainId::new("fc-plan-l1"),
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            created_at_ms: ts1,
            updated_at_ms: ts1,
            default_workspace_id: Some(ws.clone()),
            capability_overrides: vec![],
            estimated_mcp_context_tokens: 0,
            look_around: LookAroundConfig::default(),
            avatar: None,
            persona: None,
        };
        let old_seq_u64 = 12u64;
        let summary = SessionSummary {
            session_id: sid.clone(),
            host_id: ExecutionHostId::local(),
            title: "Plan L1 Test".into(),
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Directory {
                scope_id: ws.clone(),
                dir_hash: Sha256Hex::new("b".repeat(64)),
                display_name: "ws".into(),
            },
            last_seq: SafeU64::new(old_seq_u64).map_err(|_| Error::Invalid)?,
            is_running: false,
            active_cua_state: None,
            created_at_ms: ts1,
            updated_at_ms: ts1,
            pinned: false,
            archived: false,
            is_instant: false,
            has_needs_you: false,
            permission_mode: SessionPermissionMode::WorkspaceAuto,
            parent_session_id: None,
            forked_from_seq: None,
            avatar_hash: None,
        };
        let card = ProposedPlanCard {
            plan_id: plan_id.clone(),
            session_id: sid.clone(),
            turn_id: Some(turn_id.clone()),
            title: "Ship ADE P0".into(),
            steps: vec![
                ProposedPlanStep {
                    step_id: "1".into(),
                    summary: "Create API".into(),
                    completed: false,
                    evidence_summary: None,
                },
                ProposedPlanStep {
                    step_id: "2".into(),
                    summary: "Verify gates".into(),
                    completed: false,
                    evidence_summary: None,
                },
            ],
            status: ProposedPlanStatus::Approved,
            revision_note: None,
            created_at_ms: ts1,
            updated_at_ms: ts1,
            workspace_scope_id: Some(ws.clone()),
        };
        let v1_anchor_text =
            "## Approved Plan (v1): Ship ADE P0\n- [ ] 1 Create API\n- [ ] 2 Verify gates";
        let active = Active {
            sent_effort: None,
            online: false,
            turn_id: turn_id.clone(),
            session_id: sid.clone(),
            summary: TurnSummary {
                turn_id: turn_id.clone(),
                bot_id: bot_id.clone(),
                attempt_epoch: SafeU64::new(1).map_err(|_| Error::Invalid)?,
                backend_id: backend_id.clone(),
                model_id: "gpt-4o".into(),
                state: TurnState::Streaming,
                started_at_ms: ts1,
                finished_at_ms: None,
            },
        };

        // 1. Seed real tables, prove speculative compaction shrinks & succeeds BEFORE plan update,
        // and capture v1 L1 prompt digest via real `assemble()`.
        let (old_ws_gen, v1_l1_digest) = {
            let sid_c = sid.clone();
            let ws_c = ws.clone();
            let bot_c = bot.clone();
            let summary_c = summary.clone();
            let card_c = card.clone();
            let plan_id_c = plan_id.clone();
            let turn_id_c = turn_id.clone();
            let backend_c = backend_id.clone();
            store.db.write(move |db| {
                db.execute(
                    "INSERT INTO workspace_bindings(scope, generation) VALUES(?, ?)",
                    rusqlite::params![ws_c.as_str(), "gen-l1-1"],
                )?;
                db.execute(
                    "INSERT INTO wire_records(kind, id, body) VALUES('Bot', ?, ?)",
                    rusqlite::params![
                        bot_c.bot_id.as_str(),
                        serde_json::to_string(&bot_c).map_err(|_| Error::Invalid)?
                    ],
                )?;
                db.execute(
                    "INSERT INTO wire_records(kind, id, body) VALUES('SessionSummary', ?, ?)",
                    rusqlite::params![
                        sid_c.as_str(),
                        serde_json::to_string(&summary_c).map_err(|_| Error::Invalid)?
                    ],
                )?;
                FallbackChain {
                    chain_id: bot_c.fallback_chain_id.clone(),
                    name:"Plan".into(),shared:false,
                    slots:vec![FallbackSlot{backend_id:backend_c.clone(),model_id:"gpt-4o".into(),effort:None,permission_profile:Some("controlled_approval".into()),health:FallbackSlotHealth::Ready}],
                    updated_at_ms:ts1,
                }.save(db)?;
                for i in 0..6u64 {
                    let u_seq = SafeU64::new(i * 2 + 1).map_err(|_| Error::Invalid)?;
                    let a_seq = SafeU64::new(i * 2 + 2).map_err(|_| Error::Invalid)?;
                    let u_entry = TimelineEntry {
                        seq: u_seq,
                        session_id: sid_c.clone(),
                        timestamp_ms: ts1,
                        kind: TimelineEntryKind::UserMessage {
                            steered_turn_id: None,
                            text: format!("Turn {i} user prompt: {}", "details ".repeat(48)),
                            attachments: vec![],
                            mentions: vec![],
                            reply_to: None,
                        },
                    };
                    let a_entry = TimelineEntry {
                        seq: a_seq,
                        session_id: sid_c.clone(),
                        timestamp_ms: ts1,
                        kind: TimelineEntryKind::AssistantMessage {
                            interrupted: false,
                            full_text_bytes: None,
                            full_text_sha256: None,
                            bot_id: bot_c.bot_id.clone(),
                            turn_id: turn_id_c.clone(),
                            attempt_epoch: SafeU64::new(1).map_err(|_| Error::Invalid)?,
                            backend_id: backend_c.clone(),
                            model_id: "gpt-4o".into(),
                            text: format!("Turn {i} assistant output: {}", "analysis ".repeat(48)),
                            reasoning_summary: None,
                            tool_receipts: vec![],
                            routing_rationale: None,
                        },
                    };
                    db.execute(
                        "INSERT INTO wire_timeline(session, seq, body) VALUES(?, ?, ?)",
                        rusqlite::params![
                            sid_c.as_str(),
                            u_seq.get() as i64,
                            serde_json::to_string(&u_entry).map_err(|_| Error::Invalid)?
                        ],
                    )?;
                    db.execute(
                        "INSERT INTO wire_timeline(session, seq, body) VALUES(?, ?, ?)",
                        rusqlite::params![
                            sid_c.as_str(),
                            a_seq.get() as i64,
                            serde_json::to_string(&a_entry).map_err(|_| Error::Invalid)?
                        ],
                    )?;
                }
                db.execute(
                    "INSERT INTO w3_plans(plan, session, turn, epoch, generation, body) \
                     VALUES(?, ?, ?, 1, 'gen-l1-1', ?)",
                    rusqlite::params![
                        plan_id_c.as_str(),
                        sid_c.as_str(),
                        turn_id_c.as_str(),
                        serde_json::to_string(&card_c).map_err(|_| Error::Invalid)?
                    ],
                )?;
                let v1_anchor_json = serde_json::to_string(&serde_json::json!({
                    "plan_id": plan_id_c,
                    "session_id": sid_c,
                    "version": 1,
                    "plan_digest": "v1",
                    "anchor_text": v1_anchor_text,
                }))
                .map_err(|_| Error::Invalid)?;
                db.execute(
                    "INSERT INTO wire_records(kind, id, body) VALUES('ApprovedPlanAnchor', ?, ?)",
                    rusqlite::params![plan_id_c.as_str(), v1_anchor_json],
                )?;

                let ws_gen = speculative::workspace_generation(db, &summary_c)?;
                let seeded = speculative::generate_in_tx(
                    db,
                    &sid_c,
                    &bot_c.bot_id,
                    old_seq_u64,
                    ws_gen,
                    ts1.get(),
                )?;
                assert!(seeded, "baseline speculative compaction fixture must succeed");
                let _ = outbox::enqueue(
                    db,
                    EnqueueJob {
                        lane: OutboxLane::SpeculativeCompact,
                        session_id: Some(sid_c.as_str()),
                        dedupe_key: Some("spec:v1"),
                        payload_json: &format!(
                            r#"{{"session_id":"{}","bot_id":"{}","source_through_seq":{},"workspace_generation":{}}}"#,
                            sid_c, bot_c.bot_id, old_seq_u64, ws_gen
                        ),
                        priority: -10,
                        max_attempts: None,
                        now_ms: ts1.get(),
                    },
                )
                .map_err(|_| Error::Invalid)?;

                let l1_v1 = assemble(
                    db,
                    AssembleInput {
                        extras:None,
                        session: &summary_c,
                        bot: &bot_c,
                        backend_id: &backend_c,
                        model_id: "gpt-4o",
                        api: hex_agent::Api::OpenAiResponses,
                        endpoint: None,
                        tools: &[],
                        workspace_instructions: Some(v1_anchor_text),
                        current_user_input: "continue",
                        through_seq: old_seq_u64,
                        observed_at_ms: ts1.get(),
                        git_dirty_summary: None,
                        quota_warning: None,
                        citations: vec![],
                        media_tokens: 0,
                        diff_annotations_tail: None,
                        intent: hex_core::persona_gate::TurnIntent::CodeEdit,
                    },
                )?;
                assert!(
                    l1_v1
                        .structured
                        .l1_workspace_memory
                        .as_deref()
                        .is_some_and(|s| s.contains("[ ] 1 Create API"))
                );
                Ok((ws_gen, l1_v1.meta.cache_key.l1_digest))
            })?
        };

        // 2. Commit step 1 -> v2 via single-tx `commit_plan_step_with_receipt`:
        let step1_req = PlanStepUpdateRequest {
            session_id: sid.clone(),
            workspace_scope_id: Some(ws.clone()),
            plan_id: plan_id.clone(),
            step_id: "1".into(),
            completed: true,
            evidence_summary: Some("unit tests passed".into()),
            expected_version: Some(1),
            expected_plan_digest: None,
        };
        let active_v2 = active.clone();
        let out_v2 = store.db.write(move |db| {
            commit_plan_step_with_receipt(db, &active_v2, "call-v2".into(), &step1_req, b"")
        })?;
        assert!(out_v2.changed);
        assert_eq!(out_v2.version, 2);

        // Verify:
        // (a) Real `w3_work::plans` & `assemble` L1 reader observe NEW revision v2 + `[x] 1`;
        // (b) Cached speculative compaction & queued outbox jobs were invalidated;
        // (c) In-flight stale `speculative::generate_in_tx(old_seq, old_ws_gen)` writes 0 rows!
        let (v2_plan_body, v2_anchor_raw, v2_last_seq, v2_wire_log_count) = {
            let sid_c = sid.clone();
            let bot_c = bot.clone();
            let backend_c = backend_id.clone();
            let plan_id_c = plan_id.clone();
            let out_digest = out_v2.plan_digest.clone();
            store.db.write(move |db| {
                let plans = w3_work::plans(db, &sid_c)?;
                assert_eq!(plans.len(), 1);
                assert!(plans[0].steps[0].completed);
                assert_eq!(
                    plans[0].steps[0].evidence_summary.as_deref(),
                    Some("unit tests passed")
                );
                let anchor_raw: String = db.query_row(
                    "SELECT body FROM wire_records WHERE kind='ApprovedPlanAnchor' AND id=?",
                    [plan_id_c.as_str()],
                    |r| r.get(0),
                )?;
                let anchor_val: serde_json::Value =
                    serde_json::from_str(&anchor_raw).map_err(|_| Error::Invalid)?;
                assert_eq!(anchor_val.get("version").and_then(|v| v.as_u64()), Some(2));
                assert_eq!(
                    anchor_val.get("plan_digest").and_then(|v| v.as_str()),
                    Some(out_digest.as_str())
                );
                let anchor_text = anchor_val
                    .get("anchor_text")
                    .and_then(|v| v.as_str())
                    .ok_or(Error::Invalid)?;
                assert!(anchor_text.contains("[x] 1 Create API"));

                let fresh_summary = SessionSummary::get(db, &sid_c)?;
                assert!(fresh_summary.last_seq.get() > old_seq_u64);
                let l1_v2 = assemble(
                    db,
                    AssembleInput {
                        extras: None,
                        session: &fresh_summary,
                        bot: &bot_c,
                        backend_id: &backend_c,
                        model_id: "gpt-4o",
                        api: hex_agent::Api::OpenAiResponses,
                        endpoint: None,
                        tools: &[],
                        workspace_instructions: Some(anchor_text),
                        current_user_input: "continue",
                        through_seq: fresh_summary.last_seq.get(),
                        observed_at_ms: ts1.get() + 100,
                        git_dirty_summary: None,
                        quota_warning: None,
                        citations: vec![],
                        media_tokens: 0,
                        diff_annotations_tail: None,
                        intent: hex_core::persona_gate::TurnIntent::CodeEdit,
                    },
                )?;
                assert!(
                    l1_v2
                        .structured
                        .l1_workspace_memory
                        .as_deref()
                        .is_some_and(|s| s.contains("[x] 1 Create API"))
                );
                assert_ne!(l1_v2.meta.cache_key.l1_digest, v1_l1_digest);

                let spec_cnt: i64 = db.query_row(
                    "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
                    [sid_c.as_str()],
                    |r| r.get(0),
                )?;
                assert_eq!(spec_cnt, 0);
                let outbox_cnt: i64 = db.query_row(
                    "SELECT count(*) FROM daemon_outbox \
                     WHERE lane='speculative_compact' AND session_id=? AND state='queued'",
                    [sid_c.as_str()],
                    |r| r.get(0),
                )?;
                assert_eq!(outbox_cnt, 0);

                // In-flight stale speculative compaction captured at old_seq writes 0 rows!
                let stale_write = speculative::generate_in_tx(
                    db,
                    &sid_c,
                    &bot_c.bot_id,
                    old_seq_u64,
                    old_ws_gen,
                    ts1.get() + 500,
                )?;
                assert!(!stale_write);
                let spec_after: i64 = db.query_row(
                    "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
                    [sid_c.as_str()],
                    |r| r.get(0),
                )?;
                assert_eq!(spec_after, 0);

                let p_body: String = db.query_row(
                    "SELECT body FROM w3_plans WHERE plan=?",
                    [plan_id_c.as_str()],
                    |r| r.get(0),
                )?;
                let wl_cnt: i64 =
                    db.query_row("SELECT count(*) FROM wire_log", [], |r| r.get(0))?;
                Ok((p_body, anchor_raw, fresh_summary.last_seq.get(), wl_cnt))
            })?
        };

        // 3. Receipt write failure via SQLite trigger rolls back BOTH `w3_plans` AND anchor!
        store.db.write(|db| {
            db.execute_batch(
                "CREATE TRIGGER test_abort_plan_receipt BEFORE INSERT ON wire_log \
                 BEGIN SELECT RAISE(ABORT, 'injected_receipt_write_failure'); END;",
            )?;
            Ok(())
        })?;
        let step2_req = PlanStepUpdateRequest {
            session_id: sid.clone(),
            workspace_scope_id: Some(ws),
            plan_id: plan_id.clone(),
            step_id: "2".into(),
            completed: true,
            evidence_summary: Some("gates passed".into()),
            expected_version: Some(2),
            expected_plan_digest: Some(out_v2.plan_digest),
        };
        let active_abort = active;
        let abort_res = store.db.write(move |db| {
            commit_plan_step_with_receipt(db, &active_abort, "call-abort".into(), &step2_req, b"")
        });
        assert!(abort_res.is_err());

        {
            let sid_c = sid.clone();
            let plan_id_c = plan_id;
            store.db.write(move |db| {
                db.execute_batch("DROP TRIGGER IF EXISTS test_abort_plan_receipt;")?;
                let (ep, body): (i64, String) = db.query_row(
                    "SELECT epoch, body FROM w3_plans WHERE plan=?",
                    [plan_id_c.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                assert_eq!(ep, 2);
                assert_eq!(body, v2_plan_body);
                let anchor_now: String = db.query_row(
                    "SELECT body FROM wire_records WHERE kind='ApprovedPlanAnchor' AND id=?",
                    [plan_id_c.as_str()],
                    |r| r.get(0),
                )?;
                assert_eq!(anchor_now, v2_anchor_raw);
                let sum_now = SessionSummary::get(db, &sid_c)?;
                assert_eq!(sum_now.last_seq.get(), v2_last_seq);
                let wl_now: i64 =
                    db.query_row("SELECT count(*) FROM wire_log", [], |r| r.get(0))?;
                assert_eq!(wl_now, v2_wire_log_count);
                Ok(())
            })?;
        }

        // 4. Stale cached row in `speculative_compactions` fails `try_activate_tx` with 0 writes!
        let db_path = crate::upgrade::data_root(&store.root).join("main.sqlite");
        drop(store);
        let mut raw_conn = rusqlite::Connection::open(&db_path)?;
        raw_conn.execute(
            "INSERT INTO speculative_compactions \
             (session_id, bot_id, source_through_seq, workspace_generation, \
              masked_through_seq, digest_json, summary_chars, created_at_ms) \
             VALUES(?1, ?2, ?3, ?4, 0, '{}', 2, ?5)",
            rusqlite::params![
                sid.as_str(),
                bot_id.as_str(),
                old_seq_u64 as i64,
                old_ws_gen,
                ts1.get() as i64
            ],
        )?;
        let activated = speculative::try_activate_tx(&mut raw_conn, &sid, &bot_id, None)?;
        assert!(!activated);
        let summary_rows: i64 = raw_conn.query_row(
            "SELECT count(*) FROM context_summaries WHERE session=?",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(summary_rows, 0);
        Ok(())
    }

    #[test]
    fn opaque_exec_sqlite_read_failure_aborts_before_spawning_shell_or_proc() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::TempDir::new_in("/tmp")?;
        let store_dir = tmp.path().join("store");
        let ledger_dir = tmp.path().join("ledger");
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&store_dir)?;
        std::fs::create_dir_all(&ledger_dir)?;
        std::fs::create_dir_all(&ws_dir)?;
        std::fs::set_permissions(&store_dir, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&ledger_dir, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&ws_dir, std::fs::Permissions::from_mode(0o700))?;
        let ws_canonical = ws_dir.canonicalize()?;

        let store = Store::open(&store_dir)?;
        let scope = WorkspaceScopeId::new(
            crate::memory::WorkspaceScope::resolve(Some(&ws_canonical))?
                .id()
                .ok_or(Error::Invalid)?,
        );
        let sid = SessionId::new("s-opaque-failclosed");
        let tid = TurnId::new("t-opaque-failclosed");
        let root = files::Root::from_verified(
            sid.clone(),
            scope,
            "g-failclosed".into(),
            workspace::fingerprint(&ws_canonical)?,
            ws_canonical.clone(),
        )?;
        let rt = Runtime {
            store: store.clone(),
            changes: Changes::default(),
            ledger: crate::telemetry_store::Telemetry::open(&ledger_dir)?,
            providers: Providers::default(),
            spool: None,
        };
        let active = Active {
            sent_effort: None,
            online: false,
            turn_id: tid,
            session_id: sid,
            summary: TurnSummary {
                turn_id: TurnId::new("t-opaque-failclosed"),
                bot_id: BotId::new("b-opaque-failclosed"),
                attempt_epoch: SafeU64::new(1).map_err(|_| Error::Invalid)?,
                backend_id: BackendId::new("bk-opaque-failclosed"),
                model_id: "demo-chat".into(),
                state: TurnState::Streaming,
                started_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
                finished_at_ms: None,
            },
        };
        let cancel = TurnCancel::default();
        let shadow = TurnShadowTracker::default();
        let diagnostics = DiagnosticsCoordinator::default();
        let emitted_receipts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = ToolExecCtx {
            rt: &rt,
            active: &active,
            root: &root,
            secret: b"",
            cancel: &cancel,
            shadow: &shadow,
            diagnostics: &diagnostics,
            emitted_receipts: &emitted_receipts,
        };

        // Inject real SQLite read failure on `wire_records`.
        store.db.write(|db| {
            db.execute_batch("DROP TABLE wire_records;")?;
            Ok(())
        })?;

        let sh_res = run_shell_with_shadow_taint(
            &ctx,
            "call-sh-abort",
            &bash_tool::RunShellArgs {
                command: "touch ran.txt".into(),
                timeout_ms: Some(1_000),
            },
        );
        assert!(
            matches!(sh_res, Err(Error::Database(_))),
            "run_shell pre-spawn taint failure must propagate Err: {sh_res:?}"
        );
        assert!(
            !ws_canonical.join("ran.txt").exists(),
            "run_shell MUST NOT spawn subprocess when opaque-exec taint persistence fails"
        );

        let proc_res = proc_start_with_shadow_taint(
            &ctx,
            "call-proc-abort",
            &proc_tools::ProcStartArgs {
                command: "touch ran_proc.txt".into(),
                ready_pattern: None,
                port_hint: None,
                cwd_rel: None,
            },
        );
        assert!(
            matches!(proc_res, Err(Error::Database(_))),
            "proc_start pre-spawn taint failure must propagate Err: {proc_res:?}"
        );
        assert!(
            !ws_canonical.join("ran_proc.txt").exists(),
            "proc_start MUST NOT spawn subprocess when opaque-exec taint persistence fails"
        );
        Ok(())
    }
}
