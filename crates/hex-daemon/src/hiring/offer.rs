//! Atomic single-transaction CAS `ExtendHiringOffer` (with `command_id` idempotency)
//! and `UpdateBotPersona` CAS mutation (`WorkSoul` untouched).

use super::{load_candidate, load_session};
use crate::{Error, Result};
use hex_core::SecretRedactor;
use hex_protocol::{
    BackendId, Bot, BotId, CapabilityOverride, CommandId, ErrorCode, FallbackChain,
    FallbackChainId, FallbackSlot, FallbackSlotHealth, Group, GroupId, HiringId, HiringState,
    LookAroundConfig, MemoryEntry, MemoryId, MemoryKind, MemoryScope, MemorySource, PersonaOverlay,
    SafeU64, Soul, ToolPermissionProfile,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) struct ExtendOfferInput {
    pub command_id: CommandId,
    pub hiring_id: HiringId,
    pub display_name: Option<String>,
    pub work_soul_override: Option<String>,
    pub persona: Option<PersonaOverlay>,
    pub target_group_id: Option<GroupId>,
    pub fallback_chain_id: Option<FallbackChainId>,
    pub capability_overrides: Vec<CapabilityOverride>,
    pub import_interview_summary: bool,
    pub ready_backends: Vec<BackendId>,
    pub fallback_route: Option<(BackendId, String)>,
}

#[derive(Serialize, Deserialize)]
struct CachedOfferReply {
    bot: Bot,
    group: Option<Group>,
}

