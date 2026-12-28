//! Headless plan mode alone can auto-approve exit_plan_mode and start execution.
use super::*;
use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    io::Write,
};

const DENY_TOOLS: &[u8] = b"[[rule]]\ntoolName = \"*\"\ndecision = \"deny\"\npriority = 999\n";

/// Keep the additional policy outside the empty workspace until group cleanup.
pub(in crate::live) struct Policy(PathBuf);

impl Policy {
    pub(super) fn attach(cmd: &mut Command, mode: SessionPermissionMode) -> Result<Self> {
        Self::attach_in(cmd, mode, &std::env::temp_dir())
    }

    pub(super) fn attach_in(
        cmd: &mut Command,
        mode: SessionPermissionMode,
        root: &Path,
    ) -> Result<Self> {
        if mode == SessionPermissionMode::ReadOnlyPlan {
            let permissions = root.metadata().map_err(|_| Denied)?.mode();
            // --policy splits on commas. Shared directories must protect the entry.
            if !root.is_absolute()
                || root.to_str().ok_or(Denied)?.contains(',')
                || (permissions & 0o022 != 0 && permissions & 0o1000 == 0)
            {
                return Err(Denied);
            }
            let nonce = RandomState::new().hash_one(std::process::id());
            let path = root.join(format!("hex-gemini-{nonce:016x}.toml"));
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .mode(0o400)
                .open(&path)
                .map_err(|_| Denied)?;
            let policy = Self(path);
            file.write_all(DENY_TOOLS).map_err(|_| Denied)?;
            if file.metadata().map_err(|_| Denied)?.mode() & 0o777 != 0o400 {
                return Err(Denied);
            }
            cmd.arg("--policy").arg(&policy.0);
            Ok(policy)
        } else {
            Err(Denied)
        }
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

use super::session::{
    AcpRejectionReason, NativeBinding, NativeHost, NativeProtocol, NativeTurn, Run, acp_identifier,
    identifier,
};
use crate::wire::{Acp, Phase};
use hex_core::{SessionPermissionMode, ToolRiskClass};
use serde_json::json;

pub(super) fn status_probe(cmd: &str) -> bool {
    let args: Vec<_> = cmd.split_ascii_whitespace().collect();
    matches!(
        args.as_slice(),
        ["git" | "/usr/bin/git", "status", "--short" | "-s"]
            | ["git" | "/usr/bin/git", "-C", _, "status", "--short" | "-s"]
    ) && cmd
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" ./_-".contains(&b))
}

pub(super) fn configure(command: &mut Command, binding: &NativeBinding) -> Result<Option<Policy>> {
    if binding.protocol == NativeProtocol::GeminiAcp {
        command.args([
            "--acp",
            "--approval-mode",
            "default",
            "--extensions",
            "none",
        ]);
        if !binding.workspace_bound {
            return Ok(Some(Policy::attach_in(
                command,
                binding.mode(),
                &binding.private_home,
            )?));
        }
    } else {
        command.arg("acp");
        if binding.mode() == SessionPermissionMode::ReadOnlyPlan {
            command.arg("--sandbox");
        }
        command.args(["--log-file", "/dev/null"]);
    }
    binding.add_dirs(command);
    Ok(None)
}

fn frame(io: Outbound) -> Result<Value> {
    let Outbound::Rpc(line) = io else {
        return Err(Denied);
    };
    serde_json::from_slice(&line).map_err(|_| AgentError::InvalidFrame)
}

pub(super) fn acp_failure(update: &Value, red: &SecretRedactor) -> Option<String> {
    let raw = &update["rawOutput"];
    let code = ["exit_code", "exitCode"]
        .into_iter()
        .filter_map(|k| raw.get(k))
        .filter(|v| !v.is_null())
        .map(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .find(|c| *c != Some(0));
    if code.is_none() && update["status"] != "failed" {
        return None;
    }
    let mut tail = red.redact_for_diagnostic(
        raw["output"]
            .as_str()
            .or_else(|| raw["stderr"].as_str())
            .unwrap_or(""),
    );
    tail.retain(|c| !c.is_control() || c == '\n');
    let tail = &tail[tail.ceil_char_boundary(tail.len().saturating_sub(320))..];
    let label = match code {
        Some(Some(n)) => format!("exit_code={n}"),
        Some(None) => "Invalid exit_code".into(),
        None => "Execution failed".into(),
    };
    Some(format!("{label} {tail}").trim().into())
}

#[test]
fn v45_completed_nonzero_is_failure() {
    for key in ["exit_code", "exitCode"] {
        let update = json!({"status":"completed","rawOutput":{(key):1,"output":"ghp_1234567890abcdefghijklmnop\nfailed"}});
        let msg = acp_failure(&update, &SecretRedactor::new()).unwrap_or_default();
        assert!(msg.contains("exit_code=1") && !msg.contains("ghp_") && msg.contains("failed"));
    }
}

const MAX_ACP_CALLS: usize = 2048;

#[derive(PartialEq)]
enum AcpCall {
    Pending,
    Retired,
}

pub(super) struct PersistentAcp {
    pub(super) image: bool,
    wire: Acp,
    used_calls: HashMap<String, AcpCall>,
    prompt: Value,
    meta_append_supported: bool,
    resumed: bool,
}

fn acp_option<'a>(options: &'a [Value], kind: &str) -> Option<&'a str> {
    let mut ids = options
        .iter()
        .filter(|o| o["kind"] == kind)
        .filter_map(|o| acp_identifier(&o["optionId"]).ok());
    let id = ids.next()?;
    // An ID shared with any other option could select a persistent grant or denial.
    (ids.next().is_none() && options.iter().filter(|o| o["optionId"] == id).count() == 1)
        .then_some(id)
}

