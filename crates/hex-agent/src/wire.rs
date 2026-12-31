use super::*;
use AgentError::InvalidFrame;
use serde_json::json;

/// Maximum number of allowlisted HTTP rate-limit headers retained per response.
pub const MAX_RATE_LIMIT_HEADERS: usize = 32;
/// Maximum byte length of a single captured rate-limit header value.
pub const MAX_RATE_LIMIT_HEADER_VALUE_BYTES: usize = 128;

/// Returns `true` ONLY for strictly allowlisted provider rate-limit headers.
/// Never matches credential/session headers (`authorization`, `set-cookie`, `cookie`, `x-api-key`).
#[must_use]
pub fn is_allowlisted_rate_limit_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "retry-after"
        || lower.starts_with("anthropic-ratelimit-")
        || lower.starts_with("x-ratelimit-")
}

/// Filters raw `(name, value)` HTTP headers down to bounded allowlisted rate-limit pairs.
#[must_use]
pub fn filter_rate_limit_headers<K: AsRef<str>, V: AsRef<str>>(
    headers: impl IntoIterator<Item = (K, V)>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (raw_name, raw_value) in headers {
        if out.len() >= MAX_RATE_LIMIT_HEADERS {
            break;
        }
        let name = raw_name.as_ref().trim().to_ascii_lowercase();
        if !is_allowlisted_rate_limit_header(&name) {
            continue;
        }
        let value = raw_value.as_ref().trim();
        if value.is_empty()
            || value.len() > MAX_RATE_LIMIT_HEADER_VALUE_BYTES
            || value.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            continue;
        }
        out.push((name, value.to_owned()));
    }
    out
}

pub(crate) fn string(v: &Value) -> Result<String> {
    v.as_str().map(String::from).ok_or(InvalidFrame)
}
pub(crate) fn usage(v: &Value, basis: hex_core::CounterBasis) -> Payload {
    let cache_read = v["input_tokens_details"]["cached_tokens"]
        .as_u64()
        .or_else(|| v["cached_input_tokens"].as_u64())
        .or_else(|| v["prompt_tokens_details"]["cached_tokens"].as_u64())
        .or_else(|| v["prompt_cache_hit_tokens"].as_u64())
        .or_else(|| v["cachedContentTokenCount"].as_u64())
        .or_else(|| v["cached_content_token_count"].as_u64());
    let input = v["input_tokens"]
        .as_u64()
        .or_else(|| v["prompt_tokens"].as_u64())
        .or_else(|| v["promptTokenCount"].as_u64())
        .or_else(|| {
            let hit = v["prompt_cache_hit_tokens"].as_u64()?;
            let miss = v["prompt_cache_miss_tokens"].as_u64()?;
            Some(hit.saturating_add(miss))
        });
    Payload::Usage {
        counts: hex_core::TokenCounts {
            input,
            output: v["output_tokens"]
                .as_u64()
                .or_else(|| v["completion_tokens"].as_u64())
                .or_else(|| v["candidatesTokenCount"].as_u64()),
            cache_read: cache_read.or_else(|| v["cache_read_input_tokens"].as_u64()),
            cache_read_included_in_input: cache_read.is_some(),
            cache_write: v["cache_creation_input_tokens"].as_u64(),
            reasoning: v["output_tokens_details"]["reasoning_tokens"]
                .as_u64()
                .or_else(|| v["reasoning_output_tokens"].as_u64())
                .or_else(|| v["completion_tokens_details"]["reasoning_tokens"].as_u64()),
            reasoning_included_in_output: true,
        },
        basis,
        source: hex_core::MeasurementSource::Exact,
    }
}
pub(crate) fn rpc(v: Value) -> Result<Outbound> {
    let mut line = serde_json::to_vec(&v).map_err(|_| InvalidFrame)?;
    if line.len() > FRAME {
        return Err(AgentError::TooLarge);
    }
    line.push(b'\n');
    Ok(Outbound::Rpc(line))
}

