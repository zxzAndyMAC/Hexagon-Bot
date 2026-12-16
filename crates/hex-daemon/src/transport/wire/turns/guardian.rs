//! Pre-warmed background AI Guardian grey-zone approval classifier (Wave 3.3B · 2A, U1).
//! Layer 1/2 rules absorb safe reads/tests and high-risk actions (0 LLM calls); only Layer 3
//! grey-zone commands call [`GuardianReviewSession`] (`400ms`, `0` retries, `tools: []`, `0 B`
//! idle RAM). Any timeout, missing route, archived session, or bad JSON fails closed.

use super::*;
use hex_core::{
    GuardianPermissionMode, GuardianTriageDecision, strip_host_home_prefixes, triage_tool_action,
};
use rusqlite::params;
use std::sync::OnceLock;

pub(in crate::transport::wire::turns) const GUARDIAN_TIMEOUT_MS: u64 = 400;
const GUARDIAN_MAX_INPUT_BYTES: usize = 2_048;
const GUARDIAN_MAX_RESPONSE_BYTES: usize = 512;
const GUARDIAN_MAX_RISK_NOTE_BYTES: usize = 512;

static GUARDIAN_RUBRIC: OnceLock<&'static str> = OnceLock::new();

const RUBRIC_TEXT: &str = "Classify one workspace shell command for approval safety. \
No tools. Return ONLY compact JSON (<=512 bytes) with exact keys: \
{\"verdict\":\"allow_low_risk\"|\"escalate_needs_you\"|\"deny_policy\",\
\"read_only_pipeline\":true|false,\"risk_note\":\"single-line <=200 chars\"}. \
Set read_only_pipeline=true ONLY if the command has zero file/network/state writes. \
When uncertain, return escalate_needs_you.";

pub(in crate::transport::wire::turns) fn guardian_rubric() -> &'static str {
    GUARDIAN_RUBRIC.get_or_init(|| RUBRIC_TEXT)
}

/// Creates the immutable `guardian_reviews` audit ledger (preserved across `DeleteSession`).
pub(in crate::transport::wire::turns) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS guardian_reviews (
            review_id TEXT PRIMARY KEY NOT NULL, session_id TEXT NOT NULL,
            turn_id TEXT NOT NULL, tool_call_id TEXT NOT NULL, tool_name TEXT NOT NULL,
            permission_mode TEXT NOT NULL, command_sha256 TEXT NOT NULL, source TEXT NOT NULL,
            verdict TEXT NOT NULL, risk_note TEXT NOT NULL, latency_ms INTEGER NOT NULL,
            parent_cancelled INTEGER NOT NULL DEFAULT 0, created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_guardian_reviews_session
            ON guardian_reviews(session_id, created_at_ms DESC);",
    )?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::transport::wire::turns) struct GuardianAnnotation {
    pub verdict: GuardianVerdictKind,
    pub source: GuardianReviewSource,
    pub risk_note: String,
}

pub(in crate::transport::wire::turns) struct GuardianInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
    pub tool_call_id: &'a str,
    pub mode: GuardianPermissionMode,
    pub tool_name: &'a str,
    pub command_or_target: &'a str,
    pub workspace_bound_ok: bool,
    pub requires_host_receipt: bool,
    pub secret: &'a [u8],
    pub parent_cancel: &'a TurnCancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::transport::wire::turns) struct GuardianRequest {
    pub session_id: SessionId,
    pub tool_name: String,
    pub command_or_target: String,
    pub mode: GuardianPermissionMode,
    pub normalized_summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::transport::wire::turns) struct GuardianOutcome {
    pub annotation: GuardianAnnotation,
    pub allow_without_approval: bool,
    pub deny_hard: bool,
}

