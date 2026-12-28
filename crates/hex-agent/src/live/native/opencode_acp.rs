//! OpenCode local ACP execution kernel (`opencode acp --cwd <root> --print-logs`).
//! Zero localhost TCP ports: strictly NDJSON ACP over stdio inside an isolated PGID.

use super::session::{
    NativeBinding, NativeHost, NativeProtocol, NativeTurn, Run, acp_identifier, identifier,
};
use super::*;
use crate::wire::{Acp, Phase};
use hex_core::{SessionPermissionMode, ToolRiskClass};
use serde_json::json;
use std::collections::HashMap;

/// Guided terminal login hint surfaced when OpenCode reports `auth_required`.
pub const OPENCODE_LOGIN_HINT: &str = "opencode acp --login";
const MAX_CALLS: usize = 2048;

/// Structured diagnostic extracted when OpenCode returns an ACP `auth_required` error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenCodeAuthChallenge {
    pub login_hint: String,
    pub method_ids: Vec<String>,
    pub detail: String,
}

pub(super) struct PersistentOpenCode {
    pub(super) image: bool,
    wire: Acp,
    used: HashMap<String, bool>, // true only between approval and the first terminal update
    prompt: Value,
    resumed: bool,
}

/// Maps Hexagon's 4-tier `SessionPermissionMode` to OpenCode ACP mode identifiers.
#[must_use]
pub const fn mode_id_for_permission(mode: SessionPermissionMode, bound: bool) -> &'static str {
    if bound && !matches!(mode, SessionPermissionMode::ReadOnlyPlan) {
        "default"
    } else {
        "plan"
    }
}

/// Injects `clientCapabilities.auth.terminal = true` into ACP `initialize` without `fs`/`terminal`.
pub fn augment_initialize_for_opencode(init: &mut Value) -> Result<()> {
    let caps = init["params"]
        .as_object_mut()
        .ok_or(AgentError::InvalidFrame)?
        .entry("clientCapabilities")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(AgentError::InvalidFrame)?;
    caps.remove("fs");
    caps.remove("terminal");
    caps.insert("auth".into(), json!({"terminal": true}));
    Ok(())
}

/// Inspects an OpenCode ACP JSON-RPC response for `auth_required` and maps it to `opencode acp --login`.
#[must_use]
pub fn inspect_auth_required(frame: &Value, red: &SecretRedactor) -> Option<OpenCodeAuthChallenge> {
    let ids = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().filter(|s| !s.is_empty() && s.len() <= 64))
            .take(8)
            .map(str::to_owned)
            .collect()
    };
    if frame["result"]["authRequired"].as_bool() == Some(true) {
        return Some(OpenCodeAuthChallenge {
            login_hint: OPENCODE_LOGIN_HINT.into(),
            method_ids: ids(&frame["result"]["authMethods"]),
            detail: "OpenCode authentication required".into(),
        });
    }
    let err = frame.get("error")?;
    let msg = err["message"].as_str().unwrap_or_default();
    let low = msg.to_ascii_lowercase();
    let rpc = matches!(err["code"].as_i64(), Some(-32000 | -32001));
    let hit = err["data"]["code"]
        .as_str()
        .is_some_and(|c| c.eq_ignore_ascii_case("auth_required"))
        || (rpc && (low.contains("auth") || low.contains("login")))
        || low.contains("auth_required")
        || low.contains("authentication required")
        || low.contains("not authenticated");
    hit.then(|| OpenCodeAuthChallenge {
        login_hint: OPENCODE_LOGIN_HINT.into(),
        method_ids: ids(&err["data"]["authMethods"]),
        detail: red.redact_for_diagnostic(msg),
    })
}
pub(super) fn configure(command: &mut Command, binding: &NativeBinding) -> Result<()> {
    let ok = binding.protocol == NativeProtocol::OpenCodeAcp
        && binding.root.is_absolute()
        && binding.root.canonicalize().is_ok_and(|c| c == binding.root);
    if !ok {
        return Err(Denied);
    }
    command
        .args(["acp", "--cwd"])
        .arg(&binding.root)
        .arg("--print-logs")
        .stderr(std::process::Stdio::null());
    Ok(())
}
fn rpc_val(io: Outbound) -> Result<Value> {
    match io {
        Outbound::Rpc(b) => serde_json::from_slice(&b).map_err(|_| AgentError::InvalidFrame),
        _ => Err(Denied),
    }
}
fn pick_opt<'a>(opts: &'a [Value], kind: &str) -> Option<&'a str> {
    let mut ids = opts
        .iter()
        .filter(|o| o["kind"] == kind)
        .filter_map(|o| identifier(&o["optionId"]).ok());
    let id = ids.next()?;
    let one = ids.next().is_none() && opts.iter().filter(|o| o["optionId"] == id).count() == 1;
    one.then_some(id)
}