pub struct AcpBackend {
    pub initialize_id: u64,
    /// Set only after host verifies identical binding and transcript watermark.
    pub load_session: Option<String>,
}
impl AgentDriver for AcpBackend {
    fn mode(&self) -> Mode {
        Mode::Opaque
    }
    fn open(&self, spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Session> {
        let id = self.initialize_id;
        id.checked_add(2).ok_or(InvalidFrame)?;
        let init = rpc(
            json!({"jsonrpc":"2.0","id":id,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}),
        )?;
        spec.verify(host)?;
        let cwd = host.workspace(&spec.run)?;
        Session::start(
            spec,
            host,
            Protocol::Acp(Acp {
                cwd,
                phase: Phase::Initialize,
                id,
                session: self.load_session.clone(),
                steer: crate::live::acp_steer::AcpSteerState::new(id.saturating_add(2)),
            }),
            Some(init),
        )
    }
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Initialize,
    Inspected,
    New,
    Load,
    Prompt,
}
pub(crate) struct Acp {
    cwd: String,
    pub phase: Phase,
    id: u64,
    pub session: Option<String>,
    pub(crate) steer: crate::live::acp_steer::AcpSteerState,
}

/// Fixed diagnostics only. No provider payload crosses this boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpDiagnostic {
    Eof,
    TransportUnavailable,
    InvalidFrame,
    RpcError,
    RpcQuota,
    RpcContext,
    MaxTokens,
    MaxTurnRequests,
    StopCancelled,
    StopRefusal,
    StopTruncatedEmpty,
    StopTurnLimitEmpty,
    HostReview,
    HostCommit,
    HostStream,
    HostStreamRedaction,
    HostSettled,
    DeniedBinding,
    DeniedOpen,
    DeniedToolResult,
    DeniedQuiesce,
    DeniedOutput,
    DeniedSessionId,
}
impl AcpDiagnostic {
    pub const fn token(self) -> &'static str {
        match self {
            Self::Eof => "acp_eof",
            Self::TransportUnavailable => "acp_transport_unavailable",
            Self::InvalidFrame => "acp_invalid_frame",
            Self::RpcError => "acp_rpc_error",
            Self::RpcQuota => "acp_rpc_quota",
            Self::RpcContext => "acp_rpc_context",
            Self::MaxTokens => "acp_stop:max_tokens",
            Self::MaxTurnRequests => "acp_stop:max_turn_requests",
            Self::StopCancelled => "acp_stop:cancelled",
            Self::StopRefusal => "acp_stop:refusal",
            Self::StopTruncatedEmpty => "acp_stop:max_tokens_empty",
            Self::StopTurnLimitEmpty => "acp_stop:max_turn_requests_empty",
            Self::HostReview => "acp_host_review",
            Self::HostCommit => "acp_host_commit",
            Self::HostStream => "acp_host_stream",
            Self::HostStreamRedaction => "acp_host_stream:redaction",
            Self::HostSettled => "acp_host_settled",
            Self::DeniedBinding => "acp_denied:binding",
            Self::DeniedOpen => "acp_denied:open",
            Self::DeniedToolResult => "acp_denied:tool_result",
            Self::DeniedQuiesce => "acp_denied:quiesce",
            Self::DeniedOutput => "acp_denied:output",
            Self::DeniedSessionId => "acp_denied:session_id",
        }
    }

    pub(crate) fn terminal_failure(stop: Stop, cancelled: bool) -> (AgentError, Self) {
        use AgentError::*;
        match stop {
            Stop::Cancelled => (
                if cancelled { Stale } else { Unavailable },
                Self::StopCancelled,
            ),
            Stop::Refused => (Denied, Self::StopRefusal),
            Stop::Truncated => (TooLarge, Self::StopTruncatedEmpty),
            Stop::TurnLimit => (Unavailable, Self::StopTurnLimitEmpty),
            _ => (InvalidFrame, Self::InvalidFrame),
        }
    }

    pub(crate) fn failure(error: AgentError, prompt_rpc: bool, eof: bool) -> Option<Self> {
        match error {
            AgentError::InvalidFrame => Some(Self::InvalidFrame),
            AgentError::Budget if prompt_rpc => Some(Self::RpcQuota),
            AgentError::TooLarge if prompt_rpc => Some(Self::RpcContext),
            AgentError::Unavailable if prompt_rpc => Some(Self::RpcError),
            AgentError::Unavailable if eof => Some(Self::Eof),
            AgentError::Unavailable => Some(Self::TransportUnavailable),
            _ => None,
        }
    }

    pub(crate) fn limit(stop: Stop) -> Result<Self> {
        match stop {
            Stop::Truncated => Ok(Self::MaxTokens),
            Stop::TurnLimit => Ok(Self::MaxTurnRequests),
            _ => Err(AgentError::Denied),
        }
    }
}

