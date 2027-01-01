//! Ephemeral `temp.context_cache` telemetry, Stage-1 masking watermark, and DB read helpers.
use super::*;
use hex_agent::PromptTurnRole;
use hex_core::{
    CacheRegressionSignal, ContentDigest, MemoryId as CoreMemoryId, MemoryScope as CoreMemoryScope,
    PromptCacheKey, Revision, Seq, TimestampMs, TokenCounts,
    condenser::{
        MaskCandidate, MemoryCandidate, ObservationKind, ObservationMasker,
        compute_cache_hit_rate_bps, evaluate_cache_regression, select_memories,
    },
    sha256,
};

#[derive(Clone, Debug)]
pub(in crate::transport::wire) struct CacheMeta {
    pub backend_id: BackendId,
    pub model_id: String,
    pub cache_key: PromptCacheKey,
    pub prefix_tokens: u32,
}

pub(super) struct L2Row {
    pub has_attachments: bool,
    pub seq: u64,
    pub speaker: PromptTurnRole,
    pub prefix_text: String,
    pub text: String,
    pub tool_candidate: Option<MaskCandidate>,
}

pub(in crate::transport::wire) fn read_masked_through_seq(
    db: &Connection,
    session: &SessionId,
) -> Result<Option<Seq>> {
    if !db.table_exists(Some("temp"), "context_cache")? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT masked_through_seq FROM temp.context_cache WHERE session=?",
            [session.as_str()],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .and_then(|v| u64::try_from(v).ok())
        .map(Seq::new))
}

pub(in crate::transport::wire) fn save_masked_through_seq(
    db: &Connection,
    session: &SessionId,
    seq: Option<Seq>,
) -> Result<()> {
    if !db.table_exists(Some("temp"), "context_cache")? {
        return Ok(());
    }
    let val = seq.map(|s| s.get() as i64);
    db.execute(
        "INSERT INTO temp.context_cache(session,backend_id,model_id,l0_digest,l1_digest,l2_digest,prefix_tokens,masked_through_seq)
         VALUES(?1,'','','','','',0,?2)
         ON CONFLICT(session) DO UPDATE SET masked_through_seq=excluded.masked_through_seq",
        params![session.as_str(), val],
    )?;
    Ok(())
}

pub(in crate::transport::wire) fn record_cache_telemetry(
    db: &Connection,
    session: &SessionId,
    meta: &CacheMeta,
    counts: TokenCounts,
) -> Result<()> {
    if !db.table_exists(Some("temp"), "context_cache")? {
        return Ok(());
    }
    let hit_rate_bps = compute_cache_hit_rate_bps(counts);
    let prev = db
        .query_row(
            "SELECT backend_id,model_id,l0_digest,l1_digest,l2_digest,cache_read,cache_creation
             FROM temp.context_cache WHERE session=?",
            [session.as_str()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                ))
            },
        )
        .optional()?;
    let regression_warning = if let Some((pb, pm, l0, l1, l2, prev_r, prev_w)) = prev
        && !l0.is_empty()
        && pb == meta.backend_id.as_str()
        && pm == meta.model_id
        && let (Ok(d0), Ok(d1), Ok(d2)) = (
            l0.parse::<ContentDigest>(),
            l1.parse::<ContentDigest>(),
            l2.parse::<ContentDigest>(),
        ) {
        let prev_key = PromptCacheKey {
            l0_digest: d0,
            l1_digest: d1,
            l2_digest: d2,
        };
        let observed_read = counts
            .cache_read
            .or_else(|| (prev_r.is_some() || prev_w.is_some()).then_some(0));
        observed_read.is_some_and(|read| {
            matches!(
                evaluate_cache_regression(&prev_key, &meta.cache_key, read, meta.prefix_tokens),
                CacheRegressionSignal::UnexpectedPrefixCacheMiss { .. }
            )
        })
    } else {
        false
    };
    db.execute(
        "INSERT INTO temp.context_cache(session,backend_id,model_id,l0_digest,l1_digest,l2_digest,prefix_tokens,hit_rate_bps,cache_read,cache_creation,regression_warning,last_cache_touch_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
         ON CONFLICT(session) DO UPDATE SET
           backend_id=excluded.backend_id, model_id=excluded.model_id,
           l0_digest=excluded.l0_digest, l1_digest=excluded.l1_digest, l2_digest=excluded.l2_digest,
           prefix_tokens=excluded.prefix_tokens, hit_rate_bps=excluded.hit_rate_bps,
           cache_read=excluded.cache_read, cache_creation=excluded.cache_creation,
           last_cache_touch_ms=excluded.last_cache_touch_ms,regression_warning=excluded.regression_warning",
        params![
            session.as_str(),
            meta.backend_id.as_str(),
            meta.model_id,
            meta.cache_key.l0_digest.to_hex(),
            meta.cache_key.l1_digest.to_hex(),
            meta.cache_key.l2_digest.to_hex(),
            i64::from(meta.prefix_tokens),
            hit_rate_bps.map(i64::from),
            counts.cache_read.map(|v| v as i64),
            counts.cache_write.map(|v| v as i64),
            i64::from(regression_warning),now()?.get() as i64,
        ],
    )?;
    Ok(())
}

