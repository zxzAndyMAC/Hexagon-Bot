//! Single-source four-layer prompt assembly (`L0 -> L1 -> L2 -> L3`), Stage-1
//! observation masking, and `prompt_cache_key` whitelist.
use super::cache::{
    CacheMeta, collect_memories, read_masked_through_seq, read_saved_summary, read_visible_l2,
};
use super::*;
use hex_agent::{Api, PromptTurn, StructuredPrompt, ToolDefinition};
use hex_core::{
    AppendOnlyEntry, CompactionAnchor, ComposerCitation, ContentDigest, L0Frozen,
    L1VersionedMemory, L2AppendOnly, L3Volatile, PromptEnvelope, Seq, Sha256, SoulRev, TimestampMs,
    condenser::{MaskCandidate, ObservationMasker},
    sha256,
};
use std::collections::HashMap;

pub(in crate::transport::wire) struct AssembledPrompt {
    pub structured: StructuredPrompt,
    pub meta: CacheMeta,
    pub masked_through_seq: Option<Seq>,
}

pub(in crate::transport::wire) struct AssembleInput<'a> {
    pub session: &'a SessionSummary,
    pub bot: &'a Bot,
    pub backend_id: &'a BackendId,
    pub model_id: &'a str,
    pub api: Api,
    pub endpoint: Option<&'a str>,
    pub tools: &'a [ToolDefinition],
    pub workspace_instructions: Option<&'a str>,
    pub current_user_input: &'a str,
    pub through_seq: u64,
    pub observed_at_ms: u64,
    pub git_dirty_summary: Option<String>,
    pub quota_warning: Option<String>,
    pub citations: Vec<ComposerCitation>,
    pub media_tokens: u64,
    pub diff_annotations_tail: Option<&'a str>,
}

/// Strictly matches official `https://api.openai.com[:port][/...]`. Never matches
/// loopback (`127.0.0.1`/`localhost`/`::1`) or third-party compatible proxies.
pub(in crate::transport::wire) fn is_official_openai_host(endpoint: &str) -> bool {
    let Some((scheme, rest)) = endpoint.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    authority
        .split(':')
        .next()
        .is_some_and(|h| h.eq_ignore_ascii_case("api.openai.com"))
}

/// PM-approved `prompt_cache_key` whitelist (0-PII 64-hex SHA-256).
pub(in crate::transport::wire) fn derive_prompt_cache_key(
    api: Api,
    endpoint: Option<&str>,
    session_id: &SessionId,
    bot_id: &BotId,
    l0_digest: ContentDigest,
) -> Option<String> {
    let allowed = match api {
        Api::OpenAiResponses => true,
        Api::OpenAiChat => endpoint.is_some_and(is_official_openai_host),
        Api::AnthropicMessages => false,
    };
    if !allowed {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"hex-pcache-v1\0");
    h.update(session_id.as_str().as_bytes());
    h.update(b"\0");
    h.update(bot_id.as_str().as_bytes());
    h.update(b"\0");
    h.update(l0_digest.to_hex().as_bytes());
    Some(h.finalize().to_hex())
}

