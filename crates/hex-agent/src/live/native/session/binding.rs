//! Process-bound root identity, write policy and provider home checks.
use super::*;
use serde_json::json;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeProtocol {
    CodexAppServer,
    ClaudeStream,
    GeminiAcp,
    AgyAcp,
    OpenCodeAcp,
    /// Positive installation evidence for an older build only. No runtime retry.
    LegacyCodex,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LinkedNativeRoot {
    pub alias: String,
    pub root: PathBuf,
    pub identity: (u64, u64),
    pub read_only: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NativeBinding {
    pub linked_roots: Vec<LinkedNativeRoot>,
    pub account_home_override: Option<PathBuf>,
    pub subject: BotId,
    pub session: SessionId,
    pub generation: u64,
    pub root: PathBuf,
    pub identity: (u64, u64),
    pub private_home: PathBuf,
    pub protocol: NativeProtocol,
    pub binary: ContentDigest,
    pub requested: Mode,
    pub ancestor: Mode,
    pub organization: Mode,
    pub capability: Mode,
    pub workspace_bound: bool,
    pub expires: Instant,
    /// Host-pinned local ADE stdio launcher. Never accept model-supplied config.
    pub ade: Option<(PathBuf, ContentDigest)>,
}

impl NativeProtocol {
    pub fn directory_flag(self) -> &'static str {
        if self == Self::GeminiAcp {
            "--include-directories"
        } else {
            "--add-dir"
        }
    }
}

impl NativeBinding {
    pub(in crate::live::native) fn ade_control(&self, name: &str) -> bool {
        self.ade.is_some()
            && matches!(
                name.strip_prefix("mcp__ade__"),
                Some(
                    "hex_session_rotate"
                        | "hex_session_policy_set"
                        | "ask_question"
                        | "group_list_members"
                        | "group_list_tasks"
                        | "group_create_task"
                        | "group_delegate_bot"
                        | "group_update_task"
                )
            )
    }

    pub fn account_env(&self, cmd: &mut Command) -> Result<()> {
        if let Some(path) = &self.account_home_override {
            let m = path.symlink_metadata().map_err(|_| Denied)?;
            if !m.is_dir()
                || m.mode() & 0o7777 != 0o700
                || m.uid()
                    != self
                        .private_home
                        .symlink_metadata()
                        .map_err(|_| Denied)?
                        .uid()
                || path.canonicalize().map_err(|_| Denied)? != *path
                || path.starts_with(&self.root)
                || self.root.starts_with(path)
                || self
                    .linked_roots
                    .iter()
                    .any(|r| path.starts_with(&r.root) || r.root.starts_with(path))
            {
                return Err(Denied);
            }
            match self.protocol {
                NativeProtocol::CodexAppServer | NativeProtocol::LegacyCodex => {
                    cmd.env("CODEX_HOME", path);
                }
                NativeProtocol::ClaudeStream => {
                    cmd.env("CLAUDE_CONFIG_DIR", path);
                }
                NativeProtocol::GeminiAcp => {
                    cmd.env("GEMINI_CLI_HOME", path);
                }
                _ => return Err(Denied),
            }
        }
        Ok(())
    }

    pub(in crate::live::native) fn add_dirs(&self, cmd: &mut Command) {
        for r in &self.linked_roots {
            cmd.arg(self.protocol.directory_flag()).arg(&r.root);
        }
    }

    // The host validates command operands and working directories at review and commit.
    pub(in crate::live::native) fn may_mutate(&self, risk: Risk, path: Option<&str>) -> bool {
        if matches!(risk, Risk::ReadOnlyProbe | Risk::CommandExec)
            || !self.linked_roots.iter().any(|r| r.read_only)
        {
            return true;
        }
        if risk != Risk::WorkspaceWrite {
            return false;
        }
        let Some(path) = path.map(|p| self.root.join(p)) else {
            return false;
        };
        if path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
            || path
                .symlink_metadata()
                .is_ok_and(|m| m.is_symlink() || m.nlink() > 1)
        {
            return false;
        }
        let mut parent = path.as_path();
        loop {
            let Some(p) = parent.parent() else {
                return false;
            };
            parent = p;
            match parent.symlink_metadata() {
                Ok(m) if m.is_dir() && parent.canonicalize().is_ok_and(|c| c == parent) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                _ => return false,
            }
        }
        parent.starts_with(&self.root)
            || self
                .linked_roots
                .iter()
                .any(|r| !r.read_only && parent.starts_with(&r.root))
    }

    pub fn mode(&self) -> Mode {
        let mode = self
            .requested
            .resolve_effective(
                self.organization.to_autonomy_level(),
                Some(self.ancestor.to_autonomy_level()),
            )
            .min(self.capability);
        if self.protocol == NativeProtocol::LegacyCodex {
            Mode::ReadOnlyPlan
        } else {
            mode
        }
    }

    pub(super) fn current(&self, host: &impl NativeHost, cancel: &TurnCancel) -> Result<()> {
        if cancel.is_cancelled()
            || Instant::now() >= self.expires
            || self.generation == 0
            || host.binding()? != *self
            || self.root.canonicalize().map_err(|_| Stale)? != self.root
        {
            return Err(Stale);
        }
        if self.linked_roots.len() > 8 || (!self.workspace_bound && !self.linked_roots.is_empty()) {
            return Err(Denied);
        }
        for (index, r) in self.linked_roots.iter().enumerate() {
            let m = File::options()
                .read(true)
                .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
                .open(&r.root)
                .and_then(|f| f.metadata())
                .map_err(|_| Stale)?;
            if r.root.canonicalize().map_err(|_| Stale)? != r.root
                || (m.dev(), m.ino()) != r.identity
                || [&self.root, &self.private_home]
                    .into_iter()
                    .chain(self.linked_roots[..index].iter().map(|p| &p.root))
                    .any(|p| r.root.starts_with(p) || p.starts_with(&r.root))
            {
                return Err(Stale);
            }
        }
        let meta = self.root.symlink_metadata().map_err(|_| Stale)?;
        if !meta.is_dir() || (meta.dev(), meta.ino()) != self.identity {
            return Err(Stale);
        }
        Ok(())
    }
    pub(in crate::live::native) fn codex_sandbox(&self) -> Value {
        if self.mode() <= Mode::ControlledApproval {
            json!({"type":"readOnly","networkAccess":false})
        } else {
            let roots: Vec<_> = std::iter::once(&self.root)
                .chain(
                    self.linked_roots
                        .iter()
                        .filter(|r| !r.read_only)
                        .map(|r| &r.root),
                )
                .collect();
            json!({
                "type":"workspaceWrite","writableRoots":roots,
                "networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true
            })
        }
    }
}

fn same_root(actual: &Value, expected: &Path) -> bool {
    actual.as_str().map(Path::new).is_some_and(|p| {
        p.is_absolute() && (p == expected || p.canonicalize().is_ok_and(|real| real == expected))
    })
}

fn obj_all(v: &Value, f: impl Fn(&str, &Value) -> bool) -> bool {
    v.is_null()
        || v.as_object()
            .is_some_and(|m| m.iter().all(|(k, x)| f(k, x)))
}

pub(in crate::live::native) fn has_additional_permissions(v: &Value) -> bool {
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

pub(in crate::live::native) fn is_readonly_command_actions(params: &Value, item: &Value) -> bool {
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
    if pc
        .or(ic)
        .is_some_and(crate::live::native::gemini::status_probe)
        && (pc.is_none() || ic.is_none() || pc == ic)
    {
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

impl NativeBinding {
    pub(in crate::live::native) fn verify_codex_thread(
        &self,
        result: &Value,
        expected_approval: &Value,
    ) -> Result<()> {
        if self.workspace_bound
            && (result["approvalsReviewer"] != "user" || !result["sandbox"].is_object())
            || result.get("cwd").is_some_and(|v| !same_root(v, &self.root))
            || result
                .get("approvalPolicy")
                .is_some_and(|v| v != expected_approval)
        {
            return Err(Stale);
        }
        if let Some(policy) = result.get("sandbox") {
            let expected = self.codex_sandbox();
            for key in [
                "type",
                "networkAccess",
                "excludeTmpdirEnvVar",
                "excludeSlashTmp",
            ] {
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
        Ok(())
    }
}
impl<H: NativeHost> Run<'_, H> {
    pub(in crate::live::native) fn codex_tool_event(method: &str, p: &Value) -> bool {
        matches!(method, "item/started" | "item/completed")
            && !matches!(
                p["item"]["type"].as_str(),
                Some(
                    "userMessage"
                        | "reasoning"
                        | "agentMessage"
                        | "plan"
                        | "hookPrompt"
                        | "contextCompaction"
                        | "enteredReviewMode"
                        | "exitedReviewMode"
                )
            )
    }

    pub(in crate::live::native) async fn codex_response(
        &mut self,
        id: u64,
        mut startup: Option<&mut Option<Value>>,
    ) -> Result<Value> {
        loop {
            let mut v = self.read().await?;
            if let Some(method) = v.get("method").and_then(Value::as_str) {
                // A notification racing turn/start still defeats a proof of zero effects/output.
                if self.turn > 0
                    && (v.get("id").is_some()
                        || Self::codex_tool_event(method, &v["params"])
                        || method == "item/agentMessage/delta")
                {
                    self.tool_observed = true;
                    return Err(Stale);
                }
                if let Some(status) = startup.as_deref_mut()
                    && v["method"] == "mcpServer/startupStatus/updated"
                    && v["params"]["name"] == "ade"
                    && v.get("id").is_none()
                {
                    *status = Some(v["params"].take());
                }
                if v.get("id").is_some() {
                    self.send(
                        json!({"id":v["id"],"error":{"code":-32601,"message":"Unavailable"}}),
                    )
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
                let reason = if code == 429 {
                    AgentError::Budget
                } else if !matches!(code, -32099..=-32000 | -32603 | 408 | 500..=599) {
                    Denied
                } else {
                    crate::live::native::codex_app_server::service_error(&error["data"])
                };
                if self.turn > 0 {
                    return self.transport_failure(reason);
                }
                return Err(reason);
            }
            if !v["result"].is_object() {
                return Err(AgentError::Incompatible);
            }
            return Ok(v["result"].take());
        }
    }

    pub(in crate::live::native) async fn await_ade(
        &mut self,
        mut status: Option<Value>,
    ) -> Result<()> {
        loop {
            if let Some(p) = status.take()
                && (p["threadId"].is_null() || p["threadId"] == self.id)
            {
                match p["status"].as_str() {
                    Some("ready") if p["error"].is_null() => return Ok(()),
                    Some("starting") => {}
                    _ => return Err(AgentError::Incompatible),
                }
            }
            let mut v = self.read().await?;
            if v.get("id").is_some() {
                self.send(json!({"id":v["id"],"error":{"code":-32601,"message":"Unavailable"}}))
                    .await?;
            } else if v["method"] == "mcpServer/startupStatus/updated"
                && v["params"]["name"] == "ade"
            {
                status = Some(v["params"].take());
            }
        }
    }

    pub(in crate::live::native) fn ade_elicitation(
        &self,
        p: &Value,
        active: &str,
    ) -> Option<Value> {
        // Acknowledge only a data-free form from this turn's pinned server. Never supply credentials or open URLs.
        if p["serverName"] == "ade" && self.binding().ade.is_some() {
            fn clean(v: &Value, guard: &SecretRedactor) -> bool {
                match v {
                    Value::String(s) => guard.inspect_workspace_source(s).is_ok(),
                    Value::Object(m) => m
                        .iter()
                        .all(|(k, x)| guard.inspect_workspace_source(k).is_ok() && clean(x, guard)),
                    Value::Array(xs) => xs.iter().all(|x| clean(x, guard)),
                    _ => true,
                }
            }
            let schema = &p["requestedSchema"];
            let meta = &p["_meta"];
            let empty = p["threadId"] == self.id
                && p["turnId"] == active
                && p.as_object().is_some_and(|fields| {
                    fields.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "serverName"
                                | "threadId"
                                | "turnId"
                                | "mode"
                                | "message"
                                | "requestedSchema"
                                | "environmentId"
                                | "_meta"
                        )
                    })
                })
                && p["mode"] == "form"
                && (p["environmentId"].is_null() || acp_identifier(&p["environmentId"]).is_ok())
                && obj_all(schema, |k, _| {
                    matches!(k, "type" | "properties" | "$schema" | "required")
                })
                && schema["type"] == "object"
                && schema["properties"] == json!({})
                && (schema["required"].is_null() || schema["required"] == json!([]))
                && (schema["$schema"].is_null()
                    || matches!(
                        schema["$schema"].as_str(),
                        Some(
                            "https://json-schema.org/draft/2020-12/schema"
                                | "https://json-schema.org/draft/2019-09/schema"
                                | "http://json-schema.org/draft-07/schema#"
                                | "https://json-schema.org/draft-07/schema#"
                        )
                    ))
                && p["message"].as_str().is_some_and(|msg| {
                    msg.len() <= 4096 && self.guard().inspect_workspace_source(msg).is_ok()
                })
                && (meta.is_null()
                    || (meta["codex_approval_kind"] == "mcp_tool_call"
                        && identifier(&meta["tool_name"]).is_ok()
                        && meta.to_string().len() <= 64 * 1024
                        && clean(meta, self.guard())));
            let result = if empty {
                json!({"action":"accept","content":{}})
            } else {
                json!({"action":"decline","content":null})
            };
            return Some(result);
        }
        None
    }
}

impl<H: NativeHost> Run<'_, H> {
    pub(in crate::live::native) fn rejection(&self, call: &Value) -> AcpRejectionReason {
        use AcpRejectionReason::*;
        let name = call["name"]
            .as_str()
            .or_else(|| call["kind"].as_str())
            .filter(|s| {
                s.len() <= 128
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    && self.guard().inspect(s).is_ok()
            })
            .unwrap_or("tool");
        let paths = call["locations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["path"].as_str());
        for raw in call["rawInput"]
            .as_object()
            .into_iter()
            .flat_map(|m| {
                m.iter().filter_map(|(k, v)| {
                    matches!(
                        k.as_str(),
                        "path"
                            | "file"
                            | "FilePath"
                            | "Path"
                            | "file_path"
                            | "filePath"
                            | "TargetFile"
                            | "targetFile"
                            | "AbsolutePath"
                            | "absolutePath"
                            | "SearchPath"
                            | "DirectoryPath"
                            | "Cwd"
                            | "cwd"
                    )
                    .then_some(v)
                })
            })
            .filter_map(Value::as_str)
            .chain(paths)
        {
            let path = Path::new(raw);
            if self
                .binding()
                .linked_roots
                .iter()
                .any(|r| r.read_only && path.starts_with(&r.root))
            {
                return PolicyDenied {
                    reason: "Read-only linked workspace",
                };
            }
            let rel = path.strip_prefix(&self.binding().root).unwrap_or(path);
            if !rel.is_absolute()
                && raw.len() <= 256
                && !raw.chars().any(char::is_whitespace)
                && rel.iter().filter_map(|s| s.to_str()).any(|s| {
                    s.eq_ignore_ascii_case(".git")
                        || s.eq_ignore_ascii_case(".hexagon")
                        || s.to_ascii_lowercase().starts_with(".env")
                })
                && self.guard().inspect(raw).is_ok()
            {
                return ProtectedPathDenied {
                    rel_path: rel.to_string_lossy().into_owned(),
                };
            }
        }
        SchemaRejected {
            tool_name: name.into(),
        }
    }

    pub(in crate::live::native) async fn permit_with_risk(
        &mut self,
        id: &Value,
        request: &Value,
        floor: Risk,
    ) -> Result<Option<Risk>> {
        self.permit_checked(id, request, floor, &mut None).await
    }

    pub(in crate::live::native) async fn permit_checked(
        &mut self,
        id: &Value,
        request: &Value,
        floor: Risk,
        reason: &mut Option<AcpRejectionReason>,
    ) -> Result<Option<Risk>> {
        self.check()?;
        if self.seen.len() >= 2048
            || !(id.is_u64() || acp_identifier(id).is_ok())
            || !self.seen.insert(id.to_string())
        {
            return Err(Stale);
        }
        let mode = self.binding().mode();
        if mode == Mode::ReadOnlyPlan && floor != Risk::ReadOnlyProbe {
            *reason = Some(AcpRejectionReason::ReadOnlyPlanDenied);
            return Ok(None);
        }
        let host = self.host();
        let (classified, hook) = match host.classify(request) {
            Ok(v) => v,
            Err(Denied) if request["toolCall"]["kind"] == "execute" => {
                *reason = Some(command_rejection(&request["toolCall"]["rawInput"]));
                return Ok(None);
            }
            Err(_) => return Ok(None),
        };
        let risk = floor.max(classified);
        // A native Codex approval can lift its OS sandbox. Only the ADE host may execute L1 mutations.
        if (mode == Mode::ReadOnlyPlan
            || (mode == Mode::ControlledApproval
                && self.binding().protocol == NativeProtocol::CodexAppServer))
            && (hook || risk != Risk::ReadOnlyProbe)
        {
            *reason = Some(AcpRejectionReason::ReadOnlyPlanDenied);
            return Ok(None);
        }
        let mut verdict = mode.evaluate_tool_risk(risk, hook);
        if (mode == Mode::ControlledApproval && risk != Risk::ReadOnlyProbe)
            || (mode != Mode::ReadOnlyPlan && risk == Risk::ExternalSideEffect)
        {
            verdict = Verdict::RequireHumanApproval;
        }
        let call = NativeCall {
            binding: self.binding().clone(),
            turn: self.turn,
            digest: sha256(&serde_json::to_vec(&(id, &self.id, request)).map_err(|_| Denied)?),
            risk,
            verdict,
        };
        let receipt = match host.review_decision(&call, request).await? {
            Ok(r) => r,
            Err(why) => {
                *reason = Some(why);
                return Ok(None);
            }
        };
        self.check()?;
        if receipt.call != call
            || receipt.expires <= Instant::now()
            || receipt.expires > self.binding().expires
            || verdict == Verdict::DenyReadOnlyPlan
            || verdict == Verdict::RequireHumanApproval
                && receipt.authority != NativeAuthority::Human
            || verdict == Verdict::RequireScopedApproval
                && receipt.authority == NativeAuthority::Policy
        {
            return Ok(None);
        }
        self.approved_until = Some(receipt.expires);
        host.consume(receipt)?;
        self.check()?;
        if self.binding().protocol == NativeProtocol::ClaudeStream && risk != Risk::ReadOnlyProbe {
            self.in_flight_direct_effects
                .insert(format!("claude:{}:{id}", self.turn));
        }
        Ok(Some(risk))
    }
}

#[derive(Default)]
pub(in crate::live::native) struct CodexRetry {
    attempts: u8,
    pub(in crate::live::native) deadline: Option<tokio::time::Instant>,
    pub(in crate::live::native) last: Option<AgentError>,
}

impl CodexRetry {
    pub(in crate::live::native) fn observe(
        &mut self,
        frame: &Value,
        method: &str,
        thread: &str,
        turn: &str,
    ) {
        let p = &frame["params"];
        if frame.get("id").is_none()
            && p["threadId"] == thread
            && p["turnId"] == turn
            && matches!(
                method,
                "item/started" | "item/agentMessage/delta" | "item/completed"
            )
        {
            *self = Self::default();
        }
    }

    pub(in crate::live::native) fn record(&mut self, reason: AgentError, retry: bool) {
        self.last = Some(reason);
        let now = tokio::time::Instant::now();
        let delay = if retry && reason == Unavailable && self.attempts < 3 {
            15
        } else {
            2
        };
        self.attempts = self.attempts.saturating_add(1);
        let limit = now + Duration::from_secs(delay);
        self.deadline = Some(self.deadline.map_or(limit, |t| t.min(limit)));
    }
}

// Diagnostics only, after the host has denied the parsed command. Never echo a shell word.
fn command_rejection(input: &Value) -> AcpRejectionReason {
    let protected = [
        "command",
        "cmd",
        "CommandLine",
        "commandLine",
        "command_line",
        "cwd",
        "Cwd",
    ]
    .into_iter()
    .filter_map(|key| input[key].as_str())
    .any(|text| {
        text.split(|c: char| c.is_whitespace() || "/\\='\"<>;|&".contains(c))
            .any(|part| {
                hex_core::is_builtin_high_risk_segment(part)
                    || part
                        .get(..4)
                        .is_some_and(|s| s.eq_ignore_ascii_case(".env"))
            })
    });
    if protected {
        AcpRejectionReason::ProtectedPathDenied {
            rel_path: "[redacted]".into(),
        }
    } else {
        AcpRejectionReason::CommandPolicyDenied
    }
}

#[test]
fn inv_v46_command_diagnostics_hide_operands() {
    let input = json!({"CommandLine":"sed -i '' 's/x/y/w out' file"});
    assert_eq!(
        command_rejection(&input),
        AcpRejectionReason::CommandPolicyDenied
    );
    let blocked = json!({"CommandLine":"cat '/workspace/.env.private'"});
    let message = command_rejection(&blocked).message();
    assert!(message.starts_with("ProtectedPathDenied") && !message.contains("private"));
}

#[test]
fn inv_v46_retry_resets_only_for_matching_progress() {
    let mut state = CodexRetry::default();
    let frame = json!({"params":{"threadId":"t","turnId":"active"}});
    for method in ["item/started", "item/agentMessage/delta", "item/completed"] {
        state.record(Unavailable, true);
        state.observe(&frame, method, "t", "stale");
        state.observe(&frame, method, "another", "active");
        state.observe(&frame, "thread/status/changed", "t", "active");
        assert!(state.deadline.is_some() && state.attempts == 1);
        state.observe(&frame, method, "t", "active");
        assert!(state.deadline.is_none() && state.attempts == 0);
    }
}