// ACP display blocks carry no permission to dereference their URIs or emit their contents.
fn acp_display_block(content: &Value) -> bool {
    let nonempty = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    let optional = |v: &Value, key: &str| v.get(key).is_none_or(|s| s.is_null() || s.is_string());
    match content["type"].as_str() {
        Some("resource_link") => {
            nonempty(&content["uri"])
                && nonempty(&content["name"])
                && optional(content, "mimeType")
                && optional(content, "description")
                && content
                    .get("size")
                    .is_none_or(|n| n.is_null() || n.is_u64())
        }
        Some("resource") => {
            let r = &content["resource"];
            nonempty(&r["uri"])
                && optional(r, "mimeType")
                && matches!(
                    (r.get("text"), r.get("blob")),
                    (Some(Value::String(_)), None) | (None, Some(Value::String(_)))
                )
        }
        Some("image" | "audio") => {
            content["data"].is_string()
                && nonempty(&content["mimeType"])
                && optional(content, "uri")
        }
        _ => false,
    }
}

fn acp_prompt_error(error: &Value) -> AgentError {
    let data = &error["data"];
    if [
        &error["code"],
        &data["code"],
        &data["status"],
        &data["httpStatus"],
    ]
    .iter()
    .any(|v| v.as_i64() == Some(429))
    {
        return AgentError::Budget;
    }
    // Inspect only the error envelope. Never echo provider text or scan prompt/parameter data.
    for field in [
        &error["message"],
        &data["code"],
        &data["status"],
        &data["message"],
    ] {
        let Some(raw) = field.as_str() else { continue };
        let text = raw.to_ascii_lowercase().replace(['_', '-'], " ");
        if text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| matches!(s, "429" | "quota" | "quotaexceeded" | "quotaexhausted"))
            || text.contains("rate limit")
            || text.contains("resource exhausted")
        {
            return AgentError::Budget;
        }
        if text.contains("context")
            && [
                "overflow",
                "exceed",
                "too long",
                "too large",
                "limit reached",
            ]
            .iter()
            .any(|marker| text.contains(marker))
        {
            return AgentError::TooLarge;
        }
    }
    AgentError::Unavailable
}

impl Acp {
    // Persistent native turns consume text, telemetry and terminal events. Settlement
    // has already inspected tool result IDs and exit codes before this call.
    pub(crate) fn receive_native(
        &mut self,
        v: &Value,
        harness: &mut harness::Harness,
        guard: &SecretRedactor,
    ) -> Result<(Vec<Payload>, Option<Outbound>)> {
        if v["jsonrpc"] == "2.0"
            && self.phase == Phase::Prompt
            && v.get("id").is_none()
            && v["method"] == "session/update"
            && v["params"]["sessionId"].as_str() == self.session.as_deref()
        {
            let update = &v["params"]["update"];
            match update["sessionUpdate"].as_str() {
                Some("agent_thought_chunk" | "tool_call" | "tool_call_update") => {
                    return Ok((vec![], None));
                }
                Some("agent_message_chunk") if update["content"]["type"] != "text" => {
                    if acp_display_block(&update["content"]) {
                        return Ok((vec![], None));
                    }
                    return Err(InvalidFrame);
                }
                _ => {}
            }
        }
        self.receive(v, "", harness, guard)
    }

