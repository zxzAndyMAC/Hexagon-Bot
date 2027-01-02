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

pub(super) fn configure(command: &mut Command, binding: &NativeBinding) -> Result<Option<Policy>> {
    if binding.protocol == NativeProtocol::GeminiAcp {
        command.args(session::engine_policy::GEMINI_ARGS);
        if !binding.workspace_bound {
            return Ok(Some(Policy::attach_in(
                command,
                binding.mode(),
                &binding.private_home,
            )?));
        }
    } else {
        command.arg("acp");
        if binding.acp_sandbox() {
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

pub(super) fn acp_failure(
    update: &Value,
    red: &SecretRedactor,
    binding: &NativeBinding,
) -> Option<String> {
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
    let output = raw["output"].as_str().unwrap_or("").trim();
    let empty = code.flatten().is_some_and(|n| {
        let prefix = format!("Command exited with code {n}.");
        output.strip_prefix(&prefix).is_some_and(|s| {
            matches!(
                s.trim().trim_end_matches('.'),
                "No output from the command" | "No output from the tool"
            )
        })
    });
    let tail = binding.sanitize_failed_effect_text(
        if empty || output.is_empty() {
            raw["stderr"].as_str().unwrap_or("")
        } else {
            output
        },
        red,
    );
    let label = match code {
        Some(Some(n)) => format!("exit_code={n}"),
        Some(None) => "Invalid exit_code".into(),
        None => "Execution failed".into(),
    };
    Some(format!("{label} {tail}").trim().into())
}

#[test]
fn inv_v48_sec7_06_empty_acp_output_keeps_nonzero_and_real_stderr() {
    let failure = |output: &str, stderr: &str| {
        acp_failure(
            &json!({
                "status":"completed", "rawOutput":{"exitCode":1, "output":output, "stderr":stderr}
            }),
            &SecretRedactor::new(),
            &session::binding::test_binding(),
        )
    };
    let empty = "Command exited with code 1. No output from the command.";
    assert_eq!(failure(empty, "").as_deref(), Some("exit_code=1"));
    let actual = failure(empty, "real error ghp_1234567890abcdefghijklmnop").unwrap_or_default();
    assert!(actual.starts_with("exit_code=1 real error") && !actual.contains("ghp_"));
    let text = "Command exited with code 1. No output from parser.js: syntax error";
    assert_eq!(failure(text, ""), Some(format!("exit_code=1 {text}")));
}

#[test]
fn v45_completed_nonzero_is_failure() {
    for key in ["exit_code", "exitCode"] {
        let update = json!({"status":"completed","rawOutput":{(key):1,"output":"ghp_1234567890abcdefghijklmnop\nfailed"}});
        let msg = acp_failure(
            &update,
            &SecretRedactor::new(),
            &session::binding::test_binding(),
        )
        .unwrap_or_default();
        assert!(msg.contains("exit_code=1") && !msg.contains("ghp_") && msg.contains("failed"));
    }
}

pub(super) const MAX_ACP_CALLS: usize = 2048;

pub(super) struct PersistentAcp {
    pub(super) image: bool,
    wire: Acp,
    used_calls: HashMap<String, bool>,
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
    ((kind == "allow_once" || ids.next().is_none())
        && options.iter().filter(|o| o["optionId"] == id).count() == 1)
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
        self.protocol == NativeProtocol::AgyAcp && self.acp_sandbox()
    }
}

#[path = "acp_core.rs"]
mod acp_core;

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
                if self.binding().protocol == NativeProtocol::OpenCodeAcp
                    && opencode_acp::inspect_auth_required(&v, self.guard()).is_some()
                {
                    return Err(Unavailable);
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
        self.acp_open_inner(resume, acp_model)
            .await
            .inspect_err(|e| self.mark_denied(*e, AcpDiagnostic::DeniedOpen))
    }

    async fn acp_open_inner(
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
        let mut init = frame(init)?;
        if self.binding().protocol == NativeProtocol::OpenCodeAcp {
            opencode_acp::augment_initialize_for_opencode(&mut init)?;
        }
        self.send(init).await?;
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
        if matches!(
            self.binding().protocol,
            NativeProtocol::AgyAcp | NativeProtocol::OpenCodeAcp
        ) && let Some(model) = acp_model
            && model != "default"
            && r.get("models").is_some()
            && r["models"]["currentModelId"] != model
        {
            let id = wire.steer.reserve_id()?;
            self.send(json!({"jsonrpc":"2.0","id":id,"method":"session/set_model","params":{"sessionId":self.id,"modelId":model}})).await?;
            self.check_setting(id, None).await?;
        }
        // Agy plan mode grants access to a private artifact directory outside the workspace.
        let mode = self.binding().acp_mode();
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

#[test]
fn inv_perm_06_select_first_unique_once() {
    let options = [
        json!({"kind":"allow_once","optionId":"once:first"}),
        json!({"kind":"allow_once","optionId":"once:second"}),
    ];
    assert_eq!(acp_option(&options, "allow_once"), Some("once:first"));
}