pub(in crate::transport::wire) fn assemble(
    db: &Connection,
    inp: AssembleInput<'_>,
) -> Result<AssembledPrompt> {
    let instruction = turns::handoff::instruction(db, inp.session)?;
    let constitution = join_non_empty(instruction, &inp.bot.soul.markdown);
    let mut tool_digests = Vec::with_capacity(inp.tools.len());
    for t in inp.tools {
        tool_digests.push((t.name.clone(), sha256(json(&t.schema)?.as_bytes())));
    }
    let l0 = L0Frozen::new(
        SoulRev::new(inp.bot.soul.soul_rev.get()),
        constitution,
        tool_digests,
    );

    let l = limits(db, inp.backend_id, inp.model_id)?;
    let working = policy(db, &inp.session.session_id)?
        .1
        .unwrap_or(l.capacity())
        .min(l.capacity());
    let ws_scope_id = turns::handoff::workspace(&inp.session.workspace)?.scope_id();
    let mut mems = collect_memories(db, inp.session, inp.bot)?;
    mems.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut l1_parts = Vec::new();
    if let Some(ws) = inp.workspace_instructions.filter(|s| !s.trim().is_empty()) {
        l1_parts.push(ws.to_owned());
    }
    let mut entry_versions = Vec::with_capacity(mems.len().saturating_add(1));
    for (mid, rev, text) in mems {
        entry_versions.push((mid, rev, sha256(text.as_bytes())));
        l1_parts.push(text);
    }
    // Inject the approved plan anchor (`<= 2 KiB`) at the L1 tail so compaction and multi-turn
    // history never drop the active goal or step progress (`P0-6`, `INV-ADE-24`).
    let base_l1_tokens = super::cache::conservative_rendered_tokens(&l1_parts.join("\n\n"));
    let fixed_tokens = estimate_tokens(l0.constitution_text())
        .saturating_add(base_l1_tokens)
        .saturating_add(l.tools)
        .saturating_add(l.reserve);
    let anchor_budget_bytes = (working.saturating_sub(fixed_tokens) as usize)
        .saturating_mul(4)
        .min(hex_core::plan_anchor::MAX_PLAN_ANCHOR_BYTES);
    if let Some((anchor_text, plan_id, plan_rev)) =
        w3_work::render_approved_plan_anchor(db, inp.session, anchor_budget_bytes)?
    {
        let anchor_mid = deterministic_plan_anchor_id(&plan_id)?;
        entry_versions.push((
            anchor_mid,
            hex_core::Revision::new(plan_rev.saturating_add(1)),
            sha256(anchor_text.as_bytes()),
        ));
        l1_parts.push(anchor_text);
    }
    let l1 = L1VersionedMemory::new(ws_scope_id, entry_versions, l1_parts.join("\n\n"));

    let (anchor, l2_summary, anchor_seq) =
        match read_saved_summary(db, &inp.session.session_id, &inp.bot.bot_id)? {
            Some((seq, body)) => (
                Some(CompactionAnchor {
                    through_seq: Seq::new(seq),
                    summary_digest: sha256(body.as_bytes()),
                }),
                Some(body),
                seq,
            ),
            None => (None, None, 0),
        };
    let rows = read_visible_l2(
        db,
        inp.session,
        &inp.bot.bot_id,
        anchor_seq,
        inp.through_seq,
    )?;
    let candidates: Vec<MaskCandidate> = rows
        .iter()
        .filter_map(|r| r.tool_candidate.clone())
        .collect();
    let prefix_tokens = estimate_tokens(l0.constitution_text())
        .saturating_add(estimate_tokens(l1.rendered_block()))
        .saturating_add(l.tools);
    let l2_raw = rows
        .iter()
        .map(|r| estimate_tokens(&r.text))
        .fold(0u32, u32::saturating_add)
        .saturating_add(l2_summary.as_deref().map_or(0, estimate_tokens));
    let used_tokens = prefix_tokens
        .saturating_add(l2_raw)
        .saturating_add(estimate_tokens(inp.current_user_input))
        .saturating_add(inp.diff_annotations_tail.map_or(0, estimate_tokens))
        .saturating_add(inp.media_tokens.min(u64::from(u32::MAX)) as u32)
        .saturating_add(l.reserve);
    let prior_wm = read_masked_through_seq(db, &inp.session.session_id)?;
    let report = ObservationMasker::apply(&candidates, used_tokens, working, prior_wm);
    let masked: HashMap<u64, &str> = report
        .entries
        .iter()
        .map(|e| (e.seq.get(), e.text.as_str()))
        .collect();

    let mut l2 = L2AppendOnly::new(anchor);
    let mut l2_turns = Vec::new();
    for row in &rows {
        let content = match masked.get(&row.seq) {
            Some(m) if row.prefix_text.is_empty() => (*m).to_owned(),
            Some(m) => format!("{}\n{m}", row.prefix_text),
            None => row.text.clone(),
        };
        if content.trim().is_empty() {
            continue;
        }
        let seq = Seq::new(row.seq);
        if seq > l2.high_watermark() {
            l2.append_entry(AppendOnlyEntry {
                seq,
                content_digest: sha256(content.as_bytes()),
                rendered_text: content.clone(),
            })
            .map_err(|_| Error::Invalid)?;
        }
        l2_turns.push(PromptTurn {
            role: row.speaker,
            content,
        });
    }

    let mut l3_user = inp.current_user_input.to_owned();
    if let Some(diff_tail) = inp.diff_annotations_tail.filter(|s| !s.is_empty()) {
        l3_user.push_str("\n\n");
        l3_user.push_str(diff_tail);
    }
    if let Some(dirty) = inp.git_dirty_summary.as_deref().filter(|s| !s.is_empty()) {
        l3_user.push_str("\n[git] ");
        l3_user.push_str(dirty);
    }
    if let Some(warn) = inp.quota_warning.as_deref().filter(|s| !s.is_empty()) {
        l3_user.push_str("\n[quota] ");
        l3_user.push_str(warn);
    }
    let l3 = L3Volatile {
        observed_at: TimestampMs::new(inp.observed_at_ms),
        git_dirty_summary: inp.git_dirty_summary,
        quota_warning: inp.quota_warning,
        current_user_input: inp.current_user_input.to_owned(),
        citations: inp.citations,
    };
    let envelope = PromptEnvelope::new(l0, l1, l2, l3).map_err(|_| Error::Invalid)?;
    let cache_key = envelope.cache_key();
    let prompt_cache_key = derive_prompt_cache_key(
        inp.api,
        inp.endpoint,
        &inp.session.session_id,
        &inp.bot.bot_id,
        cache_key.l0_digest,
    );
    let structured = StructuredPrompt {
        l0_system: envelope.l0().constitution_text().to_owned(),
        l1_workspace_memory: (!envelope.l1().rendered_block().is_empty())
            .then(|| envelope.l1().rendered_block().to_owned()),
        l2_compaction_summary: l2_summary,
        l2_turns,
        l3_user_input: l3_user,
        prompt_cache_key,
    };
    let meta = CacheMeta {
        backend_id: inp.backend_id.clone(),
        model_id: inp.model_id.to_owned(),
        cache_key,
        prefix_tokens,
    };
    Ok(AssembledPrompt {
        structured,
        meta,
        masked_through_seq: report.masked_through_seq,
    })
}

