//! Ephemeral `temp.context_cache` telemetry, Stage-1 masking watermark, and DB read helpers.
use super::*;
use hex_agent::PromptTurnRole;
use hex_core::{
    CacheRegressionSignal, ContentDigest, MemoryId as CoreMemoryId, PromptCacheKey, Revision, Seq,
    TokenCounts,
    condenser::{
        MaskCandidate, ObservationMasker, compute_cache_hit_rate_bps, evaluate_cache_regression,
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
        "INSERT INTO temp.context_cache(session,backend_id,model_id,l0_digest,l1_digest,l2_digest,prefix_tokens,hit_rate_bps,cache_read,cache_creation,regression_warning)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(session) DO UPDATE SET
           backend_id=excluded.backend_id, model_id=excluded.model_id,
           l0_digest=excluded.l0_digest, l1_digest=excluded.l1_digest, l2_digest=excluded.l2_digest,
           prefix_tokens=excluded.prefix_tokens, hit_rate_bps=excluded.hit_rate_bps,
           cache_read=excluded.cache_read, cache_creation=excluded.cache_creation,
           regression_warning=excluded.regression_warning",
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
            i64::from(regression_warning),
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
    let after = read_saved_summary(db, &s.session_id, bot)?.map_or(0, |(seq, _)| seq);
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
        let entry: TimelineEntry = decode(body)?;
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
                ..
            } if &bot_id == bot => {
                let cand = extract_tool_candidate(seq, &tool_receipts);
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
                    seq,
                    speaker: PromptTurnRole::User,
                    prefix_text: String::new(),
                    text,
                    tool_candidate: None,
                });
            }
            TimelineEntryKind::UserMessage { text, mentions, .. } => {
                let vis = received.unwrap_or_else(|| mentions.is_empty() || mentions.contains(bot))
                    && own;
                own = false;
                if vis {
                    rows.push(L2Row {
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

pub(super) fn collect_memories(
    db: &Connection,
    s: &SessionSummary,
    bot: &Bot,
) -> Result<Vec<(CoreMemoryId, Revision, String)>> {
    let mut out = Vec::new();
    for m in MemoryEntry::all(db)?
        .into_iter()
        .filter(|m| m.tombstoned_at_ms.is_none())
    {
        let matched = match &m.scope {
            MemoryScope::Workspace { scope_id } => s.workspace.scope_id() == Some(scope_id),
            MemoryScope::GroupConvention { group_id } => {
                matches!(&s.target, SessionTarget::GroupChat { group_id: id } if id == group_id)
            }
            MemoryScope::BotExperience { bot_id } => bot_id == &bot.bot_id,
            MemoryScope::UserPreference => true,
        };
        if !matched {
            continue;
        }
        clean(&m.content)?;
        let mid = match m.memory_id.as_str().parse::<CoreMemoryId>() {
            Ok(id) => id,
            Err(_) => {
                let d = sha256(m.memory_id.as_str().as_bytes());
                let mut b = [0u8; 16];
                b.copy_from_slice(&d.as_bytes()[..16]);
                b[6] = (b[6] & 0x0f) | 0x70;
                b[8] = (b[8] & 0x3f) | 0x80;
                CoreMemoryId::from_uuid(
                    hex_core::UuidV7::try_from_bytes(b).map_err(|_| Error::Invalid)?,
                )
            }
        };
        out.push((mid, Revision::new(m.updated_at_ms.get().max(1)), m.content));
    }
    Ok(out)
}

fn extract_tool_candidate(seq: u64, receipts: &[ToolReceiptSummary]) -> Option<MaskCandidate> {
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
    Some(MaskCandidate {
        seq: Seq::new(seq),
        tool_name: first.tool_name.clone(),
        target_label: first.affected_target.clone().unwrap_or_default(),
        raw_text,
        spool_ref,
        retain_across_windows: false,
    })
}
