//! Zero-pollution AI virtual employee hiring storage, crash recovery, and cancel registry.
//!
//! Isolation invariant: `Drafting`, `PreStudying`, `Interviewing`, `PeerReviewing`, and
//! `Rejected` states write ZERO rows to `wire_records(Bot/Group)`, `sessions`, `wire_timeline`,
//! `message_index`, or `memories`. Only atomic `ExtendHiringOffer` promotes to official tables.

pub mod interview;
pub mod offer;
pub mod peer_review;
pub mod prestudy;

use crate::{Error, Result};
use hex_agent::live::TurnCancel;
use hex_core::hiring_fsm::{HiringState as CoreState, recover_after_restart};
use hex_protocol::{
    BotId, CandidateRejectTag, ErrorCode, ErrorRecoveryAction, GroupId, HiringCandidateId,
    HiringCandidateProfile, HiringId, HiringInterviewMessage, HiringPeerReviewEntry,
    HiringSessionView, HiringState, PreStudyStatus, ProtocolError, SafeU64, StreamTopic,
    WorkspaceScopeId,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashMap, sync::Mutex};

pub const HIRING_SESSION_TTL_MS: u64 = 24 * 60 * 60 * 1_000;

const SESSION_COLS: &str = "hiring_id, state, revision, role_intent, workspace_scope_id, \
    target_group_id, prestudy_status_json, prestudy_summary, prestudy_capsule_json, \
    current_candidate_id, swap_count, negative_tags_json, offer_bot_id, offer_command_id, \
    offer_response_json, created_at_ms, updated_at_ms, expires_at_ms";

#[derive(Clone, Debug)]
pub(crate) struct HiringSessionRow {
    pub hiring_id: HiringId,
    pub state: HiringState,
    pub revision: u64,
    pub role_intent: String,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub target_group_id: Option<GroupId>,
    pub prestudy_status: PreStudyStatus,
    pub prestudy_summary: Option<String>,
    pub prestudy_capsule: Option<String>,
    pub current_candidate_id: Option<HiringCandidateId>,
    pub swap_count: u8,
    pub negative_tags: Vec<CandidateRejectTag>,
    pub offer_bot_id: Option<BotId>,
    pub offer_command_id: Option<String>,
    pub offer_response_json: Option<String>,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    pub expires_at_ms: SafeU64,
}

#[derive(Clone, Debug)]
pub(crate) struct HiringCandidateRow {
    pub candidate_id: HiringCandidateId,
    pub hiring_id: HiringId,
    pub ordinal: u8,
    pub profile: HiringCandidateProfile,
    pub interview_turns: Vec<HiringInterviewMessage>,
    pub peer_reviews: Vec<HiringPeerReviewEntry>,
    pub status: String,
    pub created_at_ms: SafeU64,
}

#[derive(Default)]
pub struct HiringRuntime {
    cancels: Mutex<HashMap<HiringId, Vec<TurnCancel>>>,
}

impl HiringRuntime {
    pub(crate) fn register_cancel(&self, hiring_id: &HiringId, cancel: TurnCancel) {
        if let Ok(mut map) = self.cancels.lock() {
            let list = map.entry(hiring_id.clone()).or_default();
            list.retain(|c| !c.is_cancelled());
            list.push(cancel);
        }
    }

    pub(crate) fn cancel_session(&self, hiring_id: &HiringId) {
        if let Ok(mut map) = self.cancels.lock()
            && let Some(tokens) = map.remove(hiring_id)
        {
            tokens.into_iter().for_each(|t| t.cancel());
        }
    }

    pub(crate) fn shutdown(&self) {
        if let Ok(mut map) = self.cancels.lock() {
            for (_, tokens) in map.drain() {
                tokens.into_iter().for_each(|t| t.cancel());
            }
        }
    }
}

pub(crate) fn backend_unavailable_error() -> Error {
    Error::Protocol(Box::new(
        ProtocolError::new(
            ErrorCode::BackendUnavailable,
            "No ready AI engine is available. Sign in to a local CLI engine in Engine Center or configure a Model Provider to continue.",
        )
        .with_recovery_action(ErrorRecoveryAction::OpenEngineCenter { backend_id: None }),
    ))
}

