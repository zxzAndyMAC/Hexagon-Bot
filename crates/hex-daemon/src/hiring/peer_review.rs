//! Incumbent Bot peer review (`<= 4 KiB` evidence capsule, `TurnIntent::PeerReview` = 0
//! persona tokens, fail-closed on 0 eligible reviewers, 20s bounded timeout).

use super::{
    HiringCandidateRow, HiringSessionRow, interview::persona_overlay_to_spec, load_candidate,
    load_session, save_session,
};
use crate::{Error, Result};
use hex_core::{
    BotId as CoreBotId, L3Volatile, SecretRedactor, TimestampMs, UuidV7,
    hiring_fsm::{HiringEvent, HiringFsm},
    persona_gate::{PersonaGate, TurnIntent},
};
use hex_protocol::{
    Bot, BotId, ErrorCode, Group, GroupId, HiringCandidateId, HiringId, HiringPeerReviewEntry,
    HiringPeerVerdictKind, HiringState, MAX_HIRING_PEER_REVIEWERS, SafeU64,
};
use rusqlite::Connection;
use serde::Deserialize;

pub const MAX_EVIDENCE_CAPSULE_BYTES: usize = 4 * 1024;
const NO_COLLEAGUES_MSG: &str = "No other colleague bots available for peer review";

/// Validates reviewer eligibility fail-closed before entering `PeerReviewing`.
/// Zero eligible incumbents returns `ValidationFailed` immediately (0 LLM calls).
pub(crate) fn resolve_eligible_reviewers(
    db: &Connection,
    target_group_id: Option<&GroupId>,
    requested_ids: &[BotId],
) -> Result<Vec<Bot>> {
    if requested_ids.is_empty() || requested_ids.len() > MAX_HIRING_PEER_REVIEWERS {
        return Err(Error::Rpc(ErrorCode::ValidationFailed));
    }
    let eligible_bots = load_eligible_bots(db, target_group_id)?;
    if eligible_bots.is_empty() {
        return Err(Error::Public(
            ErrorCode::ValidationFailed,
            NO_COLLEAGUES_MSG,
        ));
    }
    // Validate strictly through hex-core HiringFsm reviewer rules (uniqueness + eligibility).
    let mut fsm = HiringFsm::default();
    let _ = fsm.apply(
        HiringEvent::Start {
            scope_id: None,
            has_workspaces: false,
        },
        &[],
    );
    let eligible_core: Vec<CoreBotId> = eligible_bots
        .iter()
        .filter_map(|b| parse_core_bot_id(&b.bot_id))
        .collect();
    let requested_core: Vec<CoreBotId> = requested_ids
        .iter()
        .map(parse_core_bot_id)
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::Rpc(ErrorCode::ValidationFailed))?;
    fsm.apply(
        HiringEvent::RequestPeerReview {
            reviewer_bot_ids: &requested_core,
        },
        &eligible_core,
    )
    .map_err(|_| Error::Rpc(ErrorCode::ValidationFailed))?;

    let mut resolved = Vec::with_capacity(requested_ids.len());
    for req_id in requested_ids {
        let bot = eligible_bots
            .iter()
            .find(|b| &b.bot_id == req_id)
            .cloned()
            .ok_or(Error::Rpc(ErrorCode::ValidationFailed))?;
        resolved.push(bot);
    }
    Ok(resolved)
}

fn load_eligible_bots(db: &Connection, target_group_id: Option<&GroupId>) -> Result<Vec<Bot>> {
    if let Some(gid) = target_group_id {
        let raw: Option<String> = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind='Group' AND id=?",
                [gid.as_str()],
                |r| r.get(0),
            )
            .ok();
        let Some(raw) = raw else {
            return Ok(Vec::new());
        };
        let group: Group = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
        let mut bots = Vec::new();
        for bid in &group.member_bot_ids {
            if let Ok(bot_raw) = db.query_row(
                "SELECT body FROM wire_records WHERE kind='Bot' AND id=?",
                [bid.as_str()],
                |r| r.get::<_, String>(0),
            ) && let Ok(bot) = serde_json::from_str::<Bot>(&bot_raw)
            {
                bots.push(bot);
            }
        }
        return Ok(bots);
    }
    let mut stmt = db.prepare("SELECT body FROM wire_records WHERE kind='Bot' ORDER BY rowid")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut bots = Vec::new();
    for item in rows {
        if let Ok(bot) = serde_json::from_str::<Bot>(&item?) {
            bots.push(bot);
        }
    }
    Ok(bots)
}

fn parse_core_bot_id(id: &BotId) -> Option<CoreBotId> {
    if let Ok(u) = id.as_str().parse::<UuidV7>() {
        return Some(CoreBotId::from_uuid(u));
    }
    let digest = hex_core::sha256(id.as_str().as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest.as_bytes()[..16]);
    b[6] = (b[6] & 0x0f) | 0x70;
    b[8] = (b[8] & 0x3f) | 0x80;
    UuidV7::try_from_bytes(b).ok().map(CoreBotId::from_uuid)
}

