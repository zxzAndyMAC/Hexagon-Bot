use super::{session::*, *};
use hex_core::ToolRiskClass as Risk;
use serde_json::json;

pub(super) fn configure(
    command: &mut Command,
    binding: &NativeBinding,
    resume: Option<&str>,
    payload: Option<&crate::prompt_projector::NativePromptPayload>,
) -> Result<()> {
    let (mode, tools) = binding.claude_policy();
    command
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .args(ClaudeStreamV1.args())
        .args([
            "--input-format",
            "stream-json",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            mode,
            "--tools",
            tools,
            "--strict-mcp-config",
            "--disable-slash-commands",
        ]);
    binding.add_dirs(command);
    if let Some((path, _)) = &binding.ade {
        let launcher = path.to_str().ok_or(Denied)?;
        let config = json!({"mcpServers":{"ade":{"command":launcher,"args":[]}}});
        command.arg("--mcp-config").arg(config.to_string());
    }
    if let Some(id) = resume {
        command.arg("--resume").arg(id);
    } else if let Some(sys) = payload.and_then(|p| p.claude_inline_system_prompt()) {
        command.arg("--append-system-prompt").arg(sys);
    }
    Ok(())
}

impl<H: NativeHost> Run<'_, H> {
    pub(super) fn push_delta(&mut self, text: &Value, separate: &mut bool) -> Result<()> {
        let part = text.as_str().ok_or(AgentError::InvalidFrame)?;
        if part.is_empty() {
            return Ok(());
        }
        // Redaction can hold the entire first chunk. Only committed text starts TTFT.
        if self.text.is_empty() {
            self.host().on_telemetry(NativeTelemetryEvent::Generation);
        }
        if *separate && !self.text.is_empty() && !part.starts_with('\n') {
            let sep = if self.text.ends_with("\n\n") {
                ""
            } else if self.text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            if !sep.is_empty() {
                self.delta(&Value::String(sep.to_owned()))?;
            }
        }
        *separate = false;
        self.delta(text)
    }

    async fn control(&mut self, event: &Value) -> Result<()> {
        let request = &event["request"];
        let id = &event["request_id"];
        identifier(id)?;
        let risk = match request["tool_name"].as_str() {
            Some("Read" | "Grep" | "Glob") => Some(Risk::ReadOnlyProbe),
            Some("Edit" | "Write") => Some(Risk::WorkspaceWrite),
            Some("Bash") => Some(Risk::CommandExec),
            Some(tool) if self.binding().ade_control(tool) => Some(Risk::ReadOnlyProbe),
            Some(tool) if tool.starts_with("mcp__ade__") && self.binding().ade.is_some() => {
                Some(Risk::ExternalSideEffect)
            }
            Some(name) if !name.is_empty() => Some(Risk::ExternalSideEffect),
            _ => None,
        };
        let mut reason = None;
        let allow = if let Some(floor) = risk
            && !self.id.is_empty()
            && request["subtype"] == "can_use_tool"
            && request["input"].is_object()
            && self
                .binding()
                .targets_writable(&request["input"], &Value::Null, floor)
        {
            self.permit_checked(id, request, floor, &mut reason)
                .await?
                .is_some()
        } else {
            false
        };
        let response = if allow {
            json!({"behavior":"allow","updatedInput":request["input"]})
        } else {
            let why = reason.unwrap_or(AcpRejectionReason::PolicyDenied {
                reason: "Invalid action or read-only linked workspace",
            });
            self.reject(&why, &request["input"])?;
            json!({"behavior":"deny","message":why.message()})
        };
        self.send(json!({"type":"control_response","response":{
            "subtype":"success","request_id":id,"response":response
        }}))
        .await
    }

    pub(super) async fn claude_turn(&mut self, turn: &NativeTurn) -> Result<()> {
        let prompt = turn.prompt.as_str();
        let text = if self.turn == 1
            && self.id.is_empty()
            && let Some(payload) = &self.prompt_payload
            && payload.system_instructions.is_some()
            && payload.claude_inline_system_prompt().is_none()
        {
            payload.format_turn1_fallback(prompt)
        } else {
            prompt.to_owned()
        };
        let mut content = json!([{"type":"text","text":text}]);
        turn.append_images(&mut content, NativeProtocol::ClaudeStream, true)?;
        self.send(json!({
            "type":"user","parent_tool_use_id":null,
            "message":{"role":"user","content":content}
        }))
        .await?;
        let mut usage = super::telemetry::ClaudeUsage::default();
        let mut separate = false;
        loop {
            let event = self.read().await?;
            if let Some(session) = event.get("session_id") {
                let id = identifier(session)?;
                if self.id.is_empty() && event["type"] == "system" && event["subtype"] == "init" {
                    self.id = id.to_owned();
                }
                if self.id != id {
                    return Err(Stale);
                }
            }
            if !self.id.is_empty()
                && (event["type"] == "stream_event" || event["session_id"] == self.id)
                && let Some(ev) = usage.observe(&event)
            {
                self.host().on_telemetry(ev);
            }
            self.tool_observed |= event["type"] == "control_request"
                || event["event"]["content_block"]["type"] == "tool_use"
                || event["message"]["content"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|c| matches!(c["type"].as_str(), Some("tool_use" | "tool_result")))
                });
            match event["type"].as_str() {
                Some("assistant") if !self.id.is_empty() && event["session_id"] == self.id => {
                    for item in event["message"]["content"].as_array().into_iter().flatten() {
                        if item["type"] == "tool_use" {
                            let op = match item["name"].as_str() {
                                Some("Read") => "read_file",
                                Some("Grep" | "Glob") => "search",
                                _ => continue,
                            };
                            self.observe_read(
                                &item["id"],
                                Some(op),
                                Self::read_paths(&item["input"]),
                                None,
                            );
                        }
                    }
                }
                Some("control_request") => {
                    if !self.text.is_empty() {
                        separate = true;
                    }
                    self.control(&event).await?;
                }
                Some("stream_event") => {
                    let frame = &event["event"];
                    match frame["type"].as_str() {
                        Some("content_block_delta") if frame["delta"]["type"] == "text_delta" => {
                            self.push_delta(&frame["delta"]["text"], &mut separate)?;
                        }
                        Some("message_start" | "content_block_stop") if !self.text.is_empty() => {
                            separate = true;
                        }
                        _ => {}
                    }
                }
                Some("user")
                    if event["session_id"] == self.id && event["parent_tool_use_id"].is_null() =>
                {
                    for result in event["message"]["content"].as_array().into_iter().flatten() {
                        if result["type"] == "tool_result"
                            && let Ok(key) = acp_identifier(&result["tool_use_id"])
                        {
                            let failed = match result.get("is_error") {
                                Some(v) => v.as_bool().ok_or(Denied)?,
                                None => false,
                            };
                            if self.in_flight_direct_effects.remove(key) && !failed {
                                self.host().on_direct_effect_settled(key);
                            }
                            self.host().on_tool_result(key, failed)?;
                        }
                    }
                }
                Some("result") => {
                    if self.id.is_empty()
                        || event["session_id"] != self.id
                        || event["subtype"] != "success"
                        || event["is_error"] != false
                    {
                        if !self.id.is_empty()
                            && event["session_id"] == self.id
                            && event["is_error"] == true
                        {
                            // Do not turn a budget, policy or authentication failure into a transient outage.
                            let status = event["api_error_status"].as_u64();
                            let reason = match status {
                                Some(401) => AgentError::AuthExpired,
                                Some(429) => AgentError::Budget,
                                Some(408 | 500..=599) => Unavailable,
                                _ => Denied,
                            };
                            return self.transport_failure(reason);
                        }
                        return Err(Stale);
                    }
                    if self.text.is_empty() {
                        self.delta(&event["result"])?;
                    }
                    return Ok(());
                }
                Some("control_cancel_request" | "error") => return Err(Stale),
                _ => {}
            }
        }
    }
}
