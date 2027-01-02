//! Process-bound root identity, write policy and provider home checks.
use super::*;
use serde_json::json;

impl<H: NativeHost> Run<'_, H> {
    // A terminal reply can settle the transport, never an outstanding tool.
    pub(in crate::live::native) fn transport_failure<T>(&mut self, error: AgentError) -> Result<T> {
        let auth = error == AgentError::AuthExpired;
        if auth {
            self.host().revoke_output();
        }
        if !self.tool_observed && self.in_flight_direct_effects.is_empty() {
            // A short final token can still be buffered by the stream redactor.
            if error == Unavailable && !self.text.is_empty() {
                self.finish_stream()?;
            }
            match self.host().quiesce(self.binding(), self.turn) {
                Ok(()) => self.lease.unresolved = false,
                Err(err) if !auth => return Err(err),
                Err(_) => {} // Keep the lease unresolved without masking credential expiry.
            }
        }
        Err(error)
    }

    pub(in crate::live::native) fn codex_failure<T>(&mut self, error: AgentError) -> Result<T> {
        if error != AgentError::AuthExpired {
            self.finish_deferred()?;
        }
        self.mark_denied(error, AcpDiagnostic::StopRefusal);
        self.transport_failure(error)
    }

    pub(in crate::live::native) fn mark_output_denied(&mut self) {
        if self.diagnostic.is_none() {
            self.diagnostic = Some(AcpDiagnostic::DeniedOutput);
        }
    }

    pub(in crate::live::native) fn mark_output_redaction_blocked(&mut self) {
        self.diagnostic = Some(AcpDiagnostic::HostStreamRedaction);
    }

    pub(in crate::live::native) fn mark_denied(&mut self, err: AgentError, cause: AcpDiagnostic) {
        if err == Denied && self.diagnostic.is_none() {
            self.diagnostic = Some(cause);
        }
    }

    pub(in crate::live::native) fn acp_terminal_failure(&mut self, stop: Stop) -> AgentError {
        let (error, cause) =
            AcpDiagnostic::terminal_failure(stop, self.lease.cancel.is_cancelled());
        self.diagnostic = Some(cause);
        error
    }

    pub(super) fn finish_checked(&mut self, turns: &mpsc::Receiver<NativeTurn>) -> Result<String> {
        let host = self.host();
        if let Err(err) = host.quiesce(self.binding(), self.turn) {
            if err == Denied {
                self.diagnostic = Some(AcpDiagnostic::DeniedQuiesce);
            }
            return Err(err);
        }
        self.binding_ok()?;
        if host
            .direct_revocation()
            .is_some_and(TurnCancel::is_cancelled)
        {
            return Err(if self.lease.cancel.is_cancelled() {
                Stale
            } else {
                Denied
            });
        }
        if self.binding().protocol != NativeProtocol::LegacyCodex
            && !turns.is_closed()
            && !alive(self.pipe.leader())
        {
            return Err(Unavailable);
        }
        if self.guard().inspect_workspace_source(&self.id).is_err() {
            self.diagnostic = Some(AcpDiagnostic::DeniedSessionId);
            return Err(Denied);
        }
        self.finish_stream().inspect_err(|err| {
            if *err == Denied {
                self.mark_output_denied();
            }
        })
    }

    // The watchdog may win the race with the pipe reader during host review.
    pub(super) async fn watchdog_error(&mut self, error: AgentError, acp: bool) -> AgentError {
        if acp
            && error == Unavailable
            && self.turn > 0
            && self.diagnostic.is_none()
            && !alive(self.pipe.leader())
            && self.pipe.at_eof().await
        {
            self.diagnostic = Some(AcpDiagnostic::Eof);
        }
        error
    }

    pub(super) fn report_result(&mut self, result: &Result<()>, acp: bool) {
        let host = self.host();
        if let Err(err) = result {
            let denied = *err != AgentError::AuthExpired
                && (self.finish_deferred() == Err(Denied)
                    || (!self.text.is_empty() && self.finish_stream() == Err(Denied)));
            if denied && self.diagnostic.is_none() {
                self.mark_output_denied();
            }
            if *err == AgentError::AuthExpired
                || denied
                || self.stream.is_poisoned()
                || matches!(
                    self.diagnostic,
                    Some(AcpDiagnostic::DeniedOutput | AcpDiagnostic::HostStreamRedaction)
                )
            {
                host.revoke_output();
                self.tool_observed = true;
            }
            let cause = self
                .diagnostic
                .or((*err == Denied).then_some(AcpDiagnostic::DeniedBinding));
            if (acp || cause == Some(AcpDiagnostic::HostStreamRedaction))
                && let Some(cause) = cause
            {
                host.on_acp_diagnostic(self.turn.max(1), cause);
            }
            host.on_driver_error(*err);
        }
        if self.tool_observed {
            host.on_tool_observed();
        }
    }
}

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
    pub(in crate::live::native) fn codex_instructions(
        &self,
        params: &mut Value,
        sys: Option<&str>,
    ) {
        let readonly = !self.codex_writable();
        if self.workspace_bound {
            let links: Vec<_> = self
                .linked_roots
                .iter()
                .map(|link| {
                    json!({
                        "alias":link.alias, "root":link.root, "read_only":link.read_only || readonly
                    })
                })
                .collect();
            params["developerInstructions"] = json!(format!(
                "{}\nHexagon enforces {:?} for this session. workspace-write and untrusted are Codex transport settings, not Hexagon permission tiers. Use verified absolute linked_roots for read-only commands only. Read references first, then use apply_patch in the primary workspace. Avoid bare find and python3 -c.{} Never use alias:// in native commands. Never probe with ls .. or cd .. (parent directory). After a first read-only path or syntax denial, retry once using ls -la or rg --files with a verified absolute linked_roots path. Stop on repeated denial. When shell execution is enabled, search explicit files only using simple read commands (ls, find, rg, grep, cat, head, tail, sed -n, wc, tree); do not use python3 -c, node -e, or globs to read files. Never write read_only roots. When writable, invoke native apply_patch directly for .hexagon/skills/<name>/SKILL.md to request one-time approval. Never use shell or request_permissions for that edit. Never modify .hexagon/** metadata except through explicit host approval for a workspace skill. linked_roots={}",
                sys.unwrap_or_default(),
                self.mode(),
                if self.mode() == Mode::WorkspaceAuto {
                    " When shell execution is enabled, package runners such as npx require L2 human approval and Playwright is unavailable offline, so prefer node or node --test for workspace checks."
                } else {
                    ""
                },
                json!(links)
            ));
        } else if let Some(sys) = sys {
            params["developerInstructions"] = json!(sys);
        }
    }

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
            let key = match self.protocol {
                NativeProtocol::CodexAppServer | NativeProtocol::LegacyCodex => "CODEX_HOME",
                NativeProtocol::ClaudeStream => "CLAUDE_CONFIG_DIR",
                NativeProtocol::GeminiAcp => "GEMINI_CLI_HOME",
                _ => return Err(Denied),
            };
            cmd.env(key, path);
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

    pub(super) async fn watchdog(
        &self,
        host: &impl NativeHost,
        cancel: &TurnCancel,
        pid: nix::unistd::Pid,
        settled: &AtomicBool,
    ) -> AgentError {
        let mut next = Instant::now() + Duration::from_millis(250);
        let mut busy = false;
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if cancel.is_cancelled() {
                return Stale;
            }
            if Instant::now() >= self.expires {
                return AgentError::Timeout;
            }
            if Instant::now() >= next {
                // Only the passive check can defer a busy read. Approval and dispatch never do.
                match self.current(host, cancel) {
                    Ok(()) => busy = false,
                    Err(AgentError::Conflict) if !busy => busy = true,
                    Err(e) => return e,
                }
                next = Instant::now() + Duration::from_millis(250);
            }
            if !settled.load(Ordering::Acquire) && !alive(pid) {
                tokio::task::yield_now().await;
                return Unavailable;
            }
        }
    }

    pub(super) fn current(&self, host: &impl NativeHost, cancel: &TurnCancel) -> Result<()> {
        if Instant::now() >= self.expires {
            return Err(AgentError::Timeout);
        }
        if cancel.is_cancelled()
            || self.generation == 0
            || host.binding()? != *self
            || self.root.canonicalize().map_err(|_| Unavailable)? != self.root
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
                .map_err(|_| Unavailable)?;
            if r.root.canonicalize().map_err(|_| Unavailable)? != r.root
                || (m.dev(), m.ino()) != r.identity
                || [&self.root, &self.private_home]
                    .into_iter()
                    .chain(self.linked_roots[..index].iter().map(|p| &p.root))
                    .any(|p| r.root.starts_with(p) || p.starts_with(&r.root))
            {
                return Err(Stale);
            }
        }
        let meta = self.root.symlink_metadata().map_err(|_| Unavailable)?;
        if !meta.is_dir() || (meta.dev(), meta.ino()) != self.identity {
            return Err(Stale);
        }
        Ok(())
    }
}

