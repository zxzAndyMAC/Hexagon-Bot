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

    pub(in crate::live::native) fn targets_writable(
        &self,
        input: &Value,
        locations: &Value,
        risk: Risk,
    ) -> bool {
        if matches!(risk, Risk::ReadOnlyProbe | Risk::CommandExec) {
            return true;
        }
        let mut targets = Self::PATH_KEYS
            .split_ascii_whitespace()
            .filter_map(|key| input.get(key))
            .chain(
                locations
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|l| &l["path"]),
            )
            .filter(|v| !v.is_null())
            .peekable();
        (targets.peek().is_some() || self.may_mutate(risk, None))
            && targets.all(|path| self.may_mutate(Risk::WorkspaceWrite, path.as_str()))
    }

    pub(in crate::live::native) fn scoped_reads<'a>(
        &self,
        value: &'a Value,
    ) -> Option<&'a [Value]> {
        let paths = Self::permission_reads(value)?;
        for v in paths {
            let path = Path::new(v.as_str()?);
            let inside = path.starts_with(&self.root)
                || self.linked_roots.iter().any(|r| path.starts_with(&r.root));
            if !self.workspace_bound
                || !path.is_absolute()
                || !inside
                || path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
            {
                return None;
            }
        }
        Some(paths)
    }

    pub const COMMAND_KEYS: &'static str = "command cmd CommandLine commandLine command_line";
    pub fn status_probe(cmd: &str) -> bool {
        let args: Vec<_> = cmd.split_ascii_whitespace().collect();
        matches!(
            args.as_slice(),
            ["git" | "/usr/bin/git", "status" | "diff"]
                | ["git" | "/usr/bin/git", "status", "--short" | "-s"]
                | ["git" | "/usr/bin/git", "diff", "--stat"]
                | ["git" | "/usr/bin/git", "-C", _, "status" | "diff"]
                | ["git" | "/usr/bin/git", "-C", _, "status", "--short" | "-s"]
        ) && cmd
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ./_-".contains(&b))
    }

    pub const PATH_KEYS: &'static str = "file_path path file Path FilePath filePath directory Directory TargetFile AbsolutePath targetFile target_file absolutePath absolute_path DirectoryPath SearchPath SearchDirectory";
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
            return Ok(json!({"fileSystem":{"read":paths,"write":null},"network":null}));
        }
        self.host()
            .on_acp_rejection(&AcpRejectionReason::PolicyDenied {
                reason: "Only workspace reads can be granted",
            })?;
        Ok(json!({}))
    }
}
