//! Single-source four-layer prompt assembly (`L0 -> L1 -> L2 -> L3`), Stage-1
//! observation masking, and `prompt_cache_key` whitelist.
use super::cache::{
    CacheMeta, collect_memories, read_masked_through_seq, read_saved_summary, read_visible_l2,
};
use super::*;
use crate::hiring::interview::persona_overlay_to_spec;
use hex_agent::{Api, PromptTurn, StructuredPrompt, ToolDefinition};
use hex_core::{
    AppendOnlyEntry, CompactionAnchor, ComposerCitation, ContentDigest, L0Frozen,
    L1VersionedMemory, L2AppendOnly, L3Volatile, PromptEnvelope, Seq, Sha256, SoulRev, TimestampMs,
    condenser::ObservationMasker, format_fenced_memory, is_placeholder_soul,
    persona_gate::PersonaGate, sha256,
};
use std::collections::HashMap;

pub(in crate::transport::wire) struct AssembledPrompt {
    pub structured: StructuredPrompt,
    pub native_extras: (Vec<String>, Option<String>, Option<String>),
    pub meta: CacheMeta,
    pub masked_through_seq: Option<Seq>,
}

pub(in crate::transport::wire) struct AssembleInput<'a> {
    pub extras: Option<&'a p2::code_intel::Extras>,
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
    pub intent: hex_core::persona_gate::TurnIntent,
}

/// Single source of truth for classifying turn intent across admission and live tool rounds.
pub(in crate::transport::wire) fn resolve_turn_intent(
    round_index: usize,
    is_background_utility: bool,
    has_diff_annotations: bool,
) -> hex_core::persona_gate::TurnIntent {
    use hex_core::persona_gate::TurnIntent as I;
    if round_index >= 1 {
        I::ToolLoop
    } else if is_background_utility {
        I::BackgroundUtility
    } else if has_diff_annotations {
        I::CodeEdit
    } else {
        I::Chat
    }
}

