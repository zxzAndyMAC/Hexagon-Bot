//! The session owns TurnRuntime until the terminal frame. No dispatch or
//! synthetic success receipt can be issued from this callback.
use super::*;
pub(super) enum Tool {
    Count,
    Question(serde_json::Value),
    Unverified,
}
impl Host {
    pub(super) fn tool(&self, event: Option<&agent::Event>) -> Result<Option<Tool>> {
        match event.map(|e| &e.payload) {
            Some(agent::Payload::Intent { name, args, .. }) if name == "ask_user" => {
                require(self.lane.draft.is_none())?;
                self.rt
                    .providers
                    .allow_count(&self.lane.active.summary.backend_id)?;
                self.guard(&json(args)?)?;
                Ok(Some(Tool::Question(args.clone())))
            }
            Some(agent::Payload::Intent { name, args, .. }) => {
                require(
                    self.lane.draft.is_none() && name == "count" && args == &serde_json::json!({}),
                )?;
                self.rt
                    .providers
                    .allow_count(&self.lane.active.summary.backend_id)?;
                Ok(Some(Tool::Count))
            }
            Some(agent::Payload::ToolObserved(_) | agent::Payload::WriteUnknown(_)) => {
                Ok(Some(Tool::Unverified))
            }
            _ => Ok(None),
        }
    }
}
impl Lane {
    pub(super) fn observe_tool(&mut self, db: &Connection, tool: Tool) -> Result<()> {
        if let Tool::Question(args) = tool {
            return w3_bots::ask(db, &self.active.session_id, &self.active.summary, args);
        }
        if self.receipt.is_some() && matches!(tool, Tool::Count) {
            return Ok(());
        }
        let uncertain = matches!(tool, Tool::Unverified);
        let turn = parse::<Uuid>(self.active.turn_id.as_str())?;
        let attempt = parse::<Uuid>(&self.attempt)?;
        let action = Uuid::now_v7();
        // The read-only count has one logical slot per turn, independent of a
        // provider's call ID. No provider-controlled bytes become receipt text.
        let (name, summary, tier, status) = if uncertain {
            (
                "native",
                "Read-only reconciliation required".into(),
                ToolExecutionTier::WriteOrCommandCard,
                ToolExecutionStatus::OutcomeUnknown,
            )
        } else {
            (
                "count",
                "Read-only proposal not dispatched".to_owned(),
                ToolExecutionTier::ReadChip,
                ToolExecutionStatus::Failed,
            )
        };
        let digest: Option<String> = None;
        db.execute(
            "INSERT INTO effects VALUES(?,?,?,?,?,?)",
            rusqlite::params![
                action,
                turn,
                attempt,
                turn,
                if uncertain {
                    "OutcomeUnknown"
                } else {
                    "Rejected"
                },
                digest
            ],
        )?;
        let receipt = ToolReceiptSummary {
            call_id: action.to_string(),
            tool_name: name.into(),
            tier,
            status,
            summary,
            digest: digest.map(Sha256Hex::new),
            affected_target: None,
            payload: None,
        };
        self.receipt = Some(receipt.clone());
        let a = &self.active;
        let t = &a.summary;
        a.emit(db, |seq| StreamDeltaEvent::ToolEvent {
            session_id: a.session_id.clone(),
            turn_id: a.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            receipt,
        })?;
        if uncertain {
            let session = SessionSummary::get(db, &a.session_id)?;
            workspace::check(db, &session)?;
            let scope = session.workspace.scope_id();
            let generation = scope.map(|id| workspace::generation(db, id)).transpose()?;
            db.execute("INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state,scope,generation) VALUES(?,?,?,?,'external','','review',?,?)",
                rusqlite::params![action,turn,turn,attempt,scope.map(|s|s.as_str()),generation])?;
            usage::stop(db, &a.turn_id)?;
            self.active.pause_unknown(db)?;
        }
        Ok(())
    }
}

pub(super) fn question_tool() -> agent::ToolDefinition {
    agent::ToolDefinition {
        name: "ask_user".into(),
        schema: serde_json::json!({
            "type":"object","additionalProperties":false,
            "required":["question","options","allow_multiple"],
            "properties":{
                "question":{"type":"string"},"allow_multiple":{"type":"boolean"},
                "options":{"type":"array","items":{
                    "type":"object","additionalProperties":false,
                    "required":["option_id","label","description","recommended"],
                    "properties":{
                        "option_id":{"type":"string"},"label":{"type":"string"},
                        "description":{"type":"string"},"recommended":{"type":"boolean"}
                    }
                }}
            }
        }),
    }
}