#[derive(Default)]
pub(in crate::transport::wire) struct CacheUsageView {
    pub hit_rate_bps: Option<u16>,
    pub cache_read_tokens: Option<SafeU64>,
    pub cache_creation_tokens: Option<SafeU64>,
    pub regression_warning: bool,
}

pub(in crate::transport::wire) fn read_cache_usage(
    db: &Connection,
    session: &SessionId,
) -> Result<CacheUsageView> {
    if !db.table_exists(Some("temp"), "context_cache")? {
        return Ok(CacheUsageView::default());
    }
    let Some((bps, read, write, warn)) = db
        .query_row(
            "SELECT hit_rate_bps,cache_read,cache_creation,regression_warning
             FROM temp.context_cache WHERE session=?",
            [session.as_str()],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(CacheUsageView::default());
    };
    Ok(CacheUsageView {
        hit_rate_bps: bps.and_then(|v| u16::try_from(v).ok()),
        cache_read_tokens: read
            .and_then(|v| u64::try_from(v).ok())
            .map(safe)
            .transpose()?,
        cache_creation_tokens: write
            .and_then(|v| u64::try_from(v).ok())
            .map(safe)
            .transpose()?,
        regression_warning: warn != 0,
    })
}

pub(in crate::transport::wire) fn stage1_mask_savings(
    db: &Connection,
    s: &SessionSummary,
    bot: &BotId,
    through: u64,
    used_tokens: u32,
    working_budget: u32,
) -> Result<(usize, Option<Seq>)> {
    let bseq = epochs::active_for_bot(db, &s.session_id, bot)?.boundary_seq;
    let after = match read_saved_summary(db, &s.session_id, bot)? {
        Some((seq, _)) if seq > bseq => seq,
        _ => bseq,
    };
    let rows = read_visible_l2(db, s, bot, after, through)?;
    let candidates: Vec<MaskCandidate> = rows
        .iter()
        .filter_map(|r| r.tool_candidate.clone())
        .collect();
    if candidates.is_empty() {
        return Ok((0, read_masked_through_seq(db, &s.session_id)?));
    }
    let prior = read_masked_through_seq(db, &s.session_id)?;
    let report = ObservationMasker::apply(&candidates, used_tokens, working_budget, prior);
    Ok((
        report.bytes_before.saturating_sub(report.bytes_after),
        report.masked_through_seq,
    ))
}