pub(in crate::live::native) fn http_failure(error: &Value) -> Option<AgentError> {
    let statuses = [&error["code"], &error["httpStatusCode"]];
    if statuses.iter().any(|s| **s == 401) {
        Some(AgentError::AuthExpired)
    } else if statuses.iter().any(|s| **s == 429) {
        Some(AgentError::Budget)
    } else {
        statuses
            .iter()
            .any(|s| !s.is_null() && !matches!(s.as_u64(), Some(408 | 500..=599)))
            .then_some(Denied)
    }
}

pub(in crate::live::native) fn codex_frame(frame: Result<Value>) -> Result<Value> {
    match frame {
        Err(AgentError::TooLarge) => Err(AgentError::InvalidFrame),
        other => other,
    }
}

fn symbolic_output(raw: &str, red: &SecretRedactor, mut paths: Vec<(&Path, String)>) -> String {
    let mut clean = raw.to_owned();
    clean.retain(|c| !c.is_control() || c == '\n');
    let mut clean = red.redact_for_diagnostic(&clean);
    paths.sort_by_key(|(p, _)| std::cmp::Reverse(p.as_os_str().len()));
    for (path, alias) in paths {
        if let Some(prefix) = path.to_str().filter(|s| s.len() > 1) {
            clean = clean.replace(prefix, &alias);
        }
    }
    for (prefix, depth, alias) in [
        ("/private/var/folders/", 3, "<tmp>"),
        ("/var/folders/", 3, "<tmp>"),
        ("/Volumes/", 1, "<vol>"),
    ] {
        while let Some(i) = clean.find(prefix) {
            let rest = &clean[i + prefix.len()..];
            let end = rest
                .find(|c| c == '\n' || (depth != 1 && matches!(c, '\'' | '"' | ':' | ' ')))
                .unwrap_or(rest.len());
            let n = rest[..end]
                .match_indices('/')
                .nth(depth - 1)
                .map_or(end, |(j, _)| j);
            clean.replace_range(i..i + prefix.len() + n, alias);
        }
    }
    hex_core::strip_host_home_prefixes(&clean)
}