impl<H: NativeHost> Run<'_, H> {
    async fn oc_reply(&mut self, id: u64) -> Result<Value> {
        loop {
            let f = self.read().await?;
            if f["jsonrpc"] != "2.0" {
                return Err(AgentError::Incompatible);
            }
            if f.get("method").is_none() {
                if f["id"] != id {
                    return Err(Stale);
                }
                if inspect_auth_required(&f, self.guard()).is_some() {
                    return Err(Unavailable);
                }
                return Ok(f);
            }
            if let Some(rid) = f.get("id") {
                let c =
                    json!({"jsonrpc":"2.0","id":rid,"result":{"outcome":{"outcome":"cancelled"}}});
                self.send(c).await?;
            }
        }
    }

    async fn oc_set(&mut self, wire: &mut Acp, method: &str, params: Value) -> Result<()> {
        let id = wire.steer.reserve_id()?;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        let r = self.oc_reply(id).await?;
        (r.get("error").is_none()
            && r.get("result").is_some()
            && (method != "session/set_mode"
                || super::gemini::valid_mode_ack(
                    &r["result"],
                    params["modeId"].as_str().ok_or(Denied)?,
                )))
        .then_some(())
        .ok_or(Denied)
    }

    pub(super) async fn opencode_open(
        &mut self,
        resume: Option<&str>,
        acp_model: Option<&str>,
    ) -> Result<PersistentOpenCode> {
        let b = AcpBackend {
            initialize_id: 1,
            load_session: resume.map(str::to_owned),
        };
        let (sess, init_io) = self.host().open_acp(b)?;
        let tok = &sess.dispatch().token;
        let ok = tok.session_id == self.binding().session
            && tok.bot_id == self.binding().subject
            && sess.awaiting_initialize();
        let Protocol::Acp(mut wire) = sess.protocol else {
            return Err(Denied);
        };
        if !ok {
            return Err(Denied);
        }
        if wire.session.as_deref() != resume {
            return Err(Stale);
        }
        let mut init = rpc_val(init_io)?;
        augment_initialize_for_opencode(&mut init)?;
        self.send(init).await?;
        let mut h = crate::harness::Harness::default();
        let init = self.oc_reply(1).await?;
        let image = init["result"]["agentCapabilities"]["promptCapabilities"]["image"] == true;
        let (_, n1) = wire.receive(&init, "", &mut h, self.guard())?;
        let mut open = rpc_val(n1.ok_or(Denied)?)?;
        let cwd = open["params"]["cwd"].as_str().ok_or(Denied)?;
        if Path::new(cwd).canonicalize().map_err(|_| Stale)? != self.binding().root {
            return Err(Stale);
        }
        open["params"]["cwd"] = json!(self.binding().root);
        if let Some((p, _)) = &self.binding().ade {
            open["params"]["mcpServers"] = json!([{"name":"ade","command":p,"args":[],"env":[]}]);
        }
        self.send(open).await?;
        let r2 = self.oc_reply(2).await?;
        let (_, n2) = wire.receive(&r2, "", &mut h, self.guard())?;
        if wire.phase != Phase::Prompt {
            return Err(Denied);
        }
        self.id = identifier(&json!(wire.session))?.to_owned();
        let res = &r2["result"];
        if let Some(m) = acp_model
            && m != "default"
            && res.get("models").is_some()
            && res["models"]["currentModelId"] != m
        {
            let p = json!({"sessionId":self.id,"modelId":m});
            self.oc_set(&mut wire, "session/set_model", p).await?;
        }
        let mode = mode_id_for_permission(self.binding().mode(), self.binding().workspace_bound);
        let avail = res["modes"]["availableModes"].as_array();
        let current = res["modes"]["currentModeId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Denied)?;
        if current != mode && avail.is_some_and(|a| a.iter().any(|v| v == mode || v["id"] == mode))
        {
            let p = json!({"sessionId":self.id,"modeId":mode});
            self.oc_set(&mut wire, "session/set_mode", p).await?;
        } else if current != mode {
            return Err(Denied);
        }
        let prompt = rpc_val(n2.ok_or(Denied)?)?;
        let (used, resumed) = (HashMap::new(), resume.is_some());
        Ok(PersistentOpenCode {
            image,
            wire,
            used,
            prompt,
            resumed,
        })
    }

    async fn oc_perm(
        &mut self,
        v: &Value,
        rej: &mut Option<session::AcpRejectionReason>,
        used: &mut HashMap<String, bool>,
    ) -> Result<()> {
        let (p, call, id) = (&v["params"], &v["params"]["toolCall"], &v["id"]);
        let floor = self.binding().acp_floor(call);
        let opts = p["options"].as_array().map_or(&[][..], Vec::as_slice);
        *rej = None;
        let selected = if p["sessionId"] == self.id
            && let Ok(cid) = acp_identifier(&call["toolCallId"])
            && (used.len() < MAX_CALLS || used.contains_key(cid))
            && used.insert(cid.to_owned(), false).is_none()
            && call["rawInput"].is_object()
            && self.binding().acp_writable(call, floor)
            && let Some(allow) = pick_opt(opts, "allow_once")
            && let Some(risk) = self.permit_checked(id, p, floor, rej).await?
        {
            used.insert(cid.to_owned(), true);
            if risk != ToolRiskClass::ReadOnlyProbe {
                self.in_flight_direct_effects.insert(cid.to_owned());
            }
            Some(allow)
        } else if self.check().is_ok() {
            self.host()
                .on_acp_rejection(rej.get_or_insert_with(|| self.rejection(call)))?;
            pick_opt(opts, "reject_once")
        } else {
            None
        };
        let out = selected.map_or_else(
            || json!({"outcome":"cancelled"}),
            |o| json!({"outcome":"selected","optionId":o}),
        );
        self.send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":out}}))
            .await
    }

    pub(super) async fn opencode_turn(
        &mut self,
        turn: &mut NativeTurn,
        st: &mut PersistentOpenCode,
    ) -> Result<()> {
        let id = if self.sequence == 0 {
            3
        } else {
            st.wire.steer.reserve_id()?
        };
        self.sequence = id;
        let mut prompt = st.prompt.clone();
        prompt["id"] = json!(id);
        let text = match &self.prompt_payload {
            Some(p) if !st.resumed && self.turn == 1 && p.system_instructions.is_some() => {
                p.format_turn1_fallback(&turn.prompt)
            }
            _ => turn.prompt.clone(),
        };
        prompt["params"]["prompt"][0]["text"] = json!(text);
        turn.append_images(
            &mut prompt["params"]["prompt"],
            self.binding().protocol,
            st.image,
        )?;
        self.send(prompt).await?;
        let (mut h, mut rej, mut done) = (crate::harness::Harness::default(), None, 0u32);

        loop {
            let mut v = self.pipe.read().await?;
            if v["jsonrpc"] != "2.0" {
                return Err(AgentError::Incompatible);
            }
            let upd = &v["params"]["update"];
            self.tool_observed |= v["method"] == "session/request_permission"
                || matches!(
                    upd["sessionUpdate"].as_str(),
                    Some("tool_call" | "tool_call_update")
                );
            if v["method"] == "session/update"
                && v["params"]["sessionId"] == self.id
                && upd["sessionUpdate"] == "tool_call_update"
                && let Some(status) = upd["status"].as_str()
                && let Ok(cid) = acp_identifier(&upd["toolCallId"])
                && settle_call(&mut st.used, cid, status, |key, failed| {
                    let error = gemini::acp_failure(upd, self.guard());
                    if let Some(msg) = &error {
                        self.host().on_failed_effect(key, msg)?;
                    }
                    self.host().on_tool_result(key, failed || error.is_some())
                })?
                && self.in_flight_direct_effects.remove(cid)
                && status == "completed"
                && gemini::acp_failure(upd, self.guard()).is_none()
            {
                self.host().on_direct_effect_settled(cid);
                done += 1;
            }
            self.check()?;
            if v["method"] == "session/request_permission" && v.get("id").is_some() {
                self.oc_perm(&v, &mut rej, &mut st.used).await?;
                continue;
            }
            if v.get("method").is_none() {
                if v["id"] != id {
                    return Err(Stale);
                }
                if inspect_auth_required(&v, self.guard()).is_some() {
                    return Err(Unavailable);
                }
                if v.get("error").is_some() && rej.is_some() && self.check().is_ok() {
                    if done == 0 && self.text.trim().is_empty() {
                        self.delta(&Value::String(rej.as_ref().ok_or(Denied)?.message()))?;
                    }
                    return Ok(());
                }
                v["id"] = json!(3);
            }
            let (events, next) = st.wire.receive(&v, "", &mut h, self.guard())?;
            if let Some(out) = next {
                self.send(rpc_val(out)?).await?;
            }
            for ev in events {
                match ev {
                    Payload::Delta(_, c) => self.delta(&Value::String(c))?,
                    Payload::Terminal(Stop::Completed | Stop::Cancelled | Stop::Refused)
                        if rej.is_some() && self.check().is_ok() =>
                    {
                        if done == 0 && self.text.trim().is_empty() {
                            self.delta(&Value::String(rej.as_ref().ok_or(Denied)?.message()))?;
                        }
                        return Ok(());
                    }
                    Payload::Terminal(Stop::Completed) => return Ok(()),
                    Payload::Terminal(Stop::Truncated) if !self.text.is_empty() => return Ok(()),
                    Payload::Terminal(Stop::Failed(signal)) => return self.failed_signal(&signal),
                    Payload::Terminal(_) => return Err(Denied),
                    _ => {}
                }
            }
        }
    }
}

