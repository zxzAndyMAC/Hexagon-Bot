use super::session::binding::{has_additional_permissions, is_readonly_command_actions};
use super::{session::*, *};
use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
use serde_json::json;

pub(super) fn configure(command: &mut Command, selection: &[String]) {
    command.args(["app-server", "--listen", "stdio://"]);
    for feature in ["plugins", "apps", "unbounded_connection_retries"] {
        command.args(["--disable", feature]);
    }
    if let [flag, model, options @ ..] = selection
        && flag == "--model"
    {
        command
            .arg("--config")
            .arg(format!("model={}", json!(model)))
            .args(options);
    } else {
        command.args(selection);
    }
}

pub(super) fn configure_workspace_write(command: &mut Command) {
    for setting in [
        "exclude_tmpdir_env_var=true",
        "exclude_slash_tmp=true",
        "network_access=false",
    ] {
        command.args(["--config", &format!("sandbox_workspace_write.{setting}")]);
    }
}

// CodexErrorInfo is a tagged union. Quota, policy and credential errors are never a 503.
pub(super) fn service_error(error: &Value) -> AgentError {
    let info = &error["codexErrorInfo"];
    if error["code"] == 429 || error["httpStatusCode"] == 429 {
        return AgentError::Budget;
    }
    // Explicit client errors override a missing or contradictory availability tag.
    for key in ["code", "httpStatusCode"] {
        if let Some(status) = error.get(key).filter(|v| !v.is_null())
            && !matches!(status.as_u64(), Some(408 | 500..=599))
        {
            return Denied;
        }
    }
    match info.as_str() {
        Some("contextWindowExceeded") => AgentError::TooLarge,
        Some(
            "sessionBudgetExceeded"
            | "usageLimitExceeded"
            | "rateLimitExceeded"
            | "apiKeySpendLimitExceeded"
            | "projectSpendLimitExceeded"
            | "organizationSpendLimitExceeded"
            | "gatewaySpendLimitExceeded",
        ) => AgentError::Budget,
        Some("modelNotFound" | "flexUnavailable" | "serverOverloaded" | "internalServerError") => {
            Unavailable
        }
        None if info.is_null() => Unavailable,
        None if info.as_object().is_some_and(|m| m.len() == 1) => {
            for tag in [
                "httpConnectionFailed",
                "responseStreamConnectionFailed",
                "responseStreamDisconnected",
                "responseTooManyFailedAttempts",
            ] {
                if let Some(data) = info.get(tag).filter(|d| d.is_object()) {
                    return match data["httpStatusCode"].as_u64() {
                        Some(429) => AgentError::Budget,
                        None | Some(408 | 500..=599) => Unavailable,
                        _ => Denied,
                    };
                }
            }
            Denied
        }
        _ => Denied,
    }
}

fn approval(binding: &NativeBinding) -> Value {
    match binding.mode() {
        Mode::ReadOnlyPlan if !binding.workspace_bound => json!("never"),
        _ => json!("on-request"),
    }
}

fn input(text: &str) -> Value {
    json!([{"type":"text","text":text,"text_elements":[]}])
}

