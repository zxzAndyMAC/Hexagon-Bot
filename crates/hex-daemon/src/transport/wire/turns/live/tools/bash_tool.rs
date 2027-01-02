//! Workspace-scoped shell command primitive (`run_shell`).
//!
//! Enforces destructive-command escalation (`DestructiveMutation`), strict read-only allowlist,
//! A2 `ShellEnvPolicy` toolchain-preserving scrubbed environment (zero API keys/tokens),
//! workspace `cwd` lock, `RunRef` independent PGID with timeout/cancel cascade kill, streaming
//! cross-chunk `SecretRedactor` (`INV-ADE-08`), and W32B2 Spool ingestion with active HTTP
//! `self.secret` canary registration so secrets never hit disk or model context.

pub use super::shell_risk::classify_shell_risk;
use super::{ToolExecCtx, redactor_with_canary, sanitize_for_model};
use crate::{
    Error,
    platform::RunRef,
    pty::{ShellEnvConfig, StreamingRedactor, build_sanitized_shell_env},
    spool::{REDACTED_OMITTED_SUMMARY, SpoolOutcome},
};
use hex_agent::live::ToolCallExecution;
use hex_core::{
    condenser::{SPOOL_SUMMARY_MAX_BYTES, SPOOL_THRESHOLD_BYTES},
    markdown_export::strip_host_home_prefixes,
};
use hex_protocol::{
    ToolExecutionStatus, ToolExecutionTier, ToolReceiptPayload, ToolReceiptSummary,
};
use nix::{
    poll::PollFlags,
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const DEFAULT_SHELL_TIMEOUT_MS: u64 = 30_000;
pub const MAX_SHELL_TIMEOUT_MS: u64 = 120_000;
const MAX_COMMAND_BYTES: usize = 4_096;
const MAX_SHELL_CAPTURE_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunShellArgs {
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

pub fn parse_shell_args(args: &Value) -> std::result::Result<RunShellArgs, String> {
    let parsed: RunShellArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid run_shell arguments".to_owned())?;
    let trimmed = parsed.command.trim();
    if trimmed.is_empty()
        || parsed.command.len() > MAX_COMMAND_BYTES
        || parsed.command.contains('\0')
    {
        return Err("Invalid shell command".to_owned());
    }
    Ok(parsed)
}

/// Builds the sanitized toolchain-preserving environment for `run_shell` (`P0-3`, `INV-ADE-07`).
pub fn build_run_shell_env(
    cfg: &ShellEnvConfig,
    isolated_home: &Path,
    secret: &[u8],
) -> crate::Result<BTreeMap<String, String>> {
    let redactor = redactor_with_canary(secret);
    build_sanitized_shell_env(cfg, isolated_home, &redactor)
}

pub(super) fn execute_run_shell(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &RunShellArgs,
) -> ToolCallExecution {
    match run_shell_inner(ctx, call_id, parsed) {
        Ok(exec) => exec,
        Err(msg) => ToolCallExecution {
            content: msg,
            is_error: true,
        },
    }
}

fn run_shell_inner(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &RunShellArgs,
) -> std::result::Result<ToolCallExecution, String> {
    if ctx.cancel.is_cancelled() {
        return Err("Turn cancelled before run_shell".to_owned());
    }
    let root_check = ctx.root.clone();
    ctx.rt
        .store
        .db
        .call(move |db| root_check.check(db))
        .map_err(|_| "Workspace binding is no longer valid".to_owned())?;
    // Verify workspace root FD still matches expected identity before spawn.
    let _pinned_dir = ctx
        .root
        .dir(None)
        .map_err(|_| "Workspace directory verification failed".to_owned())?;

    let timeout_ms = parsed
        .timeout_ms
        .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
        .clamp(100, MAX_SHELL_TIMEOUT_MS);
    let timeout = Duration::from_millis(timeout_ms);

    let isolated_home = tempfile::Builder::new()
        .prefix("hex-shell-home-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| "Failed to create isolated HOME".to_owned())?;

    let env_cfg = ShellEnvConfig::default();
    let env_map = build_run_shell_env(&env_cfg, isolated_home.path(), ctx.secret)
        .map_err(|_| "Failed to construct sanitized shell environment".to_owned())?;

    let (mut reader, writer) =
        std::io::pipe().map_err(|_| "Failed to create shell output pipe".to_owned())?;
    let writer_err = writer
        .try_clone()
        .map_err(|_| "Failed to clone shell output pipe".to_owned())?;

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", &parsed.command])
        .current_dir(ctx.root.path())
        .env_clear()
        .envs(&env_map)
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err));

    let started = Instant::now();
    let mut run =
        RunRef::launch(&mut cmd, false).map_err(|_| "Failed to spawn shell process".to_owned())?;
    // Drop `cmd` immediately so the parent closes its copies of the pipe write-ends and
    // `reader` observes EOF as soon as the child process group exits.
    drop(cmd);
    let deadline = started + timeout;
    let redactor = redactor_with_canary(ctx.secret);
    let mut stream_redactor = StreamingRedactor::new(redactor.clone());
    let mut redacted_text = String::new();
    let mut buf = [0u8; 4096];
    let mut timed_out = false;
    let mut cancelled = false;
    let mut capture_truncated = false;

    loop {
        if ctx.cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        let slice = (Instant::now() + Duration::from_millis(40)).min(deadline);
        match crate::platform::ready(&reader, PollFlags::POLLIN, slice) {
            Ok(()) => match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let clean = stream_redactor.push_bytes(&buf[..n]);
                    append_bounded(&mut redacted_text, &clean, &mut capture_truncated);
                }
                Err(_) => break,
            },
            Err(Error::Eof) => break,
            Err(Error::Timeout) => continue,
            Err(_) => break,
        }
    }

    let tail = stream_redactor.finish();
    append_bounded(&mut redacted_text, &tail, &mut capture_truncated);

    let pgid = run.owned_group();
    if timed_out || cancelled {
        let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
    }
    let report = run.stop();
    let duration_ms = started.elapsed().as_millis() as u64;
    let exit_code = report.leader_exit.and_then(|s| s.code());

    if cancelled {
        return Err("Shell command cancelled".to_owned());
    }

    // Strip the per-command HOME before a spool summary can split its path.
    if let Some(home) = isolated_home.path().to_str() {
        redacted_text = redacted_text.replace(home, "<tmp>");
    }
    let model_output = format_shell_output(
        &redacted_text,
        ctx.rt.spool.as_deref(),
        &redactor,
        ctx.secret,
        timed_out,
        capture_truncated,
        exit_code,
    );

    let is_error = timed_out || exit_code != Some(0);
    let display = |text: &str| {
        hex_agent::live::NativeBinding::shell_receipt_text(text, &redactor, ctx.root.path())
    };
    let tail_preview = display(&model_output);
    let command = bounded_tail(&display(&parsed.command), 256);
    let model_output = strip_host_home_prefixes(&model_output);
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: "run_shell".into(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status: if is_error {
            ToolExecutionStatus::Failed
        } else {
            ToolExecutionStatus::Committed
        },
        summary: if timed_out {
            format!("Command timed out after {timeout_ms}ms")
        } else {
            format!("Exited with code {}", exit_code.unwrap_or(-1))
        },
        digest: None,
        affected_target: Some(command.clone()),
        payload: Some(ToolReceiptPayload::Bash {
            command,
            cwd: Some("<workspace>".into()),
            exit_code,
            duration_ms: hex_protocol::SafeU64::new(duration_ms).ok(),
            stdout_tail: Some(tail_preview),
            stderr_tail: None,
        }),
    };
    let active = ctx.active.clone();
    let _ = ctx
        .rt
        .store
        .db
        .write(move |db| active.publish_tool(db, receipt, None));
    ctx.rt.changes.notify();

    Ok(ToolCallExecution {
        content: model_output,
        is_error,
    })
}

