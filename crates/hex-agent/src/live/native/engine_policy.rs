//! Native launch and permission modes. Codex A2 requires per-action review for both writable workspace tiers.
use super::*;
use serde_json::json;

pub(in crate::live::native) const GEMINI_ARGS: [&str; 5] = [
    "--acp",
    "--approval-mode",
    "default",
    "--extensions",
    "none",
];

pub(in crate::live::native) const fn opencode_mode(mode: Mode, bound: bool) -> &'static str {
    if bound && !matches!(mode, Mode::ReadOnlyPlan) {
        "default"
    } else {
        "plan"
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

impl NativeBinding {
    pub(in crate::live::native) fn codex_writable(&self) -> bool {
        self.workspace_bound && self.mode() > Mode::ReadOnlyPlan
    }

    pub(in crate::live::native) fn codex_approval(&self) -> &'static str {
        if !self.codex_writable() {
            "on-request"
        } else if self.mode() == Mode::FullAutonomy {
            "never"
        } else {
            "untrusted"
        }
    }

    pub(in crate::live::native) fn codex_sandbox(&self) -> Value {
        self.codex_policy(true)
    }

    // The server strips the implicit cwd from its echo and from turn policy roots.
    pub(in crate::live::native) fn codex_turn_sandbox(&self) -> Value {
        self.codex_policy(false)
    }

    fn codex_policy(&self, include_cwd: bool) -> Value {
        if !self.codex_writable() {
            json!({"type":"readOnly","networkAccess":false})
        } else {
            let mut roots: Vec<_> = self
                .linked_roots
                .iter()
                .filter(|r| !r.read_only)
                .map(|r| &r.root)
                .collect();
            if include_cwd {
                roots.insert(0, &self.root);
            }
            json!({
                "type":"workspaceWrite","writableRoots":roots,
                "networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true
            })
        }
    }

    pub(in crate::live::native) fn codex_thread_params(&self) -> Value {
        let mut params = json!({
            "cwd":self.root, "approvalPolicy":self.codex_approval(), "approvalsReviewer":"user",
            "sandbox":if self.codex_writable() {"workspace-write"} else {"read-only"}
        });
        if self.codex_writable() {
            params["config"]["sandbox_workspace_write"] = json!({
                "writable_roots":self.codex_sandbox()["writableRoots"],
                "exclude_tmpdir_env_var":true,"exclude_slash_tmp":true,"network_access":false
            });
        }
        params
    }

    pub(in crate::live::native) fn claude_policy(&self) -> (&'static str, &'static str) {
        if !self.workspace_bound {
            ("default", "")
        } else if self.mode() == Mode::ReadOnlyPlan {
            ("plan", "Read,Grep,Glob")
        } else {
            ("default", "Read,Grep,Glob,Edit,Write,Bash")
        }
    }

    pub(in crate::live::native) fn acp_sandbox(&self) -> bool {
        !self.workspace_bound || self.mode() == Mode::ReadOnlyPlan
    }

    pub(in crate::live::native) fn acp_mode(&self) -> &'static str {
        if self.protocol == NativeProtocol::OpenCodeAcp {
            return opencode_mode(self.mode(), self.workspace_bound);
        }
        "default"
    }

    pub(in crate::live::native) fn acp_floor(&self, call: &Value) -> Risk {
        match call["kind"].as_str() {
            Some("read" | "search") => Risk::ReadOnlyProbe,
            Some("edit" | "move") => Risk::WorkspaceWrite,
            Some("execute")
                if Self::COMMAND_KEYS
                    .split_ascii_whitespace()
                    .any(|k| call["rawInput"][k].as_str().is_some_and(Self::status_probe)) =>
            {
                Risk::ReadOnlyProbe
            }
            Some("execute") => Risk::CommandExec,
            Some("delete") => Risk::DestructiveMutation,
            Some("other" | "mcp") if call["name"].as_str().is_some_and(|n| self.ade_control(n)) => {
                Risk::ReadOnlyProbe
            }
            _ => Risk::ExternalSideEffect,
        }
    }
}

impl<H: NativeHost> Run<'_, H> {
    pub(in crate::live::native) fn read_permissions(
        &self,
        request: &Value,
        active: &str,
    ) -> Result<Value> {
        let p = &request["params"];
        if self.binding().workspace_bound
            && p["threadId"] == self.id
            && p["turnId"] == active
            && let Some(paths) = self.binding().scoped_reads(&p["permissions"])
            && !paths.is_empty()
            && matches!(
                self.host().classify(request),
                Ok((Risk::ReadOnlyProbe, false))
            )
        {
            if paths[0].is_object() {
                return Ok(json!({"fileSystem":{"entries":paths},"network":null}));
            }
            return Ok(json!({"fileSystem":{"read":paths,"write":null},"network":null}));
        }
        self.host().on_acp_rejection(
            &AcpRejectionReason::PolicyDenied {
                reason: "Only workspace reads can be granted",
            },
            None,
        )?;
        Ok(json!({}))
    }
}

pub(in crate::live::native) fn unsupported(method: &str, id: &Value) -> Value {
    let message = if method == "item/tool/requestUserInput" {
        "Unsupported. Use mcp__ade__ask_question for structured user questions."
    } else {
        "Unsupported"
    };
    json!({"id":id,"error":{"code":-32601,"message":message}})
}

pub(in crate::live::native) fn safe_rejection_preview(
    request: &Value,
    red: &SecretRedactor,
) -> Option<String> {
    // Never project arbitrary operands, scripts, paths or environment values.
    let raw = request.to_string();
    red.inspect_workspace_source(&raw).ok()?;
    if raw
        .split(|c: char| !c.is_ascii_alphanumeric() && !".-_".contains(c))
        .any(binding::protected_segment)
    {
        return None;
    }
    let preview = binding::command_preview(request, red)?;
    red.inspect_workspace_source(&preview).ok()?;
    Some(preview)
}

impl<H: NativeHost> Run<'_, H> {
    pub(in crate::live::native) fn completed_message(&mut self, item: &Value) -> Result<bool> {
        if item["type"] != "agentMessage" {
            return Ok(false);
        }
        if let Some(questions) = item["questions"].as_array().filter(|qs| !qs.is_empty()) {
            let clean = |v: &Value| {
                v.as_str()
                    .filter(|s| !s.chars().any(char::is_control) && self.guard().inspect(s).is_ok())
                    .unwrap_or("[REDACTED]")
                    .to_owned()
            };
            let mut text = String::new();
            for q in questions {
                text.push_str(&format!("\n\n{}", clean(&q["title"])));
                if let Some(options) = q["options"].as_array() {
                    for option in options {
                        text.push_str(&format!("\n- {}", clean(option)));
                    }
                }
            }
            self.delta(&Value::String(text))?;
        }
        Ok(!self.text.is_empty())
    }
}

pub(in crate::live::native) fn client_info() -> Value {
    json!({"clientInfo":{"name":"hexagon","title":"Hexagon","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})
}