fn failure_tail(text: &str) -> String {
    let noise =
        |s: &str| s.contains("DARWIN_USER_CACHE_DIR") || s.contains("NSPOSIXErrorDomain Code=5");
    let filtered;
    let text = if text.lines().any(|s| !s.trim().is_empty() && !noise(s)) {
        filtered = text
            .lines()
            .filter(|s| !noise(s))
            .collect::<Vec<_>>()
            .join("\n");
        &filtered
    } else {
        text
    };
    let text = text.trim();
    text[text.ceil_char_boundary(text.len().saturating_sub(320))..].to_owned()
}

impl NativeBinding {
    pub fn sanitize_failed_effect_text(&self, raw: &str, red: &SecretRedactor) -> String {
        let mut paths = vec![
            (self.root.as_path(), "<workspace>".into()),
            (self.private_home.as_path(), "<tmp>".into()),
        ];
        paths.extend(
            self.linked_roots
                .iter()
                .map(|r| (r.root.as_path(), format!("<linked:{}>", r.alias))),
        );
        failure_tail(&symbolic_output(raw, red, paths))
    }

    pub fn shell_receipt_text(raw: &str, red: &SecretRedactor, root: &Path) -> String {
        failure_tail(&symbolic_output(
            raw,
            red,
            vec![(root, "<workspace>".into())],
        ))
    }

    pub(in crate::live::native) fn codex_failure_text(
        &self,
        item: &Value,
        red: &SecretRedactor,
    ) -> String {
        let label = item["exitCode"].as_i64().map_or_else(
            || "Native action failed".to_owned(),
            |code| format!("Native command failed (exit_code={code})"),
        );
        for key in ["aggregatedOutput", "stderr", "output", "error"] {
            let field = &item[key];
            let Some(raw) = field.as_str().or_else(|| field["message"].as_str()) else {
                continue;
            };
            let text = self.sanitize_failed_effect_text(raw, red);
            if !text.is_empty() {
                return format!("{label}: {text}");
            }
        }
        label
    }
}

fn same_root(actual: &Value, expected: &Path) -> bool {
    actual.as_str().map(Path::new).is_some_and(|p| {
        p.is_absolute() && (p == expected || p.canonicalize().is_ok_and(|real| real == expected))
    })
}

impl NativeBinding {
    /// Normalize only system aliases. Resolving the suffix here could hide a workspace symlink.
    pub fn workspace_path(path: &Path) -> std::borrow::Cow<'_, Path> {
        #[cfg(target_os = "macos")]
        if (path.starts_with("/tmp") || path.starts_with("/var"))
            && let Ok(tail) = path.strip_prefix("/")
        {
            return Path::new("/private").join(tail).into();
        }
        path.into()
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
            let path = Self::workspace_path(Path::new(Self::permission_path(v).as_str()?));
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
            ["git" | "/usr/bin/git", "status"]
                | ["git" | "/usr/bin/git", "status", "--short" | "-s"]
                | ["git" | "/usr/bin/git", "diff", "--stat"]
                | ["git" | "/usr/bin/git", "-C", _, "status"]
                | ["git" | "/usr/bin/git", "-C", _, "status", "--short" | "-s"]
        ) && cmd
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ./_-".contains(&b))
    }

    pub const PATH_KEYS: &'static str = "file_path path file Path FilePath filePath directory Directory TargetFile AbsolutePath targetFile target_file absolutePath absolute_path DirectoryPath SearchPath SearchDirectory";
    /// Only the cached top-level Codex item carries a source enum. ACP uses source as a path.
    pub fn command_source(frame: &Value, item: &Value) -> bool {
        std::ptr::eq(&frame["item"], item)
            && frame["request"]["method"] == "item/commandExecution/requestApproval"
            && item["id"].is_string()
            && item["id"] == frame["request"]["params"]["itemId"]
            && item["type"] == "commandExecution"
            && matches!(
                item["source"].as_str(),
                Some("agent" | "userShell" | "unifiedExecStartup" | "unifiedExecInteraction")
            )
    }

    pub fn permission_path(read: &Value) -> &Value {
        if read.is_string() {
            read
        } else {
            &read["path"]["path"]
        }
    }

    /// The only extensible permission here is a bounded set of explicit read paths.
    pub fn permission_reads(v: &Value) -> Option<&[Value]> {
        let empty = |x: &Value| x.is_null() || x.as_array().is_some_and(Vec::is_empty);
        let keys = |x: &Value, names: &[&str]| {
            x.is_null()
                || x.as_object()
                    .is_some_and(|m| m.keys().all(|k| names.contains(&k.as_str())))
        };
        let fs = &v["fileSystem"];
        let net = &v["network"];
        let inert = |x: &Value| {
            x.is_null()
                || x.as_object()
                    .is_some_and(|m| m.values().all(|v| v.is_null() || v == false))
        };
        if !keys(v, &["fileSystem", "network", "macos", "macOs"])
            || !inert(&v["macos"])
            || !inert(&v["macOs"])
            || !keys(net, &["enabled"])
            || !(net["enabled"].is_null() || net["enabled"] == false)
            || !keys(fs, &["read", "write", "entries", "globScanMaxDepth"])
            || !empty(&fs["write"])
            || !(fs["globScanMaxDepth"].is_null() || fs["globScanMaxDepth"].is_u64())
        {
            return None;
        }
        if !empty(&fs["entries"]) {
            let entries = fs["entries"].as_array()?;
            return (empty(&fs["read"])
                && entries.len() <= 64
                && entries.iter().all(|entry| {
                    let path = &entry["path"];
                    keys(entry, &["access", "path"])
                        && entry["access"] == "read"
                        && keys(path, &["type", "path"])
                        && path["type"] == "path"
                        && path["path"]
                            .as_str()
                            .is_some_and(|s| Path::new(s).is_absolute())
                }))
            .then_some(entries.as_slice());
        }
        if fs["read"].is_null() {
            return Some(&[]);
        }
        let paths = fs["read"].as_array()?;
        (paths.len() <= 64 && paths.iter().all(Value::is_string)).then_some(paths.as_slice())
    }
}