pub(crate) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS hiring_sessions(
            hiring_id TEXT PRIMARY KEY, state TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
            role_intent TEXT NOT NULL, workspace_scope_id TEXT, target_group_id TEXT,
            prestudy_status_json TEXT NOT NULL, prestudy_summary TEXT, prestudy_capsule_json TEXT,
            current_candidate_id TEXT, swap_count INTEGER NOT NULL DEFAULT 0,
            negative_tags_json TEXT NOT NULL DEFAULT '[]', offer_bot_id TEXT,
            offer_command_id TEXT, offer_response_json TEXT,
            created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS hiring_candidates(
            candidate_id TEXT PRIMARY KEY,
            hiring_id TEXT NOT NULL REFERENCES hiring_sessions(hiring_id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL, profile_json TEXT NOT NULL,
            interview_turns_json TEXT NOT NULL DEFAULT '[]',
            peer_reviews_json TEXT NOT NULL DEFAULT '[]',
            status TEXT NOT NULL, created_at_ms INTEGER NOT NULL
        );",
    )?;
    db.prepare("SELECT hiring_id,state,revision FROM hiring_sessions")?;
    db.prepare("SELECT candidate_id,hiring_id,ordinal FROM hiring_candidates")?;
    Ok(())
}

pub(crate) fn active_session_conflict_error() -> Error {
    Error::Rpc(ErrorCode::Conflict)
}

