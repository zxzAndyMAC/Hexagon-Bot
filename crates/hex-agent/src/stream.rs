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
    evidence: RoundEvidence,
    response: Option<String>,
    sequence: Option<u64>,
    anthropic_start_usage_seen: bool,
    capture: RoundAccumulator,
}

// The final frame cannot erase earlier refusal, error or non-text evidence.
#[derive(Default)]
struct RoundEvidence {
    refused: bool,
    error: bool,
    non_text: bool,
}
impl RoundEvidence {
    fn signals(&mut self, part: &Value) {
        self.refused |= !part["refusal"].is_null()
            || part["type"] == "refusal"
            || part["status"] == "refused"
            || part["stop_reason"] == "refusal"
            || part["incomplete_details"]["reason"] == "content_filter";
        self.error |= !part["error"].is_null()
            || matches!(
                part["status"].as_str(),
                Some("failed" | "cancelled" | "canceled")
            );
        self.non_text |= !part["function_call"].is_null() || !part["tool_calls"].is_null();
    }

    // Inspect only protocol-defined containers. In particular a snapshot can
    // contain an entire tool without any corresponding start/delta event.
    fn blocks(&mut self, blocks: &Value, allowed: &[&str]) {
        let Some(items) = blocks.as_array() else {
            self.non_text = true;
            return;
        };
        for block in items {
            self.signals(block);
            self.non_text |= block.get("text").is_some_and(|text| !text.is_string());
            self.non_text |= !block["type"].as_str().is_some_and(|t| allowed.contains(&t));
        }
    }

    fn chat_choice(&mut self, choice: &Value) {
        self.signals(choice);
        for part in [choice.get("message"), choice.get("delta")]
            .into_iter()
            .flatten()
        {
            self.signals(part);
            let Some(fields) = part.as_object() else {
                self.non_text = true;
                continue;
            };
            for (field, value) in fields {
                if value.is_null() {
                    continue;
                }
                // Chat projects scalar text. Structured blocks can still carry a refusal.
                if field == "content" && value.is_array() {
                    self.blocks(value, &["text"]);
                }
                self.non_text |= match field.as_str() {
                    "role" => value != "assistant",
                    "content" | "reasoning_content" | "reasoning" => !value.is_string(),
                    "annotations" => !value.is_array(),
                    _ => true,
                };
            }
        }
    }

    fn response_item(&mut self, item: &Value) {
        self.signals(item);
        self.non_text |= item.get("role").is_some_and(|role| role != "assistant")
            || item.get("status").is_some_and(|state| {
                !matches!(
                    state.as_str(),
                    Some("in_progress" | "completed" | "incomplete")
                )
            });
        match item["type"].as_str() {
            Some("message") => self.blocks(&item["content"], &["output_text"]),
            Some("reasoning") => {
                if let Some(parts) = item.get("content") {
                    self.blocks(parts, &["reasoning_text"]);
                }
                if let Some(parts) = item.get("summary") {
                    self.blocks(parts, &["summary_text"]);
                }
            }
            _ => self.non_text = true,
        }
    }

    fn responses(&mut self, ty: &str, v: &Value) {
        if let Some(response) = v.get("response") {
            self.signals(response);
            self.non_text |= !response.is_object()
                || (matches!(
                    ty,
                    "response.created" | "response.queued" | "response.in_progress"
                ) && response
                    .get("status")
                    .is_some_and(|s| s != "in_progress" && s != "queued"))
                || (ty != "response.incomplete" && !response["incomplete_details"].is_null());
            if let Some(output) = response.get("output") {
                if let Some(items) = output.as_array() {
                    for item in items {
                        self.response_item(item);
                    }
                } else {
                    self.non_text = true;
                }
            }
        }
        if let Some(item) = v.get("item") {
            self.response_item(item);
        }
        if let Some(part) = v.get("part") {
            self.signals(part);
            self.non_text |= !matches!(part["type"].as_str(), Some("output_text" | "summary_text"));
        }
        if let Some(delta) = v.get("delta") {
            self.signals(delta);
            self.non_text |= !delta.is_string();
        }
        self.refused |= ty.starts_with("response.refusal.");
        self.non_text |= match ty {
            "response.created"
            | "response.queued"
            | "response.in_progress"
            | "response.completed"
            | "response.incomplete"
            | "response.output_text.delta"
            | "response.output_text.done"
            | "response.output_text.annotation.added"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done"
            | "response.reasoning_text.delta"
            | "response.reasoning_text.done" => false,
            "response.output_item.added" | "response.output_item.done" => v.get("item").is_none(),
            "response.content_part.added" | "response.content_part.done" => {
                v["part"]["type"] != "output_text"
            }
            "response.reasoning_summary_part.added" | "response.reasoning_summary_part.done" => {
                v["part"]["type"] != "summary_text"
            }
            _ => true,
        };
    }

