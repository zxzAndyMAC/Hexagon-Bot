//! Managed background dev server tools (`proc_start`, `proc_read_log`, `proc_list_ports`,
//! `proc_stop`) shared between DirectLlm and B4 local ADE MCP Server (`P0-3`, `INV-ADE-06, 09, 10`).

use super::{ToolExecCtx, check_ancestors_and_file, sanitize_for_model};
use crate::{
    pty::{
        ShellEnvConfig,
        proc_host::{ManagedProcHost, StartProcRequest},
    },
    transport::wire::w3_work::files,
};
use hex_agent::live::ToolCallExecution;
use hex_protocol::{
    MAX_MANAGED_PROCESS_COMMAND_BYTES, MAX_MANAGED_PROCESS_LOG_READ_BYTES,
    MAX_MANAGED_PROCESS_READY_PATTERN_BYTES, ManagedProcessId, SafeU64, ToolExecutionStatus,
    ToolExecutionTier, ToolReceiptSummary,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const TOOL_PROC_START: &str = "proc_start";
pub const TOOL_PROC_READ_LOG: &str = "proc_read_log";
pub const TOOL_PROC_LIST_PORTS: &str = "proc_list_ports";
pub const TOOL_PROC_STOP: &str = "proc_stop";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcStartArgs {
    pub command: String,
    #[serde(default)]
    pub ready_pattern: Option<String>,
    #[serde(default)]
    pub port_hint: Option<u16>,
    #[serde(default)]
    pub cwd_rel: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcReadLogArgs {
    pub proc_id: String,
    #[serde(default)]
    pub cursor: Option<u64>,
    #[serde(default)]
    pub max_bytes: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcStopArgs {
    pub proc_id: String,
}

pub fn parse_proc_start_args(args: &Value) -> std::result::Result<ProcStartArgs, String> {
    let parsed: ProcStartArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid proc_start arguments".to_owned())?;
    let trimmed = parsed.command.trim();
    if trimmed.is_empty()
        || parsed.command.len() > MAX_MANAGED_PROCESS_COMMAND_BYTES
        || parsed.command.contains('\0')
    {
        return Err("Invalid proc_start command".to_owned());
    }
    if let Some(pat) = &parsed.ready_pattern
        && (pat.is_empty()
            || pat.len() > MAX_MANAGED_PROCESS_READY_PATTERN_BYTES
            || pat.contains('\0'))
    {
        return Err("Invalid ready_pattern".to_owned());
    }
    if let Some(rel) = parsed
        .cwd_rel
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".")
    {
        files::validate_rel_path(rel).map_err(|_| "Invalid or unsafe cwd_rel".to_owned())?;
    }
    Ok(parsed)
}

pub fn parse_proc_read_log_args(args: &Value) -> std::result::Result<ProcReadLogArgs, String> {
    let parsed: ProcReadLogArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid proc_read_log arguments".to_owned())?;
    if parsed.proc_id.trim().is_empty() || parsed.proc_id.len() > 128 {
        return Err("Invalid proc_id".to_owned());
    }
    Ok(parsed)
}

pub fn parse_proc_stop_args(args: &Value) -> std::result::Result<ProcStopArgs, String> {
    let parsed: ProcStopArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid proc_stop arguments".to_owned())?;
    if parsed.proc_id.trim().is_empty() || parsed.proc_id.len() > 128 {
        return Err("Invalid proc_id".to_owned());
    }
    Ok(parsed)
}

pub fn run_proc_start(
    host: &ManagedProcHost,
    root: &files::Root,
    parsed: &ProcStartArgs,
    secret: &[u8],
) -> std::result::Result<String, String> {
    start_observed(host, root, parsed, secret, || Ok(()), || false)
}

fn start_observed(
    host: &ManagedProcHost,
    root: &files::Root,
    parsed: &ProcStartArgs,
    secret: &[u8],
    spawned: impl FnOnce() -> crate::Result<()>,
    cancelled: impl Fn() -> bool,
) -> std::result::Result<String, String> {
    let shield = root
        .shield()
        .map_err(|_| "Workspace root verification failed".to_owned())?;
    let cwd_rel = parsed
        .cwd_rel
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".")
        .map(str::to_owned);
    if let Some(dir) = cwd_rel.as_deref() {
        files::validate_rel_path(dir).map_err(|_| "Invalid cwd_rel".to_owned())?;
        check_ancestors_and_file(&shield, dir, true)?;
    }
    let _pinned = root
        .dir(cwd_rel.as_deref())
        .map_err(|_| "Working directory not found or forbidden".to_owned())?;
    let cwd = match &cwd_rel {
        Some(rel) => root.path().join(rel),
        None => root.path().to_path_buf(),
    };
    let mut canaries = Vec::new();
    if let Ok(marker) = std::str::from_utf8(secret)
        && !marker.is_empty()
    {
        canaries.push(marker.to_owned());
    }
    if cancelled() {
        return Err("Cancelled before managed process start".into());
    }
    let outcome = host
        .start_observed(
            StartProcRequest {
                session_id: root.session.clone(),
                workspace_scope_id: root.scope.clone(),
                generation: root.generation.clone(),
                cwd,
                cwd_rel,
                command: parsed.command.clone(),
                ready_pattern: parsed.ready_pattern.clone(),
                port_hint: parsed.port_hint,
                env_config: ShellEnvConfig::default(),
                secret_canaries: canaries,
            },
            spawned,
        )
        .map_err(|e| format!("Failed to start managed process: {e}"))?;
    if cancelled() {
        host.stop_process(&root.session, &outcome.process.proc_id)
            .map_err(|_| "Managed process cleanup unconfirmed".to_owned())?;
        return Err("Cancelled during managed process startup".into());
    }
    let payload = json!({
        "proc_id": outcome.process.proc_id,
        "run_ref_id": outcome.process.run_ref_id,
        "status": outcome.process.status,
        "ready": outcome.ready,
        "initial_log": outcome.initial_log,
    });
    let text = serde_json::to_string(&payload).map_err(|_| "Serialization failed".to_owned())?;
    Ok(sanitize_for_model(&text, secret))
}

pub fn run_proc_read_log(
    host: &ManagedProcHost,
    session_id: &hex_protocol::SessionId,
    parsed: &ProcReadLogArgs,
    secret: &[u8],
) -> std::result::Result<String, String> {
    let cursor =
        SafeU64::new(parsed.cursor.unwrap_or(0)).map_err(|_| "Invalid log cursor".to_owned())?;
    let max_bytes = parsed
        .max_bytes
        .map(|n| n.clamp(1, MAX_MANAGED_PROCESS_LOG_READ_BYTES));
    let slice = host
        .read_log(
            session_id,
            &ManagedProcessId::new(&parsed.proc_id),
            cursor,
            max_bytes,
        )
        .map_err(|e| format!("Cannot read process log: {e}"))?;
    let payload = json!({
        "proc_id": slice.proc_id,
        "cursor": slice.cursor.get(),
        "next_cursor": slice.next_cursor.get(),
        "dropped_bytes": slice.dropped_bytes.get(),
        "redacted": slice.redacted,
        "eof": slice.eof,
        "log_chunk": slice.log_chunk,
    });
    let text = serde_json::to_string(&payload).map_err(|_| "Serialization failed".to_owned())?;
    Ok(sanitize_for_model(&text, secret))
}

pub fn run_proc_list_ports(
    host: &ManagedProcHost,
    session_id: &hex_protocol::SessionId,
    secret: &[u8],
) -> std::result::Result<String, String> {
    let ports = host
        .list_ports(session_id)
        .map_err(|e| format!("Port scan unavailable: {e}"))?;
    let payload = json!({
        "session_id": session_id,
        "ports": ports,
    });
    let text = serde_json::to_string(&payload).map_err(|_| "Serialization failed".to_owned())?;
    Ok(sanitize_for_model(&text, secret))
}

pub fn run_proc_stop(
    host: &ManagedProcHost,
    session_id: &hex_protocol::SessionId,
    parsed: &ProcStopArgs,
) -> std::result::Result<String, String> {
    let out = host
        .stop_process(session_id, &ManagedProcessId::new(&parsed.proc_id))
        .map_err(|e| format!("Failed to stop managed process: {e}"))?;
    let payload = json!({
        "proc_id": out.proc_id,
        "cleanup": out.cleanup,
        "stopped_at_ms": out.stopped_at_ms.get(),
    });
    serde_json::to_string(&payload).map_err(|_| "Serialization failed".to_owned())
}

pub(super) fn execute_proc_start(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &ProcStartArgs,
) -> ToolCallExecution {
    let host = ManagedProcHost::global();
    host.ensure_session_guard_entry(&ctx.active.session_id);
    let mut started = false;
    let res = start_observed(
        host,
        ctx.root,
        parsed,
        ctx.secret,
        || {
            emit_proc_receipt(ctx, call_id, TOOL_PROC_START, &parsed.command, true)?;
            started = true;
            Ok(())
        },
        || ctx.cancel.is_cancelled(),
    );
    if !started {
        let _ = emit_proc_receipt(ctx, call_id, TOOL_PROC_START, &parsed.command, false);
    }
    to_exec(res)
}

pub(super) fn execute_proc_read_log(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    args: &Value,
) -> ToolCallExecution {
    let res = parse_proc_read_log_args(args).and_then(|p| {
        run_proc_read_log(
            ManagedProcHost::global(),
            &ctx.active.session_id,
            &p,
            ctx.secret,
        )
    });
    let _ = emit_proc_receipt(ctx, call_id, TOOL_PROC_READ_LOG, "log", res.is_ok());
    to_exec(res)
}

pub(super) fn execute_proc_list_ports(ctx: &ToolExecCtx<'_>, call_id: &str) -> ToolCallExecution {
    let res = run_proc_list_ports(
        ManagedProcHost::global(),
        &ctx.active.session_id,
        ctx.secret,
    );
    let _ = emit_proc_receipt(ctx, call_id, TOOL_PROC_LIST_PORTS, "ports", res.is_ok());
    to_exec(res)
}

pub(super) fn execute_proc_stop(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &ProcStopArgs,
) -> ToolCallExecution {
    let res = run_proc_stop(ManagedProcHost::global(), &ctx.active.session_id, parsed);
    let _ = emit_proc_receipt(ctx, call_id, TOOL_PROC_STOP, &parsed.proc_id, res.is_ok());
    to_exec(res)
}

fn to_exec(res: std::result::Result<String, String>) -> ToolCallExecution {
    match res {
        Ok(content) => ToolCallExecution {
            content,
            is_error: false,
        },
        Err(content) => ToolCallExecution {
            content,
            is_error: true,
        },
    }
}

fn emit_proc_receipt(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    op: &str,
    target: &str,
    ok: bool,
) -> crate::Result<()> {
    let safe_target = sanitize_for_model(target, ctx.secret);
    let bounded = if safe_target.len() <= 160 {
        safe_target
    } else {
        safe_target[..safe_target.floor_char_boundary(160)].to_owned()
    };
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: op.to_owned(),
        tier: if matches!(op, TOOL_PROC_START | TOOL_PROC_STOP) {
            ToolExecutionTier::WriteOrCommandCard
        } else {
            ToolExecutionTier::ReadChip
        },
        status: if ok {
            ToolExecutionStatus::Committed
        } else {
            ToolExecutionStatus::Failed
        },
        summary: format!("{op} {bounded}"),
        digest: None,
        affected_target: Some(bounded),
        payload: None,
    };
    // Persist the launch (not process completion) before cancellation can skip terminal projection.
    let launch = (ok && op == TOOL_PROC_START).then(String::new);
    let active = ctx.active.clone();
    ctx.rt.store.db.write(move |db| {
        // Projected call IDs are turn-local. Terminal recovery subtracts committed IDs.
        if launch.is_some()
            && db
                .prepare_cached(
                    "SELECT 1 FROM wire_timeline t, json_each(t.body,'$.kind.tool_receipts') r
             WHERE t.session=? AND json_extract(t.body,'$.kind.turn_id')=?
             AND json_extract(r.value,'$.call_id')=? LIMIT 1",
                )?
                .exists([
                    active.session_id.as_str(),
                    active.turn_id.as_str(),
                    receipt.call_id.as_str(),
                ])?
        {
            return Ok(());
        }
        active.publish_tool(db, receipt, launch)?;
        Ok(())
    })?;
    ctx.rt.changes.notify();
    Ok(())
}