/// Atomically promotes a hiring candidate into an official `Bot` inside one SQLite transaction.
/// Enforces SQLite CAS on `state IN ('interviewing', 'peer_reviewing')` + `command_id` replay.
pub(crate) fn extend_offer_tx(
    db: &Connection,
    input: ExtendOfferInput,
    now_ms: SafeU64,
) -> Result<(Bot, Option<Group>)> {
    if input.command_id.as_str().trim().is_empty() || input.command_id.as_str().len() > 128 {
        return Err(Error::Invalid);
    }
    let session = load_session(db, &input.hiring_id)?.ok_or(Error::Rpc(ErrorCode::NotFound))?;

    if session.state == HiringState::Offered {
        if session.offer_command_id.as_deref() == Some(input.command_id.as_str())
            && let Some(raw) = session.offer_response_json.as_deref()
        {
            let cached: CachedOfferReply = serde_json::from_str(raw).map_err(|_| Error::Invalid)?;
            return Ok((cached.bot, cached.group));
        }
        return Err(Error::Rpc(ErrorCode::Conflict));
    }
    if !matches!(
        session.state,
        HiringState::Interviewing | HiringState::PeerReviewing
    ) {
        return Err(Error::Rpc(ErrorCode::Conflict));
    }
    let cid = session
        .current_candidate_id
        .as_ref()
        .ok_or(Error::Rpc(ErrorCode::Conflict))?;
    let candidate = load_candidate(db, cid)?.ok_or(Error::Rpc(ErrorCode::Conflict))?;

    let redactor = SecretRedactor::new();
    let display_name = input
        .display_name
        .unwrap_or_else(|| candidate.profile.display_name.clone());
    if display_name.trim().is_empty()
        || display_name.len() > 128
        || display_name.chars().any(char::is_control)
        || redactor.inspect(&display_name).is_err()
    {
        return Err(Error::Invalid);
    }
    let work_soul_markdown = input
        .work_soul_override
        .unwrap_or_else(|| candidate.profile.work_soul_markdown.clone());
    if work_soul_markdown.trim().is_empty()
        || work_soul_markdown.len() > 32 * 1024
        || redactor.inspect(&work_soul_markdown).is_err()
    {
        return Err(Error::Invalid);
    }
    let persona = input.persona.or_else(|| candidate.profile.persona.clone());
    if let Some(p) = persona.as_ref() {
        validate_persona_overlay(p, &redactor)?;
    }

    // Atomic SQLite CAS prevents concurrent or duplicate offers from creating a second Bot.
    let updated = db.execute(
        "UPDATE hiring_sessions SET state='offered', revision=revision+1, updated_at_ms=?1
         WHERE hiring_id=?2 AND state IN ('interviewing', 'peer_reviewing')",
        params![now_ms.get() as i64, session.hiring_id.as_str()],
    )?;
    if updated != 1 {
        return Err(Error::Rpc(ErrorCode::Conflict));
    }
    let chain_id = resolve_or_create_chain(
        db,
        input.fallback_chain_id,
        candidate.profile.recommended_backend_id.as_ref(),
        candidate.profile.recommended_model_id.as_deref(),
        (input.fallback_route.as_ref(), &input.ready_backends),
        &display_name,
        now_ms,
    )?;

    let bot_id = BotId::new(Uuid::now_v7().to_string());
    let persona_saved = persona.map(|mut p| {
        if p.persona_rev == SafeU64::ZERO {
            p.persona_rev = SafeU64::from_u32(1);
        }
        p
    });
    let bot = Bot {
        bot_id: bot_id.clone(),
        display_name,
        color_token: candidate.profile.color_token.clone(),
        soul: Soul {
            estimated_tokens: (work_soul_markdown.chars().count() as u32).div_ceil(4),
            markdown: work_soul_markdown,
            soul_rev: SafeU64::from_u32(1),
            updated_at_ms: now_ms,
        },
        fallback_chain_id: chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        default_workspace_id: session.workspace_scope_id.clone(),
        capability_overrides: input.capability_overrides,
        estimated_mcp_context_tokens: 0,
        look_around: LookAroundConfig::default(),
        avatar: None,
        persona: persona_saved,
    };
    save_wire_record(db, "Bot", bot.bot_id.as_str(), &bot)?;

    let effective_group_id = input.target_group_id.or(session.target_group_id.clone());
    let group = if let Some(gid) = effective_group_id {
        let raw: String = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind='Group' AND id=?",
                [gid.as_str()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let mut g: Group = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
        if !g.member_bot_ids.contains(&bot_id) {
            if g.member_bot_ids.len() >= 32 {
                return Err(Error::Rpc(ErrorCode::QuotaExhausted));
            }
            g.member_bot_ids.push(bot_id.clone());
            g.updated_at_ms = now_ms;
            save_wire_record(db, "Group", g.group_id.as_str(), &g)?;
        }
        Some(g)
    } else {
        None
    };

    if input.import_interview_summary && !candidate.interview_turns.is_empty() {
        let excerpt: String = candidate
            .interview_turns
            .iter()
            .take(6)
            .map(|t| format!("{}: {}", t.role, t.text))
            .collect::<Vec<_>>()
            .join("\n");
        let safe_excerpt = redactor.redact_for_diagnostic(&excerpt);
        let end = safe_excerpt.floor_char_boundary(safe_excerpt.len().min(2_048));
        let content = &safe_excerpt[..end];
        if crate::memory::validate(content).is_ok() {
            let mem = MemoryEntry {
                memory_id: MemoryId::new(Uuid::now_v7().to_string()),
                scope: MemoryScope::BotExperience {
                    bot_id: bot_id.clone(),
                },
                kind: MemoryKind::Convention,
                source: MemorySource::AutoDistilled,
                content: content.to_owned(),
                provenance: Some(format!("hiring:{}", session.hiring_id)),
                confidence: 0.85,
                pinned: false,
                supersedes: None,
                tombstoned_at_ms: None,
                undo_deadline_ms: None,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                source_turn_id: None,
            };
            save_wire_record(db, "MemoryEntry", mem.memory_id.as_str(), &mem)?;
        }
    }

    // Delete temporary candidate rows and persist idempotency receipt on the terminal session.
    let reply = CachedOfferReply {
        bot: bot.clone(),
        group: group.clone(),
    };
    let cached_json = serde_json::to_string(&reply).map_err(|_| Error::Invalid)?;
    let hid = session.hiring_id.as_str();
    db.execute("DELETE FROM hiring_candidates WHERE hiring_id=?", [hid])?;
    db.execute(
        "UPDATE hiring_sessions SET current_candidate_id=NULL, prestudy_capsule_json=NULL,
         offer_bot_id=?1, offer_command_id=?2, offer_response_json=?3, updated_at_ms=?4
         WHERE hiring_id=?5",
        params![
            bot.bot_id.as_str(),
            input.command_id.as_str(),
            cached_json,
            now_ms.get() as i64,
            hid
        ],
    )?;
    Ok((bot, group))
}

/// CAS-protected hot-toggle for `Bot.persona` (`WorkSoul` & `soul_rev` strictly unchanged).
pub(crate) fn update_bot_persona_tx(
    db: &Connection,
    bot_id: &BotId,
    expected_persona_rev: Option<SafeU64>,
    persona: Option<PersonaOverlay>,
    now_ms: SafeU64,
) -> Result<Bot> {
    let raw: String = db
        .query_row(
            "SELECT body FROM wire_records WHERE kind='Bot' AND id=?",
            [bot_id.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Rpc(ErrorCode::NotFound))?;
    let mut bot: Bot = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
    let current_rev = bot
        .persona
        .as_ref()
        .map_or(SafeU64::ZERO, |p| p.persona_rev);
    if expected_persona_rev.is_some_and(|expected| expected != current_rev) {
        return Err(Error::Rpc(ErrorCode::Conflict));
    }
    let redactor = SecretRedactor::new();
    let next_rev = current_rev.checked_add(1).ok_or(Error::Invalid)?;
    bot.persona = match persona {
        Some(mut overlay) => {
            validate_persona_overlay(&overlay, &redactor)?;
            overlay.persona_rev = next_rev;
            Some(overlay)
        }
        None => None,
    };
    bot.updated_at_ms = now_ms;
    save_wire_record(db, "Bot", bot.bot_id.as_str(), &bot)?;
    Ok(bot)
}

fn is_hidden_persona_char(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}' | '\u{feff}'
    ) || (c.is_control() && !c.is_whitespace())
}