    fn anthropic(&mut self, ty: &str, v: &Value) {
        const BLOCKS: &[&str] = &["text", "thinking", "redacted_thinking"];
        if let Some(message) = v.get("message") {
            self.non_text |= message.get("type").is_some_and(|kind| kind != "message")
                || message.get("role").is_some_and(|role| role != "assistant");
        }
        for part in [v.get("message"), v.get("delta")].into_iter().flatten() {
            self.signals(part);
            self.non_text |= !part.is_object()
                || (!part["stop_reason"].is_null() && part["stop_reason"] != "max_tokens");
            if let Some(content) = part.get("content") {
                self.blocks(content, BLOCKS);
            }
        }
        if let Some(b) = v.get("content_block") {
            self.signals(b);
            self.non_text |= !b["type"].as_str().is_some_and(|t| BLOCKS.contains(&t));
        }
        self.non_text |= match ty {
            "ping" | "message_start" | "message_stop" | "content_block_stop" => false,
            "message_delta" => !v["delta"]["type"].is_null(),
            "content_block_start" => v.get("content_block").is_none(),
            "content_block_delta" => !matches!(
                v["delta"]["type"].as_str(),
                Some("text_delta" | "thinking_delta" | "signature_delta" | "citations_delta")
            ),
            _ => true,
        };
    }
}

