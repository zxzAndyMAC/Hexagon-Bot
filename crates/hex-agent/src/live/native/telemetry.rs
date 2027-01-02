use super::session::{NativeHost, Run};
use crate::Payload;
use NativeTelemetryEvent::*;
use hex_core::{
    CounterBasis::{self, Cumulative, Final},
    MeasurementSource, TokenCounts,
};
use serde_json::Value;

use crate::live::SteerDisposition;

impl<H: NativeHost> Run<'_, H> {
    pub(super) fn acp_steering(&self, capability: hex_core::SteerCapability) -> bool {
        self.host().on_telemetry(SteerNegotiated(capability));
        capability == hex_core::SteerCapability::OverlappingPrompt
    }

    pub(super) fn claim_steer_ack(&mut self, id: &str, disposition: SteerDisposition) {
        self.host()
            .on_telemetry(SteerSettled(id.to_owned(), disposition));
        self.steering.push((id.to_owned(), disposition));
    }

    pub(super) fn publish_boundary(&mut self, id: String) -> crate::Result<()> {
        let result = self.flush_at_steer_boundary();
        self.host().on_telemetry(SteerBoundary(id));
        result
    }

    pub(super) fn record_steer(
        &mut self,
        settled: impl IntoIterator<Item = (String, SteerDisposition)>,
    ) -> crate::Result<()> {
        let mut result = Ok(());
        for (id, disposition) in settled {
            // Claim delivery before a tail callback can block or cancel. Only the
            // boundary event is ordered behind the preceding text in the host queue.
            self.claim_steer_ack(&id, disposition);
            if disposition == SteerDisposition::Injected && result.is_ok() {
                result = self.publish_boundary(id);
            }
        }
        result
    }
}

pub enum NativeTelemetryEvent {
    SteerNegotiated(hex_core::SteerCapability),
    SteerSettled(String, SteerDisposition),
    SteerBoundary(String),
    Usage {
        counts: TokenCounts,
        basis: CounterBasis,
        source: MeasurementSource,
    },
    RateLimits {
        source: &'static str,
        payload: Value,
    },
    ContextUsed(u64),
    Generation,
    Reasoning,
    StreamFinished,
    ReadTool {
        key: String,
        op: Option<&'static str>,
        targets: Vec<String>,
        failed: Option<bool>,
    },
    Tool {
        key: String,
        started: bool,
    },
}

fn exact(counts: TokenCounts, basis: CounterBasis) -> NativeTelemetryEvent {
    Usage {
        counts,
        basis,
        source: MeasurementSource::Exact,
    }
}

fn counters(v: &Value) -> Option<TokenCounts> {
    let read = |a: &str, b: &str| v[a].as_u64().or(v[b].as_u64());
    let input = read("inputTokens", "input_tokens").or(v["input"].as_u64());
    let output = read("outputTokens", "output_tokens").or(v["output"].as_u64())?;
    let cache_read = read("cachedInputTokens", "cached_input_tokens");
    let reasoning = read("reasoningOutputTokens", "reasoning_output_tokens");
    if cache_read.zip(input).is_some_and(|(r, i)| r > i) || reasoning.is_some_and(|n| n > output) {
        return None;
    }
    Some(TokenCounts {
        input,
        output: Some(output),
        cache_read,
        cache_write: read("cacheWriteInputTokens", "cache_write_input_tokens"),
        cache_read_included_in_input: true,
        reasoning,
        reasoning_included_in_output: true,
    })
}

pub(crate) fn acp_usage(v: &Value) -> Option<Payload> {
    let mut counts = counters(v)?;
    counts.input?;
    if counts.reasoning.is_none() {
        counts.reasoning = v["thoughtTokens"].as_u64().or(v["reasoning"].as_u64());
        counts.reasoning_included_in_output = false;
    }
    if counts.cache_read.is_none() {
        counts.cache_read = v["cache"]["read"]
            .as_u64()
            .or(v["cache_read_input_tokens"].as_u64())
            .or(v["cachedReadTokens"].as_u64());
        counts.cache_read_included_in_input = false;
    }
    counts.cache_write = counts
        .cache_write
        .or(v["cache"]["write"].as_u64())
        .or(v["cache_creation_input_tokens"].as_u64())
        .or(v["cachedWriteTokens"].as_u64());
    Some(Payload::Usage {
        counts,
        basis: Cumulative,
        source: MeasurementSource::Exact,
    })
}