/// Strictly matches official `https://api.openai.com[:port][/...]`.
pub(in crate::transport::wire) fn is_official_openai_host(endpoint: &str) -> bool {
    let Some((scheme, rest)) = endpoint.split_once("://") else {
        return false;
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.split(':').next().unwrap_or("");
    scheme.eq_ignore_ascii_case("https")
        && !auth.contains('@')
        && host.eq_ignore_ascii_case("api.openai.com")
}

/// PM-approved `prompt_cache_key` whitelist (0-PII 64-hex SHA-256).
pub(in crate::transport::wire) fn derive_prompt_cache_key(
    api: Api,
    endpoint: Option<&str>,
    session_id: &SessionId,
    bot_id: &BotId,
    l0_digest: ContentDigest,
) -> Option<String> {
    let ok = api == Api::OpenAiResponses
        || (api == Api::OpenAiChat && endpoint.is_some_and(is_official_openai_host));
    if !ok {
        return None;
    }
    let (mut h, d) = (Sha256::new(), l0_digest.to_hex());
    let key_input = format!("hex-pcache-v1\0{session_id}\0{bot_id}\0{d}");
    h.update(key_input.as_bytes());
    Some(h.finalize().to_hex())
}
const NAVIGATION: &str = "Hexagon: Left Sidebar -> Hire (招聘员工) / Bots (⌘2) -> New Bot";

pub(super) fn constitution(instruction: &str, bot: &Bot, coordination: &str) -> String {
    let soul = if is_placeholder_soul(&bot.soul.markdown) {
        ""
    } else {
        &bot.soul.markdown
    };
    [
        instruction,
        soul,
        coordination,
        NAVIGATION,
        hex_core::prompt_engine::INLINE_ARTIFACT_GUIDANCE,
    ]
    .into_iter()
    .filter(|s| !s.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n\n")
}

pub(in crate::transport::wire) fn assemble(
    db: &Connection,
    inp: AssembleInput<'_>,
) -> Result<AssembledPrompt> {
    let (sid, bid) = (&inp.session.session_id, &inp.bot.bot_id);
    let instr = turns::handoff::instruction(
        db,
        inp.session,
        inp.bot,
        Some((inp.backend_id, inp.model_id)),
    )?;
    let coordination = group_tasks::coordinator_prompt::render(db, inp.session, bid)?;
    let constitution = constitution(instr, inp.bot, &coordination);
    let tool_digests: Vec<_> = inp
        .tools
        .iter()
        .map(|t| Ok((t.name.clone(), sha256(json(&t.schema)?.as_bytes()))))
        .collect::<Result<_>>()?;
    let l0 = L0Frozen::new(
        SoulRev::new(inp.bot.soul.soul_rev.get()),
        constitution,
        tool_digests,
    );
    let l = limits(db, inp.backend_id, inp.model_id)?;
    let working = policy(db, sid)?.1.unwrap_or(l.capacity()).min(l.capacity());
    let ws_scope_id = turns::handoff::workspace(&inp.session.workspace)?.scope_id();
    let active_ctx = epochs::active_for_bot(db, sid, bid)?;
    let mut mems = if active_ctx.inject_memory {
        collect_memories(db, inp.session, inp.bot)?
    } else {
        Vec::new()
    };
    mems.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut l1_parts = Vec::new();
    if let Some(ws) = inp.workspace_instructions.filter(|s| !s.trim().is_empty()) {
        l1_parts.push(ws.to_owned());
    }
    let (mut entry_versions, mut mem_texts) = (Vec::with_capacity(mems.len() + 1), Vec::new());
    let skills = skills::resolve_bound_skills_for_turn(db, inp.session, inp.bot, None)?;
    if !skills.is_empty() {
        let mut parts = Vec::with_capacity(skills.len());
        for skill in skills {
            entry_versions.push((
                instruction_id("skill", &skill.name)?,
                hex_core::Revision::initial(),
                skill.digest,
            ));
            parts.push(skill.markdown);
        }
        l1_parts.push(format!("## Active Skills\n{}", parts.join("\n\n")));
    }
    for (mid, rev, text) in mems {
        entry_versions.push((mid, rev, sha256(text.as_bytes())));
        mem_texts.push(text);
    }
    if let Some(fenced_mem) = format_fenced_memory(&mem_texts) {
        l1_parts.push(fenced_mem);
    }
    let map = inp.extras.and_then(|x| x.map.as_ref());
    if let Some(m) = map.filter(|m| !m.l1().is_empty()) {
        l1_parts.push(m.l1().to_owned());
        entry_versions.push(m.entry_version());
    }
    let pulse = inp.extras.and_then(|x| x.pulse.as_ref());
    let mut tail = String::new();
    if map.is_some() || pulse.is_some() {
        let quoted =
            hex_core::prompt_engine::compile_prompt_with_context(&Default::default(), map, pulse);
        for frag in quoted.untrusted_fragments {
            tail.push_str(&hex_core::prompt_engine::render_untrusted(
                &frag.label,
                &frag.content,
            ));
        }
    }
    let base_l1 = super::cache::conservative_rendered_tokens(&l1_parts.join("\n\n"));
    let fixed = et(l0.constitution_text()).saturating_add(base_l1 + l.tools + l.reserve);
    let anchor_budget = (working.saturating_sub(fixed) as usize)
        .saturating_mul(4)
        .min(hex_core::plan_anchor::MAX_PLAN_ANCHOR_BYTES);
    let mut plan_anchor = None;
    if let Some((text, pid, rev)) =
        w3_work::render_approved_plan_anchor(db, inp.session, anchor_budget)?
    {
        let mid = instruction_id("plan-anchor", pid.as_str())?;
        entry_versions.push((
            mid,
            hex_core::Revision::new(rev + 1),
            sha256(text.as_bytes()),
        ));
        plan_anchor = Some(text.clone());
        l1_parts.push(text);
    }
    let l1 = L1VersionedMemory::new(ws_scope_id, entry_versions, l1_parts.join("\n\n"));
    let (anchor, l2_summary, anchor_seq) = match read_saved_summary(db, sid, bid)? {
        Some((seq, body)) if active_ctx.boundary_seq == 0 || seq > active_ctx.boundary_seq => {
            let ca = CompactionAnchor {
                through_seq: Seq::new(seq),
                summary_digest: sha256(body.as_bytes()),
            };
            (Some(ca), Some(body), seq)
        }
        _ => {
            let cap_body = match active_ctx.capsule_id {
                Some(ref cap_id) => epochs::active_capsule_digest_json(db, cap_id)?,
                None => None,
            };
            let ca = cap_body.as_ref().map(|body| CompactionAnchor {
                through_seq: Seq::new(active_ctx.boundary_seq),
                summary_digest: sha256(body.as_bytes()),
            });
            (ca, cap_body, active_ctx.boundary_seq)
        }
    };
    let effective_start_seq = anchor_seq.max(active_ctx.boundary_seq);
    let rows = read_visible_l2(db, inp.session, bid, effective_start_seq, inp.through_seq)?;
    let candidates: Vec<_> = rows
        .iter()
        .filter_map(|r| r.tool_candidate.clone())
        .collect();
    let prefix_tokens = et(l0.constitution_text())
        .saturating_add(et(l1.rendered_block()))
        .saturating_add(l.tools);
    let l2_raw = rows
        .iter()
        .map(|r| et(&r.text))
        .fold(l2_summary.as_deref().map_or(0, et), u32::saturating_add);
    let used_tokens = prefix_tokens
        .saturating_add(l2_raw)
        .saturating_add(et(inp.current_user_input))
        .saturating_add(et(&tail))
        .saturating_add(inp.diff_annotations_tail.map_or(0, et))
        .saturating_add(inp.media_tokens.min(u64::from(u32::MAX)) as u32)
        .saturating_add(l.reserve);
    let report = ObservationMasker::apply(
        &candidates,
        used_tokens,
        working,
        read_masked_through_seq(db, sid)?,
    );
    let masked: HashMap<_, _> = report
        .entries
        .iter()
        .map(|e| (e.seq.get(), &*e.text))
        .collect();
    let (mut l2, mut l2_turns) = (L2AppendOnly::new(anchor), Vec::new());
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
            let entry = AppendOnlyEntry {
                seq,
                content_digest: sha256(content.as_bytes()),
                rendered_text: content.clone(),
            };
            l2.append_entry(entry).map_err(|_| Error::Invalid)?;
        }
        l2_turns.push(PromptTurn {
            role: row.speaker,
            content,
        });
    }
    let mut l3_user = inp.current_user_input.to_owned();
    for (sep, val) in [
        ("\n\n", inp.diff_annotations_tail),
        ("\n[git] ", inp.git_dirty_summary.as_deref()),
        ("\n[quota] ", inp.quota_warning.as_deref()),
    ] {
        if let Some(s) = val.filter(|s| !s.is_empty()) {
            l3_user.push_str(sep);
            l3_user.push_str(s);
        }
    }
    let spec = inp.bot.persona.as_ref().map(persona_overlay_to_spec);
    let gated = PersonaGate::evaluate(inp.intent, spec.as_ref());
    let persona_overlay = gated.injected_tail().map(str::to_owned);
    let mut l3 = L3Volatile {
        observed_at: TimestampMs::new(inp.observed_at_ms),
        git_dirty_summary: inp.git_dirty_summary,
        quota_warning: inp.quota_warning,
        current_user_input: l3_user,
        citations: inp.citations,
    };
    gated.append_to_l3(&mut l3);
    l3.current_user_input.push_str(&tail);
    let l3_user_input = l3.current_user_input.clone();
    let envelope = PromptEnvelope::new(l0, l1, l2, l3).map_err(|_| Error::Invalid)?;
    let cache_key = envelope.cache_key();
    let prompt_cache_key =
        derive_prompt_cache_key(inp.api, inp.endpoint, sid, bid, cache_key.l0_digest);
    let l1_block = envelope.l1().rendered_block();
    Ok(AssembledPrompt {
        structured: StructuredPrompt {
            l0_system: envelope.l0().constitution_text().to_owned(),
            l1_workspace_memory: (!l1_block.is_empty()).then(|| l1_block.to_owned()),
            l2_compaction_summary: l2_summary,
            l2_turns,
            l3_user_input,
            prompt_cache_key,
        },
        native_extras: (mem_texts, plan_anchor, persona_overlay),
        meta: CacheMeta {
            backend_id: inp.backend_id.clone(),
            model_id: inp.model_id.to_owned(),
            cache_key,
            prefix_tokens,
        },
        masked_through_seq: report.masked_through_seq,
    })
}