fn secret_clean(text: &str, redactor: &SecretRedactor) -> bool {
    redactor.inspect(text).is_ok()
        && (!text.contains(is_hidden_persona_char)
            || redactor
                .inspect(&text.replace(is_hidden_persona_char, ""))
                .is_ok())
}

pub(crate) fn validate_persona_overlay(
    overlay: &PersonaOverlay,
    redactor: &SecretRedactor,
) -> Result<()> {
    if !overlay.validate() {
        return Err(Error::Invalid);
    }
    let hint_ok = overlay
        .voice_profile
        .as_ref()
        .and_then(|vp| vp.tone_hint.as_deref())
        .is_none_or(|h| secret_clean(h, redactor));
    if !secret_clean(&overlay.style_markdown, redactor) || !hint_ok {
        return Err(Error::Rpc(ErrorCode::SecretRedactionBlocked));
    }
    Ok(())
}

fn resolve_or_create_chain(
    db: &Connection,
    requested: Option<FallbackChainId>,
    rec_backend: Option<&BackendId>,
    rec_model: Option<&str>,
    (fallback_route, ready): (Option<&(BackendId, String)>, &[BackendId]),
    bot_name: &str,
    now_ms: SafeU64,
) -> Result<FallbackChainId> {
    // Offer and ownership check share the same write transaction, including implicit selection.
    let assign = |mut chain: FallbackChain| -> Result<FallbackChainId> {
        if !chain.shared && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wire_records WHERE kind='Bot' AND json_extract(body,'$.fallback_chain_id')=?)",
            [chain.chain_id.as_str()],|r|r.get::<_,bool>(0))? {
            chain.chain_id=Uuid::now_v7().to_string().into();
            chain.name=format!("{bot_name} Chain");
            chain.updated_at_ms=now_ms;
            save_wire_record(db,"FallbackChain",chain.chain_id.as_str(),&chain)?;
        }
        Ok(chain.chain_id)
    };
    if let Some(cid) = requested {
        let raw: String = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind='FallbackChain' AND id=?",
                [cid.as_str()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let chain: FallbackChain = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
        if chain.chain_id != cid {
            return Err(Error::Invalid);
        }
        return assign(chain);
    }
    if let Some((backend_id, model_id)) = rec_backend
        .zip(rec_model)
        .map(|(b, m)| (b.clone(), m.to_owned()))
        .or_else(|| fallback_route.cloned())
    {
        let in_drivers: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wire_drivers WHERE id=?)",
            [backend_id.as_str()],
            |r| r.get(0),
        )?;
        if in_drivers {
            let chain_id = FallbackChainId::new(Uuid::now_v7().to_string());
            let chain = FallbackChain {
                chain_id: chain_id.clone(),
                name: format!("{bot_name} Chain"),
                shared: false,
                slots: vec![FallbackSlot {
                    backend_id,
                    model_id,
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                }],
                updated_at_ms: now_ms,
            };
            save_wire_record(db, "FallbackChain", chain_id.as_str(), &chain)?;
            return Ok(chain_id);
        }
    }
    // Local profiles carry no model. Reuse an existing ready foreground chain.
    let mut stmt =
        db.prepare("SELECT body FROM wire_records WHERE kind='FallbackChain' ORDER BY rowid")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for raw in rows {
        let chain: FallbackChain = serde_json::from_str(&raw?).map_err(|_| Error::Invalid)?;
        if !chain.name.starts_with("Offline demo")
            && chain.slots.first().is_some_and(|s| {
                !s.model_id.starts_with("demo-")
                    && s.health == FallbackSlotHealth::Ready
                    && ready.contains(&s.backend_id)
            })
        {
            return assign(chain);
        }
    }
    Err(Error::Exhausted)
}