fn append_bounded(dst: &mut String, chunk: &str, truncated: &mut bool) {
    if chunk.is_empty() {
        return;
    }
    let room = MAX_SHELL_CAPTURE_BYTES.saturating_sub(dst.len());
    if room == 0 {
        *truncated = true;
        return;
    }
    if chunk.len() <= room {
        dst.push_str(chunk);
    } else {
        let cut = chunk.floor_char_boundary(room);
        dst.push_str(&chunk[..cut]);
        *truncated = true;
    }
}

fn format_shell_output(
    raw: &str,
    spool: Option<&crate::spool::SpoolStore>,
    redactor: &hex_core::SecretRedactor,
    secret: &[u8],
    timed_out: bool,
    capture_truncated: bool,
    exit_code: Option<i32>,
) -> String {
    let body = if raw.len() > SPOOL_THRESHOLD_BYTES {
        if let Some(store) = spool {
            match store.ingest(raw, redactor) {
                Ok(SpoolOutcome::Spooled { summary, .. }) => summary.text,
                Ok(SpoolOutcome::RedactedOmitted(msg)) => msg,
                Ok(SpoolOutcome::Inline(clean)) => clean,
                Err(_) => REDACTED_OMITTED_SUMMARY.to_owned(),
            }
        } else {
            let clean = sanitize_for_model(raw, secret);
            bounded_tail(&clean, SPOOL_SUMMARY_MAX_BYTES)
        }
    } else {
        sanitize_for_model(raw, secret)
    };
    let mut out = String::new();
    if timed_out {
        out.push_str("[timed_out]\n");
    } else if let Some(code) = exit_code {
        out.push_str(&format!("[exit_code: {code}]\n"));
    }
    if capture_truncated {
        out.push_str("[capture_truncated]\n");
    }
    out.push_str(&body);
    out
}

fn bounded_tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_owned()
    } else {
        s[..s.floor_char_boundary(max)].to_owned()
    }
}
