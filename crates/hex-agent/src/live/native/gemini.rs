//! Headless plan mode alone can auto-approve exit_plan_mode and start execution.
use super::*;
use std::{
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

use super::session::{NativeBinding, NativeHost, NativeProtocol, NativeTurn, Run, identifier};
use crate::wire::{Acp, Phase};
use hex_core::{SessionPermissionMode, ToolRiskClass};
use serde_json::json;

pub(super) fn configure(command: &mut Command, binding: &NativeBinding) -> Result<Option<Policy>> {
    if binding.protocol == NativeProtocol::GeminiAcp {
        let mode =
            if binding.workspace_bound && binding.mode() == SessionPermissionMode::ReadOnlyPlan {
                "plan"
            } else {
                "default"
            };
        command.args([
            "--experimental-acp",
            "--approval-mode",
            mode,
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
        command.args([
            "acp",
            "--sandbox",
            "--disable-telemetry",
            "--log-file",
            "/dev/null",
        ]);
    }
    Ok(None)
}

fn frame(io: Outbound) -> Result<Value> {
    let Outbound::Rpc(line) = io else {
        return Err(Denied);
    };
    serde_json::from_slice(&line).map_err(|_| AgentError::InvalidFrame)
}

pub(super) struct PersistentAcp {
    wire: Acp,
    prompt: Value,
    meta_append_supported: bool,
    resumed: bool,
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
        if resume.is_none()
            && supports_meta_append
            && let Some(sys) = self
                .prompt_payload
                .as_ref()
                .and_then(|p| p.system_instructions.as_deref())
        {
            open["params"]["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": {
                        "append": sys
                    }
                }
            });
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
            self.check_setting(id).await?;
        }
        let (mode, require_explicit_current) = if !self.binding().workspace_bound {
            ("default", true)
        } else {
            (
                match self.binding().mode() {
                    SessionPermissionMode::ReadOnlyPlan => "plan",
                    SessionPermissionMode::ControlledApproval => "default",
                    SessionPermissionMode::WorkspaceAuto => "accept-edits",
                    SessionPermissionMode::FullAutonomy => "auto",
                },
                false,
            )
        };
        let needs_switch = if require_explicit_current {
            r["modes"]["currentModeId"]
                .as_str()
                .is_some_and(|current| current != mode)
        } else {
            r["modes"]["currentModeId"] != mode
        };
        if needs_switch
            && r["modes"]["availableModes"]
                .as_array()
                .is_some_and(|m| m.iter().any(|v| v == mode || v["id"] == mode))
        {
            let id = wire.steer.reserve_id()?;
            self.send(json!({"jsonrpc":"2.0","id":id,"method":"session/set_mode","params":{"sessionId":self.id,"modeId":mode}})).await?;
            self.check_setting(id).await?;
        }
        Ok(PersistentAcp {
            wire,
            prompt: frame(next.ok_or(Denied)?)?,
            meta_append_supported: supports_meta_append,
            resumed: resume.is_some(),
        })
    }

    async fn check_setting(&mut self, id: u64) -> Result<()> {
        let response = self.handshake_response(id).await?;
        if response.get("error").is_some() || response.get("result").is_none() {
            return Err(Denied);
        }
        Ok(())
    }
    async fn acp_permission(&mut self, v: &Value, rejected_tool: &mut bool) -> Result<()> {
        let p = &v["params"];
        let call = &p["toolCall"];
        let id = &v["id"];
        let floor = match call["kind"].as_str() {
            Some("read" | "search") => ToolRiskClass::ReadOnlyProbe,
            Some("edit" | "move") => ToolRiskClass::WorkspaceWrite,
            Some("execute") => ToolRiskClass::CommandExec,
            Some("delete") => ToolRiskClass::DestructiveMutation,
            _ => ToolRiskClass::ExternalSideEffect,
        };
        let mut outcome = json!({"outcome":"cancelled"});
        let mut approved = false;
        if p["sessionId"] == self.id
            && identifier(&call["toolCallId"]).is_ok()
            && call["rawInput"].is_object()
            && let Some(options) = p["options"].as_array()
            && let Some(option) = options.iter().find(|o| o["kind"] == "allow_once")
            && let Ok(selected) = identifier(&option["optionId"])
            && options.iter().filter(|o| o["optionId"] == selected).count() == 1
        {
            if let Some(effective_risk) = self.permit_with_risk(id, p, floor).await? {
                approved = true;
                *rejected_tool = false;
                if effective_risk != ToolRiskClass::ReadOnlyProbe {
                    let key = call["toolCallId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map_or_else(
                            || format!("__untracked_acp_{}_{}", self.turn, self.seen.len()),
                            str::to_owned,
                        );
                    self.in_flight_direct_effects.insert(key);
                }
                outcome = json!({"outcome":"selected","optionId":selected});
            } else if self.check().is_ok()
                && let Some(reject) = options.iter().find(|o| o["kind"] == "reject_once")
                && let Ok(reject_id) = identifier(&reject["optionId"])
                && options
                    .iter()
                    .filter(|o| o["optionId"] == reject_id)
                    .count()
                    == 1
            {
                *rejected_tool = true;
                outcome = json!({"outcome":"selected","optionId":reject_id});
            }
        }
        if !approved && self.check().is_ok() {
            *rejected_tool = true;
        }
        self.send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}))
            .await
    }

    fn settle_rejected_acp(&mut self, wire: &mut Acp, separate: &mut bool) -> Result<()> {
        if self.text.trim().is_empty() {
            self.push_delta(
                &Value::String("Requested action was rejected.".into()),
                separate,
            )?;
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
        prompt["params"]["prompt"][0]["text"] = json!(text);
        self.send(prompt).await?;
        let mut harness = crate::harness::Harness::default();
        let mut listen = wire.steer.capability() == SteerCapability::OverlappingPrompt;
        let mut deadline = None;
        let mut separate = false;
        let mut rejected_tool = false;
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
            if v["method"] == "session/update" {
                let upd = &v["params"]["update"];
                if upd["sessionUpdate"].as_str() == Some("tool_call_update")
                    && let Some(status) = upd["status"].as_str()
                    && matches!(status, "completed" | "failed" | "cancelled")
                    && let Some(cid) = upd["toolCallId"].as_str()
                    && self.in_flight_direct_effects.remove(cid)
                    && status == "completed"
                {
                    self.host().on_direct_effect_settled(cid);
                }
            }
            if let Err(err) = self.check() {
                if self.binding_ok().is_ok() {
                    for _ in 0..64 {
                        let Ok(Ok(rem)) =
                            tokio::time::timeout(Duration::from_millis(50), self.pipe.read()).await
                        else {
                            break;
                        };
                        if rem["jsonrpc"] == "2.0" && rem["method"] == "session/update" {
                            let upd = &rem["params"]["update"];
                            if upd["sessionUpdate"].as_str() == Some("tool_call_update")
                                && let Some(status) = upd["status"].as_str()
                                && matches!(status, "completed" | "failed" | "cancelled")
                                && let Some(cid) = upd["toolCallId"].as_str()
                                && self.in_flight_direct_effects.remove(cid)
                                && status == "completed"
                            {
                                self.host().on_direct_effect_settled(cid);
                            }
                        }
                    }
                }
                return Err(err);
            }
            if v["method"] == "session/request_permission" && v.get("id").is_some() {
                if !self.text.is_empty() {
                    separate = true;
                }
                self.acp_permission(&v, &mut rejected_tool).await?;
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
                    if v.get("error").is_some() && rejected_tool && self.check().is_ok() {
                        return self.settle_rejected_acp(wire, &mut separate);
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
                        if self.text.trim().is_empty() && rejected_tool && self.check().is_ok() {
                            return self.settle_rejected_acp(wire, &mut separate);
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
                        if rejected_tool && self.check().is_ok() =>
                    {
                        return self.settle_rejected_acp(wire, &mut separate);
                    }
                    Payload::Terminal(_) => return Err(Unavailable),
                    _ => {}
                }
            }
        }
    }
}
