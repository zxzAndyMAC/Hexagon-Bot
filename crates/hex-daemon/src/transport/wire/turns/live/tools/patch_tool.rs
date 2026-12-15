//! Workspace file patching primitive (`apply_patch`).
//!
//! Combines `hex_core::patch_engine::apply_hunks` (4-level tolerance, fail-closed ambiguity,
//! optional hashline anchors, CRLF preservation) with `w3_work/files.rs`'s atomic write kernel,
//! Shadow Git pre/post checkpoints, and lock-free debounced post-edit diagnostics.

use super::{
    ToolExecCtx, check_ancestors_and_file, diagnostics::DiagEditRequest, redactor_with_canary,
    sanitize_for_model,
};
use crate::{
    scm::{ShadowCheckpointStore, ShadowPreTurnCapture},
    transport::wire::w3_work::files,
};
use hex_agent::live::ToolCallExecution;
use hex_core::patch_engine::{PatchError, PatchHunk, apply_hunks};
use hex_protocol::{
    ToolExecutionStatus, ToolExecutionTier, ToolReceiptPayload, ToolReceiptSummary,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};

const MAX_HUNKS_PER_PATCH: usize = 64;

/// Per-turn shadow checkpoint handle ensuring pre-turn capture runs once before first edit.
#[derive(Clone, Default)]
pub struct TurnShadowTracker {
    inner: Arc<Mutex<Option<(ShadowCheckpointStore, ShadowPreTurnCapture)>>>,
}

impl TurnShadowTracker {
    pub fn ensure_pre_turn(
        &self,
        v2_root: &std::path::Path,
        workspace_root: &std::path::Path,
    ) -> std::result::Result<(), String> {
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
    rel_path: String,
    hunks: Vec<RawHunk>,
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
    pub rel_path: String,
    pub hunks: Vec<PatchHunk>,
}

pub fn parse_patch_args(args: &Value) -> std::result::Result<ParsedPatch, String> {
    let raw: RawPatchArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid apply_patch arguments".to_owned())?;
    files::validate_rel_path(&raw.rel_path)
        .map_err(|_| "Invalid or unsafe relative path".to_owned())?;
    if raw.rel_path == ".hexignore"
        || raw
            .rel_path
            .split('/')
            .any(|seg| seg.eq_ignore_ascii_case(".git"))
    {
        return Err("Modifying .hexignore or .git via apply_patch is forbidden".to_owned());
    }
    if raw.hunks.is_empty() || raw.hunks.len() > MAX_HUNKS_PER_PATCH {
        return Err("apply_patch requires 1..=64 hunks".to_owned());
    }
    let mut hunks = Vec::with_capacity(raw.hunks.len());
    for h in raw.hunks {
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
    Ok(ParsedPatch {
        rel_path: raw.rel_path,
        hunks,
    })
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
) -> ToolCallExecution {
    match apply_patch_inner(ctx, call_id, parsed) {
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
) -> std::result::Result<String, String> {
    if ctx.cancel.is_cancelled() {
        return Err("Turn cancelled before apply_patch".to_owned());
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
    check_ancestors_and_file(&shield, &parsed.rel_path, false)?;

    // 1. Pre-write: capture Shadow Checkpoint baseline once per turn + warm diagnostics baseline.
    let v2_root = crate::upgrade::data_root(&ctx.rt.store.root).to_path_buf();
    ctx.shadow.ensure_pre_turn(&v2_root, ctx.root.path())?;
    let diag_req = DiagEditRequest {
        session_id: &ctx.active.session_id,
        scope_id: &ctx.root.scope,
        turn_id: &ctx.active.turn_id,
        workspace_root: ctx.root.path(),
        patched_rel_path: &parsed.rel_path,
        turn_cancel: ctx.cancel,
    };
    ctx.diagnostics.warm_baseline(&diag_req);

    // 2. Lock target via w3_work/files.rs (PrivacyShield + O_NOFOLLOW + flock + nlink==1 + 512 KiB).
    let (mut locked, original) = ctx
        .root
        .lock_patch_target(&parsed.rel_path)
        .map_err(|e| format!("Cannot lock patch target: {e}"))?;

    // 3. Apply 4-level fuzzy patch engine (AmbiguousMatch fail-closed + CRLF preservation).
    let applied = apply_hunks(&original, &parsed.hunks).map_err(format_patch_error)?;
    if applied.content.len() > files::HUNK_LIMIT {
        return Err("Patched file exceeds 512 KiB limit".to_owned());
    }

    // 4. Atomic write via w3_work/files.rs (.part + sync_all + CAS + renameat).
    if applied.content != original {
        ctx.root
            .replace(&parsed.rel_path, &applied.content, Some(&mut locked))
            .map_err(|e| format!("Atomic write failed: {e}"))?;
    }
    drop(locked);

    // 5. Post-write: update Shadow Checkpoint post-state & publish tool receipt.
    ctx.shadow.record_post_turn(ctx.active.turn_id.as_str())?;
    let (added, removed) = count_hunk_delta(&parsed.hunks);
    let receipt = ToolReceiptSummary {
        call_id: call_id.to_owned(),
        tool_name: "apply_patch".into(),
        tier: ToolExecutionTier::WriteOrCommandCard,
        status: ToolExecutionStatus::Committed,
        summary: format!(
            "Patched {} ({} hunk{}, +{} -{})",
            parsed.rel_path,
            applied.applied_hunks.len(),
            if applied.applied_hunks.len() == 1 {
                ""
            } else {
                "s"
            },
            added,
            removed
        ),
        digest: Some(files::sha(&applied.content).into()),
        affected_target: Some(parsed.rel_path.clone()),
        payload: Some(ToolReceiptPayload::FileEdit {
            path: parsed.rel_path.clone(),
            added,
            removed,
            diff_excerpt: None,
        }),
    };
    let active = ctx.active.clone();
    let _ = ctx
        .rt
        .store
        .db
        .write(move |db| active.publish_tool(db, receipt, None));
    ctx.rt.changes.notify();

    // 6. Run debounced post-edit diagnostics (timeout NEVER fails apply_patch).
    let redactor = redactor_with_canary(ctx.secret);
    let diag_tail = ctx.diagnostics.run_post_edit(&diag_req, &redactor);

    let mut summary = format!(
        "Applied {} hunk(s) to {} (sha256: {})",
        applied.applied_hunks.len(),
        parsed.rel_path,
        files::sha(&applied.content)
    );
    if let Some(diag) = diag_tail {
        summary.push('\n');
        summary.push_str(&diag);
    }
    Ok(sanitize_for_model(&summary, ctx.secret))
}

fn count_hunk_delta(hunks: &[PatchHunk]) -> (u32, u32) {
    let mut added = 0u32;
    let mut removed = 0u32;
    for h in hunks {
        let common = h
            .old_lines
            .iter()
            .filter(|l| h.new_lines.contains(l))
            .count();
        added = added.saturating_add(h.new_lines.len().saturating_sub(common) as u32);
        removed = removed.saturating_add(h.old_lines.len().saturating_sub(common) as u32);
    }
    (added, removed)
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