impl NativeBinding {
    pub fn readonly_actions(params: &Value, item: &Value) -> bool {
        // This is only a lower bound. The host must prove every shell segment and path.
        let old = &item["command"];
        let new = &params["command"];
        if !old.is_null() && !new.is_null() && old != new && params["commandActions"].is_null() {
            return false;
        }
        [item, params].iter().all(|v| {
            let actions = &v["commandActions"];
            actions.is_null()
                || actions.as_array().is_some_and(|a| {
                    !a.is_empty()
                        && a.iter().all(|x| {
                            matches!(
                                x["type"].as_str(),
                                Some("read" | "listFiles" | "search" | "unknown")
                            )
                        })
                })
        })
    }

    pub(in crate::live::native) fn verify_codex_thread(&self, result: &Value) -> Result<()> {
        let policy = &result["sandbox"];
        let expected = self.codex_turn_sandbox();
        let failure = AgentError::Incompatible;
        if result["approvalsReviewer"] != "user"
            || result.get("cwd").is_some_and(|v| !same_root(v, &self.root))
            || result["approvalPolicy"] != self.codex_approval()
            || [
                "type",
                "networkAccess",
                "excludeTmpdirEnvVar",
                "excludeSlashTmp",
            ]
            .iter()
            .any(|key| policy[*key] != expected[*key])
        {
            return Err(failure);
        }
        if self.codex_writable() {
            // current() has pinned canonical, distinct roots. Reject aliases and duplicates.
            let roots = policy["writableRoots"].as_array().ok_or(failure)?;
            let linked = expected["writableRoots"].as_array().ok_or(failure)?;
            if roots.len() != linked.len() || linked.iter().any(|root| !roots.contains(root)) {
                return Err(failure);
            }
        } else if !policy["writableRoots"].is_null()
            && !policy["writableRoots"]
                .as_array()
                .is_some_and(Vec::is_empty)
        {
            return Err(failure);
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
            let mut v = codex_frame(self.read().await)?;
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
            self.check_codex_reply(&v, id, AgentError::Incompatible)?;
            return Ok(v["result"].take());
        }
    }

