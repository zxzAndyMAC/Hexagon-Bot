//! Workspace file patching primitive (`apply_patch`).
//!
//! Combines `hex_core::patch_engine` (4-level tolerance, fail-closed ambiguity, optional
//! hashline anchors, CRLF preservation, multi-file batch preflight) with `w3_work/files.rs`'s
//! shared exclusive write lease + crash-recoverable transactional journal, Shadow Git pre/post
//! checkpoints, and lock-free debounced post-edit diagnostics (`P0-2`, `INV-ADE-04`, `INV-ADE-05`).

use super::{
    ToolExecCtx, check_ancestors_and_file, diagnostics::DiagEditRequest, redactor_with_canary,
    sanitize_for_model,
};
use crate::{
    scm::{ShadowCheckpointStore, ShadowPreTurnCapture},
    transport::wire::w3_work::files::{self, BatchExecOptions, BatchFileOp},
};
use hex_agent::live::ToolCallExecution;
use hex_core::{
    SessionPermissionMode as CoreMode,
    patch_engine::{MAX_PATCH_FILES, PatchApproval, PatchError, PatchHunk, apply_hunks},
};
use hex_protocol::{
    ToolExecutionStatus, ToolExecutionTier, ToolReceiptPayload, ToolReceiptSummary,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const MAX_HUNKS_PER_PATCH: usize = 64;

/// Per-turn shadow checkpoint handle ensuring pre-turn capture runs once before first edit.
/// When `Host::run` manages the unified turn-boundary checkpoint (`set_host_managed(true)`),
/// per-call `apply_patch` invocations skip redundant Pre/Post scans (`INV-ADE-21`).
#[derive(Clone, Default)]
pub struct TurnShadowTracker {
    inner: Arc<Mutex<Option<(ShadowCheckpointStore, ShadowPreTurnCapture)>>>,
    host_managed: Arc<AtomicBool>,
}

impl TurnShadowTracker {
    pub fn set_host_managed(&self, managed: bool) {
        self.host_managed.store(managed, Ordering::Release);
    }

    pub fn ensure_pre_turn(
        &self,
        v2_root: &std::path::Path,
        workspace_root: &std::path::Path,
    ) -> std::result::Result<(), String> {
        if self.host_managed.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| "Shadow checkpoint lock poisoned".to_owned())?;
        if guard.is_some() {
            return Ok(());
        }
        let store = ShadowCheckpointStore::open(v2_root, workspace_root)
            .map_err(|_| "Failed to initialize shadow checkpoint".to_owned())?;
        let pre = store
            .capture_pre_turn()
            .map_err(|_| "Failed to capture pre-turn shadow checkpoint".to_owned())?;
        *guard = Some((store, pre));
        Ok(())
    }

    pub fn record_post_turn(&self, turn_id: &str) -> std::result::Result<(), String> {
        if self.host_managed.load(Ordering::Acquire) {
            return Ok(());
        }
        let guard = self
            .inner
            .lock()
            .map_err(|_| "Shadow checkpoint lock poisoned".to_owned())?;
        if let Some((store, pre)) = guard.as_ref() {
            store
                .capture_post_turn(turn_id, pre)
                .map_err(|_| "Failed to capture post-turn shadow checkpoint".to_owned())?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPatchArgs {
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    rel_path: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    hunks: Option<Vec<RawHunk>>,
    #[serde(default)]
    files: Option<Vec<RawBatchItem>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBatchItem {
    #[serde(default)]
    op: Option<String>,
    rel_path: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    hunks: Option<Vec<RawHunk>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHunk {
    #[serde(default)]
    old_start_hint: Option<usize>,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
    #[serde(default)]
    anchor_hashes: Vec<Value>,
}

pub struct ParsedPatch {
    pub ops: Vec<BatchFileOp>,
}

pub(super) type Grant = (
    PatchApproval,
    Option<hex_core::patch_engine::SkillWriteGrant>,
);

impl ParsedPatch {
    pub(super) fn paths(&self) -> Vec<&str> {
        self.ops.iter().map(BatchFileOp::rel_path).collect()
    }
    pub(super) fn has_skill(&self) -> bool {
        self.ops
            .iter()
            .any(|op| hex_core::privacy_shield::is_safe_workspace_skill_path(op.rel_path(), false))
    }

    pub fn primary_rel_path(&self) -> &str {
        self.ops.first().map_or("", BatchFileOp::rel_path)
    }

    pub fn summary_target(&self) -> String {
        if self.ops.len() == 1 {
            self.primary_rel_path().to_owned()
        } else {
            format!("{} files ({}...)", self.ops.len(), self.primary_rel_path())
        }
    }

    pub fn has_delete(&self) -> bool {
        self.ops
            .iter()
            .any(|op| matches!(op, BatchFileOp::Delete { .. }))
    }
}

pub fn parse_patch_args(args: &Value) -> std::result::Result<ParsedPatch, String> {
    let raw: RawPatchArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid apply_patch arguments".to_owned())?;

    let items = if let Some(batch) = raw.files {
        if raw.rel_path.is_some()
            || raw.op.is_some()
            || raw.content.is_some()
            || raw.hunks.is_some()
        {
            return Err("Cannot mix top-level single-file fields with files[] batch".to_owned());
        }
        batch
    } else {
        let rel_path = raw
            .rel_path
            .ok_or_else(|| "apply_patch requires rel_path or files[]".to_owned())?;
        vec![RawBatchItem {
            op: raw.op,
            rel_path,
            content: raw.content,
            hunks: raw.hunks,
        }]
    };

    if items.is_empty() || items.len() > MAX_PATCH_FILES {
        return Err(format!("apply_patch requires 1..={MAX_PATCH_FILES} files"));
    }

    let mut ops = Vec::with_capacity(items.len());
    for item in items {
        ops.push(parse_batch_item(item)?);
    }
    Ok(ParsedPatch { ops })
}

fn parse_batch_item(item: RawBatchItem) -> std::result::Result<BatchFileOp, String> {
    if !hex_core::privacy_shield::is_safe_workspace_skill_path(&item.rel_path, false) {
        files::validate_rel_path(&item.rel_path)
            .map_err(|_| "Invalid or unsafe relative path".to_owned())?;
    }
    if item.rel_path == ".hexignore"
        || item
            .rel_path
            .split('/')
            .any(|seg| seg.eq_ignore_ascii_case(".git"))
    {
        return Err("Modifying .hexignore or .git via apply_patch is forbidden".to_owned());
    }
    let op_kind = item.op.as_deref().unwrap_or("modify");
    match op_kind {
        "create" => {
            if item.hunks.is_some() {
                return Err("create operation does not accept hunks".to_owned());
            }
            let content = item
                .content
                .ok_or_else(|| "create operation requires content".to_owned())?;
            Ok(BatchFileOp::Create {
                rel_path: item.rel_path,
                content,
            })
        }
        "modify" => {
            if item.content.is_some() {
                return Err("modify operation requires hunks, not content".to_owned());
            }
            let raw_hunks = item
                .hunks
                .ok_or_else(|| "modify operation requires hunks".to_owned())?;
            if raw_hunks.is_empty() || raw_hunks.len() > MAX_HUNKS_PER_PATCH {
                return Err("apply_patch requires 1..=64 hunks".to_owned());
            }
            let mut hunks = Vec::with_capacity(raw_hunks.len());
            for h in raw_hunks {
                let mut anchors = Vec::with_capacity(h.anchor_hashes.len());
                for entry in h.anchor_hashes {
                    anchors.push(parse_anchor_hash(&entry)?);
                }
                hunks.push(PatchHunk {
                    old_start_hint: h.old_start_hint,
                    old_lines: h.old_lines,
                    new_lines: h.new_lines,
                    anchor_hashes: anchors,
                });
            }
            Ok(BatchFileOp::Modify {
                rel_path: item.rel_path,
                hunks,
            })
        }
        "delete" => {
            if item.content.is_some() || item.hunks.is_some() {
                return Err("delete operation does not accept content or hunks".to_owned());
            }
            Ok(BatchFileOp::Delete {
                rel_path: item.rel_path,
            })
        }
        _ => Err("Unsupported patch op; expected create, modify, or delete".to_owned()),
    }
}

fn parse_anchor_hash(val: &Value) -> std::result::Result<(usize, [u8; 2]), String> {
    let (idx_u64, hex_str) = if let Some(arr) = val.as_array() {
        if arr.len() != 2 {
            return Err("Invalid anchor_hashes tuple".to_owned());
        }
        let idx = arr[0]
            .as_u64()
            .ok_or_else(|| "Invalid anchor_hashes line index".to_owned())?;
        let hex = arr[1]
            .as_str()
            .ok_or_else(|| "Invalid anchor_hashes hex digest".to_owned())?;
        (idx, hex)
    } else if let Some(obj) = val.as_object() {
        let idx = obj
            .get("line_index")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Invalid anchor_hashes line_index".to_owned())?;
        let hex = obj
            .get("hash")
            .and_then(Value::as_str)
            .ok_or_else(|| "Invalid anchor_hashes hash".to_owned())?;
        (idx, hex)
    } else {
        return Err("Invalid anchor_hashes entry".to_owned());
    };
    let bytes = decode_hex4(hex_str)?;
    Ok((idx_u64 as usize, bytes))
}

fn decode_hex4(s: &str) -> std::result::Result<[u8; 2], String> {
    let b = s.as_bytes();
    if b.len() != 4 {
        return Err("anchor_hashes digest must be 4 hex characters".to_owned());
    }
    let b0 = hex_byte(b[0], b[1])?;
    let b1 = hex_byte(b[2], b[3])?;
    Ok([b0, b1])
}

fn hex_byte(hi: u8, lo: u8) -> std::result::Result<u8, String> {
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err("Invalid hex digit in anchor_hashes".to_owned()),
    };
    Ok((nibble(hi)? << 4) | nibble(lo)?)
}

pub(super) fn execute_apply_patch(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &ParsedPatch,
    effective_mode: CoreMode,
    approval: Grant,
) -> ToolCallExecution {
    match apply_patch_inner(ctx, call_id, parsed, effective_mode, approval) {
        Ok(content) => ToolCallExecution {
            content,
            is_error: false,
        },
        Err(msg) => ToolCallExecution {
            content: msg,
            is_error: true,
        },
    }
}

fn apply_patch_inner(
    ctx: &ToolExecCtx<'_>,
    call_id: &str,
    parsed: &ParsedPatch,
    effective_mode: CoreMode,
    approval: Grant,
) -> std::result::Result<String, String> {
    if ctx.cancel.is_cancelled() {
        return Err("Turn cancelled before apply_patch".to_owned());
    }
    if effective_mode == CoreMode::ReadOnlyPlan {
        return Err("Denied by read-only autonomy policy (L0)".to_owned());
    }
    let _admission = ctx
        .rt
        .store
        .scm
        .admission
        .try_read()
        .map_err(|_| "Workspace write admission blocked".to_owned())?;
    let root_check = ctx.root.clone();
    ctx.rt
        .store
        .db
        .call(move |db| root_check.check(db))
        .map_err(|_| "Workspace binding is no longer valid".to_owned())?;

    let shield = ctx
        .root
        .shield()
        .map_err(|_| "Workspace root verification failed".to_owned())?;
    let (approval, permit) = approval;
    let scope = ctx
        .root
        .patch_context(&parsed.ops, &ctx.active.turn_id, call_id);
    if parsed.has_skill()
        && !permit
            .as_ref()
            .is_some_and(|p| p.matches(scope, &parsed.paths()))
    {
        return Err("Skill patch needs explicit approval".into());
    }
    for op in &parsed.ops {
        if hex_core::privacy_shield::is_safe_workspace_skill_path(op.rel_path(), false) {
            ctx.root
                .check_skill_target(op.rel_path())
                .map_err(|_| "Invalid skill target")?;
            continue;
        }
        if super::is_protected_workspace_metadata_path(op.rel_path()) {
            return Err("Protected workspace metadata".into());
        }
        check_ancestors_and_file(&shield, op.rel_path(), false)?;
    }

    // Surface detailed AmbiguousMatch diagnostics cleanly before batch commit,
    // reading through the managed view so readers never observe half-applied batches (`INV-ADE-05`).
    let v2_root = crate::upgrade::data_root(&ctx.rt.store.root).to_path_buf();
    let journal_dir = v2_root.join("patch-journals");
    let mut single_hunk_count = None;
    for op in &parsed.ops {
        if let BatchFileOp::Modify { rel_path, hunks } = op {
            let current = ctx
                .root
                .read_patch_text(rel_path, &journal_dir, permit.as_ref())
                .map_err(|e| format!("Cannot read patch target: {e}"))?
                .ok_or_else(|| "Cannot read patch target: not found".to_owned())?;
            let applied = apply_hunks(&current, hunks).map_err(format_patch_error)?;
            if applied.content.len() > files::HUNK_LIMIT {
                return Err("Patched file exceeds 512 KiB limit".to_owned());
            }
            if parsed.ops.len() == 1 {
                single_hunk_count = Some(applied.applied_hunks.len());
            }
        }
    }

    // 1. Pre-write: capture Shadow Checkpoint baseline once per turn + warm diagnostics baseline.
    ctx.shadow.ensure_pre_turn(&v2_root, ctx.root.path())?;
    let primary = parsed.primary_rel_path();
    let diag_req = DiagEditRequest {
        session_id: &ctx.active.session_id,
        scope_id: &ctx.root.scope,
        turn_id: &ctx.active.turn_id,
        workspace_root: ctx.root.path(),
        patched_rel_path: primary,
        turn_cancel: ctx.cancel,
    };
    ctx.diagnostics.warm_baseline(&diag_req);

    // 2. Execute full-batch transactional commit under shared exclusive workspace write lease.
    let redactor = redactor_with_canary(ctx.secret);
    let opts = BatchExecOptions {
        journal_dir: Some(journal_dir),
        #[cfg(test)]
        crash_point: None,
    };
    let committed = ctx
        .root
        .execute_verified_batch(
            effective_mode,
            approval,
            &redactor,
            &parsed.ops,
            &opts,
            permit.map(|p| (p, &ctx.active.turn_id, call_id)),
        )
        .map_err(|e| format!("Atomic batch patch failed: {e}"))?;

    // Record the committed write even if post-write checkpointing fails.
    let total_added: u32 = committed.applied_files.iter().map(|f| f.added).sum();
    let total_removed: u32 = committed.applied_files.iter().map(|f| f.removed).sum();
    let primary_sha = committed
        .applied_files
        .first()
        .and_then(|f| f.sha256.clone());
    let summary_text =
        if let (Some(hunk_n), Some(first)) = (single_hunk_count, committed.applied_files.first()) {
            format!(
                "Patched {} ({} hunk{}, +{} -{})",
                first.rel_path,
                hunk_n,
                if hunk_n == 1 { "" } else { "s" },
                total_added,
                total_removed
            )
        } else {
            format!(
                "Applied patch batch ({} file{}, +{} -{})",
                committed.applied_files.len(),
                if committed.applied_files.len() == 1 {
                    ""
                } else {
                    "s"
                },
                total_added,
                total_removed
            )
        };
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: "apply_patch".into(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status: ToolExecutionStatus::Committed,
        summary: summary_text,
        digest: primary_sha.clone().map(Into::into),
        affected_target: Some(parsed.summary_target()),
        payload: Some(ToolReceiptPayload::FileEdit {
            path: primary.to_owned(),
            added: total_added,
            removed: total_removed,
            diff_excerpt: None,
        }),
    };
    let active = ctx.active.clone();
    ctx.rt
        .store
        .db
        .write(move |db| active.publish_effect(db, receipt))
        .map_err(|_| "Patch committed but receipt persistence failed".to_owned())?;
    ctx.rt.changes.notify();

    let window = crate::transport::wire::p2::code_intel::Edit::begin(
        &ctx.rt.store,
        &ctx.root.scope,
        &ctx.active.session_id,
        &ctx.active.turn_id,
        primary,
    )
    .ok();
    // 2b. Durably record exact post-write file digests into the active turn's `Pending`
    // shadow record so reopen recovery can distinguish attributed managed writes from
    // external edits without ever synthesizing attribution on reopen (`INV-ADE-22`).
    let attributed: Vec<(String, Option<String>)> = committed
        .applied_files
        .iter()
        .map(|f| (f.rel_path.clone(), f.sha256.clone()))
        .collect();
    if let Err(err) = super::super::record_turn_shadow_managed_writes(
        &ctx.rt.store,
        &ctx.active.turn_id,
        &attributed,
    ) {
        return Err(format!("Failed to persist shadow write attribution: {err}"));
    }

    // 3. Update the Shadow Checkpoint post-state.
    ctx.shadow.record_post_turn(ctx.active.turn_id.as_str())?;

    // 4. Run debounced post-edit diagnostics (timeout NEVER fails apply_patch).
    let mut delta = Vec::new();
    let diag_tail = ctx.diagnostics.run_delta(&diag_req, &redactor, &mut delta);
    let pulse = window.and_then(|w| w.finish(&ctx.rt.store, delta, &redactor).ok());
    if let Some((_, stop)) = pulse.as_ref() {
        ctx.rt.changes.notify();
        if *stop {
            ctx.cancel.cancel();
        }
    }
    let diag_tail = pulse
        .map(|(body, _)| body)
        .filter(|s| !s.is_empty())
        .or(diag_tail);

    let mut summary =
        if let (Some(hunk_n), Some(first)) = (single_hunk_count, committed.applied_files.first()) {
            format!(
                "Applied {} hunk(s) to {} (sha256: {})",
                hunk_n,
                first.rel_path,
                first.sha256.as_deref().unwrap_or("deleted")
            )
        } else {
            let mut lines = vec![format!(
                "Committed patch batch (receipt: {}, {} file(s)):",
                &committed.receipt[..16],
                committed.applied_files.len()
            )];
            for f in &committed.applied_files {
                lines.push(format!(
                    "- {} {} ({})",
                    f.op,
                    f.rel_path,
                    f.sha256.as_deref().unwrap_or("deleted")
                ));
            }
            lines.join("\n")
        };
    if let Some(diag) = diag_tail {
        summary.push('\n');
        summary.push_str(&diag);
    }
    Ok(sanitize_for_model(&summary, ctx.secret))
}

fn format_patch_error(err: PatchError) -> String {
    match err {
        PatchError::AmbiguousMatch {
            hunk_index,
            level,
            match_count,
            first_lines,
        } => format!(
            "AmbiguousMatch: hunk {hunk_index} matched {match_count} locations at {level:?} (lines {first_lines:?}); add more context or anchor_hashes"
        ),
        other => format!("Patch failed: {other}"),
    }
}