fn settle_call(
    used: &mut HashMap<String, bool>,
    cid: &str,
    status: &str,
    post: impl FnOnce(&str, bool) -> Result<()>,
) -> Result<bool> {
    if !matches!(status, "completed" | "failed" | "cancelled") {
        return Ok(false);
    }
    if used.len() >= MAX_CALLS && !used.contains_key(cid) {
        return Err(Denied);
    }
    let pending = used.insert(cid.to_owned(), false) == Some(true);
    if pending && status != "cancelled" {
        post(cid, status == "failed")?;
    }
    Ok(pending)
}

#[test]
fn align_opencode_post_only_once_for_approved_terminal_results() -> Result<()> {
    let mut used = HashMap::from([
        ("read".to_owned(), true),
        ("write".to_owned(), true),
        ("cancel".to_owned(), true),
        ("denied".to_owned(), false),
        ("approved_only".to_owned(), true),
    ]);
    let mut results = Vec::new();
    for (id, status, pending) in [
        ("unknown", "completed", false),
        ("denied", "failed", false),
        ("read", "in_progress", false),
        ("read", "completed", true),
        ("read", "failed", false),
        ("write", "failed", true),
        ("write", "completed", false),
        ("cancel", "cancelled", true),
        ("cancel", "completed", false),
    ] {
        assert_eq!(
            settle_call(&mut used, id, status, |key, failed| {
                results.push((key.to_owned(), failed));
                Ok(())
            })?,
            pending
        );
    }
    assert_eq!(
        results,
        [("read".to_owned(), false), ("write".to_owned(), true)]
    );
    assert_eq!(used.get("approved_only"), Some(&true));
    Ok(())
}