    pub fn receive(
        &mut self,
        v: &Value,
        prompt: &str,
        harness: &mut harness::Harness,
        guard: &SecretRedactor,
    ) -> Result<(Vec<Payload>, Option<Outbound>)> {
        if v["jsonrpc"] != "2.0" {
            return Err(AgentError::Incompatible);
        }
        let mut out = vec![];
        let mut send = None;
        if self.phase == Phase::Inspected {
            return Ok((out, send));
        }
        if let Some(method) = v.get("method") {
            let p = &v["params"];
            if let Some(id) = v.get("id") {
                // No fs capability advertised. Even during replay a request must be settled.
                send = Some(rpc(if method == "session/request_permission" {
                    json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
                } else {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                })?);
            } else if self.phase == Phase::Prompt
                && method == "session/update"
                && p["sessionId"].as_str() == self.session.as_deref()
            {
                let u = &p["update"];
                match u["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") if u["content"]["type"] == "text" => out.push(
                        Payload::Delta("assistant".into(), string(&u["content"]["text"])?),
                    ),
                    Some("agent_thought_chunk") if u["content"]["type"] == "text" => harness
                        .thought(
                            "acp".into(),
                            u["content"]["text"].as_str().ok_or(InvalidFrame)?,
                            false,
                            guard,
                            &mut out,
                        )?,
                    Some("tool_call" | "tool_call_update") => harness.acp(u, guard, &mut out)?,
                    Some("usage_update") => {
                        #[cfg(unix)]
                        out.extend(crate::live::acp_usage(&u["usage"]));
                        out.extend(u["used"].as_u64().map(Payload::ContextUsed));
                    }
                    _ => {}
                }
            }
        } else if self.steer.handle_response(v) {
            return Ok((out, send));
        } else if v["id"].as_u64() == Some(self.id) {
            if let Some(error) = v.get("error") {
                return Err(if self.phase == Phase::Prompt {
                    acp_prompt_error(error)
                } else {
                    AgentError::Incompatible
                });
            }
            let r = v
                .get("result")
                .filter(|v| v.is_object())
                .ok_or(InvalidFrame)?;
            match self.phase {
                Phase::Inspected => return Err(InvalidFrame),
                Phase::Initialize => {
                    if r["protocolVersion"] != 1 {
                        return Err(AgentError::Incompatible);
                    }
                    self.id += 1;
                    self.steer.observe_initialize(r, self.id.saturating_add(1));
                    let mut params = json!({"cwd":self.cwd,"mcpServers":[]});
                    let method = if let Some(s) = &self.session {
                        if r["agentCapabilities"]["loadSession"] != true {
                            return Err(AgentError::Incompatible);
                        }
                        self.phase = Phase::Load;
                        params["sessionId"] = json!(s);
                        "session/load"
                    } else {
                        self.phase = Phase::New;
                        "session/new"
                    };
                    send = Some(rpc(
                        json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}),
                    )?);
                }
                Phase::New | Phase::Load => {
                    if self.phase == Phase::New {
                        self.session = Some(string(&r["sessionId"])?)
                    }
                    self.phase = Phase::Prompt;
                    self.id += 1;
                    send = Some(rpc(
                        json!({"jsonrpc":"2.0","id":self.id,"method":"session/prompt","params":{"sessionId":self.session,"prompt":[{"type":"text","text":prompt}]}}),
                    )?);
                }
                Phase::Prompt => {
                    self.steer.expire_pending_into_settled();
                    out.push(Payload::Terminal(match r["stopReason"].as_str() {
                        Some("end_turn") => Stop::Completed,
                        Some("max_tokens") => Stop::Truncated,
                        Some("max_turn_requests") => Stop::TurnLimit,
                        Some("cancelled") => Stop::Cancelled,
                        Some("refusal") => Stop::Refused,
                        _ => return Err(InvalidFrame),
                    }));
                }
            }
        }
        Ok((out, send))
    }
}

