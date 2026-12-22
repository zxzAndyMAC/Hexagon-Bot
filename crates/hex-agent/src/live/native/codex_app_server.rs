use super::{session::*, *};
use hex_core::{SessionPermissionMode as Mode, ToolRiskClass as Risk};
use serde_json::json;

pub(super) fn configure(command: &mut Command, selection: &[String]) {
    command.args(["app-server", "--listen", "stdio://"]);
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

fn approval(mode: Mode) -> Value {
    match mode {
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

const RELAY_PROVIDER: &str = "hex_relay";

fn verify_relay_thread(binding: &NativeBinding, model: &str, result: &Value) -> Result<()> {
    let policy = &result["sandbox"];
    let expected = sandbox(binding);
    let root = binding.root.to_str().ok_or(Stale)?;
    if model.trim().is_empty()
        || result["model"].as_str() != Some(model)
        || result["modelProvider"] != RELAY_PROVIDER
        || result["cwd"].as_str() != Some(root)
        || result["approvalPolicy"] != approval(binding.mode())
        || !policy.is_object()
        || expected
            .as_object()
            .ok_or(Stale)?
            .iter()
            .any(|(key, value)| policy.get(key) != Some(value))
        || (binding.mode() == Mode::ReadOnlyPlan
            && policy
                .get("writableRoots")
                .is_some_and(|roots| !roots.as_array().is_some_and(Vec::is_empty)))
    {
        return Err(Stale);
    }
    Ok(())
}

fn input(text: &str) -> Value {
    json!([{"type":"text","text":text,"text_elements":[]}])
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
            if matches!(v["method"].as_str(), Some("configWarning" | "error"))
                && self.host().codex_relay_model()?.is_some()
            {
                return Err(Stale);
            }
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
        let mut params = json!({
            "cwd":binding.root, "approvalPolicy":approval(mode),
            "sandbox":if mode == Mode::ReadOnlyPlan {"read-only"} else {"workspace-write"}
        });
        if let Some((path, _)) = &binding.ade {
            params["config"] = json!({"mcp_servers":{"ade":{"command":path,"args":[]}}});
        }
        let method = if let Some(id) = resume {
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            "thread/start"
        };
        let rpc = self.request(method, params).await?;
        let result = self.response(rpc).await?;
        let id = identifier(&result["thread"]["id"])?;
        if let Some(model) = self.host().codex_relay_model()? {
            verify_relay_thread(self.binding(), model, &result)?;
        }
        let policy = &result["sandbox"];
        if resume.is_some_and(|expected| expected != id)
            || result
                .get("cwd")
                .is_some_and(|v| v.as_str() != self.binding().root.to_str())
            || result
                .get("approvalPolicy")
                .is_some_and(|v| *v != approval(mode))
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
        let rpc = self.request("turn/start", json!({
            "threadId":self.id, "cwd":self.binding().root,"input":input(&turn.prompt),
            "approvalPolicy":approval(self.binding().mode()),"sandboxPolicy":sandbox(self.binding())
        })).await?;
        let result = self.response(rpc).await?;
        let active = identifier(&result["turn"]["id"])?;
        let mut pending: Option<(u64, String)> = None;
        let mut items = std::collections::HashMap::<String, Value>::new();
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
                frame = self.read() => frame?,
            };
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
                let floor = match method {
                    "item/commandExecution/requestApproval" => Risk::CommandExec,
                    "item/fileChange/requestApproval" => Risk::WorkspaceWrite,
                    _ => {
                        self.send(json!({"id":id,"error":{"code":-32601,"message":"Unsupported"}}))
                            .await?;
                        continue;
                    }
                };
                // Approval frames can contain only an item ID. Bind the
                // previously observed operation, never a reason string alone.
                let item = p["itemId"].as_str().and_then(|key| items.remove(key));
                let allow = if let Some(item) = item {
                    p["threadId"] == self.id
                        && p["turnId"] == active
                        && p["grantRoot"].is_null()
                        && matches!(
                            (floor, item["type"].as_str()),
                            (Risk::CommandExec, Some("commandExecution"))
                                | (Risk::WorkspaceWrite, Some("fileChange"))
                        )
                        && self
                            .permit(id, &json!({"item":item,"request":v}), floor)
                            .await?
                } else {
                    false
                };
                let decision = if allow { "accept" } else { "decline" };
                self.send(json!({"id":id,"result":{"decision":decision}}))
                    .await?;
            } else if method == "item/started" {
                let item = &p["item"];
                if matches!(
                    item["type"].as_str(),
                    Some("commandExecution" | "fileChange")
                ) {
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
                if p["threadId"] == self.id
                    && p["turnId"] == active
                    && let Some(key) = p["item"]["id"].as_str()
                {
                    let _ = items.remove(key);
                }
            } else if method == "item/agentMessage/delta" {
                if p["threadId"] != self.id || p["turnId"] != active {
                    return Err(Stale);
                }
                self.delta(&p["delta"])?;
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
        self.pipe.exec_prompt(prompt).await?;
        loop {
            let event = self.pipe.read().await?;
            match event["type"].as_str() {
                Some("item.completed") if event["item"]["type"] == "agent_message" => {
                    self.delta(&event["item"]["text"])?;
                }
                Some("turn.completed") => return Ok(()),
                Some("turn.failed" | "error") => return Err(Unavailable),
                _ => {}
            }
        }
    }
}

pub(super) fn relay(
    cmd: &mut Command,
    home: &Path,
    url: &str,
    relay: &inference_relay::Relay,
) -> Result<()> {
    use std::{fs, io::Write, os::unix::fs::DirBuilderExt};
    let dir = home.join(".codex");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(Denied),
        _ => {}
    }
    let meta = dir.symlink_metadata().map_err(|_| Denied)?;
    if !meta.is_dir()
        || meta.mode() & 0o777 != 0o700
        || dir.canonicalize().map_err(|_| Denied)? != dir
    {
        return Err(Denied);
    }
    // Never follow or truncate a link left by the previous confined process.
    let tmp = dir.join(".config.next");
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|_| Denied)?;
    let config = format!(
        r#"model = "{}"
model_provider = "{RELAY_PROVIDER}"
[model_providers.{RELAY_PROVIDER}]
name = "Hexagon"
base_url = "{url}/v1"
wire_api = "responses"
env_key = "HEX_RELAY_TOKEN"
request_max_retries = 0
stream_max_retries = 0
"#,
        relay.scope.model
    );
    if file.metadata().map_err(|_| Denied)?.mode() & 0o777 != 0o600
        || file.write_all(config.as_bytes()).is_err()
        || fs::rename(&tmp, dir.join("config.toml")).is_err()
    {
        let _ = fs::remove_file(tmp);
        return Err(Denied);
    }
    cmd.env("CODEX_HOME", dir)
        .env("HEX_RELAY_TOKEN", relay.token.as_str());
    Ok(())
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
        assert_eq!(command.get_args().skip(3).collect::<Vec<_>>(), expected);
    }
}
