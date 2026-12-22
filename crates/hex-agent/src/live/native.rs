//! macOS/Unix private process group. Never signal a supplied or reaped PID.
use super::*;
use crate::cli_selection::{Evidence, Product, Target, selection_args, valid_version};
use CliVersion::{ClaudeStreamV1, CodexExecV1, GeminiStreamV1};
use hex_core::SessionPermissionMode;
use session::{NativeBinding, NativeProtocol};
use std::{
    fs::{File, Metadata},
    io::Read,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
mod claude_stream;
mod codex_app_server;
mod gemini;
mod prepare;
mod process;
pub mod session;
mod trust;
#[cfg(test)]
pub(super) use prepare::reserve_all;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    Codex,
    Claude,
    Gemini,
    Agy,
    #[cfg(test)]
    Fixture(&'static str),
}
fn identity(meta: &Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn open_executable(path: &Path) -> Result<File> {
    File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Denied)
}

// Reject env/node shims and implicit shell fallback. The host must attest the
// entire executable, including the body of any fixed system-shell script.
fn check_launcher(file: &mut File, mode: u32) -> Result<()> {
    let mut header = [0; 10];
    file.read_exact(&mut header).map_err(|_| Denied)?;
    let native = if cfg!(target_os = "macos") {
        matches!(
            &header[..4],
            b"\xcf\xfa\xed\xfe" | b"\xca\xfe\xba\xbe" | b"\xca\xfe\xba\xbf"
        )
    } else {
        header.starts_with(b"\x7fELF")
    };
    if mode & 0o111 == 0 || (!native && header != *b"#!/bin/sh\n") {
        return Err(Denied);
    }
    Ok(())
}

struct VerifiedSpec {
    home: Option<PathBuf>,
    expected_sha256: hex_core::ContentDigest,
    node: Option<trust::VerifiedNode>,
}

/// The host verifies the installation fingerprint/version before binding.
/// Only fixed local user installations and fixed commands are supported.
pub struct Installation {
    engine: Engine,
    path: PathBuf,
    identity: (u64, u64, i64, i64),
    selection: Vec<String>,
    acp_model: Option<String>,
    verified: Option<VerifiedSpec>,
    #[cfg(test)]
    pub(super) before_ready: Option<Box<dyn FnOnce() + Send>>,
}
impl Installation {
    /// For a dedicated daemon worker without an ambient runtime.
    pub fn serve_blocking(
        self,
        host: &impl session::NativeHost,
        resume: Option<&str>,
        turns: tokio::sync::mpsc::Receiver<session::NativeTurn>,
        cancel: TurnCancel,
    ) -> Result<()> {
        on_worker(
            self.serve(host, resume, turns, cancel),
            AgentError::Incompatible,
            Unavailable,
        )
    }

    pub(super) fn draft_source(&self) -> Result<DraftSource> {
        Ok(match self.engine {
            Engine::Codex => DraftSource::Codex,
            Engine::Agy => DraftSource::Agy,
            Engine::Claude | Engine::Gemini => return Err(Denied),
            #[cfg(test)]
            Engine::Fixture(_) => DraftSource::Fixture,
        })
    }
    #[cfg(test)]
    pub(super) fn fixture(script: &'static str) -> Result<Self> {
        Self::pin(Engine::Fixture(script))
    }
    pub fn codex() -> Result<Self> {
        Self::pin(Engine::Codex)
    }
    /// Requires a host-verified build supporting restricted print mode (2.1.248+).
    pub fn claude() -> Result<Self> {
        Self::pin(Engine::Claude)
    }
    /// Host must verify headless plan and deny-policy support, including local overrides.
    pub fn gemini() -> Result<Self> {
        Self::pin(Engine::Gemini)
    }
    pub fn agy() -> Result<Self> {
        Self::pin(Engine::Agy)
    }
    /// Bind a daemon-verified executable inside the controlled trust roots.
    /// `engine` must be `"codex"`, `"claude"`, `"gemini"`, or `"agy"`.
    pub fn from_verified_path(
        engine: &str,
        canonical_path: PathBuf,
        expected_sha256: hex_core::ContentDigest,
        verified_node: Option<(PathBuf, hex_core::ContentDigest)>,
    ) -> Result<Self> {
        let home = std::env::home_dir().ok_or(Denied)?;
        Self::from_verified_path_in(
            engine,
            home,
            false,
            canonical_path,
            expected_sha256,
            verified_node,
        )
    }
    /// Bind a daemon-verified executable against an explicit host home directory.
    pub fn from_verified_path_with_home(
        engine: &str,
        home: PathBuf,
        canonical_path: PathBuf,
        expected_sha256: hex_core::ContentDigest,
        verified_node: Option<(PathBuf, hex_core::ContentDigest)>,
    ) -> Result<Self> {
        Self::from_verified_path_in(
            engine,
            home,
            true,
            canonical_path,
            expected_sha256,
            verified_node,
        )
    }
    fn from_verified_path_in(
        engine: &str,
        home: PathBuf,
        pin_home: bool,
        canonical_path: PathBuf,
        expected_sha256: hex_core::ContentDigest,
        verified_node: Option<(PathBuf, hex_core::ContentDigest)>,
    ) -> Result<Self> {
        let parsed = match engine {
            "codex" => Engine::Codex,
            "claude" => Engine::Claude,
            "gemini" => Engine::Gemini,
            "agy" => Engine::Agy,
            _ => return Err(Denied),
        };
        let node_ref = verified_node.as_ref().map(|(p, h)| (p.as_path(), *h));
        let verified = trust::verify_path(&home, &canonical_path, expected_sha256, node_ref)?;
        Ok(Self {
            engine: parsed,
            path: canonical_path,
            identity: verified.identity,
            selection: Vec::new(),
            acp_model: None,
            verified: Some(VerifiedSpec {
                home: pin_home.then_some(home),
                expected_sha256,
                node: verified.node,
            }),
            #[cfg(test)]
            before_ready: None,
        })
    }
    fn pin(engine: Engine) -> Result<Self> {
        Self::pin_in(engine, &std::env::home_dir().ok_or(Denied)?)
    }
    fn pin_in(engine: Engine, home: &Path) -> Result<Self> {
        let name = match engine {
            Engine::Codex => "codex",
            Engine::Claude => "claude",
            Engine::Gemini => "gemini",
            Engine::Agy => "agy",
            #[cfg(test)]
            Engine::Fixture(_) => "/bin/sh",
        };
        let original = home.join(".local/bin").join(name);
        #[cfg(test)]
        let original = if matches!(engine, Engine::Fixture(_)) {
            original.canonicalize().map_err(|_| Unavailable)?
        } else {
            original
        };
        let path = original.canonicalize().map_err(|_| Unavailable)?;
        if path != original {
            let allowed = match engine {
                Engine::Codex => {
                    path.starts_with(home.join(".codex/packages/standalone"))
                        && path.ends_with("bin/codex")
                }
                Engine::Claude => {
                    path.parent() == Some(&home.join(".local/share/claude/versions"))
                        && path
                            .file_name()
                            .and_then(|v| v.to_str())
                            .is_some_and(valid_version)
                }
                _ => false,
            };
            if !allowed {
                return Err(Denied);
            }
        }
        let mut file = open_executable(&path)?;
        let meta = file.metadata().map_err(|_| Denied)?;
        if !meta.is_file() || meta.mode() & 0o022 != 0 {
            return Err(Denied);
        }
        if matches!(engine, Engine::Claude | Engine::Gemini) {
            check_launcher(&mut file, meta.mode())?;
        }
        Ok(Self {
            engine,
            path,
            identity: identity(&meta),
            selection: Vec::new(),
            acp_model: None,
            verified: None,
            #[cfg(test)]
            before_ready: None,
        })
    }
    pub fn with_acp_model(mut self, model: impl Into<String>) -> Result<Self> {
        let model = model.into();
        if self.engine != Engine::Agy
            || !valid_id(&model)
            || SecretRedactor::new().inspect(&model).is_err()
        {
            return Err(Denied);
        }
        self.acp_model = Some(model);
        Ok(self)
    }
    /// The host attests the version and capabilities independently. `binary` is
    /// SHA-256 of the executable bytes, distinct from the host's installation pin.
    pub fn with_selection(
        mut self,
        target: Target<'_>,
        requested: Option<EffortLevel>,
        evidence: Option<&Evidence<'_>>,
    ) -> Result<Self> {
        if !matches!(
            (self.engine, target.product),
            (Engine::Codex, Product::Codex)
                | (Engine::Claude, Product::Claude)
                | (Engine::Gemini, Product::Gemini)
        ) {
            return Err(Denied);
        }
        if self.engine == Engine::Claude
            && self.verified.is_none()
            && !self.path.ends_with("bin/claude")
            && self.path.file_name() != Some(target.version.as_ref())
        {
            return Err(Denied);
        }
        self.selection = selection_args(target, requested, evidence)?;
        let mut file = open_executable(&self.path)?;
        if identity(&file.metadata().map_err(|_| Denied)?) != self.identity {
            return Err(Denied);
        }
        let mut hash = hex_core::Sha256::new();
        let mut buf = [0; 32768];
        loop {
            let n = file.read(&mut buf).map_err(|_| Denied)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if hash.finalize() != target.binary
            || identity(&file.metadata().map_err(|_| Denied)?) != self.identity
        {
            return Err(Denied);
        }
        Ok(self)
    }
    fn attach_images(&mut self, model: &str, paths: Vec<PathBuf>) -> Result<()> {
        if self.engine != Engine::Codex || self.selection.get(1).map(String::as_str) != Some(model)
        {
            return Err(AgentError::UnsupportedAttachment);
        }
        for path in paths {
            self.selection.push("--image".into());
            self.selection
                .push(path.into_os_string().into_string().map_err(|_| Denied)?);
        }
        Ok(())
    }
    fn base_command(&self, home: &Path, cwd: &Path) -> Result<Command> {
        if !cwd.is_absolute() {
            return Err(Denied);
        }
        let mut cmd = if let Some(spec) = &self.verified {
            let effective_home = spec.home.as_deref().unwrap_or(home);
            let node_ref = spec.node.as_ref().map(|n| (n.path.as_path(), n.sha256));
            let rechecked =
                trust::verify_path(effective_home, &self.path, spec.expected_sha256, node_ref)?;
            if rechecked.identity != self.identity {
                return Err(Denied);
            }
            match (&spec.node, &rechecked.node) {
                (Some(expected), Some(actual)) => {
                    if actual.path != expected.path || actual.identity != expected.identity {
                        return Err(Denied);
                    }
                    let mut c = Command::new(&expected.path);
                    c.arg(&self.path);
                    c
                }
                (None, None) => Command::new(&self.path),
                _ => return Err(Denied),
            }
        } else {
            let now = Self::pin_in(self.engine, home)?;
            if self.path != now.path || self.identity != now.identity {
                return Err(Denied);
            }
            Command::new(&self.path)
        };
        let effective_home = self
            .verified
            .as_ref()
            .and_then(|s| s.home.as_deref())
            .unwrap_or(home);
        cmd.current_dir(cwd)
            .env_clear()
            .env("HOME", effective_home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        Ok(cmd)
    }

    fn persistent_command(
        &self,
        home: &Path,
        binding: &NativeBinding,
        resume: Option<&str>,
    ) -> Result<Command> {
        use NativeProtocol::*;
        if binding.protocol == LegacyCodex {
            return Ok(self
                .command(home, &binding.root, Some(CodexExecV1), binding.mode())?
                .0);
        }
        let mut cmd = self.base_command(home, &binding.root)?;
        if binding.protocol == CodexAppServer {
            codex_app_server::configure(&mut cmd, &self.selection);
        } else {
            if binding.protocol == ClaudeStream {
                claude_stream::configure(&mut cmd, binding, resume)?;
            } else {
                gemini::configure(&mut cmd, binding);
            }
            cmd.args(&self.selection);
        }
        Ok(cmd)
    }

    // Legacy profiles carry no workspace write grant. Persistent profiles use
    // the same installation verification before the isolated host launch.
    pub(super) fn command(
        &self,
        home: &Path,
        cwd: &Path,
        cli: Option<CliVersion>,
        mode: SessionPermissionMode,
    ) -> Result<(Command, Option<gemini::Policy>)> {
        let mut cmd = self.base_command(home, cwd)?;
        let mut policy = None;
        match (self.engine, cli, mode) {
            (Engine::Codex, Some(CodexExecV1), SessionPermissionMode::ReadOnlyPlan) => {
                cmd.args([
                    "--no-daemon",
                    "exec",
                    "--ignore-user-config",
                    "--ignore-rules",
                    "--sandbox",
                    "read-only",
                    "--skip-git-repo-check",
                    "--ephemeral",
                    "--json",
                ])
                .args(&self.selection)
                .arg("-");
            }
            (Engine::Claude, Some(ClaudeStreamV1), SessionPermissionMode::ReadOnlyPlan) => {
                cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
                    .args(ClaudeStreamV1.args())
                    .args([
                        "--restricted",
                        "--permission-mode",
                        "plan",
                        "--tools",
                        "",
                        "--strict-mcp-config",
                        "--disallowedTools",
                        "mcp__*",
                        "--disable-slash-commands",
                        "--no-session-persistence",
                    ])
                    .args(&self.selection);
            }
            (Engine::Gemini, Some(GeminiStreamV1), SessionPermissionMode::ReadOnlyPlan) => {
                cmd.args(GeminiStreamV1.args())
                    .args(["--approval-mode", "plan", "--extensions", "none"])
                    .args(&self.selection);
                policy = Some(gemini::Policy::attach(&mut cmd, mode)?);
            }
            (Engine::Agy, None, SessionPermissionMode::ReadOnlyPlan) => {
                cmd.args([
                    "acp",
                    "--sandbox",
                    "--disable-telemetry",
                    "--log-file",
                    "/dev/null",
                ]);
            }
            #[cfg(test)]
            (
                Engine::Fixture(script),
                None | Some(CodexExecV1),
                SessionPermissionMode::ReadOnlyPlan,
            ) => {
                cmd.args(["-c", script]);
            }
            _ => return Err(Denied),
        }
        Ok((cmd, policy))
    }
}

impl NativeProtocol {
    /// Check the enrolled service before Vault access, then check the returned binding again.
    pub fn supports_relay(self, api: Api, endpoint: &str, model: &str) -> bool {
        use NativeProtocol::*;
        let Ok((url, false)) = provider_loopback::parse(endpoint) else {
            return false;
        };
        if !inference_relay::Scope::secure_origin(&url)
            || !valid_id(model)
            || model.contains(['/', ':', '@'])
            || SecretRedactor::new().inspect(model).is_err()
        {
            return false;
        }
        match self {
            CodexAppServer => api == Api::OpenAiResponses && url.path() == "/v1/responses",
            ClaudeStream => api == Api::AnthropicMessages && url.path() == "/v1/messages",
            GeminiAcp => api == Api::OpenAiChat && endpoint == provider_url::GOOGLE_CHAT,
            AgyAcp | LegacyCodex => false,
        }
    }
}

impl inference_relay::Scope {
    pub(super) fn valid(&self) -> bool {
        !self.turn.is_cancelled()
            && !self.revoked.is_cancelled()
            && std::time::Instant::now() < self.expires
            && (self.current)()
    }

    pub(super) fn forwarding(&self) -> bool {
        self.active.load(Ordering::Acquire) && self.valid()
    }

    pub(super) fn secure_origin(url: &reqwest::Url) -> bool {
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.domain().is_some_and(|domain| !domain.is_empty())
    }

    // Only literal inference operations may change the path on the enrolled origin.
    pub(super) fn destination(&self, mut url: reqwest::Url, path: &str) -> Option<reqwest::Url> {
        use NativeProtocol::*;
        let model = &self.model;
        match self.protocol {
            CodexAppServer if path == "/v1/responses" => {}
            ClaudeStream if matches!(path, "/v1/messages" | "/v1/messages?beta=true") => {}
            GeminiAcp
                if path == format!("/v1beta/models/{model}:generateContent")
                    || path == format!("/v1beta/models/{model}:streamGenerateContent?alt=sse") => {}
            AgyAcp if path == "/v1internal:streamGenerateContent?alt=sse" => {}
            _ => return None,
        }
        let (path, query) = path
            .split_once('?')
            .map_or((path, None), |(a, b)| (a, Some(b)));
        url.set_path(path);
        url.set_query(query);
        Some(url)
    }

    pub(super) fn credential<'a>(&self, name: &str, value: &'a str) -> Option<&'a str> {
        use NativeProtocol::*;
        match (self.protocol, name) {
            (CodexAppServer | AgyAcp, "authorization") => value.strip_prefix("Bearer "),
            (ClaudeStream, "x-api-key") | (GeminiAcp, "x-goog-api-key") => Some(value),
            _ => None,
        }
    }

    pub(super) fn authorize(
        &self,
        request: reqwest::RequestBuilder,
        key: &str,
    ) -> Option<reqwest::RequestBuilder> {
        use NativeProtocol::*;
        let bearer;
        let mut request = request.header("content-type", "application/json");
        let (name, value) = match self.protocol {
            ClaudeStream => {
                request = request.header("anthropic-version", "2023-06-01");
                ("x-api-key", key)
            }
            GeminiAcp => ("x-goog-api-key", key),
            CodexAppServer | AgyAcp => {
                bearer = Zeroizing::new(format!("Bearer {key}"));
                ("authorization", bearer.as_str())
            }
            LegacyCodex => return None,
        };
        let mut credential = reqwest::header::HeaderValue::from_str(value).ok()?;
        credential.set_sensitive(true);
        Some(request.header(name, credential))
    }
}

impl inference_relay::Relay {
    pub fn start(upstream: HttpBinding, scope: inference_relay::Scope) -> Result<Self> {
        if !scope
            .protocol
            .supports_relay(upstream.api, upstream.url.as_str(), &scope.model)
        {
            return Err(Denied);
        }
        Self::bind(upstream, scope, false)
    }

    /// Isolated protocol fixtures can only use a literal loopback and a fixed synthetic key.
    #[doc(hidden)]
    pub fn loopback(
        api: Api,
        addr: std::net::SocketAddr,
        scope: inference_relay::Scope,
    ) -> Result<Self> {
        if addr.ip() != std::net::Ipv4Addr::LOCALHOST
            || scope.protocol == NativeProtocol::LegacyCodex
            || !valid_id(&scope.model)
            || scope.model.contains(['/', ':', '@'])
        {
            return Err(Denied);
        }
        Self::bind(HttpBinding::loopback(api, addr)?, scope, true)
    }

    pub fn configure(&self, cmd: &mut Command, home: &Path) -> Result<()> {
        use NativeProtocol::*;
        let url = format!("http://127.0.0.1:{}", self.active_port()?);
        match self.scope.protocol {
            CodexAppServer => codex_app_server::relay(cmd, home, &url, self)?,
            ClaudeStream => claude_stream::relay(cmd, &url, self),
            GeminiAcp | AgyAcp => gemini::relay(cmd, home, &url, self),
            LegacyCodex => return Err(Denied),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