pub fn normalize_group_arguments(schema: &Value, args: &mut Value) {
    if let Some(fields) = args.as_object_mut() {
        fields.retain(|key, value| {
            !value.is_null()
                || schema["properties"].get(key).is_none()
                || schema["required"]
                    .as_array()
                    .is_none_or(|keys| keys.iter().any(|k| k == key.as_str()))
        });
    }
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
            evidence: RoundEvidence::default(),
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
        self.evidence = RoundEvidence::default();
        self.response = None;
        self.sequence = None;
        self.anthropic_start_usage_seen = false;
        self.capture = RoundAccumulator::default();
    }
    fn terminal_reason(&self, reason: Stop) -> Stop {
        if self.evidence.refused || reason == Stop::Refused {
            Stop::Refused
        } else if self.evidence.error
            || !self.tools.is_empty()
            || (reason == Stop::Truncated && (!self.calls.is_empty() || self.evidence.non_text))
        {
            Stop::Interrupted
        } else {
            reason
        }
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
        let schema = self.allowed.get(&tool.name).ok_or(AgentError::Denied)?;
        let text = snapshot.unwrap_or(&tool.args);
        let mut args = if text.is_empty() {
            tool.initial
        } else {
            serde_json::from_str(text).map_err(|_| InvalidFrame)?
        };
        if matches!(
            tool.name.as_str(),
            "group_create_task" | "group_delegate_bot" | "group_update_task"
        ) {
            normalize_group_arguments(schema, &mut args);
        }
        if !args.is_object() || !crate::schema::valid(schema, &args) {
            return Err(InvalidFrame);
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
    fn line(&mut self, line: &str, request: Option<&live::TurnCancel>) -> Result<Vec<Payload>> {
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
                    // feed/eof publish Interrupted before the HTTP caller sees this error.
                    if let Some(request) = request {
                        request.revoke_output();
                    }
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
            self.evidence.chat_choice(choice);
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
                // An invalid sibling must not mask an undeclared tool in the same batch.
                if self
                    .tools
                    .values()
                    .any(|tool| !self.allowed.contains_key(&tool.name))
                {
                    return Err(AgentError::Denied);
                }
                if self.evidence.refused || self.evidence.error {
                    return Ok(vec![Payload::Terminal(
                        self.terminal_reason(Stop::Interrupted),
                    )]);
                }
                while let Some(key) = self.tools.keys().next().cloned() {
                    out.push(self.finish_tool(&key, None)?);
                }
                Stop::Completed
            }
            Some("length") => Stop::Truncated,
            Some("content_filter") => Stop::Refused,
            _ => Stop::Interrupted,
        };
        out.push(Payload::Terminal(self.terminal_reason(stop)));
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
        self.evidence.signals(v);
        if self.api == Api::OpenAiChat {
            return self.chat(v);
        }
        let ty = v["type"].as_str().ok_or(InvalidFrame)?;
        if self.api == Api::OpenAiResponses {
            self.evidence.responses(ty, v);
        } else {
            self.evidence.anthropic(ty, v);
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
            (Api::OpenAiResponses, "response.completed" | "response.incomplete") => {
                if response["usage"].is_object() {
                    out.push(usage(&response["usage"], hex_core::CounterBasis::Final))
                }
                let reason = &response["incomplete_details"]["reason"];
                let stop = if ty == "response.incomplete" {
                    if response["status"] == "incomplete" && reason == "max_output_tokens" {
                        Stop::Truncated
                    } else {
                        Stop::Interrupted
                    }
                } else if !response["incomplete_details"].is_null()
                    || response.get("status").is_some_and(|v| v != "completed")
                {
                    Stop::Interrupted
                } else {
                    Stop::Completed
                };
                out.push(Terminal(self.terminal_reason(stop)))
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
                    None => self.stop.clone(),
                    Some(_) if self.stop == Stop::Truncated => Stop::Interrupted,
                    _ => Stop::Completed,
                }
            }
            (Api::AnthropicMessages, "message_stop") => {
                out.push(Terminal(self.terminal_reason(self.stop.clone())))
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
    pub(crate) activity: Option<tokio::sync::watch::Sender<tokio::time::Instant>>,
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
            activity: None,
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
        a.steer
            .start_steer(session_id, steer_id, text, redactor, None)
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
        let progress = matches!(&payload, Payload::Delta(_,s) | Payload::Snapshot(_,s)
            | Payload::ThinkingDelta(s) | Payload::ToolArgumentsDelta {fragment:s,..} if !s.is_empty());
        let result = h.emit(Event {
            fence: self.spec.fence.clone(),
            seq: self.seq,
            origin,
            payload,
        });
        if result.is_err() {
            self.terminal = Some(Stop::Interrupted)
        } else if progress && !stale {
            self.touch_activity(h.now().as_u64());
        }
        result
    }
    pub(crate) fn touch_activity(&mut self, now: u64) {
        if let Some(sender) = &self.activity
            && now < self.spec.deadline_ms
        {
            self.spec.deadline_ms = self.spec.deadline_ms.max(now.saturating_add(300_000));
            sender.send_replace(tokio::time::Instant::now());
        }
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
            Protocol::Api(api) => api.line(line, self.cancel.as_ref())?,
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

#[test]
fn r3_length_requires_uncontested_text_in_every_protocol() -> Result<()> {
    for api in [
        Api::OpenAiChat,
        Api::OpenAiResponses,
        Api::AnthropicMessages,
    ] {
        for anomaly in ["none", "refusal", "error", "tool"] {
            let mut stream = ApiStream::new(api, &[]);
            let end = match api {
                Api::OpenAiChat => {
                    let delta = match anomaly {
                        "refusal" => json!({"refusal":"blocked"}),
                        "error" => json!({"error":{"message":"bad"}}),
                        "tool" => json!({"function_call":{"name":"other"}}),
                        _ => json!({}),
                    };
                    stream.receive(&json!({"choices":[{"index":0,"delta":{"content":"{}"}}]}))?;
                    stream.receive(
                        &json!({"choices":[{"index":0,"delta":delta,"finish_reason":"length"}]}),
                    )?;
                    stream.finish_chat()?
                }
                Api::OpenAiResponses => {
                    stream.receive(
                        &json!({"type":"response.output_text.delta","item_id":"m","delta":"{}"}),
                    )?;
                    match anomaly {
                        "refusal" => {
                            stream.receive(
                                &json!({"type":"response.refusal.delta","delta":"blocked"}),
                            )?;
                        }
                        "error" => {
                            stream.receive(&json!({"type":"response.in_progress","response":{"error":{"message":"bad"}}}))?;
                        }
                        "tool" => {
                            stream.receive(&json!({"type":"response.output_item.added","item":{"id":"i","type":"function_call","name":"other"}}))?;
                        }
                        _ => {}
                    }
                    stream.receive(&json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}))?
                }
                Api::AnthropicMessages => {
                    stream.receive(&json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"{}"}}))?;
                    stream.receive(&json!({"type":"content_block_stop","index":0}))?;
                    match anomaly {
                        "refusal" => {
                            stream.receive(
                                &json!({"type":"message_delta","delta":{"stop_reason":"refusal"}}),
                            )?;
                        }
                        "error" => {
                            stream.receive(&json!({"type":"message_delta","delta":{"error":{"message":"bad"}}}))?;
                        }
                        "tool" => {
                            stream.receive(&json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"i","name":"other"}}))?;
                        }
                        _ => {}
                    }
                    stream.receive(
                        &json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
                    )?;
                    stream.receive(&json!({"type":"message_stop"}))?
                }
            };
            let valid = if anomaly == "none" {
                Stop::Truncated
            } else if anomaly == "refusal" {
                Stop::Refused
            } else {
                Stop::Interrupted
            };
            assert_eq!(end, [Payload::Terminal(valid)], "{api:?} {anomaly}");
        }
    }
    Ok(())
}

