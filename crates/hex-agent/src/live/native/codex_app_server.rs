use super::{session::*, *};
use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
use serde_json::json;

pub(super) fn configure(command: &mut Command, selection: &[String]) {
    command.args(["app-server", "--listen", "stdio://"]);
    command.args(["--disable", "plugins", "--disable", "apps"]);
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

fn same_root(actual: &Value, expected: &Path) -> bool {
    actual
        .as_str()
        .map(Path::new)
        .is_some_and(|p| p.is_absolute() && (p == expected || p.canonicalize().is_ok_and(|real| real == expected)))
}

fn service_error(error: &Value) -> AgentError {
    if error["codexErrorInfo"] == "contextWindowExceeded" {
        AgentError::TooLarge
    } else {
        Unavailable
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

fn obj_all(v: &Value, f: impl Fn(&str, &Value) -> bool) -> bool {
    v.is_null() || v.as_object().is_some_and(|m| m.iter().all(|(k, x)| f(k, x)))
}

fn has_additional_permissions(v: &Value) -> bool {
    let ea = |x: &Value| x.is_null() || x.as_array().is_some_and(Vec::is_empty);
    !obj_all(v, |k, x| match k {
        "fileSystem" => obj_all(x, |fk, fv| match fk {
            "read" | "write" | "entries" => ea(fv),
            "globScanMaxDepth" => fv.is_null(),
            _ => false,
        }),
        "network" => obj_all(x, |nk, nv| nk == "enabled" && (nv.is_null() || nv == false)),
        _ => false,
    })
}

fn is_readonly_command_actions(params: &Value, item: &Value) -> bool {
    let (pa, ia) = (&params["commandActions"], &item["commandActions"]);
    if !(pa.is_null() || pa.is_array()) || !(ia.is_null() || ia.is_array()) {
        return false;
    }
    if pa.as_array().is_some_and(Vec::is_empty) {
        return false;
    }
    let sub = !params["approvalId"].is_null() && params["approvalId"].as_str() != Some("");
    let pc = params["command"].as_str().filter(|s| !s.is_empty());
    let ic = item["command"].as_str().filter(|s| !s.is_empty());
    if pc.or(ic).is_some_and(super::gemini::status_probe) && (pc.is_none() || ic.is_none() || pc == ic) {
        return true;
    }
    if sub && pa.is_null() && pc.is_some() && pc != ic {
        return false;
    }
    let mut non_empty = 0usize;
    let ok = [pa, ia]
        .into_iter()
        .filter_map(|v| v.as_array().filter(|a| !a.is_empty()))
        .all(|arr| {
            non_empty += 1;
            arr.iter()
                .all(|a| matches!(a["type"].as_str(), Some("read" | "listFiles" | "search")))
        });
    ok && non_empty > 0
}

impl<H: NativeHost> Run<'_, H> {
    fn settle_tool(&mut self, v: &Value, active: &str) -> Result<()> {
        let p = &v["params"];
        if v["method"] == "item/completed"
            && p["threadId"] == self.id
            && p["turnId"] == active
            && let Some(key) = p["item"]["id"].as_str()
        {
            let status = p["item"]["status"].as_str();
            let exit = p["item"]["exitCode"].as_i64().unwrap_or(0);
            if self.in_flight_direct_effects.remove(key) && status == Some("completed") && exit == 0 {
                self.host().on_direct_effect_settled(key);
            }
            if matches!(status, Some("completed" | "failed")) {
                self.host().on_tool_result(key, status == Some("failed") || exit != 0)?;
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

    async fn response(&mut self, id: u64) -> Result<Value> {
        loop {
            let mut v = self.read().await?;
            if v.get("method").is_some() {
                if v.get("id").is_some() {
                    self.send(json!({"id":v["id"],"error":{"code":-32601,"message":"Unavailable"}}))
                        .await?;
                }
                continue;
            }
            if v["id"] != id {
                return Err(AgentError::Incompatible);
            }
            if let Some(error) = v.get("error") {
                let code = error["code"].as_i64().ok_or(AgentError::Incompatible)?;
                if code == -32601 || !error["message"].is_string() || v.get("result").is_some() {
                    return Err(AgentError::Incompatible);
                }
                let reason = service_error(&error["data"]);
                if self.turn > 0 {
                    return self.codex_failure(reason);
                }
                return Err(reason);
            }
            if !v["result"].is_object() {
                return Err(AgentError::Incompatible);
            }
            return Ok(v["result"].take());
        }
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
        self.response(init).await?;
        self.send(json!({"method":"initialized","params":{}})).await?;
        let binding = self.binding();
        let mode = binding.mode();
        let expected_approval = approval(binding);
        let mut params = json!({
            "cwd":binding.root, "approvalPolicy":expected_approval,
            "sandbox":if mode == Mode::ReadOnlyPlan {"read-only"} else {"workspace-write"}
        });
        if mode != Mode::ReadOnlyPlan {
            params["config"]["sandbox_workspace_write"] = json!({
                "exclude_tmpdir_env_var":true,"exclude_slash_tmp":true,"network_access":false
            });
        }
        if let Some((path, _)) = &binding.ade {
            params["config"]["mcp_servers"] = json!({"ade":{"command":path,"args":[]}});
        }
        let method = if let Some(id) = resume {
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            let sys = self
                .prompt_payload
                .as_ref()
                .and_then(|p| p.system_instructions.as_deref());
            if binding.workspace_bound {
                params["developerInstructions"] = json!(format!(
                    "{}\nDo not create, modify, rename or delete .hexagon/** workspace metadata.",
                    sys.unwrap_or_default()
                ));
            } else if let Some(sys) = sys {
                params["developerInstructions"] = json!(sys);
            }
            "thread/start"
        };
        let rpc = self.request(method, params).await?;
        let result = self.response(rpc).await?;
        let id = identifier(&result["thread"]["id"])?;
        let binding = self.binding();
        if resume.is_some_and(|old| old != id)
            || result.get("cwd").is_some_and(|v| !same_root(v, &binding.root))
            || result.get("approvalPolicy").is_some_and(|v| *v != expected_approval)
        {
            return Err(Stale);
        }
        if let Some(policy) = result.get("sandbox") {
            let expected = binding.codex_sandbox();
            for key in ["type", "networkAccess", "excludeTmpdirEnvVar", "excludeSlashTmp"] {
                if policy[key] != expected[key] {
                    return Err(Stale);
                }
            }
            let allowed = expected["writableRoots"].as_array();
            if !policy["writableRoots"].is_null() {
                for root in policy["writableRoots"].as_array().ok_or(Stale)? {
                    let roots = allowed.ok_or(Stale)?;
                    if !roots
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|p| same_root(root, Path::new(p)))
                    {
                        return Err(Stale);
                    }
                }
            }
        }
        self.id = id.into();
        Ok(())
    }

    pub(super) async fn codex_turn(&mut self, turn: &mut NativeTurn) -> Result<()> {
        let mut params = json!({
            "threadId":self.id, "cwd":self.binding().root,"input":input(&turn.prompt),
            "approvalPolicy":approval(self.binding()),"sandboxPolicy":self.binding().codex_sandbox()
        });
        turn.append_images(&mut params["input"], NativeProtocol::CodexAppServer, true)?;
        let rpc = self.request("turn/start", params).await?;
        let result = self.response(rpc).await?;
        let active = identifier(&result["turn"]["id"])?;
        let mut pending: Option<(u64, String)> = None;
        let mut items = std::collections::HashMap::<String, Value>::new();
        let mut active_msg_id: Option<String> = None;
        let mut msg_boundary = false;
        let mut listen = true;
        loop {
            let v = tokio::select! {
                biased;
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
                        let Ok(Ok(rem)) = tokio::time::timeout(Duration::from_millis(50), self.pipe.read()).await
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
            if matches!(method, "item/started" | "item/completed") {
                self.tool_observed |= !matches!(
                    p["item"]["type"].as_str(),
                    Some("userMessage" | "reasoning" | "agentMessage" | "plan")
                );
            }
            if let Some(id) = v.get("id") {
                self.tool_observed = true;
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
                    if p["threadId"] == self.id && p["turnId"] == active && no_escalation && type_ok {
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
                let decision = if approved_risk.is_some() { "accept" } else { "decline" };
                self.send(json!({"id":id,"result":{"decision":decision}})).await?;
            } else if method == "item/started" {
                let item = &p["item"];
                let kind = item["type"].as_str();
                if p["threadId"] == self.id
                    && p["turnId"] == active
                    && matches!(kind, Some("commandExecution" | "fileChange" | "agentMessage"))
                    && !self.text.is_empty()
                {
                    msg_boundary = true;
                }
                if matches!(kind, Some("commandExecution" | "fileChange")) {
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
                    if p["item"]["type"].as_str() == Some("agentMessage") && !self.text.is_empty() {
                        msg_boundary = true;
                    }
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
                    return self.codex_failure(Stale);
                }
                match p["turn"]["status"].as_str() {
                    Some("completed") => {}
                    Some("failed" | "interrupted") => {
                        return self.codex_failure(service_error(&p["turn"]["error"]));
                    }
                    _ => return self.codex_failure(AgentError::Incompatible),
                }
                if let Some((_, id)) = pending {
                    self.steering.push((id, SteerDisposition::Unknown));
                }
                return Ok(());
            } else if method == "error" {
                if p.get("threadId").is_some_and(|id| *id != self.id)
                    || p.get("turnId").is_some_and(|id| *id != active)
                {
                    return self.codex_failure(Stale);
                }
                if p["willRetry"] != true {
                    return self.codex_failure(service_error(&p["error"]));
                }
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
