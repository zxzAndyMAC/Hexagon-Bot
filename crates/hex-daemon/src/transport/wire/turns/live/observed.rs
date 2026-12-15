//! Native protocol messages carry display information, never effect receipts.
use super::*;
use agent::{ToolDetail, ToolRichEvent};

#[derive(Serialize, Deserialize)]
struct ToolBlob {
    id: String,
    data: String,
}
record!(ToolBlob, String, id);

fn bounded(
    db: &Connection,
    spool: Option<&crate::spool::SpoolStore>,
    redactor: &core::SecretRedactor,
    value: Option<String>,
) -> Result<Option<String>> {
    let Some(data) = value else { return Ok(None) };
    if data.len() <= 512 {
        return Ok(Some(data));
    }
    if data.len() > core::condenser::SPOOL_THRESHOLD_BYTES
        && let Some(store) = spool
    {
        return Ok(Some(match store.ingest(&data, redactor)? {
            crate::spool::SpoolOutcome::Spooled { summary, .. } => summary.text,
            crate::spool::SpoolOutcome::RedactedOmitted(msg) => msg,
            crate::spool::SpoolOutcome::Inline(clean) => clean,
        }));
    }
    let id = core::sha256(data.as_bytes()).to_hex();
    ToolBlob {
        id: id.clone(),
        data,
    }
    .save(db)?;
    Ok(Some(format!("blob:sha256:{id}")))
}

fn detail_payload(
    db: &Connection,
    spool: Option<&crate::spool::SpoolStore>,
    redactor: &core::SecretRedactor,
    detail: ToolDetail,
) -> Result<ToolReceiptPayload> {
    use ToolReceiptPayload as P;
    Ok(match detail {
        ToolDetail::Explore {
            op,
            path,
            pattern,
            match_count,
            excerpt,
        } => P::Explore {
            op,
            path,
            pattern,
            match_count,
            excerpt: bounded(db, spool, redactor, excerpt)?,
        },
        ToolDetail::FileEdit { path, diff } => P::FileEdit {
            path,
            added: diff.as_ref().map_or(0, |d| d.added),
            removed: diff.as_ref().map_or(0, |d| d.removed),
            diff_excerpt: bounded(db, spool, redactor, diff.map(|d| d.excerpt))?,
        },
        ToolDetail::Bash {
            command,
            cwd,
            exit_code,
            duration_ms,
            stdout_tail,
            stderr_tail,
        } => P::Bash {
            command,
            cwd,
            exit_code,
            duration_ms: duration_ms.and_then(|v| safe(v).ok()),
            stdout_tail: bounded(db, spool, redactor, stdout_tail)?,
            stderr_tail: bounded(db, spool, redactor, stderr_tail)?,
        },
        ToolDetail::Mcp {
            server,
            tool,
            output_summary,
        } => P::Mcp {
            server,
            tool,
            input_summary: None,
            output_summary: bounded(db, spool, redactor, output_summary)?,
        },
    })
}

impl Lane {
    pub(super) fn observed(
        &mut self,
        db: &Connection,
        spool: Option<&crate::spool::SpoolStore>,
        redactor: &core::SecretRedactor,
        original: String,
        event: Option<ToolRichEvent>,
    ) -> Result<()> {
        let attempt = parse::<Uuid>(&self.attempt)?;
        let fingerprint = receipts::digest(&(attempt, &original))?;
        let turn = parse::<Uuid>(self.active.turn_id.as_str())?;
        let key = Uuid::from_bytes(fingerprint[..16].try_into().map_err(|_| Error::Invalid)?);
        let action = Uuid::now_v7();
        let inserted=db.execute(
            "INSERT INTO effects VALUES(?,?,?,?,'OutcomeUnknown',NULL) ON CONFLICT(turn_id,action_key) DO NOTHING",
            rusqlite::params![action,turn,attempt,key],
        )?;
        if inserted == 0 {
            return Ok(());
        }
        // Even an apparent read comes from an opaque process. A display label
        // cannot clear the native unknown-write barrier or suppress reconciliation.
        self.step_allowed(db)?;
        let mut card = ToolReceiptSummary {
            call_id: original,
            tool_name: "native".into(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::OutcomeUnknown,
            summary: "Read-only reconciliation required".into(),
            digest: None,
            affected_target: None,
            payload: None,
        };
        if let Some(e) = event {
            if matches!(e.detail, ToolDetail::Explore { .. }) {
                card.tier = ToolExecutionTier::ReadChip;
            }
            card.call_id = e.call;
            card.tool_name = match &e.detail {
                ToolDetail::Explore { op, .. } => op.clone(),
                ToolDetail::FileEdit { .. } => "file_edit".into(),
                ToolDetail::Bash { .. } => "bash".into(),
                ToolDetail::Mcp { .. } => "mcp".into(),
            };
            card.payload = Some(detail_payload(db, spool, redactor, e.detail)?);
            card.summary = format!(
                "Native observation: {:?}. No verified effect receipt.",
                e.phase
            );
        }
        let a = &self.active;
        let session = SessionSummary::get(db, &a.session_id)?;
        workspace::check(db, &session)?;
        let scope = session.workspace.scope_id();
        let generation = scope.map(|id| workspace::generation(db, id)).transpose()?;
        db.execute("INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state,scope,generation) VALUES(?,?,?,?,'external','','review',?,?)",
            rusqlite::params![action,key,turn,attempt,scope.map(|s|s.as_str()),generation])?;
        a.publish_tool(db, card, Some(String::new()))?;
        usage::stop(db, &a.turn_id)?;
        self.active.pause_unknown(db)
    }
}
