//! Single-use transport evidence, independent of turn readiness and failover.
use super::*;
use AgentError::{InvalidFrame, TooLarge};
use hex_core::ContentDigest;
use std::time::Instant;

const LIMIT: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationEnd {
    /// A nonempty answer and the protocol's normal stop.
    Complete,
    /// An explicit output limit, with answer bytes or a final one-token output counter.
    BudgetExhausted,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GenerationEvidence {
    pub api: Api,
    pub endpoint_digest: ContentDigest,
    pub model_digest: ContentDigest,
    pub status: u16,
    pub headers_ms: u64,
    pub ttft_ms: Option<u64>,
    pub end: GenerationEnd,
    pub verified_until_ms: u64,
    /// At most one already confirmed level actually encoded on this request.
    pub effort_spec: EffortSpec,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ProbeFailure {
    pub reason: AgentError,
    pub status: Option<u16>,
    pub headers_ms: Option<u64>,
}

/// Call only on explicit, single-use host authorization for this model, binding and time.
/// Before use recheck service revision, credential generation, cancellation, expiry and
/// revocation. The five-minute suggestion cannot extend host policy. Stale means cancelled.
pub fn probe_minimal_generation_blocking(
    binding: HttpBinding,
    model: &str,
    now_ms: u64,
    cancel: &TurnCancel,
    guard: &SecretRedactor,
) -> std::result::Result<GenerationEvidence, ProbeFailure> {
    let mut failure = ProbeFailure {
        reason: Denied,
        status: None,
        headers_ms: None,
    };
    cancel
        .run_once(
            TIMEOUT,
            probe(&binding, model, now_ms, cancel, guard, &mut failure),
        )
        .map_err(|reason| ProbeFailure { reason, ..failure })
}

async fn probe(
    b: &HttpBinding,
    model: &str,
    now_ms: u64,
    cancel: &TurnCancel,
    guard: &SecretRedactor,
    obs: &mut ProbeFailure,
) -> Result<GenerationEvidence> {
    let api = b.api;
    let endpoint = b.url.as_str();
    if !valid_id(model)
        || provider_url::preview(api, endpoint)?.inference != endpoint
        || (!b.key.is_empty()
            && (model.contains(b.key.as_str()) || endpoint.contains(b.key.as_str())))
        || guard.inspect(model).is_err()
        || guard.inspect(endpoint).is_err()
    {
        return Err(Denied);
    }
    let verified_until_ms = now_ms
        .checked_add(300_000)
        .filter(|v| *v <= 9_007_199_254_740_991)
        .ok_or(Denied)?;
    let mut req = DirectLlmBackend {
        api,
        model: model.into(),
        max_tokens: 1,
        tools: vec![],
    }
    .request("Say A")?;
    let audit = req.finalize(api, b.requested, b.confirmed.as_ref())?;
    if audit.encoded != audit.requested {
        return Err(Denied);
    }
    let request = post(b, &req, FRAME).await?;
    if cancel.is_cancelled() {
        return Err(Stale);
    }
    let start = Instant::now();
    let mut response = request.send().await.map_err(|_| Unavailable)?;
    let status = response.status().as_u16();
    let headers_ms = start.elapsed().as_millis() as u64;
    obs.status = Some(status);
    obs.headers_ms = Some(headers_ms);
    if status != 200 {
        return Err(Unavailable);
    }
    let mut state = EvidenceStream::new(api);
    state.read(&mut response, model, b, guard, start).await?;
    let end = state.finish()?;
    Ok(GenerationEvidence {
        api,
        endpoint_digest: hex_core::sha256(endpoint.as_bytes()),
        model_digest: hex_core::sha256(model.as_bytes()),
        status,
        headers_ms,
        ttft_ms: state.ttft,
        end,
        verified_until_ms,
        effort_spec: match audit.encoded {
            Some(Effort::Level(level)) => EffortSpec::Levels {
                values: vec![level],
                default: None,
            },
            _ => EffortSpec::Unknown,
        },
    })
}

struct EvidenceStream {
    stream: ApiStream,
    answer: Zeroizing<String>,
    ttft: Option<u64>,
    terminal: Option<Stop>,
    counted: bool,
    started: bool,
    stopped: bool,
    item: Option<String>,
    event: Option<String>,
}
impl EvidenceStream {
    fn new(api: Api) -> Self {
        Self {
            stream: ApiStream::new(api, &[]),
            answer: Zeroizing::default(),
            ttft: None,
            terminal: None,
            counted: false,
            started: false,
            stopped: false,
            item: None,
            event: None,
        }
    }

    async fn read(
        &mut self,
        response: &mut reqwest::Response,
        model: &str,
        b: &HttpBinding,
        guard: &SecretRedactor,
        start: Instant,
    ) -> Result<()> {
        if response.content_length().is_some_and(|n| n > LIMIT as u64) {
            return Err(TooLarge);
        }
        let mut bytes = Zeroizing::new(Vec::new());
        let mut offset = 0;
        while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
            if bytes.len() + chunk.len() > LIMIT {
                return Err(TooLarge);
            }
            let old = bytes.len();
            bytes.extend_from_slice(&chunk);
            for i in old..bytes.len() {
                if bytes[i] != b'\n' {
                    continue;
                }
                let line = std::str::from_utf8(&bytes[offset..i])
                    .map_err(|_| InvalidFrame)?
                    .trim_end_matches('\r');
                offset = i + 1;
                self.line(line, model, b, guard, start)?;
            }
            tokio::task::yield_now().await;
        }
        if offset != bytes.len() || !bytes.ends_with(b"\n\n") && !bytes.ends_with(b"\r\n\r\n") {
            return Err(InvalidFrame);
        }
        if !b.key.is_empty() && self.answer.contains(b.key.as_str())
            || guard.inspect(&self.answer).is_err()
        {
            return Err(Denied);
        }
        Ok(())
    }

    fn line(
        &mut self,
        line: &str,
        model: &str,
        b: &HttpBinding,
        guard: &SecretRedactor,
        start: Instant,
    ) -> Result<()> {
        if let Some(event) = line.strip_prefix("event:") {
            if self.event.replace(event.trim().into()).is_some() {
                return Err(InvalidFrame);
            }
        } else if !line.is_empty()
            && !line.starts_with([':', ' '])
            && !line.starts_with("data:")
            && !line.starts_with("id:")
            && !line.starts_with("retry:")
        {
            return Err(InvalidFrame);
        }
        let Some(data) = self.stream.sse_data(line)? else {
            return Ok(());
        };
        if self.terminal.is_some() {
            return Err(InvalidFrame);
        }
        let frames = if b.api == Api::OpenAiChat && data.trim() == "[DONE]" {
            if self.event.take().is_some_and(|ty| ty != "message") {
                return Err(InvalidFrame);
            }
            self.stream.finish_chat()?
        } else {
            let v: Value = serde_json::from_str(&data).map_err(|_| InvalidFrame)?;
            if !b.key.is_empty() && (data.contains(b.key.as_str()) || contains_key(&v, &b.key)) {
                return Err(Denied);
            }
            if self
                .event
                .take()
                .is_some_and(|name| name != "message" && v["type"] != name)
            {
                return Err(InvalidFrame);
            }
            self.check(&v, model)?;
            self.stream.receive(&v)?
        };
        self.observe(frames, guard, start)
    }

    fn observe(
        &mut self,
        frames: Vec<Payload>,
        guard: &SecretRedactor,
        start: Instant,
    ) -> Result<()> {
        for frame in frames {
            match frame {
                Payload::Delta(id, text) => {
                    if self.item.as_ref().is_some_and(|s| *s != id) {
                        return Err(InvalidFrame);
                    }
                    self.item = Some(id);
                    self.answer.push_str(&text);
                    if !text.trim().is_empty() {
                        self.ttft.get_or_insert(start.elapsed().as_millis() as u64);
                    }
                }
                Payload::Snapshot(id, text) => {
                    if self.item.as_ref().is_some_and(|s| *s != id)
                        || !text.starts_with(self.answer.as_str())
                    {
                        return Err(InvalidFrame);
                    }
                    self.item = Some(id);
                    *self.answer = text;
                }
                Payload::Usage {
                    counts,
                    basis: hex_core::CounterBasis::Final,
                    ..
                } => {
                    if let Some(n) = counts.output {
                        if n != 1 {
                            return Err(InvalidFrame);
                        }
                        self.counted = true;
                    }
                }
                Payload::Usage { .. } => {}
                Payload::ThinkingDelta(s) if guard.inspect(&s).is_ok() => {}
                Payload::Terminal(stop) => self.terminal = Some(stop),
                _ => return Err(InvalidFrame),
            }
        }
        Ok(())
    }

    // Tighten the shared turn parser for a tool-free, one-model, one-choice verification.
    fn check(&mut self, v: &Value, model: &str) -> Result<()> {
        let ty = v["type"].as_str().unwrap_or_default();
        if matches!(
            v["status"].as_str(),
            Some("cancelled" | "canceled" | "failed" | "refused")
        ) || !v["error"].is_null()
            || !v["refusal"].is_null()
            || !v["response"]["error"].is_null()
            || [v, &v["message"], &v["response"]]
                .iter()
                .any(|part| part.get("model").is_some_and(|s| s != model))
        {
            return Err(InvalidFrame);
        }
        match self.stream.api {
            Api::OpenAiChat => {
                if v["model"] != model || !ty.is_empty() {
                    return Err(InvalidFrame);
                }
                let usage = &v["usage"];
                if !usage.is_null()
                    && (!matches!(usage["completion_tokens"].as_u64(), Some(0 | 1))
                        || usage
                            .get("output_tokens")
                            .is_some_and(|n| *n != usage["completion_tokens"]))
                {
                    return Err(InvalidFrame);
                }
                for choice in v["choices"].as_array().ok_or(InvalidFrame)? {
                    let d = &choice["delta"];
                    if !choice["refusal"].is_null()
                        || !choice["error"].is_null()
                        || !d.is_object()
                        || !d["refusal"].is_null()
                        || !d["tool_calls"].is_null()
                        || !d["function_call"].is_null()
                    {
                        return Err(InvalidFrame);
                    }
                }
                self.started = true;
            }
            Api::AnthropicMessages => self.messages(v, ty, model)?,
            Api::OpenAiResponses => self.responses(v, ty, model)?,
        }
        Ok(())
    }

    fn messages(&mut self, v: &Value, ty: &str, model: &str) -> Result<()> {
        match ty {
            "ping" => {}
            "message_start"
                if !self.started
                    && v["message"]["model"] == model
                    && v["message"]["stop_reason"].is_null()
                    && v["message"]["error"].is_null() =>
            {
                self.started = true
            }
            _ if !self.started => return Err(InvalidFrame),
            "message_stop" if self.stopped => {}
            _ if self.stopped => return Err(InvalidFrame),
            "content_block_start" if v["content_block"]["type"] == "text" => {}
            "content_block_delta" if v["delta"]["type"] == "text_delta" => {}
            "content_block_stop" => {}
            "message_delta"
                if matches!(
                    v["delta"]["stop_reason"].as_str(),
                    Some("end_turn" | "max_tokens")
                ) =>
            {
                self.stopped = true
            }
            _ => return Err(InvalidFrame),
        }
        Ok(())
    }

    fn responses(&mut self, v: &Value, ty: &str, model: &str) -> Result<()> {
        let r = &v["response"];
        match ty {
            "response.created" | "response.in_progress"
                if r["model"] == model
                    && (r["status"].is_null() || r["status"] == "in_progress") =>
            {
                self.started = true
            }
            "response.output_text.delta" | "response.output_text.done" => {}
            "response.output_item.added" | "response.output_item.done"
                if valid_item(&v["item"]) => {}
            "response.content_part.added" | "response.content_part.done"
                if v["part"]["type"] == "output_text" => {}
            "response.completed" | "response.incomplete"
                if r["model"] == model
                    && r["status"] == ty["response.".len()..]
                    && (if ty == "response.incomplete" {
                        r["incomplete_details"]["reason"] == "max_output_tokens"
                    } else {
                        r["incomplete_details"].is_null()
                    })
                    && r.get("output").is_none_or(|out| {
                        out.as_array().is_some_and(|a| a.iter().all(valid_item))
                    }) =>
            {
                self.started = true
            }
            _ => return Err(InvalidFrame),
        }

        Ok(())
    }

    fn finish(&self) -> Result<GenerationEnd> {
        if self.event.is_some() {
            return Err(InvalidFrame);
        }
        let visible = !self.answer.trim().is_empty();
        match self.terminal {
            Some(Stop::Completed) if self.started && visible => Ok(GenerationEnd::Complete),
            Some(Stop::Truncated) if self.started && (visible || self.counted) => {
                Ok(GenerationEnd::BudgetExhausted)
            }
            _ => Err(InvalidFrame),
        }
    }
}

fn valid_item(item: &Value) -> bool {
    item["type"] == "reasoning"
        || (item["type"] == "message"
            && item["content"]
                .as_array()
                .is_some_and(|a| a.iter().all(|v| v["type"] == "output_text")))
}
fn contains_key(v: &Value, key: &str) -> bool {
    match v {
        Value::String(s) => s.contains(key),
        Value::Object(o) => o
            .iter()
            .any(|(k, v)| k.contains(key) || contains_key(v, key)),
        Value::Array(a) => a.iter().any(|v| contains_key(v, key)),
        _ => false,
    }
}

#[test]
fn initial_snapshot_and_later_delta_use_distinct_observation_times() -> Result<()> {
    let api = Api::AnthropicMessages;
    let binding = HttpBinding::local_no_key(api, "http://127.0.0.1:1/v1/messages")?;
    let mut state = EvidenceStream::new(api);
    let guard = SecretRedactor::new();
    for (elapsed, data) in [
        (
            0,
            r#"data: {"type":"message_start","message":{"model":"test"}}"#,
        ),
        (
            1,
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":"start"}}"#,
        ),
        (
            500,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"more"}}"#,
        ),
    ] {
        let start = Instant::now() - Duration::from_millis(elapsed);
        for line in [data, ""] {
            state.line(line, "test", &binding, &guard, start)?;
        }
        if elapsed < 500 {
            assert!(state.ttft.is_none());
        }
    }
    assert_eq!(state.answer.as_str(), "startmore");
    assert!(state.ttft.is_some_and(|ms| ms >= 500));
    Ok(())
}
