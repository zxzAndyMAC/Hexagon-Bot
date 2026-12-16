//! Unified redacted audit log queries across `app_audit_events`, `guardian_reviews`,
//! `tool_approvals`, and `recovery_resolutions` with strict 48 KiB page serialization caps.

use super::*;
use hex_core::{SecretRedactor, strip_host_home_prefixes};
use rusqlite::params;
use uuid::Uuid;

const MAX_OUTCOME_BYTES: usize = 64;
const MAX_SEARCH_BYTES: usize = 256;
const PAGE_OVERHEAD_BYTES: usize = 128;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_audit_events (
            entry_id TEXT PRIMARY KEY NOT NULL, category TEXT NOT NULL, severity TEXT NOT NULL,
            session_id TEXT, title TEXT NOT NULL, detail TEXT NOT NULL,
            outcome TEXT NOT NULL, created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_app_audit_events_created
            ON app_audit_events(created_at_ms DESC, entry_id DESC);",
    )?;
    Ok(())
}

pub(super) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    text[..end].to_owned()
}

pub(super) fn sanitize_text(raw: &str, max_bytes: usize, redactor: &SecretRedactor) -> String {
    let flat: String = strip_host_home_prefixes(raw)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let safe_text = if redactor.inspect(&cleaned).is_ok() {
        cleaned
    } else {
        let redacted = redactor.redact_for_diagnostic(&cleaned);
        if redactor.inspect(&redacted).is_ok() {
            redacted
        } else {
            "[REDACTED]".to_owned()
        }
    };
    truncate_utf8(&safe_text, max_bytes)
}

fn tag_of<T: serde::Serialize>(v: T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

fn from_tag<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
}

pub(super) fn append(
    db: &Connection,
    category: AuditEventCategory,
    severity: NeedsYouSeverity,
    session_id: Option<&SessionId>,
    title: &str,
    detail: &str,
    outcome: &str,
) -> Result<String> {
    let red = SecretRedactor::new();
    let id = format!("audit-{}", fresh());
    db.execute(
        "INSERT INTO app_audit_events(entry_id,category,severity,session_id,title,detail,outcome,created_at_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            id,
            tag_of(category),
            tag_of(severity),
            session_id.map(SessionId::as_str),
            sanitize_text(title, MAX_AUDIT_LOG_TITLE_BYTES, &red),
            sanitize_text(detail, MAX_AUDIT_LOG_DETAIL_BYTES, &red),
            sanitize_text(outcome, MAX_OUTCOME_BYTES, &red),
            now()?.get() as i64,
        ],
    )?;
    Ok(id)
}

struct Collector<'a> {
    filter: &'a AuditLogFilter,
    before: Option<u64>,
    red: &'a SecretRedactor,
    out: Vec<AuditLogEntry>,
}

