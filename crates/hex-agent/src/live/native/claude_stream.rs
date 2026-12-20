use super::{session::*, *};
use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
use serde_json::json;

pub(super) fn configure(
    command: &mut Command,
    binding: &NativeBinding,
    resume: Option<&str>,
) -> Result<()> {
    let (mode, tools) = match binding.mode() {
        Mode::ReadOnlyPlan => ("plan", "Read,Grep,Glob"),
        Mode::ControlledApproval | Mode::WorkspaceAuto | Mode::FullAutonomy => {
            ("default", "Read,Grep,Glob,Edit,Write,Bash")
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
    if let Some((path, _)) = &binding.ade {
        let launcher = path.to_str().ok_or(Denied)?;
        let config = json!({"mcpServers":{"ade":{"command":launcher,"args":[]}}});
        command.arg("--mcp-config").arg(config.to_string());
    }
    if let Some(id) = resume {
        command.arg("--resume").arg(id);
    }
    Ok(())
}

impl<H: NativeHost> Run<'_, H> {
    async fn control(&mut self, event: &Value) -> Result<()> {
        let request = &event["request"];
        let id = &event["request_id"];
        identifier(id)?;
        let risk = match request["tool_name"].as_str() {
            Some("Read" | "Grep" | "Glob") => Some(Risk::ReadOnlyProbe),
            Some("Edit" | "Write") => Some(Risk::WorkspaceWrite),
            Some("Bash") => Some(Risk::CommandExec),
            Some(tool) if tool.starts_with("mcp__ade__") && self.binding().ade.is_some() => {
                Some(Risk::ExternalSideEffect)
            }
            _ => None,
        };
        let allow = if let Some(floor) = risk {
            !self.id.is_empty()
                && request["subtype"] == "can_use_tool"
                && request["input"].is_object()
                && self.permit(id, request, floor).await?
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

    pub(super) async fn claude_turn(&mut self, prompt: &str) -> Result<()> {
        self.send(json!({
            "type":"user","parent_tool_use_id":null,
            "message":{"role":"user","content":[{"type":"text","text":prompt}]}
        }))
        .await?;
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
            match event["type"].as_str() {
                Some("control_request") => self.control(&event).await?,
                Some("stream_event") => {
                    let frame = &event["event"];
                    if frame["type"] == "content_block_delta"
                        && frame["delta"]["type"] == "text_delta"
                    {
                        self.delta(&frame["delta"]["text"])?;
                    }
                }
                Some("result") => {
                    if self.id.is_empty()
                        || event["session_id"] != self.id
                        || event["subtype"] != "success"
                        || event["is_error"] != false
                    {
                        return Err(Unavailable);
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

pub(super) fn relay(cmd: &mut Command, url: &str, relay: &inference_relay::Relay) {
    if !cmd.get_args().any(|arg| arg == "--model") {
        cmd.arg("--model").arg(&relay.scope.model);
    }
    cmd.arg("--bare")
        .env("ANTHROPIC_BASE_URL", url)
        .env("ANTHROPIC_API_KEY", relay.token.as_str())
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
}
