//! 用量账本（票 12）：计量、汇总、上限硬闸。
//!
//! - 每次模型实际派发先记 request 身份，结束后记录可得用量及状态。
//!   工具输出字节/4 独立记账，不计入请求数；旧不可分类行保留 legacy。
//! - `.hexagon/prices.json` 的缺失、损坏、不匹配与缺少供应商用量均
//!   标记未知费用；数字成本只是已知部分的本地估算，不把未知说成免费。
//! - 上限：`projects.usage_limit_cents`（分）对 `SUM(cost_millicents)/1000`；
//!   触顶 → 全员休眠 + UsageCapHit/TeamSlept 事件，之后任何 Agent 不被调度
//!   （turn 内核在召模型前先查账）。上限压过自治档位。

use rusqlite::params;
use serde_json::{json, Value};

use crate::db::Db;
use crate::provider::Usage;
use crate::tools::ToolContext;
use crate::trace::EventKind;

/// 单档价格：每 1K token 的毫分（1 分 = 1000 毫分）。
#[derive(Debug, Clone, Copy, Default)]
pub struct Price {
    pub prompt_per_1k_mc: i64,
    pub completion_per_1k_mc: i64,
}

/// 从 `.hexagon/prices.json` 读价格表。格式：
/// `{ "default": {...}, "models": { "<slot>": {...} } }`
pub(crate) fn price_for(repo_root: &std::path::Path, model_slot: &str) -> Option<Price> {
    let path = repo_root.join(".hexagon/prices.json");
    crate::db::validate_generic_file_access(&path).ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let entry = v
        .get("models")
        .and_then(|m| m.get(model_slot))
        .or_else(|| v.get("default"))?; // D13-exempt: explicit price-table default, not a model-slot fallback
    let prompt = entry["prompt_per_1k_mc"].as_i64()?;
    let completion = entry["completion_per_1k_mc"].as_i64()?;
    (prompt >= 0 && completion >= 0).then_some(Price {
        prompt_per_1k_mc: prompt,
        completion_per_1k_mc: completion,
    })
}

fn cost_for(price: Price, usage: &Usage) -> Option<i64> {
    // Reliability 12: malformed supplier counts can overflow even i128 when
    // both products are added. Unknown costs extra reconciliation; wrapped
    // cheap/negative costs can bypass a real budget. Never wrap or panic.
    let prompt = (usage.prompt_tokens as i128).checked_mul(price.prompt_per_1k_mc as i128)?;
    let completion =
        (usage.completion_tokens as i128).checked_mul(price.completion_per_1k_mc as i128)?;
    let cost = prompt.checked_add(completion)? / 1000;
    i64::try_from(cost).ok()
}

// Reliability 13 / D06: false negatives postpone a request; false positives
// can dispatch unbudgeted work. Compare in i128, reject exhausted known spend,
// and never wrap a cents limit or summed reservations into an affordable value.
fn reservation_fits(spent: i64, held: i64, needed: i64, limit_cents: i64) -> bool {
    let limit = i128::from(limit_cents) * 1000;
    i128::from(spent) < limit && i128::from(spent) + i128::from(held) + i128::from(needed) <= limit
}

fn request_lock_path(root: &std::path::Path, id: &str) -> std::path::PathBuf {
    root.join(".hexagon/request-locks")
        .join(format!("{id}.lock"))
}

pub(crate) fn acquire_request_lock(
    root: &std::path::Path,
    id: &str,
) -> std::io::Result<(std::fs::File, bool)> {
    let lock_path = request_lock_path(root, id);
    let lock_dir = lock_path.parent().expect("request lock has a parent");
    if lock_dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
        || lock_path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(std::io::Error::other("request lock path is a symlink"));
    }
    std::fs::create_dir_all(lock_dir)?;
    // I08: old lock paths were opened without writing. Only a newly
    // created inode may receive timing milestones, never a pre-existing
    // lock or an alias supplied by the project.
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true);
    let (lock, fresh) = match opts.create_new(true).open(&lock_path) {
        Ok(lock) => (lock, true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            crate::db::validate_generic_file_access(&lock_path)?;
            (opts.create_new(false).open(&lock_path)?, false)
        }
        Err(e) => return Err(e),
    };
    lock.try_lock()?;
    Ok((lock, fresh))
}

/// A durable preparation receipt is consumed by the same transaction that
/// binds the final input. Only that transaction can make local handoff possible.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Preparation {
    version: String,
    attempt: String,
    authority: Option<String>,
    scope_sha256: String,
}

impl Preparation {
    fn new(db: &Db, id: &str, authority: Option<String>) -> rusqlite::Result<Self> {
        let scope:(i64,String,String,Option<String>,i64,i64,String)=db.conn().query_row(
            "SELECT u.id,u.project_id,u.agent_id,u.stage_run_id,u.origin_root,u.origin_event_id,u.purpose
             FROM usage u JOIN events e ON e.id=u.origin_event_id AND e.project_id=u.project_id AND e.agent_id=u.agent_id
               AND e.stage_run_id IS u.stage_run_id AND e.root_turn_id=u.origin_root
             WHERE u.request_id=?1 AND u.record_kind='request' AND u.origin_kind='request_envelope' AND u.request_state='pending'
               AND json_extract(e.payload,'$.kind')='request_envelope'",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
        let version = "outbound-preparation/v1";
        let scope_sha256 = crate::provider::handoff::sha256(&(version, id, &scope, &authority))
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        Ok(Self {
            version: version.into(),
            attempt: id.into(),
            authority,
            scope_sha256,
        })
    }
    fn verify(db: &Db, id: &str, raw: &str) -> rusqlite::Result<Self> {
        let old: Self = serde_json::from_str(raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let valid = Self::new(db, id, old.authority.clone())?;
        if old.version != valid.version
            || old.attempt != id
            || old.scope_sha256 != valid.scope_sha256
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        Ok(valid)
    }
}
pub(crate) fn verified_preparation(db: &Db, id: &str) -> rusqlite::Result<String> {
    let raw: String = db.conn().query_row(
        "SELECT origin_ref FROM usage WHERE request_id=?1",
        [id],
        |r| r.get(0),
    )?;
    Preparation::verify(db, id, &raw)?;
    Ok(raw)
}
pub(crate) fn mark_request_unknown(
    db: &Db,
    project: &str,
    id: &str,
) -> Result<(), rusqlite::Error> {
    use rusqlite::OptionalExtension;
    // An abandoned host-held lock permits reconciliation. Only an intact,
    // unconsumed preparation receipt positively proves the transfer never started.
    let stage:Option<String>=db.conn().query_row("SELECT origin_ref FROM usage u WHERE project_id=?1 AND request_id=?2
        AND request_state='pending' AND error_code IS NULL AND cost_known=0 AND cost_millicents=0
        AND request_timing IS NULL AND observed_model IS NULL AND prompt_known=0 AND completion_known=0
        AND CASE WHEN json_valid(origin_ref) THEN json_extract(origin_ref,'$.version')='outbound-preparation/v1' ELSE 0 END
        AND NOT EXISTS(SELECT 1 FROM hook_skill_delivery_attempts WHERE usage_row_id=u.id)
        AND NOT EXISTS(SELECT 1 FROM events WHERE project_id=u.project_id AND json_extract(payload,'$.kind')='task_closeout_check'
            AND json_extract(payload,'$.phase') IN ('dispatch','continuation_dispatch') AND json_extract(payload,'$.attempt_id')=u.request_id)",
        params![project,id],|r|r.get(0)).optional()?.flatten();
    if let Some((stage, preparing)) = stage
        .as_ref()
        .and_then(|raw| Preparation::verify(db, id, raw).ok().map(|p| (raw, p)))
    {
        let proof = json!([
            "outbound-not-sent/v1",
            id,
            "preparation_interrupted",
            preparing.authority
        ])
        .to_string();
        db.conn().execute("UPDATE usage SET error_code=?3 WHERE request_id=?1 AND origin_ref=?2 AND request_state='pending' AND error_code IS NULL AND (source IS NULL OR source!='kernel')",params![id,stage,proof])?;
    }
    let proof:Option<String>=db.conn().query_row("SELECT error_code FROM usage WHERE project_id=?1 AND request_id=?2 AND request_state='pending'",params![project,id],|r|r.get(0)).optional()?.flatten();
    if let Some((raw, (version, attempt, reason, authority))) = proof.as_ref().and_then(|p| {
        serde_json::from_str::<(String, String, String, Option<String>)>(p)
            .ok()
            .map(|decoded| (p, decoded))
    }) {
        if version == "outbound-not-sent/v1" && attempt == id {
            if let Some(authority) = authority {
                let root: String = db.conn().query_row(
                    "SELECT dir FROM projects WHERE id=?1",
                    [project],
                    |r| r.get(0),
                )?;
                crate::evaluation::budget::recover_unsent(
                    std::path::Path::new(&root),
                    id,
                    &authority,
                )
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            }
            return finish_unsent(db, id, &reason, raw);
        }
    }
    let witnessed:bool = db.conn().query_row("SELECT EXISTS(SELECT 1 FROM usage WHERE project_id=?1 AND request_id=?2 AND origin_kind='request_envelope' AND CASE WHEN json_valid(origin_ref) THEN json_type(origin_ref,'$.accepted')='text' ELSE 0 END)",params![project,id],|r|r.get(0))?;
    if witnessed && crate::hooks::activation::delivery::has_verified_receipt(db, id) {
        crate::hooks::activation::delivery::reconcile(db, id)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
    }
    let started = std::time::Instant::now();
    let changed = db.conn().execute("UPDATE usage SET request_state='outcome_unknown',reserved_mc=0,cost_known=0 WHERE project_id=?1 AND request_id=?2 AND request_state='pending' AND (source IS NULL OR source!='kernel')",params![project,id])?;
    db.conn().execute("UPDATE image_dispatches SET timing_key=NULL WHERE project_id=?1 AND request_id=?2 AND timing_key IS NOT NULL",params![project,id])?;
    if changed > 0 {
        let (agent, activation): (Option<String>, Option<String>) = db.conn().query_row(
            "SELECT agent_id,stage_run_id FROM usage WHERE project_id=?1 AND request_id=?2",
            params![project, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(project),
            agent.as_deref(),
            activation.as_deref(),
            None,
            "request_recovery",
            // Request identity is not an event/trace ID. Keep its explicit
            // namespace in the reason detail, without any request contents.
            &format!("unsettled_request_cost_unknown:{id}"),
            started,
        );
    }
    Ok(())
}

struct PendingRequest<'a> {
    db: &'a Db,
    project: &'a str,
    id: &'a str,
    _lock: std::fs::File,
    settled: bool,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        // Reliability 13: unwinding after dispatch is not evidence of a free
        // request. Release only the estimate and retain an unknown charge.
        // Successful settlement already changed state, so this CAS is a no-op.
        if self.settled {
            return;
        }
        if crate::request_timing::recover(self.db, self.project, self.id, &self._lock).is_ok() {
            let _ = mark_request_unknown(self.db, self.project, self.id);
        }
    }
}

/// Reconcile stale local reservations without replaying a model request. A
/// live OS lock is stronger evidence than a timeout or a reusable process ID.
pub fn recover_requests(
    db: &Db,
    root: &std::path::Path,
    project: &str,
) -> Result<(), rusqlite::Error> {
    let rows = {
        let mut st = db.conn().prepare("SELECT request_id,reserved_mc FROM usage WHERE project_id=?1 AND record_kind='request' AND request_state='pending' UNION ALL SELECT request_id,0 FROM image_dispatches WHERE project_id=?1 AND timing_key IS NOT NULL")?;
        let rows = st
            .query_map([project], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    for (id, reserved) in rows {
        // IDs are host-generated. Corrupt imported ledger text is never a path.
        if !id
            .strip_prefix("request")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let path = request_lock_path(root, &id);
        if crate::db::validate_generic_file_access(&path).is_err()
            || path.symlink_metadata().is_ok_and(|m| !m.is_file())
        {
            continue;
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            Ok(file) => match file.try_lock() {
                Ok(()) => {
                    crate::request_timing::recover(db, project, &id, &file)?;
                    mark_request_unknown(db, project, &id)?;
                }
                Err(std::fs::TryLockError::WouldBlock) => (),
                Err(std::fs::TryLockError::Error(_)) => (), // Cannot prove abandonment: retain the reservation.
            },
            // Pre-13 pending requests have no reservation/lock to preserve.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && reserved == 0 => {
                mark_request_unknown(db, project, &id)?
            }
            Err(_) => (),
        }
    }
    Ok(())
}

/// I05: a billing actor can differ from the caller (artist, reviewer). The
/// host identifies the originating event or object before dispatch. An absent
/// proof costs a visible gap; an inferred one can bill the wrong activation.
#[derive(Clone, Debug)]
pub(crate) enum RequestOrigin {
    Envelope(i64),
    Action { id: String, caller: String },
    Permission(String),
    Proposal(String),
    Card(String),
}

impl RequestOrigin {
    fn resolve(
        &self,
        db: &Db,
        ctx: &ToolContext,
    ) -> rusqlite::Result<(&'static str, Option<i64>, Option<&str>)> {
        use rusqlite::OptionalExtension;
        let agent = (!ctx.agent_id.is_empty()).then_some(ctx.agent_id.as_str());
        let project = &ctx.project_id;
        let stage = &ctx.stage_run_id;
        match self {
            Self::Envelope(id) => {
                let event = db.conn().query_row("SELECT id FROM events WHERE id=?1 AND project_id=?2 AND agent_id IS ?3 AND stage_run_id IS ?4 AND json_extract(execution_facts,'$.envelope')=1",params![id,project,agent,stage],|r|r.get(0)).optional()?;
                Ok(("request_envelope", event, None))
            }
            Self::Action { id, caller } => {
                // The ledger stays attributed to the artist. Only its host
                // call context knows which business agent invoked this action.
                let event = db.conn().query_row(
                    "SELECT CASE WHEN count(*)=1 THEN min(id) END FROM (
                       SELECT e.id FROM events e JOIN tool_actions a ON a.project_id=e.project_id AND a.id=e.action_id
                       WHERE e.project_id=?1 AND e.action_id=?2 AND e.kind='tool_called'
                       AND e.agent_id=?3 AND a.agent_id=?3 AND e.stage_run_id IS ?4 AND a.stage_run_id IS ?4 LIMIT 2)",
                    params![project,id,caller,stage],|r|r.get::<_,Option<i64>>(0))?;
                Ok(("tool_action", event, event.map(|_| id.as_str())))
            }
            Self::Permission(id) => {
                let event = db.conn().query_row(
                    "SELECT CASE WHEN count(*)=1 THEN min(id) END FROM (
                       SELECT id FROM events INDEXED BY permission_question_event WHERE project_id=?1 AND kind='permission_asked'
                       AND agent_id IS ?2 AND stage_run_id IS ?3 AND json_extract(execution_facts,'$.question')=?4 LIMIT 2)",
                    params![project,agent,stage,id],|r|r.get(0))?;
                let verified =
                    crate::cards::question_queued_for_agent(db, project, agent, id)?.is_some();
                Ok(("permission", event, verified.then_some(id.as_str())))
            }
            Self::Proposal(id) => {
                let exists: bool = db.conn().query_row(
                    "SELECT EXISTS(SELECT 1 FROM proposals WHERE id=?1 AND project_id=?2)",
                    params![id, project],
                    |r| r.get(0),
                )?;
                Ok(("proposal", None, exists.then_some(id.as_str())))
            }
            Self::Card(id) => Ok((
                "card",
                None,
                crate::cards::question_queued_for_agent(db, project, agent, id)?
                    .map(|_| id.as_str()),
            )),
        }
    }
}