/// Wire revisions selected by the platform's pinned executable profile.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum CliVersion {
    ClaudeStreamV1,
    CodexExecV1,
    GeminiStreamV1,
}
/// Inspect a completed, host-authorized status probe. A successful command
/// can corroborate a separate readiness check but cannot authenticate.
pub fn cli_probe(auth: Auth, exit: i32, session_verified: bool) -> (Auth, Ready) {
    (auth, readiness(auth, exit == 0 && session_verified))
}

impl CliVersion {
    pub fn select(engine: &str, wire_revision: u16) -> Result<Self> {
        match (engine, wire_revision) {
            ("claude", 1) => Ok(Self::ClaudeStreamV1),
            ("codex", 1) => Ok(Self::CodexExecV1),
            ("gemini", 1) => Ok(Self::GeminiStreamV1),
            _ => Err(AgentError::Incompatible),
        }
    }
    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeStreamV1 => &[
                "-p",
                "--verbose",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
            ],
            Self::CodexExecV1 => &["exec", "--json", "-"],
            Self::GeminiStreamV1 => &["--output-format", "stream-json"],
        }
    }
}
pub struct CliBackend(pub CliVersion);
impl AgentDriver for CliBackend {
    fn mode(&self) -> Mode {
        Mode::Opaque
    }
    fn open(&self, spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Session> {
        let stdin = render(&spec.prompt, host.redactor())?;
        Session::start(
            spec,
            host,
            Protocol::Cli(self.0),
            Some(Outbound::Cli {
                profile: self.0,
                stdin,
            }),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    OpenAiResponses,
    OpenAiChat,
    AnthropicMessages,
}
pub struct HttpRequest {
    pub method: &'static str,
    pub endpoint: &'static str,
    pub headers: Vec<(&'static str, &'static str)>,
    pub body: Value,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffortLevel {
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}
impl EffortLevel {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Level(EffortLevel),
    Budget(u32),
}

/// Supplied by the trusted host for this exact service revision, never by discovery.
pub struct ConfirmedEffort {
    pub api: Api,
    pub model: String,
    pub support: EffortSupport,
}
pub enum EffortSupport {
    Levels(Vec<EffortLevel>),
    Thinking {
        min_budget: u32,
        max_budget: u32,
        max_output: u32,
    },
}

/// Fields in the body at submission. Delivery and provider behavior remain unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffortAudit {
    pub api: Api,
    pub requested: Option<Effort>,
    pub encoded: Option<Effort>,
}

impl Api {
    pub(crate) fn headers(self) -> Vec<(&'static str, &'static str)> {
        let mut headers = vec![
            ("content-type", "application/json"),
            ("accept", "text/event-stream"),
        ];
        if self == Api::AnthropicMessages {
            headers.push(("anthropic-version", "2023-06-01"));
        }
        headers
    }
}

impl HttpRequest {
    pub(crate) fn finalize(
        &mut self,
        api: Api,
        requested: Option<Effort>,
        confirmed: Option<&ConfirmedEffort>,
    ) -> Result<EffortAudit> {
        if self.method != "POST"
            || self.headers != api.headers()
            || ["reasoning", "reasoning_effort", "thinking", "budget_tokens"]
                .iter()
                .any(|k| self.body.get(*k).is_some())
        {
            return Err(AgentError::Denied);
        }
        let mut audit = EffortAudit {
            api,
            requested,
            encoded: None,
        };
        let (Some(choice), Some(proof)) = (requested, confirmed) else {
            return Ok(audit);
        };
        if proof.api != api || self.body["model"].as_str() != Some(proof.model.as_str()) {
            return Ok(audit);
        }
        match (api, choice, &proof.support) {
            (
                Api::OpenAiChat | Api::OpenAiResponses,
                Effort::Level(level),
                EffortSupport::Levels(levels),
            ) if levels.contains(&level) => {
                if api == Api::OpenAiResponses {
                    self.body["reasoning"] = json!({"effort":level.name()});
                } else {
                    self.body["reasoning_effort"] = json!(level.name());
                }
            }
            (
                Api::AnthropicMessages,
                Effort::Budget(n),
                EffortSupport::Thinking {
                    min_budget,
                    max_budget,
                    max_output,
                },
            ) if n > 0
                && (*min_budget..=*max_budget).contains(&n)
                && self.body["max_tokens"].as_u64().is_some_and(|limit| {
                    u64::from(n) < limit && limit <= u64::from(*max_output)
                }) =>
            {
                self.body["thinking"] = json!({"type":"enabled","budget_tokens":n});
            }
            _ => return Ok(audit),
        }
        audit.encoded = Some(choice);
        Ok(audit)
    }
}
/// Tool schemas come only from the host's allowlisted catalog. The host
/// validates each intent against the same schema before issuing a permit.
pub struct ToolDefinition {
    pub name: String,
    pub schema: Value,
}
pub struct DirectLlmBackend {
    pub api: Api,
    pub model: String,
    pub max_tokens: u32,
    pub tools: Vec<ToolDefinition>,
}
impl DirectLlmBackend {
    pub fn request(&self, prompt: &str) -> Result<HttpRequest> {
        if self.max_tokens == 0 || self.model.is_empty() {
            return Err(InvalidFrame);
        }
        let (endpoint, mut body) = match self.api {
            Api::OpenAiResponses => (
                "https://api.openai.com/v1/responses",
                json!({"model":self.model,"stream":true,"input":prompt,"max_output_tokens":self.max_tokens}),
            ),
            Api::OpenAiChat => (
                "https://api.openai.com/v1/chat/completions",
                json!({"model":self.model,"stream":true,"stream_options":{"include_usage":true},
                    "messages":[{"role":"user","content":prompt}],"max_tokens":self.max_tokens}),
            ),
            Api::AnthropicMessages => (
                "https://api.anthropic.com/v1/messages",
                json!({"model":self.model,"stream":true,"messages":[{"role":"user","content":prompt}],"max_tokens":self.max_tokens}),
            ),
        };
        if let Some(tools) = crate::prompt::encode_tools(self.api, &self.tools, false)? {
            body["tools"] = tools;
        }
        if body.to_string().len() > FRAME {
            return Err(AgentError::TooLarge);
        }
        Ok(HttpRequest {
            method: "POST",
            endpoint,
            headers: self.api.headers(),
            body,
        })
    }
}
impl AgentDriver for DirectLlmBackend {
    fn model(&self) -> Option<&str> {
        Some(&self.model)
    }
    fn mode(&self) -> Mode {
        Mode::HostMediated
    }
    fn open(&self, spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Session> {
        if spec.credential_ref.is_none() {
            return Err(AgentError::Denied);
        }
        let prompt = StructuredPrompt::from_capsule(&spec.prompt, host.redactor())?;
        let req = self.request_structured(&prompt)?;
        Session::start(
            spec,
            host,
            Protocol::Api(Box::new(ApiStream::new(self.api, &self.tools))),
            Some(Outbound::Http(req)),
        )
    }
}

#[test]
fn inv_v48_sec6_01_acp_content_and_prompt_error_boundaries() -> Result<()> {
    let mut acp = Acp {
        cwd: ".".into(),
        phase: Phase::Prompt,
        id: 3,
        session: Some("bound".into()),
        steer: crate::live::acp_steer::AcpSteerState::new(3),
    };
    let mut harness = harness::Harness::default();
    let guard = SecretRedactor::new();
    let frame = |content: Value| {
        json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":"bound","update":{"sessionUpdate":"agent_message_chunk","content":content}
        }})
    };
    for content in [
        json!({"type":"resource_link","uri":"file:///展示","name":"Result"}),
        json!({"type":"resource","resource":{"uri":"urn:test","text":"not assistant text"}}),
        json!({"type":"resource","resource":{"uri":"urn:test","blob":"YQ=="}}),
        json!({"type":"image","data":"YQ==","mimeType":"image/png"}),
        json!({"type":"audio","data":"YQ==","mimeType":"audio/wav"}),
    ] {
        let (events, request) = acp.receive_native(&frame(content), &mut harness, &guard)?;
        assert!(events.is_empty() && request.is_none());
    }
    for content in [
        Value::Null,
        json!({}),
        json!([]),
        json!({"type":"text","text":null}),
        json!({"type":"other"}),
        json!({"type":"resource","resource":{"uri":"urn:test"}}),
        json!({"type":"resource_link","name":"broken","uri":false}),
        json!({"type":"image","mimeType":"image/png","data":42}),
        json!({"type":"audio","data":"YQ=="}),
    ] {
        assert!(matches!(
            acp.receive_native(&frame(content), &mut harness, &guard),
            Err(InvalidFrame)
        ));
    }
    let mut missing = frame(Value::Null);
    missing["params"]["update"] = json!({"sessionUpdate":"agent_message_chunk"});
    assert!(matches!(
        acp.receive_native(&missing, &mut harness, &guard),
        Err(InvalidFrame)
    ));
    let mut foreign = frame(json!({"type":"text","text":"foreign"}));
    foreign["params"]["sessionId"] = json!("other");
    assert!(
        acp.receive_native(&foreign, &mut harness, &guard)?
            .0
            .is_empty()
    );
    for (error, expected) in [
        (json!({"code":429,"message":"opaque"}), AgentError::Budget),
        (
            json!({"code":-32000,"message":"HTTP 429 Too Many Requests"}),
            AgentError::Budget,
        ),
        (
            json!({"code":-32000,"message":"Quota exhausted"}),
            AgentError::Budget,
        ),
        (
            json!({"code":-32000,"message":"context_length_exceeded"}),
            AgentError::TooLarge,
        ),
        (
            json!({"code":-32000,"message":"context window overflow"}),
            AgentError::TooLarge,
        ),
        (
            json!({"code":-32000,"message":"unrelated 14290"}),
            AgentError::Unavailable,
        ),
    ] {
        let v = json!({"jsonrpc":"2.0","id":3,"error":error});
        assert_eq!(
            acp.receive_native(&v, &mut harness, &guard).err(),
            Some(expected)
        );
    }
    acp.phase = Phase::Initialize;
    let init = json!({"jsonrpc":"2.0","id":3,"error":{"code":429,"message":"quota"}});
    assert!(matches!(
        acp.receive_native(&init, &mut harness, &guard),
        Err(AgentError::Incompatible)
    ));
    Ok(())
}

#[test]
fn inv_v46_sec3_only_ignored_updates_degrade() -> Result<()> {
    let mut wire = Acp {
        cwd: ".".into(),
        phase: Phase::Prompt,
        id: 3,
        session: Some("s".into()),
        steer: crate::live::acp_steer::AcpSteerState::new(4),
    };
    let mut h = harness::Harness::default();
    let guard = SecretRedactor::new();
    let mut send =
        |update: Value| {
            wire.receive_native(&json!({
        "jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":update}
    }), &mut h, &guard)
        };
    for update in [
        json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"测".repeat(24000)}}),
        json!({"sessionUpdate":"tool_call_update","locations":[{"path":null}]}),
        json!({"sessionUpdate":"usage_update","used":null}),
        json!({"sessionUpdate":"usage_update","usage":{"inputTokens":1}}),
    ] {
        assert!(send(update)?.0.is_empty());
    }
    let (events, next) = send(json!({"sessionUpdate":"usage_update","used":90,
        "usage":{"inputTokens":40,"outputTokens":8,"cachedInputTokens":30,"thoughtTokens":2}}))?;
    assert!(next.is_none());
    assert!(matches!(events.as_slice(), [
        Payload::Usage { counts, basis: hex_core::CounterBasis::Cumulative, .. },
        Payload::ContextUsed(90)
    ] if counts.normalize().uncached_input == Some(10) && counts.normalize().output_total == Some(10)));
    assert!(
        send(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":null}}))
            .is_err()
    );
    assert_eq!(
        send(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}))?
            .0
            .len(),
        1
    );
    Ok(())
}
