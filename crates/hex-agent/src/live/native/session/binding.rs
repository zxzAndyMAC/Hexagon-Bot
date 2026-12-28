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

    // Shell commands and ambiguous mutations cannot prove a read-only root is untouched.
    pub(in crate::live::native) fn may_mutate(&self, risk: Risk, path: Option<&str>) -> bool {
        if risk == Risk::ReadOnlyProbe || !self.linked_roots.iter().any(|r| r.read_only) {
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
        let Some(parent) = path.parent().and_then(|p| p.canonicalize().ok()) else {
            return false;
        };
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
        if p["serverName"] == "ade"
            && self.binding().ade.is_some()
            && p["threadId"] == self.id
            && p["turnId"] == active
        {
            let empty = p.as_object().is_some_and(|fields| {
                fields.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "serverName"
                            | "threadId"
                            | "turnId"
                            | "mode"
                            | "message"
                            | "requestedSchema"
                            | "_meta"
                    )
                })
            }) && p["mode"] == "form"
                && p["requestedSchema"] == json!({"type":"object","properties":{}})
                && p["message"]
                    .as_str()
                    .is_some_and(|msg| msg.len() <= 512 && self.guard().inspect(msg).is_ok())
                && p["_meta"].is_null();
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
