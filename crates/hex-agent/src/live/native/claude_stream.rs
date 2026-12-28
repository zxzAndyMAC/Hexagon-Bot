use super::{session::*, *};
use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
use serde_json::json;

pub(super) fn configure(
    command: &mut Command,
    binding: &NativeBinding,
    resume: Option<&str>,
    payload: Option<&crate::prompt_projector::NativePromptPayload>,
) -> Result<()> {
    let (mode, tools) = if !binding.workspace_bound {
        ("default", "")
    } else {
        match binding.mode() {
            Mode::ReadOnlyPlan => ("plan", "Read,Grep,Glob"),
            Mode::ControlledApproval | Mode::WorkspaceAuto | Mode::FullAutonomy => {
                ("default", "Read,Grep,Glob,Edit,Write,Bash")
            }
        }
    };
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
            Some(
                "mcp__ade__hex_session_rotate"
                | "mcp__ade__hex_session_policy_set"
                | "mcp__ade__ask_question"
                | "mcp__ade__group_list_members"
                | "mcp__ade__group_list_tasks"
                | "mcp__ade__group_create_task"
                | "mcp__ade__group_delegate_bot"
                | "mcp__ade__group_update_task",
            ) if self.binding().ade.is_some() => Some(Risk::ReadOnlyProbe),
            Some(tool) if tool.starts_with("mcp__ade__") && self.binding().ade.is_some() => {
                Some(Risk::ExternalSideEffect)
            }
            _ => None,
        };
        let allow = if let Some(floor) = risk {
            !self.id.is_empty()
                && request["subtype"] == "can_use_tool"
                && request["input"].is_object()
                && self
                    .binding()
                    .may_mutate(floor, request["input"]["file_path"].as_str())
                && self.permit_with_risk(id, request, floor).await?.is_some()
        } else {
            false
        };
        let response = if allow {
            json!({"behavior":"allow","updatedInput":request["input"]})
        } else {
            json!({"behavior":"deny","message":"Denied by workspace policy"})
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
            self.tool_observed |= event["type"] == "control_request"
                || event["event"]["content_block"]["type"] == "tool_use"
                || event["message"]["content"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|c| matches!(c["type"].as_str(), Some("tool_use" | "tool_result")))
                });
            match event["type"].as_str() {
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
                            && let Ok(key) = identifier(&result["tool_use_id"])
                        {
                            let failed = match result.get("is_error") {
                                Some(v) => v.as_bool().ok_or(Denied)?,
                                None => false,
                            };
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
