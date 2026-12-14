use super::*;
use AgentError::{InvalidFrame, TooLarge};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};

pub(crate) const FRAME: usize = 256 * 1024;
const ARGUMENTS: usize = 1024 * 1024;
struct Tool {
    call: String,
    name: String,
    args: String,
    initial: Value,
}

pub(crate) struct ApiStream {
    allowed: Vec<String>,
    api: Api,
    status: Option<u16>,
    retry: Option<u64>,
    data: String,
    tools: BTreeMap<String, Tool>,
    stop: Stop,
    response: Option<String>,
    sequence: Option<u64>,
}
impl ApiStream {
    pub fn new(api: Api, tools: &[ToolDefinition]) -> Self {
        Self {
            allowed: tools.iter().map(|t| t.name.clone()).collect(),
            api,
            status: None,
            retry: None,
            data: String::new(),
            tools: BTreeMap::new(),
            stop: Stop::Completed,
            response: None,
            sequence: None,
        }
    }
    fn provider(&self) -> Provider {
        match self.api {
            Api::OpenAiResponses => Provider::OpenAi,
            Api::AnthropicMessages => Provider::Claude,
        }
    }
    fn start_tool(&mut self, key: String, b: &Value) -> Result<()> {
        if self.tools.len() >= 64 || self.tools.contains_key(&key) {
            return Err(InvalidFrame);
        }
        let call = string(b.get("call_id").unwrap_or(&b["id"]))?;
        self.tools.insert(
            key,
            Tool {
                call,
                name: string(&b["name"])?,
                args: b["arguments"].as_str().unwrap_or_default().into(),
                initial: b["input"].clone(),
            },
        );
        Ok(())
    }
    fn fragment(&mut self, key: &str, v: &Value) -> Result<()> {
        let delta = v.as_str().ok_or(InvalidFrame)?;
        if self.tools.values().map(|t| t.args.len()).sum::<usize>() + delta.len() > ARGUMENTS {
            return Err(TooLarge);
        }
        let tool = self.tools.get_mut(key).ok_or(InvalidFrame)?;
        tool.args += delta;
        Ok(())
    }
    fn finish_tool(&mut self, key: &str, snapshot: Option<&str>) -> Result<Payload> {
        let tool = self.tools.remove(key).ok_or(InvalidFrame)?;
        let text = snapshot.unwrap_or(&tool.args);
        let args = if text.is_empty() {
            tool.initial
        } else {
            serde_json::from_str(text).map_err(|_| InvalidFrame)?
        };
        if !args.is_object() {
            return Err(InvalidFrame);
        }
        if !self.allowed.contains(&tool.name) {
            return Err(AgentError::Denied);
        }
        Ok(Payload::Intent {
            call: tool.call,
            name: tool.name,
            args,
        })
    }
    fn line(&mut self, line: &str) -> Result<Vec<Payload>> {
        let status = self.status.ok_or(InvalidFrame)?;
        if !(200..300).contains(&status) {
            self.data += line;
            if self.data.len() > FRAME {
                return Err(TooLarge);
            }
            return Ok(vec![]);
        }
        if !line.is_empty() {
            if let Some(field) = line.strip_prefix("data:") {
                self.data += field.strip_prefix(' ').unwrap_or(field);
                self.data.push('\n');
                if self.data.len() > FRAME {
                    return Err(TooLarge);
                }
            }
            return Ok(vec![]);
        }
        if self.data.is_empty() {
            return Ok(vec![]);
        }
        let data = std::mem::take(&mut self.data);
        let v: Value = serde_json::from_str(&data).map_err(|_| InvalidFrame)?;
        self.receive(&v)
    }
    fn failure(&self, v: &Value) -> Payload {
        Payload::Terminal(Stop::Failed(structured(
            self.provider(),
            self.status.unwrap_or_default(),
            v,
            self.retry,
        )))
    }
    fn receive(&mut self, v: &Value) -> Result<Vec<Payload>> {
        use Payload::*;
        let mut out = vec![];
        let ty = v["type"].as_str().ok_or(InvalidFrame)?;
        let response = &v["response"];
        if let Some(id) = response["id"]
            .as_str()
            .or(v["response_id"].as_str())
            .or(v["message"]["id"].as_str())
        {
            if self.response.as_deref().is_some_and(|seen| seen != id) {
                return Err(InvalidFrame);
            }
            self.response = Some(id.to_owned());
        }
        if let Some(n) = v["sequence_number"].as_u64() {
            if let Some(prev) = self.sequence {
                if n <= prev {
                    return Ok(vec![]);
                }
                if prev.checked_add(1) != Some(n) {
                    return Err(InvalidFrame);
                }
            }
            self.sequence = Some(n)
        }
        let index = || {
            v["index"]
                .as_u64()
                .map(|n| n.to_string())
                .ok_or(InvalidFrame)
        };
        let item = || string(&v["item_id"]);
        match (self.api, ty) {
            (_, "error") => out.push(self.failure(v.get("error").unwrap_or(v))),
            (Api::OpenAiResponses, "response.failed") => {
                if response["usage"].is_object() {
                    out.push(usage(&response["usage"], hex_core::CounterBasis::Final))
                }
                out.push(self.failure(&response["error"]));
            }
            (Api::OpenAiResponses, "response.output_text.delta") => {
                out.push(Delta(item()?, string(&v["delta"])?))
            }
            (Api::OpenAiResponses, "response.output_text.done") => {
                out.push(Snapshot(item()?, string(&v["text"])?))
            }
            (Api::OpenAiResponses, "response.output_text.annotation.added") => {
                out.push(Citation(item()?))
            }
            (Api::OpenAiResponses, "response.output_item.added")
                if v["item"]["type"] == "function_call" =>
            {
                self.start_tool(string(&v["item"]["id"])?, &v["item"])?
            }
            (Api::OpenAiResponses, "response.function_call_arguments.delta") => {
                self.fragment(&item()?, &v["delta"])?
            }
            (Api::OpenAiResponses, "response.function_call_arguments.done") => {
                out.push(self.finish_tool(&item()?, v["arguments"].as_str())?)
            }
            (Api::OpenAiResponses, "response.refusal.done") => self.stop = Stop::Refused,
            (Api::OpenAiResponses, "response.completed" | "response.incomplete") => {
                if response["usage"].is_object() {
                    out.push(usage(&response["usage"], hex_core::CounterBasis::Final))
                }
                let stop = if ty == "response.incomplete" {
                    Stop::Truncated
                } else if !self.tools.is_empty() {
                    Stop::Interrupted
                } else {
                    self.stop.clone()
                };
                out.push(Terminal(stop))
            }
            (Api::AnthropicMessages, "message_start") => out.push(usage(
                &v["message"]["usage"],
                hex_core::CounterBasis::Cumulative,
            )),
            (Api::AnthropicMessages, "content_block_start") => {
                let b = &v["content_block"];
                if b["type"] == "tool_use" {
                    self.start_tool(index()?, b)?
                } else if b["type"] == "text" && b["text"] != "" {
                    out.push(Delta(index()?, string(&b["text"])?))
                }
            }
            (Api::AnthropicMessages, "content_block_delta") => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => out.push(Delta(index()?, string(&d["text"])?)),
                    Some("citations_delta") => out.push(Citation(index()?)),
                    Some("input_json_delta") => self.fragment(&index()?, &d["partial_json"])?,
                    _ => {}
                }
            }
            (Api::AnthropicMessages, "content_block_stop") => {
                let k = index()?;
                if self.tools.contains_key(&k) {
                    out.push(self.finish_tool(&k, None)?)
                }
            }
            (Api::AnthropicMessages, "message_delta") => {
                if v["usage"].is_object() {
                    out.push(usage(&v["usage"], hex_core::CounterBasis::Final))
                }
                self.stop = match v["delta"]["stop_reason"].as_str() {
                    Some("max_tokens") => Stop::Truncated,
                    Some("refusal") => Stop::Refused,
                    _ => Stop::Completed,
                }
            }
            (Api::AnthropicMessages, "message_stop") => {
                out.push(Terminal(if self.tools.is_empty() {
                    self.stop.clone()
                } else {
                    Stop::Interrupted
                }))
            }
            _ => {}
        }
        Ok(out)
    }
}