pub(in crate::transport::wire::turns) trait GuardianClient:
    Send + Sync
{
    fn classify(
        &self,
        req: &GuardianRequest,
        timeout: Duration,
        parent_cancel: &TurnCancel,
    ) -> Result<String>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuardianReply {
    verdict: GuardianVerdictKind,
    read_only_pipeline: bool,
    risk_note: String,
}

type Classified = (
    GuardianVerdictKind,
    GuardianReviewSource,
    String,
    bool,
    bool,
);

/// Lossless 1:1 mapping from protocol `SessionPermissionMode` to `GuardianPermissionMode`.
pub(in crate::transport::wire::turns) fn to_guardian_mode(
    mode: SessionPermissionMode,
) -> GuardianPermissionMode {
    match mode {
        SessionPermissionMode::ReadOnlyPlan => GuardianPermissionMode::ReadOnlyPlan,
        SessionPermissionMode::ControlledApproval => GuardianPermissionMode::ControlledApproval,
        SessionPermissionMode::WorkspaceAuto => GuardianPermissionMode::WorkspaceAuto,
        SessionPermissionMode::FullAutonomy => GuardianPermissionMode::FullAutonomy,
    }
}

/// Three-layer triage + Layer 3 classification with Codex `PreserveReviewWrites` audit ledger.
pub(in crate::transport::wire::turns) fn review_with_client(
    store: &Store,
    client: &dyn GuardianClient,
    input: &GuardianInput<'_>,
    timeout: Duration,
) -> GuardianOutcome {
    use GuardianReviewSource::DeterministicRule as Det;
    use GuardianVerdictKind as V;
    let started = Instant::now();
    let decision = triage_tool_action(
        input.mode,
        input.tool_name,
        input.command_or_target,
        input.workspace_bound_ok,
        input.requires_host_receipt,
    );
    let (verdict, source, raw_note, allow_without_approval, deny_hard) = match decision {
        GuardianTriageDecision::FastAllow(_, n) => {
            (V::AllowLowRisk, Det, n.to_owned(), true, false)
        }
        GuardianTriageDecision::HardDeny(_, n) => (V::DenyPolicy, Det, n.to_owned(), false, true),
        GuardianTriageDecision::HardEscalate(_, n) => {
            (V::EscalateNeedsYou, Det, n.to_owned(), false, false)
        }
        GuardianTriageDecision::GreyZoneEligible { normalized_summary } => {
            let req = GuardianRequest {
                session_id: input.session_id.clone(),
                tool_name: input.tool_name.to_owned(),
                command_or_target: sanitize_for_guardian(input.command_or_target, input.secret),
                mode: input.mode,
                normalized_summary: sanitize_for_guardian(&normalized_summary, input.secret),
            };
            classify_grey_zone(client, &req, timeout, input.parent_cancel)
        }
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    let annotation = GuardianAnnotation {
        verdict,
        source,
        risk_note: sanitize_risk_note(&raw_note, input.secret),
    };
    // Codex PreserveReviewWrites: independent short tx commits even if parent_cancel is set.
    let _ = persist_review(store, input, &annotation, latency_ms);
    GuardianOutcome {
        annotation,
        allow_without_approval,
        deny_hard,
    }
}

pub(in crate::transport::wire::turns) fn review_live_tool(
    rt: &Runtime,
    input: &GuardianInput<'_>,
) -> GuardianOutcome {
    review_with_client(
        &rt.store,
        &GuardianReviewSession { rt },
        input,
        Duration::from_millis(GUARDIAN_TIMEOUT_MS),
    )
}

pub(in crate::transport::wire::turns) fn record_deterministic(
    store: &Store,
    input: &GuardianInput<'_>,
    verdict: GuardianVerdictKind,
    note: &str,
) -> GuardianAnnotation {
    let annotation = GuardianAnnotation {
        verdict,
        source: GuardianReviewSource::DeterministicRule,
        risk_note: sanitize_risk_note(note, input.secret),
    };
    let _ = persist_review(store, input, &annotation, 0);
    annotation
}

fn classify_grey_zone(
    client: &dyn GuardianClient,
    req: &GuardianRequest,
    timeout: Duration,
    parent_cancel: &TurnCancel,
) -> Classified {
    use GuardianPermissionMode as M;
    use GuardianReviewSource::{FailClosedFallback as Fb, PrewarmedGuardian as Pg};
    use GuardianVerdictKind as V;
    let fb = |m: &str| (V::EscalateNeedsYou, Fb, m.to_owned(), false, false);
    if parent_cancel.is_cancelled() {
        return fb("parent turn cancelled before guardian review");
    }
    let call_start = Instant::now();
    let Ok(raw) = client.classify(req, timeout, parent_cancel) else {
        if parent_cancel.is_cancelled() {
            return fb("parent turn cancelled during guardian review");
        }
        return fb("guardian unavailable or timed out");
    };
    if parent_cancel.is_cancelled() {
        return fb("parent turn cancelled during guardian review");
    }
    if call_start.elapsed() > timeout {
        return fb("guardian exceeded 400ms timeout");
    }
    let Some(parsed) = parse_guardian_reply(&raw) else {
        return fb("guardian reply malformed or oversized");
    };
    match (req.mode, parsed.verdict, parsed.read_only_pipeline) {
        (M::ControlledApproval, V::AllowLowRisk, true) => {
            (V::AllowLowRisk, Pg, parsed.risk_note, true, false)
        }
        (M::ControlledApproval, V::AllowLowRisk, false) => {
            (V::EscalateNeedsYou, Pg, parsed.risk_note, false, false)
        }
        (M::WorkspaceAuto, V::AllowLowRisk, _) => {
            (V::AllowLowRisk, Pg, parsed.risk_note, true, false)
        }
        (_, V::DenyPolicy, _) => (V::DenyPolicy, Pg, parsed.risk_note, false, false),
        _ => (V::EscalateNeedsYou, Pg, parsed.risk_note, false, false),
    }
}

fn sanitize_for_guardian(raw: &str, secret: &[u8]) -> String {
    let redacted = tools::sanitize_for_model(raw, secret);
    strip_host_home_prefixes(&redacted)
}

fn parse_guardian_reply(raw: &str) -> Option<RawGuardianReply> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > GUARDIAN_MAX_RESPONSE_BYTES {
        return None;
    }
    let parsed: RawGuardianReply = serde_json::from_str(trimmed).ok()?;
    (parsed.risk_note.len() <= GUARDIAN_MAX_RISK_NOTE_BYTES).then_some(parsed)
}

fn sanitize_risk_note(raw: &str, secret: &[u8]) -> String {
    let single_line = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let redacted = sanitize_for_guardian(&single_line, secret);
    let clean = if redacted.is_empty() {
        "approval review".to_owned()
    } else {
        redacted
    };
    if clean.len() <= GUARDIAN_MAX_RISK_NOTE_BYTES {
        clean
    } else {
        clean[..clean.floor_char_boundary(GUARDIAN_MAX_RISK_NOTE_BYTES)].to_owned()
    }
}

fn mode_str(mode: GuardianPermissionMode) -> &'static str {
    match mode {
        GuardianPermissionMode::ReadOnlyPlan => "read_only_plan",
        GuardianPermissionMode::ControlledApproval => "controlled_approval",
        GuardianPermissionMode::WorkspaceAuto => "workspace_auto",
        GuardianPermissionMode::FullAutonomy => "full_autonomy",
    }
}