// ACP permits an empty acknowledgement. Any explicit mode echo has to agree.
pub(super) fn valid_mode_ack(result: &Value, mode: &str) -> bool {
    result.is_object()
        && result.get("currentModeId").is_none_or(|v| v == mode)
        && result.get("modeId").is_none_or(|v| v == mode)
        && result
            .get("modes")
            .is_none_or(|m| m["currentModeId"] == mode)
}

const NO_ARTIFACTS: &str = "Read only. Do not create files, including implementation_plan.md or other artifacts in $HOME, <appDataDir>/brain/ or outside the workspace. Present plans directly in your reply. Never link file:// paths outside the workspace.";
impl NativeBinding {
    fn agy_plan(&self) -> bool {
        self.workspace_bound
            && self.protocol == NativeProtocol::AgyAcp
            && self.mode() == SessionPermissionMode::ReadOnlyPlan
    }

    pub(super) fn acp_floor(&self, call: &Value) -> ToolRiskClass {
        match call["kind"].as_str() {
            Some("read" | "search") => ToolRiskClass::ReadOnlyProbe,
            Some("edit" | "move") => ToolRiskClass::WorkspaceWrite,
            Some("execute")
                if [
                    "command",
                    "cmd",
                    "CommandLine",
                    "commandLine",
                    "command_line",
                ]
                .iter()
                .any(|k| call["rawInput"][*k].as_str().is_some_and(status_probe)) =>
            {
                ToolRiskClass::ReadOnlyProbe
            }
            Some("execute") => ToolRiskClass::CommandExec,
            Some("delete") => ToolRiskClass::DestructiveMutation,
            Some("other" | "mcp") if call["name"].as_str().is_some_and(|n| self.ade_control(n)) => {
                ToolRiskClass::ReadOnlyProbe
            }
            _ => ToolRiskClass::ExternalSideEffect,
        }
    }
    pub(super) fn acp_writable(&self, call: &Value, floor: ToolRiskClass) -> bool {
        let locations = call["locations"].as_array().map_or(&[][..], Vec::as_slice);
        if call["kind"] == "edit" {
            let mut targets = [
                "file_path",
                "path",
                "Path",
                "FilePath",
                "filePath",
                "file",
                "TargetFile",
                "targetFile",
                "target_file",
                "absolutePath",
                "absolute_path",
                "AbsolutePath",
                "directory",
                "Directory",
            ]
            .iter()
            .filter_map(|k| call["rawInput"].get(k))
            .filter(|v| !v.is_null())
            .chain(locations.iter().map(|l| &l["path"]))
            .peekable();
            (targets.peek().is_some() || self.may_mutate(floor, None))
                && targets.all(|target| self.may_mutate(floor, target.as_str()))
        } else {
            self.may_mutate(floor, None)
        }
    }
}