/// One row per dispatch attempt, before provider IO. Repeated tool-output rows
/// are separate records, never model calls. Unknown prices do not imply zero.
pub fn complete_project_request(
    ctx: &ToolContext,
    provider: &dyn crate::provider::ModelProvider,
    req: &crate::provider::ChatRequest,
    purpose: &str,
) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
    // Reliability 12 / D01: opening intake must not hold the Workbench or
    // control-connection mutex during network IO. Use its own project ledger.
    let db = Db::open(ctx.repo_root.join(".hexagon/state.db"))
        .map_err(|e| crate::provider::ProviderError::Refused(format!("request ledger: {e}")))?;
    // MR-08: bounded transient retry; each send keeps its own ledger row.
    bounded_request(
        &db,
        ctx,
        &req.model_slot,
        purpose,
        provider,
        Some(req),
        || provider.complete(req),
    )
}

/// Owner revocation governs every outgoing request carrying computer pixels,
/// including retries after context compaction. Source metadata is assigned by
/// the host; ordinary file/user image attachments retain their own authority.
pub(crate) fn desktop_request_allowed(db: &Db, request: &crate::provider::ChatRequest) -> bool {
    desktop_request_allowed_with(request, crate::desktop::actions::capture_generation, || {
        crate::desktop::actions::enabled(db).unwrap_or(false)
    })
}

#[cfg(test)]
fn desktop_request_allowed_at(
    request: &crate::provider::ChatRequest,
    current_generation: u64,
    enabled: impl FnOnce() -> bool,
) -> bool {
    desktop_request_allowed_with(request, || current_generation, enabled)
}
fn desktop_request_allowed_with(
    request: &crate::provider::ChatRequest,
    generation: impl FnOnce() -> u64,
    enabled: impl FnOnce() -> bool,
) -> bool {
    let carries_desktop = request.messages.iter().flat_map(|m| &m.content).any(|block| {
        matches!(block, crate::provider::ContentBlock::ToolResult { images, .. } if images.iter().any(|image| image.computer_screenshot))
            || matches!(block, crate::provider::ContentBlock::ComputerImage { data, .. } if !data.is_empty())
    });
    // Ticket07 / 2026-10-01 review P1: false negative costs a fresh observation;
    // false positive transmits revoked screen pixels. Unreadable consent denies.
    if carries_desktop && !enabled() {
        return false;
    }
    let current_generation = generation();
    let stale_selected_image = request
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .any(|block| {
            matches!(block, crate::provider::ContentBlock::ComputerImage { data, generation, .. }
            if !data.is_empty() && *generation != current_generation)
        });
    !stale_selected_image
}

fn cancel_unsent(
    db: &Db,
    id: &str,
    evaluation: &mut Option<crate::evaluation::budget::RequestGuard>,
    reason: &str,
) -> Result<(), crate::provider::ProviderError> {
    let failure =
        |e: String| crate::provider::ProviderError::Refused(format!("request ledger: {e}"));
    let proof = serde_json::to_string(&(
        "outbound-not-sent/v1",
        id,
        reason,
        evaluation.as_ref().map(|g| g.cancellation_id()),
    ))
    .map_err(|e| failure(e.to_string()))?;
    let intent = db.conn().execute(
        "UPDATE usage SET error_code=?2 WHERE request_id=?1 AND record_kind='request' AND request_state='pending'
         AND (error_code IS NULL OR error_code=?2)
         AND NOT (origin_kind IS 'request_envelope' AND CASE WHEN json_valid(origin_ref) THEN json_type(origin_ref,'$.accepted') IS 'text' ELSE 0 END)
         AND (source IS NULL OR source!='kernel')",
        params![id,proof]).map_err(|e|failure(e.to_string()))?;
    if intent != 1 {
        if !settled_unsent(db, id, reason).map_err(|e| failure(e.to_string()))? {
            return Err(failure("unsent intent conflict".into()));
        }
        if let Some(guard) = evaluation {
            guard
                .cancel_before_send()
                .map_err(|e| failure(e.to_string()))?;
        }
        return Ok(());
    }
    if let Some(guard) = evaluation {
        guard
            .cancel_before_send()
            .map_err(|e| failure(e.to_string()))?;
    }
    finish_unsent(db, id, reason, &proof).map_err(|e| failure(e.to_string()))
}

fn settled_unsent(db: &Db, id: &str, reason: &str) -> rusqlite::Result<bool> {
    db.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM usage WHERE request_id=?1 AND record_kind='request' AND
           request_state='not_sent' AND error_code=?2 AND reserved_mc=0 AND cost_known=1 AND
           cost_millicents=0 AND prompt_known=1 AND completion_known=1)",
        params![id, reason],
        |r| r.get(0),
    )
}

fn finish_unsent(db: &Db, id: &str, reason: &str, proof: &str) -> rusqlite::Result<()> {
    if db.conn().execute("UPDATE usage SET request_state='not_sent',reserved_mc=0,cost_known=1,prompt_known=1,completion_known=1,error_code=?2 WHERE request_id=?1 AND request_state='pending' AND error_code=?3 AND (source IS NULL OR source!='kernel')",params![id,reason,proof])?!=1 && !settled_unsent(db,id,reason)? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(())
}

fn authorize_desktop_dispatch(
    db: &Db,
    ctx: &ToolContext,
    id: &str,
    chat: Option<&crate::provider::ChatRequest>,
    evaluation: &mut Option<crate::evaluation::budget::RequestGuard>,
    started: std::time::Instant,
) -> Result<(), crate::provider::ProviderError> {
    if chat.is_none_or(|request| desktop_request_allowed(db, request)) {
        return Ok(());
    }
    cancel_unsent(db, id, evaluation, "desktop_screenshot_consent_revoked")?;
    crate::diag::note(
        crate::diag::CLASS_REJECT,
        true,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        Some(id),
        "model_request",
        "desktop_screenshot_consent_revoked",
        started,
    );
    Err(crate::provider::ProviderError::Interrupted)
}

pub fn request(
    db: &Db,
    ctx: &ToolContext,
    model_slot: &str,
    purpose: &str,
    provider: &dyn crate::provider::ModelProvider,
    chat: Option<&crate::provider::ChatRequest>,
    send: impl FnOnce() -> Result<crate::provider::ChatResponse, crate::provider::ProviderError>,
) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
    request_with_id(db, ctx, model_slot, purpose, provider, chat, None, |_| {
        crate::request_timing::provider_call(provider, false);
        send()
    })
}

pub(crate) fn bounded_request(
    db: &Db,
    ctx: &ToolContext,
    model_slot: &str,
    purpose: &str,
    provider: &dyn crate::provider::ModelProvider,
    chat: Option<&crate::provider::ChatRequest>,
    mut send: impl FnMut() -> Result<crate::provider::ChatResponse, crate::provider::ProviderError>,
) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
    crate::model_failure::bounded_attempt(db, ctx, |previous, attempt| {
        request_with_id(
            db,
            ctx,
            model_slot,
            purpose,
            provider,
            chat,
            previous,
            |id| {
                *attempt = Some(id.to_owned());
                crate::request_timing::provider_call(provider, false);
                send()
            },
        )
    })
}

// R04: budget the protocol projection when search evidence is present. The
// private checkpoint may retain long excerpts and results withheld from this host.
fn reservation_input(
    req: &crate::provider::ChatRequest,
    provider: &dyn crate::provider::ModelProvider,
    output: u64,
) -> serde_json::Result<String> {
    use crate::provider::{anthropic_shape, citations, openai_shape, ProviderKind};
    if req
        .messages
        .iter()
        .any(|message| citations::has_replay(&message.content))
    {
        if let Some(id) = provider.route_identity() {
            match id.protocol {
                ProviderKind::Anthropic => {
                    return serde_json::to_string(&anthropic_shape::to_request_at(
                        req,
                        &id.model,
                        output,
                        &provider.server_tools_for_request(req),
                        Some(&id),
                    ))
                }
                ProviderKind::OpenAi => {
                    return serde_json::to_string(&openai_shape::to_request(req))
                }
                ProviderKind::Jev => {}
            }
        }
    }
    serde_json::to_string(&(&req.messages, &req.tools))
}