#[test]
fn r4_snapshot_and_delta_evidence_is_sticky_only_within_one_round() -> Result<()> {
    for (api, frames) in [
        (
            Api::OpenAiChat,
            vec![
                json!({"choices":[{"index":0,"message":{"role":"tool","content":"pending"}}]}),
                json!({"choices":[{"index":0,"delta":{"reasoning":{"type":"audio"}}}]}),
                json!({"choices":[{"index":0,"message":{"tool_calls":[{}]}}]}),
                json!({"choices":[{"index":0,"delta":{"audio":{"data":"a"}}}]}),
                json!({"choices":[{"index":0,"message":{"content":[{"type":"unknown"}]}}]}),
                json!({"choices":[{"index":0,"delta":{"type":"unknown"}}]}),
            ],
        ),
        (
            Api::OpenAiResponses,
            vec![
                json!({"type":"response.created","response":{"output":[{"type":"function_call"}]}}),
                json!({"type":"response.in_progress","response":{"output":{"type":"message"}}}),
                json!({"type":"response.queued","response":{"output":[{"type":"reasoning","content":[{"type":"function_call"}]}]}}),
                json!({"type":"response.output_item.added","item":{"type":"message","content":[{"type":"tool_use"}]}}),
                json!({"type":"response.output_item.done","item":{"type":"message","content":"invalid"}}),
                json!({"type":"response.content_part.added","part":{"type":"audio"}}),
                json!({"type":"response.unknown.delta","delta":"anything"}),
                json!({"type":"response.in_progress","response":{"output":[{"type":"message","content":[{"type":"refusal"}]}]}}),
            ],
        ),
        (
            Api::AnthropicMessages,
            vec![
                json!({"type":"message_start","message":{"type":"unknown","content":[]}}),
                json!({"type":"message_start","message":{"role":"tool","content":[]}}),
                json!({"type":"message_start","message":{"content":[{"type":"server_tool_use"}]}}),
                json!({"type":"message_start","message":{"content":{}}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"unrecognized"}}),
                json!({"type":"message_delta","delta":{"content":[{"type":"tool_use"}]}}),
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
            ],
        ),
    ] {
        for frame in frames {
            let mut stream = ApiStream::new(api, &[]);
            // A fresh round on the same connection must not inherit evidence.
            for position in [0, 1, 2] {
                stream.reset_for_next_round();
                let text = match api {
                    Api::OpenAiChat => json!({"choices":[{"index":0,"delta":{"content":"{}"}}]}),
                    Api::OpenAiResponses => {
                        json!({"type":"response.output_text.delta","item_id":"m","delta":"{}"})
                    }
                    Api::AnthropicMessages => {
                        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"{}"}})
                    }
                };
                if position == 0 {
                    stream.receive(&frame)?;
                }
                stream.receive(&text)?;
                if position == 1 {
                    stream.receive(&frame)?;
                }
                let end = match api {
                    Api::OpenAiChat => {
                        stream.receive(
                            &json!({"choices":[{"index":0,"delta":{},"finish_reason":"length"}]}),
                        )?;
                        stream.finish_chat()?
                    }
                    Api::OpenAiResponses => {
                        let details = json!({"reason":"max_output_tokens"});
                        stream.receive(&json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":details}}))?
                    }
                    Api::AnthropicMessages => {
                        stream.receive(
                            &json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
                        )?;
                        stream.receive(&json!({"type":"message_stop"}))?
                    }
                };
                if position == 2 {
                    assert_eq!(end, [Payload::Terminal(Stop::Truncated)]);
                } else {
                    assert!(
                        matches!(
                            end.as_slice(),
                            [Payload::Terminal(Stop::Interrupted | Stop::Refused)]
                        ),
                        "{frame} {position} {end:?}"
                    );
                }
            }
        }
    }
    Ok(())
}
