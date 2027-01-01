//! The session owns TurnRuntime until the terminal frame. No dispatch or
//! synthetic success receipt can be issued from this callback.
use super::*;
pub(super) enum Tool {
    Count(String),
    Approval(String, serde_json::Value),
    Question(serde_json::Value),
    Native(String, Option<Box<agent::ToolRichEvent>>),
}
const MAX_APPLY_PATCH_ARGS_BYTES: usize = 512 * 1024 + 16 * 1024;

fn is_sha256_lower_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Host {
    fn guard_apply_patch_args(&self, args: &serde_json::Value) -> Result<()> {
        let raw = json(args)?;
        if raw.len() > MAX_APPLY_PATCH_ARGS_BYTES {
            self.record_guard_error(ErrorCode::ContextOverflow);
            return Err(Error::Rpc(ErrorCode::ContextOverflow));
        }
        if raw.contains(['\0', '\x1b']) {
            self.record_guard_error(ErrorCode::ValidationFailed);
            return Err(Error::Invalid);
        }
        if self.redactor.inspect_canaries(&raw).is_err()
            || (!self.secret.is_empty()
                && raw
                    .as_bytes()
                    .windows(self.secret.len())
                    .any(|w| w == self.secret.as_slice()))
        {
            self.mark_redaction_blocked();
            return Err(Error::Rpc(ErrorCode::SecretRedactionBlocked));
        }
        Ok(())
    }

    fn guard_redacted(&self, text: &str) -> Result<()> {
        match self.guard(text) {
            Err(Error::Denied) => {
                self.mark_redaction_blocked();
                Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
            }
            other => other,
        }
    }

    pub(super) fn tool(&mut self, event: Option<&agent::Event>) -> Result<Option<Tool>> {
        let payload = event.map(|e| &e.payload);
        // The provider owns the round-local ID. Reserve its turn-local counterpart
        // before any projection, including approvals that publish immediately.
        if let Some(agent::Payload::Intent { call, name, .. }) = payload {
            let mut id = call.clone();
            if !self.direct_call_ids.insert(id.clone()) {
                if name == "request_approval" {
                    valid(call.len() <= 128)?;
                    clean(call)?;
                }
                // Approval identifiers pass through the same text checks as
                // provider input. Use a short, collision-checked local ordinal.
                let mut ordinal = self.direct_call_ids.len();
                loop {
                    id = format!("local-{ordinal}");
                    if self.direct_call_ids.insert(id.clone()) {
                        break;
                    }
                    ordinal += 1;
                }
            }
            self.projected_calls.insert(call.clone(), id);
        }
        let id = |call: &str| {
            self.projected_calls
                .get(call)
                .cloned()
                .ok_or(Error::Invalid)
        };
        match payload {
            Some(agent::Payload::Intent { call, name, args }) if name == "request_approval" => {
                require(self.lane.draft.is_none() && self.lane.utility.is_none())?;
                self.rt
                    .providers
                    .allow_count(&self.lane.active.summary.backend_id)?;
                self.guard_redacted(&json(args)?)?;
                Ok(Some(Tool::Approval(id(call)?, args.clone())))
            }
            Some(agent::Payload::Intent { name, args, .. }) if name == "ask_user" => {
                require(self.lane.draft.is_none())?;
                self.rt
                    .providers
                    .allow_count(&self.lane.active.summary.backend_id)?;
                self.guard_redacted(&json(args)?)?;
                Ok(Some(Tool::Question(args.clone())))
            }
            Some(agent::Payload::Intent { name, args, .. })
                if tools::is_session_control_tool(name) =>
            {
                require(self.lane.draft.is_none() && self.lane.utility.is_none())?;
                self.guard_redacted(&json(args)?)?;
                Ok(None)
            }
            Some(agent::Payload::Intent { name, args, .. }) if tools::is_coding_tool(name) => {
                require(
                    self.lane.draft.is_none()
                        && self.lane.utility.is_none()
                        && self.work_root.is_some(),
                )?;
                if name == tools::TOOL_APPLY_PATCH {
                    self.guard_apply_patch_args(args)?;
                } else if name == tools::plan_tools::TOOL_PLAN_UPDATE_STEP
                    && let Some(obj) = args.as_object()
                    && let Some(dig) = obj
                        .get("expected_plan_digest")
                        .and_then(serde_json::Value::as_str)
                    && is_sha256_lower_hex(dig)
                    && self.redactor.inspect_canaries(dig).is_ok()
                    && (self.secret.is_empty()
                        || !dig
                            .as_bytes()
                            .windows(self.secret.len())
                            .any(|w| w == self.secret.as_slice()))
                {
                    let mut rest = obj.clone();
                    rest.remove("expected_plan_digest");
                    self.guard_redacted(&json(&rest)?)?;
                } else {
                    self.guard_redacted(&json(args)?)?;
                }
                Ok(None)
            }
            Some(agent::Payload::Intent { name, args, .. })
                if crate::mcp::exposure::is_mcp_meta_tool(name) =>
            {
                require(self.lane.draft.is_none() && self.lane.utility.is_none() && self.mcp_lazy)?;
                if name == crate::mcp::exposure::MCP_INVOKE_NAME
                    && let Some(obj) = args.as_object()
                {
                    if let Some(sid) = obj.get("server_id").and_then(serde_json::Value::as_str) {
                        require(
                            sid.len() <= 128
                                && sid
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                        )?;
                        if !self.secret.is_empty()
                            && sid
                                .as_bytes()
                                .windows(self.secret.len())
                                .any(|w| w == self.secret.as_slice())
                        {
                            self.mark_redaction_blocked();
                            return Err(Error::Rpc(ErrorCode::SecretRedactionBlocked));
                        }
                    }
                    let mut rest = obj.clone();
                    rest.remove("server_id");
                    self.guard_redacted(&json(&rest)?)?;
                } else {
                    self.guard_redacted(&json(args)?)?;
                }
                Ok(None)
            }
            Some(agent::Payload::Intent { call, name, args }) => {
                require(
                    self.lane.draft.is_none() && name == "count" && args == &serde_json::json!({}),
                )?;
                self.rt
                    .providers
                    .allow_count(&self.lane.active.summary.backend_id)?;
                self.guard_redacted(call)?;
                Ok(Some(Tool::Count(id(call)?)))
            }
            Some(agent::Payload::ToolRichEvent(e)) => {
                Ok(Some(Tool::Native(e.original_call.clone(), Some(e.clone()))))
            }
            Some(agent::Payload::ToolObserved(call)) => Ok(Some(Tool::Native(call.clone(), None))),
            Some(agent::Payload::WriteUnknown(key)) => {
                Ok(Some(Tool::Native(key.action_slot.clone(), None)))
            }
            _ => Ok(None),
        }
    }
}
impl Lane {
    pub(in crate::transport::wire::turns) fn reject_plan(
        &self,
        db: &Connection,
        call_id: String,
        target: String,
    ) -> Result<SafeU64> {
        let receipt = ToolReceiptSummary {
            call_id,
            tool_name: "propose_plan".into(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::Failed,
            summary: approval::PLAN_CONFLICT.into(),
            digest: None,
            affected_target: Some(target),
            payload: None,
        };
        self.active
            .publish_approval(db, receipt, String::new(), Some(self))
    }

    pub(super) fn observe_tool(
        &mut self,
        db: &Connection,
        spool: Option<&crate::spool::SpoolStore>,
        redactor: &core::SecretRedactor,
        tool: Tool,
    ) -> Result<()> {
        if let Tool::Native(original, event) = tool {
            return self.observed(db, spool, redactor, original, event.map(|e| *e));
        }
        if !self.step_allowed(db)? {
            return Ok(());
        }
        if let Tool::Approval(call, args) = tool {
            let seq = approval::request(db, self, call, args)?;
            self.tool_progress = ToolProgress::Published(seq);
            return Ok(());
        }
        if let Tool::Question(args) = tool {
            w3_bots::ask(db, &self.active.session_id, &self.active.summary, args)?;
            if matches!(self.tool_progress, ToolProgress::None) {
                self.tool_progress = ToolProgress::Question;
            }
            return Ok(());
        }
        let Tool::Count(call_id) = tool else {
            return Err(Error::Invalid);
        };
        if self.receipt.is_some() {
            return Ok(());
        }
        let turn = parse::<Uuid>(self.active.turn_id.as_str())?;
        let attempt = parse::<Uuid>(&self.attempt)?;
        let action = Uuid::now_v7();
        db.execute(
            "INSERT INTO effects VALUES(?,?,?,?,'Rejected',NULL)",
            rusqlite::params![action, turn, attempt, turn],
        )?;
        let receipt = ToolReceiptSummary {
            call_id,
            tool_name: "count".into(),
            tier: ToolExecutionTier::ReadChip,
            status: ToolExecutionStatus::Failed,
            summary: "Read-only proposal not dispatched".into(),
            digest: None,
            affected_target: None,
            payload: None,
        };
        self.receipt = Some(receipt.clone());
        self.active.publish_tool(db, receipt, None)?;
        Ok(())
    }
}

pub(super) fn question_tool() -> agent::ToolDefinition {
    agent::ToolDefinition {
        name: "ask_user".into(),
        schema: serde_json::json!({
            "type":"object","additionalProperties":false,
            "required":["question","options"],
            "properties":{
                "question":{"type":"string"},"allow_multiple":{"type":"boolean"},
                "options":{"type":"array","items":{
                    "type":"object","additionalProperties":false,
                    "required":["option_id","label"],
                    "properties":{
                        "option_id":{"type":"string"},"label":{"type":"string"},
                        "description":{"type":"string"},"recommended":{"type":"boolean"}
                    }
                }}
            }
        }),
    }
}

impl Active {
    pub(in crate::transport::wire::turns) fn publish_approval(
        &self,
        db: &Connection,
        receipt: ToolReceiptSummary,
        text: String,
        lane: Option<&Lane>,
    ) -> Result<SafeU64> {
        if let Some(lane) = lane {
            require(
                self.session_id == lane.active.session_id && self.summary == lane.active.summary,
            )?;
        }
        self.publish(
            db,
            receipt,
            Some(text),
            lane.and_then(|l| l.rationale.clone()),
        )?
        .ok_or(Error::Invalid)
    }