// MR-01: bind transport failures to this actual send, never the most recent
// shared ledger row, which may belong to another concurrent agent.
#[allow(clippy::too_many_arguments)]
pub(crate) fn request_with_id(
    db: &Db,
    ctx: &ToolContext,
    model_slot: &str,
    purpose: &str,
    provider: &dyn crate::provider::ModelProvider,
    chat: Option<&crate::provider::ChatRequest>,
    previous: Option<&str>,
    send: impl FnOnce(&str) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError>,
) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
    request_with_admission(
        db,
        ctx,
        model_slot,
        purpose,
        provider,
        chat,
        previous,
        None::<fn(&str) -> Result<(), crate::provider::ProviderError>>,
        &std::cell::Cell::new(Handoff::Ordinary),
        send,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handoff {
    Ordinary,
    Preparing(&'static str),
    Unknown,
    Accepted,
}

pub(crate) struct NonblockingWriter<'a> {
    db: &'a Db,
    previous: u32,
}
impl<'a> NonblockingWriter<'a> {
    pub(crate) fn new(db: &'a Db) -> Result<Self, crate::provider::ProviderError> {
        let unavailable = |_| {
            crate::provider::ProviderError::Refused(
                "receiver database authority unavailable".into(),
            )
        };
        let previous = db
            .conn()
            .pragma_query_value(None, "busy_timeout", |r| r.get(0))
            .map_err(unavailable)?;
        db.conn()
            .busy_timeout(std::time::Duration::ZERO)
            .map_err(unavailable)?;
        Ok(Self { db, previous })
    }
}
impl Drop for NonblockingWriter<'_> {
    fn drop(&mut self) {
        let _ = self
            .db
            .conn()
            .busy_timeout(std::time::Duration::from_millis(self.previous.into()));
    }
}

pub(crate) fn commit_prepared(
    db: &Db,
    bind: impl FnOnce() -> Result<(), crate::provider::ProviderError>,
) -> Result<(), crate::provider::ProviderError> {
    let err = |e: rusqlite::Error| {
        crate::provider::ProviderError::Refused(format!("request admission: {e}"))
    };
    let tx =
        rusqlite::Transaction::new_unchecked(db.conn(), rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
    bind()?;
    tx.commit().map_err(err)
}

/// The optional turn-specific guard runs after all blocking host preparation,
/// at the same transport boundary as the final desktop consent check.
#[allow(clippy::too_many_arguments)]
pub(crate) fn request_with_admission(
    db: &Db,
    ctx: &ToolContext,
    model_slot: &str,
    purpose: &str,
    provider: &dyn crate::provider::ModelProvider,
    chat: Option<&crate::provider::ChatRequest>,
    previous: Option<&str>,
    admit: Option<impl FnOnce(&str) -> Result<(), crate::provider::ProviderError>>,
    handoff: &std::cell::Cell<Handoff>,
    send: impl FnOnce(&str) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError>,
) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
    use crate::provider::ProviderError;
    let started = std::time::Instant::now();
    let _evaluation_work = crate::evaluation::control::work_lease(&ctx.repo_root)
        .map_err(|_| ProviderError::Interrupted)?;
    let ledger_error = |e: String| ProviderError::Refused(format!("request ledger: {e}"));
    recover_requests(db, &ctx.repo_root, &ctx.project_id)
        .map_err(|e| ledger_error(e.to_string()))?;
    let price = price_for(&ctx.repo_root, model_slot);
    let mut reserved_mc = 0;
    let mut estimated_prompt = None;
    let mut output_limit = None;
    if let (Some(price), Some(req), Some(output)) = (price, chat, provider.output_token_limit()) {
        let input =
            reservation_input(req, provider, output).map_err(|e| ledger_error(e.to_string()))?;
        let estimate = crate::provider::Usage {
            prompt_tokens: tiktoken_rs::cl100k_base_singleton()
                .encode_ordinary(&input)
                .len() as u64,
            completion_tokens: output,
            prompt_reported: true,
            completion_reported: true,
            ..Default::default()
        };
        reserved_mc = cost_for(price, &estimate).unwrap_or(i64::MAX);
        estimated_prompt = Some(estimate.prompt_tokens.min(i64::MAX as u64) as i64);
        output_limit = Some(output.min(i64::MAX as u64) as i64);
    }
    crate::diag::note(
        crate::diag::CLASS_JUDGE,
        false,
        Some(&ctx.project_id),
        Some(&ctx.agent_id),
        ctx.stage_run_id.as_deref(),
        None,
        "model_request",
        if price.is_some() {
            "price_available"
        } else {
            "price_unknown_continue"
        },
        started,
    );
    let basis = price.map(|p|json!({"model_slot":model_slot,"prompt_per_1k_mc":p.prompt_per_1k_mc,"completion_per_1k_mc":p.completion_per_1k_mc}).to_string());
    // Allocate the ID under its own short lease; no filesystem or tokenizer work holds a writer.
    let id = {
        let tx = rusqlite::Transaction::new_unchecked(
            db.conn(),
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(|e| ledger_error(e.to_string()))?;
        let n = db
            .next_id("model_request")
            .map_err(|e| ledger_error(e.to_string()))?;
        tx.commit().map_err(|e| ledger_error(e.to_string()))?;
        format!("request{n}")
    };
    let (lock, fresh) =
        acquire_request_lock(&ctx.repo_root, &id).map_err(|e| ledger_error(e.to_string()))?;
    let actual_model = provider.billing_model();
    let timing_key = crate::request_timing::key();
    let tx =
        rusqlite::Transaction::new_unchecked(db.conn(), rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| ledger_error(e.to_string()))?;
    if enforce_cap(db, &ctx.project_id).map_err(|e| ledger_error(e.to_string()))? {
        crate::diag::note(
            crate::diag::CLASS_REJECT,
            true,
            Some(&ctx.project_id),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
            None,
            "model_request",
            "known_budget_exhausted",
            started,
        );
        tx.commit().map_err(|e| ledger_error(e.to_string()))?;
        return Err(ProviderError::BudgetUnavailable);
    }
    if estimated_prompt.is_some() {
        let limit: Option<i64> = db
            .conn()
            .query_row(
                "SELECT usage_limit_cents FROM projects WHERE id=?1",
                [&ctx.project_id],
                |r| r.get(0),
            )
            .map_err(|e| ledger_error(e.to_string()))?;
        if let Some(limit) = limit {
            let spent = spent_mc(db, &ctx.project_id).map_err(|e| ledger_error(e.to_string()))?;
            let in_flight: i64 = db.conn().query_row("SELECT COALESCE(SUM(reserved_mc),0) FROM usage WHERE project_id=?1 AND request_state='pending' AND (source IS NULL OR source!='kernel')", [&ctx.project_id], |r| r.get(0)).map_err(|e| ledger_error(e.to_string()))?;
            // R2-MIXED-CAP（spec v1.8 §4.1 第二侵入面，additive）：项目内
            // flip-flop 混跑时 kernel 侧消费必须进本 admission 的 union
            // ——同一项目账本同一 cap，legacy 对 kernel 失明=超收方向真
            // 钱洞。爆炸半径有界：pre-epoch 项目 kernel 投影表全空
            // （SUM=0）行为与 main 逐位相同；post-epoch kernel settled/
            // reserved 行全额计入（幽灵预占照常计入是 §4.2.5 有意保守
            // 方向——假拒绝驱动 owner reconcile，放松计入是超收方向）。
            // kernel 行全在 epoch 后天然无水线问题；exporter 翻译行只进
            // legacy 展示面永不进会计 union（防双计纪律——落地时翻译行
            // 带来源标记，本查询读的是 kernel_usage_entries 源表不受影响）。
            // 注意只进 admission 不进 spent_mc：展示面连续性是 exporter
            // 职责，spent_mc 若 union 会在 exporter 落地后双计。
            let kernel_spent: i64 = db.conn().query_row("SELECT COALESCE(SUM(cost_millicents),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='settled'", [&ctx.project_id], |r| r.get(0)).map_err(|e| ledger_error(e.to_string()))?;
            let kernel_in_flight: i64 = db.conn().query_row("SELECT COALESCE(SUM(reserved_mc),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='reserved'", [&ctx.project_id], |r| r.get(0)).map_err(|e| ledger_error(e.to_string()))?;
            if !reservation_fits(
                spent + kernel_spent,
                in_flight + kernel_in_flight,
                reserved_mc,
                limit,
            ) {
                crate::diag::note(
                    crate::diag::CLASS_REJECT,
                    true,
                    Some(&ctx.project_id),
                    Some(&ctx.agent_id),
                    ctx.stage_run_id.as_deref(),
                    None,
                    "request_budget",
                    "insufficient_estimated_balance",
                    started,
                );
                return Err(ProviderError::BudgetUnavailable);
            }
        }
    }
    // Test3/21: a project-level request (a delegated decision on a card no
    // role owns) books NULL, not "", which the agents foreign key rejects.
    let (origin_kind, origin_event, origin_ref) = ctx
        .request_origin
        .as_ref()
        .map(|origin| origin.resolve(db, ctx))
        .transpose()
        .map_err(|e| ledger_error(e.to_string()))?
        .unwrap_or(("project", None, None));
    db.conn().execute(
        "INSERT INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,tool_output_tokens,cost_millicents,
          stage_run_id,record_kind,request_id,purpose,request_state,price_basis,cost_known,actual_model,
          reserved_mc,estimated_prompt_tokens,output_limit,origin_kind,origin_event_id,origin_ref,origin_root,timing_key)
         VALUES (?1,?2,?3,0,0,0,0,?4,'request',?5,?6,'pending',?7,0,?8,?9,?10,?11,?12,?13,?14,
                 (SELECT root_turn_id FROM events WHERE project_id=?1 AND id=?13),?15)",
        params![ctx.project_id,(!ctx.agent_id.is_empty()).then_some(&ctx.agent_id),model_slot,ctx.stage_run_id,
            id,purpose,basis,actual_model,reserved_mc,estimated_prompt,output_limit,origin_kind,origin_event,origin_ref,timing_key]
    ).map_err(|e|ledger_error(e.to_string()))?;
    if let Some(previous) = previous {
        // I08 review: bind the candidate in the reservation transaction. The reader
        // exposes it only when that exact candidate has a dispatch witness.
        tx.execute(
            "UPDATE request_waits SET next_candidate=?1 WHERE project_id=?2 AND after_request=?3",
            params![id, ctx.project_id, previous],
        )
        .map_err(|e| ledger_error(e.to_string()))?;
    }
    tx.commit().map_err(|e| ledger_error(e.to_string()))?;
    let journal = fresh.then(|| lock.try_clone().ok()).flatten();
    let mut pending = PendingRequest {
        settled: false,
        db,
        project: &ctx.project_id,
        id: &id,
        _lock: lock,
    };
    // Evaluation D08: commit the local attempt before admission, but do not
    // dispatch until the shared authority has reserved this actual request.
    let mut evaluation = match crate::evaluation::budget::admit(ctx, provider, &id, purpose, chat) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = crate::evaluation::control::budget_refused(&ctx.repo_root);
            crate::diag::note(
                crate::diag::CLASS_REJECT,
                true,
                Some(&ctx.project_id),
                Some(&ctx.agent_id),
                ctx.stage_run_id.as_deref(),
                None,
                "evaluation_budget_admission",
                &format!("admission_refused:{id}"),
                started,
            );
            db.conn().execute("UPDATE usage SET request_state='not_sent',reserved_mc=0,cost_known=1,prompt_known=1,completion_known=1,error_code='budget_unavailable' WHERE request_id=?1 AND request_state='pending' AND (source IS NULL OR source!='kernel')", [&id]).map_err(|e| ledger_error(e.to_string()))?;
            return Err(ledger_error(error.to_string()));
        }
    };
    if matches!(handoff.get(), Handoff::Preparing(_)) {
        let preparing = Preparation::new(
            db,
            &id,
            evaluation.as_ref().map(|g| g.cancellation_id().into()),
        );
        let persisted = preparing.and_then(|stage| {
            let marker =
                serde_json::to_string(&stage).map_err(|_| rusqlite::Error::InvalidQuery)?;
            db.conn().execute(
                "UPDATE usage SET origin_ref=?2 WHERE request_id=?1 AND request_state='pending'
                AND origin_ref IS NULL AND error_code IS NULL AND (source IS NULL OR source!='kernel')",
                params![id, marker],
            )
        });
        if !matches!(persisted, Ok(1)) {
            cancel_unsent(db, &id, &mut evaluation, "outbound_preparation_unavailable")?;
            pending.settled = true;
            return Err(ledger_error(
                "could not establish the preparation receipt".into(),
            ));
        }
    }
    let _charge = crate::evaluation::budget::attempt_scope(
        if matches!(handoff.get(), Handoff::Preparing(_)) {
            evaluation.as_ref().map(|g| g.cancellation_id().to_owned())
        } else {
            None
        },
    );
    // D09: the ledger writer can wait behind another connection. Recheck
    // after that wait, before marking this request dispatched.
    if crate::evaluation::control::checkpoint(&ctx.repo_root).is_err() {
        cancel_unsent(db, &id, &mut evaluation, "interrupted")?;
        return Err(ProviderError::Interrupted);
    }
    // Ticket07 review P1: consent may have changed while either ledger/admission
    // waited. Check before dispatch bookkeeping and again after its final wait.
    authorize_desktop_dispatch(db, ctx, &id, chat, &mut evaluation, started)?;
    if let Some(guard) = &mut evaluation {
        if let Err(error) = guard.dispatch() {
            cancel_unsent(db, &id, &mut evaluation, "budget_unavailable")?;
            return Err(ledger_error(error.to_string()));
        }
    }
    #[cfg(test)]
    crate::evaluation::recovery::crash_at(crate::evaluation::recovery::CrashPoint::Reserved);
    let _watch = match crate::evaluation::control::watch(
        &ctx.repo_root,
        ctx.sessions.clone(),
        ctx.tasks.clone(),
    ) {
        Ok(watch) => watch,
        Err(error) => {
            cancel_unsent(db, &id, &mut evaluation, "interrupted")?;
            return Err(ledger_error(error.to_string()));
        }
    };
    let capture = crate::request_timing::Capture::new(db, timing_key, journal);
    if let Some(bind) = admit {
        if let Err(error) = commit_prepared(db, || bind(&id)) {
            cancel_unsent(db, &id, &mut evaluation, "interrupted")?;
            pending.settled = true;
            return Err(error);
        }
    }
    authorize_desktop_dispatch(db, ctx, &id, chat, &mut evaluation, started)?;
    let result = send(&id);
    if let Handoff::Preparing(reason) = handoff.get() {
        let error = result
            .err()
            .unwrap_or_else(|| ledger_error("adapter returned without handoff".into()));
        // R11 gate (rev6): error_code names WHY no handoff happened. The
        // preimage contract keeps the phase reason for non-credential cancels
        // ('outbound_unverified_adapter', 'desktop_screenshot_consent_revoked');
        // only credential errors carry their own failure code for retry cards.
        // Revision2's unconditional failure_code regressed this ledger contract.
        let code = match error.cause() {
            ProviderError::MissingCredential(_) | ProviderError::CredentialStore(_) => {
                crate::model_failure::failure_code(&error)
            }
            _ => reason,
        };
        cancel_unsent(db, &id, &mut evaluation, code)?;
        pending.settled = true;
        return Err(error);
    }
    if handoff.get() == Handoff::Unknown {
        // A connection loss or redirect after release of an immutable request does
        // not prove either delivery or zero cost. No model output is admitted.
        crate::experience::audit::delivered(db, ctx, &id, capture.take_loads());
        mark_request_unknown(db, &ctx.project_id, &id).map_err(|e| ledger_error(e.to_string()))?;
        return Err(ProviderError::Refused("outbound_handoff_unknown".into()));
    }
    let state = match &result {
        Ok(_) => "succeeded",
        Err(error) if matches!(error.cause(), ProviderError::Interrupted) => "interrupted",
        Err(error)
            if handoff.get() != Handoff::Accepted
                && matches!(
                    error.cause(),
                    ProviderError::MissingCredential(_) | ProviderError::CredentialStore(_)
                ) =>
        {
            "not_sent"
        }
        Err(_) => "failed",
    };
    let timing = (state != "not_sent").then(|| capture.finish(state));
    let timing = timing.flatten();
    crate::experience::audit::delivered(db, ctx, &id, capture.take_loads());
    #[cfg(test)]
    crate::evaluation::recovery::crash_at(crate::evaluation::recovery::CrashPoint::Returned);
    let usage = match &result {
        Ok(response) => Some(&response.usage),
        Err(error) => error.usage(),
    };
    let cost = usage
        .filter(|u| u.prompt_reported || u.completion_reported)
        .and_then(|u| price.and_then(|p| cost_for(p, u)));
    // Native service tools can be billed separately even when their usage
    // counters are missing. Preserve the priced portion, flag the remainder.
    let extra_unpriced = usage.is_some_and(|u| u.unpriced) || result.as_ref().is_ok_and(|r| r.content.iter().any(|b| matches!(b,
        crate::provider::ContentBlock::Opaque { raw, .. } if matches!(raw["type"].as_str(), Some("server_tool_use" | "web_search_tool_result"))
    )));
    let unpriced =
        extra_unpriced || usage.is_some_and(|u| !u.prompt_reported || !u.completion_reported);
    db.conn().execute("UPDATE usage SET reserved_mc=0,prompt_tokens=?1,completion_tokens=?2,cost_millicents=?3,cost_known=?4,request_state=?5,prompt_known=?7,completion_known=?8,observed_model=?9,error_code=?10,http_status=?11,request_timing=?12 WHERE request_id=?6 AND request_state='pending' AND (source IS NULL OR source!='kernel')",params![usage.map(|u|u.prompt_tokens.min(i64::MAX as u64) as i64).unwrap_or(0),usage.map(|u|u.completion_tokens.min(i64::MAX as u64) as i64).unwrap_or(0),cost.unwrap_or(0),cost.is_some() && !unpriced,state,id,usage.is_some_and(|u|u.prompt_reported),usage.is_some_and(|u|u.completion_reported),usage.filter(|u|!u.model_conflict).and_then(|u|u.observed_model.as_deref()),result.as_ref().err().map(crate::model_failure::failure_code),result.as_ref().err().and_then(|e|e.http_status()),timing.and_then(|t|serde_json::to_string(&t).ok())]).map_err(|e|ledger_error(e.to_string()))?;
    if let Some(guard) = &evaluation {
        guard
            .settle(usage, result.is_ok(), state == "not_sent", extra_unpriced)
            .map_err(|e| ledger_error(e.to_string()))?;
    }
    pending.settled = true;
    if fresh {
        let _ = pending._lock.set_len(0);
    }
    #[cfg(test)]
    crate::evaluation::recovery::crash_at(crate::evaluation::recovery::CrashPoint::Persisted);
    // D09: a tool-only response has no text delta at which streaming could
    // notice stop. Settle actual usage, then refuse the late tool response.
    if crate::evaluation::control::checkpoint(&ctx.repo_root).is_err() {
        return Err(ProviderError::Interrupted);
    }
    result.map_err(|mut error| {
        error.bind_request(&id);
        error.into_cause()
    })
}