fn limits(v: &Value) -> Option<NativeTelemetryEvent> {
    if ["limitId", "limit_id"]
        .iter()
        .any(|&k| !v[k].is_null() && v[k] != "codex")
    {
        return None;
    }
    let mut payload = serde_json::json!({});
    for key in ["primary", "secondary"] {
        for field in [
            "usedPercent",
            "used_percent",
            "windowDurationMins",
            "window_minutes",
            "window_duration_mins",
            "duration_s",
            "durationS",
            "resetsAt",
            "resets_at",
        ] {
            if v[key][field].is_number() {
                payload[key][field] = v[key][field].clone();
            }
        }
    }
    if payload["primary"].is_null() && payload["secondary"].is_null() {
        return None;
    }
    if v["limitId"] == "codex" || v["limit_id"] == "codex" {
        payload["limitId"] = "codex".into();
    }
    if let Some(plan) = v["planType"].as_str().or(v["plan_type"].as_str())
        && matches!(
            plan,
            "free" | "plus" | "pro" | "prolite" | "team" | "business" | "enterprise" | "edu"
        )
    {
        payload["planType"] = plan.into();
    }
    Some(RateLimits {
        source: "codex_app_server",
        payload,
    })
}

fn tool(id: &Value, started: bool) -> Option<NativeTelemetryEvent> {
    let key = super::session::acp_identifier(id).ok()?.to_owned();
    Some(Tool { key, started })
}

fn advance(prev: TokenCounts, next: TokenCounts) -> Option<TokenCounts> {
    let merged = TokenCounts {
        input: Some(next.input?),
        output: Some(next.output?),
        ..prev.cumulative_details(next)?
    };
    let n = merged.normalize();
    if merged == prev
        || n.total? > (1 << 53) - 1
        || n.uncached_input < prev.normalize().uncached_input
        || merged.cache_read_included_in_input && merged.cache_read > merged.input
        || merged.reasoning_included_in_output && merged.reasoning > merged.output
    {
        return None;
    }
    Some(merged)
}

#[derive(Default)]
pub(super) struct AcpUsage(TokenCounts);

impl AcpUsage {
    pub(super) fn event(
        &mut self,
        counts: TokenCounts,
        basis: CounterBasis,
        source: MeasurementSource,
    ) -> Option<NativeTelemetryEvent> {
        Some(Usage {
            counts: self.observe(counts)?,
            basis,
            source,
        })
    }

    pub(super) fn observe(&mut self, counts: TokenCounts) -> Option<TokenCounts> {
        self.0 = advance(self.0, counts)?;
        Some(self.0)
    }
}

fn difference(total: TokenCounts, base: TokenCounts) -> Option<TokenCounts> {
    let sub = |a: Option<u64>, b: Option<u64>| match (a, b) {
        (Some(x), Some(y)) => x.checked_sub(y).map(Some),
        (None, Some(_)) => None,
        _ => Some(a),
    };
    let delta = TokenCounts {
        input: sub(total.input, base.input)?,
        output: sub(total.output, base.output)?,
        cache_read: sub(total.cache_read, base.cache_read)?,
        cache_write: sub(total.cache_write, base.cache_write)?,
        reasoning: sub(total.reasoning, base.reasoning)?,
        ..total
    };
    (delta.cache_read <= delta.input && delta.reasoning <= delta.output).then_some(delta)
}

#[derive(Default)]
pub(super) struct CodexUsage {
    baseline: Option<TokenCounts>,
    last_seen: Option<TokenCounts>,
    emitted: TokenCounts,
}

impl CodexUsage {
    fn step(&mut self, usage: &Value) -> Option<TokenCounts> {
        let last = counters(&usage["last"])?;
        if last.normalize().total? > (1 << 53) - 1 {
            return None;
        }
        let repeated = self.last_seen == Some(last);
        let fallback = if repeated {
            self.emitted
        } else {
            sum(self.emitted, last)
        };
        let total = &usage["total"];
        let mut baseline = self.baseline;
        let parsed = counters(total);
        if parsed.is_none()
            && ["outputTokens", "output_tokens", "output"]
                .iter()
                .any(|k| total[*k].is_u64())
        {
            return None;
        }
        let candidate = if let Some(full) = parsed.filter(|c| {
            c.input.is_some()
                && c.cache_read.is_some()
                && c.reasoning.is_some()
                && (fallback.cache_write.is_none() || c.cache_write.is_some())
        }) {
            if full.normalize().total? > (1 << 53) - 1 {
                return None;
            }
            difference(full, last)?;
            // The first complete total may follow already billed last-only frames.
            let base = match baseline {
                Some(base) => base,
                None => difference(full, fallback)?,
            };
            baseline = Some(base);
            difference(full, base)?
        } else {
            fallback
        };
        if candidate == self.emitted {
            self.baseline = baseline;
            self.last_seen = Some(last);
            return None;
        }
        self.emitted = advance(self.emitted, candidate)?;
        self.baseline = baseline;
        self.last_seen = Some(last);
        Some(self.emitted)
    }