pub(crate) enum Protocol {
    Acp(Acp),
    Cli(CliVersion),
    Api(ApiStream),
    Fake(VecDeque<(u64, Payload)>),
    Display,
}
pub struct Session {
    spec: OpenSpec,
    protocol: Protocol,
    prompt: String,
    ready: bool,
    line: Vec<u8>,
    seq: u64,
    terminal: Option<Stop>,
    cr: bool,
}
impl Session {
    pub(crate) fn start(
        spec: OpenSpec,
        host: &mut dyn AgentHostPort,
        protocol: Protocol,
        first: Option<Outbound>,
    ) -> Result<Self> {
        spec.verify(host)?;
        let b = &spec.backend;
        let compatible = match &protocol {
            Protocol::Cli(_) => {
                b.transport == BackendTransport::Cli && b.execution_mode == Mode::Opaque
            }
            Protocol::Acp(_) => {
                b.transport == BackendTransport::Acp && b.execution_mode == Mode::Opaque
            }
            Protocol::Api(_) => {
                b.transport == BackendTransport::DirectLlm && b.execution_mode == Mode::HostMediated
            }
            Protocol::Fake(_) => {
                b.execution_mode == Mode::HostMediated && spec.credential_ref.is_none()
            }
            Protocol::Display => spec.credential_ref.is_none(),
        };
        if spec.credential_ref.is_some() && !matches!(protocol, Protocol::Api(_)) {
            return Err(AgentError::Denied);
        }
        if !compatible {
            return Err(AgentError::Incompatible);
        }
        let ready = b.is_dispatch_ready(host.now());
        if !ready
            && (!matches!(protocol, Protocol::Acp(_))
                || b.installation != hex_core::InstallationAxis::Available
                || spec.credential_ref.is_some())
        {
            return Err(AgentError::Denied);
        }
        let prompt = if ready {
            render(&spec.prompt, host.redactor())?
        } else {
            String::new()
        };
        host.claim_start(&spec)?;
        let s = Self {
            ready,
            spec,
            protocol,
            prompt,
            line: vec![],
            seq: 0,
            terminal: None,
            cr: false,
        };
        if let Some(io) = first {
            s.send(host, io)?
        }
        Ok(s)
    }
    pub fn display_only(spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Self> {
        Self::start(spec, host, Protocol::Display, None)
    }
    fn send(&self, h: &mut dyn AgentHostPort, io: Outbound) -> Result<()> {
        h.verifier()
            .verify_run_ref(&self.spec.run)
            .map_err(|_| AgentError::Denied)?;
        h.send(
            &self.spec.run,
            &self.spec.fence,
            if matches!(io, Outbound::Http(_)) {
                self.spec.credential_ref.as_ref()
            } else {
                None
            },
            io,
        )
    }
    pub fn awaiting_initialize(&self) -> bool {
        matches!(&self.protocol,Protocol::Acp(a) if a.phase==Phase::Initialize && self.terminal.is_none())
    }
    pub fn backend(&self) -> &AgentBackend {
        &self.spec.backend
    }
    pub fn dispatch(&self) -> &TurnDispatch {
        &self.spec.fence
    }
    pub fn terminal(&self) -> Option<&Stop> {
        self.terminal.as_ref()
    }
    fn emit(&mut self, h: &mut dyn AgentHostPort, payload: Payload) -> Result<()> {
        let stale = self.terminal.is_some() || !h.current(&self.spec.fence);
        if stale && self.terminal.is_none() && matches!(payload, Payload::Terminal(_)) {
            self.terminal = Some(Stop::Interrupted)
        }
        if stale
            && !matches!(
                payload,
                Payload::Usage { .. } | Payload::ReceiptConfirmed(..) | Payload::WriteUnknown(_)
            )
        {
            return Ok(());
        }
        if let Payload::Terminal(stop) = &payload {
            self.terminal = Some(stop.clone())
        }
        self.seq = self.seq.checked_add(1).ok_or(InvalidFrame)?;
        let origin = if stale {
            Origin::Reconcile
        } else {
            Origin::Live
        };
        let result = h.emit(Event {
            fence: self.spec.fence.clone(),
            seq: self.seq,
            origin,
            payload,
        });
        if result.is_err() {
            self.terminal = Some(Stop::Interrupted)
        }
        result
    }
    pub fn headers(&mut self, status: u16, retry_after_s: Option<u64>) -> Result<()> {
        let Protocol::Api(api) = &mut self.protocol else {
            return Err(InvalidFrame);
        };
        if api.status.is_some() {
            return Err(InvalidFrame);
        }
        api.status = Some(status);
        api.retry = retry_after_s;
        Ok(())
    }
    pub fn feed(&mut self, h: &mut dyn AgentHostPort, bytes: &[u8]) -> Result<()> {
        if h.now().as_u64() >= self.spec.deadline_ms && self.terminal.is_none() {
            self.abort(h, Stop::Interrupted)?;
            return Err(AgentError::Timeout);
        }
        if matches!(self.protocol, Protocol::Display) {
            return Ok(());
        }
        for &b in bytes {
            let skip = self.cr && b == b'\n';
            self.cr = b == b'\r';
            if skip {
                continue;
            }
            if matches!(b, b'\r' | b'\n') {
                if let Err(error) = self.flush(h) {
                    if self.awaiting_initialize() {
                        self.spec.backend.record_acp_failure("initialize failed");
                    }
                    self.emit(h, Payload::Terminal(Stop::Interrupted))?;
                    return Err(error);
                }
            } else if self.line.len() < FRAME {
                self.line.push(b)
            } else {
                self.emit(h, Payload::Terminal(Stop::Interrupted))?;
                return Err(TooLarge);
            }
        }
        Ok(())
    }
    fn flush(&mut self, h: &mut dyn AgentHostPort) -> Result<()> {
        let buf = std::mem::take(&mut self.line);
        let line = std::str::from_utf8(&buf).map_err(|_| InvalidFrame)?;
        let frames = match &mut self.protocol {
            Protocol::Api(api) => api.line(line)?,
            _ if line.is_empty() => vec![],
            Protocol::Acp(a) => {
                let initializing = a.phase == Phase::Initialize;
                let (frames, next) = a.receive(
                    &serde_json::from_str(line).map_err(|_| InvalidFrame)?,
                    &self.prompt,
                )?;
                if initializing && a.phase != Phase::Initialize {
                    self.spec.backend.record_acp_initialize_ok();
                }
                if !self.ready {
                    if !matches!(a.phase, Phase::Initialize) {
                        a.phase = Phase::Inspected
                    }
                    return Ok(());
                }
                if let Some(io) = next
                    && self.terminal.is_none()
                    && h.current(&self.spec.fence)
                {
                    self.send(h, io)?
                }
                frames
            }
            Protocol::Cli(c) => {
                c.receive(&serde_json::from_str(line).map_err(|_| InvalidFrame)?)?
            }
            _ => return Err(InvalidFrame),
        };
        for p in frames {
            self.emit(h, p)?
        }
        Ok(())
    }
    pub fn tick(&mut self, h: &mut dyn AgentHostPort, now_ms: u64) -> Result<()> {
        if now_ms >= self.spec.deadline_ms && self.terminal.is_none() {
            self.abort(h, Stop::Interrupted)?;
            return Err(AgentError::Timeout);
        }
        while let Protocol::Fake(q) = &mut self.protocol {
            if !q.front().is_some_and(|(at, _)| *at <= now_ms) {
                break;
            }
            if let Some((_, event)) = q.pop_front() {
                self.emit(h, event)?
            }
        }
        Ok(())
    }
    pub fn eof(&mut self, h: &mut dyn AgentHostPort) -> Result<()> {
        if !self.line.is_empty()
            && let Err(e) = self.flush(h)
        {
            self.emit(h, Payload::Terminal(Stop::Interrupted))?;
            return Err(e);
        }
        let end = match &self.protocol {
            Protocol::Api(api) if api.status.is_some_and(|n| !(200..300).contains(&n)) => {
                let v: Value = serde_json::from_str(&api.data).unwrap_or_default();
                api.failure(v.get("error").unwrap_or(&v))
            }
            Protocol::Display => Payload::Terminal(Stop::Unverified),
            _ => Payload::Terminal(Stop::Interrupted),
        };
        self.emit(h, end)
    }
    pub fn cancel(&mut self, h: &mut dyn AgentHostPort) -> Result<()> {
        self.abort(h, Stop::Cancelled)
    }
    fn abort(&mut self, h: &mut dyn AgentHostPort, stop: Stop) -> Result<()> {
        if self.terminal.is_some() {
            return Ok(());
        }
        let io = match &self.protocol {
            Protocol::Acp(a) if a.phase == Phase::Prompt => rpc(
                json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":a.session}}),
            )?,
            _ => Outbound::Cancel,
        };
        let sent = self.send(h, io);
        self.emit(h, Payload::Terminal(stop))?;
        sent
    }
}

/// Script times are absolute on the host's virtual clock. Events after a
/// terminal still cross the same reconciliation filter as real frames.
#[derive(Default)]
pub struct FakeAgentBackend {
    pub script: Vec<(u64, Payload)>,
    pub open_error: Option<AgentError>,
}
impl FakeAgentBackend {
    /// Deterministic control frame, using the same parser as HTTP errors.
    pub fn quota_429(at: u64) -> Self {
        Self {
            script: vec![(
                at,
                Payload::Terminal(Stop::Failed(control_signal(
                    Provider::OpenAi,
                    429,
                    "insufficient_quota",
                    "",
                    None,
                ))),
            )],
            open_error: None,
        }
    }
    pub fn write_unknown(call: ActionKey, at: u64) -> Self {
        Self {
            script: vec![
                (at, Payload::WriteUnknown(call)),
                (at, Payload::Terminal(Stop::Interrupted)),
            ],
            open_error: None,
        }
    }
}
impl AgentDriver for FakeAgentBackend {
    fn mode(&self) -> Mode {
        Mode::HostMediated
    }
    fn open(&self, spec: OpenSpec, h: &mut dyn AgentHostPort) -> Result<Session> {
        if let Some(e) = self.open_error {
            Session::start(spec, h, Protocol::Fake(VecDeque::new()), None)?;
            return Err(e);
        }
        let mut script = self.script.clone();
        script.sort_by_key(|e| e.0);
        Session::start(spec, h, Protocol::Fake(script.into()), None)
    }
}