/// 记一行账。`tool_output_bytes` 是本轮工具结果合计字节数，按 /4 估 token。
pub fn record(
    db: &Db,
    ctx: &ToolContext,
    model_slot: &str,
    usage: &Usage,
    tool_output_bytes: usize,
) -> Result<(), rusqlite::Error> {
    let cost = price_for(&ctx.repo_root, model_slot).and_then(|p| cost_for(p, usage));
    db.conn().execute(
        "INSERT INTO usage (project_id, agent_id, model, prompt_tokens,
                            completion_tokens, tool_output_tokens, cost_millicents,
                            stage_run_id,record_kind,cost_known)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            ctx.project_id,
            ctx.agent_id,
            model_slot,
            usage.prompt_tokens as i64,
            usage.completion_tokens as i64,
            // 双口径分工（context-window 票 01）：tool_output 账仍按字节/4
            // 粗估——账务近似量级即可；撞限判定走 turn/context.rs 的
            // cl100k 真分词，两侧精度要求不同，勿互相对齐。
            (tool_output_bytes / 4) as i64,
            cost.unwrap_or(0),
            ctx.stage_run_id,
            // Reliability 12: this compatibility API mixes model and tool
            // counters; nonempty tool output cannot prove it is a tool-only row.
            // Only record_tools may assert that; keep actual request count unknown.
            "legacy",
            cost.is_some(),
        ],
    )?;
    Ok(())
}

/// Tool-output metering is deliberately not a request, including empty output.
pub fn record_tools(
    db: &Db,
    ctx: &ToolContext,
    model_slot: &str,
    bytes: usize,
) -> Result<(), rusqlite::Error> {
    db.conn().execute("INSERT INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,tool_output_tokens,cost_millicents,stage_run_id,record_kind,cost_known) VALUES (?1,?2,?3,0,0,?4,0,?5,'tool',1)",params![ctx.project_id,ctx.agent_id,model_slot,(bytes/4).min(i64::MAX as usize) as i64,ctx.stage_run_id])?;
    Ok(())
}

/// DeepSeek local search has no local price basis, but a dispatched call still
/// needs a durable public fact: a definitive refusal is known non-chargeable,
/// while a lost response remains cost-unknown. Keep this as a tool row so it
/// cannot inflate model request counts or token totals.
pub fn record_search_outcome(
    db: &Db,
    ctx: &ToolContext,
    unknown_cost: bool,
) -> Result<(), rusqlite::Error> {
    record_search_outcome_for_action(db, ctx, None, unknown_cost)
}

/// Persist a search fee fact under the durable tool-action identity. Recovery
/// can insert the single unknown row after a rolled-back finish, while exact
/// reopen/replay remains an INSERT OR IGNORE no-op.
pub fn record_search_outcome_for_action(
    db: &Db,
    ctx: &ToolContext,
    action_id: Option<&str>,
    unknown_cost: bool,
) -> Result<(), rusqlite::Error> {
    db.conn().execute(
        "INSERT OR IGNORE INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,tool_output_tokens,cost_millicents,stage_run_id,record_kind,request_id,purpose,request_state,cost_known) VALUES (?1,?2,?3,0,0,0,0,?4,'tool',?5,'web_search',?6,?7)",
        params![
            ctx.project_id,
            ctx.agent_id,
            Option::<String>::None,
            ctx.stage_run_id,
            action_id,
            if unknown_cost { "outcome_unknown" } else { "failed" },
            !unknown_cost,
        ],
    )?;
    Ok(())
}

/// Persist a completed DeepSeek search without inventing a model bill. Empty
/// results are definitively zero-cost; non-empty results have no local price
/// basis and therefore remain visibly unknown. All three dispatch entrypoints
/// call this same owner so approved resumes cannot silently use a different
/// accounting rule.
pub fn record_search_success(
    db: &Db,
    ctx: &ToolContext,
    has_results: bool,
) -> Result<(), rusqlite::Error> {
    record_search_success_for_action(db, ctx, None, has_results)
}