fn persist_review(
    store: &Store,
    input: &GuardianInput<'_>,
    annotation: &GuardianAnnotation,
    latency_ms: u64,
) -> Result<()> {
    let (review_id, sid, tid) = (
        fresh(),
        input.session_id.to_string(),
        input.turn_id.to_string(),
    );
    let (call_id, tname) = (input.tool_call_id.to_owned(), input.tool_name.to_owned());
    let cmd_sha = core::sha256(input.command_or_target.as_bytes()).to_hex();
    let note = annotation.risk_note.clone();
    let src = match annotation.source {
        GuardianReviewSource::DeterministicRule => "deterministic_rule",
        GuardianReviewSource::PrewarmedGuardian => "prewarmed_guardian",
        GuardianReviewSource::FailClosedFallback => "fail_closed_fallback",
    };
    let verd = match annotation.verdict {
        GuardianVerdictKind::AllowLowRisk => "allow_low_risk",
        GuardianVerdictKind::EscalateNeedsYou => "escalate_needs_you",
        GuardianVerdictKind::DenyPolicy => "deny_policy",
    };
    let (mstr, cancelled) = (
        mode_str(input.mode),
        i64::from(input.parent_cancel.is_cancelled()),
    );
    let (created_ms, lat) = (
        now().map_or(0, |n| n.get()) as i64,
        latency_ms.min(i64::MAX as u64) as i64,
    );
    store.db.write(move |db| {
        db.execute(
            "INSERT INTO guardian_reviews(review_id,session_id,turn_id,tool_call_id,tool_name,\
             permission_mode,command_sha256,source,verdict,risk_note,latency_ms,parent_cancelled,\
             created_at_ms) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                review_id, sid, tid, call_id, tname, mstr, cmd_sha, src, verd, note, lat,
                cancelled, created_ms
            ],
        )?;
        Ok(())
    })
}

/// Independent Guardian session bypassing `context/utility.rs::idle()` for live running turns.
pub(in crate::transport::wire::turns) struct GuardianReviewSession<'a> {
    pub rt: &'a Runtime,
}

impl GuardianClient for GuardianReviewSession<'_> {
    fn classify(
        &self,
        req: &GuardianRequest,
        timeout: Duration,
        parent_cancel: &TurnCancel,
    ) -> Result<String> {
        let raw = format!(
            "mode={}\ntool={}\nsummary={}\ncommand={}",
            mode_str(req.mode),
            req.tool_name,
            req.normalized_summary,
            req.command_or_target
        );
        let goal = if raw.len() <= GUARDIAN_MAX_INPUT_BYTES {
            raw
        } else {
            raw[..raw.floor_char_boundary(GUARDIAN_MAX_INPUT_BYTES)].to_owned()
        };
        guardian_http::dispatch_utility_route(
            self.rt,
            &req.session_id,
            guardian_rubric(),
            goal,
            timeout,
            parent_cancel,
        )
    }
}
