use super::*;
use AgentError::InvalidFrame;
use serde_json::json;

pub(crate) fn string(v: &Value) -> Result<String> {
    v.as_str().map(String::from).ok_or(InvalidFrame)
}
pub(crate) fn usage(v: &Value, basis: hex_core::CounterBasis) -> Payload {
    let cache_read = v["input_tokens_details"]["cached_tokens"]
        .as_u64()
        .or(v["cached_input_tokens"].as_u64())
        .or(v["prompt_tokens_details"]["cached_tokens"].as_u64())
        .or(v["prompt_cache_hit_tokens"].as_u64());
    Payload::Usage {
        counts: hex_core::TokenCounts {
            input: v["input_tokens"].as_u64().or(v["prompt_tokens"].as_u64()),
            output: v["output_tokens"]
                .as_u64()
                .or(v["completion_tokens"].as_u64()),
            cache_read: cache_read.or(v["cache_read_input_tokens"].as_u64()),
            cache_read_included_in_input: cache_read.is_some(),
            cache_write: v["cache_creation_input_tokens"].as_u64(),
            reasoning: v["output_tokens_details"]["reasoning_tokens"]
                .as_u64()
                .or(v["reasoning_output_tokens"].as_u64())
                .or(v["completion_tokens_details"]["reasoning_tokens"].as_u64()),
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
}
impl Acp {
    pub fn receive(&mut self, v: &Value, prompt: &str) -> Result<(Vec<Payload>, Option<Outbound>)> {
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
                    Some("agent_thought_chunk") if u["content"]["type"] == "text" => {
                        out.push(Payload::ThinkingDelta(string(&u["content"]["text"])?))
                    }
                    Some("tool_call" | "tool_call_update") => {
                        out.push(Payload::ToolObserved(string(&u["toolCallId"])?))
                    }
                    Some("usage_update") => out.push(Payload::ContextUsed(
                        u["used"].as_u64().ok_or(InvalidFrame)?,
                    )),
                    _ => {}
                }
            }
        } else if v["id"].as_u64() == Some(self.id) {
            if v.get("error").is_some() {
                return Err(AgentError::Incompatible);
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
                Phase::Prompt => out.push(Payload::Terminal(match r["stopReason"].as_str() {
                    Some("end_turn") => Stop::Completed,
                    Some("max_tokens") => Stop::Truncated,
                    Some("max_turn_requests") => Stop::TurnLimit,
                    Some("cancelled") => Stop::Cancelled,
                    Some("refusal") => Stop::Refused,
                    _ => return Err(InvalidFrame),
                })),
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
    fn provider(self) -> Provider {
        match self {
            Self::ClaudeStreamV1 => Provider::Claude,
            Self::CodexExecV1 => Provider::OpenAi,
            Self::GeminiStreamV1 => Provider::Gemini,
        }
    }
    pub(crate) fn receive(self, v: &Value) -> Result<Vec<Payload>> {
        use Payload::*;
        let mut out = vec![];
        let event = v["type"].as_str().ok_or(InvalidFrame)?;
        let fail = || {
            Terminal(Stop::Failed(structured(
                self.provider(),
                v["status"]
                    .as_u64()
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or_default(),
                &v["error"],
                None,
            )))
        };
        match (self, event) {
            (Self::ClaudeStreamV1, "stream_event") => {
                let e = &v["event"];
                if e["delta"]["type"] == "text_delta" {
                    out.push(Delta("assistant".into(), string(&e["delta"]["text"])?))
                }
            }
            (Self::ClaudeStreamV1, "assistant") => {
                let mut text = String::new();
                for b in v["message"]["content"].as_array().ok_or(InvalidFrame)? {
                    match b["type"].as_str() {
                        Some("text") => text += &string(&b["text"])?,
                        Some("tool_use") => out.push(ToolObserved(string(&b["id"])?)),
                        _ => {}
                    }
                }
                if !text.is_empty() {
                    out.push(Snapshot("assistant".into(), text))
                }
            }
            (Self::ClaudeStreamV1, "result") => {
                if v["usage"].is_object() {
                    out.push(usage(&v["usage"], hex_core::CounterBasis::Final))
                }
                if v["is_error"] == false && v["subtype"] == "success" {
                    if let Some(s) = v["result"].as_str() {
                        out.push(Snapshot("assistant".into(), s.into()))
                    }
                    out.push(Terminal(Stop::Completed))
                } else {
                    out.push(fail())
                }
            }
            (Self::CodexExecV1, "item.started" | "item.updated" | "item.completed") => {
                let item = &v["item"];
                let id = string(&item["id"])?;
                match item["type"].as_str() {
                    Some("agent_message") => out.push(Snapshot(id, string(&item["text"])?)),
                    Some("command_execution" | "file_change" | "mcp_tool_call" | "web_search") => {
                        out.push(ToolObserved(id))
                    }
                    _ => {}
                }
            }
            (Self::CodexExecV1, "turn.completed") => {
                if v["usage"].is_object() {
                    out.push(usage(&v["usage"], hex_core::CounterBasis::Final))
                }
                out.push(Terminal(Stop::Completed))
            }
            (Self::CodexExecV1, "turn.failed") => out.push(fail()),
            (Self::GeminiStreamV1, "message") if v["role"] == "assistant" => {
                let s = string(&v["content"])?;
                out.push(if v["delta"] == true {
                    Delta("assistant".into(), s)
                } else {
                    Snapshot("assistant".into(), s)
                })
            }
            (Self::GeminiStreamV1, "tool_use" | "tool_result") => {
                out.push(ToolObserved(string(&v["tool_id"])?))
            }
            (Self::GeminiStreamV1, "result") => {
                if v["stats"].is_object() {
                    out.push(usage(&v["stats"], hex_core::CounterBasis::Final))
                }
                out.push(if v["status"] == "success" {
                    Terminal(Stop::Completed)
                } else {
                    fail()
                })
            }
            (_, "error") if v["severity"] != "warning" => out.push(fail()),
            _ => {}
        }
        Ok(out)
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
    fn headers(self) -> Vec<(&'static str, &'static str)> {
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
        if !self.tools.is_empty() {
            let mut names = std::collections::HashSet::new();
            let mut tools = vec![];
            for t in &self.tools {
                if t.schema["type"] != "object" || t.name.is_empty() || !names.insert(&t.name) {
                    return Err(InvalidFrame);
                }
                tools.push(match self.api {
                    Api::OpenAiResponses => {
                        json!({"type":"function","name":t.name,"parameters":t.schema})
                    }
                    Api::OpenAiChat => {
                        json!({"type":"function","function":{"name":t.name,"parameters":t.schema}})
                    }
                    Api::AnthropicMessages => json!({"name":t.name,"input_schema":t.schema}),
                })
            }
            body["tools"] = Value::Array(tools)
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
        let req = self.request(&render(&spec.prompt, host.redactor())?)?;
        Session::start(
            spec,
            host,
            Protocol::Api(Box::new(ApiStream::new(self.api, &self.tools))),
            Some(Outbound::Http(req)),
        )
    }
}
