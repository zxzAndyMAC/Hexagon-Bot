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

use crate::round_capture::RoundAccumulator;

pub(crate) struct ApiStream {
    allowed: BTreeMap<String, Value>,
    calls: std::collections::HashSet<String>,
    chat_end: Option<String>,
    pub(crate) api: Api,
    status: Option<u16>,
    retry: Option<u64>,
    pub(crate) retry_ms: Option<u64>,
    pub(crate) echo_guard: Option<zeroize::Zeroizing<String>>,
    pub(crate) echo_guard_triggered: bool,
    data: String,
    tools: BTreeMap<String, Tool>,
    stop: Stop,
    response: Option<String>,
    sequence: Option<u64>,
    anthropic_start_usage_seen: bool,
    capture: RoundAccumulator,
}
impl ApiStream {
    pub fn new(api: Api, tools: &[ToolDefinition]) -> Self {
        Self {
            allowed: tools
                .iter()
                .map(|t| (t.name.clone(), t.schema.clone()))
                .collect(),
            calls: Default::default(),
            chat_end: None,
            api,
            status: None,
            retry: None,
            retry_ms: None,
            echo_guard: None,
            echo_guard_triggered: false,
            data: String::new(),
            tools: BTreeMap::new(),
            stop: Stop::Completed,
            response: None,
            sequence: None,
            anthropic_start_usage_seen: false,
            capture: RoundAccumulator::default(),
        }
    }
    pub(crate) fn take_round_capture(&mut self) -> TurnRoundCapture {
        self.capture.take_capture(self.api)
    }
    pub(crate) fn reset_for_next_round(&mut self) {
        self.calls.clear();
        self.chat_end = None;
        self.status = None;
        self.retry = None;
        self.retry_ms = None;
        self.echo_guard_triggered = false;
        self.data.clear();
        self.tools.clear();
        self.stop = Stop::Completed;
        self.response = None;
        self.sequence = None;
        self.anthropic_start_usage_seen = false;
        self.capture = RoundAccumulator::default();
    }
    fn provider(&self) -> Provider {
        match self.api {
            Api::OpenAiResponses | Api::OpenAiChat => Provider::OpenAi,
            Api::AnthropicMessages => Provider::Claude,
        }
    }
    fn start_tool(&mut self, key: String, b: &Value) -> Result<()> {
        if self.tools.len() >= 64 || self.tools.contains_key(&key) {
            return Err(InvalidFrame);
        }
        let call = string(b.get("call_id").unwrap_or(&b["id"]))?;
        if call.is_empty()
            || call.len() > 256
            || self.calls.len() >= 64
            || !self.calls.insert(call.clone())
        {
            return Err(InvalidFrame);
        }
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
    fn fragment(&mut self, key: &str, v: &Value) -> Result<Payload> {
        let delta = v.as_str().ok_or(InvalidFrame)?;
        if self.tools.values().map(|t| t.args.len()).sum::<usize>() + delta.len() > ARGUMENTS {
            return Err(TooLarge);
        }
        let tool = self.tools.get_mut(key).ok_or(InvalidFrame)?;
        tool.args += delta;
        Ok(Payload::ToolArgumentsDelta {
            call: tool.call.clone(),
            fragment: delta.into(),
        })
    }
    fn finish_tool(&mut self, key: &str, snapshot: Option<&str>) -> Result<Payload> {
        let tool = self.tools.remove(key).ok_or(InvalidFrame)?;
        if !tool.args.is_empty() && snapshot.is_some_and(|s| s != tool.args) {
            return Err(InvalidFrame);
        }
        let text = snapshot.unwrap_or(&tool.args);
        let args = if text.is_empty() {
            tool.initial
        } else {
            serde_json::from_str(text).map_err(|_| InvalidFrame)?
        };
        if !args.is_object() {
            return Err(InvalidFrame);
        }
        if !self
            .allowed
            .get(&tool.name)
            .is_some_and(|schema| crate::schema::valid(schema, &args))
        {
            return Err(AgentError::Denied);
        }
        self.capture.record_call(&tool.call, &tool.name, &args);
        Ok(Payload::Intent {
            call: tool.call,
            name: tool.name,
            args,
        })
    }
    pub(crate) fn sse_data(&mut self, line: &str) -> Result<Option<String>> {
        if !line.is_empty() {
            if let Some(field) = line.strip_prefix("data:") {
                self.data += field.strip_prefix(' ').unwrap_or(field);
                self.data.push('\n');
                if self.data.len() > FRAME {
                    return Err(TooLarge);
                }
            }
            return Ok(None);
        }
        if self.data.is_empty() {
            return Ok(None);
        }
        Ok(Some(std::mem::take(&mut self.data)))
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
        let Some(data) = self.sse_data(line)? else {
            return Ok(vec![]);
        };
        if self.api == Api::OpenAiChat && data.trim() == "[DONE]" {
            return self.finish_chat();
        }
        let v: Value = serde_json::from_str(&data).map_err(|_| InvalidFrame)?;
        let payloads = self.receive(&v)?;
        if let Some(key) = &self.echo_guard {
            for p in &payloads {
                let echoed = match p {
                    Payload::Delta(id, s)
                    | Payload::Snapshot(id, s)
                    | Payload::ToolArgumentsDelta {
                        call: id,
                        fragment: s,
                    } => id.contains(key.as_str()) || s.contains(key.as_str()),
                    Payload::ThinkingDelta(s) | Payload::Citation(s) => s.contains(key.as_str()),
                    Payload::Intent { call, name, args } => {
                        call.contains(key.as_str())
                            || name.contains(key.as_str())
                            || args.to_string().contains(key.as_str())
                    }
                    _ => false,
                };
                if echoed {
                    self.echo_guard_triggered = true;
                    return Err(AgentError::Denied);
                }
            }
        }
        Ok(payloads)
    }
    fn chat(&mut self, v: &Value) -> Result<Vec<Payload>> {
        let mut out = vec![];
        for choice in v["choices"].as_array().ok_or(InvalidFrame)? {
            if choice["index"] != 0 || self.chat_end.is_some() {
                return Err(InvalidFrame);
            }
            let d = &choice["delta"];
            if let Some(text) = d["reasoning_content"].as_str() {
                self.capture.push_openai_reasoning(text)?;
                out.push(Payload::ThinkingDelta(text.into()));
            }
            if let Some(text) = d["content"].as_str().filter(|s| !s.is_empty()) {
                self.capture.push_openai_text(text);
                out.push(Payload::Delta("assistant".into(), text.into()));
            }
            if let Some(calls) = d["tool_calls"].as_array() {
                for call in calls {
                    let key = call["index"].as_u64().ok_or(InvalidFrame)?.to_string();
                    let f = &call["function"];
                    if !call["id"].is_null() {
                        if call["type"] != "function" {
                            return Err(InvalidFrame);
                        }
                        self.start_tool(key.clone(), &json!({"id":call["id"],"name":f["name"]}))?;
                    } else if !f["name"].is_null() {
                        return Err(InvalidFrame);
                    }
                    if !f["arguments"].is_null() {
                        out.push(self.fragment(&key, &f["arguments"])?);
                    }
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.chat_end = Some(reason.into());
            }
        }
        if v["usage"].is_object() {
            let basis = if self.chat_end.is_some() {
                hex_core::CounterBasis::Final
            } else {
                hex_core::CounterBasis::Cumulative
            };
            out.push(usage(&v["usage"], basis));
        }
        Ok(out)
    }
    pub(crate) fn finish_chat(&mut self) -> Result<Vec<Payload>> {
        let mut out = vec![];
        let stop = match self.chat_end.as_deref() {
            Some("stop") if self.tools.is_empty() => Stop::Completed,
            Some("tool_calls") if !self.tools.is_empty() => {
                while let Some(key) = self.tools.keys().next().cloned() {
                    out.push(self.finish_tool(&key, None)?);
                }
                Stop::Completed
            }
            Some("length") => Stop::Truncated,
            Some("content_filter") => Stop::Refused,
            _ => Stop::Interrupted,
        };
        out.push(Payload::Terminal(stop));
        Ok(out)
    }
    fn failure(&self, v: &Value) -> Payload {
        let mut fault = structured(
            self.provider(),
            self.status.unwrap_or_default(),
            v,
            self.retry,
        );
        fault.retry_after_ms = fault.retry_after_ms.max(self.retry_ms);
        Payload::Terminal(Stop::Failed(fault))
    }
    pub(crate) fn receive(&mut self, v: &Value) -> Result<Vec<Payload>> {
        use Payload::*;
        let mut out = vec![];
        let response = &v["response"];
        if let Some(id) = response["id"]
            .as_str()
            .or(v["response_id"].as_str())
            .or(v["message"]["id"].as_str())
            .or_else(|| {
                (self.api == Api::OpenAiChat)
                    .then(|| v["id"].as_str())
                    .flatten()
            })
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
        if v["error"].is_object() {
            return Ok(vec![self.failure(&v["error"])]);
        }
        if self.api == Api::OpenAiChat {
            return self.chat(v);
        }
        let ty = v["type"].as_str().ok_or(InvalidFrame)?;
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
            (Api::OpenAiResponses, "response.reasoning_summary_text.delta") => {
                out.push(ThinkingDelta(string(&v["delta"])?))
            }
            (Api::OpenAiResponses, "response.output_text.delta") => {
                let id = item()?;
                let text = string(&v["delta"])?;
                self.capture.push_responses_delta(&id, &text);
                out.push(Delta(id, text));
            }
            (Api::OpenAiResponses, "response.output_text.done") => {
                let id = item()?;
                let text = string(&v["text"])?;
                self.capture.push_responses_snapshot(&id, &text);
                out.push(Snapshot(id, text));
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
                out.push(self.fragment(&item()?, &v["delta"])?)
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
            (Api::AnthropicMessages, "message_start") => {
                // W32B2 §3.2: Emit `Cumulative` usage from `message_start` at most once per
                // stream. Duplicate/mutated `message_start` frames carrying `cache_*` buckets
                // would trip `UsageProjector::UnsupportedCorrection`; subsequent bucket updates
                // must arrive on `message_delta` (`CounterBasis::Final`).
                if !self.anthropic_start_usage_seen && v["message"]["usage"].is_object() {
                    self.anthropic_start_usage_seen = true;
                    out.push(usage(
                        &v["message"]["usage"],
                        hex_core::CounterBasis::Cumulative,
                    ));
                }
            }
            (Api::AnthropicMessages, "content_block_start") => {
                let b = &v["content_block"];
                match b["type"].as_str() {
                    Some("tool_use") => self.start_tool(index()?, b)?,
                    Some("text") => {
                        let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                        if b["text"] != "" {
                            let text = string(&b["text"])?;
                            self.capture.push_anthropic_text(idx_u64, &text);
                            out.push(Snapshot(idx_u64.to_string(), text));
                        }
                    }
                    Some("thinking") => {
                        let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                        let thinking = b["thinking"].as_str().unwrap_or_default();
                        let signature = b["signature"].as_str().unwrap_or_default();
                        self.capture
                            .start_anthropic_thinking(idx_u64, thinking, signature)?;
                    }
                    Some("redacted_thinking") => {
                        // In-memory capture only: NEVER emit redacted_thinking via ThinkingDelta.
                        let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                        let data = string(&b["data"])?;
                        self.capture.push_anthropic_redacted(idx_u64, data)?;
                    }
                    _ => {}
                }
            }
            (Api::AnthropicMessages, "content_block_delta") => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => {
                        let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                        let text = string(&d["text"])?;
                        self.capture.push_anthropic_text(idx_u64, &text);
                        out.push(Delta(idx_u64.to_string(), text));
                    }
                    Some("citations_delta") => out.push(Citation(index()?)),
                    Some("thinking_delta") => {
                        let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                        let delta = string(&d["thinking"])?;
                        self.capture
                            .push_anthropic_thinking_delta(idx_u64, &delta)?;
                        out.push(ThinkingDelta(delta));
                    }
                    Some("signature_delta") => {
                        // In-memory capture only: NEVER emit signature_delta via ThinkingDelta.
                        let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                        let sig = string(&d["signature"])?;
                        self.capture.push_anthropic_signature_delta(idx_u64, &sig)?;
                    }
                    Some("input_json_delta") => {
                        out.push(self.fragment(&index()?, &d["partial_json"])?)
                    }
                    _ => {}
                }
            }
            (Api::AnthropicMessages, "content_block_stop") => {
                let idx_u64 = v["index"].as_u64().ok_or(InvalidFrame)?;
                let k = idx_u64.to_string();
                if self.tools.contains_key(&k) {
                    out.push(self.finish_tool(&k, None)?)
                } else {
                    self.capture.finish_anthropic_thinking(idx_u64);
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
    Api(Box<ApiStream>),
    Fake(VecDeque<(u64, Payload)>),
    Display,
}
pub struct Session {
    pub(crate) spec: OpenSpec,
    pub(crate) cancel: Option<live::TurnCancel>,
    pub(crate) protocol: Protocol,
    harness: harness::Harness,
    prompt: String,
    ready: bool,
    line: Vec<u8>,
    seq: u64,
    terminal: Option<Stop>,
    defer_completed_terminal: bool,
    round_completed: bool,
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
            cancel: None,
            spec,
            protocol,
            harness: Default::default(),
            prompt,
            line: vec![],
            seq: 0,
            terminal: None,
            defer_completed_terminal: false,
            round_completed: false,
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
    /// Honest live-steering capability currently known for this session protocol.
    pub fn steer_capability(&self) -> SteerCapability {
        match &self.protocol {
            Protocol::Api(_) => SteerCapability::ActiveToolBoundary,
            Protocol::Acp(a) => a.steer.capability(),
            Protocol::Cli(_) => SteerCapability::CancelAndRequeue,
            Protocol::Fake(_) | Protocol::Display => SteerCapability::Unsupported,
        }
    }
    /// Sends one ACP `_session/steering` JSON-RPC request while the session is in `Phase::Prompt`.
    pub fn start_acp_steer(
        &mut self,
        host: &mut dyn AgentHostPort,
        steer_id: String,
        text: &str,
    ) -> Result<()> {
        let frame = self.acp_build_steer(steer_id, text, host.redactor())?;
        self.send(host, frame)
    }
    /// Drains settled ACP steering outcomes (`Injected` / `QueuedAfterActive` / `Unknown`).
    pub fn take_acp_steer_dispositions(&mut self) -> Vec<(String, live::SteerDisposition)> {
        match &mut self.protocol {
            Protocol::Acp(a) => a.steer.drain_settled(),
            _ => Vec::new(),
        }
    }
    /// Expires an unanswered ACP steer as honest `Unknown` (grace window elapsed or pipe closed).
    pub fn expire_acp_steer_unknown(&mut self) -> Option<(String, live::SteerDisposition)> {
        match &mut self.protocol {
            Protocol::Acp(a) => a.steer.settle_pending_unknown(),
            _ => None,
        }
    }
    /// Returns the captured in-memory thinking/text/tool-calls of the latest API streaming round.
    pub fn take_api_round_capture(&mut self) -> TurnRoundCapture {
        match &mut self.protocol {
            Protocol::Api(api) => api.take_round_capture(),
            _ => TurnRoundCapture::default(),
        }
    }
    pub(crate) fn set_defer_completed_terminal(&mut self, defer: bool) {
        self.defer_completed_terminal = defer;
        self.round_completed = false;
    }
    pub(crate) fn take_round_completed(&mut self) -> bool {
        std::mem::replace(&mut self.round_completed, false)
    }
    pub(crate) fn commit_terminal(&mut self, h: &mut dyn AgentHostPort, stop: Stop) -> Result<()> {
        self.defer_completed_terminal = false;
        self.round_completed = false;
        self.emit(h, Payload::Terminal(stop))
    }
    pub(crate) fn advance_api_round(&mut self, next_fence: TurnDispatch) {
        self.spec.fence = next_fence;
        self.seq = 0;
        self.line.clear();
        self.cr = false;
        self.round_completed = false;
        if let Protocol::Api(api) = &mut self.protocol {
            api.reset_for_next_round();
        }
    }
    pub(crate) fn acp_take_announced_capability(&mut self) -> Option<SteerCapability> {
        match &mut self.protocol {
            Protocol::Acp(a) => a.steer.take_announced_capability(),
            _ => None,
        }
    }
    pub(crate) fn acp_in_prompt_phase(&self) -> bool {
        matches!(&self.protocol, Protocol::Acp(a) if a.phase == Phase::Prompt && self.terminal.is_none())
    }
    pub(crate) fn acp_has_pending_steer(&self) -> bool {
        matches!(&self.protocol, Protocol::Acp(a) if a.steer.has_pending())
    }
    pub(crate) fn acp_build_steer(
        &mut self,
        steer_id: String,
        text: &str,
        redactor: &SecretRedactor,
    ) -> Result<Outbound> {
        let Protocol::Acp(a) = &mut self.protocol else {
            return Err(AgentError::Incompatible);
        };
        if a.phase != Phase::Prompt || self.terminal.is_some() {
            return Err(AgentError::Stale);
        }
        let session_id = a.session.as_deref().ok_or(AgentError::Stale)?;
        a.steer.start_steer(session_id, steer_id, text, redactor)
    }
    fn emit(&mut self, h: &mut dyn AgentHostPort, mut payload: Payload) -> Result<()> {
        // A host callback may cancel while processing one frame of a batch.
        // In particular a flush error must not publish Interrupted or trigger
        // failover in place of the already requested cancellation.
        if self
            .cancel
            .as_ref()
            .is_some_and(live::TurnCancel::is_cancelled)
        {
            if matches!(payload, Payload::Terminal(_)) {
                payload = Payload::Terminal(Stop::Cancelled);
            } else {
                return Err(AgentError::Stale);
            }
        }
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
        if !stale
            && self.defer_completed_terminal
            && matches!(payload, Payload::Terminal(Stop::Completed))
        {
            self.round_completed = true;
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
            if self.round_completed {
                break;
            }
            if let Some(cancel) = &self.cancel {
                if self.terminal.is_some() {
                    break;
                }
                if cancel.is_cancelled() {
                    return Err(AgentError::Stale);
                }
            }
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
                    &mut self.harness,
                    h.redactor(),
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
                    && !self
                        .cancel
                        .as_ref()
                        .is_some_and(live::TurnCancel::is_cancelled)
                {
                    self.send(h, io)?
                }
                frames
            }
            Protocol::Cli(c) => c.receive(
                &serde_json::from_str(line).map_err(|_| InvalidFrame)?,
                &mut self.harness,
                h.redactor(),
            )?,
            _ => return Err(InvalidFrame),
        };
        for p in frames {
            if self
                .cancel
                .as_ref()
                .is_some_and(live::TurnCancel::is_cancelled)
            {
                return Err(AgentError::Stale);
            }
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
        self.defer_completed_terminal = false;
        if !self.line.is_empty()
            && let Err(e) = self.flush(h)
        {
            self.emit(h, Payload::Terminal(Stop::Interrupted))?;
            return Err(e);
        }
        if let Protocol::Acp(a) = &mut self.protocol {
            a.steer.expire_pending_into_settled();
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
    pub(crate) fn abort(&mut self, h: &mut dyn AgentHostPort, stop: Stop) -> Result<()> {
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

#[test]
fn tool_deltas_require_complete_schema_checked_object_and_consistent_snapshot() -> Result<()> {
    let catalog = [ToolDefinition {
        name: "check".into(),
        schema: json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer"}},"additionalProperties":false}),
    }];
    for (suffix, valid) in [
        ("1}", true),
        ("1", false),
        ("false}", false),
        ("1,\"extra\":0}", false),
    ] {
        let mut stream = ApiStream::new(Api::OpenAiChat, &catalog);
        for (i, fragment) in ["{\"n\":", suffix].iter().enumerate() {
            let mut call = json!({"index":0,"function":{"arguments":fragment}});
            if i == 0 {
                call["id"] = json!("call");
                call["type"] = json!("function");
                call["function"]["name"] = json!("check");
            }
            let deltas =
                stream.receive(&json!({"choices":[{"index":0,"delta":{"tool_calls":[call]}}]}))?;
            assert!(matches!(&deltas[..],[Payload::ToolArgumentsDelta{call,..}] if call=="call"));
        }
        stream
            .receive(&json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}))?;
        let finish = stream.finish_chat();
        if valid {
            assert!(matches!(
                finish?.as_slice(),
                [Payload::Intent { .. }, Payload::Terminal(Stop::Completed)]
            ));
        } else {
            assert!(finish.is_err())
        }
    }
    let mut stream = ApiStream::new(Api::OpenAiResponses, &catalog);
    stream.receive(&json!({"type":"response.output_item.added","item":{"type":"function_call","id":"i","name":"check","call_id":"a"}}))?;
    stream.receive(
        &json!({"type":"response.function_call_arguments.delta","item_id":"i","delta":"{\"n\":1}"}),
    )?;
    assert_eq!(stream.receive(&json!({"type":"response.function_call_arguments.done","item_id":"i","arguments":"{\"n\":2}"})),Err(AgentError::InvalidFrame));
    Ok(())
}