    pub(in crate::live::native) fn check_codex_reply(
        &mut self,
        v: &Value,
        id: u64,
        mismatch: AgentError,
    ) -> Result<()> {
        if v["id"] != id {
            return Err(mismatch);
        }
        if let Some(error) = v.get("error") {
            let code = error["code"].as_i64().ok_or(mismatch)?;
            if code == -32601 || !error["message"].is_string() || v.get("result").is_some() {
                return Err(mismatch);
            }
            let reason = if code == 401 {
                AgentError::AuthExpired
            } else if code == 429 {
                AgentError::Budget
            } else if !matches!(code, -32099..=-32000 | -32603 | 408 | 500..=599) {
                Denied
            } else {
                crate::live::native::codex_app_server::service_error(&error["data"])
            };
            if mismatch == Stale && reason != AgentError::AuthExpired {
                return Err(Stale);
            }
            if self.turn > 0 {
                return self.transport_failure(reason);
            }
            return Err(reason);
        }
        if !v["result"].is_object() {
            return Err(mismatch);
        }
        Ok(())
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
            let mut v = codex_frame(self.read().await)?;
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
                && (p["turnId"] == active || p.get("turnId").is_some_and(Value::is_null))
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
                && matches!(
                    p["mode"].as_str(),
                    Some("form" | "openai/form" | "openaiForm")
                )
                && (p["environmentId"].is_null() || acp_identifier(&p["environmentId"]).is_ok())
                && schema.as_object().is_some_and(|m| {
                    m.keys().all(|key| {
                        let k = key.as_str();
                        matches!(k, "type" | "properties" | "$schema" | "required")
                    })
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
        self.path_reason(
            call,
            matches!(call["kind"].as_str(), Some("read" | "search")),
        )
        .unwrap_or_else(|| SchemaRejected {
            tool_name: name.into(),
        })
    }

    fn path_reason(&self, value: &Value, read: bool) -> Option<AcpRejectionReason> {
        self.path_reason_in(value, value, read)
    }

    fn path_reason_in(
        &self,
        frame: &Value,
        value: &Value,
        read: bool,
    ) -> Option<AcpRejectionReason> {
        use AcpRejectionReason::*;
        match value {
            Value::Array(xs) => xs.iter().find_map(|x| self.path_reason_in(frame, x, read)),
            Value::Object(obj) => obj.iter().find_map(|(key, x)| {
                if key == "source" && NativeBinding::command_source(frame, value) {
                    return None;
                }
                let target = NativeBinding::PATH_KEYS
                    .split_ascii_whitespace()
                    .chain([
                        "cwd",
                        "Cwd",
                        "movePath",
                        "move_path",
                        "source",
                        "destination",
                    ])
                    .any(|k| k == key);
                if let Some(path) = x.as_str().filter(|_| target) {
                    if path.split(['/', '\\']).any(protected_segment) {
                        return Some(ProtectedPathDenied {
                            rel_path: "[redacted]".into(),
                        });
                    }
                    if !read
                        && self
                            .binding()
                            .linked_roots
                            .iter()
                            .any(|r| r.read_only && Path::new(path).starts_with(&r.root))
                    {
                        return Some(PolicyDenied {
                            reason: "Read-only linked workspace",
                        });
                    }
                }
                self.path_reason_in(frame, x, read)
            }),
            _ => None,
        }
    }

    // Poll once per frame. A stale binding may only retire already registered effects in memory.
    pub(in crate::live::native) fn drain_codex(
        &mut self,
        first: Value,
        active: &str,
        items: &std::collections::HashMap<String, Value>,
    ) {
        use std::task::{Context, Poll, Waker};
        let mut current = Some(first);
        for _ in 0..64 {
            if self.in_flight_direct_effects.is_empty() {
                break;
            }
            let frame = if let Some(v) = current.take() {
                v
            } else {
                let mut read = std::pin::pin!(self.pipe.read());
                match read.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                    Poll::Ready(Ok(v)) => v,
                    _ => break,
                }
            };
            let p = &frame["params"];
            let item = &p["item"];
            if frame.get("id").is_none()
                && frame["method"] == "item/completed"
                && p["threadId"] == self.id
                && p["turnId"] == active
                && let Some(key) = item["id"].as_str()
                && items
                    .get(key)
                    .is_some_and(|start| start["type"] == item["type"])
                && (matches!(item["status"].as_str(), Some("failed" | "declined"))
                    || item["status"] == "completed"
                        && (item["type"] == "fileChange" || item["exitCode"].is_i64()))
            {
                self.in_flight_direct_effects.remove(key);
            }
        }
    }

    pub(in crate::live::native) fn reject(
        &self,
        reason: &AcpRejectionReason,
        request: &Value,
    ) -> Result<()> {
        let preview = if matches!(reason, AcpRejectionReason::ProtectedPathDenied { .. }) {
            None
        } else {
            let binding = self.binding();
            engine_policy::safe_rejection_preview(
                request,
                self.guard(),
                (&binding.root, &binding.linked_roots),
            )
        };
        self.host().on_acp_rejection(reason, preview)
    }

    pub(in crate::live::native) async fn permit_with_risk(
        &mut self,
        id: &Value,
        request: &Value,
        floor: Risk,
        rejected_tool: &mut bool,
    ) -> Result<Option<Risk>> {
        let mut reason = None;
        let result = self.permit_checked(id, request, floor, &mut reason).await?;
        *rejected_tool = reason.is_some();
        if result.is_none() {
            self.reject(
                &reason.unwrap_or(AcpRejectionReason::PolicyDenied {
                    reason: "Unverified native action",
                }),
                request,
            )?;
        }
        Ok(result)
    }

    pub(in crate::live::native) fn reserve_request_id(&mut self, id: &Value) -> Result<()> {
        if self.seen.len() >= 2048
            || !(id.is_u64() || acp_identifier(id).is_ok())
            || !self.seen.insert(id.to_string())
        {
            return Err(AgentError::InvalidFrame);
        }
        Ok(())
    }

    pub(in crate::live::native) async fn permit_checked(
        &mut self,
        id: &Value,
        request: &Value,
        floor: Risk,
        reason: &mut Option<AcpRejectionReason>,
    ) -> Result<Option<Risk>> {
        self.check()?;
        if self.binding().protocol != NativeProtocol::CodexAppServer {
            self.reserve_request_id(id).map_err(|_| Stale)?;
        }
        let mode = self.binding().mode();
        if mode == Mode::ReadOnlyPlan && floor != Risk::ReadOnlyProbe {
            *reason = Some(AcpRejectionReason::ReadOnlyPlanDenied);
            return Ok(None);
        }
        if self.binding().protocol == NativeProtocol::ClaudeStream
            && floor != Risk::ReadOnlyProbe
            && let Some(key) = request.get("tool_use_id")
            && (acp_identifier(key).is_err()
                || key
                    .as_str()
                    .is_some_and(|k| self.in_flight_direct_effects.contains(k)))
        {
            *reason = Some(AcpRejectionReason::PolicyDenied {
                reason: "Uncorrelated tool result",
            });
            return Ok(None);
        }
        let host = self.host();
        let (classified, hook) = match host.classify_for_review(request, reason) {
            Ok(v) => v,
            Err(AgentError::InvalidFrame) => {
                *reason = Some(AcpRejectionReason::SchemaRejected {
                    tool_name: "native".into(),
                });
                return Ok(None);
            }
            Err(Denied) if matches!(reason, Some(AcpRejectionReason::CommandPolicyDenied)) => {
                let input = if request["toolCall"].is_object() {
                    &request["toolCall"]["rawInput"]
                } else if request["item"].is_object() {
                    &request["item"]
                } else {
                    &request["input"]
                };
                *reason = Some(command_rejection(input));
                return Ok(None);
            }
            Err(Denied) => {
                *reason = Some(
                    self.path_reason(request, floor == Risk::ReadOnlyProbe)
                        .unwrap_or(AcpRejectionReason::PolicyDenied {
                            reason: "Workspace permission boundary",
                        }),
                );
                return Ok(None);
            }
            Err(err) if self.binding().protocol == NativeProtocol::CodexAppServer => {
                return Err(err);
            }
            Err(_) => return Ok(None),
        };
        if self.binding().protocol == NativeProtocol::CodexAppServer
            && floor == Risk::CommandExec
            && classified == Risk::ReadOnlyProbe
        {
            *reason = Some(AcpRejectionReason::PolicyDenied {
                reason: "Conflicting command scope",
            });
            return Ok(None);
        }
        let risk = floor.max(classified);
        if mode == Mode::ReadOnlyPlan && (hook || risk != Risk::ReadOnlyProbe) {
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
        let receipt = match host
            .review_decision(&call, request)
            .await
            .inspect_err(|_| self.diagnostic = Some(AcpDiagnostic::HostReview))?
        {
            Ok(r) => r,
            Err(why) => {
                *reason = Some(why);
                return Ok(None);
            }
        };
        self.diagnostic = Some(AcpDiagnostic::HostCommit);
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
            return Err(Stale);
        }
        let expires = receipt.expires;
        host.consume(receipt)?;
        self.approved_until = Some(expires);
        self.diagnostic = None;
        self.check()?;
        if self.binding().protocol == NativeProtocol::ClaudeStream && risk != Risk::ReadOnlyProbe {
            let key = request["tool_use_id"]
                .as_str()
                .map_or_else(|| format!("untracked/{}:{id}", self.turn), str::to_owned);
            self.in_flight_direct_effects.insert(key);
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

pub(super) fn protected_segment(part: &str) -> bool {
    hex_core::is_builtin_high_risk_segment(part)
        || matches!(
            part.to_ascii_lowercase().as_str(),
            ".git" | ".hexagon" | ".mcp.json" | ".ssh" | ".hexignore" | "hooks.json"
        )
        || part
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case(".env"))
}

#[path = "preview.rs"]
mod preview;
pub(super) use preview::command_preview;

fn command_rejection(input: &Value) -> AcpRejectionReason {
    let protected = NativeBinding::COMMAND_KEYS
        .split_ascii_whitespace()
        .chain(["cwd", "Cwd"])
        .filter_map(|key| input[key].as_str())
        .any(|text| {
            text.split(|c: char| c.is_whitespace() || "/\\='\"<>;|&".contains(c))
                .any(protected_segment)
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

#[cfg(test)]
pub(in crate::live::native) fn test_binding() -> NativeBinding {
    NativeBinding {
        linked_roots: vec![LinkedNativeRoot {
            alias: "docs".into(),
            root: "/linked".into(),
            identity: (1, 3),
            read_only: true,
        }],
        account_home_override: None,
        subject: BotId::from_uuid(hex_core::UuidV7::from_parts(3, 0, [3; 8])),
        session: SessionId::from_uuid(hex_core::UuidV7::from_parts(4, 0, [4; 8])),
        generation: 1,
        root: "/primary".into(),
        identity: (1, 2),
        private_home: "/private".into(),
        protocol: NativeProtocol::CodexAppServer,
        binary: sha256(b"fixture"),
        requested: Mode::ControlledApproval,
        ancestor: Mode::FullAutonomy,
        organization: Mode::FullAutonomy,
        capability: Mode::FullAutonomy,
        workspace_bound: true,
        expires: Instant::now() + Duration::from_secs(30),
        ade: None,
    }
}

#[test]
fn inv_perm_02_a2_thread_echo_is_binding() {
    let mut binding = test_binding();
    for (mode, policy, kind) in [
        (Mode::ReadOnlyPlan, "on-request", "readOnly"),
        (Mode::ControlledApproval, "untrusted", "workspaceWrite"),
        (Mode::WorkspaceAuto, "untrusted", "workspaceWrite"),
        (Mode::FullAutonomy, "never", "workspaceWrite"),
    ] {
        binding.requested = mode;
        let expected = json!(policy);
        assert_eq!(binding.codex_approval(), policy);
        let mut echo = json!({"approvalPolicy":policy,"approvalsReviewer":"user",
            "sandbox":binding.codex_turn_sandbox()});
        if kind == "workspaceWrite" {
            assert_eq!(
                binding.codex_sandbox()["writableRoots"],
                json!(["/primary"])
            );
            assert_eq!(echo["sandbox"]["writableRoots"], json!([]));
            let mut missing = echo.clone();
            if let Some(obj) = missing["sandbox"].as_object_mut() {
                obj.remove("writableRoots");
            }
            assert!(binding.verify_codex_thread(&missing).is_err());
            let mut downgraded = echo.clone();
            downgraded["approvalPolicy"] = json!("on-request");
            assert!(binding.verify_codex_thread(&downgraded).is_err());
            let mut linked = binding.clone();
            for root in ["/rw-a", "/rw-b"] {
                linked.linked_roots.push(LinkedNativeRoot {
                    alias: root[1..].into(),
                    root: root.into(),
                    identity: (1, 4),
                    read_only: false,
                });
            }
            let launch = linked.codex_thread_params();
            assert_eq!(launch["approvalPolicy"], expected);
            assert_eq!(launch["approvalsReviewer"], "user");
            assert_eq!(launch["sandbox"], "workspace-write");
            assert_eq!(
                launch["config"]["sandbox_workspace_write"],
                json!({
                    "writable_roots":["/primary","/rw-a","/rw-b"],
                    "network_access":false,"exclude_tmpdir_env_var":true,"exclude_slash_tmp":true
                })
            );
            assert_eq!(
                linked.codex_turn_sandbox()["writableRoots"],
                json!(["/rw-a", "/rw-b"])
            );
            let mut reply = echo.clone();
            for invalid in [
                json!([]),
                json!(["/rw-a"]),
                json!(["/rw-a", "/rw-a"]),
                json!(["/linked", "/rw-b"]),
                json!(["/rw-a", "/rw-b", "/primary"]),
                json!(["/rw-a", "/rw-b", "/outside"]),
                json!(["/rw-a", "/rw-b/."]),
            ] {
                reply["sandbox"]["writableRoots"] = invalid;
                assert!(linked.verify_codex_thread(&reply).is_err());
            }
            reply["sandbox"]["writableRoots"] = json!(["/rw-b", "/rw-a"]);
            assert!(linked.verify_codex_thread(&reply).is_ok());
        }
        assert_eq!(echo["sandbox"]["type"], kind);
        assert!(binding.verify_codex_thread(&echo).is_ok());
        for field in ["approvalPolicy", "approvalsReviewer"] {
            let mut bad = echo.clone();
            if let Some(map) = bad.as_object_mut() {
                map.remove(field);
            }
            assert!(binding.verify_codex_thread(&bad).is_err());
            bad[field] = json!("other");
            assert!(binding.verify_codex_thread(&bad).is_err());
        }
        for key in ["networkAccess", "excludeTmpdirEnvVar", "excludeSlashTmp"] {
            let mut bad = echo.clone();
            bad["sandbox"][key] = json!(key == "networkAccess");
            assert!(binding.verify_codex_thread(&bad).is_err());
        }
        echo["sandbox"]["writableRoots"] = json!(["/primary", "/linked"]);
        assert!(binding.verify_codex_thread(&echo).is_err());
    }
}

#[cfg(test)]
#[test]
fn inv_v418_sec2_01_hint_follows_effective_mode() {
    let mut binding = test_binding();
    binding.requested = Mode::FullAutonomy;
    for mode in [
        Mode::FullAutonomy,
        Mode::WorkspaceAuto,
        Mode::ControlledApproval,
        Mode::ReadOnlyPlan,
    ] {
        binding.capability = mode;
        let mut params = json!({});
        binding.codex_instructions(&mut params, None);
        let prompt = params["developerInstructions"].as_str().unwrap_or_default();
        assert_eq!(
            prompt.contains("npx require L2 human approval"),
            mode == Mode::WorkspaceAuto
        );
        assert_eq!(prompt.contains("node --test"), mode == Mode::WorkspaceAuto);
    }
}

#[cfg(test)]
#[test]
fn inv_v418_sec1_01_to_03_receipts() {
    let red = SecretRedactor::new();
    let mut binding = test_binding();
    binding.root = "/Volumes/d/repo".into();
    binding.private_home = "/private/p".into();
    binding.linked_roots[0].root = "/Volumes/d/repo/docs".into();
    let raw = "DARWIN_USER_CACHE_DIR\nNSPOSIXErrorDomain Code=5\nfatal: /Volumes/d/repo/file /Volumes/d/repo/docs/x /private/p/y /private/var/folders/ab/uuid/T/foo /Users/tester/test /Volumes/QA Drive/out /Users/enduser\n/home/lastuser";
    let direct = NativeBinding::shell_receipt_text(raw, &red, &binding.root);
    assert!(
        direct.contains("<workspace>/file")
            && !direct.contains("/Volumes/")
            && !direct.contains("DARWIN")
    );
    let item = json!({"exitCode":128,"aggregatedOutput":raw});
    let update = json!({"status":"failed","rawOutput":{"output":raw}});
    for msg in [
        binding.codex_failure_text(&item, &red),
        super::super::gemini::acp_failure(&update, &red, &binding).unwrap_or_default(),
    ] {
        assert!(
            msg.contains("fatal: <workspace>/file <linked:docs>/x <tmp>/y <tmp>/foo <home>/test"),
            "{msg}"
        );
        assert!(!msg.contains("DARWIN") && !msg.contains("NSPOSIX"));
        for forbidden in ["QA Drive", "Drive/", "enduser", "lastuser"] {
            assert!(!msg.contains(forbidden), "{msg}");
        }
    }
    assert!(
        binding
            .codex_failure_text(&json!({"stderr":"NSPOSIXErrorDomain Code=5"}), &red)
            .contains("Code=5")
    );
}

#[test]
fn inv_v49_sec5_01_redact_before_utf8_tail() {
    let binding = test_binding();
    let red = SecretRedactor::new();
    let label = "Native command failed (exit_code=128)";
    for output in [Value::Null, json!("  ")] {
        let mut item = json!({"exitCode":128,"aggregatedOutput":output});
        assert_eq!(binding.codex_failure_text(&item, &red), label);
        item["error"] = json!({"message":"error detail"});
        assert_eq!(
            binding.codex_failure_text(&item, &red),
            format!("{label}: error detail")
        );
        item["output"] = json!("other");
        item["stderr"] = json!("fatal: actual");
        assert_eq!(
            binding.codex_failure_text(&item, &red),
            format!("{label}: fatal: actual")
        );
        item["aggregatedOutput"] = json!(format!(
            "{} fatal: /home/tester/repo ghp_1234567890abcdefghijklmnop",
            "字".repeat(180)
        ));
        let detail = binding.codex_failure_text(&item, &red);
        assert!(
            detail.contains("fatal:") && !detail.contains("tester") && !detail.contains("ghp_")
        );
        assert!((318..=320).contains(&(detail.len() - label.len() - 2)));
    }
}

#[test]
fn inv_v416_sec1_04_05_safe_denials() {
    let red = SecretRedactor::new();
    let preview = |cmd: &str| {
        engine_policy::safe_rejection_preview(
            &json!({"item":{"command":cmd}}),
            &red,
            (Path::new("/primary"), &[]),
        )
    };
    for (cmd, label) in [
        ("ls -la .. 2>&1", "ls -la <parent>"),
        ("cd .. && ls -la", "cd <parent> && ls -la"),
        ("ls -la ripple-atlas://", "ls -la <alias://>"),
        ("ls -la /etc 2>/dev/null", "ls -la <outside>"),
        ("ls -L .", "ls -L"),
    ] {
        assert_eq!(preview(cmd).as_deref(), Some(label), "{cmd}");
    }
    for path in [
        ".git",
        ".env",
        ".ssh/id",
        ".hexagon",
        "hooks.json",
        ".hexignore",
    ] {
        assert!(preview(&format!("cd /tmp/{path} && ls -la 2>&1")).is_none());
    }
}

#[test]
fn inv_v414_sec2_preview() {
    let red = SecretRedactor::new();
    for shell in ["sh", "/bin/bash", "/bin/zsh"] {
        for flag in ["-lc", "-cl", "-c"] {
            for (cmd, expected) in [
                ("rg --files ../atlas", "rg --files <parent>"),
                ("python3 -c script", "python3 -c"),
                ("find .", "find"),
                ("jq x", "jq"),
            ] {
                let request =
                    json!({"command":format!("{shell} {flag} 'cd \"private dir\" && {cmd}'")});
                assert_eq!(
                    command_preview(&request, &red, (Path::new("/primary"), &[])).as_deref(),
                    Some(expected)
                );
            }
        }
    }
    for cmd in [
        "cat .env",
        "rg --files .git",
        "cat ~/.ssh/a",
        "cat sk-abcdefghijklmnopqrstuvwxyz123456",
        "bash -c \"cat secret\"",
    ] {
        assert!(
            command_preview(
                &json!({"command":format!("sh -c '{cmd}'")}),
                &red,
                (Path::new("/primary"), &[])
            )
            .is_none()
        );
    }
}

#[test]
fn inv_v415_sec1_07_to_09_preview_only_static_skeletons() {
    let red = SecretRedactor::new();
    let preview = |cmd: &str| {
        engine_policy::safe_rejection_preview(
            &json!({"item":{"command":cmd},"request":{"params":{"itemId":"aB12cD34eF56gH78iJ90kL12mN34oP56"}}}),
            &red,
            (Path::new("/primary"), &[]),
        )
    };
    for (cmd, label) in [
        ("ls -la && python3 -c \"print(1)\n\"", "ls && python3 -c"),
        ("git add .; git commit -m hello", "git add && git commit"),
        ("find . -name .git -prune -o -print | head", "find && head"),
        ("grep -rn --exclude-dir=.git x . | wc -l", "grep && wc"),
        ("rg -g '!.git/**' pattern", "rg"),
    ] {
        assert_eq!(preview(cmd).as_deref(), Some(label), "{cmd}");
    }
    assert!(preview("rg -e -g !.git/**").is_none());
    assert!(
        command_preview(
            &json!({"command":"ls", "id":{"name":".env"}}),
            &red,
            (Path::new("/primary"), &[])
        )
        .is_none()
    );
    for arg in [
        ".git/config",
        ".env.local",
        ".ssh/id",
        ".hexagon/x",
        "hooks.json",
        ".mcp.json",
        "sk-abcdefghijklmnopqrstuvwxyz123456",
        ".g'it'/config",
        ".git/HEAD",
    ] {
        assert!(
            preview(&format!(
                "ls && grep -r --exclude-dir=.git x . && cat {arg}"
            ))
            .is_none(),
            "{arg}"
        );
    }
}

#[test]
fn inv_v417_sec1_05_root_aware_preview() {
    let red = SecretRedactor::new();
    let links = [("atlas", true), ("studio", false)].map(|(name, read_only)| LinkedNativeRoot {
        alias: name.into(),
        root: format!("/work/orbit-{name}").into(),
        identity: (1, 2),
        read_only,
    });
    let preview = |cmd: &str| {
        engine_policy::safe_rejection_preview(
            &json!({"command":cmd}),
            &red,
            (Path::new("/work/main"), &links),
        )
    };
    for bin in [
        "ls -la",
        "rg --files",
        "find",
        "grep",
        "cat",
        "head",
        "tail",
        "tree",
        "stat",
        "file",
        "du",
        "cd",
    ] {
        for (path, category) in [
            ("/work/main/docs", "<workspace>"),
            ("/work/main-copy", "<outside>"),
            ("/work/orbit-atlas", "<linked-ro>"),
            ("/work/orbit-studio/a", "<linked-rw>"),
            ("/work/orbit-atlas-old", "<outside>"),
            ("/work/main/../other", "<parent>"),
            ("/work/main/atlas://docs", "<alias://>"),
        ] {
            assert_eq!(
                preview(&format!("{bin} {path}")),
                Some(format!("{bin} {category}"))
            );
        }
        for path in [
            ".env.local",
            ".ssh/key",
            "hooks.json",
            "sk-live-1234567890abcdefghijklmnop",
        ] {
            assert!(preview(&format!("{bin} /work/orbit-atlas/{path}")).is_none());
        }
    }
}