    pub(super) fn publish_effect(
        &self,
        db: &Connection,
        receipt: ToolReceiptSummary,
    ) -> Result<()> {
        // Anchor the effect to this wave without spending a timeline sequence.
        let session = SessionSummary::get(db, &self.session_id)?;
        let id = format!(
            "{}/{}/{}/{}",
            self.session_id, self.turn_id, self.summary.bot_id, receipt.call_id
        );
        let body = json(&serde_json::json!({
            "session_id": self.session_id, "turn_id": self.turn_id, "bot_id": self.summary.bot_id,
            "seq": session.last_seq, "receipt": receipt,
        }))?;
        if db.execute(
            "INSERT INTO wire_records(kind,id,body) VALUES('ToolReceipt',?,?)
             ON CONFLICT(kind,id) DO NOTHING",
            [id, body],
        )? == 1
        {
            self.publish_tool(db, receipt, None)?;
        }
        Ok(())
    }

    pub(super) fn effects(&self, db: &Connection) -> Result<Vec<ToolReceiptSummary>> {
        let pattern = format!(
            "{}/{}/{}/*",
            self.session_id, self.turn_id, self.summary.bot_id
        );
        let mut stmt = db.prepare_cached(
            "SELECT json_extract(body,'$.receipt') FROM wire_records
             WHERE kind='ToolReceipt' AND id GLOB ? ORDER BY rowid",
        )?;
        stmt.query_map([pattern], |row| row.get::<_, String>(0))?
            .map(|row| decode(row?))
            .collect()
    }