impl<H: NativeHost> Run<'_, H> {
    fn settle_tool(&mut self, v: &Value, active: &str) -> Result<()> {
        let p = &v["params"];
        let completed =
            v["method"] == "item/completed" && p["threadId"] == self.id && p["turnId"] == active;
        let item = &p["item"];
        let failed = completed
            && item["type"] == "mcpToolCall"
            && item["server"] == "ade"
            && (item["status"] == "failed"
                || !item["error"].is_null()
                || item["result"]["isError"] == true);
        let offline = v["method"] == "mcpServer/startupStatus/updated"
            && p["name"] == "ade"
            && (p["threadId"].is_null() || p["threadId"] == self.id)
            && (p["turnId"].is_null() || p["turnId"] == active)
            && (!p["error"].is_null()
                || !matches!(p["status"].as_str(), Some("starting" | "ready")));
        if (failed || offline) && v.get("id").is_none() && self.binding().ade.is_some() {
            // Keep the original terminal event and settlement path. Never forward server text.
            self.tool_observed = true;
            self.host().ade_not_ready(AgentError::Incompatible);
        }
        if completed && let Some(key) = item["id"].as_str() {
            let status = item["status"].as_str();
            let exit = item["exitCode"].as_i64().unwrap_or(0);
            if self.in_flight_direct_effects.remove(key) && status == Some("completed") && exit == 0
            {
                self.host().on_direct_effect_settled(key);
            }
            if matches!(status, Some("completed" | "failed")) {
                self.host()
                    .on_tool_result(key, status == Some("failed") || exit != 0)?;
            }
        }
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.sequence = self.sequence.checked_add(1).ok_or(Stale)?;
        self.send(json!({"method":method,"params":params,"id":self.sequence}))
            .await?;
        Ok(self.sequence)
    }

    pub(super) async fn codex_open(&mut self, resume: Option<&str>) -> Result<()> {
        let init = self
            .request(
                "initialize",
                json!({
                    "clientInfo":{"name":"hexagon","title":"Hexagon","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
        self.codex_response(init, None).await?;
        self.send(json!({"method":"initialized","params":{}}))
            .await?;
        let binding = self.binding();
        let mode = binding.mode();
        let expected_approval = approval(binding);
        let readonly = mode <= Mode::ControlledApproval;
        let mut params = json!({
            "cwd":binding.root, "approvalPolicy":expected_approval,
            "sandbox":if readonly {"read-only"} else {"workspace-write"}
        });
        if !readonly {
            params["config"]["sandbox_workspace_write"] = json!({
                "exclude_tmpdir_env_var":true,"exclude_slash_tmp":true,"network_access":false
            });
        }
        if let Some((path, _)) = &binding.ade {
            params["config"]["mcp_servers"] = json!({"ade":{"command":path,"args":[],"enabled":true,"default_tools_approval_mode":"approve","tool_timeout_sec":1800}});
        }
        if binding.workspace_bound {
            params["approvalsReviewer"] = json!("user");
        }
        let method = if let Some(id) = resume {
            // Resume retains the pinned thread instructions. Only the safety envelope is renewed.
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            let sys = self
                .prompt_payload
                .as_ref()
                .and_then(|p| p.system_instructions.as_deref());
            if binding.workspace_bound {
                let controlled = if mode == Mode::ControlledApproval {
                    " Browse and read workspace files directly in the read-only sandbox. Submit edits through mcp__ade__apply_patch and commands through mcp__ade__run_shell for host approval."
                } else {
                    ""
                };
                params["developerInstructions"] = json!(format!(
                    "{}\nNever modify .hexagon/** metadata except through explicit host approval for a workspace skill.{controlled}",
                    sys.unwrap_or_default()
                ));
            } else if let Some(sys) = sys {
                params["developerInstructions"] = json!(sys);
            }
            "thread/start"
        };
        let rpc = self.request(method, params).await?;
        // Startup may race the thread response. Keep only the last ADE status.
        let mut startup = None;
        let result = self.codex_response(rpc, Some(&mut startup)).await?;
        let id = identifier(&result["thread"]["id"])?;
        if resume.is_some_and(|old| old != id) {
            return Err(Stale);
        }
        self.binding()
            .verify_codex_thread(&result, &expected_approval)?;
        self.id = id.into();
        if self.binding().ade.is_some() {
            tokio::time::timeout(Duration::from_millis(3000), self.await_ade(startup))
                .await
                .unwrap_or(Err(AgentError::Timeout))
                .inspect_err(|err| self.host().ade_not_ready(*err))?;
        }
        Ok(())
    }

    pub(super) async fn codex_turn(&mut self, turn: &mut NativeTurn) -> Result<()> {
        let mut params = json!({
            "threadId":self.id, "cwd":self.binding().root,"input":input(&turn.prompt),
            "approvalPolicy":approval(self.binding()),"sandboxPolicy":self.binding().codex_sandbox()
        });
        if self.binding().workspace_bound {
            params["approvalsReviewer"] = json!("user");
        }
        turn.append_images(&mut params["input"], NativeProtocol::CodexAppServer, true)?;
        let rpc = self.request("turn/start", params).await?;
        let mut startup = None;
        let result = self.codex_response(rpc, Some(&mut startup)).await?;
        let active = identifier(&result["turn"]["id"])?;
        if let Some(p) = startup {
            let status = json!({"method":"mcpServer/startupStatus/updated","params":p});
            self.settle_tool(&status, active)?;
        }
        let mut pending: Option<(u64, String)> = None;
        let mut items = std::collections::HashMap::<String, Value>::new();
        let mut active_msg_id: Option<String> = None;
        let mut msg_boundary = false;
        let mut listen = true;
        let mut retry = binding::CodexRetry::default();
        loop {
            let v = tokio::select! {
                biased;
                ()=async {if let Some(t)=retry.deadline {tokio::time::sleep_until(t).await}},if retry.deadline.is_some()=>return self.transport_failure(retry.last.unwrap_or(Unavailable)),
                steer = turn.steer.recv(), if listen && pending.is_none() => {
                    let Some(s) = steer else {
                        listen = false;
                        continue;
                    };
                    if !clean_conversation_text(&s.text, self.guard()) || s.steer_id.is_empty()
                        || s.steer_id.len() > 256 || s.text.len() > 65536
                        || self.steering.len() >= 64
                    {
                        return Err(Denied);
                    }
                    let id = self.request("turn/steer", json!({
                        "threadId":self.id,"expectedTurnId":active,"input":input(&s.text)
                    })).await?;
                    pending = Some((id, s.steer_id));
                    continue;
                }
                frame = self.pipe.read() => frame?,
            };
            self.settle_tool(&v, active)?;
            if let Err(err) = self.check() {
                if self.binding_ok().is_ok() {
                    for _ in 0..64 {
                        let Ok(Ok(rem)) =
                            tokio::time::timeout(Duration::from_millis(50), self.pipe.read()).await
                        else {
                            break;
                        };
                        self.settle_tool(&rem, active)?;
                    }
                }
                return Err(err);
            }
            let p = &v["params"];
            let Some(method) = v["method"].as_str() else {
                let (id, name) = pending.take().ok_or(Stale)?;
                if v["id"] != id || v["result"]["turnId"] != active || v.get("error").is_some() {
                    return Err(Stale);
                }
                self.steering.push((name, SteerDisposition::Injected));
                continue;
            };
            retry.observe(&v, method, &self.id, active);
            self.tool_observed |= Self::codex_tool_event(method, p);
            if let Some(id) = v.get("id") {
                self.tool_observed = true;
                if method == "mcpServer/elicitation/request"
                    && let Some(result) = self.ade_elicitation(p, active)
                {
                    self.send(json!({"id":id,"result":result})).await?;
                    continue;
                }
                let is_cmd = match method {
                    "item/commandExecution/requestApproval" => true,
                    "item/fileChange/requestApproval" => false,
                    _ => {
                        self.send(json!({"id":id,"error":{"code":-32601,"message":"Unsupported"}}))
                            .await?;
                        continue;
                    }
                };
                // Approval frames can contain only an item ID. Keep item until
                // item/completed so multi-subcommand callbacks on one itemId succeed.
                let item = p["itemId"].as_str().and_then(|key| items.get(key).cloned());
                let approved_risk = if let Some(item) = item {
                    let no_escalation = p["grantRoot"].is_null()
                        && !has_additional_permissions(&p["additionalPermissions"])
                        && p["networkApprovalContext"].is_null();
                    let type_ok = if is_cmd {
                        item["type"].as_str() == Some("commandExecution")
                            && (p["kind"].is_null() || p["kind"] == "command")
                    } else {
                        item["type"].as_str() == Some("fileChange")
                    };
                    let floor = if !is_cmd {
                        Risk::WorkspaceWrite
                    } else if no_escalation && is_readonly_command_actions(p, &item) {
                        Risk::ReadOnlyProbe
                    } else {
                        Risk::CommandExec
                    };
                    if p["threadId"] == self.id && p["turnId"] == active && no_escalation && type_ok
                    {
                        self.permit_with_risk(id, &json!({"item":item,"request":v}), floor)
                            .await?
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(risk) = approved_risk
                    && risk != Risk::ReadOnlyProbe
                {
                    let key = p["itemId"].as_str().filter(|s| !s.is_empty()).map_or_else(
                        || format!("__untracked_codex_{}_{}", self.turn, self.seen.len()),
                        str::to_owned,
                    );
                    self.in_flight_direct_effects.insert(key);
                }
                let decision = if approved_risk.is_some() {
                    "accept"
                } else {
                    "decline"
                };
                self.send(json!({"id":id,"result":{"decision":decision}}))
                    .await?;
            } else if method == "item/started" {
                let item = &p["item"];
                let kind = item["type"].as_str();
                let direct = matches!(kind, Some("commandExecution" | "fileChange"));
                if p["threadId"] == self.id
                    && p["turnId"] == active
                    && (direct || kind == Some("agentMessage"))
                    && !self.text.is_empty()
                {
                    msg_boundary = true;
                }
                if direct {
                    let key = identifier(&item["id"])?;
                    if p["threadId"] != self.id
                        || p["turnId"] != active
                        || items.len() >= 16
                        || items.insert(key.to_owned(), item.clone()).is_some()
                    {
                        return Err(Stale);
                    }
                }
            } else if method == "item/completed" {
                if p["threadId"] == self.id && p["turnId"] == active {
                    msg_boundary |= p["item"]["type"] == "agentMessage" && !self.text.is_empty();
                    if let Some(key) = p["item"]["id"].as_str() {
                        let _ = items.remove(key);
                        self.in_flight_direct_effects.remove(key);
                    }
                }
            } else if method == "item/agentMessage/delta" {
                if p["threadId"] != self.id || p["turnId"] != active {
                    return Err(Stale);
                }
                let id = p["itemId"].as_str();
                if let Some(id) = id {
                    msg_boundary |= active_msg_id.as_deref().is_some_and(|cur| cur != id);
                    active_msg_id = Some(id.to_owned());
                }
                self.push_delta(&p["delta"], &mut msg_boundary)?;
            } else if method == "turn/completed" {
                if p["threadId"] != self.id || p["turn"]["id"] != active {
                    return self.transport_failure(Stale);
                }
                match p["turn"]["status"].as_str() {
                    Some("completed") => {}
                    Some("interrupted") => return self.transport_failure(Stale),
                    Some("failed") => {
                        let err = &p["turn"]["error"];
                        let reason = retry
                            .last
                            .filter(|_| err.is_null())
                            .unwrap_or_else(|| service_error(err));
                        return self.transport_failure(reason);
                    }
                    _ => return self.transport_failure(AgentError::Incompatible),
                }
                if let Some((_, id)) = pending {
                    self.steering.push((id, SteerDisposition::Unknown));
                }
                return Ok(());
            } else if method == "error" {
                if p["threadId"] != self.id
                    || p.get("turnId")
                        .is_none_or(|id| !id.is_null() && *id != active)
                {
                    return self.transport_failure(Stale);
                }
                retry.record(service_error(&p["error"]), p["willRetry"] == true);
            }
        }
    }

    pub(super) async fn exec_turn(&mut self, prompt: &str) -> Result<()> {
        self.check()?;
        let rendered = if self.turn == 1
            && let Some(payload) = &self.prompt_payload
            && payload.system_instructions.is_some()
        {
            payload.format_turn1_fallback(prompt)
        } else {
            prompt.to_owned()
        };
        self.pipe.exec_prompt(&rendered).await?;
        let mut msg_boundary = false;
        loop {
            let event = self.pipe.read().await?;
            match event["type"].as_str() {
                Some("item.completed") if event["item"]["type"] == "agent_message" => {
                    self.push_delta(&event["item"]["text"], &mut msg_boundary)?;
                    if !self.text.is_empty() {
                        msg_boundary = true;
                    }
                }
                Some("turn.completed") => return Ok(()),
                Some("turn.failed" | "error") => return Err(Unavailable),
                _ => {}
            }
        }
    }
}