fn deterministic_plan_anchor_id(plan_id: &ProposedPlanId) -> Result<hex_core::MemoryId> {
    let d = sha256(format!("plan-anchor:{}", plan_id.as_str()).as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d.as_bytes()[..16]);
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(hex_core::MemoryId::from_uuid(
        hex_core::UuidV7::try_from_bytes(b).map_err(|_| Error::Invalid)?,
    ))
}

fn join_non_empty(a: &str, b: &str) -> String {
    match (a.trim().is_empty(), b.trim().is_empty()) {
        (false, false) => format!("{a}\n\n{b}"),
        (false, true) => a.to_owned(),
        (true, false) => b.to_owned(),
        (true, true) => String::new(),
    }
}

fn estimate_tokens(text: &str) -> u32 {
    text.chars()
        .map(|c| if c.is_ascii() { 1u32 } else { 4u32 })
        .fold(0u32, u32::saturating_add)
        .div_ceil(4)
}

/// Total UTF-8 text byte length of a `StructuredPrompt` matching the rendered wire messages.
pub(in crate::transport::wire) fn structured_rendered_len(prompt: &StructuredPrompt) -> usize {
    let mut bytes = prompt.l0_system.len();
    if let Some(l1) = prompt
        .l1_workspace_memory
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        if bytes > 0 {
            bytes += 2;
        }
        bytes += l1.len();
    }
    if let Some(summary) = prompt
        .l2_compaction_summary
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        bytes += "[Conversation summary]\n".len() + summary.len();
    }
    for turn in &prompt.l2_turns {
        bytes += turn.content.len();
    }
    bytes + prompt.l3_user_input.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_cache_key_whitelist_enforces_exact_official_host() {
        let (sid, bid, l0) = (SessionId::new("s1"), BotId::new("b1"), sha256(b"l0"));
        let rk = derive_prompt_cache_key(Api::OpenAiResponses, None, &sid, &bid, l0);
        assert!(rk.as_deref().is_some_and(|k| k.len() == 64));
        for ok in [
            "https://api.openai.com/v1/chat/completions",
            "https://API.OPENAI.COM:443/v1/chat/completions",
        ] {
            assert_eq!(
                derive_prompt_cache_key(Api::OpenAiChat, Some(ok), &sid, &bid, l0),
                rk
            );
        }
        for bad in [
            None,
            Some("http://127.0.0.1:11434/v1"),
            Some("http://localhost:8000/v1"),
            Some("https://[::1]:8443/v1"),
            Some("http://api.openai.com/v1"),
            Some("https://api.openai.com.evil.example/v1"),
            Some("https://user@api.openai.com/v1"),
            Some("https://openrouter.ai/api/v1"),
        ] {
            assert_eq!(
                derive_prompt_cache_key(Api::OpenAiChat, bad, &sid, &bid, l0),
                None
            );
        }
        let anth = Some("https://api.openai.com/v1");
        assert_eq!(
            derive_prompt_cache_key(Api::AnthropicMessages, anth, &sid, &bid, l0),
            None
        );
    }
}