impl Collector<'_> {
    fn wants(&self, c: AuditEventCategory) -> bool {
        self.filter.category.is_none_or(|f| f == c)
    }
    fn push(
        &mut self,
        id: &str,
        cat: AuditEventCategory,
        sev: NeedsYouSeverity,
        sess: Option<SessionId>,
        text: (&str, &str, &str),
        ts: u64,
    ) -> Result<()> {
        self.out.push(AuditLogEntry {
            entry_id: sanitize_text(id, 128, self.red),
            category: cat,
            severity: sev,
            session_id: sess,
            title: sanitize_text(text.0, MAX_AUDIT_LOG_TITLE_BYTES, self.red),
            detail: sanitize_text(text.1, MAX_AUDIT_LOG_DETAIL_BYTES, self.red),
            outcome: sanitize_text(text.2, MAX_OUTCOME_BYTES, self.red),
            created_at_ms: safe(ts)?,
        });
        Ok(())
    }

    fn collect_app(&mut self, db: &Connection) -> Result<()> {
        let mut s = db.prepare(
            "SELECT entry_id,category,severity,session_id,title,detail,outcome,created_at_ms
             FROM app_audit_events WHERE (?1 IS NULL OR created_at_ms < ?1)
               AND (?2 IS NULL OR session_id = ?2) AND (?3 IS NULL OR category = ?3)
             ORDER BY created_at_ms DESC, entry_id DESC LIMIT 512",
        )?;
        let cat_s = self.filter.category.map(tag_of);
        let sid = self.filter.session_id.as_ref().map(SessionId::as_str);
        let mut rows = s.query(params![self.before.map(|v| v as i64), sid, cat_s])?;
        while let Some(r) = rows.next()? {
            let (id, cat, sev, sess): (String, String, String, Option<String>) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let (t, d, o, ts): (String, String, String, i64) =
                (r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?);
            if let Some(c) = from_tag::<AuditEventCategory>(&cat) {
                let sv = from_tag(&sev).unwrap_or(NeedsYouSeverity::Medium);
                self.push(
                    &id,
                    c,
                    sv,
                    sess.map(SessionId::new),
                    (&t, &d, &o),
                    ts.max(0) as u64,
                )?;
            }
        }
        Ok(())
    }

    fn collect_guardian(&mut self, db: &Connection) -> Result<()> {
        if !self.wants(AuditEventCategory::GuardianReview) {
            return Ok(());
        }
        let mut s = db.prepare(
            "SELECT review_id,session_id,tool_name,permission_mode,source,verdict,risk_note,created_at_ms
             FROM guardian_reviews WHERE (?1 IS NULL OR created_at_ms < ?1)
               AND (?2 IS NULL OR session_id = ?2) ORDER BY created_at_ms DESC, review_id DESC LIMIT 512",
        )?;
        let sid = self.filter.session_id.as_ref().map(SessionId::as_str);
        let mut rows = s.query(params![self.before.map(|v| v as i64), sid])?;
        while let Some(r) = rows.next()? {
            let (id, sess, tool, mode): (String, String, String, String) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let (src, v, note, ts): (String, String, String, i64) =
                (r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?);
            let sev = match v.as_str() {
                "deny_policy" => NeedsYouSeverity::High,
                "escalate_needs_you" => NeedsYouSeverity::Medium,
                _ => NeedsYouSeverity::Info,
            };
            let (t, d) = (
                format!("Guardian review: {tool}"),
                format!("{src} ({mode}): {note}"),
            );
            self.push(
                &format!("guardian-{id}"),
                AuditEventCategory::GuardianReview,
                sev,
                Some(SessionId::new(sess)),
                (&t, &d, &v),
                ts.max(0) as u64,
            )?;
        }
        Ok(())
    }

    fn collect_tools(&mut self, db: &Connection) -> Result<()> {
        if !self.wants(AuditEventCategory::ToolApproval) {
            return Ok(());
        }
        let mut s = db.prepare(
            "SELECT id,session,body,resolution FROM tool_approvals
             WHERE (?1 IS NULL OR session = ?1)
               AND (?2 IS NULL OR json_extract(body,'$.entry.created_at_ms') IS NULL
                    OR CAST(json_extract(body,'$.entry.created_at_ms') AS INTEGER) < ?2)
             ORDER BY COALESCE(CAST(json_extract(body,'$.entry.created_at_ms') AS INTEGER),0) DESC, rowid DESC
             LIMIT 512",
        )?;
        let sid = self.filter.session_id.as_ref().map(SessionId::as_str);
        let mut rows = s.query(params![sid, self.before.map(|v| v as i64)])?;
        while let Some(r) = rows.next()? {
            let (id, sess, body, res): (String, String, String, Option<String>) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let val = serde_json::from_str::<serde_json::Value>(&body).ok();
            let ent = val.as_ref().and_then(|v| v.get("entry"));
            let ts = ent
                .and_then(|e| e.get("created_at_ms")?.as_u64())
                .or_else(|| {
                    Uuid::parse_str(&id)
                        .ok()
                        .map(|u| (u.as_u128() >> 80) as u64)
                })
                .unwrap_or(0);
            if self.before.is_some_and(|cut| ts >= cut) {
                continue;
            }
            let gf = |k: &str, d: &'static str| ent.and_then(|e| e.get(k)?.as_str()).unwrap_or(d);
            let sev = from_tag(gf("severity", "medium")).unwrap_or(NeedsYouSeverity::Medium);
            let txt = (
                gf("title", "Tool approval"),
                gf("summary", "Tool approval decision"),
                res.as_deref().unwrap_or("pending"),
            );
            self.push(
                &format!("tool-{id}"),
                AuditEventCategory::ToolApproval,
                sev,
                Some(SessionId::new(sess)),
                txt,
                ts,
            )?;
        }
        Ok(())
    }

    fn collect_recovery(&mut self, db: &Connection) -> Result<()> {
        if !self.wants(AuditEventCategory::RecoveryDecision) {
            return Ok(());
        }
        let sess_u = match self.filter.session_id.as_ref() {
            Some(sid) => match Uuid::parse_str(sid.as_str()) {
                Ok(u) => Some(u),
                Err(_) => return Ok(()),
            },
            None => None,
        };
        let cut_u = self
            .before
            .filter(|&ms| ms < (1u64 << 48))
            .map(|ms| Uuid::from_u128(u128::from(ms) << 80));
        let mut s = db.prepare(
            "SELECT rr.checkpoint, rr.session, rr.answer, ce.id FROM recovery_resolutions rr
             LEFT JOIN canonical_events ce ON ce.session_id = rr.session AND ce.seq = rr.seq
             WHERE (?1 IS NULL OR rr.session = ?1)
               AND (?2 IS NULL OR COALESCE(ce.id, rr.checkpoint) < ?2)
             ORDER BY COALESCE(ce.id, rr.checkpoint) DESC, rr.rowid DESC LIMIT 512",
        )?;
        let mut rows = s.query(params![sess_u, cut_u])?;
        while let Some(r) = rows.next()? {
            let (ckpt, s_u, ans, ev_u): (Uuid, Uuid, String, Option<Uuid>) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let ts = (ev_u.unwrap_or(ckpt).as_u128() >> 80) as u64;
            if self.before.is_some_and(|cut| ts >= cut) {
                continue;
            }
            let (detail, out_s) = match serde_json::from_str::<A>(&ans) {
                Ok(A::RecoveryCheckpointResolved {
                    entry,
                    applied_decision,
                }) => (
                    entry.summary,
                    match applied_decision {
                        RecoveryHumanDecision::ConfirmResume => "confirm_resume",
                        RecoveryHumanDecision::Abandon => "abandon",
                    },
                ),
                _ => ("Recovery checkpoint resolved".to_owned(), "resolved"),
            };
            self.push(
                &format!("recovery-{ckpt}"),
                AuditEventCategory::RecoveryDecision,
                NeedsYouSeverity::High,
                Some(SessionId::new(s_u.to_string())),
                ("Recovery decision", &detail, out_s),
                ts,
            )?;
        }
        Ok(())
    }
}