/// Renders a strictly bounded `<= 4 KiB` `HiringEvidenceCapsule` sanitized by `SecretRedactor`.
pub(crate) fn build_evidence_capsule(
    session: &HiringSessionRow,
    candidate: &HiringCandidateRow,
    focus_question: Option<&str>,
) -> Result<String> {
    let redactor = SecretRedactor::new();
    let mut capsule = format!(
        "Role Intent: {}\nCandidate: {} (#{})\nWorkSoul Summary: {}\n",
        session.role_intent,
        candidate.profile.display_name,
        candidate.ordinal,
        candidate.profile.work_soul_summary
    );
    if let Some(summary) = session.prestudy_summary.as_deref() {
        capsule.push_str(&format!("PreStudy: {summary}\n"));
    }
    if let Some(fq) = focus_question.filter(|q| !q.trim().is_empty()) {
        capsule.push_str(&format!("Focus Question: {}\n", fq.trim()));
    }
    capsule.push_str("Candidate WorkSoul:\n");
    let soul_cap = candidate
        .profile
        .work_soul_markdown
        .floor_char_boundary(candidate.profile.work_soul_markdown.len().min(1_200));
    capsule.push_str(&candidate.profile.work_soul_markdown[..soul_cap]);
    if !candidate.interview_turns.is_empty() {
        capsule.push_str("\nInterview Excerpt:\n");
        let start = candidate.interview_turns.len().saturating_sub(6);
        for turn in &candidate.interview_turns[start..] {
            capsule.push_str(&format!("- {}: {}\n", turn.role, turn.text));
        }
    }
    let redacted = redactor.redact_for_diagnostic(&capsule);
    let end = redacted.floor_char_boundary(redacted.len().min(MAX_EVIDENCE_CAPSULE_BYTES));
    Ok(redacted[..end].to_owned())
}

/// Builds a reviewer prompt under `TurnIntent::PeerReview`, guaranteeing 0 persona tokens.
pub(crate) fn build_peer_review_prompt(
    reviewer: &Bot,
    evidence_capsule: &str,
    now_ms: u64,
) -> String {
    let spec = reviewer.persona.as_ref().map(persona_overlay_to_spec);
    let gated = PersonaGate::evaluate(TurnIntent::PeerReview, spec.as_ref());
    let mut l3 = L3Volatile {
        observed_at: TimestampMs::new(now_ms),
        git_dirty_summary: None,
        quota_warning: None,
        current_user_input: format!(
            "Evaluate this candidate strictly on technical rigor and fit. Return JSON with keys: \
             verdict (recommend_hire|observe_with_caution|recommend_reject), summary, \
             risk_points (array), follow_up_questions (array).\n\n{evidence_capsule}"
        ),
        citations: Vec::new(),
    };
    // Type-level guarantee: TurnIntent::PeerReview always injects 0 persona bytes.
    gated.append_to_l3(&mut l3);
    format!(
        "# Reviewer WorkSoul\n{}\n\n# Peer Review Task\n{}",
        reviewer.soul.markdown, l3.current_user_input
    )
}

#[derive(Deserialize)]
struct PeerVerdictJson {
    #[serde(default)]
    verdict: Option<HiringPeerVerdictKind>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    risk_points: Vec<String>,
    #[serde(default)]
    follow_up_questions: Vec<String>,
}

pub(crate) fn parse_peer_review_verdict(
    reviewer: &Bot,
    raw_output: &str,
    now_ms: SafeU64,
) -> HiringPeerReviewEntry {
    let redactor = SecretRedactor::new();
    let cleaned = redactor.redact_for_diagnostic(raw_output);
    let parsed =
        extract_json(&cleaned).and_then(|s| serde_json::from_str::<PeerVerdictJson>(s).ok());
    let verdict = parsed
        .as_ref()
        .and_then(|p| p.verdict)
        .unwrap_or(HiringPeerVerdictKind::ObserveWithCaution);
    let summary = parsed
        .as_ref()
        .and_then(|p| p.summary.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| clip_utf8(s, 512))
        .unwrap_or_else(|| clip_utf8(cleaned.trim(), 512));
    let sanitize = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .map(|s| clip_utf8(s.trim(), 200))
            .filter(|s| !s.is_empty())
            .take(5)
            .collect()
    };
    HiringPeerReviewEntry {
        reviewer_bot_id: reviewer.bot_id.clone(),
        reviewer_name: reviewer.display_name.clone(),
        verdict,
        summary: if summary.is_empty() {
            "Peer review completed.".into()
        } else {
            summary
        },
        risk_points: sanitize(
            parsed
                .as_ref()
                .map(|p| p.risk_points.clone())
                .unwrap_or_default(),
        ),
        follow_up_questions: sanitize(parsed.map(|p| p.follow_up_questions).unwrap_or_default()),
        created_at_ms: now_ms,
    }
}