    pub(super) fn observe(
        &mut self,
        v: &Value,
        thread: &str,
        turn: &str,
    ) -> Option<NativeTelemetryEvent> {
        let p = &v["params"];
        let method = v["method"].as_str()?;
        if v.get("id").is_some() {
            return None;
        }
        if method == "account/rateLimits/updated" {
            if ["threadId", "thread_id"]
                .iter()
                .any(|&k| !p[k].is_null() && p[k] != thread)
                || ["turnId", "turn_id"]
                    .iter()
                    .any(|&k| !p[k].is_null() && p[k] != turn)
                || ["limitId", "limit_id"]
                    .iter()
                    .any(|&k| !p[k].is_null() && p[k] != "codex")
            {
                return None;
            }
            return limits(
                p.get("rateLimits")
                    .or_else(|| p.get("rate_limits"))
                    .unwrap_or(p),
            );
        }
        if p.get("threadId").unwrap_or(&p["thread_id"]) != thread
            || p.get("turnId").unwrap_or(&p["turn_id"]) != turn
        {
            return None;
        }
        match method {
            "thread/tokenUsage/updated" => {
                let usage = p.get("tokenUsage").unwrap_or(&p["token_usage"]);
                Some(exact(self.step(usage)?, Cumulative))
            }
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => Some(Reasoning),
            "item/started" if p["item"]["type"] == "reasoning" => Some(Reasoning),
            "item/started" | "item/completed"
                if matches!(
                    p["item"]["type"].as_str(),
                    Some("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch")
                ) =>
            {
                tool(&p["item"]["id"], method == "item/started")
            }
            _ => None,
        }
    }
}

fn exec(v: &Value) -> Option<NativeTelemetryEvent> {
    match v["type"].as_str()? {
        "turn.completed" => Some(exact(counters(&v["usage"])?, Final)),
        "item.started" if v["item"]["type"] == "reasoning" => Some(Reasoning),
        "item.started" | "item.completed" if v["item"]["type"] == "command_execution" => {
            tool(&v["item"]["id"], v["type"] == "item.started")
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct ClaudeUsage {
    prior: TokenCounts,
    current: TokenCounts,
}

fn sum(a: TokenCounts, b: TokenCounts) -> TokenCounts {
    let add = |x: Option<u64>, y: Option<u64>| match (x, y) {
        (Some(x), Some(y)) => Some(x.saturating_add(y)),
        _ => x.or(y),
    };
    TokenCounts {
        input: add(a.input, b.input),
        output: add(a.output, b.output),
        cache_read: add(a.cache_read, b.cache_read),
        cache_write: add(a.cache_write, b.cache_write),
        reasoning: add(a.reasoning, b.reasoning),
        ..b
    }
}

impl ClaudeUsage {
    pub(super) fn observe(&mut self, v: &Value) -> Option<NativeTelemetryEvent> {
        if !v["parent_tool_use_id"].is_null() {
            return None;
        }
        let e = &v["event"];
        let usage = |u| match crate::wire::usage(u, Cumulative) {
            Payload::Usage { counts, .. } if counts.input.is_some() || counts.output.is_some() => {
                Some(counts)
            }
            _ => None,
        };
        match v["type"].as_str()? {
            "stream_event" => match e["type"].as_str()? {
                "message_start" => {
                    let counts = usage(&e["message"]["usage"])?;
                    self.prior = sum(self.prior, self.current);
                    self.current = counts;
                    // Forward malformed usage for host validation, without carrying its
                    // impossible reasoning detail into the next legitimate delta.
                    if counts.reasoning_included_in_output && counts.reasoning > counts.output {
                        self.current.reasoning = None;
                        return Some(exact(sum(self.prior, counts), Cumulative));
                    }
                }
                "message_delta" => {
                    self.current.output = self
                        .current
                        .output
                        .max(Some(e["usage"]["output_tokens"].as_u64()?));
                }
                "content_block_delta" if e["delta"]["type"] == "thinking_delta" => {
                    return Some(Reasoning);
                }
                "content_block_start" if e["content_block"]["type"] == "tool_use" => {
                    return tool(&e["content_block"]["id"], true);
                }
                _ => return None,
            },
            "result" => return Some(exact(usage(&v["usage"])?, Final)),
            _ => return None,
        }
        Some(exact(sum(self.prior, self.current), Cumulative))
    }
}

mod observer;