fn save_wire_record<T: Serialize>(db: &Connection, kind: &str, id: &str, value: &T) -> Result<()> {
    let body = serde_json::to_string(value).map_err(|_| Error::Invalid)?;
    db.execute(
        "INSERT INTO wire_records(kind, id, body) VALUES(?1,?2,?3)
         ON CONFLICT(kind, id) DO UPDATE SET body=excluded.body",
        params![kind, id, body],
    )?;
    Ok(())
}

pub(crate) struct NewHiringRecord {
    pub hiring_id: HiringId,
    pub role_intent: String,
    pub workspace_scope_id: Option<hex_protocol::WorkspaceScopeId>,
    pub target_group_id: Option<GroupId>,
    pub prestudy_status: hex_protocol::PreStudyStatus,
    pub prestudy_summary: Option<String>,
    pub prestudy_capsule: Option<String>,
    pub profile: hex_protocol::HiringCandidateProfile,
    pub ts: SafeU64,
    pub expires_at_ms: SafeU64,
}

pub(crate) fn create_initial_session_tx(
    db: &Connection,
    rec: NewHiringRecord,
    now_ms: u64,
) -> Result<(hex_protocol::HiringSessionView, Vec<String>)> {
    // Revalidate inside the writer transaction after the unlocked inference interval.
    let (active, expired) = super::active_after_sweep(db, now_ms)?;
    if active || rec.expires_at_ms.get() <= now_ms || load_session(db, &rec.hiring_id)?.is_some() {
        return Err(super::active_session_conflict_error());
    }
    let cand = super::HiringCandidateRow {
        candidate_id: rec.profile.candidate_id.clone(),
        hiring_id: rec.hiring_id.clone(),
        ordinal: 1,
        profile: rec.profile,
        interview_turns: Vec::new(),
        peer_reviews: Vec::new(),
        status: "active".into(),
        created_at_ms: rec.ts,
    };
    let row = super::HiringSessionRow {
        hiring_id: rec.hiring_id,
        state: HiringState::Interviewing,
        revision: 1,
        role_intent: rec.role_intent,
        workspace_scope_id: rec.workspace_scope_id,
        target_group_id: rec.target_group_id,
        prestudy_status: rec.prestudy_status,
        prestudy_summary: rec.prestudy_summary,
        prestudy_capsule: rec.prestudy_capsule,
        current_candidate_id: Some(cand.candidate_id.clone()),
        swap_count: 0,
        negative_tags: Vec::new(),
        offer_bot_id: None,
        offer_command_id: None,
        offer_response_json: None,
        created_at_ms: rec.ts,
        updated_at_ms: rec.ts,
        expires_at_ms: rec.expires_at_ms,
    };
    super::save_session(db, &row)?;
    super::save_candidate(db, &cand)?;
    Ok((super::to_session_view(db, &row)?, expired))
}