    pub(in crate::transport::wire::turns) fn publish_tool(
        &self,
        db: &Connection,
        receipt: ToolReceiptSummary,
        text: Option<String>,
    ) -> Result<Option<SafeU64>> {
        self.publish(db, receipt, text, None)
    }

    pub(in crate::transport::wire::turns) fn publish_tools_batch(
        &self,
        db: &Connection,
        receipts: Vec<ToolReceiptSummary>,
        text: Option<String>,
    ) -> Result<Option<SafeU64>> {
        let mut deduped = Vec::with_capacity(receipts.len());
        let mut seen = std::collections::HashSet::new();
        for receipt in receipts {
            if seen.insert(receipt.call_id.clone()) {
                deduped.push(receipt);
            }
        }
        if deduped.is_empty() && text.is_none() {
            return Ok(None);
        }
        let t = &self.summary;
        let committed = text
            .map(|text| {
                let mut s = SessionSummary::get(db, &self.session_id)?;
                sessions::append(
                    db,
                    &mut s,
                    TimelineEntryKind::AssistantMessage {
                        interrupted: false,
                        full_text_bytes: None,
                        full_text_sha256: None,
                        bot_id: t.bot_id.clone(),
                        turn_id: t.turn_id.clone(),
                        attempt_epoch: t.attempt_epoch,
                        backend_id: t.backend_id.clone(),
                        model_id: t.model_id.clone(),
                        text,
                        reasoning_summary: None,
                        tool_receipts: deduped.clone(),
                        routing_rationale: None,
                    },
                )
            })
            .transpose()?;
        for receipt in deduped {
            self.emit(db, |seq| StreamDeltaEvent::ToolEvent {
                session_id: self.session_id.clone(),
                turn_id: t.turn_id.clone(),
                bot_id: t.bot_id.clone(),
                attempt_epoch: t.attempt_epoch,
                seq,
                receipt,
            })?;
        }
        Ok(committed)
    }

    fn publish(
        &self,
        db: &Connection,
        receipt: ToolReceiptSummary,
        text: Option<String>,
        routing_rationale: Option<String>,
    ) -> Result<Option<SafeU64>> {
        let t = &self.summary;
        let committed = text
            .map(|text| {
                let mut s = SessionSummary::get(db, &self.session_id)?;
                sessions::append(
                    db,
                    &mut s,
                    TimelineEntryKind::AssistantMessage {
                        interrupted: false,
                        full_text_bytes: None,
                        full_text_sha256: None,
                        bot_id: t.bot_id.clone(),
                        turn_id: t.turn_id.clone(),
                        attempt_epoch: t.attempt_epoch,
                        backend_id: t.backend_id.clone(),
                        model_id: t.model_id.clone(),
                        text,
                        reasoning_summary: None,
                        tool_receipts: vec![receipt.clone()],
                        routing_rationale,
                    },
                )
            })
            .transpose()?;
        self.emit(db, |seq| StreamDeltaEvent::ToolEvent {
            session_id: self.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            receipt,
        })?;
        Ok(committed)
    }
}
pub(super) fn approval_tool() -> agent::ToolDefinition {
    agent::ToolDefinition {
        name: "request_approval".into(),
        schema: serde_json::json!({
            "type":"object","additionalProperties":false,"required":["operation","target"],
            "properties":{"operation":{"type":"string","enum":["propose_plan","run_look_around"]},"target":{"type":"string"}}
        }),
    }
}
