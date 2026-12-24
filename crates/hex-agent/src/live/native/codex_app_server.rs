use super::{session::*, *};
use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
use serde_json::json;

pub(super) fn configure(command: &mut Command, selection: &[String]) {
    command.args([
        "app-server",
        "--listen",
        "stdio://",
        "--disable",
        "plugins",
        "--disable",
        "apps",
    ]);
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

fn approval(binding: &NativeBinding) -> Value {
    match binding.mode() {
        Mode::ReadOnlyPlan if !binding.workspace_bound => json!("never"),
        Mode::ReadOnlyPlan | Mode::ControlledApproval => json!("untrusted"),
        Mode::WorkspaceAuto => json!("on-request"),
        Mode::FullAutonomy => json!({"granular":{
            "sandbox_approval":true, "rules":true, "skill_approval":true,
            "request_permissions":true, "mcp_elicitations":true
        }}),
    }
}

fn sandbox(binding: &NativeBinding) -> Value {
    if binding.mode() == Mode::ReadOnlyPlan {
        json!({"type":"readOnly","networkAccess":false})
    } else {
        json!({
            "type":"workspaceWrite","writableRoots":[binding.root],
            "networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true
        })
    }
}

fn input(text: &str) -> Value {
    json!([{"type":"text","text":text,"text_elements":[]}])
}

fn obj_all(v: &Value, f: impl Fn(&str, &Value) -> bool) -> bool {
    v.is_null()
        || v.as_object()
            .is_some_and(|m| m.iter().all(|(k, x)| f(k, x)))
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
                    self.send(
                        json!({"id":v["id"],"error":{"code":-32601,"message":"Unavailable"}}),
                    )
                    .await?;
                }
                continue;
            }
            if v["id"] != id || v.get("error").is_some() || !v["result"].is_object() {
                return Err(AgentError::Incompatible);
            }
            return Ok(v["result"].take());
        }
    }

    pub(super) async fn codex_open(&mut self, resume: Option<&str>) -> Result<()> {
        let init = self.request("initialize", json!({
            "clientInfo":{"name":"hexagon","title":"Hexagon","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        })).await?;
        self.response(init).await?;
        self.send(json!({"method":"initialized","params":{}}))
            .await?;
        let binding = self.binding();
        let mode = binding.mode();
        let expected_approval = approval(binding);
        let mut params = json!({
            "cwd":binding.root, "approvalPolicy":expected_approval,
            "sandbox":if mode == Mode::ReadOnlyPlan {"read-only"} else {"workspace-write"}
        });
        if let Some((path, _)) = &binding.ade {
            params["config"] = json!({"mcp_servers":{"ade":{"command":path,"args":[]}}});
        }
        let method = if let Some(id) = resume {
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            if let Some(sys) = self
                .prompt_payload
                .as_ref()
                .and_then(|p| p.system_instructions.as_deref())
            {
                params["developerInstructions"] = json!(sys);
            }
            "thread/start"
        };
        let rpc = self.request(method, params).await?;
        let result = self.response(rpc).await?;
        let id = identifier(&result["thread"]["id"])?;
        let policy = &result["sandbox"];
        if resume.is_some_and(|expected| expected != id)
            || result
                .get("cwd")
                .is_some_and(|v| v.as_str() != self.binding().root.to_str())
            || result
                .get("approvalPolicy")
                .is_some_and(|v| *v != approval(self.binding()))
            || !policy.is_null()
                && (policy["type"] != sandbox(self.binding())["type"]
                    || policy["networkAccess"] == true
                    || policy["writableRoots"].as_array().is_some_and(|paths| {
                        paths
                            .iter()
                            .any(|root| root.as_str() != self.binding().root.to_str())
                    }))
        {
            return Err(Stale);
        }
        self.id = id.into();
        Ok(())
    }

    pub(super) async fn codex_turn(&mut self, turn: &mut NativeTurn) -> Result<()> {
        let mut params = json!({
            "threadId":self.id, "cwd":self.binding().root,"input":input(&turn.prompt),
            "approvalPolicy":approval(self.binding()),"sandboxPolicy":sandbox(self.binding())
        });
        if let Some(extra) = self
            .prompt_payload
            .as_ref()
            .and_then(|p| p.codex_additional_context_json())
        {
            params["additionalContext"] = extra;
        }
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
            if v["method"] == "item/completed"
                && v["params"]["threadId"] == self.id
                && v["params"]["turnId"] == active
                && let Some(key) = v["params"]["item"]["id"].as_str()
                && self.in_flight_direct_effects.remove(key)
                && !matches!(
                    v["params"]["item"]["status"].as_str(),
                    Some("failed" | "cancelled" | "declined")
                )
            {
                self.host().on_direct_effect_settled(key);
            }
            if let Err(err) = self.check() {
                if self.binding_ok().is_ok() {
                    for _ in 0..64 {
                        let Ok(Ok(rem)) =
                            tokio::time::timeout(Duration::from_millis(50), self.pipe.read()).await
                        else {
                            break;
                        };
                        if rem["method"] == "item/completed"
                            && rem["params"]["threadId"] == self.id
                            && rem["params"]["turnId"] == active
                            && let Some(key) = rem["params"]["item"]["id"].as_str()
                            && self.in_flight_direct_effects.remove(key)
                            && !matches!(
                                rem["params"]["item"]["status"].as_str(),
                                Some("failed" | "cancelled" | "declined")
                            )
                        {
                            self.host().on_direct_effect_settled(key);
                        }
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
            if let Some(id) = v.get("id") {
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
                if p["threadId"] == self.id
                    && p["turnId"] == active
                    && matches!(
                        kind,
                        Some("commandExecution" | "fileChange" | "agentMessage")
                    )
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
                if let Some(id) = id
                    && active_msg_id.as_deref().is_some_and(|cur| cur != id)
                {
                    msg_boundary = true;
                }
                self.push_delta(&p["delta"], &mut msg_boundary)?;
                if let Some(id) = id {
                    active_msg_id = Some(id.to_owned());
                }
            } else if method == "turn/completed" {
                if p["threadId"] != self.id
                    || p["turn"]["id"] != active
                    || p["turn"]["status"] != "completed"
                {
                    return Err(Stale);
                }
                if let Some((_, id)) = pending {
                    self.steering.push((id, SteerDisposition::Unknown));
                }
                return Ok(());
            } else if method == "error" {
                return Err(Unavailable);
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

#[test]
fn config_without_model_is_not_a_model_id() {
    let effort = r#"model_reasoning_effort="max""#;
    for (selection, expected) in [
        (vec!["--config", effort], vec!["--config", effort]),
        (
            vec!["--model", "fixture", "--config", effort],
            vec!["--config", r#"model="fixture""#, "--config", effort],
        ),
    ] {
        let mut command = Command::new("codex");
        configure(
            &mut command,
            &selection.into_iter().map(str::to_owned).collect::<Vec<_>>(),
        );
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            &args[..7],
            &[
                "app-server",
                "--listen",
                "stdio://",
                "--disable",
                "plugins",
                "--disable",
                "apps"
            ]
        );
        assert_eq!(&args[7..], expected.as_slice());
    }
}