fn extract_json(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (end > start).then(|| &raw[start..=end])
}

fn clip_utf8(s: &str, max: usize) -> String {
    let end = s.floor_char_boundary(s.len().min(max));
    s[..end].to_owned()
}

pub(crate) fn begin_peer_review_tx(
    db: &Connection,
    hiring_id: &HiringId,
    reviewer_bot_ids: &[BotId],
    focus_question: Option<&str>,
    cancel: hex_agent::live::TurnCancel,
    ts: SafeU64,
) -> Result<(PeerReviewRun, u8)> {
    let mut row = load_session(db, hiring_id)?.ok_or(Error::Rpc(ErrorCode::NotFound))?;
    if row.state != HiringState::Interviewing {
        return Err(Error::Stale);
    }
    let cid = row
        .current_candidate_id
        .clone()
        .ok_or(Error::Rpc(ErrorCode::Conflict))?;
    let cand = load_candidate(db, &cid)?.ok_or(Error::Rpc(ErrorCode::Conflict))?;
    let reviewers = resolve_eligible_reviewers(db, row.target_group_id.as_ref(), reviewer_bot_ids)?;
    let count = reviewers.len() as u8;
    let capsule = build_evidence_capsule(&row, &cand, focus_question)?;
    row.state = HiringState::PeerReviewing;
    row.revision = row.revision.saturating_add(1);
    row.updated_at_ms = ts;
    save_session(db, &row)?;
    let run = PeerReviewRun {
        hiring_id: hiring_id.clone(),
        candidate_id: cid,
        reviewers,
        capsule,
        cancel,
    };
    Ok((run, count))
}

pub(crate) fn append_review_tx(
    db: &Connection,
    hiring_id: &HiringId,
    cid: &HiringCandidateId,
    entry: &HiringPeerReviewEntry,
) -> Result<bool> {
    let Some(sess) = load_session(db, hiring_id)? else {
        return Ok(false);
    };
    if sess.state != HiringState::PeerReviewing || sess.current_candidate_id.as_ref() != Some(cid) {
        return Ok(false);
    }
    let Some(mut cand) = load_candidate(db, cid)? else {
        return Ok(false);
    };
    if cand.hiring_id != *hiring_id || cand.status != "active" {
        return Ok(false);
    }
    cand.peer_reviews.push(entry.clone());
    super::save_candidate(db, &cand)?;
    Ok(true)
}

pub(crate) fn finish_peer_review_tx(
    db: &Connection,
    hiring_id: &HiringId,
    ts: SafeU64,
) -> Result<()> {
    if let Some(mut row) = load_session(db, hiring_id)?
        && row.state == HiringState::PeerReviewing
    {
        row.state = HiringState::Interviewing;
        row.updated_at_ms = ts;
        save_session(db, &row)?;
    }
    Ok(())
}

pub(crate) struct PeerReviewRun {
    pub hiring_id: HiringId,
    pub candidate_id: HiringCandidateId,
    pub reviewers: Vec<Bot>,
    pub capsule: String,
    pub cancel: hex_agent::live::TurnCancel,
}

/// Spawns the bounded peer-review worker (`20s` timeout), persisting & emitting verdicts.
pub(crate) fn spawn_reviewers_bounded(
    run: PeerReviewRun,
    store: crate::store::Store,
    mut infer: impl FnMut(String, std::time::Duration) -> Option<String> + Send + 'static,
    emit_verdict: fn(&Connection, &HiringId, HiringPeerReviewEntry) -> Result<()>,
    notify: impl Fn() + Send + 'static,
    now_ms: fn() -> SafeU64,
) -> Result<()> {
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_secs(u64::from(hex_protocol::HIRING_PEER_REVIEW_TIMEOUT_SECS));
    std::thread::Builder::new()
        .name("hex-hiring-peer-review".into())
        .spawn(move || {
            for reviewer in run.reviewers {
                if run.cancel.is_cancelled() {
                    break;
                }
                let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                    break;
                };
                let prompt = build_peer_review_prompt(&reviewer, &run.capsule, now_ms().get());
                let Some(raw) = infer(prompt, rem) else {
                    continue;
                };
                if run.cancel.is_cancelled() {
                    break;
                }
                let entry = parse_peer_review_verdict(&reviewer, &raw, now_ms());
                let (h_w, c_w) = (run.hiring_id.clone(), run.candidate_id.clone());
                let _ = store.db.write(move |db| {
                    if append_review_tx(db, &h_w, &c_w, &entry)? {
                        emit_verdict(db, &h_w, entry)?;
                    }
                    Ok(())
                });
                notify();
            }
            let h_done = run.hiring_id;
            let _ = store
                .db
                .write(move |db| finish_peer_review_tx(db, &h_done, now_ms()));
            notify();
        })?;
    Ok(())
}