pub(super) fn query(
    db: &Connection,
    filter: AuditLogFilter,
    before_ms: Option<SafeU64>,
    limit: u16,
) -> Result<R> {
    if let Some(ref s) = filter.search {
        valid(s.len() <= MAX_SEARCH_BYTES && !s.chars().any(char::is_control))?;
    }
    let limit = usize::from(limit.clamp(1, MAX_AUDIT_LOG_PAGE_LIMIT));
    let red = SecretRedactor::new();
    let mut c = Collector {
        filter: &filter,
        before: before_ms.map(SafeU64::get),
        red: &red,
        out: Vec::new(),
    };
    c.collect_app(db)?;
    c.collect_guardian(db)?;
    c.collect_tools(db)?;
    c.collect_recovery(db)?;
    let mut all = c.out;
    if let Some(needle) = filter
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
    {
        all.retain(|e| {
            e.title.to_ascii_lowercase().contains(&needle)
                || e.detail.to_ascii_lowercase().contains(&needle)
                || e.outcome.to_ascii_lowercase().contains(&needle)
        });
    }
    all.sort_by(|a, b| {
        b.created_at_ms
            .get()
            .cmp(&a.created_at_ms.get())
            .then_with(|| b.entry_id.cmp(&a.entry_id))
    });
    let budget = MAX_AUDIT_LOG_PAGE_BYTES.saturating_sub(PAGE_OVERHEAD_BYTES);
    let mut entries = Vec::with_capacity(limit.min(all.len()));
    let (mut used, mut has_more) = (2usize, false);
    for item in all {
        let item_bytes = serde_json::to_vec(&item).map_err(|_| Error::Invalid)?.len();
        let sep = usize::from(!entries.is_empty());
        if entries.len() >= limit || (!entries.is_empty() && used + sep + item_bytes > budget) {
            has_more = true;
            break;
        }
        used += sep + item_bytes;
        entries.push(item);
    }
    let next_before_ms = has_more
        .then(|| entries.last().map(|e| e.created_at_ms))
        .flatten();
    Ok(R::AuditLogPage {
        entries,
        next_before_ms,
        has_more,
    })
}

impl Kernel {
    pub(super) fn query_audit_log(
        &self,
        filter: AuditLogFilter,
        before_ms: Option<SafeU64>,
        limit: u16,
    ) -> Result<R> {
        self.store
            .db
            .call(move |db| query(db, filter, before_ms, limit))
    }
}