impl<H: NativeHost> Run<'_, H> {
    async fn handshake_response(&mut self, id: u64) -> Result<Value> {
        loop {
            let v = self.read().await?;
            if v["jsonrpc"] != "2.0" {
                return Err(AgentError::Incompatible);
            }
            if v.get("method").is_none() {
                if v["id"] != id {
                    return Err(Stale);
                }
                return Ok(v);
            }
            // No permission requests while loading a transcript. Do not
            // forward replayed text or tool events to the next turn.
            if let Some(id) = v.get("id") {
                self.send(json!({"jsonrpc":"2.0","id":id,
                    "result":{"outcome":{"outcome":"cancelled"}}}))
                    .await?;
            }
        }
    }

    pub(super) async fn acp_open(
        &mut self,
        resume: Option<&str>,
        acp_model: Option<&str>,
    ) -> Result<PersistentAcp> {
        let (session, init) = self.host().open_acp(AcpBackend {
            initialize_id: 1,
            load_session: resume.map(str::to_owned),
        })?;
        if session.dispatch().token.session_id != self.binding().session
            || session.dispatch().token.bot_id != self.binding().subject
            || !session.awaiting_initialize()
        {
            return Err(Denied);
        }
        let Protocol::Acp(mut wire) = session.protocol else {
            return Err(Denied);
        };
        if wire.session.as_deref() != resume {
            return Err(Stale);
        }
        self.send(frame(init)?).await?;
        let result = self.handshake_response(1).await?;
        let image = result["result"]["agentCapabilities"]["promptCapabilities"]["image"] == true;
        let supports_meta_append =
            result["result"]["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"]
                .as_bool()
                == Some(true);
        let mut harness = crate::harness::Harness::default();
        let (_, next) = wire.receive(&result, "", &mut harness, self.guard())?;
        let mut open = frame(next.ok_or(Denied)?)?;
        let cwd = open["params"]["cwd"].as_str().ok_or(Denied)?;
        if Path::new(cwd).canonicalize().map_err(|_| Stale)? != self.binding().root {
            return Err(Stale);
        }
        open["params"]["cwd"] = json!(self.binding().root);
        if let Some((path, _)) = &self.binding().ade {
            // stdio is ACP v1's mandatory MCP transport. Never advertise fs/terminal.
            open["params"]["mcpServers"] = json!([{
                "name":"ade","command":path,"args":[],"env":[]
            }]);
        }
        if resume.is_none() && supports_meta_append {
            let sys = self
                .prompt_payload
                .as_ref()
                .and_then(|p| p.system_instructions.as_deref());
            if self.binding().agy_plan() {
                open["params"]["_meta"]["antigravity"]["systemPrompt"]["append"] =
                    json!(format!("{}\n{NO_ARTIFACTS}", sys.unwrap_or_default()));
            } else if let Some(sys) = sys {
                open["params"]["_meta"]["antigravity"]["systemPrompt"]["append"] = json!(sys);
            }
        }
        self.send(open).await?;
        let result = self.handshake_response(2).await?;
        let (_, next) = wire.receive(&result, "", &mut harness, self.guard())?;
        if wire.phase != Phase::Prompt {
            return Err(Denied);
        }
        self.id = identifier(&json!(wire.session))?.to_owned();
        let r = &result["result"];
        if self.binding().protocol == NativeProtocol::AgyAcp
            && let Some(model) = acp_model
            && model != "default"
            && r.get("models").is_some()
            && r["models"]["currentModelId"] != model
        {
            let id = wire.steer.reserve_id()?;
            self.send(json!({"jsonrpc":"2.0","id":id,"method":"session/set_model","params":{"sessionId":self.id,"modelId":model}})).await?;
            self.check_setting(id, None).await?;
        }
        // Agy plan mode grants access to a private artifact directory outside the workspace.
        let mode = "default";
        let needs_switch = r["modes"]["currentModeId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Denied)?
            != mode;
        if needs_switch
            && r["modes"]["availableModes"]
                .as_array()
                .is_some_and(|m| m.iter().any(|v| v == mode || v["id"] == mode))
        {
            let id = wire.steer.reserve_id()?;
            self.send(json!({"jsonrpc":"2.0","id":id,"method":"session/set_mode","params":{"sessionId":self.id,"modeId":mode}})).await?;
            self.check_setting(id, Some(mode)).await?;
        } else if needs_switch {
            return Err(Denied);
        }
        Ok(PersistentAcp {
            image,
            wire,
            used_calls: HashMap::new(),
            prompt: frame(next.ok_or(Denied)?)?,
            meta_append_supported: supports_meta_append,
            resumed: resume.is_some(),
        })
    }

    async fn check_setting(&mut self, id: u64, mode: Option<&str>) -> Result<()> {
        let response = self.handshake_response(id).await?;
        if response.get("error").is_some()
            || response.get("result").is_none()
            || mode.is_some_and(|m| !valid_mode_ack(&response["result"], m))
        {
            return Err(Denied);
        }
        Ok(())
    }
    // RPC IDs identify requests. ACP updates correlate only by session and
    // toolCallId, so a terminal ID must stay retired even on failure or reordering.
    fn settle_acp_update(
        &mut self,
        v: &Value,
        used: &mut HashMap<String, AcpCall>,
    ) -> Result<bool> {
        let p = &v["params"];
        let update = &p["update"];
        if v["jsonrpc"] != "2.0"
            || v["method"] != "session/update"
            || p["sessionId"] != self.id
            || update["sessionUpdate"] != "tool_call_update"
        {
            return Ok(false);
        }
        let Some(status @ ("completed" | "failed" | "cancelled")) = update["status"].as_str()
        else {
            return Ok(false);
        };
        let Ok(cid) = acp_identifier(&update["toolCallId"]) else {
            return Ok(false);
        };
        if used.len() >= MAX_ACP_CALLS && !used.contains_key(cid) {
            return Err(Denied);
        }
        if used.insert(cid.to_owned(), AcpCall::Retired) == Some(AcpCall::Pending) {
            let direct = self.in_flight_direct_effects.remove(cid);
            let error = acp_failure(update, self.guard());
            let completed = direct && status == "completed" && error.is_none();
            if direct && let Some(summary) = &error {
                self.host().on_failed_effect(cid, summary)?;
            }
            // As in Codex, settle the keyed write before the generic post hook consumes it.
            if completed {
                self.host().on_direct_effect_settled(cid);
            }
            if status != "cancelled" {
                self.host().on_tool_result(cid, error.is_some())?;
            }
            return Ok(completed);
        }
        Ok(false)
    }
    async fn acp_permission(
        &mut self,
        v: &Value,
        rejected_tool: &mut Option<AcpRejectionReason>,
        used: &mut HashMap<String, AcpCall>,
    ) -> Result<()> {
        let p = &v["params"];
        let call = &p["toolCall"];
        let id = &v["id"];
        let floor = self.binding().acp_floor(call);
        let options = p["options"].as_array().map_or(&[][..], Vec::as_slice);
        let location_only = (floor == ToolRiskClass::ReadOnlyProbe
            || (call["kind"] == "edit"
                && call["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|p| p["type"] == "diff" && p["newText"].is_string())
                })))
            && call["rawInput"].is_null()
            && call["locations"].as_array().is_some_and(|locations| {
                !locations.is_empty()
                    && locations
                        .iter()
                        .all(|l| l["path"].as_str().is_some_and(|s| !s.is_empty()))
            });
        let writable = self.binding().acp_writable(call, floor);
        *rejected_tool = None;
        let selected = if p["sessionId"] == self.id
            && let Ok(cid) = acp_identifier(&call["toolCallId"])
            // Reusing a pending ID makes any later completion ambiguous.
            && (used.len() < MAX_ACP_CALLS || used.contains_key(cid))
            && used.insert(cid.to_owned(), AcpCall::Retired).is_none()
            && (call["rawInput"].is_object() || location_only)
            && writable
            && let Some(allow) = acp_option(options, "allow_once")
            && let Some(risk) = self.permit_checked(id,p,floor,rejected_tool).await?
        {
            used.insert(cid.to_owned(), AcpCall::Pending);
            if risk != ToolRiskClass::ReadOnlyProbe {
                self.in_flight_direct_effects.insert(cid.to_owned());
            }
            Some(allow)
        } else if self.check().is_ok() {
            self.host()
                .on_acp_rejection(rejected_tool.get_or_insert_with(|| self.rejection(call)))?;
            acp_option(options, "reject_once")
        } else {
            None
        };
        let outcome = match selected {
            Some(option) => json!({"outcome":"selected","optionId":option}),
            None => json!({"outcome":"cancelled"}),
        };
        self.send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}))
            .await
    }

    fn settle_rejected_acp(
        &mut self,
        wire: &mut Acp,
        separate: &mut bool,
        approved_effects_completed: u32,
        reason: &AcpRejectionReason,
    ) -> Result<()> {
        // With committed receipts, an empty summary is more honest than a blanket rejection.
        if approved_effects_completed == 0 && self.text.trim().is_empty() {
            self.push_delta(&Value::String(reason.message()), separate)?;
        }
        wire.steer.expire_pending_into_settled();
        self.steering.extend(wire.steer.drain_settled());
        Ok(())
    }

    pub(super) async fn acp_turn(
        &mut self,
        turn: &mut NativeTurn,
        state: &mut PersistentAcp,
    ) -> Result<()> {
        let wire = &mut state.wire;
        // wire::Acp owns one prompt slot (id 3). Translate the external IDs so
        // delayed replies can never complete another prompt on this process.
        let id = if self.sequence == 0 {
            3
        } else {
            wire.steer.reserve_id()?
        };
        self.sequence = id;
        let mut prompt = state.prompt.clone();
        prompt["id"] = json!(id);
        let text = if !state.resumed
            && !state.meta_append_supported
            && self.turn == 1
            && let Some(payload) = &self.prompt_payload
            && payload.system_instructions.is_some()
        {
            payload.format_turn1_fallback(&turn.prompt)
        } else {
            turn.prompt.clone()
        };
        prompt["params"]["prompt"][0]["text"] =
            if self.binding().agy_plan() && (!state.meta_append_supported || state.resumed) {
                json!(format!("{NO_ARTIFACTS}\n{text}"))
            } else {
                json!(text)
            };
        turn.append_images(
            &mut prompt["params"]["prompt"],
            self.binding().protocol,
            state.image,
        )?;
        self.send(prompt).await?;
        let mut harness = crate::harness::Harness::default();
        let mut listen = wire.steer.capability() == SteerCapability::OverlappingPrompt;
        let mut deadline = None;
        let mut separate = false;
        let mut rejected_tool = None;
        let mut approved_effects_completed = 0u32;
        loop {
            let mut v = tokio::select! {
                biased;
                () = async {
                    if let Some(t) = deadline {
                        tokio::time::sleep_until(t).await;
                    }
                }, if deadline.is_some() => {
                    wire.steer.expire_pending_into_settled();
                    self.steering.extend(wire.steer.drain_settled());
                    deadline = None;
                    continue;
                }
                next = turn.steer.recv(), if listen && !wire.steer.has_pending() => {
                    let Some(s) = next else {
                        listen = false;
                        continue;
                    };
                    if self.steering.len() >= 64 || s.steer_id.len() > 256 || s.text.len() > 65536 {
                        return Err(Denied);
                    }
                    let out = wire.steer.start_steer(&self.id, s.steer_id, &s.text, self.guard())?;
                    self.send(frame(out)?).await?;
                    deadline = Some(tokio::time::Instant::now() + Duration::from_millis(ACP_STEER_GRACE_MS));
                    continue;
                }
                incoming = self.pipe.read() => incoming?,
            };
            if v["jsonrpc"] != "2.0" {
                return Err(AgentError::Incompatible);
            }
            self.tool_observed |= v["method"] == "session/request_permission"
                || matches!(
                    v["params"]["update"]["sessionUpdate"].as_str(),
                    Some("tool_call" | "tool_call_update")
                );
            if self.settle_acp_update(&v, &mut state.used_calls)? {
                approved_effects_completed += 1;
            }
            if let Err(err) = self.check() {
                if self.binding_ok().is_ok() {
                    for _ in 0..64 {
                        let Ok(Ok(rem)) =
                            tokio::time::timeout(Duration::from_millis(50), self.pipe.read()).await
                        else {
                            break;
                        };
                        self.settle_acp_update(&rem, &mut state.used_calls)?;
                    }
                }
                return Err(err);
            }
            if v["method"] == "session/request_permission" && v.get("id").is_some() {
                if !self.text.is_empty() {
                    separate = true;
                }
                self.acp_permission(&v, &mut rejected_tool, &mut state.used_calls)
                    .await?;
                continue;
            }
            if v["method"] == "session/update" {
                let update_kind = v["params"]["update"]["sessionUpdate"].as_str();
                if update_kind != Some("agent_message_chunk") && !self.text.is_empty() {
                    separate = true;
                }
            }
            if v.get("method").is_none() {
                if v["id"] == id {
                    if v.get("error").is_some() && rejected_tool.is_some() && self.check().is_ok() {
                        return self.settle_rejected_acp(
                            wire,
                            &mut separate,
                            approved_effects_completed,
                            rejected_tool.as_ref().ok_or(Denied)?,
                        );
                    }
                    v["id"] = json!(3);
                } else if wire.steer.handle_response(&v) {
                    self.steering.extend(wire.steer.drain_settled());
                    if !wire.steer.has_pending() {
                        deadline = None;
                    }
                    continue;
                } else {
                    return Err(Stale);
                }
            }
            let (events, next) = wire.receive(&v, "", &mut harness, self.guard())?;
            if let Some(out) = next {
                self.send(frame(out)?).await?;
            }
            for event in events {
                match event {
                    Payload::Delta(_, text) => {
                        self.push_delta(&Value::String(text), &mut separate)?;
                    }
                    Payload::Terminal(Stop::Completed) => {
                        if self.text.trim().is_empty()
                            && rejected_tool.is_some()
                            && self.check().is_ok()
                        {
                            return self.settle_rejected_acp(
                                wire,
                                &mut separate,
                                approved_effects_completed,
                                rejected_tool.as_ref().ok_or(Denied)?,
                            );
                        }
                        self.steering.extend(wire.steer.drain_settled());
                        return Ok(());
                    }
                    Payload::Terminal(Stop::Truncated) if !self.text.is_empty() => {
                        wire.steer.expire_pending_into_settled();
                        self.steering.extend(wire.steer.drain_settled());
                        return Ok(());
                    }
                    Payload::Terminal(Stop::Cancelled | Stop::Refused)
                        if rejected_tool.is_some() && self.check().is_ok() =>
                    {
                        return self.settle_rejected_acp(
                            wire,
                            &mut separate,
                            approved_effects_completed,
                            rejected_tool.as_ref().ok_or(Denied)?,
                        );
                    }
                    Payload::Terminal(Stop::Failed(signal)) => return self.failed_signal(&signal),
                    Payload::Terminal(_) => return Err(Denied),
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn d84_reject_once_requires_a_unique_unambiguous_option() {
    let reject = json!({"kind":"reject_once","optionId":"no"});
    let always = json!({"kind":"reject_always","optionId":"forever"});
    for options in [
        vec![always.clone()],
        vec![reject.clone(), json!({"kind":"allow_once","optionId":"no"})],
        vec![
            reject.clone(),
            json!({"kind":"reject_once","optionId":"other"}),
        ],
        vec![
            reject.clone(),
            json!({"kind":"reject_always","optionId":"no"}),
        ],
        vec![json!({"kind":"reject_once","optionId":"../invalid"})],
    ] {
        assert_eq!(acp_option(&options, "reject_once"), None);
    }
    assert_eq!(acp_option(&[always, reject], "reject_once"), Some("no"));
}