pub fn record_search_success_for_action(
    db: &Db,
    ctx: &ToolContext,
    action_id: Option<&str>,
    has_results: bool,
) -> Result<(), rusqlite::Error> {
    db.conn().execute(
        "INSERT OR IGNORE INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,tool_output_tokens,cost_millicents,stage_run_id,record_kind,request_id,purpose,request_state,cost_known) VALUES (?1,?2,?3,0,0,0,0,?4,'tool',?5,'web_search','succeeded',?6)",
        params![
            ctx.project_id,
            ctx.agent_id,
            Option::<String>::None,
            ctx.stage_run_id,
            action_id,
            !has_results,
        ],
    )?;
    Ok(())
}

/// 画师出图的账（owner-followups-1015 票 20，规格用户故事 72「用量记在画师名下」）。
/// 画师不是 agents 表成员（票 19：团队读面结构上看不到它），`usage.agent_id` 外键指 agents，
/// 所以行上 agent_id 为 NULL、`purpose` 标 [`ARTIST_PURPOSE`]；汇总读面把它归到
/// [`ARTIST_ACTOR`] 名下（[`ACTOR_SQL`]）。被否决：给画师插一行隐藏 agents——每个团队读面
/// 都得记得滤掉它，漏一处画师就出现在花名册里。
pub const ARTIST_PURPOSE: &str = "artist_image";
/// 汇总读面上画师的归属键（= 画师代码名 `artist::ARTIST_CODE`）。
pub const ARTIST_ACTOR: &str = "artist";
/// 汇总读面的归属列：Agent 行照旧，画师出图行与写提示词行（票 28，
/// `artist_prompt::PROMPT_PURPOSE`，主对话槽）归 `artist`。
const ACTOR_SQL: &str = "COALESCE(u.agent_id, CASE WHEN u.purpose IN ('artist_image','artist_prompt') THEN 'artist' END)";

/// A generated image has a dispatch identity before its first IO. Its usage
/// remains booked only on return (I05/I08). Restarting never turns the intent
/// or the time of discovery into a fake generate duration.
pub(crate) struct ImageDispatch {
    pub id: String,
    pub capture: crate::request_timing::Capture,
    pub lock: std::fs::File,
    pub fresh: bool,
}
pub(crate) fn begin_image(
    db: &Db,
    root: &std::path::Path,
    project: &str,
    event: i64,
    proposal: &str,
    model: &str,
) -> Result<Option<ImageDispatch>, crate::artist_proposal::ArtistError> {
    let tx =
        rusqlite::Transaction::new_unchecked(db.conn(), rusqlite::TransactionBehavior::Immediate)?;
    if enforce_cap(db, project)? {
        // I08: budget refusal includes durable team sleep and cap events.
        tx.commit()?;
        return Ok(None);
    }
    let id = format!("request{}", db.next_id("model_request")?);
    let (lock, fresh) = acquire_request_lock(root, &id)?;
    let key = crate::request_timing::key();
    tx.execute("INSERT INTO image_dispatches(project_id,event,request_id,timing_key,proposal,model) VALUES(?1,?2,?3,?4,?5,?6)",params![project,event,id,key,proposal,model])?;
    tx.commit()?;
    let capture = crate::request_timing::Capture::new(
        db,
        key,
        fresh.then(|| lock.try_clone().ok()).flatten(),
    );
    Ok(Some(ImageDispatch {
        id,
        capture,
        lock,
        fresh,
    }))
}

/// 记一次出图请求。价格按 `image` 槽查 `.hexagon/prices.json`；供应商不报 token
/// （dall-e 系）或没定价 → 未知费用，不当免费（Reliability 12 同口径）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_artist_image(
    db: &Db,
    repo_root: &std::path::Path,
    project_id: &str,
    stage_run_id: Option<&str>,
    actual_model: &str,
    event: i64,
    proposal: &str,
    id: &str,
    timing: Option<crate::request_timing::RequestTiming>,
    result: &Result<crate::image_gen::Generated, crate::image_gen::ImageFailure>,
) -> Result<(), rusqlite::Error> {
    let slot = crate::provider_config::IMAGE_SLOT;
    let tokens = result.as_ref().ok().and_then(|g| g.usage);
    let price = price_for(repo_root, slot);
    let usage = tokens.map(|(p, c)| Usage {
        prompt_tokens: p,
        completion_tokens: c,
        prompt_reported: true,
        completion_reported: true,
        ..Default::default()
    });
    let cost = usage
        .as_ref()
        .and_then(|u| price.and_then(|p| cost_for(p, u)));
    let tx = db.conn().unchecked_transaction()?;
    tx.execute(
        "INSERT INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,tool_output_tokens,
            cost_millicents,stage_run_id,record_kind,request_id,purpose,request_state,cost_known,
            actual_model,prompt_known,completion_known,origin_event_id,origin_kind,origin_ref,observed_model,error_code,http_status,price_basis,request_timing)
         VALUES (?1,NULL,?2,?3,?4,0,?5,?6,'request',?7,?8,?9,?10,?11,?12,?12,?13,'artist_image_request',?14,?15,?16,?17,?18,?19)",
        params![
            project_id,
            slot,
            tokens.map_or(0, |t| t.0.min(i64::MAX as u64) as i64),
            tokens.map_or(0, |t| t.1.min(i64::MAX as u64) as i64),
            cost.unwrap_or(0),
            stage_run_id,
            id,
            ARTIST_PURPOSE,
            if result.is_ok() { "succeeded" } else { "failed" },
            cost.is_some(),
            actual_model,
            tokens.is_some(), event, proposal, result.as_ref().ok().and_then(|g|g.observed_model.as_deref()),
            result.as_ref().err().map(|e|e.code), result.as_ref().err().and_then(|e|e.status),
            price.map(|p| json!({"model_slot":slot,"prompt_per_1k_mc":p.prompt_per_1k_mc,"completion_per_1k_mc":p.completion_per_1k_mc}).to_string()),
            timing.and_then(|t| serde_json::to_string(&t).ok()),
        ],
    )?;
    tx.execute(
        "DELETE FROM image_dispatches WHERE project_id=?1 AND event=?2 AND request_id=?3",
        params![project_id, event, id],
    )?;
    tx.commit()
}

/// 项目已花费（毫分）——纯 legacy 真相：exporter 翻译行（source=
/// 'kernel'）结构性排除（spec §4.1 防双计纪律：翻译行只服务 UI 展示
/// 连续，永远不进会计 union——它们的会计真身在 kernel_usage_entries）。
/// 0097 前时代的库无 source 列值=NULL 自然纳入，pre-epoch 行为逐位不变。
pub fn spent_mc(db: &Db, project_id: &str) -> Result<i64, rusqlite::Error> {
    db.conn().query_row(
        "SELECT COALESCE(SUM(cost_millicents),0) FROM usage WHERE project_id=?1 AND (source IS NULL OR source!='kernel')",
        [project_id],
        |r| r.get(0),
    )
}

/// 会计 union 消费（spec §4.1 统一账本）：legacy 非翻译行+kernel 投影
/// settled——enforce_cap/admission 等需要项目全局账本真理的判定面用
/// 本函数，不得自行拼装（拼装发散=INV-MINE 副本族温床）。kernel 行全
/// 在 epoch 后无水线问题；pre-epoch 空表 SUM=0 逐位不变。
pub fn union_spent_mc(db: &Db, project_id: &str) -> Result<i64, rusqlite::Error> {
    let legacy = spent_mc(db, project_id)?;
    let kernel: i64 = db.conn().query_row(
        "SELECT COALESCE(SUM(cost_millicents),0) FROM kernel_usage_entries WHERE project_id=?1 AND state='settled'",
        [project_id],
        |r| r.get(0),
    )?;
    Ok(legacy + kernel)
}

/// 上限硬闸：触顶则全员休眠 + 落事件，返回 true。未设上限或未到顶返回 false。
/// 幂等：已全部休眠时不再重复落 TeamSlept（UsageCapHit 只在由未到顶转为触顶时落一次）。
pub fn enforce_cap(db: &Db, project_id: &str) -> Result<bool, crate::trace::TraceError> {
    let limit: Option<i64> = db.conn().query_row(
        "SELECT usage_limit_cents FROM projects WHERE id=?1",
        [project_id],
        |r| r.get(0),
    )?;
    let Some(limit_cents) = limit else {
        return Ok(false);
    };
    // R2 统一账本（spec §4.1）：触顶判定必须见 kernel 侧消费——混跑
    // 项目 cap 是同一项目账本，legacy-only 视图=超收方向洞（v1.8 同族）。
    if i128::from(union_spent_mc(db, project_id)?) < i128::from(limit_cents) * 1000 {
        return Ok(false);
    }
    let active: i64 = db.conn().query_row(
        "SELECT COUNT(*) FROM agents WHERE project_id=?1 AND status != 'sleeping'",
        [project_id],
        |r| r.get(0),
    )?;
    if active == 0 {
        return Ok(true); // 已触顶且已休眠：仍是闸，但事件不重复
    }
    crate::orchestra::write_team_sleeping(db, project_id)?;
    log::warn!("usage cap hit: project={project_id} limit={limit_cents}¢ — team slept");
    db.append_event(
        project_id,
        EventKind::UsageCapHit,
        json!({ "limit_cents": limit_cents, "spent_mc": spent_mc(db, project_id)?,
                "code": crate::trace::FailureCode::BudgetExceeded.as_str() }),
        None,
        None,
    )?;
    db.append_event(
        project_id,
        EventKind::TeamSlept,
        // 票 02：用量触顶是闭集失败理由（budget-exceeded）——回放报告
        // 按 code 聚合,不带 code 的触顶会漏出失败分布。
        json!({ "reason": "usage_cap", "code": crate::trace::FailureCode::BudgetExceeded.as_str() }),
        None,
        None,
    )?;
    Ok(true)
}

/// 多维汇总：按 Agent × 模型 × 阶段分组，附项目总计与上限。
/// `stage` 为阶段名；NULL = 未分阶段的历史/非阶段账。
/// 用量汇总行（ADR 0054）：agent×model×stage 账本维。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct UsageRow {
    pub agent_id: Option<String>,
    pub model: Option<String>,
    pub stage: Option<String>,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub prompt_tokens: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub completion_tokens: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub tool_output_tokens: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub cost_mc: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub calls: i64,
    #[ts(type = "number")]
    pub unknown_requests: i64,
    #[ts(type = "number")]
    pub legacy_unknown_records: i64,
    #[ts(type = "number")]
    pub unknown_token_records: i64,
}

/// 项目总计：spent/limit/tokens。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct UsageTotal {
    /// Reliability 13: in-flight estimate, never a settled supplier charge.
    #[ts(type = "number")]
    pub reserved_mc: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub spent_mc: i64,
    #[ts(type = "number | null")]
    pub limit_cents: Option<i64>,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub tokens: i64,
    #[ts(type = "number")]
    pub unknown_requests: i64,
    #[ts(type = "number")]
    pub legacy_unknown_records: i64,
    #[ts(type = "number")]
    pub unknown_token_records: i64,
}

/// 用量面返回体：明细行 + 总计（原 `_total` 哨兵行已拆——哨兵行正是
/// 本票要消的类型盲区，UI 曾靠 `r._total` 可选字段辨认它）。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct UsageSummary {
    pub rows: Vec<UsageRow>,
    pub total: UsageTotal,
}

/// 时间序列行：bucket × agent。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct UsageBucket {
    pub bucket: String,
    pub agent_id: Option<String>,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub prompt_tokens: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub completion_tokens: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub tool_output_tokens: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub cost_mc: i64,
}