pub(super) fn read_saved_summary(
    db: &Connection,
    session: &SessionId,
    bot: &BotId,
) -> Result<Option<(u64, String)>> {
    db.query_row(
        "SELECT through_seq,body FROM context_summaries WHERE session=? AND bot=?",
        params![session.as_str(), bot.as_str()],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()?
    .map(|(s, b)| Ok((u64::try_from(s).map_err(|_| Error::Invalid)?, b)))
    .transpose()
}

/// Room rotations have no receiving bot. Read real messages only, never tool output
/// or messages from a previous workspace, even if a member never answered.
pub(super) fn read_room_epoch_l2(
    db: &Connection,
    s: &SessionSummary,
    after: u64,
    end: u64,
) -> Result<Vec<L2Row>> {
    let mut labels = std::collections::HashMap::new();
    for id in members(db, s)? {
        labels.insert(id.clone(), Bot::get(db, &id)?.display_name);
    }
    let mut q = db.prepare(
        "SELECT body FROM wire_timeline WHERE session=? AND seq>? AND seq<=? ORDER BY seq DESC",
    )?;
    let mut rows = Vec::new();
    for row in q.query_map(
        params![s.session_id.as_str(), after as i64, end as i64],
        |r| r.get::<_, String>(0),
    )? {
        let entry = sessions::history_entry(db, &s.session_id, row?)?;
        let (speaker, prefix_text, text, has_attachments) = match entry.kind {
            TimelineEntryKind::WorkspaceChanged { .. } => break,
            TimelineEntryKind::UserMessage {
                text, attachments, ..
            } => (
                PromptTurnRole::User,
                String::new(),
                text,
                !attachments.is_empty(),
            ),
            TimelineEntryKind::AssistantMessage {
                bot_id,
                text,
                interrupted,
                ..
            } => {
                let text = super::response_text(text, interrupted);
                let Some(label) = labels.get(&bot_id) else {
                    continue;
                };
                (PromptTurnRole::Assistant, label.clone(), text, false)
            }
            _ => continue,
        };
        if !text.trim().is_empty() {
            rows.push(L2Row {
                seq: entry.seq.get(),
                speaker,
                has_attachments,
                prefix_text,
                text,
                tool_candidate: None,
            });
        }
    }
    rows.reverse();
    Ok(rows)
}

pub(super) fn read_visible_l2(
    db: &Connection,
    s: &SessionSummary,
    bot: &BotId,
    after: u64,
    end: u64,
) -> Result<Vec<L2Row>> {
    let mut q = db.prepare(
        "SELECT t.body,r.body FROM wire_timeline t LEFT JOIN wire_records r
         ON r.kind=? AND r.id=t.session || '/' || t.seq
         WHERE t.session=? AND t.seq>? AND t.seq<=? ORDER BY t.seq DESC",
    )?;
    let mut rows = Vec::new();
    let mut own = false;
    for item in q.query_map(
        params![
            routing::GroupDelivery::NAME,
            s.session_id.as_str(),
            after as i64,
            end as i64
        ],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
    )? {
        let (body, delivery) = item?;
        let entry = sessions::history_entry(db, &s.session_id, body)?;
        if matches!(entry.kind, TimelineEntryKind::WorkspaceChanged { .. }) {
            break;
        }
        let received = delivery
            .map(decode::<routing::GroupDelivery>)
            .transpose()?
            .map(|d| d.bots.contains(bot));
        let seq = entry.seq.get();
        match entry.kind {
            TimelineEntryKind::AssistantMessage {
                bot_id,
                text,
                tool_receipts,
                interrupted,
                ..
            } if &bot_id == bot => {
                let text = super::response_text(text, interrupted);
                let cand = extract_tool_candidate(seq, &tool_receipts, &text);
                if text.trim().is_empty() && cand.is_none() {
                    continue;
                }
                own = true;
                let full = match &cand {
                    Some(c) if text.trim().is_empty() => c.raw_text.clone(),
                    Some(c) => format!("{text}\n{}", c.raw_text),
                    None => text.clone(),
                };
                rows.push(L2Row {
                    has_attachments: false,
                    seq,
                    speaker: PromptTurnRole::Assistant,
                    prefix_text: text,
                    text: full,
                    tool_candidate: cand,
                });
            }
            TimelineEntryKind::AssistantMessage { text, .. } if received == Some(true) && own => {
                own = false;
                rows.push(L2Row {
                    has_attachments: false,
                    seq,
                    speaker: PromptTurnRole::User,
                    prefix_text: String::new(),
                    text,
                    tool_candidate: None,
                });
            }
            TimelineEntryKind::UserMessage {
                text,
                mentions,
                steered_turn_id,
                attachments,
                ..
            } => {
                let vis = received.unwrap_or_else(|| mentions.is_empty() || mentions.contains(bot))
                    && own;
                if steered_turn_id.is_none() {
                    own = false;
                }
                if vis {
                    rows.push(L2Row {
                        has_attachments: !attachments.is_empty(),
                        seq,
                        speaker: PromptTurnRole::User,
                        prefix_text: String::new(),
                        text,
                        tool_candidate: None,
                    });
                }
            }
            _ => {}
        }
    }
    rows.reverse();
    Ok(rows)
}

fn stable_uuid_v7(raw: &str) -> Result<hex_core::UuidV7> {
    if let Ok(id) = raw.parse::<hex_core::UuidV7>() {
        return Ok(id);
    }
    let d = sha256(raw.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d.as_bytes()[..16]);
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    hex_core::UuidV7::try_from_bytes(b).map_err(|_| Error::Invalid)
}

pub(super) fn collect_memories(
    db: &Connection,
    s: &SessionSummary,
    bot: &Bot,
) -> Result<Vec<(CoreMemoryId, Revision, String)>> {
    struct MatchedMemory {
        id_str: String,
        core_id: CoreMemoryId,
        scope: CoreMemoryScope,
        pinned: bool,
        updated_at_ms: u64,
        tokens: u32,
        content: String,
    }

    let mut matched_entries = Vec::new();
    for m in MemoryEntry::all(db)?
        .into_iter()
        .filter(|m| m.tombstoned_at_ms.is_none())
    {
        let core_scope = match &m.scope {
            MemoryScope::Workspace { scope_id } if s.workspace.scope_id() == Some(scope_id) => {
                CoreMemoryScope::Workspace(hex_core::WorkspaceScopeId::from_digest(sha256(
                    scope_id.as_str().as_bytes(),
                )))
            }
            MemoryScope::GroupConvention { group_id } if matches!(&s.target, SessionTarget::GroupChat { group_id: id } if id == group_id) => {
                CoreMemoryScope::GroupConvention(hex_core::GroupId::from_uuid(stable_uuid_v7(
                    group_id.as_str(),
                )?))
            }
            MemoryScope::BotExperience { bot_id } if bot_id == &bot.bot_id => {
                CoreMemoryScope::BotExperience(hex_core::BotId::from_uuid(stable_uuid_v7(
                    bot_id.as_str(),
                )?))
            }
            MemoryScope::UserPreference => CoreMemoryScope::UserPreference,
            _ => continue,
        };
        if clean(&m.content).is_err() {
            continue;
        }
        let core_id = CoreMemoryId::from_uuid(stable_uuid_v7(m.memory_id.as_str())?);
        let tokens = conservative_rendered_tokens(&m.content);
        matched_entries.push(MatchedMemory {
            id_str: m.memory_id.as_str().to_owned(),
            core_id,
            scope: core_scope,
            pinned: m.pinned,
            updated_at_ms: m.updated_at_ms.get(),
            tokens,
            content: m.content,
        });
    }

    // Enforce hard `<= 2,048` rendered token ceiling strictly ordered by
    // `pinned > Workspace > Group > Bot > User` + `updated_at DESC` (`P0-7`, `INV-ADE-24`).
    let candidates: Vec<MemoryCandidate<'_>> = matched_entries
        .iter()
        .map(|entry| MemoryCandidate {
            id: entry.id_str.as_str(),
            scope: entry.scope,
            pinned: entry.pinned,
            updated_at: TimestampMs::new(entry.updated_at_ms),
            tokens: entry.tokens,
        })
        .collect();
    let ordered_ids: Vec<String> = select_memories(candidates)
        .into_iter()
        .map(|item| item.id.to_owned())
        .collect();

    let mut by_id: std::collections::HashMap<String, MatchedMemory> = matched_entries
        .into_iter()
        .map(|e| (e.id_str.clone(), e))
        .collect();
    let mut selected = Vec::with_capacity(ordered_ids.len());
    for id in ordered_ids {
        if let Some(entry) = by_id.remove(&id) {
            selected.push(entry);
        }
    }
    // Enforce provable mathematical upper bound: exact UTF-8 byte length of the final
    // `\n\n`-joined rendered block MUST satisfy `rendered.len() <= MAX_MEMORY_TOKENS` (2,048).
    // Because every byte-level BPE token encodes >= 1 UTF-8 byte, `actual_tokens(rendered) <=
    // rendered.len() <= 2,048` holds unconditionally (`P0-7`, `INV-ADE-24`).
    while !selected.is_empty() {
        let rendered = selected
            .iter()
            .map(|e| e.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if rendered.len() <= hex_core::condenser::MAX_MEMORY_TOKENS as usize {
            break;
        }
        selected.pop();
    }

    Ok(selected
        .into_iter()
        .map(|entry| {
            (
                entry.core_id,
                Revision::new(entry.updated_at_ms.max(1)),
                entry.content,
            )
        })
        .collect())
}

/// Provably conservative token upper bound for rendered L1 memory text (`P0-7`, `INV-ADE-24`).
///
/// Uses exact UTF-8 byte length (`rendered.len()`): for every byte-level BPE tokenizer, each
/// token encodes at least 1 UTF-8 byte, so `actual_tokens(rendered) <= rendered.len() <= 2,048`
/// is mathematically guaranteed without external tokenizer dependencies.
pub(in crate::transport::wire) fn conservative_rendered_tokens(rendered: &str) -> u32 {
    rendered.len().min(u32::MAX as usize) as u32
}

/// Classifies an L2 observation so human diff comments, key failure diagnostics, approved plan
/// receipts, and human decisions set `retain_across_windows = true` (`P0-7`).
pub(in crate::transport::wire) fn classify_observation(
    receipts: &[ToolReceiptSummary],
    prefix_text: &str,
) -> ObservationKind {
    if prefix_text.contains("@diff-comment") || prefix_text.contains("[diff_annotation]") {
        return ObservationKind::HumanDiffComment;
    }
    for r in receipts {
        if r.summary.contains("@diff-comment") || r.summary.contains("[diff_annotation]") {
            return ObservationKind::HumanDiffComment;
        }
        if matches!(
            &r.payload,
            Some(ToolReceiptPayload::Approval {
                resolution: Some(_),
                ..
            })
        ) {
            return ObservationKind::HumanDecision;
        }
        if matches!(
            r.tool_name.as_str(),
            "propose_plan" | "plan_update_step" | "hex_plan_update_step"
        ) && r.status == ToolExecutionStatus::Committed
        {
            return ObservationKind::ApprovedPlanReceipt;
        }
        if matches!(
            r.status,
            ToolExecutionStatus::Failed | ToolExecutionStatus::OutcomeUnknown
        ) {
            return ObservationKind::KeyFailureDiagnostic;
        }
        if let Some(ToolReceiptPayload::Bash {
            exit_code: Some(code),
            ..
        }) = &r.payload
            && *code != 0
        {
            return ObservationKind::KeyFailureDiagnostic;
        }
        if is_key_failure_diagnostic_text(&r.summary) {
            return ObservationKind::KeyFailureDiagnostic;
        }
        if let Some(p) = &r.payload {
            let text = match p {
                ToolReceiptPayload::Bash { stderr_tail, .. } => stderr_tail.as_deref(),
                ToolReceiptPayload::Mcp { output_summary, .. } => output_summary.as_deref(),
                ToolReceiptPayload::Explore { excerpt, .. } => excerpt.as_deref(),
                ToolReceiptPayload::FileEdit { diff_excerpt, .. } => diff_excerpt.as_deref(),
                ToolReceiptPayload::Approval { .. } => None,
            };
            if text.is_some_and(is_key_failure_diagnostic_text) {
                return ObservationKind::KeyFailureDiagnostic;
            }
        }
    }
    if prefix_text.contains("[approved plan ") {
        return ObservationKind::ApprovedPlanReceipt;
    }
    ObservationKind::Ordinary
}

fn is_key_failure_diagnostic_text(text: &str) -> bool {
    [
        "Runtime.exceptionThrown",
        "SyntaxError:",
        "AssertionError",
        "error[E",
        "test result: FAILED",
        "HTTP 500",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

fn extract_tool_candidate(
    seq: u64,
    receipts: &[ToolReceiptSummary],
    prefix_text: &str,
) -> Option<MaskCandidate> {
    let first = receipts.first()?;
    let mut parts = Vec::new();
    for r in receipts {
        if !r.summary.trim().is_empty() {
            parts.push(r.summary.clone());
        }
        if let Some(p) = &r.payload {
            match p {
                ToolReceiptPayload::Explore {
                    excerpt: Some(t), ..
                }
                | ToolReceiptPayload::FileEdit {
                    diff_excerpt: Some(t),
                    ..
                }
                | ToolReceiptPayload::Mcp {
                    output_summary: Some(t),
                    ..
                } => parts.push(t.clone()),
                ToolReceiptPayload::Bash {
                    stdout_tail,
                    stderr_tail,
                    ..
                } => {
                    if let Some(o) = stdout_tail {
                        parts.push(o.clone());
                    }
                    if let Some(e) = stderr_tail {
                        parts.push(e.clone());
                    }
                }
                _ => {}
            }
        }
    }
    let raw_text = parts.join("\n");
    if raw_text.trim().is_empty() {
        return None;
    }
    let spool_ref = raw_text
        .split("spool=")
        .nth(1)
        .and_then(|s| s.get(..16))
        .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .or_else(|| {
            first
                .digest
                .as_ref()
                .and_then(|d| d.as_str().get(..16))
                .map(str::to_owned)
        });
    let mut candidate = MaskCandidate {
        seq: Seq::new(seq),
        tool_name: first.tool_name.clone(),
        target_label: first.affected_target.clone().unwrap_or_default(),
        raw_text,
        spool_ref,
        retain_across_windows: false,
    };
    candidate.retain_observation(classify_observation(receipts, prefix_text));
    Some(candidate)
}

#[cfg(test)]
mod ade_p0_tests {
    use super::*;
    use hex_core::condenser::MAX_MEMORY_TOKENS;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn collect_memories_enforces_2048_token_cap_with_deterministic_priority() -> TestResult {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE wire_records(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));",
        )?;
        let scope_id = WorkspaceScopeId::new(format!("dir-{}", "a".repeat(64)));
        let group_id = GroupId::new(fresh());
        let bot_id = BotId::new(fresh());
        let ts = SafeU64::from_u32(1000);
        let session = SessionSummary {
            session_id: SessionId::new(fresh()),
            host_id: ExecutionHostId::local(),
            title: "budget".into(),
            target: SessionTarget::GroupChat {
                group_id: group_id.clone(),
            },
            workspace: WorkspaceScope::Directory {
                scope_id: scope_id.clone(),
                dir_hash: Sha256Hex::new("a".repeat(64)),
                display_name: "ws".into(),
            },
            last_seq: SafeU64::ZERO,
            is_running: false,
            active_cua_state: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            pinned: false,
            archived: false,
            is_instant: false,
            has_needs_you: false,
            permission_mode: SessionPermissionMode::ControlledApproval,
            parent_session_id: None,
            forked_from_seq: None,
            avatar_hash: None,
        };
        let bot = Bot {
            bot_id: bot_id.clone(),
            display_name: "B".into(),
            color_token: "blue".into(),
            soul: Soul {
                markdown: "soul".into(),
                soul_rev: SafeU64::from_u32(1),
                estimated_tokens: 1,
                updated_at_ms: ts,
            },
            fallback_chain_id: FallbackChainId::new(fresh()),
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            created_at_ms: ts,
            updated_at_ms: ts,
            default_workspace_id: None,
            capability_overrides: vec![],
            estimated_mcp_context_tokens: 0,
            look_around: LookAroundConfig::default(),
            avatar: None,
            persona: None,
        };

        // Create 6 memories of ~650 UTF-8 bytes each (~3,910 bytes total >> 2,048 byte cap):
        // 1 pinned UserPreference, 2 Workspace, 1 Group, 1 Bot, 1 unpinned User.
        let chunk = |tag: &str| {
            format!(
                "{tag} {}",
                "deterministic workspace memory entry line ".repeat(15)
            )
        };
        let entries = vec![
            (
                MemoryScope::UserPreference,
                true,
                100u64,
                chunk("PINNED_USER"),
            ),
            (
                MemoryScope::Workspace {
                    scope_id: scope_id.clone(),
                },
                false,
                500,
                chunk("WS_NEW"),
            ),
            (
                MemoryScope::Workspace {
                    scope_id: scope_id.clone(),
                },
                false,
                200,
                chunk("WS_OLD"),
            ),
            (
                MemoryScope::GroupConvention { group_id },
                false,
                900,
                chunk("GROUP_NEW"),
            ),
            (
                MemoryScope::BotExperience { bot_id },
                false,
                950,
                chunk("BOT_NEW"),
            ),
            (
                MemoryScope::UserPreference,
                false,
                999,
                chunk("USER_UNPINNED"),
            ),
        ];
        for (scope, pinned, updated, content) in entries {
            MemoryEntry {
                memory_id: MemoryId::new(fresh()),
                scope,
                kind: MemoryKind::Convention,
                source: MemorySource::Manual,
                content,
                provenance: None,
                confidence: 1.0,
                pinned,
                supersedes: None,
                tombstoned_at_ms: None,
                undo_deadline_ms: None,
                created_at_ms: SafeU64::new(updated)?,
                updated_at_ms: SafeU64::new(updated)?,
                source_turn_id: None,
            }
            .save(&db)?;
        }

        let collected = collect_memories(&db, &session, &bot)?;
        let rendered = collected
            .iter()
            .map(|(_, _, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        // Independent assertion on raw UTF-8 byte length (no self-validation via estimator):
        // for any byte-level BPE tokenizer, `actual_tokens(rendered) <= rendered.len() <= 2,048`.
        assert!(rendered.len() <= MAX_MEMORY_TOKENS as usize);
        assert_eq!(collected.len(), 3);
        let texts: Vec<&str> = collected.iter().map(|(_, _, t)| t.as_str()).collect();
        assert!(texts[0].starts_with("PINNED_USER"));
        assert!(texts[1].starts_with("WS_NEW"));
        assert!(texts[2].starts_with("WS_OLD"));
        assert!(!texts.iter().any(|t| t.starts_with("USER_UNPINNED")));

        // Exact separator boundary test (`1023 + 2 ("\n\n") + 1023 == 2048` fits; `+1` drops #2):
        db.execute("DELETE FROM wire_records WHERE kind='MemoryEntry'", [])?;
        let mk_exact = |prefix: &str, bytes: usize| {
            let mut s = format!("{prefix} ");
            while s.len() + 2 <= bytes {
                s.push_str("a ");
            }
            while s.len() < bytes {
                s.push('a');
            }
            s
        };
        let pinned_exact = mk_exact("EXACT_A", 1023);
        let ws_exact = mk_exact("EXACT_B", 1023);
        assert_eq!(pinned_exact.len(), 1023);
        assert_eq!(ws_exact.len(), 1023);
        let save_mem = |scope: MemoryScope, pinned: bool, ts: u64, content: String| -> Result<()> {
            MemoryEntry {
                memory_id: MemoryId::new(fresh()),
                scope,
                kind: MemoryKind::Convention,
                source: MemorySource::Manual,
                content,
                provenance: None,
                confidence: 1.0,
                pinned,
                supersedes: None,
                tombstoned_at_ms: None,
                undo_deadline_ms: None,
                created_at_ms: safe(ts)?,
                updated_at_ms: safe(ts)?,
                source_turn_id: None,
            }
            .save(&db)
        };
        save_mem(MemoryScope::UserPreference, true, 100, pinned_exact)?;
        save_mem(
            MemoryScope::Workspace {
                scope_id: scope_id.clone(),
            },
            false,
            200,
            ws_exact,
        )?;
        let exact_fit = collect_memories(&db, &session, &bot)?;
        let exact_rendered = exact_fit
            .iter()
            .map(|(_, _, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        assert_eq!(exact_fit.len(), 2);
        assert_eq!(exact_rendered.len(), 2_048);

        // Push 1 byte over (`1024 + 2 + 1023 == 2049 > 2048`) -> separator overflow drops #2!
        db.execute("DELETE FROM wire_records WHERE kind='MemoryEntry'", [])?;
        save_mem(
            MemoryScope::UserPreference,
            true,
            100,
            mk_exact("OVER_A", 1024),
        )?;
        save_mem(
            MemoryScope::Workspace { scope_id },
            false,
            200,
            mk_exact("OVER_B", 1023),
        )?;
        let overflow_fit = collect_memories(&db, &session, &bot)?;
        let overflow_rendered = overflow_fit
            .iter()
            .map(|(_, _, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        assert_eq!(overflow_fit.len(), 1);
        assert_eq!(overflow_rendered.len(), 1024);
        assert!(overflow_rendered.starts_with("OVER_A"));
        assert!(overflow_rendered.len() <= MAX_MEMORY_TOKENS as usize);
        Ok(())
    }

    #[test]
    fn observation_classification_retains_critical_entries_across_windows() {
        let mk = |name: &str, status: ToolExecutionStatus, summary: &str, payload| {
            vec![ToolReceiptSummary {
                call_id: "c1".into(),
                tool_name: name.into(),
                tier: ToolExecutionTier::ReadChip,
                status,
                summary: summary.into(),
                digest: None,
                affected_target: None,
                payload,
            }]
        };
        let ordinary = mk("read_file", ToolExecutionStatus::Committed, "ok", None);
        assert_eq!(
            classify_observation(&ordinary, "reading"),
            ObservationKind::Ordinary
        );
        assert_eq!(
            classify_observation(&ordinary, "@diff-comment check bounds"),
            ObservationKind::HumanDiffComment
        );
        let failed = mk("run_shell", ToolExecutionStatus::Failed, "exit 1", None);
        assert_eq!(
            classify_observation(&failed, ""),
            ObservationKind::KeyFailureDiagnostic
        );
        let plan = mk(
            "plan_update_step",
            ToolExecutionStatus::Committed,
            "step 1",
            None,
        );
        assert_eq!(
            classify_observation(&plan, ""),
            ObservationKind::ApprovedPlanReceipt
        );
        let decision = mk(
            "apply_patch",
            ToolExecutionStatus::Committed,
            "approved",
            Some(ToolReceiptPayload::Approval {
                approval_id: ToolApprovalId::new("a1"),
                tool_name: "apply_patch".into(),
                target: "src/lib.rs".into(),
                tier: AutonomyTier::L2,
                requires_host_approval_receipt: false,
                resolution: Some(ToolApprovalResolution::ApprovedOnce),
                guardian_verdict: None,
                guardian_source: None,
                guardian_risk_note: None,
            }),
        );
        assert_eq!(
            classify_observation(&decision, ""),
            ObservationKind::HumanDecision
        );
    }
}