#[test]
fn v44_agy_offers_do_not_share_private_chains() -> Result<()> {
    let dir = tempfile::tempdir_in("/private/tmp")?;
    let store = crate::store::Store::open(dir.path())?;
    store.db.write(|db| {
        let ts = SafeU64::from_u32(10);
        let backend = BackendId::new(Uuid::now_v7().to_string());
        let chain = FallbackChain {
            chain_id: Uuid::now_v7().to_string().into(),
            name: "Writer".into(),
            shared: false,
            updated_at_ms: ts,
            slots: vec![FallbackSlot {
                backend_id: backend.clone(),
                model_id: "test".into(),
                permission_profile: None,
                effort: None,
                health: FallbackSlotHealth::Ready,
            }],
        };
        save_wire_record(db, "FallbackChain", chain.chain_id.as_str(), &chain)?;
        let mut owners = std::collections::HashSet::new();
        for requested in [
            Some(chain.chain_id.clone()),
            Some(chain.chain_id.clone()),
            None,
        ] {
            let hiring_id = HiringId::new(Uuid::now_v7().to_string());
            create_initial_session_tx(
                db,
                NewHiringRecord {
                    hiring_id: hiring_id.clone(),
                    role_intent: "Writer".into(),
                    workspace_scope_id: None,
                    target_group_id: None,
                    prestudy_status: hex_protocol::PreStudyStatus::NotStarted,
                    prestudy_summary: None,
                    prestudy_capsule: None,
                    profile: super::interview::local_candidate("Writer", None, 1, &[], None)?,
                    ts,
                    expires_at_ms: SafeU64::from_u32(1000),
                },
                ts.get(),
            )?;
            let (bot, _) = extend_offer_tx(
                db,
                ExtendOfferInput {
                    command_id: Uuid::now_v7().to_string().into(),
                    hiring_id,
                    display_name: None,
                    work_soul_override: Some("x".repeat(32768)),
                    persona: None,
                    target_group_id: None,
                    fallback_chain_id: requested,
                    capability_overrides: vec![],
                    import_interview_summary: false,
                    ready_backends: vec![backend.clone()],
                    fallback_route: None,
                },
                ts,
            )?;
            let raw: String = db.query_row(
                "SELECT body FROM wire_records WHERE kind='FallbackChain' AND id=?",
                [bot.fallback_chain_id.as_str()],
                |r| r.get(0),
            )?;
            let own: FallbackChain = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
            assert_eq!(own.slots, chain.slots);
            assert!(!own.shared);
            assert!(owners.insert(own.chain_id));
        }
        Ok(())
    })
}

#[test]
fn inv_v46_sec5_04_recheck_at_commit_and_preserve_terminal_rows() -> Result<()> {
    let dir = tempfile::tempdir_in("/tmp")?;
    let store = crate::store::Store::open(dir.path())?;
    store.db.write(|db| {
        let draft = |ts: u32| -> Result<NewHiringRecord> {
            Ok(NewHiringRecord {
                hiring_id: HiringId::new(Uuid::now_v7().to_string()),
                role_intent: "Writer".into(),
                workspace_scope_id: None,
                target_group_id: None,
                prestudy_status: hex_protocol::PreStudyStatus::NotStarted,
                prestudy_summary: None,
                prestudy_capsule: None,
                profile: super::interview::local_candidate("Writer", None, 1, &[], None)?,
                ts: SafeU64::from_u32(ts),
                expires_at_ms: SafeU64::from_u32(ts + super::HIRING_SESSION_TTL_MS as u32),
            })
        };
        let expires = 10 + super::HIRING_SESSION_TTL_MS;
        let first = draft(10)?;
        let late = draft(10)?;
        let second = draft(11)?;
        // Both requests passed preflight before either finished generating a candidate.
        assert!(!super::active_after_sweep(db, 10)?.0);
        assert!(!super::active_after_sweep(db, 11)?.0);
        let (winner, _) = create_initial_session_tx(db, first, 12)?;
        assert!(matches!(
            create_initial_session_tx(db, second, expires - 1),
            Err(Error::Rpc(ErrorCode::Conflict))
        ));
        let row = load_session(db, &winner.hiring_id)?.ok_or(Error::Invalid)?;
        assert_eq!(super::to_session_view(db, &row)?, winner);
        let (active, expired) = super::active_after_sweep(db, expires)?;
        assert!(!active);
        assert_eq!(expired, [super::to_json(&hex_protocol::StreamTopic::Hiring { hiring_id: winner.hiring_id.clone() })?]);
        assert!(load_session(db, &winner.hiring_id)?.is_none());
        assert!(matches!(
            create_initial_session_tx(db, late, expires),
            Err(Error::Rpc(ErrorCode::Conflict))
        ));
        let next = expires as u32 + 1;
        for terminal in ["offered", "rejected"] {
            let (view, _) = create_initial_session_tx(db, draft(next)?, u64::from(next))?;
            db.execute(
                "UPDATE hiring_sessions SET state=? WHERE hiring_id=?",
                params![terminal, view.hiring_id.as_str()],
            )?;
        }
        let restart = u64::from(next) + super::HIRING_SESSION_TTL_MS;
        super::recover_and_sweep(db, restart)?;
        assert!(!super::active_after_sweep(db, restart)?.0);
        let counts: (i64, i64) = db.query_row(
            "SELECT (SELECT count(*) FROM hiring_sessions), (SELECT count(*) FROM hiring_candidates)",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(counts, (2, 2));
        Ok(())
    })
}