fn instruction_id(kind: &str, id: &str) -> Result<hex_core::MemoryId> {
    let mut b = [0u8; 16];
    b.copy_from_slice(&sha256(format!("{kind}:{id}").as_bytes()).as_bytes()[..16]);
    (b[6], b[8]) = ((b[6] & 0x0f) | 0x70, (b[8] & 0x3f) | 0x80);
    Ok(hex_core::MemoryId::from_uuid(
        hex_core::UuidV7::try_from_bytes(b).map_err(|_| Error::Invalid)?,
    ))
}
fn et(text: &str) -> u32 {
    text.chars()
        .fold(0u32, |a, c| {
            a.saturating_add(if c.is_ascii() { 1 } else { 4 })
        })
        .div_ceil(4)
}
/// Total UTF-8 text byte length of a `StructuredPrompt` matching the rendered wire messages.
pub(in crate::transport::wire) fn structured_rendered_len(p: &StructuredPrompt) -> usize {
    let b = p.l0_system.len();
    let l1 = p
        .l1_workspace_memory
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or(0, |s| s.len() + usize::from(b > 0) * 2);
    let s = p
        .l2_compaction_summary
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or(0, |s| 23 + s.len());
    b + l1 + s + p.l2_turns.iter().map(|t| t.content.len()).sum::<usize>() + p.l3_user_input.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex_core::persona_gate::TurnIntent;

    #[test]
    fn prompt_cache_key_whitelist_enforces_exact_official_host() {
        let (sid, bid, l0) = (SessionId::new("s1"), BotId::new("b1"), sha256(b"l0"));
        let key = |api, ep| derive_prompt_cache_key(api, ep, &sid, &bid, l0);
        let rk = key(Api::OpenAiResponses, None);
        assert!(rk.as_deref().is_some_and(|k| k.len() == 64));
        let ok = "https://api.openai.com/v1/chat/completions \
                  https://API.OPENAI.COM:443/v1/chat/completions";
        assert!(
            ok.split_whitespace()
                .all(|u| key(Api::OpenAiChat, Some(u)) == rk)
        );
        let bad = "http://127.0.0.1:11434/v1 http://localhost:8000/v1 https://[::1]:8443/v1 \
                   http://api.openai.com/v1 https://api.openai.com.evil.example/v1 \
                   https://user@api.openai.com/v1 https://openrouter.ai/api/v1";
        assert_eq!(key(Api::OpenAiChat, None), None);
        assert!(
            bad.split_whitespace()
                .all(|u| key(Api::OpenAiChat, Some(u)).is_none())
        );
        assert_eq!(
            key(Api::AnthropicMessages, Some("https://api.openai.com/v1")),
            None
        );
    }

    #[test]
    fn persona_gate_zero_byte_diff_across_all_nine_engineering_intents() -> Result<()> {
        use TurnIntent::*;
        assert_eq!(resolve_turn_intent(1, false, false), ToolLoop);
        assert_eq!(resolve_turn_intent(0, true, false), BackgroundUtility);
        assert_eq!(resolve_turn_intent(0, false, true), CodeEdit);
        assert_eq!(resolve_turn_intent(0, false, false), Chat);
        let db = Connection::open_in_memory()?;
        catalog::init(&db)?;
        services::init(&db)?;
        settings::init(&db)?;
        workspace::init(&db)?;
        w3_bots::init(&db)?;
        w3_work::init(&db)?;
        sessions::init(&db)?;
        history_search::init(&db)?;
        context::init(&db)?;
        context::activate(&db)?;
        catalog::seed(&db)?;
        let mut b0 = Bot::all(&db)?.into_iter().next().ok_or(Error::Invalid)?;
        b0.soul.markdown = "# WorkSoul\nBe exact.".into();
        let persona = PersonaOverlay {
            enabled: false,
            calm_mode: false,
            style_markdown: "Speak warmly with crisp examples.".into(),
            voice_profile: None,
            persona_rev: SafeU64::from_u32(1),
        };
        b0.persona = Some(persona);
        let mut b1 = b0.clone();
        if let Some(p) = &mut b1.persona {
            p.enabled = true;
        }
        let target = SessionTarget::DirectBot {
            bot_id: b0.bot_id.clone(),
        };
        let session = sessions::create(&db, target, WorkspaceScope::Unbound, None)?;
        let be = BackendId::new(fresh());
        let run = |bot: &Bot, intent: TurnIntent| {
            let inp = AssembleInput {
                extras: None,
                session: &session,
                bot,
                backend_id: &be,
                model_id: "m",
                api: Api::OpenAiResponses,
                endpoint: None,
                tools: &[],
                workspace_instructions: Some("WS"),
                current_user_input: "fix race",
                through_seq: 0,
                observed_at_ms: 1,
                git_dirty_summary: None,
                quota_warning: None,
                citations: vec![],
                media_tokens: 0,
                diff_annotations_tail: None,
                intent,
            };
            assemble(&db, inp)
        };
        for intent in [
            CodeEdit,
            ToolLoop,
            Commit,
            ErrorDiagnosis,
            QaReport,
            LookAround,
            PeerReview,
            GuardianTriage,
            BackgroundUtility,
        ] {
            let (off, on) = (run(&b0, intent)?, run(&b1, intent)?);
            assert_eq!(
                (on.structured, on.meta.cache_key),
                (off.structured, off.meta.cache_key)
            );
        }
        let (c_off, c_on) = (run(&b0, Chat)?, run(&b1, Chat)?);
        let mut exp = c_off.structured.clone();
        exp.l3_user_input = c_on.structured.l3_user_input.clone();
        assert_eq!(
            (&c_on.structured, c_on.meta.cache_key),
            (&exp, c_off.meta.cache_key)
        );
        assert!(
            exp.l3_user_input
                .contains("[communication_style]\nSpeak warmly")
        );
        Ok(())
    }
}