pub fn summarize(db: &Db, project_id: &str) -> Result<Vec<UsageRow>, rusqlite::Error> {
    summarize_range(db, project_id, None, None)
}

/// 按时间范围汇总的明细行（ui-redesign 票 12 / 2026-10-14 负责人裁决）：用量详情的模型环与按阶段
/// 要跟所选范围走（原型 usage#detail），而 `project_summary` 只有项目累计。`from`/`to` 口径与
/// [`series`] 同：日期串 YYYY-MM-DD、UTC 日界、`to` 含整日；None = 不限。
pub fn summarize_range(
    db: &Db,
    project_id: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<UsageRow>, rusqlite::Error> {
    let mut st = db.conn().prepare(
        &format!("SELECT {ACTOR_SQL}, u.model, sr.stage_name,
                SUM(u.prompt_tokens), SUM(u.completion_tokens),
                SUM(u.tool_output_tokens), SUM(u.cost_millicents),
                COALESCE(SUM(u.record_kind='request' AND u.request_state!='not_sent'),0),
                COALESCE(SUM((u.record_kind='request' OR u.purpose='web_search') AND u.cost_known=0 AND COALESCE(u.request_state,'')!='not_sent'),0),
                COALESCE(SUM(u.record_kind='legacy'),0),
                COALESCE(SUM(u.record_kind='legacy' OR (u.record_kind='request' AND u.request_state!='not_sent' AND (u.prompt_known=0 OR u.completion_known=0))),0)
         FROM usage u LEFT JOIN stage_runs sr ON sr.id = u.stage_run_id
         WHERE u.project_id=?1
           AND (?2 IS NULL OR u.created_at >= ?2)
           AND (?3 IS NULL OR u.created_at < date(?3, '+1 day'))
         GROUP BY 1, u.model, u.stage_run_id
         ORDER BY SUM(u.cost_millicents) DESC"),
    )?;
    let rows = st
        .query_map(params![project_id, from, to], |r| {
            Ok(UsageRow {
                agent_id: r.get(0)?,
                model: r.get(1)?,
                stage: r.get(2)?,
                prompt_tokens: r.get(3)?,
                completion_tokens: r.get(4)?,
                tool_output_tokens: r.get(5)?,
                cost_mc: r.get(6)?,
                calls: r.get(7)?,
                unknown_requests: r.get(8)?,
                legacy_unknown_records: r.get(9)?,
                unknown_token_records: r.get(10)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 项目用量总览（ADR 0052 读组）：summarize 多维汇总 + 总计/上限/tokens 尾行。
/// 壳层经控制连接直调，不占 wb 锁。
pub fn project_summary(db: &Db, project_id: &str) -> Result<UsageSummary, rusqlite::Error> {
    let rows = summarize(db, project_id)?;
    let limit: Option<i64> = db.conn().query_row(
        "SELECT usage_limit_cents FROM projects WHERE id=?1",
        [project_id],
        |r| r.get(0),
    )?;
    let tokens: i64 = db.conn().query_row(
        "SELECT COALESCE(SUM(prompt_tokens+completion_tokens+tool_output_tokens),0)
         FROM usage WHERE project_id=?1",
        [project_id],
        |r| r.get(0),
    )?;
    let unknown_requests = rows.iter().map(|r| r.unknown_requests).sum();
    let legacy_unknown_records = rows.iter().map(|r| r.legacy_unknown_records).sum();
    let unknown_token_records = rows.iter().map(|r| r.unknown_token_records).sum();
    Ok(UsageSummary {
        rows,
        total: UsageTotal {
            reserved_mc: db.conn().query_row("SELECT COALESCE(SUM(reserved_mc),0) FROM usage WHERE project_id=?1 AND request_state='pending'", [project_id], |r| r.get(0))?,
            spent_mc: spent_mc(db, project_id)?,
            limit_cents: limit,
            tokens,
            unknown_requests,
            legacy_unknown_records,
            unknown_token_records,
        },
    })
}

/// 撞限压力面（.scratch/context-window 票 03 / ADR 0068）：近 14 天
/// `context_overflow` 待决卡与 `context_compacted` 机械压缩事件计数。
/// 恢复层（重建回合/锚定摘要）的触发闸：同项目两周 ≥2 张撞限卡才值得建
/// ——度量先于设计，无数据时不引入静默改写通道。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ContextPressure {
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub overflow_cards_14d: i64,
    #[ts(type = "number")] // JS number 域（wire 是 JSON number）
    pub compactions_14d: i64,
}

/// 近 14 天撞限/压缩计数：直查 events（ADR 0052 读组，不占 wb 锁）。
/// 撞限卡以 escalated+payload.reason 辨认；压缩以 system+payload.kind 辨认。
/// 字符串字面量与写入侧 turn/context.rs 的发卡点同字——改名必须双侧同改
/// （D10 常量化是挂账的未做面）。注意：超限载荷落 spill 指针的事件
/// json_extract 取不到字段——撞限/压缩载荷天然小（远低于
/// EVENT_PAYLOAD_CAP），不计失真。
pub fn context_pressure(db: &Db, project_id: &str) -> Result<ContextPressure, rusqlite::Error> {
    let (overflow, compacted): (i64, i64) = db.conn().query_row(
        "SELECT
            COUNT(*) FILTER (WHERE kind='escalated'
                AND json_extract(payload,'$.reason')='context_overflow'),
            COUNT(*) FILTER (WHERE kind='system'
                AND json_extract(payload,'$.kind')='context_compacted')
         FROM events
         WHERE project_id=?1 AND created_at >= datetime('now','-14 days')",
        [project_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(ContextPressure {
        overflow_cards_14d: overflow,
        compactions_14d: compacted,
    })
}

/// 用量时间序列：按 bucket × Agent 分组，带三类 token 与成本。
/// `granularity`: "day"（YYYY-MM-DD）| "hour"（YYYY-MM-DD HH:00）。
/// `from`/`to`：日期串 YYYY-MM-DD（含当天，`to` 含整日）；None = 不限。
pub fn series(
    db: &Db,
    project_id: &str,
    granularity: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<UsageBucket>, rusqlite::Error> {
    let bucket = if granularity == "hour" {
        "strftime('%Y-%m-%d %H:00', u.created_at)"
    } else {
        "date(u.created_at)"
    };
    let sql = format!(
        "SELECT {bucket}, {ACTOR_SQL},
                SUM(u.prompt_tokens), SUM(u.completion_tokens),
                SUM(u.tool_output_tokens), SUM(u.cost_millicents)
         FROM usage u
         WHERE u.project_id=?1
           AND (?2 IS NULL OR u.created_at >= ?2)
           AND (?3 IS NULL OR u.created_at < date(?3, '+1 day'))
         GROUP BY 1, 2 ORDER BY 1"
    );
    let mut st = db.conn().prepare(&sql)?;
    let rows = st
        .query_map(params![project_id, from, to], |r| {
            Ok(UsageBucket {
                bucket: r.get(0)?,
                agent_id: r.get(1)?,
                prompt_tokens: r.get(2)?,
                completion_tokens: r.get(3)?,
                tool_output_tokens: r.get(4)?,
                cost_mc: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 设/清项目用量上限（分）；None = 不限。控制通道写（ADR 0052）。
pub fn set_limit(
    db: &Db,
    project_id: &str,
    limit_cents: Option<i64>,
) -> Result<(), rusqlite::Error> {
    db.conn().execute(
        "UPDATE projects SET usage_limit_cents=?1 WHERE id=?2",
        params![limit_cents, project_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    fn selected_image_request(data: String, generation: u64) -> crate::provider::ChatRequest {
        crate::provider::ChatRequest {
            model_slot: "chat".into(),
            tools: vec![],
            search_route: None,
            messages: vec![crate::provider::Message {
                role: crate::provider::Role::User,
                content: vec![crate::provider::ContentBlock::ComputerImage {
                    media_type: "image/png".into(),
                    data,
                    generation,
                }],
            }],
        }
    }

    #[test]
    fn current_authorized_selected_pixels_pass_and_ordinary_images_keep_their_authority() {
        use crate::provider::{ContentBlock, ImageData};
        let mut request = selected_image_request("pixels".into(), 42);
        assert!(desktop_request_allowed_at(&request, 42, || true));
        assert!(!desktop_request_allowed_at(&request, 42, || false));
        assert!(!desktop_request_allowed_at(&request, 43, || true));
        request.messages[0].content = vec![ContentBlock::Image {
            media_type: "image/png".into(),
            data: "owner attachment".into(),
        }];
        assert!(desktop_request_allowed_at(&request, 43, || panic!(
            "ordinary attachments must not consult computer grants"
        )));
        for computer_screenshot in [false, true] {
            request.messages[0].content = vec![ContentBlock::ToolResult {
                load_action: None,
                tool_use_id: "observation".into(),
                content: String::new(),
                is_error: false,
                images: vec![ImageData {
                    computer_screenshot,
                    media_type: "image/png".into(),
                    data: "tool pixels".into(),
                }],
            }];
            assert_eq!(
                desktop_request_allowed_at(&request, 43, || false),
                !computer_screenshot
            );
            assert!(desktop_request_allowed_at(&request, 43, || true));
        }
    }

    #[test]
    fn r11_desktop_revocation_committed_during_final_admission_books_zero_sends() {
        let dir = tempfile::tempdir().unwrap();
        let wb = crate::api::Workbench::for_test(dir.path(), &["printer"], None).unwrap();
        let db = &wb.db;
        let ctx = wb.ctx_for("a0", None);
        let grant = |enabled: bool| {
            db.append_event("p1",EventKind::System,
            json!({"kind":"computer_control","action":if enabled {"enable"}else{"disable"},"actor":"owner",
                "enabled":enabled,"screen_to_selected_model":enabled}),None,None).unwrap()
        };
        grant(true);
        let mut req = selected_image_request(String::new(), 0);
        req.messages[0].content = vec![crate::provider::ContentBlock::ToolResult {
            load_action: None,
            tool_use_id: "paper".into(),
            content: "synthetic printed label".into(),
            is_error: false,
            images: vec![crate::provider::ImageData {
                computer_screenshot: true,
                media_type: "image/png".into(),
                data: "synthetic".into(),
            }],
        }];
        let provider = crate::provider::ScriptedProvider::new(vec![]);
        let called = std::cell::Cell::new(false);
        let result = request_with_admission(
            db,
            &ctx,
            "default",
            "turn",
            &provider,
            Some(&req),
            None,
            Some(|_: &str| {
                assert!(!db.conn().is_autocommit());
                grant(false);
                Ok(())
            }),
            &std::cell::Cell::new(Handoff::Ordinary),
            |_| {
                called.set(true);
                Ok(crate::turn::text_response("Unexpected send"))
            },
        );
        assert!(matches!(
            result,
            Err(crate::provider::ProviderError::Interrupted)
        ));
        assert!(!called.get());
        assert!(!crate::desktop::actions::enabled(db).unwrap());
        let state: (String, i64) = db
            .conn()
            .query_row(
                "SELECT request_state,reserved_mc FROM usage WHERE record_kind='request'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, ("not_sent".into(), 0));
        assert_eq!(db.conn().query_row("SELECT count(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    }

    #[test]
    fn revision_clear_after_consent_read_invalidates_previous_generation() {
        use crate::provider::{ChatRequest, ContentBlock, Message, Role};
        use std::sync::atomic::{AtomicU64, Ordering};
        let generation = AtomicU64::new(7);
        let barrier = std::sync::Barrier::new(2);
        let request = ChatRequest {
            model_slot: "default".into(),
            tools: vec![],
            search_route: None,
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::ComputerImage {
                    data: "synthetic".into(),
                    media_type: "image/png".into(),
                    generation: 7,
                }],
            }],
        };
        std::thread::scope(|s| {
            s.spawn(|| {
                barrier.wait();
                generation.fetch_add(1, Ordering::SeqCst);
                barrier.wait();
            });
            assert!(!desktop_request_allowed_with(
                &request,
                || generation.load(Ordering::SeqCst),
                || {
                    barrier.wait();
                    barrier.wait();
                    true
                }
            ));
        });
    }

    #[test]
    fn outbound_unsent_recovery_completes_both_ledgers_by_attempt() {
        for authority_fails in [true, false] {
            let (db, ctx, worker) = setup(None);
            let authority = tempfile::tempdir().unwrap();
            let host = crate::api::Workbench::open_evaluation_host(authority.path()).unwrap();
            std::fs::create_dir_all(worker.path().join(".hexagon")).unwrap();
            std::fs::write(worker.path().join(".hexagon/evaluation-worker"), "fixture").unwrap();
            let limits = crate::evaluation::config::EvaluationLimits {
                total_mc: 20000000,
                pilot_mc: 2000000,
                run_mc: 500000,
                requests: 1,
                active_ms: 20000,
            };
            let price = crate::evaluation::DebugPrice {
                prompt_per_1k_mc: 1000,
                completion_per_1k_mc: 1000,
                prompt_bound: 2000,
                output_bound: 1000,
            };
            crate::evaluation::budget::bind_debug_activity(
                &host.db,
                authority.path(),
                worker.path(),
                "paper",
                &limits,
                &price,
            )
            .unwrap();
            db.conn()
                .execute(
                    "UPDATE projects SET dir=?1 WHERE id='p'",
                    [worker.path().to_str().unwrap()],
                )
                .unwrap();
            let id = "request123";
            db.conn().execute("INSERT INTO usage(project_id,agent_id,record_kind,request_id,request_state,reserved_mc) VALUES('p','a0','request',?1,'pending',321)",[id]).unwrap();
            let script = crate::provider::ScriptedProvider::new(vec![]);
            let mut guard =
                crate::evaluation::budget::admit(&ctx, &script, id, "turn", None).unwrap();
            guard.as_mut().unwrap().dispatch().unwrap();
            let (lock, _) = acquire_request_lock(worker.path(), id).unwrap();
            // Inject a failure after the authoritative cancellation but before local settlement.
            if authority_fails {
                host.db.conn().execute_batch("CREATE TRIGGER hold_shared BEFORE UPDATE OF state ON evaluation_budget_requests WHEN NEW.state='not_sent' BEGIN SELECT RAISE(ABORT,'fixture withheld'); END;").unwrap();
            } else {
                db.conn().execute_batch("CREATE TEMP TRIGGER hold_final BEFORE UPDATE OF request_state ON usage WHEN NEW.request_state='not_sent' BEGIN SELECT RAISE(ABORT,'fixture busy'); END;").unwrap();
            }
            assert!(cancel_unsent(&db, id, &mut guard, "missing_credential").is_err());
            assert_eq!(
                db.conn()
                    .query_row(
                        "SELECT reserved_mc FROM usage WHERE request_id=?1",
                        [id],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                321
            );
            drop(lock);
            drop(guard);
            let pending: (String, String) = db
                .conn()
                .query_row(
                    "SELECT request_state,error_code FROM usage WHERE request_id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(pending.0, "pending");
            assert!(pending.1.contains("outbound-not-sent/v1"));
            if authority_fails {
                host.db
                    .conn()
                    .execute_batch("DROP TRIGGER hold_shared")
                    .unwrap();
            } else {
                db.conn().execute_batch("DROP TRIGGER hold_final").unwrap();
            }
            for _ in 0..2 {
                recover_requests(&db, worker.path(), "p").unwrap();
            }
            let local:(String,i64,bool,String)=db.conn().query_row("SELECT request_state,reserved_mc,cost_known,error_code FROM usage WHERE request_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
            assert_eq!(
                local,
                ("not_sent".into(), 0, true, "missing_credential".into())
            );
            let remote:(String,i64,i64)=host.db.conn().query_row("SELECT state,held_mc,dispatch_started FROM evaluation_budget_requests WHERE local_request_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert_eq!(remote, ("not_sent".into(), 0, 0));
            assert_eq!(
                host.db
                    .conn()
                    .query_row("SELECT COUNT(*) FROM evaluation_budget_receipts", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }
    fn setup(limit_cents: Option<i64>) -> (Db, ToolContext, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open_in_memory().unwrap();
        db.conn()
            .execute(
                "INSERT INTO projects (id, dir, name, mode, usage_limit_cents)
                 VALUES ('p','/tmp/x','x','pack',?1)",
                params![limit_cents],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO agents (id, project_id, role, status) VALUES
                 ('a0','p','产品策划','active'),('a1','p','后端','active')",
                [],
            )
            .unwrap();
        let ctx = ToolContext {
            project_id: "p".into(),
            agent_id: "a0".into(),
            repo_root: dir.path().to_path_buf(),
            stage_run_id: None,
            owned_globs: vec![],
            tiers: Default::default(),
            sessions: Default::default(),
            caps: Default::default(),
            ..Default::default()
        };
        (db, ctx, dir)
    }

    #[test]
    fn r04_fee_reservation_counts_only_the_transmitted_search_material() {
        use crate::provider::{
            anthropic_shape, ChatRequest, ContentBlock, HttpProvider, Message, ModelMeta,
            ModelProvider, ProviderError, ProviderKind, Role,
        };
        let (db, ctx, dir) = setup(Some(1));
        std::fs::create_dir_all(dir.path().join(".hexagon")).unwrap();
        std::fs::write(
            dir.path().join(".hexagon/prices.json"),
            r#"{"default":{"prompt_per_1k_mc":1000,"completion_per_1k_mc":1000}}"#,
        )
        .unwrap();
        let provider = HttpProvider::new(
            ProviderKind::Anthropic,
            "https://billing.example.test".into(),
            "m".into(),
            "fixture".into(),
            std::sync::Arc::new(crate::credentials::MemoryStore::default()),
            ModelMeta {
                max_output: Some(64),
                ..Default::default()
            },
        );
        let result = anthropic_shape::from_response(&json!({"content":[
            {"type":"text","text":"short","citations":[{"type":"web_search_result_location",
             "url":"https://source.example.test/", "title":"Source", "encrypted_index":"private",
             "cited_text":"long private excerpt ".repeat(1400)}]}]}))
        .unwrap();
        let mut req = ChatRequest {
            messages: vec![Message {
                role: Role::Assistant,
                content: result.content,
            }],
            model_slot: "m".into(),
            tools: vec![],
            search_route: None,
        };
        let id = provider.route_identity().unwrap();
        for mode in ["matching", "other_endpoint", "compacted"] {
            let ContentBlock::Text {
                citations: Some(c), ..
            } = &mut req.messages[0].content[0]
            else {
                panic!("missing fixture citation")
            };
            c.origin = match mode {
                "matching" => Some(id.clone()),
                "other_endpoint" => {
                    let mut other = id.clone();
                    other.endpoint_digest.push('x');
                    Some(other)
                }
                _ => None,
            };
            let receipt = request(&db, &ctx, "m", "r04-billing", &provider, Some(&req), || {
                assert_ne!(
                    mode, "matching",
                    "large retained excerpt exceeds the balance"
                );
                anthropic_shape::from_response(
                    &json!({"content":[],"usage":{"input_tokens":1,"output_tokens":1}}),
                )
            });
            if mode == "matching" {
                assert!(matches!(receipt, Err(ProviderError::BudgetUnavailable)));
            } else {
                receipt.unwrap();
            }
        }
        let small: u32 = db
            .conn()
            .query_row(
                "SELECT count(*) FROM usage WHERE estimated_prompt_tokens BETWEEN 1 AND 900",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(small, 2);
    }

    #[test]
    fn image_at_cap_commits_team_sleep_without_dispatch() {
        let (db, _, dir) = setup(Some(0));
        for _ in 0..2 {
            assert!(begin_image(&db, dir.path(), "p", 1, "ap1", "local")
                .unwrap()
                .is_none());
        }
        let count = |sql| {
            db.conn()
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(
            count("SELECT count(*) FROM agents WHERE status='sleeping'"),
            2
        );
        assert_eq!(
            count("SELECT count(*) FROM events WHERE kind='usage_cap_hit'"),
            1
        );
        assert_eq!(
            count("SELECT count(*) FROM events WHERE kind='team_slept'"),
            1
        );
        assert_eq!(count("SELECT count(*) FROM image_dispatches"), 0);
        assert_eq!(count("SELECT count(*) FROM usage"), 0);
    }

    #[test]
    fn request_attempts_keep_unsent_and_abandoned_receipts_distinct() {
        let (db, mut ctx, dir) = setup(None);
        let id = db
            .append_event(
                "p",
                EventKind::System,
                json!({"kind":"request_envelope"}),
                Some("a0"),
                None,
            )
            .unwrap();
        ctx.request_origin = Some(RequestOrigin::Envelope(id));
        let p = crate::provider::ScriptedProvider::new(vec![]);
        let first = request(&db, &ctx, "default", "turn", &p, None, || {
            Err(crate::provider::ProviderError::MissingCredential(
                "fixture".into(),
            ))
        });
        assert!(matches!(
            first,
            Err(crate::provider::ProviderError::MissingCredential(_))
        ));
        let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            request(&db, &ctx, "default", "turn", &p, None, || {
                panic!("synthetic interruption during dispatch")
            })
        }));
        assert!(crash.is_err());
        let rows = crate::trace::execution::attempts::list(
            &db,
            "p",
            dir.path().to_str().unwrap(),
            1,
            &crate::trace::execution::attempts::AttemptQuery {
                scope: crate::trace::execution::attempts::AttemptScope::Event { event: id },
                cursor: None,
                limit: None,
            },
        )
        .unwrap()
        .attempts;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].state.as_deref(), Some("not_sent"));
        assert_eq!(rows[0].error_code.as_deref(), Some("missing_credential"));
        assert_eq!(rows[1].state.as_deref(), Some("outcome_unknown"));
        assert!(!rows[1].cost_known);
        assert!(rows[0].timing.is_none());
        let open = rows[1].timing.as_ref().unwrap();
        assert!(
            open.ended_ms.is_none()
                && open.elapsed_ms.is_none()
                && rows[1].live_elapsed_ms.is_none()
        );
        let usage = project_summary(&db, "p").unwrap();
        assert_eq!(usage.rows.iter().map(|row| row.calls).sum::<i64>(), 1);
        assert_eq!(usage.total.unknown_requests, 1);
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(24))]
        #[test]
        fn request_origin_requires_same_project_agent_stage_and_envelope(bits in proptest::array::uniform4(proptest::bool::ANY)) {
            let (db, mut ctx, _dir)=setup(None);
            let event=db.append_event("p",EventKind::System,json!({"kind": if bits[3] {"request_envelope"}else{"steering_injected"}}),Some("a0"),None).unwrap();
            if bits[0]{ctx.project_id="other".into();}
            if bits[1]{ctx.agent_id="a1".into();}
            if bits[2]{ctx.stage_run_id=Some("other-stage".into());}
            let origin=RequestOrigin::Envelope(event);
            let (_, actual, _)=origin.resolve(&db,&ctx).unwrap();
            proptest::prop_assert_eq!(actual, (!bits[0]&&!bits[1]&&!bits[2]&&bits[3]).then_some(event));
        }
    }

    #[test]
    fn context_pressure_counts_overflow_cards_and_compactions() {
        let (db, _ctx, _d) = setup(None);
        // 无关事件不计入：别的升级卡、别的 system subkind
        db.append_event(
            "p",
            EventKind::System,
            json!({"kind": "steering_injected"}),
            None,
            None,
        )
        .unwrap();
        db.append_event(
            "p",
            EventKind::Escalated,
            json!({"reason": "flag", "sub": "x"}),
            None,
            None,
        )
        .unwrap();
        // 撞限卡（payload.reason）+ 机械压缩（payload.kind）
        db.append_event(
            "p",
            EventKind::Escalated,
            json!({"reason": "context_overflow", "code": "budget-exceeded"}),
            Some("a1"),
            None,
        )
        .unwrap();
        db.append_event(
            "p",
            EventKind::System,
            json!({"kind": "context_compacted", "removed": 3}),
            Some("a1"),
            None,
        )
        .unwrap();
        // 14 天外的不计
        let old = db
            .append_event(
                "p",
                EventKind::Escalated,
                json!({"reason": "context_overflow"}),
                None,
                None,
            )
            .unwrap();
        db.conn()
            // R2C-exempt: test-fixture 篡改面——测试构造 legacy 形状行，不操作生产数据
            .execute(
                "UPDATE events SET created_at=datetime('now','-20 days') WHERE id=?1",
                [old],
            )
            .unwrap();
        let p = context_pressure(&db, "p").unwrap();
        assert_eq!((p.overflow_cards_14d, p.compactions_14d), (1, 1));
        // 无事件项目 → 0 不报错
        let z = context_pressure(&db, "ghost").unwrap();
        assert_eq!((z.overflow_cards_14d, z.compactions_14d), (0, 0));
    }

    #[test]
    fn records_and_summarizes() {
        let (db, ctx, _d) = setup(None);
        let u = Usage {
            model_conflict: false,
            observed_model: None,
            unpriced: false,
            prompt_reported: true,
            completion_reported: true,
            prompt_tokens: 1000,
            completion_tokens: 500,
        };
        record(&db, &ctx, "chat", &u, 400).unwrap();
        record(&db, &ctx, "chat", &u, 0).unwrap();
        let rows: Vec<serde_json::Value> = summarize(&db, "p")
            .unwrap()
            .iter()
            .map(|r| serde_json::to_value(r).unwrap())
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["prompt_tokens"], 2000);
        assert_eq!(rows[0]["tool_output_tokens"], 100); // 400B / 4
                                                        // D06 / 12: both mixed rows remain legacy, even with tool-output bytes;
                                                        // neither provides evidence of an actual individual model request.
        assert_eq!(rows[0]["calls"], 0);
        assert_eq!(rows[0]["legacy_unknown_records"], 2);
    }

    #[test]
    fn deepseek_search_unknown_cost_is_visible_without_model_call_pollution() {
        let (db, ctx, _d) = setup(None);
        record_search_outcome(&db, &ctx, true).unwrap();
        record_search_outcome(&db, &ctx, false).unwrap();
        let rows = summarize(&db, "p").unwrap();
        let search = rows.iter().find(|row| row.model.is_none()).unwrap();
        assert_eq!(search.unknown_requests, 1);
        assert_eq!(search.calls, 0);
        assert_eq!(search.cost_mc, 0);
        assert_eq!(project_summary(&db, "p").unwrap().total.unknown_requests, 1);
    }

    #[test]
    fn deepseek_search_empty_success_is_known_zero_and_not_sent_has_no_row() {
        let (db, ctx, _d) = setup(None);
        record_search_success(&db, &ctx, false).unwrap();
        let rows = summarize(&db, "p").unwrap();
        let search = rows.iter().find(|row| row.model.is_none()).unwrap();
        assert_eq!(search.unknown_requests, 0);
        assert_eq!(search.cost_mc, 0);
        assert_eq!(search.calls, 0);
        assert_eq!(rows.iter().filter(|row| row.model.is_none()).count(), 1);
        // A pre-dispatch rejection does not call either success or failure
        // recorder, so no search fee row is created for an unsent action.
        let (db2, _ctx2, _d2) = setup(None);
        let count: i64 = db2
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM usage WHERE purpose='web_search'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn summarize_range_filters_by_utc_day() {
        let (db, ctx, _d) = setup(None);
        let u = Usage {
            model_conflict: false,
            observed_model: None,
            unpriced: false,
            prompt_reported: true,
            completion_reported: true,
            prompt_tokens: 100,
            completion_tokens: 0,
        };
        record(&db, &ctx, "chat", &u, 0).unwrap();
        record(&db, &ctx, "chat", &u, 0).unwrap();
        db.conn()
            // R2C-exempt: test-fixture 篡改面——测试构造 legacy 形状行，不操作生产数据
            .execute(
                "UPDATE usage SET created_at='2026-01-02 23:59:00' WHERE rowid=(SELECT MIN(rowid) FROM usage)",
                [],
            )
            .unwrap();
        let tokens = |from: Option<&str>, to: Option<&str>| -> i64 {
            summarize_range(&db, "p", from, to)
                .unwrap()
                .iter()
                .map(|r| r.prompt_tokens)
                .sum()
        };
        assert_eq!(tokens(None, None), 200);
        // `to` 含整日：01-02 23:59 那笔算进 01-02
        assert_eq!(tokens(Some("2026-01-01"), Some("2026-01-02")), 100);
        assert_eq!(tokens(Some("2026-01-03"), None), 100);
        assert_eq!(tokens(Some("2025-12-01"), Some("2025-12-31")), 0);
    }

    #[test]
    fn summarize_groups_by_stage() {
        let (db, ctx, _d) = setup(None);
        db.conn()
            .execute(
                "INSERT INTO stage_runs (id, project_id, stage_name, seq)
                 VALUES ('sr1','p','接口',1),('sr2','p','实现',2)",
                [],
            )
            .unwrap();
        let u = Usage {
            model_conflict: false,
            observed_model: None,
            unpriced: false,
            prompt_reported: true,
            completion_reported: true,
            prompt_tokens: 100,
            completion_tokens: 0,
        };
        let mut ctx2 = ToolContext {
            stage_run_id: Some("sr1".into()),
            ..ctx
        };
        record(&db, &ctx2, "chat", &u, 0).unwrap();
        ctx2.stage_run_id = Some("sr2".into());
        record(&db, &ctx2, "chat", &u, 0).unwrap();
        record(&db, &ctx2, "chat", &u, 0).unwrap(); // sr2 两笔
        let rows: Vec<serde_json::Value> = summarize(&db, "p")
            .unwrap()
            .iter()
            .map(|r| serde_json::to_value(r).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        let stages: std::collections::BTreeSet<_> =
            rows.iter().map(|r| r["stage"].as_str().unwrap()).collect();
        assert_eq!(stages.iter().copied().collect::<Vec<_>>(), ["实现", "接口"]);
        let impl_row = rows.iter().find(|r| r["stage"] == "实现").unwrap();
        // D06 / 12: keep historical grouping without fabricating dispatches.
        assert_eq!(impl_row["calls"], 0);
        assert_eq!(impl_row["legacy_unknown_records"], 2);
        assert_eq!(impl_row["prompt_tokens"], 200);
    }

    #[test]
    fn cost_from_prices_json() {
        let (db, ctx, d) = setup(None);
        std::fs::create_dir_all(d.path().join(".hexagon")).unwrap();
        std::fs::write(
            d.path().join(".hexagon/prices.json"),
            r#"{"default":{"prompt_per_1k_mc":10,"completion_per_1k_mc":30}}"#,
        )
        .unwrap();
        record(
            &db,
            &ctx,
            "chat",
            &Usage {
                model_conflict: false,
                observed_model: None,
                unpriced: false,
                prompt_reported: true,
                completion_reported: true,
                prompt_tokens: 1000,
                completion_tokens: 1000,
            },
            0,
        )
        .unwrap();
        assert_eq!(spent_mc(&db, "p").unwrap(), 40); // 10+30 毫分
    }

    #[test]
    fn cap_sleeps_team_and_blocks() {
        let (db, ctx, d) = setup(Some(1)); // 上限 1 分 = 1000 毫分
        std::fs::create_dir_all(d.path().join(".hexagon")).unwrap();
        std::fs::write(
            d.path().join(".hexagon/prices.json"),
            r#"{"default":{"prompt_per_1k_mc":2000,"completion_per_1k_mc":0}}"#,
        )
        .unwrap();
        record(
            &db,
            &ctx,
            "chat",
            &Usage {
                model_conflict: false,
                observed_model: None,
                unpriced: false,
                prompt_reported: true,
                completion_reported: true,
                prompt_tokens: 1000, // 2000 毫分 = 2 分 > 1 分上限
                completion_tokens: 0,
            },
            0,
        )
        .unwrap();
        assert!(enforce_cap(&db, "p").unwrap());
        // 全员已休眠
        let sleeping: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM agents WHERE project_id='p' AND status='sleeping'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sleeping, 2);
        // 事件落了；再次 enforce 仍是闸但不重复 TeamSlept
        let hits: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE project_id='p' AND kind='usage_cap_hit'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
        assert!(enforce_cap(&db, "p").unwrap());
        let slept: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE project_id='p' AND kind='team_slept'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(slept, 1);
    }

    #[test]
    fn no_limit_never_caps() {
        let (db, ctx, _d) = setup(None);
        record(
            &db,
            &ctx,
            "chat",
            &Usage {
                model_conflict: false,
                observed_model: None,
                unpriced: false,
                prompt_reported: true,
                completion_reported: true,
                prompt_tokens: 999_999,
                completion_tokens: 0,
            },
            0,
        )
        .unwrap();
        assert!(!enforce_cap(&db, "p").unwrap());
    }

    proptest::proptest! {
        #[test]
        fn selected_pixels_pass_exactly_when_empty_or_authorized_and_current(
            data in ".{0,32}",
            generation in proptest::prelude::any::<u64>(),
            enabled in proptest::prelude::any::<bool>(),
            same_generation in proptest::prelude::any::<bool>(),
        ) {
            let current = if same_generation { generation } else { generation.wrapping_add(1) };
            let request = selected_image_request(data.clone(), generation);
            proptest::prop_assert_eq!(desktop_request_allowed_at(&request, current, || enabled), data.is_empty() || (enabled && same_generation));
        }

        #[test]
        fn request_reservation_is_monotone_and_never_admits_exhausted_balance(
            limit in 1i64..=i64::MAX,
            held in 0i64..=i64::MAX,
            needed in 0i64..=i64::MAX,
            extra in 0i64..=i64::MAX,
        ) {
            proptest::prop_assert!(!reservation_fits(i64::MAX, held, needed, 1));
            proptest::prop_assert!(reservation_fits(0, 0, 0, limit));
            if reservation_fits(0, held.saturating_add(extra), needed, limit) {
                proptest::prop_assert!(reservation_fits(0, held, needed, limit));
            }
            if reservation_fits(0, held, needed.saturating_add(extra), limit) {
                proptest::prop_assert!(reservation_fits(0, held, needed, limit));
            }
            // Huge positive limits and costs stay positive in the wide domain.
            proptest::prop_assert!(reservation_fits(0, i64::MAX, i64::MAX, i64::MAX));
            proptest::prop_assert!(!reservation_fits(1000, 0, 0, 1));
        }

        #[test]
        fn cost_estimates_never_overflow_on_supplier_counts(
            prompt in (u64::MAX - 1024)..=u64::MAX,
            completion in (u64::MAX - 1024)..=u64::MAX,
        ) {
            let usage = Usage { model_conflict: false, observed_model: None, unpriced: false, prompt_reported: true, completion_reported: true, prompt_tokens: prompt, completion_tokens: completion };
            let price = Price { prompt_per_1k_mc: i64::MAX, completion_per_1k_mc: i64::MAX };
            // Both terms far exceed the ledger range. Unknown is required;
            // wrapping into a small or negative amount would bypass the cap.
            proptest::prop_assert_eq!(cost_for(price, &usage), None);
        }
    }
}