/// Offered sessions retain their idempotency receipts. Only unfinished drafts expire.
pub(crate) fn sweep_expired(db: &Connection, now_ms: u64) -> Result<Vec<String>> {
    let mut exp = db.prepare(
        "SELECT hiring_id FROM hiring_sessions
         WHERE state NOT IN ('offered', 'rejected') AND expires_at_ms <= ?",
    )?;
    let ids: Vec<String> = exp
        .query_map([now_ms as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    ids.into_iter()
        .map(|id| delete_session_rows(db, &HiringId::new(id)))
        .collect()
}

pub(crate) fn active_after_sweep(db: &Connection, now_ms: u64) -> Result<(bool, Vec<String>)> {
    let expired = sweep_expired(db, now_ms)?;
    Ok((load_active_session(db, now_ms)?.is_some(), expired))
}

/// Only startup may recover interrupted pre-study or peer review.
pub(crate) fn recover_and_sweep(db: &Connection, now_ms: u64) -> Result<()> {
    sweep_expired(db, now_ms)?;
    let mut inflight = db.prepare(
        "SELECT hiring_id, state, prestudy_capsule_json, current_candidate_id
         FROM hiring_sessions WHERE state IN ('pre_studying', 'peer_reviewing')",
    )?;
    let rows: Vec<(String, String, Option<String>, Option<String>)> = inflight
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (hid, raw_state, capsule, cid) in rows {
        let core = match raw_state.as_str() {
            "pre_studying" => CoreState::PreStudying,
            "peer_reviewing" => CoreState::PeerReviewing,
            _ => continue,
        };
        if recover_after_restart(core, capsule.is_some() && cid.is_some()) == CoreState::Drafting {
            let st = to_json(&PreStudyStatus::NotStarted)?;
            db.execute(
                "UPDATE hiring_sessions SET state='drafting', prestudy_status_json=?1, updated_at_ms=?2 WHERE hiring_id=?3",
                params![st, now_ms as i64, hid],
            )?;
        } else {
            db.execute(
                "UPDATE hiring_sessions SET state='interviewing', updated_at_ms=?1 WHERE hiring_id=?2",
                params![now_ms as i64, hid],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn exists(db: &Connection, hiring_id: &HiringId) -> Result<()> {
    let ok: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM hiring_sessions WHERE hiring_id=?)",
        [hiring_id.as_str()],
        |r| r.get(0),
    )?;
    ok.then_some(()).ok_or(Error::Rpc(ErrorCode::NotFound))
}

pub(crate) fn delete_session_rows(db: &Connection, hiring_id: &HiringId) -> Result<String> {
    db.execute(
        "DELETE FROM hiring_candidates WHERE hiring_id=?",
        [hiring_id.as_str()],
    )?;
    db.execute(
        "DELETE FROM hiring_sessions WHERE hiring_id=?",
        [hiring_id.as_str()],
    )?;
    let key = to_json(&StreamTopic::Hiring {
        hiring_id: hiring_id.clone(),
    })?;
    db.execute("DELETE FROM wire_log WHERE topic=?", [&key])?;
    if db.table_exists(Some("temp"), "wire_log_cum")? {
        db.execute("DELETE FROM temp.wire_log_cum WHERE topic=?", [&key])?;
    }
    Ok(key)
}

pub(crate) fn unbind_workspace(db: &Connection, scope_id: &WorkspaceScopeId) -> Result<()> {
    db.execute(
        "UPDATE hiring_sessions SET workspace_scope_id=NULL, prestudy_capsule_json=NULL WHERE workspace_scope_id=?",
        [scope_id.as_str()],
    )?;
    Ok(())
}

pub(crate) fn load_session(
    db: &Connection,
    hiring_id: &HiringId,
) -> Result<Option<HiringSessionRow>> {
    let sql = format!("SELECT {SESSION_COLS} FROM hiring_sessions WHERE hiring_id=?");
    db.query_row(&sql, [hiring_id.as_str()], map_session_row)
        .optional()?
        .transpose()
}

pub(crate) fn load_active_session(
    db: &Connection,
    now_ms: u64,
) -> Result<Option<HiringSessionRow>> {
    let sql = format!(
        "SELECT {SESSION_COLS} FROM hiring_sessions \
         WHERE state NOT IN ('offered', 'rejected') AND expires_at_ms > ?1 \
         ORDER BY updated_at_ms DESC LIMIT 1"
    );
    db.query_row(&sql, [now_ms as i64], map_session_row)
        .optional()?
        .transpose()
}

pub(crate) fn load_candidate(
    db: &Connection,
    candidate_id: &HiringCandidateId,
) -> Result<Option<HiringCandidateRow>> {
    db.query_row(
        "SELECT candidate_id, hiring_id, ordinal, profile_json, interview_turns_json,
                peer_reviews_json, status, created_at_ms
         FROM hiring_candidates WHERE candidate_id=?",
        [candidate_id.as_str()],
        map_candidate_row,
    )
    .optional()?
    .transpose()
}

pub(crate) fn save_session(db: &Connection, row: &HiringSessionRow) -> Result<()> {
    let (status_json, tags_json) = (to_json(&row.prestudy_status)?, to_json(&row.negative_tags)?);
    let state_raw = to_json(&row.state)?.trim_matches('"').to_owned();
    db.execute(
        "INSERT INTO hiring_sessions(
            hiring_id, state, revision, role_intent, workspace_scope_id, target_group_id,
            prestudy_status_json, prestudy_summary, prestudy_capsule_json, current_candidate_id,
            swap_count, negative_tags_json, offer_bot_id, offer_command_id, offer_response_json,
            created_at_ms, updated_at_ms, expires_at_ms
        ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
        ON CONFLICT(hiring_id) DO UPDATE SET
            state=excluded.state, revision=excluded.revision, role_intent=excluded.role_intent,
            workspace_scope_id=excluded.workspace_scope_id, target_group_id=excluded.target_group_id,
            prestudy_status_json=excluded.prestudy_status_json, prestudy_summary=excluded.prestudy_summary,
            prestudy_capsule_json=excluded.prestudy_capsule_json,
            current_candidate_id=excluded.current_candidate_id, swap_count=excluded.swap_count,
            negative_tags_json=excluded.negative_tags_json, offer_bot_id=excluded.offer_bot_id,
            offer_command_id=excluded.offer_command_id, offer_response_json=excluded.offer_response_json,
            updated_at_ms=excluded.updated_at_ms, expires_at_ms=excluded.expires_at_ms",
        params![
            row.hiring_id.as_str(),
            state_raw,
            row.revision as i64,
            row.role_intent,
            row.workspace_scope_id.as_ref().map(|s| s.as_str()),
            row.target_group_id.as_ref().map(|g| g.as_str()),
            status_json,
            row.prestudy_summary,
            row.prestudy_capsule,
            row.current_candidate_id.as_ref().map(|c| c.as_str()),
            i64::from(row.swap_count),
            tags_json,
            row.offer_bot_id.as_ref().map(|b| b.as_str()),
            row.offer_command_id,
            row.offer_response_json,
            row.created_at_ms.get() as i64,
            row.updated_at_ms.get() as i64,
            row.expires_at_ms.get() as i64,
        ],
    )?;
    Ok(())
}

pub(crate) fn save_candidate(db: &Connection, row: &HiringCandidateRow) -> Result<()> {
    let (prof, turns, revs) = (
        to_json(&row.profile)?,
        to_json(&row.interview_turns)?,
        to_json(&row.peer_reviews)?,
    );
    db.execute(
        "INSERT INTO hiring_candidates(
            candidate_id, hiring_id, ordinal, profile_json, interview_turns_json,
            peer_reviews_json, status, created_at_ms
        ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
        ON CONFLICT(candidate_id) DO UPDATE SET
            profile_json=excluded.profile_json, interview_turns_json=excluded.interview_turns_json,
            peer_reviews_json=excluded.peer_reviews_json, status=excluded.status",
        params![
            row.candidate_id.as_str(),
            row.hiring_id.as_str(),
            i64::from(row.ordinal),
            prof,
            turns,
            revs,
            row.status,
            row.created_at_ms.get() as i64,
        ],
    )?;
    Ok(())
}

pub(crate) fn to_session_view(
    db: &Connection,
    row: &HiringSessionRow,
) -> Result<HiringSessionView> {
    let cand = row
        .current_candidate_id
        .as_ref()
        .map(|cid| load_candidate(db, cid))
        .transpose()?
        .flatten();
    Ok(HiringSessionView {
        hiring_id: row.hiring_id.clone(),
        state: row.state,
        role_intent: row.role_intent.clone(),
        workspace_scope_id: row.workspace_scope_id.clone(),
        target_group_id: row.target_group_id.clone(),
        prestudy_status: row.prestudy_status.clone(),
        prestudy_summary: row.prestudy_summary.clone(),
        current_candidate: cand.as_ref().map(|c| c.profile.clone()),
        interview_turns: cand
            .as_ref()
            .map(|c| c.interview_turns.clone())
            .unwrap_or_default(),
        peer_reviews: cand
            .as_ref()
            .map(|c| c.peer_reviews.clone())
            .unwrap_or_default(),
        swap_count: row.swap_count,
        max_swaps: hex_protocol::MAX_HIRING_SWAPS,
        negative_tags: row.negative_tags.clone(),
        offer_bot_id: row.offer_bot_id.clone(),
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        expires_at_ms: row.expires_at_ms,
    })
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| Error::Invalid)
}

fn from_json<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|_| Error::Invalid)
}

fn safe_i64(val: i64) -> Result<SafeU64> {
    SafeU64::new(u64::try_from(val).map_err(|_| Error::Invalid)?).map_err(|_| Error::Invalid)
}

fn map_session_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<HiringSessionRow>> {
    Ok(parse_session_row(r))
}

fn parse_session_row(r: &rusqlite::Row<'_>) -> Result<HiringSessionRow> {
    let s = |i| r.get::<_, String>(i);
    let o = |i| r.get::<_, Option<String>>(i);
    let n = |i| r.get::<_, i64>(i);
    Ok(HiringSessionRow {
        hiring_id: HiringId::new(s(0)?),
        state: from_json(&format!("\"{}\"", s(1)?))?,
        revision: u64::try_from(n(2)?).map_err(|_| Error::Invalid)?,
        role_intent: s(3)?,
        workspace_scope_id: o(4)?.map(WorkspaceScopeId::new),
        target_group_id: o(5)?.map(GroupId::new),
        prestudy_status: from_json(&s(6)?)?,
        prestudy_summary: o(7)?,
        prestudy_capsule: o(8)?,
        current_candidate_id: o(9)?.map(HiringCandidateId::new),
        swap_count: u8::try_from(n(10)?).map_err(|_| Error::Invalid)?,
        negative_tags: from_json(&s(11)?)?,
        offer_bot_id: o(12)?.map(BotId::new),
        offer_command_id: o(13)?,
        offer_response_json: o(14)?,
        created_at_ms: safe_i64(n(15)?)?,
        updated_at_ms: safe_i64(n(16)?)?,
        expires_at_ms: safe_i64(n(17)?)?,
    })
}

fn map_candidate_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<HiringCandidateRow>> {
    Ok(parse_candidate_row(r))
}

fn parse_candidate_row(r: &rusqlite::Row<'_>) -> Result<HiringCandidateRow> {
    Ok(HiringCandidateRow {
        candidate_id: HiringCandidateId::new(r.get::<_, String>(0)?),
        hiring_id: HiringId::new(r.get::<_, String>(1)?),
        ordinal: u8::try_from(r.get::<_, i64>(2)?).map_err(|_| Error::Invalid)?,
        profile: from_json(&r.get::<_, String>(3)?)?,
        interview_turns: from_json(&r.get::<_, String>(4)?)?,
        peer_reviews: from_json(&r.get::<_, String>(5)?)?,
        status: r.get::<_, String>(6)?,
        created_at_ms: safe_i64(r.get::<_, i64>(7)?)?,
    })
}
