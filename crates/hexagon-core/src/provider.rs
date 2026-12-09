//! 模型供应商抽象 + 脚本化假供应商。
//!
//! 这是测试主接缝的关键替身：回合内核只面向 `ModelProvider` trait，
//! 测试用 `ScriptedProvider` 按脚本回放响应（含工具调用），把 LLM 的
//! 非确定性隔离在接缝之外。
//!
//! trait 是同步的：模型调用是叶子级阻塞 IO，回合内核（票 06）用
//! `spawn_blocking` 包装即可，本层不引入运行时依赖。

pub(crate) mod citations;
pub(crate) mod handoff;
pub use citations::{NativeCitations, ReplayOrigin, SearchSource};
pub use handoff::RegisterModel;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// base64 图（agent-senses 票 02）：media_type + data。
/// 字节本体只走这张图通道进上下文，不走文本载荷。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageData {
    /// Host provenance survives compaction but cannot be supplied by model JSON.
    /// Owner ticket 07: disabling screen sharing blocks subsequent transmissions,
    /// including transport retries containing a previously observed desktop.
    #[serde(skip)]
    pub computer_screenshot: bool,
    pub media_type: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        citations: Option<Box<NativeCitations>>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        /// R05: host identity travels with live/restored history through trimming.
        /// It is excluded from provider bytes, token estimates and old checkpoints.
        #[serde(skip)]
        load_action: Option<String>,
        tool_use_id: String,
        content: String,
        is_error: bool,
        /// 票 02：工具结果随带图（fs_read 读图）。Anthropic 形状进
        /// tool_result.content 数组；OpenAI 形状 tool 消息只收字符串——
        /// 映射层在其后补一条带图的 user 消息（ADR 0058-2 降级路径）。
        #[serde(default)]
        images: Vec<ImageData>,
    },
    /// 消息内联图（用户贴图等；票 03  Composer 附件产它）。
    Image { media_type: String, data: String },
    /// Host-created selected browser pixels (issue13). Persist only the marker:
    /// permission resumes must not rehydrate old screenshots from message history.
    ComputerImage {
        media_type: String,
        #[serde(skip)]
        data: String,
        #[serde(skip)]
        generation: u64,
    },
    /// 供应商原生块透传（agent-senses 票 04）：server_tool_use /
    /// web_search_tool_result 等服务端已执行块——原样保史并在下次
    /// 请求原样回显（Anthropic 要求 server 工具块随历史回传）。
    /// 不落成 ToolUse：本地注册表无 web_search，执行会回 unknown tool
    /// 假错——「turn 层无感」的正确含义是不执行而不是换个名执行。
    Opaque {
        /// 供应商原始块 JSON（含 type 字段）。
        raw: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<ReplayOrigin>,
    },
    /// Provider thinking stays separate from the visible reply. Unsigned
    /// Anthropic/generic thinking cannot be replayed. Native OpenAI-compatible
    /// reasoning_content must survive tool turns (DeepSeek protocol, 2026-09-30).
    Thinking {
        text: String,
        /// Only the native reasoning_content decoder sets this. Old serialized
        /// blocks remain display-only; never promote generic reasoning to it.
        #[serde(default)]
        replay_as_reasoning_content: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model_slot: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    /// Frozen search route for this request (R01 / ADR 0095).
    /// `None` means search tools are not enabled (planning, closed-choice judgment,
    /// drafting, probes, or legacy checkpoints missing a frozen binding).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_route: Option<Box<crate::search_route::SearchRoute>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Error,
}

#[derive(Debug, Clone, Default)]
pub struct Usage {
    /// Supplier-reported identity; the requested logical slot is not evidence.
    pub observed_model: Option<String>,
    /// Conflicting identities cannot confirm a single model for this receipt.
    pub model_conflict: bool,
    /// Additional billing dimensions outside the local two-rate table.
    pub unpriced: bool,
    /// Missing counters remain explicitly unknown; zero defaults are not
    /// evidence that a request was free (D06 / reliability 12).
    pub prompt_reported: bool,
    pub completion_reported: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

impl Usage {
    fn observe_model(&mut self, value: &Value) {
        if let Some(model) = value["model"].as_str().filter(|m| !m.is_empty()) {
            if self
                .observed_model
                .as_deref()
                .is_some_and(|old| old != model)
            {
                // Evaluation 17: conflicting stream model identities cannot be
                // priced as the initially requested model. Keep an unknown hold.
                self.unpriced = true;
                self.model_conflict = true;
            } else {
                self.observed_model = Some(model.into());
            }
        }
    }
    fn with_model(mut self, value: &Value) -> Self {
        self.observe_model(value);
        self
    }

    fn from_value(value: &Value, input: &str, output: &str) -> Self {
        let mut usage = Self::default();
        usage.observe(value, input, output);
        usage
    }

    fn observe(&mut self, value: &Value, input: &str, output: &str) {
        let started = std::time::Instant::now();
        if let Some(tokens) = value[input].as_u64() {
            self.prompt_tokens = tokens;
            self.prompt_reported = true;
        }
        if let Some(tokens) = value[output].as_u64() {
            self.completion_tokens = tokens;
            self.completion_reported = true;
        }
        // Reliability 12 / Anthropic Usage + streaming accumulator contract:
        // delta totals overwrite each field independently; absent fields retain
        // earlier counts. Cache/server-tool charges need separate prices. A
        // false unknown costs review; false known hides an unbudgeted charge.
        self.unpriced |= value.as_object().is_some_and(|fields| {
            fields.iter().any(|(key, v)| {
                // 2026-09-28 DeepSeek preflight: cache and reasoning counters
                // subdivide the reported totals, not additional billable work.
                // Source: https://api-docs.deepseek.com/api/create-chat-completion
                // Use the cache-miss input rate as a conservative upper estimate.
                // Rejected alternative: ignore all *_details (would hide audio
                // or future service charges). False unknown needs review; false
                // known spends unreviewed money, so inconsistent counts fail closed.
                if input == "prompt_tokens" && is_token_breakdown(key) {
                    return !included_token_breakdown(value, key);
                }
                !matches!(
                    key.as_str(),
                    "input_tokens"
                        | "output_tokens"
                        | "prompt_tokens"
                        | "completion_tokens"
                        | "total_tokens"
                        | "output_tokens_details"
                ) && !(key == "service_tier" && v == "standard")
                    && nonzero_usage(v)
            })
        });
        if input == "prompt_tokens"
            && value
                .as_object()
                .is_some_and(|fields| fields.keys().any(|key| is_token_breakdown(key)))
        {
            crate::diag::note(
                if self.unpriced {
                    crate::diag::CLASS_REJECT
                } else {
                    crate::diag::CLASS_HOST
                },
                self.unpriced,
                None,
                None,
                None,
                None,
                "usage_breakdown",
                if self.unpriced {
                    "unpriced_or_inconsistent"
                } else {
                    "included_in_token_totals"
                },
                started,
            );
        }
    }
}

fn is_token_breakdown(key: &str) -> bool {
    matches!(
        key,
        "prompt_cache_hit_tokens"
            | "prompt_cache_miss_tokens"
            | "prompt_tokens_details"
            | "completion_tokens_details"
    )
}

fn included_token_breakdown(usage: &Value, key: &str) -> bool {
    let prompt = usage["prompt_tokens"].as_u64();
    let hit = usage["prompt_cache_hit_tokens"].as_u64();
    let miss = usage["prompt_cache_miss_tokens"].as_u64();
    // A split is evidence only when both counters and their total occur in the
    // same response/stream usage snapshot; never borrow totals from older chunks.
    let split_present = usage.get("prompt_cache_hit_tokens").is_some()
        || usage.get("prompt_cache_miss_tokens").is_some();
    let split_valid = match (prompt, hit, miss) {
        (Some(total), Some(hit), Some(miss)) => hit.checked_add(miss) == Some(total),
        _ => false,
    };
    match key {
        "prompt_cache_hit_tokens" | "prompt_cache_miss_tokens" => {
            split_valid
                && usage.get("prompt_tokens_details").is_none_or(|details| {
                    details
                        .get("cached_tokens")
                        .is_none_or(|cached| cached.as_u64() == hit)
                })
        }
        "prompt_tokens_details" | "completion_tokens_details" => {
            let (field, total) = if key == "prompt_tokens_details" {
                if split_present && !split_valid {
                    return false;
                }
                ("cached_tokens", prompt)
            } else {
                ("reasoning_tokens", usage["completion_tokens"].as_u64())
            };
            let Some(total) = total else { return false };
            usage[key].as_object().is_some_and(|details| {
                details.iter().all(|(name, value)| {
                    if name == field {
                        value.as_u64().is_some_and(|n| {
                            n <= total
                                && (key != "prompt_tokens_details"
                                    || !split_present
                                    || Some(n) == hit)
                        })
                    } else {
                        !nonzero_usage(value)
                    }
                })
            })
        }
        _ => false,
    }
}

fn nonzero_usage(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => v.iter().any(nonzero_usage),
        Value::Object(v) => v.values().any(nonzero_usage),
    }
}

#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub content: Vec<ContentBlock>,
    pub stop: StopReason,
    pub usage: Usage,
}

/// 流式增量（turn-streaming 票 01）：文本 + 思考。tool_use 增量不进
/// delta 通道，由最终 ChatResponse 统一承载（拼装正确性归折叠器，
/// UI 不该面对 partial tool_call）。
/// Thinking 只在供应商明文推理增量上发——没有就不发，不编造。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamDelta {
    Text(String),
    /// hands-free 票 06：模型给出的推理增量。
    Thinking(String),
}

/// sink 返回 false = 叫停（票 04 的唯一反压通道：流循环阻塞在读上，
/// 外部唯一能说「停」的时刻就是两次 delta 之间）。
pub type StreamSink<'a> = dyn FnMut(&StreamDelta) -> bool + 'a;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("scripted provider: script exhausted")]
    ScriptExhausted,
    /// Reliability 13: cancellation/transport failure cannot erase usage
    /// already received. The request ledger settles this before propagating cause.
    #[error("{0}")]
    WithUsage(Box<ProviderError>, Usage),
    /// D11: preserve structured service status; never infer it from model prose.
    #[error("{0}")]
    HttpStatus(Box<ProviderError>, u16, Option<String>),
    #[error("transport: {0}")]
    Transport(String),
    #[error("refused: {0}")]
    Refused(String),
    /// Reliability 13: local admission failure, never a supplier refusal.
    #[error(
        "budget unavailable for this request; wait for in-flight requests or adjust the budget"
    )]
    BudgetUnavailable,
    #[error("missing credential: {0}")]
    MissingCredential(String),
    #[error("credential store unavailable: {0}")]
    CredentialStore(String),
    #[error("supplier quota unavailable")]
    QuotaUnavailable,
    /// 流被 sink 叫停（票 04）：显式终态——不是传输故障不可重试，
    /// 也不是拒绝；turn 层映射为 Interrupted 终态。
    #[error("interrupted")]
    Interrupted,
    /// MR-02: elapsed wall-clock budget is not a transient transport failure.
    #[error("request deadline exhausted")]
    Deadline,
    /// test3 05/06 review: a missing slot or a transport without deadline or
    /// decision support is configuration, not a supplier refusal. The owner's
    /// remedy is model settings; retrying the same setup cannot succeed.
    #[error("provider unsupported: {0}")]
    Unsupported(String),
    /// test3 05/06 review: the supplier answered, but outside the saved
    /// contract (e.g. a choice outside the eligible set). Not configuration.
    #[error("invalid model response: {0}")]
    InvalidResponse(String),
}

impl ProviderError {
    pub(crate) fn redact_echo(&mut self, echoes: &impl Fn(&str) -> bool) {
        match self {
            Self::WithUsage(inner, _) | Self::HttpStatus(inner, _, _) => inner.redact_echo(echoes),
            Self::Transport(detail)
            | Self::Refused(detail)
            | Self::InvalidResponse(detail)
            | Self::Unsupported(detail)
            | Self::MissingCredential(detail)
            | Self::CredentialStore(detail)
                if echoes(detail) =>
            {
                *detail = "protected response detail".into()
            }
            _ => {}
        }
    }
    pub(crate) fn retryable(&self) -> bool {
        matches!(self.cause(), Self::Transport(_))
    }

    fn with_usage(self, usage: &Usage) -> Self {
        if matches!(self, Self::WithUsage(..))
            || !(usage.prompt_reported
                || usage.completion_reported
                || usage.observed_model.is_some())
        {
            self
        } else {
            Self::WithUsage(Box::new(self), usage.clone())
        }
    }

    pub(crate) fn cause(&self) -> &Self {
        match self {
            Self::WithUsage(source, _) | Self::HttpStatus(source, ..) => source.cause(),
            _ => self,
        }
    }

    pub(crate) fn http_status(&self) -> Option<u16> {
        match self {
            Self::HttpStatus(_, status, _) => Some(*status),
            Self::WithUsage(source, _) => source.http_status(),
            _ => None,
        }
    }

    // D11: classification follows the failing request, never the last request
    // another concurrent agent happened to settle in the shared worker ledger.
    pub(crate) fn bind_request(&mut self, id: &str) {
        match self {
            Self::HttpStatus(_, _, request) => *request = Some(id.into()),
            Self::WithUsage(source, _) => source.bind_request(id),
            _ => (),
        }
    }
    pub(crate) fn request_id(&self) -> Option<&str> {
        match self {
            Self::HttpStatus(_, _, id) => id.as_deref(),
            Self::WithUsage(source, _) => source.request_id(),
            _ => None,
        }
    }

    pub(crate) fn usage(&self) -> Option<&Usage> {
        match self {
            Self::WithUsage(_, usage) => Some(usage),
            _ => None,
        }
    }

    pub(crate) fn into_cause(self) -> Self {
        match self {
            Self::WithUsage(source, _) => source.into_cause(),
            _ => self,
        }
    }
}

/// 实例所服务模型的元数据（context-window 票 02 / ADR 0068）：
/// `make_provider` 挂槽位时从 ModelEntry（或内置前缀表）解析好随实例
/// 带上——撞限闸与 max_tokens 以实际服务的模型为准。None = 未知，
/// 调用方回落默认（撞限闸 1M；聊天 HTTP 输出上限 8192）。
/// reliability 13 的预算预占与实际 HTTP 请求使用同一输出上限。
/// 测试桩保持 None：撞限测试恒定跑 1M，不随
/// 本机 providers.json 漂移。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelMeta {
    pub context_window: Option<u64>,
    pub max_output: Option<u64>,
}

pub trait ModelProvider: Send + Sync {
    /// HTTP can reject credentials/routes before transport. Other providers
    /// measure the invocation of their implementation.
    fn measures_transport(&self) -> bool {
        false
    }
    /// Evaluation debug accounting must never admit a network provider.
    fn is_scripted(&self) -> bool {
        false
    }
    /// Enforced output bound, not an expected response length. Implementations
    /// advertising this must apply it to the actual transport request (D06).
    fn output_token_limit(&self) -> Option<u64> {
        self.model_meta().max_output.filter(|v| *v > 0)
    }
    /// Physical model identity, if known; a logical slot is not a model name.
    fn billing_model(&self) -> Option<&str> {
        None
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError>;

    /// MR-02: production transports override this with an actual IO timeout.
    fn complete_with_timeout(
        &self,
        req: &ChatRequest,
        _timeout: std::time::Duration,
    ) -> Result<ChatResponse, ProviderError> {
        // MR-02: refusing a transport without deadline support costs a setup
        // repair; accepting it can keep sending after stop. Fail closed.
        if self.is_scripted() {
            self.complete(req)
        } else {
            Err(ProviderError::Unsupported(
                "provider has no deadline support".into(),
            ))
        }
    }

    fn decide_with_timeout(
        &self,
        state: &str,
        options: &[(&str, &str)],
        _timeout: std::time::Duration,
    ) -> Result<ChatResponse, ProviderError> {
        // MR-02: same cost model as complete_with_timeout — a refused
        // deadline-less decision provider costs a setup repair; accepting it
        // could keep a closed choice running after stop. Fail closed.
        if self.is_scripted() {
            self.decide(state, options)
        } else {
            Err(ProviderError::Unsupported(
                "provider has no deadline support".into(),
            ))
        }
    }

    /// 所服务模型的元数据（见 [`ModelMeta`]）。默认全 None = 未知。
    fn model_meta(&self) -> ModelMeta {
        ModelMeta::default()
    }

    /// 供应商原生 server tools（agent-senses 票 04 / R01）：返回请求组装时
    /// 并入 tools 数组的原始 JSON 定义（如 Anthropic web_search_20250305）。
    /// 默认空集——无此能力的供应商（OpenAI 形状）缺席是预期。
    fn server_tools(&self, _model: &str) -> Vec<Value> {
        vec![]
    }

    /// R01 / ADR 0095：物理 HTTP 供应商身份，供 `search_route` 解析与恢复时判 stale。
    fn route_identity(&self) -> Option<crate::search_route::ProviderRouteIdentity> {
        None
    }

    /// R01 / ADR 0095：按冻结 `ChatRequest.search_route` 返回本请求实际注入的 server tools。
    /// 规划/判定/Local/Unavailable 或未绑定路由的请求一律返回空集。
    fn server_tools_for_request(&self, req: &ChatRequest) -> Vec<Value> {
        match req.search_route.as_deref() {
            Some(crate::search_route::SearchRoute::Native(_)) => self.server_tools(&req.model_slot),
            Some(_) | None => vec![],
        }
    }

    /// 流式完成（票 01）。默认实现 = complete + 一次性发全文 delta——
    /// 没实现真流式的 provider 零改动兼容（aisuite Provider 基类同款
    /// 「默认兜底」先例：能力缺口走诚实路径，不造假流）。
    /// sink 返回 false → Err(Interrupted)（票 04：叫停是显式终态不算失败）。
    fn stream(
        &self,
        req: &ChatRequest,
        sink: &mut StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        crate::request_timing::non_streaming();
        let resp = self.complete(req)?;
        if !emit_content_deltas(&resp.content, usize::MAX, sink) {
            return Err(ProviderError::Interrupted.with_usage(&resp.usage));
        }
        Ok(resp)
    }

    /// 决策模型（Jev）走自己的选择题接口。聊天供应商保持 false，封闭选择仍走 [`complete`]。
    fn uses_decision_api(&self) -> bool {
        false
    }

    /// `options` 是（选项原文，短说明）。返回正文必须是被选中的那一项原文。
    fn decide(
        &self,
        _state: &str,
        _options: &[(&str, &str)],
    ) -> Result<ChatResponse, ProviderError> {
        Err(ProviderError::Unsupported(
            "this provider has no decision API".into(),
        ))
    }
}

/// 按内容块顺序把可见文本和思考切成 ≤n 字符的 delta（n=usize::MAX 整段一次发）。
/// 按 char 不按 byte。思考块单独走 Thinking，不并进 Text。
/// 返回 false = sink 叫停。
fn emit_content_deltas(blocks: &[ContentBlock], n: usize, sink: &mut StreamSink<'_>) -> bool {
    for b in blocks {
        let (text, thinking) = match b {
            ContentBlock::Text { text, .. } => (text.as_str(), false),
            ContentBlock::Thinking { text, .. } => (text.as_str(), true),
            _ => continue,
        };
        if !emit_chunks(text, thinking, n, sink) {
            return false;
        }
    }
    true
}

fn emit_chunks(text: &str, thinking: bool, n: usize, sink: &mut StreamSink<'_>) -> bool {
    if text.is_empty() {
        return true;
    }
    let emit = |chunk: String, sink: &mut StreamSink<'_>| -> bool {
        let d = if thinking {
            StreamDelta::Thinking(chunk)
        } else {
            StreamDelta::Text(chunk)
        };
        sink(&d)
    };
    if n == usize::MAX {
        return emit(text.to_string(), sink);
    }
    let mut buf = String::new();
    for (i, ch) in text.chars().enumerate() {
        buf.push(ch);
        if (i + 1) % n == 0 && !emit(std::mem::take(&mut buf), sink) {
            return false;
        }
    }
    if !buf.is_empty() && !emit(buf, sink) {
        return false;
    }
    true
}

// ---------- SSE（turn-streaming 票 02）----------

/// SSE 块读取器：逐行读，空行派发一块（event 名 + data 负载）。
/// 注释行（`:` 开头）与畸形行跳过不崩——fail toward 完整性（spec 约定）：
/// 宁可丢一行噪声，不让一行畸形文本掐断整个流。
struct SseBlocks<R: std::io::BufRead> {
    r: R,
    event: String,
    data: String,
}

impl<R: std::io::BufRead> SseBlocks<R> {
    fn new(r: R) -> Self {
        Self {
            r,
            event: String::new(),
            data: String::new(),
        }
    }

    /// 下一块：(event 名, data 负载)；None = EOF。块间状态自复。
    fn next_block(&mut self) -> Result<Option<(String, String)>, ProviderError> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .r
                .read_line(&mut line)
                .map_err(|e| ProviderError::Transport(e.to_string()))?;
            if n == 0 {
                // EOF：手里有半块也派发（不少端点末块后不补空行）
                if !self.data.is_empty() {
                    let out = (
                        std::mem::take(&mut self.event),
                        std::mem::take(&mut self.data),
                    );
                    return Ok(Some(out));
                }
                return Ok(None);
            }
            let l = line.trim_end_matches(['\r', '\n']);
            if l.is_empty() {
                if !self.data.is_empty() {
                    let out = (
                        std::mem::take(&mut self.event),
                        std::mem::take(&mut self.data),
                    );
                    return Ok(Some(out));
                }
                self.event.clear();
                continue;
            }
            if l.starts_with(':') {
                continue; // 注释/心跳行
            }
            if let Some(rest) = l.strip_prefix("data:") {
                let rest = rest.strip_prefix(' ').unwrap_or(rest);
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(rest);
                continue;
            }
            if let Some(rest) = l.strip_prefix("event:") {
                self.event = rest.strip_prefix(' ').unwrap_or(rest).to_string();
                continue;
            }
            // id:/retry:/畸形行：跳过
        }
    }
}

/// 模型槽：角色绑定的模型配置。凭据只按名字引用，明文永不出现。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSlot {
    pub name: String,
    pub provider: String,
    pub model: String,
    pub credential_ref: Option<String>,
}

/// 脚本化假供应商：按序回放响应，并记录每个收到的请求供断言。
pub struct ScriptedProvider {
    script: Mutex<VecDeque<ChatResponse>>,
    calls: Mutex<Vec<ChatRequest>>,
    /// >0 时 stream() 把文本按该字符数切块发 delta（0=整块，票 01 测试驱动）。
    chunk_chars: usize,
    /// 测试用物理模型 id（gap B9：消息记录实际模型）。默认 None，与旧行为一致。
    model: Option<String>,
}

impl ScriptedProvider {
    #[cfg(test)]
    pub(crate) fn receive_fixture(
        &self,
        sink: &mut StreamSink<'_>,
        boundary: &mut dyn handoff::Boundary,
    ) -> Result<ChatResponse, ProviderError> {
        self.receive_local(sink, boundary)
    }

    fn receive_local(
        &self,
        sink: &mut StreamSink<'_>,
        boundary: &mut dyn handoff::Boundary,
    ) -> Result<ChatResponse, ProviderError> {
        let mut calls = self.calls.lock().unwrap();
        let mut script = self.script.lock().unwrap();
        calls.reserve(1);
        let mut response = None;
        let slot = &mut response;
        boundary.receive_local(Box::new(move |transfer| {
            let receipt = transfer.record_in(&mut calls);
            *slot = script.pop_front();
            Some(receipt)
        }))?;
        self.stream_response(response.ok_or(ProviderError::ScriptExhausted)?, sink)
    }
    fn stream_response(
        &self,
        resp: ChatResponse,
        sink: &mut StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        let n = if self.chunk_chars == 0 {
            crate::request_timing::non_streaming();
            usize::MAX
        } else {
            self.chunk_chars
        };
        if !emit_content_deltas(&resp.content, n, sink) {
            return Err(ProviderError::Interrupted.with_usage(&resp.usage));
        }
        Ok(resp)
    }

    pub fn new(script: Vec<ChatResponse>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            calls: Mutex::new(Vec::new()),
            chunk_chars: 0,
            model: None,
        }
    }

    /// 带物理模型 id 的脚本供应商（gap B9 测试：回复消息应记下它）。
    pub fn with_model(mut self, model: &str) -> Self {
        self.model = Some(model.to_string());
        self
    }

    /// 分块回放：delta 切块只是展示节奏，最终 ChatResponse 与 complete 一致。
    pub fn chunked(script: Vec<ChatResponse>, chunk_chars: usize) -> Self {
        Self {
            script: Mutex::new(script.into()),
            calls: Mutex::new(Vec::new()),
            chunk_chars,
            model: None,
        }
    }

    pub fn recorded(&self) -> Vec<ChatRequest> {
        self.calls.lock().unwrap().clone()
    }
}

impl ModelProvider for ScriptedProvider {
    fn is_scripted(&self) -> bool {
        true
    }
    fn billing_model(&self) -> Option<&str> {
        self.model.as_deref()
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        self.calls.lock().unwrap().push(req.clone());
        self.script
            .lock()
            .unwrap()
            .pop_front()
            .ok_or(ProviderError::ScriptExhausted)
    }

    fn complete_with_timeout(
        &self,
        req: &ChatRequest,
        _timeout: std::time::Duration,
    ) -> Result<ChatResponse, ProviderError> {
        self.complete(req)
    }

    fn decide_with_timeout(
        &self,
        state: &str,
        options: &[(&str, &str)],
        _timeout: std::time::Duration,
    ) -> Result<ChatResponse, ProviderError> {
        self.decide(state, options)
    }

    fn stream(
        &self,
        req: &ChatRequest,
        sink: &mut StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        self.stream_response(self.complete(req)?, sink)
    }
}

// 2026-09-30 原生负责人验收：mcp:node_repl:js 被 DeepSeek 以工具名格式 HTTP400 拒绝。
// 别名只在传输边界使用；不能把内部注册表/权限名改成简单替换冒号（会与下划线名碰撞）。
// 240-bit 摘要固定长度并与工具列表顺序无关，工具历史在后续回合中保持一致。
fn wire_tool_name(name: &str) -> String {
    use sha2::{Digest, Sha256};
    if !name.is_empty()
        && name.len() <= 64
        && !name.starts_with("hx_")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return name.into();
    }
    let mut alias = format!("hx_{:x}", Sha256::digest(name.as_bytes()));
    alias.truncate(63);
    alias
}

fn restore_tool_names(req: &ChatRequest, mut response: ChatResponse) -> ChatResponse {
    for block in &mut response.content {
        if let ContentBlock::ToolUse { name, .. } = block {
            if let Some(tool) = req.tools.iter().find(|t| wire_tool_name(&t.name) == *name) {
                name.clone_from(&tool.name);
            }
        }
    }
    response
}

/// OpenAI 兼容形状的请求/响应映射（纯函数，不碰网络——传输层归具体供应商实现）。
pub mod openai_shape {
    use super::*;

    /// 票 02：OpenAI tool 消息只收字符串——带图 tool_result 降级为
    /// 「tool 消息（文本）+ 紧随的 user 消息（image_url 部件）」
    /// （ADR 0058-2；缺图沉默丢失比多一条 user 消息更坏）。
    pub fn to_request(req: &ChatRequest) -> Value {
        let mut messages: Vec<Value> = Vec::new();
        for m in &req.messages {
            let role = serde_json::to_value(&m.role).unwrap();
            let mut content_parts = Vec::new();
            let mut tool_calls = Vec::new();
            let mut reasoning_content: Option<String> = None;
            let mut carried_images: Vec<&ImageData> = Vec::new();
            let mut tool_msgs = Vec::new();
            for b in &m.content {
                match b {
                    ContentBlock::Text { text, citations } => {
                        content_parts.extend(citations::outbound_text(text,citations.as_deref(),None))
                    }
                    ContentBlock::ComputerImage { data, .. } if data.is_empty() => {
                        content_parts.push(serde_json::json!({"type":"text","text":"[Historical selected screenshot omitted; request a fresh observation if needed.]"}));
                    }
                    ContentBlock::Image { media_type, data } | ContentBlock::ComputerImage { media_type, data, .. } => {
                        content_parts.push(serde_json::json!({
                            "type":"image_url",
                            "image_url":{"url":format!("data:{media_type};base64,{data}")}
                        }))
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        tool_calls.push(serde_json::json!({
                            "id": id, "type": "function",
                            "function": {"name": wire_tool_name(name), "arguments": input.to_string()}
                        }))
                    }
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        images,
                        ..
                    } => {
                        carried_images.extend(images.iter());
                        tool_msgs.push(serde_json::json!({
                            "role": "tool", "tool_call_id": tool_use_id, "content": content
                        }));
                    }
                    // Native continuation is protocol data, never visible content.
                    // Include even an empty field and non-tool-call assistant turns.
                    ContentBlock::Thinking {
                        text,
                        replay_as_reasoning_content: true,
                    } if m.role == Role::Assistant => {
                        reasoning_content.get_or_insert_default().push_str(text);
                    }
                    ContentBlock::Thinking { .. } => {}
                    // 票 04：OpenAI 形状无 server tool 概念——折成文本占位
                    // 保史（跨供应商回放时语义不断片，而非整块蒸发）。
                    ContentBlock::Opaque { raw, .. } => {
                        let t = raw["type"].as_str().unwrap_or("server_tool");
                        content_parts.push(serde_json::json!({
                            "type":"text","text":format!("[{t}]")
                        }))
                    }
                }
            }
            if !tool_msgs.is_empty() {
                messages.extend(tool_msgs);
                if !carried_images.is_empty() {
                    let mut parts = vec![serde_json::json!({
                        "type":"text","text":"[tool result image(s) above]"}
                    )];
                    for im in &carried_images {
                        parts.push(serde_json::json!({
                            "type":"image_url",
                            "image_url":{"url":format!("data:{};base64,{}",im.media_type,im.data)}
                        }));
                    }
                    messages.push(serde_json::json!({"role":"user","content":parts}));
                }
                continue;
            }
            let mut msg = serde_json::json!({"role": role});
            if let Some(reasoning) = reasoning_content {
                msg["reasoning_content"] = serde_json::json!(reasoning);
            }
            if !content_parts.is_empty() {
                msg["content"] = serde_json::json!(content_parts);
            } else if msg.get("reasoning_content").is_some() {
                // Tool compaction/length truncation can leave only continuation;
                // assistant messages still need a valid content field.
                msg["content"] = serde_json::json!("");
            }
            if !tool_calls.is_empty() {
                msg["tool_calls"] = serde_json::json!(tool_calls);
            }
            messages.push(msg);
        }
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": wire_tool_name(&t.name),
                        "description": t.description,
                        "parameters": t.input_schema,
                    }
                })
            })
            .collect();
        let mut body = serde_json::json!({ "messages": messages });
        // 2026-09-30 model comparison: GLM/MiniMax reject tools:[] with HTTP400.
        // A planning turn has no tools; omit the optional field instead of
        // inventing a dummy tool or adding per-model exceptions.
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        body
    }

    pub fn from_response(v: &Value) -> Result<ChatResponse, ProviderError> {
        let choice = v["choices"][0].clone();
        let msg = &choice["message"];
        let mut content = Vec::new();
        // Preserve native field presence, including empty continuations. Generic
        // reasoning remains display-only; it is not an alias for this protocol.
        if let Some(text) = msg["reasoning_content"].as_str() {
            content.push(ContentBlock::Thinking {
                text: text.to_string(),
                replay_as_reasoning_content: true,
            });
        }
        // 2026-09-30: preserving an empty native field must not suppress the
        // pre-existing generic display fallback; it still must never be replayed.
        if msg["reasoning_content"].as_str().is_none_or(str::is_empty) {
            if let Some(text) = msg["reasoning"].as_str().filter(|s| !s.is_empty()) {
                content.push(ContentBlock::Thinking {
                    text: text.to_string(),
                    replay_as_reasoning_content: false,
                });
            }
        }
        if let Some(text) = msg["content"].as_str() {
            content.push(ContentBlock::Text {
                citations: None,
                text: text.to_string(),
            });
        }
        // 2026-10-01 原生验收：输出上限截断的参数不是网络错误。
        // 此响应中的工具都未执行，不放入历史以免产生没有结果的 tool_use。
        // 保留 MaxTokens 和 usage，让回合层拆小续推；无截断标记的坏 JSON 仍拒绝。
        if let Some(calls) = msg["tool_calls"]
            .as_array()
            .filter(|_| choice["finish_reason"].as_str() != Some("length"))
        {
            for c in calls {
                let input: Value =
                    serde_json::from_str(c["function"]["arguments"].as_str().unwrap_or("{}"))
                        .map_err(|e| ProviderError::Transport(e.to_string()))?;
                content.push(ContentBlock::ToolUse {
                    id: c["id"].as_str().unwrap_or_default().to_string(),
                    name: c["function"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    input,
                });
            }
        }
        let stop = match choice["finish_reason"].as_str() {
            Some("tool_calls") => StopReason::ToolUse,
            Some("length") => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };
        Ok(ChatResponse {
            content,
            stop,
            usage: Usage::from_value(&v["usage"], "prompt_tokens", "completion_tokens")
                .with_model(v),
        })
    }

    /// SSE 流折叠器（票 02）：增量收 choices[].delta——content 即文本；
    /// tool_calls 按 index 累积 id/name/arguments 字符串片段；
    /// `data: [DONE]` 终；usage 走末块（需请求带 stream_options.include_usage）。
    /// sink 叫停 → Err(Interrupted)（票 04 通道）。
    #[derive(Default)]
    pub struct SseFold {
        text: String,
        /// 明文推理（reasoning_content / reasoning 字符串）。对象形态不收。
        thinking: String,
        reasoning_content: Option<String>,
        /// index → (id, name, arguments 片段缓冲)。BTreeMap 保 index 序。
        tools: std::collections::BTreeMap<usize, (String, String, String)>,
        finish: Option<String>,
        pub(super) usage: Usage,
    }

    impl SseFold {
        /// 喂一块 data 负载；true = 流终（[DONE]）。
        pub fn data(
            &mut self,
            data: &str,
            sink: &mut StreamSink<'_>,
        ) -> Result<bool, ProviderError> {
            if data.trim() == "[DONE]" {
                return Ok(true);
            }
            let v: Value = serde_json::from_str(data)
                .map_err(|e| ProviderError::Transport(format!("sse json: {e}")))?;
            self.usage.observe_model(&v);
            if v["usage"].is_object() {
                self.usage
                    .observe(&v["usage"], "prompt_tokens", "completion_tokens");
            }
            for ch in v["choices"].as_array().into_iter().flatten() {
                let d = &ch["delta"];
                let native = d["reasoning_content"].as_str();
                if let Some(t) = native {
                    self.reasoning_content.get_or_insert_default().push_str(t);
                }
                // Same empty-native display fallback as the blocking decoder.
                let thinking = if let Some(t) = native.filter(|s| !s.is_empty()) {
                    Some(t)
                } else if let Some(t) = d["reasoning"].as_str() {
                    self.thinking.push_str(t);
                    Some(t)
                } else {
                    None
                };
                if let Some(t) = thinking.filter(|s| !s.is_empty()) {
                    if !sink(&StreamDelta::Thinking(t.to_string())) {
                        return Err(ProviderError::Interrupted);
                    }
                }
                if let Some(t) = d["content"].as_str() {
                    if !t.is_empty() {
                        self.text.push_str(t);
                        if !sink(&StreamDelta::Text(t.to_string())) {
                            return Err(ProviderError::Interrupted);
                        }
                    }
                }
                if let Some(calls) = d["tool_calls"].as_array() {
                    for c in calls {
                        let idx = c["index"].as_u64().unwrap_or(0) as usize;
                        let e = self.tools.entry(idx).or_default();
                        if let Some(id) = c["id"].as_str() {
                            e.0 = id.into();
                        }
                        if let Some(n) = c["function"]["name"].as_str() {
                            e.1.push_str(n);
                        }
                        if let Some(a) = c["function"]["arguments"].as_str() {
                            e.2.push_str(a);
                        }
                    }
                }
                if let Some(f) = ch["finish_reason"].as_str() {
                    self.finish = Some(f.into());
                }
            }
            Ok(false)
        }

        /// 流终折叠成 ChatResponse。arguments 片段拼不出 JSON = 完整性
        /// 问题 → Transport（不是丢一半静默收场）。
        pub fn finish(self) -> Result<ChatResponse, ProviderError> {
            let mut content = Vec::new();
            if let Some(text) = self.reasoning_content {
                content.push(ContentBlock::Thinking {
                    text,
                    replay_as_reasoning_content: true,
                });
            }
            if !self.thinking.is_empty() {
                content.push(ContentBlock::Thinking {
                    text: self.thinking,
                    replay_as_reasoning_content: false,
                });
            }
            if !self.text.is_empty() {
                content.push(ContentBlock::Text {
                    citations: None,
                    text: self.text,
                });
            }
            for (_i, (id, name, args)) in self.tools {
                // 同非流式：截断工具从未执行，交回 MaxTokens 恢复分支。
                if self.finish.as_deref() == Some("length") {
                    break;
                }
                let input: Value = serde_json::from_str(if args.is_empty() { "{}" } else { &args })
                    .map_err(|e| ProviderError::Transport(format!("tool args json: {e}")))?;
                content.push(ContentBlock::ToolUse { id, name, input });
            }
            let stop = match self.finish.as_deref() {
                Some("tool_calls") => StopReason::ToolUse,
                Some("length") => StopReason::MaxTokens,
                _ => StopReason::EndTurn,
            };
            Ok(ChatResponse {
                content,
                stop,
                usage: self.usage,
            })
        }
    }
}
pub mod anthropic_shape {
    use super::*;

    /// system 消息抽顶字段；ToolResult 归 user 消息；其余角色/块近直译。
    /// `server_tools`：供应商原生工具定义（票 04 web_search_20250305），
    /// 已是目标形状原样并入 tools 数组。
    ///
    /// 挂账（ADR 0068 票 03 否决项）：Anthropic `cache_control` 显式断点
    /// 未加——前缀已按字节稳定（turn 层 with_dynamic_tail 把易变内容压
    /// 在末尾），主力流量走 OpenAI 形状（阿里系服务端自动前缀缓存，
    /// 无此字段），唯一受益的 anthropic 兼容端点是否透传断点未验证。
    /// 直连真 Anthropic 出现时再加断点，勿提前上复杂度。
    pub fn to_request(
        req: &ChatRequest,
        model: &str,
        max_tokens: u64,
        server_tools: &[Value],
    ) -> Value {
        to_request_at(req, model, max_tokens, server_tools, None)
    }

    pub(crate) fn to_request_at(
        req: &ChatRequest,
        model: &str,
        max_tokens: u64,
        server_tools: &[Value],
        target: Option<&ReplayOrigin>,
    ) -> Value {
        let mut system_parts = Vec::new();
        let mut messages = Vec::new();
        for m in &req.messages {
            let target = target.filter(|_| m.role == Role::Assistant);
            let confirmed = citations::confirmed_server_blocks(m, target);
            let blocks: Vec<Value> = m
                .content
                .iter()
                .enumerate()
                .filter_map(|(index,b)| match b {
                    ContentBlock::Text { text, citations } => {
                        citations::outbound_text(text,citations.as_deref(),target)
                    }
                    ContentBlock::ComputerImage { data, .. } if data.is_empty() => Some(serde_json::json!({"type":"text","text":"[Historical selected screenshot omitted; request a fresh observation if needed.]"})),
                    ContentBlock::Image { media_type, data } | ContentBlock::ComputerImage { media_type, data, .. } => Some(serde_json::json!({
                        "type":"image",
                        "source":{"type":"base64","media_type":media_type,"data":data}
                    })),
                    ContentBlock::ToolUse { id, name, input } => Some(
                        serde_json::json!({"type":"tool_use","id":id,"name":wire_tool_name(name),"input":input}),
                    ),
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                        images,
                    ..} => {
                        // Anthropic tool_result.content 原生收 image 块——
                        // 图留在结果体内（与 OpenAI 补 user 消息的降级不同轴，
                        // ADR 0058-2）。
                        let mut parts = vec![serde_json::json!({"type":"text","text":content})];
                        for im in images {
                            parts.push(serde_json::json!({
                                "type":"image",
                                "source":{"type":"base64","media_type":im.media_type,"data":im.data}
                            }));
                        }
                        Some(serde_json::json!({
                            "type":"tool_result","tool_use_id":tool_use_id,
                            "content":parts,
                            "is_error":is_error,
                        }))
                    }
                    // 票 04：server 工具块原样回显——Anthropic 要求它们
                    // 以原块类型留在历史里，否则下一轮 400。
                    ContentBlock::Opaque { raw, .. } => confirmed.contains(&index).then(|| raw.clone()),
                    // hands-free 票 06：思考不回灌（无 signature，见 ContentBlock::Thinking）。
                    ContentBlock::Thinking { .. } => None,
                })
                .collect();
            match m.role {
                Role::System => {
                    for b in &m.content {
                        if let ContentBlock::Text { text, .. } = b {
                            system_parts.push(text.clone());
                        }
                    }
                }
                // Cross-protocol history can leave only unsigned/native OpenAI
                // thinking. Do not emit an invalid empty Anthropic assistant turn.
                Role::Assistant if blocks.is_empty() => {}
                // Anthropic 无 tool 角色：tool_result 块走 user 消息。
                Role::Tool => messages.push(serde_json::json!({"role":"user","content":blocks})),
                _ => messages.push(serde_json::json!({
                    "role": serde_json::to_value(&m.role).unwrap(), "content": blocks
                })),
            }
        }
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": wire_tool_name(&t.name), "description": t.description,
                    "input_schema": t.input_schema,
                })
            })
            // 票 04：server tools 原样并入（已是供应商形状，不走 ToolDef 映射）
            .chain(server_tools.iter().cloned())
            .collect();
        let mut body = serde_json::json!({
            "model": model, "max_tokens": max_tokens, "messages": messages,
        });
        if !system_parts.is_empty() {
            body["system"] = serde_json::json!(system_parts.join("\n\n"));
        }
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
        }
        body
    }

    pub fn from_response(v: &Value) -> Result<ChatResponse, ProviderError> {
        let mut usage =
            Usage::from_value(&v["usage"], "input_tokens", "output_tokens").with_model(v);
        let mut content = Vec::new();
        if let Some(blocks) = v["content"].as_array() {
            for (index, b) in blocks.iter().enumerate() {
                match b["type"].as_str() {
                    Some("text") => content.push(NativeCitations::text(
                        b["text"].as_str().unwrap_or_default().to_string(),
                        index as u32,
                        NativeCitations::entries(&b["citations"]),
                    )),
                    // 明文 thinking 才收。redacted_thinking 是密文，不解码、不编一段可见推理。
                    Some("thinking") => {
                        if let Some(t) = b["thinking"].as_str().filter(|s| !s.is_empty()) {
                            content.push(ContentBlock::Thinking {
                                text: t.to_string(),
                                replay_as_reasoning_content: false,
                            });
                        }
                    }
                    Some("tool_use") if v["stop_reason"].as_str() != Some("max_tokens") => content
                        .push(ContentBlock::ToolUse {
                            id: b["id"].as_str().unwrap_or_default().to_string(),
                            name: b["name"].as_str().unwrap_or_default().to_string(),
                            input: b["input"].clone(),
                        }),
                    // 票 04：服务端工具块透传保史——server_tool_use /
                    // web_search_tool_result 由供应商执行完毕才回传，
                    // 本地无对应工具；不折成 ToolUse 防止二次执行。
                    Some("server_tool_use") | Some("web_search_tool_result") => {
                        // Reliability 13: keep billing uncertainty even if the
                        // consumer cancels after this complete response arrives.
                        usage.unpriced = true;
                        content.push(ContentBlock::Opaque {
                            origin: None,
                            raw: b.clone(),
                        })
                    }
                    _ => {}
                }
            }
        }
        let stop = match v["stop_reason"].as_str() {
            Some("tool_use") => StopReason::ToolUse,
            Some("max_tokens") => StopReason::MaxTokens,
            _ => StopReason::EndTurn,
        };
        Ok(ChatResponse {
            content,
            stop,
            usage,
        })
    }

    /// content_block 生命周期中的一块：text 累积文本；tool_use 的
    /// partial_json 片段持续拼接，stop 时才解析成 Value。
    enum ABlock {
        Text {
            text: String,
            entries: Vec<Value>,
        },
        Unknown,
        Thinking(String),
        ToolUse {
            id: String,
            name: String,
            args: String,
        },
        /// 票 04：服务端工具块（server_tool_use 的 query 经 input_json_delta
        /// 累积；web_search_tool_result 整块随 start 事件到齐）。
        ServerTool {
            raw: Value,
            args: String,
        },
    }

    /// Anthropic SSE 折叠器（票 02）：content_block_start/delta/stop
    /// 三段式生命周期；input_json_delta 的 partial_json 片段拼接是
    /// 本协议真实复杂度（aisuite convert_stream_event 的 state dict 同款）。
    /// 事件名优先取 SSE `event:` 行，缺省回落 data 里的 type 字段。
    #[derive(Default)]
    pub struct SseFold {
        blocks: std::collections::BTreeMap<u32, ABlock>,
        closed: std::collections::BTreeSet<u32>,
        unattached: Vec<Value>,
        complete: bool,
        stop: Option<String>,
        pub(super) usage: Usage,
    }

    impl SseFold {
        /// 喂一块（event, data）；true = message_stop 流终。
        /// sink 叫停 → Err(Interrupted)；`event: error` → Transport。
        pub fn event(
            &mut self,
            event: &str,
            data: &str,
            sink: &mut StreamSink<'_>,
        ) -> Result<bool, ProviderError> {
            if data.is_empty() {
                return Ok(false);
            }
            let v: Value = serde_json::from_str(data)
                .map_err(|e| ProviderError::Transport(format!("sse json: {e}")))?;
            let kind = if event.is_empty() {
                v["type"].as_str().unwrap_or("")
            } else {
                event
            };
            let index = v["index"].as_u64().and_then(|n| u32::try_from(n).ok());
            match kind {
                "message_start" => {
                    self.usage.observe_model(&v["message"]);
                    self.usage
                        .observe(&v["message"]["usage"], "input_tokens", "output_tokens");
                }
                "content_block_start" => {
                    let b = &v["content_block"];
                    // Reliability 13: a later abort can discard content blocks,
                    // but cannot erase evidence of unpriced native service use.
                    self.usage.unpriced |= matches!(
                        b["type"].as_str(),
                        Some("server_tool_use" | "web_search_tool_result")
                    );
                    let idx = index.ok_or_else(|| {
                        ProviderError::Transport("content block start without a valid index".into())
                    })?;
                    if self.closed.contains(&idx) {
                        return Ok(false);
                    }
                    // R04: two starts for one open index make subsequent deltas ambiguous.
                    if self.blocks.contains_key(&idx) {
                        return Err(ProviderError::Transport(
                            "duplicate open content block".into(),
                        ));
                    }
                    self.blocks.insert(
                        idx,
                        match b["type"].as_str() {
                            Some("thinking") => {
                                let initial = b["thinking"].as_str().unwrap_or("").to_string();
                                if !initial.is_empty()
                                    && !sink(&StreamDelta::Thinking(initial.clone()))
                                {
                                    return Err(ProviderError::Interrupted);
                                }
                                ABlock::Thinking(initial)
                            }
                            Some("tool_use") => ABlock::ToolUse {
                                id: b["id"].as_str().unwrap_or_default().into(),
                                name: b["name"].as_str().unwrap_or_default().into(),
                                args: String::new(),
                            },
                            // 票 04：server 工具块整块保史（input 后续 delta 回填）
                            Some("server_tool_use") | Some("web_search_tool_result") => {
                                ABlock::ServerTool {
                                    raw: b.clone(),
                                    args: String::new(),
                                }
                            }
                            Some("text") => {
                                let text = b["text"].as_str().unwrap_or_default().to_owned();
                                if !text.is_empty() && !sink(&StreamDelta::Text(text.clone())) {
                                    return Err(ProviderError::Interrupted);
                                }
                                ABlock::Text {
                                    text,
                                    entries: NativeCitations::entries(&b["citations"]),
                                }
                            }
                            _ => ABlock::Unknown,
                        },
                    );
                }
                "content_block_delta" => {
                    let d = &v["delta"];
                    // Never guess a recipient for an orphan citation. Preserve its
                    // evidence separately; a body delta needs a real open block.
                    if index.is_none_or(|i| !self.blocks.contains_key(&i)) {
                        if d["type"] == "citations_delta" {
                            self.unattached.push(d["citation"].clone());
                            return Ok(false);
                        }
                        return Err(ProviderError::Transport(
                            "content delta without an open block".into(),
                        ));
                    }
                    let idx = index.expect("validated above");
                    if self.closed.contains(&idx) {
                        return Ok(false);
                    }
                    match (self.blocks.get_mut(&idx), d["type"].as_str()) {
                        (Some(ABlock::Text { entries, .. }), Some("citations_delta")) => {
                            entries.push(d["citation"].clone());
                        }
                        (Some(ABlock::Text { text: t, .. }), Some("text_delta")) => {
                            if let Some(s) = d["text"].as_str() {
                                if !s.is_empty() {
                                    t.push_str(s);
                                    if !sink(&StreamDelta::Text(s.to_string())) {
                                        return Err(ProviderError::Interrupted);
                                    }
                                }
                            }
                        }
                        // signature_delta 不是推理正文，落到下面的 _ 跳过。
                        (Some(ABlock::Thinking(t)), Some("thinking_delta")) => {
                            if let Some(s) = d["thinking"].as_str() {
                                if !s.is_empty() {
                                    t.push_str(s);
                                    if !sink(&StreamDelta::Thinking(s.to_string())) {
                                        return Err(ProviderError::Interrupted);
                                    }
                                }
                            }
                        }
                        (Some(ABlock::ToolUse { args, .. }), Some("input_json_delta"))
                        | (Some(ABlock::ServerTool { args, .. }), Some("input_json_delta")) => {
                            if let Some(p) = d["partial_json"].as_str() {
                                args.push_str(p);
                            }
                        }
                        (_, Some("citations_delta")) => self.unattached.push(d["citation"].clone()),
                        _ => {}
                    }
                }
                "message_delta" => {
                    if let Some(s) = v["delta"]["stop_reason"].as_str() {
                        self.stop = Some(s.into());
                    }
                    self.usage
                        .observe(&v["usage"], "input_tokens", "output_tokens");
                }
                "content_block_stop" => {
                    if let Some(i) = index {
                        self.closed.insert(i);
                    }
                }
                "message_stop" => {
                    self.complete = true;
                    return Ok(true);
                }
                // Anthropic 流内 error 事件（如 overloaded_error）：完整性优先直传
                "error" => {
                    return Err(ProviderError::Transport(format!(
                        "sse error event: {}",
                        v["error"]["message"].as_str().unwrap_or("unknown")
                    )))
                }
                // Heartbeats and unrecognized events carry no content.
                _ => {}
            }
            Ok(false)
        }

        /// 流终折叠：tool_use 的 args 缓冲 parse 成 input（空={}，坏 JSON=Transport）。
        pub fn finish(self) -> Result<ChatResponse, ProviderError> {
            self.finish_at(None)
        }

        pub(super) fn finish_at(
            mut self,
            target: Option<ReplayOrigin>,
        ) -> Result<ChatResponse, ProviderError> {
            let mut content = Vec::new();
            for (index, b) in self.blocks {
                match b {
                    ABlock::Text { text, entries } => {
                        // R04: EOF or a missing block stop is not a confirmed citation.
                        let entries = if self.complete && self.closed.contains(&index) {
                            entries
                        } else {
                            if self.complete {
                                self.unattached.extend(entries);
                            }
                            vec![]
                        };
                        let mut block = NativeCitations::text(text, index, entries);
                        if let ContentBlock::Text {
                            citations: Some(c), ..
                        } = &mut block
                        {
                            c.origin.clone_from(&target);
                        }
                        content.push(block);
                    }
                    ABlock::Thinking(t) if !t.is_empty() => content.push(ContentBlock::Thinking {
                        text: t,
                        replay_as_reasoning_content: false,
                    }),
                    // 同 OpenAI：参数被上限截断时不能误报 Transport 原样重试。
                    ABlock::ToolUse { id, name, args }
                        if self.stop.as_deref() != Some("max_tokens") =>
                    {
                        let input: Value =
                            serde_json::from_str(if args.is_empty() { "{}" } else { &args })
                                .map_err(|e| {
                                    ProviderError::Transport(format!("tool input json: {e}"))
                                })?;
                        content.push(ContentBlock::ToolUse { id, name, input });
                    }
                    // 票 04：server 工具块——delta 累积的 input 回填 raw 再透传
                    ABlock::ServerTool { mut raw, args } => {
                        let mut confirmed = self.complete && self.closed.contains(&index);
                        if !args.is_empty() {
                            if let Ok(input) = serde_json::from_str::<Value>(&args) {
                                raw["input"] = input;
                            } else {
                                confirmed = false;
                            }
                        }
                        // Keep an incomplete block as private evidence, never as native replay input.
                        let origin = if confirmed { target.clone() } else { None };
                        content.push(ContentBlock::Opaque { origin, raw });
                    }
                    _ => {}
                }
            }
            if self.complete && !self.unattached.is_empty() {
                content.push(NativeCitations::unattached(self.unattached));
            }
            let stop = match self.stop.as_deref() {
                Some("tool_use") => StopReason::ToolUse,
                Some("max_tokens") => StopReason::MaxTokens,
                _ => StopReason::EndTurn,
            };
            Ok(ChatResponse {
                content,
                stop,
                usage: self.usage,
            })
        }
    }
}

/// 供应商类型：决定请求路径、鉴权头与消息形状。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum ProviderKind {
    /// Anthropic /v1/messages（x-api-key + anthropic-version）。
    Anthropic,
    /// OpenAI 兼容 /chat/completions（Bearer）——OpenAI/DeepSeek/Moonshot/OpenRouter 等。
    OpenAi,
    /// TypeSafe System One（Bearer，`POST /v1/systemone`）。只做封闭选择，不能当聊天模型。
    /// 项目经理的决策槽用它；没配则同一次选择仍走主对话模型。
    Jev,
}

/// 真实 HTTP 供应商：同步 ureq 叶子调用，key 在每次调用时从 creds 现取。
#[derive(Clone)]
pub struct HttpProvider {
    provider_id: Option<String>,
    kind: ProviderKind,
    base_url: String,
    model: String,
    key_name: String,
    creds: Arc<dyn crate::credentials::CredentialStore>,
    agent: ureq::Agent,
    meta: ModelMeta,
}

impl HttpProvider {
    // This entry only serves ordinary HTTP. The protected adapter has no
    // capability to call it or to pass a local receiver permit to the network.
    fn post_stream_body(
        post: ureq::RequestBuilder<ureq::typestate::WithBody>,
        body: &Value,
        req: &ChatRequest,
    ) -> Result<ureq::http::Response<ureq::Body>, ProviderError> {
        let resp = post
            .send_json(body)
            .map_err(Self::map_err)
            .and_then(Self::check_response)?;
        crate::request_timing::http_accepted(&resp, body, req);
        Ok(resp)
    }

    fn stream_at(
        &self,
        req: &ChatRequest,
        sink: &mut StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        let server_tools = self.validate_request_route(req)?;
        let key = self.api_key()?;
        match self.kind {
            ProviderKind::Anthropic => {
                let url = crate::provider_url::request_url(&self.kind, &self.base_url);
                // 票 02：max_tokens 收编进模型元数据，8192 只是缺省旧值。
                let mut body = anthropic_shape::to_request_at(
                    req,
                    &self.model,
                    self.output_token_limit().unwrap_or(8_192),
                    &server_tools,
                    self.route_identity().as_ref(),
                );
                body["stream"] = serde_json::json!(true);
                let post = self.agent.post(&url);
                crate::request_timing::dispatched(
                    crate::request_timing::TimingSource::Transport,
                    true,
                );
                let post = crate::provider_loopback::header(post, "x-api-key", key.as_deref())
                    .header("anthropic-version", "2023-06-01");
                let mut resp = Self::post_stream_body(post, &body, req)?;
                if !Self::is_sse(&resp) {
                    crate::request_timing::non_streaming();
                    let v: Value = resp.body_mut().read_json().map_err(Self::map_err)?;
                    return emit_fallback(
                        self.bind_anthropic(req, anthropic_shape::from_response(&v)?),
                        sink,
                    );
                }
                let mut blocks =
                    SseBlocks::new(std::io::BufReader::new(resp.body_mut().as_reader()));
                let mut fold = anthropic_shape::SseFold::default();
                while let Some((ev, data)) =
                    blocks.next_block().map_err(|e| e.with_usage(&fold.usage))?
                {
                    if fold
                        .event(&ev, &data, sink)
                        .map_err(|e| e.with_usage(&fold.usage))?
                    {
                        break;
                    }
                }
                let usage = fold.usage.clone();
                fold.finish_at(self.route_identity())
                    .map(|r| restore_tool_names(req, r))
                    .map_err(|e| e.with_usage(&usage))
            }
            ProviderKind::OpenAi => {
                let url = crate::provider_url::request_url(&self.kind, &self.base_url);
                let mut body = openai_shape::to_request(req);
                body["model"] = serde_json::json!(self.model);
                // Reliability 13: streaming uses the same enforced bound as complete().
                self.apply_openai_output_limit(&mut body);
                body["stream"] = serde_json::json!(true);
                // 末块带 usage（OpenAI 系端点通用支持；不识别的端点忽略字段）
                body["stream_options"] = serde_json::json!({"include_usage": true});
                let bearer = key.as_deref().map(|k| format!("Bearer {k}"));
                let post = self.agent.post(&url);
                crate::request_timing::dispatched(
                    crate::request_timing::TimingSource::Transport,
                    true,
                );
                let post =
                    crate::provider_loopback::header(post, "Authorization", bearer.as_deref());
                let mut resp = Self::post_stream_body(post, &body, req)?;
                if !Self::is_sse(&resp) {
                    crate::request_timing::non_streaming();
                    let v: Value = resp.body_mut().read_json().map_err(Self::map_err)?;
                    return emit_fallback(
                        restore_tool_names(req, openai_shape::from_response(&v)?),
                        sink,
                    );
                }
                let mut blocks =
                    SseBlocks::new(std::io::BufReader::new(resp.body_mut().as_reader()));
                let mut fold = openai_shape::SseFold::default();
                while let Some((ev, data)) =
                    blocks.next_block().map_err(|e| e.with_usage(&fold.usage))?
                {
                    let _ = ev; // OpenAI 无 event 行，只有 data
                    if fold
                        .data(&data, sink)
                        .map_err(|e| e.with_usage(&fold.usage))?
                    {
                        break;
                    }
                }
                let usage = fold.usage.clone();
                fold.finish()
                    .map(|r| restore_tool_names(req, r))
                    .map_err(|e| e.with_usage(&usage))
            }
            ProviderKind::Jev => Err(ProviderError::Unsupported(
                "Jev only answers closed choices, not chat".into(),
            )),
        }
    }

    fn bind_anthropic(&self, req: &ChatRequest, mut reply: ChatResponse) -> ChatResponse {
        let target = self.route_identity();
        for block in &mut reply.content {
            match block {
                ContentBlock::Text {
                    citations: Some(c), ..
                } => c.origin.clone_from(&target),
                ContentBlock::Opaque { origin, .. } => origin.clone_from(&target),
                _ => {}
            }
        }
        restore_tool_names(req, reply)
    }

    pub fn new(
        kind: ProviderKind,
        base_url: String,
        model: String,
        key_name: String,
        creds: Arc<dyn crate::credentials::CredentialStore>,
        meta: ModelMeta,
    ) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .save_redirect_history(true)
            .timeout_global(Some(std::time::Duration::from_secs(180)))
            .build()
            .into();
        let provider_id = key_name.strip_prefix("provider/").map(str::to_string);
        Self {
            provider_id,
            kind,
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            key_name,
            creds,
            agent,
            meta,
        }
    }

    pub fn with_provider_id(mut self, id: String) -> Self {
        self.provider_id = Some(id);
        self
    }

    /// R01 / ADR 0095：传输层复核冻结 `search_route` 与当前物理供应商身份一致，
    /// 并仅在 `Native` 且匹配时返回服务端工具定义；规划/判定/Local/Unavailable 一律不注入。
    fn validate_request_route(&self, req: &ChatRequest) -> Result<Vec<Value>, ProviderError> {
        let Some(route) = req.search_route.as_deref() else {
            return Ok(vec![]);
        };
        let self_id = crate::search_route::ProviderRouteIdentity::from_http(
            self.provider_id.clone(),
            self.kind.clone(),
            &self.base_url,
            &self.model,
        );
        if !route.matches_provider_identity(&self_id) {
            return Err(ProviderError::Refused(
                "stale search route binding: provider/model/endpoint changed; prepare a fresh request"
                    .into(),
            ));
        }
        match route {
            crate::search_route::SearchRoute::Native(binding) => {
                if self.kind != ProviderKind::Anthropic
                    || binding.tool_version
                        != crate::search_route::ANTHROPIC_WEB_SEARCH_TOOL_VERSION
                {
                    return Err(ProviderError::Refused(
                        "stale search route binding: native web search contract unsupported by transport"
                            .into(),
                    ));
                }
                Ok(vec![serde_json::json!({
                    "type": binding.tool_version,
                    "name": "web_search",
                    "max_uses": crate::search_route::ANTHROPIC_WEB_SEARCH_MAX_USES,
                })])
            }
            crate::search_route::SearchRoute::Local(_)
            | crate::search_route::SearchRoute::Unavailable(_) => Ok(vec![]),
        }
    }

    fn with_timeout(&self, timeout: std::time::Duration) -> Self {
        let mut bounded = self.clone();
        bounded.agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .save_redirect_history(true)
            .timeout_global(Some(timeout.min(std::time::Duration::from_secs(180))))
            .build()
            .into();
        bounded
    }

    fn apply_openai_output_limit(&self, body: &mut Value) {
        // Reliability 13 / OpenAI Chat Completions contract: max_tokens is
        // incompatible with reasoning models; max_completion_tokens also
        // includes reasoning tokens. Keep max_tokens for legacy-compatible
        // third-party endpoints instead of silently dropping the bound.
        let family = self.model.split('-').next().unwrap_or_default();
        let reasoning = matches!(family, "o1" | "o3" | "o4")
            || self
                .model
                .strip_prefix("gpt-")
                .and_then(|s| s.split(['-', '.']).next())
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|major| major >= 5);
        let key = if reasoning {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        if let Some(max) = self.output_token_limit() {
            body[key] = serde_json::json!(max);
        }
    }

    fn map_err(e: ureq::Error) -> ProviderError {
        match e {
            // D11: retain the actual status alongside the existing retry class.
            ureq::Error::StatusCode(c) => {
                // test3 05/06 review: 402 is the supplier's payment/quota
                // signal, not this workbench's local admission budget.
                let cause = if c == 402 {
                    ProviderError::QuotaUnavailable
                } else if (400..500).contains(&c) && c != 429 {
                    ProviderError::Refused(format!("HTTP {c}"))
                } else {
                    ProviderError::Transport(format!("HTTP {c}"))
                };
                ProviderError::HttpStatus(Box::new(cause), c, None)
            }
            other => ProviderError::Transport(other.to_string()),
        }
    }

    fn check_response(
        mut response: ureq::http::Response<ureq::Body>,
    ) -> Result<ureq::http::Response<ureq::Body>, ProviderError> {
        let status = response.status().as_u16();
        if !(400..600).contains(&status) {
            return Ok(response);
        }
        // MR-02: inspect only bounded, structured supplier error codes. Prose
        // and response bodies may contain secrets and never enter the ledger.
        let body = response
            .body_mut()
            .with_config()
            .limit(16_384)
            .read_json::<Value>()
            .unwrap_or(Value::Null);
        Err(supplier_failure(status, &body))
    }

    /// 本次请求的钥匙；`None` = 本机回环端点免钥匙（票 25，不带鉴权头）。
    /// 非回环且无钥匙仍是 MissingCredential（fail-closed，不发请求）。
    fn api_key(&self) -> Result<Option<String>, ProviderError> {
        let key = match self.creds.get(&self.key_name) {
            Ok(k) => k,
            Err(crate::credentials::CredError::Missing(_)) => None,
            Err(other) => return Err(ProviderError::CredentialStore(other.to_string())),
        };
        match crate::provider_loopback::decide(key, &self.base_url) {
            crate::provider_loopback::Auth::Key(k) => Ok(Some(k)),
            crate::provider_loopback::Auth::Keyless => Ok(None),
            crate::provider_loopback::Auth::Missing => {
                Err(ProviderError::MissingCredential(self.key_name.clone()))
            }
        }
    }

    /// 响应是否 SSE 流（回退判据：不流式的兼容端点直接回 JSON 全量）。
    fn is_sse(resp: &ureq::http::Response<ureq::Body>) -> bool {
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|t| t.contains("text/event-stream"))
            .unwrap_or(false)
    }
}

fn supplier_failure(status: u16, body: &Value) -> ProviderError {
    let quota = status == 402
        || ["code", "type"].iter().any(|field| {
            matches!(
                body["error"][field].as_str(),
                Some(
                    "insufficient_quota"
                        | "quota_exceeded"
                        | "credit_balance_too_low"
                        | "insufficient_balance"
                        | "billing_hard_limit_reached"
                )
            )
        });
    // MR-02: guessing quota from arbitrary prose could stop a recoverable
    // request; treating a confirmed quota code as rate limiting wastes budget.
    let cause = if quota {
        ProviderError::QuotaUnavailable
    } else if status == 429 || (500..600).contains(&status) {
        ProviderError::Transport(format!("HTTP {status}"))
    } else {
        ProviderError::Refused(format!("HTTP {status}"))
    };
    ProviderError::HttpStatus(Box::new(cause), status, None)
}

/// 非流式端点回退（票 02）：整段文本一发——delta 通道语义不变，
/// 只少「逐字」节奏（spec：不回退是错的，兼容端点不支持流式）。
fn emit_fallback(
    resp: ChatResponse,
    sink: &mut StreamSink<'_>,
) -> Result<ChatResponse, ProviderError> {
    crate::request_timing::non_streaming();
    if !emit_content_deltas(&resp.content, usize::MAX, sink) {
        return Err(ProviderError::Interrupted.with_usage(&resp.usage));
    }
    Ok(resp)
}

impl ModelProvider for HttpProvider {
    fn measures_transport(&self) -> bool {
        true
    }
    fn complete_with_timeout(
        &self,
        req: &ChatRequest,
        timeout: std::time::Duration,
    ) -> Result<ChatResponse, ProviderError> {
        if timeout.is_zero() {
            return Err(ProviderError::Deadline);
        }
        self.with_timeout(timeout).complete(req)
    }

    fn decide_with_timeout(
        &self,
        state: &str,
        options: &[(&str, &str)],
        timeout: std::time::Duration,
    ) -> Result<ChatResponse, ProviderError> {
        if timeout.is_zero() {
            return Err(ProviderError::Deadline);
        }
        self.with_timeout(timeout).decide(state, options)
    }

    fn output_token_limit(&self) -> Option<u64> {
        (self.kind != ProviderKind::Jev).then_some(self.meta.max_output.unwrap_or(8_192).max(1))
    }
    fn billing_model(&self) -> Option<&str> {
        Some(&self.model)
    }
    fn model_meta(&self) -> ModelMeta {
        self.meta.clone()
    }

    fn route_identity(&self) -> Option<crate::search_route::ProviderRouteIdentity> {
        Some(crate::search_route::ProviderRouteIdentity::from_http(
            self.provider_id.clone(),
            self.kind.clone(),
            &self.base_url,
            &self.model,
        ))
    }

    /// R01 / ADR 0095：统一委托 `search_route` 判定原生服务端搜索，不再盲读 `caps_for_slot("web")`。
    fn server_tools(&self, model_slot: &str) -> Vec<Value> {
        crate::search_route::native_server_tools_for_provider(
            self.route_identity().as_ref(),
            model_slot,
        )
    }

    fn server_tools_for_request(&self, req: &ChatRequest) -> Vec<Value> {
        self.validate_request_route(req).unwrap_or_default()
    }

    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        let server_tools = self.validate_request_route(req)?;
        let key = self.api_key()?;
        match self.kind {
            ProviderKind::Anthropic => {
                let url = crate::provider_url::request_url(&self.kind, &self.base_url);
                // 票 02：max_tokens 收编进模型元数据，8192 只是缺省旧值。
                let body = anthropic_shape::to_request_at(
                    req,
                    &self.model,
                    self.output_token_limit().unwrap_or(8_192),
                    &server_tools,
                    self.route_identity().as_ref(),
                );
                let post = self.agent.post(&url);
                crate::request_timing::dispatched(
                    crate::request_timing::TimingSource::Transport,
                    false,
                );
                let mut resp = crate::provider_loopback::header(post, "x-api-key", key.as_deref())
                    .header("anthropic-version", "2023-06-01")
                    .send_json(&body)
                    .map_err(Self::map_err)
                    .and_then(Self::check_response)?;
                crate::request_timing::http_accepted(&resp, &body, req);
                let v: Value = resp.body_mut().read_json().map_err(Self::map_err)?;
                anthropic_shape::from_response(&v).map(|r| self.bind_anthropic(req, r))
            }
            ProviderKind::OpenAi => {
                let url = crate::provider_url::request_url(&self.kind, &self.base_url);
                let mut body = openai_shape::to_request(req);
                body["model"] = serde_json::json!(self.model);
                // Reliability 13: the same advertised bound must be sent to
                // the provider; relying on its default makes reservations false.
                self.apply_openai_output_limit(&mut body);
                let bearer = key.as_deref().map(|k| format!("Bearer {k}"));
                let post = self.agent.post(&url);
                crate::request_timing::dispatched(
                    crate::request_timing::TimingSource::Transport,
                    false,
                );
                let mut resp =
                    crate::provider_loopback::header(post, "Authorization", bearer.as_deref())
                        .send_json(&body)
                        .map_err(Self::map_err)
                        .and_then(Self::check_response)?;
                crate::request_timing::http_accepted(&resp, &body, req);
                let v: Value = resp.body_mut().read_json().map_err(Self::map_err)?;
                openai_shape::from_response(&v).map(|r| restore_tool_names(req, r))
            }
            ProviderKind::Jev => Err(ProviderError::Unsupported(
                "Jev only answers closed choices, not chat".into(),
            )),
        }
    }

    /// 真流式（票 02）：请求带 stream:true；响应是 event-stream 走
    /// SSE 折叠器逐块发 delta，否则回退整段单 delta（兼容端点不流式）。
    fn stream(
        &self,
        req: &ChatRequest,
        sink: &mut StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        self.stream_at(req, sink)
    }

    fn uses_decision_api(&self) -> bool {
        self.kind == ProviderKind::Jev
    }

    fn decide(&self, state: &str, options: &[(&str, &str)]) -> Result<ChatResponse, ProviderError> {
        if self.kind != ProviderKind::Jev {
            return Err(ProviderError::Unsupported(
                "decision API is only for Jev".into(),
            ));
        }
        let key = self.api_key()?;
        jev_choice(
            &self.agent,
            &self.base_url,
            &self.model,
            key.as_deref(),
            state,
            options,
        )
    }
}

/// `https://api.typesafe.ai` 与已经带 `/v1` 的基址都落到 `/v1/systemone`。
pub fn systemone_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if b.ends_with("/v1/systemone") {
        b.to_string()
    } else if b.ends_with("/v1") {
        format!("{b}/systemone")
    } else {
        format!("{b}/v1/systemone")
    }
}

/// TypeSafe System One 的一道选择题。选项键必须原样回到 `choice`，
/// 调用方再用花名册逐字比对。不走聊天形状。
fn jev_choice(
    agent: &ureq::Agent,
    base: &str,
    model: &str,
    key: Option<&str>,
    state: &str,
    options: &[(&str, &str)],
) -> Result<ChatResponse, ProviderError> {
    let mut criteria = serde_json::Map::new();
    for (name, note) in options {
        criteria.insert((*name).to_string(), Value::String((*note).to_string()));
    }
    // 执行判定和派活共用选择题接口。选项里出现「执行」就是判定，不能沿用派活说明。
    let judgment = options.iter().any(|(name, _)| *name == "执行");
    let instructions = if judgment {
        "这是执行判定。证据和提案已经落盘。只选执行、驳回或交给负责人。不要改写提案，不要重算分数。拿不准就交给负责人。"
    } else {
        "下一手派给谁。可以派给当前阶段激活名单以外的人。没有人该接就选「先不派活」。只选一个。"
    };
    let body = serde_json::json!({
        "state": state,
        "model": model,
        "questions": {
            "route": {
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria,
            }
        }
    });
    let url = systemone_url(base);
    let bearer = key.map(|k| format!("Bearer {k}"));
    crate::request_timing::dispatched(crate::request_timing::TimingSource::Transport, false);
    let mut resp =
        crate::provider_loopback::header(agent.post(&url), "Authorization", bearer.as_deref())
            .send_json(&body)
            .map_err(HttpProvider::map_err)
            .and_then(HttpProvider::check_response)?;
    let v: Value = resp.body_mut().read_json().map_err(HttpProvider::map_err)?;
    let choice = v["answers"]["route"]["choice"]
        .as_str()
        .ok_or_else(|| ProviderError::Transport("jev response missing choice".into()))?
        .to_string();
    let usage = Usage::from_value(&v["usage"], "input_tokens", "output_tokens").with_model(&v);
    Ok(ChatResponse {
        content: vec![ContentBlock::Text {
            citations: None,
            text: choice,
        }],
        stop: StopReason::EndTurn,
        usage,
    })
}

#[cfg(test)]
mod tests {

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(32))]
        #[test]
        fn supplier_quota_is_never_retried(status in 400u16..600, secret in ".{0,30}") {
            let error = supplier_failure(status, &serde_json::json!({"error": {
                "code":"insufficient_quota", "message":secret
            }}));
            proptest::prop_assert!(!error.retryable());
            proptest::prop_assert!(matches!(error.cause(), ProviderError::QuotaUnavailable));
            proptest::prop_assert_eq!(error.http_status(), Some(status));
        }
    }

    #[test]
    fn supplier_429_distinguishes_quota_from_temporary_rate_limit() {
        for (body, retryable) in [
            (
                r#"{"error":{"code":"insufficient_quota","message":"do not persist"}}"#,
                false,
            ),
            (
                r#"{"error":{"code":"rate_limit_exceeded","message":"do not persist"}}"#,
                true,
            ),
        ] {
            let base = serve_once(429, "application/json", body);
            let p = http_provider(ProviderKind::OpenAi, &base);
            let error = p
                .complete(&ChatRequest {
                    model_slot: "default".into(),
                    messages: vec![],
                    tools: vec![],
                    search_route: None,
                })
                .unwrap_err();
            assert_eq!(error.http_status(), Some(429));
            assert_eq!(error.retryable(), retryable);
            assert!(!error.to_string().contains("do not persist"));
        }
    }
    use super::*;
    use crate::credentials::CredentialStore;
    use serde_json::json;

    fn text(s: &str) -> ChatResponse {
        ChatResponse {
            content: vec![ContentBlock::Text {
                citations: None,
                text: s.into(),
            }],
            stop: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }

    fn empty_req() -> ChatRequest {
        ChatRequest {
            model_slot: "claude-sonnet".into(),
            messages: vec![],
            tools: vec![],
            search_route: None,
        }
    }

    #[test]
    fn scripted_provider_replays_in_order_and_records_calls() {
        let p = ScriptedProvider::new(vec![text("第一"), text("第二")]);
        let req = empty_req();
        let r1 = p.complete(&req).unwrap();
        let r2 = p.complete(&req).unwrap();
        assert_eq!(
            r1.content[0],
            ContentBlock::Text {
                citations: None,
                text: "第一".into()
            }
        );
        assert_eq!(
            r2.content[0],
            ContentBlock::Text {
                citations: None,
                text: "第二".into()
            }
        );
        assert_eq!(p.recorded().len(), 2);
        assert_eq!(p.recorded()[0].model_slot, "claude-sonnet");
    }

    #[test]
    fn exhausted_script_errors() {
        let p = ScriptedProvider::new(vec![]);
        assert!(matches!(
            p.complete(&empty_req()),
            Err(ProviderError::ScriptExhausted)
        ));
    }

    /// 票 01：分块回放——delta 序拼回完整文本，最终响应与 complete 一致。
    #[test]
    fn scripted_stream_chunks_and_matches_complete() {
        let p = ScriptedProvider::chunked(vec![text("你好世界abcde")], 3);
        let mut deltas: Vec<String> = Vec::new();
        let resp = p
            .stream(&empty_req(), &mut |d| {
                let StreamDelta::Text(t) = d else {
                    panic!("unexpected thinking delta");
                };
                deltas.push(t.clone());
                true
            })
            .unwrap();
        // "你好世" / "界ab" / "cde" —— 3 字符一块（多字节不劈开）
        assert_eq!(deltas, vec!["你好世", "界ab", "cde"]);
        assert_eq!(deltas.concat(), "你好世界abcde");
        assert!(matches!(resp.content[0], ContentBlock::Text { .. }));
    }

    /// 票 01：默认实现 = complete + 单段全文 delta（HttpProvider 未覆写前走这条）。
    #[test]
    fn default_stream_emits_whole_text_once() {
        let p = ScriptedProvider::new(vec![text("一整段")]);
        let mut count = 0;
        let mut got = String::new();
        p.stream(&empty_req(), &mut |d| {
            count += 1;
            let StreamDelta::Text(t) = d else {
                panic!("unexpected thinking delta");
            };
            got.push_str(t);
            true
        })
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(got, "一整段");
    }

    #[test]
    fn openai_planning_request_omits_empty_tools() {
        // 2026-09-30 configured-model comparison: GLM rejects tools:[] before
        // any search; the same planning request with the field omitted succeeds.
        let request = empty_req();
        let wire = openai_shape::to_request(&request);
        assert!(wire.get("tools").is_none());
    }

    #[test]
    fn truncated_tool_json_reaches_continuation_without_executable_calls() {
        // 2026-10-01 原生活测：8192-token 截断被当成 Transport，导致相同请求重试。
        for truncated in [true, false] {
            let reason = if truncated { "length" } else { "tool_calls" };
            let response = json!({"choices":[{"finish_reason":reason,"message":{"content":"partial", "tool_calls":[{"id":"t1","function":{"name":"fs_write","arguments":"{\"content\":\"cut"}}]}}],"usage":{"completion_tokens":8192}});
            let mut fold = openai_shape::SseFold::default();
            fold.data(&json!({"choices":[{"finish_reason":reason,"delta":{"content":"partial", "tool_calls":[{"index":0,"id":"t1","function":{"name":"fs_write","arguments":"{\"content\":\"cut"}}]}}],"usage":{"completion_tokens":8192}}).to_string(), &mut |_| true).unwrap();
            let mut anthropic = anthropic_shape::SseFold::default();
            anthropic.event("content_block_start", &json!({"index":0,"content_block":{"type":"tool_use","id":"t1","name":"fs_write","input":{}}}).to_string(), &mut |_| true).unwrap();
            anthropic.event("content_block_delta", &json!({"index":0,"delta":{"type":"input_json_delta","partial_json":"{\"content\":\"cut"}}).to_string(), &mut |_| true).unwrap();
            anthropic.event("message_delta", &json!({"delta":{"stop_reason":if truncated {"max_tokens"} else {"tool_use"}},"usage":{"output_tokens":8192}}).to_string(), &mut |_| true).unwrap();
            for result in [
                openai_shape::from_response(&response),
                fold.finish(),
                anthropic.finish(),
            ] {
                if truncated {
                    let r = result.unwrap();
                    assert_eq!(r.stop, StopReason::MaxTokens);
                    assert_eq!(r.usage.completion_tokens, 8192);
                    assert!(!r
                        .content
                        .iter()
                        .any(|b| matches!(b, ContentBlock::ToolUse { .. })));
                } else {
                    assert!(result.is_err(), "未声明截断时不能吞掉损坏的参数");
                }
            }
        }
        let r = anthropic_shape::from_response(&json!({"stop_reason":"max_tokens","content":[{"type":"tool_use","id":"t1","name":"fs_write","input":{}}]})).unwrap();
        assert!(!r
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolUse { .. })));
    }

    #[test]
    fn mcp_names_are_valid_on_both_provider_wires() {
        // 2026-09-30 原生验收：DeepSeek 对内部 mcp:service:tool 名返回 HTTP400。
        let mut req = empty_req();
        req.tools.push(ToolDef {
            name: "mcp:node_repl:js".into(),
            description: "test".into(),
            input_schema: serde_json::json!({"type":"object","properties":{}}),
        });
        req.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: req.tools[0].name.clone(),
                input: serde_json::json!({}),
            }],
        });
        let openai = openai_shape::to_request(&req);
        let anthropic = anthropic_shape::to_request(&req, "test", 32, &[]);
        let alias = openai["tools"][0]["function"]["name"].as_str().unwrap();
        assert!(
            alias.len() <= 64
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        );
        assert_eq!(
            openai["messages"][0]["tool_calls"][0]["function"]["name"],
            alias
        );
        assert_eq!(anthropic["tools"][0]["name"], alias);
        assert_eq!(anthropic["messages"][0]["content"][0]["name"], alias);
    }

    #[test]
    fn openai_shape_roundtrips_tool_calls() {
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "t1".into(),
                    name: "fs_read".into(),
                    input: json!({"path": "a.md"}),
                }],
            }],
            tools: vec![ToolDef {
                name: "fs_read".into(),
                description: "read a file".into(),
                input_schema: json!({"type":"object"}),
            }],
            search_route: None,
        };
        // 输入不变断言（aisuite 教训：anthropic provider 曾 pop(0) 原地删
        // 调用方 system 消息——converter 吃 &ChatRequest，这条钉死契约）。
        let before = (
            serde_json::to_value(&req.messages).unwrap(),
            serde_json::to_value(&req.tools).unwrap(),
        );
        let out = openai_shape::to_request(&req);
        assert_eq!(
            out["messages"][0]["tool_calls"][0]["function"]["name"],
            "fs_read"
        );
        assert_eq!(out["tools"][0]["function"]["name"], "fs_read");
        assert_eq!(
            before,
            (
                serde_json::to_value(&req.messages).unwrap(),
                serde_json::to_value(&req.tools).unwrap()
            ),
            "converter 不得修改输入"
        );

        let resp = json!({
            "choices": [{"message": {"tool_calls": [{
                "id": "t1", "type": "function",
                "function": {"name": "fs_read", "arguments": "{\"path\":\"a.md\"}"}
            }]}, "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 4}
        });
        let r = openai_shape::from_response(&resp).unwrap();
        assert_eq!(r.stop, StopReason::ToolUse);
        assert_eq!(r.usage.prompt_tokens, 10);
        assert!(matches!(&r.content[0], ContentBlock::ToolUse { name, .. } if name == "fs_read"));
    }

    /// Anthropic 形状：system 抽顶、tool_result 归 user、stop_reason/usage 映射。
    #[test]
    fn anthropic_shape_maps_roles_and_tools() {
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![
                Message {
                    role: Role::System,
                    content: vec![ContentBlock::Text {
                        citations: None,
                        text: "sys".into(),
                    }],
                },
                Message {
                    role: Role::User,
                    content: vec![ContentBlock::Text {
                        citations: None,
                        text: "hi".into(),
                    }],
                },
                Message {
                    role: Role::Tool,
                    content: vec![ContentBlock::ToolResult {
                        load_action: None,
                        tool_use_id: "t1".into(),
                        content: "文件内容".into(),
                        is_error: false,
                        images: vec![],
                    }],
                },
            ],
            tools: vec![ToolDef {
                name: "fs_read".into(),
                description: "read".into(),
                input_schema: json!({"type":"object"}),
            }],
            search_route: None,
        };
        let before = (
            serde_json::to_value(&req.messages).unwrap(),
            serde_json::to_value(&req.tools).unwrap(),
        );
        let out = anthropic_shape::to_request(&req, "claude-test", 8192, &[]);
        assert_eq!(out["model"], "claude-test");
        assert_eq!(out["max_tokens"], 8192);
        assert_eq!(out["system"], "sys");
        assert_eq!(out["messages"].as_array().unwrap().len(), 2); // system 不进 messages
        assert_eq!(out["messages"][1]["role"], "user");
        assert_eq!(out["messages"][1]["content"][0]["type"], "tool_result");
        assert_eq!(out["tools"][0]["name"], "fs_read");
        assert_eq!(
            before,
            (
                serde_json::to_value(&req.messages).unwrap(),
                serde_json::to_value(&req.tools).unwrap()
            ),
            "converter 不得修改输入"
        );

        let resp = json!({
            "content": [
                {"type":"text","text":"看一下"},
                {"type":"tool_use","id":"t1","name":"fs_read","input":{"path":"a.md"}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 20, "output_tokens": 6}
        });
        let r = anthropic_shape::from_response(&resp).unwrap();
        assert_eq!(r.stop, StopReason::ToolUse);
        assert_eq!(r.usage.prompt_tokens, 20);
        assert!(matches!(&r.content[1], ContentBlock::ToolUse { name, .. } if name == "fs_read"));
    }

    /// HttpProvider：非回环 + 无 key → MissingCredential（不发请求）。
    /// 票 25：地址曾是 127.0.0.1——回环免钥匙之后它会真的发请求，换成远端地址。
    #[test]
    fn http_provider_missing_key_fails_closed() {
        let p = HttpProvider::new(
            ProviderKind::OpenAi,
            "http://remote.invalid:1".into(),
            "m".into(),
            "model/chat".into(),
            Arc::new(crate::credentials::MemoryStore::default()),
            ModelMeta::default(),
        );
        let err = p.complete(&empty_req()).unwrap_err();
        assert!(matches!(err, ProviderError::MissingCredential(_)));
    }

    /// 票 25：回环 + 无 key → 对话请求照发、不带 Authorization（本机 Ollama / LM Studio）。
    #[test]
    fn http_provider_loopback_without_key_sends_no_auth_header() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            // I07 validation (2026-12-03): a single TCP read sometimes contained
            // only headers. Closing with unread POST bytes interrupted the client
            // before it could check the response and the absence of credentials.
            let headers = read_test_post(&socket);
            let body = r#"{"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            headers
        });
        let p = HttpProvider::new(
            ProviderKind::OpenAi,
            format!("http://{address}/v1"),
            "llama3".into(),
            "provider/local".into(),
            Arc::new(crate::credentials::MemoryStore::default()),
            ModelMeta::default(),
        );
        let r = p.complete(&empty_req()).unwrap();
        let request = server.join().unwrap().to_ascii_lowercase();
        assert!(
            request.starts_with("post /v1/chat/completions"),
            "{request}"
        );
        assert!(!request.contains("authorization"), "{request}");
        assert!(matches!(&r.content[0], ContentBlock::Text { text, .. } if text == "hi"));
    }

    // ---------- 票 02：SSE ----------

    /// 预录 OpenAI SSE：文本 delta 序 + tool_calls 片段拼装 + usage 末块。
    #[test]
    fn openai_sse_folds_text_tools_usage() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"世界\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"fs_read\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"a.md\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":9}}\n\n",
            "data: [DONE]\n\n",
        );
        let mut fold = openai_shape::SseFold::default();
        let mut got: Vec<String> = Vec::new();
        let mut blocks = SseBlocks::new(std::io::BufReader::new(sse.as_bytes()));
        while let Some((_, data)) = blocks.next_block().unwrap() {
            if fold
                .data(&data, &mut |d| {
                    let StreamDelta::Text(t) = d else {
                        panic!("unexpected thinking delta");
                    };
                    got.push(t.clone());
                    true
                })
                .unwrap()
            {
                break;
            }
        }
        let resp = fold.finish().unwrap();
        assert_eq!(got, vec!["你好", "世界"]);
        assert_eq!(resp.stop, StopReason::ToolUse);
        assert_eq!(resp.usage.prompt_tokens, 11);
        match &resp.content[1] {
            ContentBlock::ToolUse { id, name, input } => {
                assert_eq!(id, "c1");
                assert_eq!(name, "fs_read");
                assert_eq!(input["path"], "a.md");
            }
            other => panic!("expected tool_use, got {other:?}"),
        }
    }

    /// 预录 Anthropic SSE：text_delta + input_json_delta 分片拼装 +
    /// stop_reason/usage 从 message_delta 来。
    #[test]
    fn anthropic_sse_folds_partial_json() {
        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":21}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"先读\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t9\",\"name\":\"fs_read\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"b.md\\\"}\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":14}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let mut fold = anthropic_shape::SseFold::default();
        let mut got: Vec<String> = Vec::new();
        let mut blocks = SseBlocks::new(std::io::BufReader::new(sse.as_bytes()));
        while let Some((ev, data)) = blocks.next_block().unwrap() {
            if fold
                .event(&ev, &data, &mut |d| {
                    let StreamDelta::Text(t) = d else {
                        panic!("unexpected thinking delta");
                    };
                    got.push(t.clone());
                    true
                })
                .unwrap()
            {
                break;
            }
        }
        let resp = fold.finish().unwrap();
        assert_eq!(got, vec!["先读"]);
        assert_eq!(resp.stop, StopReason::ToolUse);
        assert_eq!(
            (resp.usage.prompt_tokens, resp.usage.completion_tokens),
            (21, 14)
        );
        match &resp.content[1] {
            ContentBlock::ToolUse { id, name, input } => {
                assert_eq!((id.as_str(), name.as_str()), ("t9", "fs_read"));
                assert_eq!(input["path"], "b.md");
            }
            other => panic!("expected tool_use, got {other:?}"),
        }
    }

    /// hands-free 票 06：OpenAI 明文 reasoning_content 进思考增量；
    /// reasoning 为对象时不编一段文本。
    #[test]
    fn openai_sse_folds_reasoning_text_only() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"先想\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":{\"summary\":\"不要收\"}}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"再答\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let mut fold = openai_shape::SseFold::default();
        let mut thinking = Vec::new();
        let mut text = Vec::new();
        let mut blocks = SseBlocks::new(std::io::BufReader::new(sse.as_bytes()));
        while let Some((_, data)) = blocks.next_block().unwrap() {
            if fold
                .data(&data, &mut |d| {
                    match d {
                        StreamDelta::Thinking(t) => thinking.push(t.clone()),
                        StreamDelta::Text(t) => text.push(t.clone()),
                    }
                    true
                })
                .unwrap()
            {
                break;
            }
        }
        assert_eq!(thinking, vec!["先想"]);
        assert_eq!(text, vec!["再答"]);
        let resp = fold.finish().unwrap();
        assert!(matches!(&resp.content[0], ContentBlock::Thinking { text, .. } if text == "先想"));
        assert!(matches!(&resp.content[1], ContentBlock::Text { text, .. } if text == "再答"));
    }

    // DeepSeek thinking-mode protocol, 2026-09-30: native continuation must be
    // exact, even empty and on turns without tool calls. Generic reasoning and
    // unsigned Anthropic thinking must never acquire this provenance.
    #[test]
    fn openai_reasoning_replay_preserves_native_field_only() {
        for text in ["", "先想\n\"quoted\"🙂"] {
            let response = openai_shape::from_response(&serde_json::json!({
                "choices":[{"message":{"reasoning_content":text,"content":"answer"},"finish_reason":"stop"}]
            })).unwrap();
            let mut fold = openai_shape::SseFold::default();
            for piece in ["", text, ""] {
                fold.data(
                    &serde_json::json!({"choices":[{"delta":{"reasoning_content":piece}}]})
                        .to_string(),
                    &mut |_| true,
                )
                .unwrap();
            }
            // A separate generic delta remains display-only, not native replay.
            fold.data(
                r#"{"choices":[{"delta":{"reasoning":"generic"}}]}"#,
                &mut |_| true,
            )
            .unwrap();
            for content in [response.content, fold.finish().unwrap().content] {
                let request = ChatRequest {
                    model_slot: "test".into(),
                    messages: vec![Message {
                        role: Role::Assistant,
                        content,
                    }],
                    tools: vec![],
                    search_route: None,
                };
                let wire = openai_shape::to_request(&request);
                assert_eq!(wire["messages"][0]["reasoning_content"], text);
                assert!(wire["messages"][0].get("content").is_some());
                assert!(!wire.to_string().contains("generic"));
                let other = anthropic_shape::to_request(&request, "test", 1024, &[]);
                assert!(!other.to_string().contains("reasoning_content"));
                assert!(other["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|m| !m["content"].as_array().unwrap().is_empty()));
            }
        }
        let old: ContentBlock =
            serde_json::from_value(serde_json::json!({"type":"thinking","text":"legacy"})).unwrap();
        let generic = openai_shape::from_response(&serde_json::json!({"choices":[{"message":{"reasoning":"generic","content":"answer"}}]})).unwrap();
        let anthropic = anthropic_shape::from_response(
            &serde_json::json!({"content":[{"type":"thinking","thinking":"unsigned"}]}),
        )
        .unwrap();
        for content in [vec![old], generic.content, anthropic.content] {
            let request = ChatRequest {
                model_slot: "test".into(),
                messages: vec![Message {
                    role: Role::Assistant,
                    content,
                }],
                tools: vec![],
                search_route: None,
            };
            let wire = openai_shape::to_request(&request);
            assert!(wire["messages"][0].get("reasoning_content").is_none());
        }
    }

    // 2026-09-30 native replay repair must retain the older empty-native
    // display fallback without promoting generic reasoning into the protocol.
    #[test]
    fn openai_empty_native_keeps_generic_display_fallback() {
        for native in ["", "native"] {
            let response = openai_shape::from_response(&serde_json::json!({
                "choices":[{"message":{"reasoning_content":native,"reasoning":"generic","content":"answer"}}]
            })).unwrap();
            let mut fold = openai_shape::SseFold::default();
            let mut displayed = Vec::new();
            fold.data(
                &serde_json::json!({"choices":[{"delta":{
                    "reasoning_content":native,"reasoning":"generic"
                }}]})
                .to_string(),
                &mut |delta| {
                    if let StreamDelta::Thinking(text) = delta {
                        displayed.push(text.clone());
                    }
                    true
                },
            )
            .unwrap();
            assert_eq!(
                displayed,
                vec![if native.is_empty() { "generic" } else { native }]
            );
            for content in [response.content, fold.finish().unwrap().content] {
                assert_eq!(content.iter().any(|block| matches!(block,
                    ContentBlock::Thinking { text, replay_as_reasoning_content: false } if text == "generic"
                )), native.is_empty());
                let wire = openai_shape::to_request(&ChatRequest {
                    model_slot: "test".into(),
                    messages: vec![Message {
                        role: Role::Assistant,
                        content,
                    }],
                    tools: vec![],
                    search_route: None,
                });
                assert_eq!(wire["messages"][0]["reasoning_content"], native);
                assert!(!wire.to_string().contains("generic"));
            }
        }
    }

    /// hands-free 票 06：Anthropic thinking_delta 进思考；redacted_thinking 无明文，不编造。
    #[test]
    fn anthropic_sse_folds_thinking_ignores_redacted() {
        let sse = concat!(
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"因为\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"cipher\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"text_delta\",\"text\":\"答\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let mut fold = anthropic_shape::SseFold::default();
        let mut thinking = Vec::new();
        let mut text = Vec::new();
        let mut blocks = SseBlocks::new(std::io::BufReader::new(sse.as_bytes()));
        while let Some((ev, data)) = blocks.next_block().unwrap() {
            if fold
                .event(&ev, &data, &mut |d| {
                    match d {
                        StreamDelta::Thinking(t) => thinking.push(t.clone()),
                        StreamDelta::Text(t) => text.push(t.clone()),
                    }
                    true
                })
                .unwrap()
            {
                break;
            }
        }
        assert_eq!(thinking, vec!["因为"]);
        assert_eq!(text, vec!["答"]);
        let resp = fold.finish().unwrap();
        assert_eq!(resp.content.len(), 2, "密文思考不得变成一块可见推理");
        assert!(matches!(&resp.content[0], ContentBlock::Thinking { text, .. } if text == "因为"));
        assert!(matches!(&resp.content[1], ContentBlock::Text { text, .. } if text == "答"));
        let dumped = format!("{resp:?}");
        assert!(!dumped.contains("cipher"));
    }

    /// 畸形行/注释/心跳跳过不崩；sink 叫停 → Interrupted。
    #[test]
    fn sse_skips_noise_and_aborts_on_sink() {
        let sse = concat!(
            ": heartbeat\n",
            "garbage line without colon\n",
            "retry: 3000\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n",
        );
        let mut fold = openai_shape::SseFold::default();
        let mut n = 0;
        let mut blocks = SseBlocks::new(std::io::BufReader::new(sse.as_bytes()));
        let mut aborted = false;
        while let Some((_, data)) = blocks.next_block().unwrap() {
            match fold.data(&data, &mut |_| {
                n += 1;
                n < 2 // 第二个 delta 叫停
            }) {
                Err(ProviderError::Interrupted) => {
                    aborted = true;
                    break;
                }
                other => {
                    other.unwrap();
                }
            }
        }
        assert!(aborted);
        assert_eq!(n, 2);
    }

    #[test]
    fn transport_timing_distinguishes_json_fallback_and_real_sse_output() {
        use crate::request_timing::{Capture, OutputKind};
        let db = crate::db::Db::open_in_memory().unwrap();
        for (mime,body,expected) in [
            ("application/json",r#"{"choices":[{"message":{"content":"buffered"},"finish_reason":"stop"}]}"#,OutputKind::NonStreaming),
            ("text/event-stream","data: {\"choices\":[{\"delta\":{\"content\":\"\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",OutputKind::Thinking),
        ] {
            let base=serve_once(200,mime,body);let provider=http_provider(ProviderKind::OpenAi,&base);
            let capture=Capture::new(&db,None,None);
            provider.stream(&empty_req(),&mut |d|{crate::request_timing::delta(d);true}).unwrap();
            let t=capture.finish("succeeded").unwrap();assert_eq!(t.output,expected);
            assert_eq!(t.first_ms.is_some(),expected==OutputKind::Thinking);
            assert!(t.elapsed_ms.is_some());
        }
    }

    #[test]
    fn interrupted_stream_keeps_model_only_evidence_without_prices_or_tokens() {
        for conflict in [false, true] {
            let first = "data: {\"model\":\"observed-v1\",\"choices\":[]}\n\n";
            let second = if conflict {
                "data: {\"model\":\"observed-v2\",\"choices\":[]}\n\n"
            } else {
                ""
            };
            let body = format!("{first}{second}data: invalid-json\n\n");
            let base = serve_once(200, "text/event-stream", &body);
            let provider = http_provider(ProviderKind::OpenAi, &base);
            let error = provider.stream(&empty_req(), &mut |_| true).unwrap_err();
            let usage = error.usage().unwrap();
            assert_eq!(usage.observed_model.as_deref(), Some("observed-v1"));
            assert_eq!(usage.model_conflict, conflict);
            assert!(!usage.prompt_reported && !usage.completion_reported);
        }
    }

    #[test]
    fn request_budget_native_tool_billing_stays_unknown_after_stream_error() {
        let body = concat!(
            "event: message_start\ndata: {\"message\":{\"usage\":{\"input_tokens\":1000,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"index\":0,\"content_block\":{\"type\":\"server_tool_use\",\"id\":\"s1\",\"name\":\"web_search\",\"input\":{}}}\n\n",
            "event: message_delta\ndata: {\"usage\":{\"output_tokens\":25}}\n\n",
            "event: error\ndata: {\"error\":{\"type\":\"overloaded_error\"}}\n\n",
        );
        let base = serve_once(200, "text/event-stream", body);
        let provider = http_provider(ProviderKind::Anthropic, &base);
        let error = provider.stream(&empty_req(), &mut |_| true).unwrap_err();
        assert!(matches!(error.cause(), ProviderError::Transport(_)));
        let usage = error
            .usage()
            .expect("received usage survives stream errors");
        assert_eq!(usage.prompt_tokens, 1000);
        assert_eq!(usage.completion_tokens, 25);
        assert!(
            usage.unpriced,
            "two-rate table cannot price native web search"
        );
    }

    #[test]
    fn request_budget_output_limit_reaches_each_http_transport() {
        for (kind, model, key) in [
            (ProviderKind::Anthropic, "claude-test", "max_tokens"),
            (ProviderKind::OpenAi, "legacy-compatible", "max_tokens"),
            (ProviderKind::OpenAi, "o3", "max_completion_tokens"),
            (ProviderKind::OpenAi, "gpt-5", "max_completion_tokens"),
        ] {
            for streaming in [false, true] {
                for limit in [None, Some(1234)] {
                    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                    let base = format!("http://{}", listener.local_addr().unwrap());
                    let peer = std::thread::spawn(move || {
                        use std::io::{BufRead, Read, Write};
                        let (mut socket, _) = listener.accept().unwrap();
                        socket
                            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                            .unwrap();
                        let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                        let mut size = 0;
                        loop {
                            let mut line = String::new();
                            reader.read_line(&mut line).unwrap();
                            if let Some(value) =
                                line.to_ascii_lowercase().strip_prefix("content-length:")
                            {
                                size = value.trim().parse::<usize>().unwrap();
                            }
                            if line.trim().is_empty() {
                                break;
                            }
                        }
                        let mut bytes = vec![0; size];
                        reader.read_exact(&mut bytes).unwrap();
                        let body: Value = serde_json::from_slice(&bytes).unwrap();
                        let response = r#"{"content":[],"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"stop_reason":"end_turn"}"#;
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
                        body
                    });
                    let mut provider = http_provider_with_meta(
                        kind.clone(),
                        &base,
                        ModelMeta {
                            context_window: None,
                            max_output: limit,
                        },
                    );
                    provider.model = model.into();
                    if streaming {
                        provider.stream(&empty_req(), &mut |_| true).unwrap();
                    } else {
                        provider.complete(&empty_req()).unwrap();
                    }
                    let sent = peer.join().unwrap();
                    assert_eq!(
                        sent[key],
                        limit.unwrap_or(8192),
                        "{model} stream={streaming}"
                    );
                    if key == "max_completion_tokens" {
                        assert!(sent.get("max_tokens").is_none());
                    }
                }
            }
        }
    }

    fn read_test_post(socket: &std::net::TcpStream) -> String {
        use std::io::{BufRead, Read};
        let mut reader = std::io::BufReader::new(socket);
        let mut headers = String::new();
        let mut content_length = 0;
        loop {
            let mut line = String::new();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "incomplete request headers"
            );
            if line.trim().is_empty() {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse().unwrap();
            }
            headers.push_str(&line);
        }
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).unwrap();
        headers
    }

    /// 一次性 canned HTTP 端点：读完整请求后回固定响应，返回 base_url。
    fn serve_once(status: u16, content_type: &'static str, body: &str) -> String {
        let body = body.to_owned();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::Write;
            let (mut s, _) = l.accept().unwrap();
            read_test_post(&s);
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(body.as_bytes()).unwrap();
        });
        format!("http://{addr}")
    }

    #[test]
    fn systemone_url_accepts_bare_and_v1_bases() {
        assert_eq!(
            systemone_url("https://api.typesafe.ai"),
            "https://api.typesafe.ai/v1/systemone"
        );
        assert_eq!(
            systemone_url("https://api.typesafe.ai/v1/"),
            "https://api.typesafe.ai/v1/systemone"
        );
        assert_eq!(
            systemone_url("https://api.typesafe.ai/v1/systemone"),
            "https://api.typesafe.ai/v1/systemone"
        );
    }

    #[test]
    fn evaluation_service_fault_uses_http_status_not_error_prose() {
        let base = serve_once(
            503,
            "application/json",
            r#"{"error":"200 everything is fine"}"#,
        );
        let p = http_provider(ProviderKind::OpenAi, &base);
        let error = p
            .complete(&ChatRequest {
                model_slot: "default".into(),
                messages: vec![],
                tools: vec![],
                search_route: None,
            })
            .unwrap_err();
        assert_eq!(error.http_status(), Some(503));
        assert!(matches!(error.cause(), ProviderError::Transport(_)));
        assert_eq!(
            ProviderError::Transport("HTTP 503".into()).http_status(),
            None
        );
        let wrapped = error.with_usage(&Usage {
            prompt_reported: true,
            ..Default::default()
        });
        assert_eq!(wrapped.http_status(), Some(503));
        assert_eq!(wrapped.into_cause().http_status(), Some(503));
    }

    #[test]
    fn jev_decide_posts_choice_and_returns_the_option_verbatim() {
        let base = serve_once(
            200,
            "application/json",
            r#"{"model":"jev-1.13.0","answers":{"route":{"type":"choice","choice":"后端"}},"usage":{"input_tokens":4,"output_tokens":1}}"#,
        );
        let p = http_provider(ProviderKind::Jev, &base);
        let resp = p
            .decide(
                "负责人说：开始执行",
                &[("后端", "花名册角色"), ("先不派活", "先不唤醒任何人")],
            )
            .unwrap();
        assert_eq!(choice_text_of(&resp), "后端");
        assert_eq!(resp.usage.prompt_tokens, 4);
    }

    fn choice_text_of(resp: &ChatResponse) -> String {
        resp.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn http_provider(kind: ProviderKind, base: &str) -> HttpProvider {
        http_provider_with_meta(kind, base, ModelMeta::default())
    }

    fn http_provider_with_meta(kind: ProviderKind, base: &str, meta: ModelMeta) -> HttpProvider {
        let creds = Arc::new(crate::credentials::MemoryStore::default());
        creds.set("k", "test-key").unwrap();
        HttpProvider::new(kind, base.into(), "m".into(), "k".into(), creds, meta)
    }

    #[test]
    fn http_mcp_alias_restored_for_blocking_stream_and_json_fallback() {
        let mut req = empty_req();
        let name = "mcp:node_repl:js";
        req.tools.push(ToolDef {
            name: name.into(),
            description: "test".into(),
            input_schema: json!({"type":"object"}),
        });
        let alias = wire_tool_name(name);
        for kind in [ProviderKind::OpenAi, ProviderKind::Anthropic] {
            for mode in 0..3 {
                let payload = if kind == ProviderKind::OpenAi {
                    if mode == 2 {
                        format!(
                            "data: {}\n\ndata: [DONE]\n\n",
                            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"t1","function":{"name":alias,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]})
                        )
                    } else {
                        json!({"choices":[{"message":{"tool_calls":[{"id":"t1","function":{"name":alias,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]}).to_string()
                    }
                } else if mode == 2 {
                    format!("event: content_block_start\ndata: {}\n\nevent: message_stop\ndata: {{}}\n\n", json!({"index":0,"content_block":{"type":"tool_use","id":"t1","name":alias,"input":{}}}))
                } else {
                    json!({"content":[{"type":"tool_use","id":"t1","name":alias,"input":{}}],"stop_reason":"tool_use"}).to_string()
                };
                let base = serve_once(
                    200,
                    if mode == 2 {
                        "text/event-stream"
                    } else {
                        "application/json"
                    },
                    Box::leak(payload.into_boxed_str()),
                );
                let provider = http_provider(kind.clone(), &base);
                let response = if mode == 0 {
                    provider.complete(&req)
                } else {
                    provider.stream(&req, &mut |_| true)
                }
                .unwrap();
                assert!(
                    matches!(&response.content[0], ContentBlock::ToolUse { name: restored, .. } if restored == name)
                );
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn wire_tool_alias_is_valid_stable_and_distinct(a in ".{0,150}", b in ".{0,150}") {
            let alias = wire_tool_name(&a);
            proptest::prop_assert!(!alias.is_empty() && alias.len() <= 64);
            proptest::prop_assert!(alias.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'_' || v == b'-'));
            proptest::prop_assert_eq!(&alias, &wire_tool_name(&a));
            if a != b { proptest::prop_assert_ne!(alias, wire_tool_name(&b)); }
        }
    }

    /// HttpProvider::stream 全链路：真 HTTP + SSE 响应 → 增量 delta + 终值响应。
    #[test]
    fn http_stream_reads_sse_end_to_end() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"一\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"二\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n",
        );
        let base = serve_once(200, "text/event-stream", sse);
        let p = http_provider(ProviderKind::OpenAi, &base);
        let mut got: Vec<String> = Vec::new();
        let resp = p
            .stream(&empty_req(), &mut |d| {
                let StreamDelta::Text(t) = d else {
                    panic!("unexpected thinking delta");
                };
                got.push(t.clone());
                true
            })
            .unwrap();
        assert_eq!(got, vec!["一", "二"]);
        assert_eq!(resp.usage.completion_tokens, 2);
        assert_eq!(resp.stop, StopReason::EndTurn);
    }

    // ---------- 票 02：图片内容块两形状 ----------

    fn img_result() -> ContentBlock {
        ContentBlock::ToolResult {
            tool_use_id: "tu1".into(),
            content: "{\"path\":\"a.png\"}".into(),
            load_action: None,
            is_error: false,
            images: vec![ImageData {
                computer_screenshot: false,
                media_type: "image/png".into(),
                data: "aGk=".into(),
            }],
        }
    }

    #[test]
    fn selected_computer_images_use_native_vision_but_persist_no_pixels() {
        let req = ChatRequest {
            model_slot: "m".into(),
            tools: vec![],
            search_route: None,
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::ComputerImage {
                    media_type: "image/png".into(),
                    data: "aGk=".into(),
                    generation: 17,
                }],
            }],
        };
        let openai = openai_shape::to_request(&req);
        assert_eq!(openai["messages"][0]["content"][0]["type"], "image_url");
        let anthropic = anthropic_shape::to_request(&req, "m", 1024, &[]);
        assert_eq!(anthropic["messages"][0]["content"][0]["type"], "image");
        let saved = serde_json::to_string(&req.messages).unwrap();
        assert!(!saved.contains("aGk="));
        let restored: Vec<Message> = serde_json::from_str(&saved).unwrap();
        assert!(
            matches!(&restored[0].content[0], ContentBlock::ComputerImage { data, generation: 0, .. } if data.is_empty())
        );
        let historical = ChatRequest {
            messages: restored,
            ..req
        };
        assert_eq!(
            openai_shape::to_request(&historical)["messages"][0]["content"][0]["type"],
            "text"
        );
    }
    #[test]
    fn openai_tool_result_images_become_user_message() {
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![Message {
                role: Role::Tool,
                content: vec![img_result()],
            }],
            tools: vec![],
            search_route: None,
        };
        let out = openai_shape::to_request(&req);
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2, "tool msg + 补图 user msg");
        assert_eq!(msgs[0]["role"], "tool");
        assert_eq!(msgs[0]["tool_call_id"], "tu1");
        assert_eq!(msgs[1]["role"], "user");
        let part = &msgs[1]["content"][1];
        assert_eq!(part["type"], "image_url");
        assert_eq!(part["image_url"]["url"], "data:image/png;base64,aGk=");
    }

    #[test]
    fn anthropic_tool_result_keeps_images_inline() {
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![Message {
                role: Role::Tool,
                content: vec![img_result()],
            }],
            tools: vec![],
            search_route: None,
        };
        let out = anthropic_shape::to_request(&req, "claude", 8192, &[]);
        let msgs = out["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1, "Anthropic 不拆消息");
        let tr = &msgs[0]["content"][0];
        assert_eq!(tr["type"], "tool_result");
        assert_eq!(tr["content"][1]["type"], "image");
        assert_eq!(tr["content"][1]["source"]["media_type"], "image/png");
    }

    #[test]
    fn inline_image_maps_both_shapes() {
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![Message {
                role: Role::User,
                content: vec![
                    ContentBlock::Text {
                        citations: None,
                        text: "看图".into(),
                    },
                    ContentBlock::Image {
                        media_type: "image/png".into(),
                        data: "aGk=".into(),
                    },
                ],
            }],
            tools: vec![],
            search_route: None,
        };
        let o = openai_shape::to_request(&req);
        assert_eq!(o["messages"][0]["content"][1]["type"], "image_url");
        let a = anthropic_shape::to_request(&req, "claude", 8192, &[]);
        assert_eq!(a["messages"][0]["content"][1]["type"], "image");
        // serde 往返
        let blk = ContentBlock::Image {
            media_type: "image/png".into(),
            data: "x".into(),
        };
        let rt: ContentBlock = serde_json::from_str(&serde_json::to_string(&blk).unwrap()).unwrap();
        assert_eq!(rt, blk);
    }

    /// 非流式端点回退：响应是 JSON 非 event-stream → 单 delta 全量。
    #[test]
    fn http_stream_falls_back_on_plain_json() {
        let body = "{\"choices\":[{\"message\":{\"content\":\"整段\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}";
        let base = serve_once(200, "application/json", body);
        let p = http_provider(ProviderKind::OpenAi, &base);
        let mut got: Vec<String> = Vec::new();
        let resp = p
            .stream(&empty_req(), &mut |d| {
                let StreamDelta::Text(t) = d else {
                    panic!("unexpected thinking delta");
                };
                got.push(t.clone());
                true
            })
            .unwrap();
        assert_eq!(got, vec!["整段"]);
        assert_eq!(resp.stop, StopReason::EndTurn);
    }
}

#[cfg(test)]
mod server_tool_tests {
    use super::*;

    fn anthropic_provider() -> HttpProvider {
        HttpProvider::new(
            ProviderKind::Anthropic,
            "http://unused".into(),
            "claude-sonnet-4".into(),
            "k".into(),
            std::sync::Arc::new(crate::credentials::MemoryStore::default()),
            ModelMeta::default(),
        )
    }

    #[test]
    fn infer_caps_marks_claude_web_not_openai() {
        assert!(crate::provider_config::infer_caps("claude-sonnet-4").contains(&"web".to_string()));
        assert!(!crate::provider_config::infer_caps("gpt-4o").contains(&"web".to_string()));
    }

    /// 行为变更说明（R01 / ADR 0095）：旧测试用 `http://x` + 空目录 + `claude-sonnet-4`
    /// 凭 `infer_caps("claude")` 注入 `web_search_20250305`。现在目录提示与执行器能力分离：
    /// 自定义端点或缺少目录元数据证明的条目不得启用原生搜索；仅官方 Anthropic 或带认可契约
    /// 元数据的 Anthropic 端点在 `supported: true` 时启用，明确 `false` 与 OpenAI 恒空。
    #[test]
    fn server_tools_gated_by_slot_caps() {
        let dir = tempfile::tempdir().unwrap();
        let _path = crate::provider_config::fixture_path(dir.path().join("providers.json"));
        let p_custom = anthropic_provider();
        assert!(p_custom.server_tools("default").is_empty());

        // 1. Custom endpoint + name-only inference (no NativeWebSearchMeta) -> MUST stay empty.
        let doc_unproven = crate::provider_config::ProviderDoc {
            providers: vec![crate::provider_config::ProviderDef {
                id: "anth".into(),
                name: "anth".into(),
                kind: ProviderKind::Anthropic,
                base_url: "http://x".into(),
                models: vec![],
                enabled: true,
            }],
            slots: [(
                "default".to_string(),
                crate::provider_config::SlotBinding {
                    provider_id: "anth".into(),
                    model: "claude-sonnet-4".into(),
                },
            )]
            .into_iter()
            .collect(),
            search: None,
        };
        std::fs::write(
            dir.path().join("providers.json"),
            serde_json::to_string(&doc_unproven).unwrap(),
        )
        .unwrap();
        assert!(
            p_custom.server_tools("default").is_empty(),
            "custom endpoint name-only inference must not enable native server tools"
        );

        // 2. Official Anthropic with explicit supported: true metadata -> enables web_search_20250305.
        let official_provider = HttpProvider::new(
            ProviderKind::Anthropic,
            "https://api.anthropic.com".into(),
            "claude-sonnet-4".into(),
            "provider/anth".into(),
            std::sync::Arc::new(crate::credentials::MemoryStore::default()),
            ModelMeta::default(),
        );
        let doc_supported = crate::provider_config::ProviderDoc {
            providers: vec![crate::provider_config::ProviderDef {
                id: "anth".into(),
                name: "anth".into(),
                kind: ProviderKind::Anthropic,
                base_url: "https://api.anthropic.com".into(),
                models: vec![crate::provider_config::ModelEntry {
                    id: "claude-sonnet-4".into(),
                    caps: vec!["tools".into(), "web".into()],
                    native_web_search: Some(crate::provider_config::NativeWebSearchMeta {
                        support: crate::provider_config::NativeWebSearchSupport::Supported,
                        protocol: ProviderKind::Anthropic,
                        endpoint: "https://api.anthropic.com/v1/messages".into(),
                        fetched_at_ms: 1_700_000_000_000,
                        tool_version: None,
                    }),
                    ..Default::default()
                }],
                enabled: true,
            }],
            slots: [(
                "default".to_string(),
                crate::provider_config::SlotBinding {
                    provider_id: "anth".into(),
                    model: "claude-sonnet-4".into(),
                },
            )]
            .into_iter()
            .collect(),
            search: None,
        };
        std::fs::write(
            dir.path().join("providers.json"),
            serde_json::to_string(&doc_supported).unwrap(),
        )
        .unwrap();
        let defs = official_provider.server_tools("default");
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0]["type"], "web_search_20250305");
        assert_eq!(defs[0]["name"], "web_search");
        assert!(defs[0]["max_uses"].as_u64().unwrap() <= 10);

        // 3. Explicit supported: false overrides claude name -> empty.
        let mut doc_denied = doc_supported;
        doc_denied.providers[0].models[0]
            .native_web_search
            .as_mut()
            .unwrap()
            .support = crate::provider_config::NativeWebSearchSupport::Unsupported;
        std::fs::write(
            dir.path().join("providers.json"),
            serde_json::to_string(&doc_denied).unwrap(),
        )
        .unwrap();
        assert!(official_provider.server_tools("default").is_empty());

        // 4. OpenAI shape always empty.
        let openai = HttpProvider::new(
            ProviderKind::OpenAi,
            "http://unused".into(),
            "gpt-4o".into(),
            "k".into(),
            std::sync::Arc::new(crate::credentials::MemoryStore::default()),
            ModelMeta::default(),
        );
        assert!(openai.server_tools("default").is_empty());
    }

    #[test]
    fn anthropic_request_merges_server_tools() {
        let req = ChatRequest {
            model_slot: "default".into(),
            messages: vec![Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    citations: None,
                    text: "hi".into(),
                }],
            }],
            tools: vec![ToolDef {
                name: "fs_read".into(),
                description: "d".into(),
                input_schema: serde_json::json!({"type":"object"}),
            }],
            search_route: None,
        };
        let st = vec![
            serde_json::json!({"type":"web_search_20250305","name":"web_search","max_uses":5}),
        ];
        let out = anthropic_shape::to_request(&req, "claude", 8192, &st);
        let tools = out["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[1]["type"], "web_search_20250305");
        // 无 server tools 时数组形态不变
        let out2 = anthropic_shape::to_request(&req, "claude", 8192, &[]);
        assert_eq!(out2["tools"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn response_folds_server_blocks_to_opaque() {
        let resp = serde_json::json!({
            "content": [
                {"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"rust 1.9"}},
                {"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[{"type":"web_search_result","title":"R","url":"https://x"}]},
                {"type":"text","text":"found it"}
            ],
            "stop_reason":"end_turn",
            "usage":{"input_tokens":1,"output_tokens":2}
        });
        let r = anthropic_shape::from_response(&resp).unwrap();
        assert_eq!(r.content.len(), 3);
        assert!(
            matches!(&r.content[0], ContentBlock::Opaque { raw, .. } if raw["type"] == "server_tool_use")
        );
        assert!(
            matches!(&r.content[1], ContentBlock::Opaque { raw, .. } if raw["type"] == "web_search_tool_result")
        );
        assert!(matches!(&r.content[2], ContentBlock::Text { text, .. } if text == "found it"));
        assert_eq!(r.usage.completion_tokens, 2);
    }

    #[test]
    fn sse_folds_server_blocks() {
        let mut f = anthropic_shape::SseFold::default();
        let mut sink = |_d: &StreamDelta| true;
        f.event("content_block_start", r#"{"index":0,"content_block":{"type":"server_tool_use","id":"s1","name":"web_search","input":{}}}"#, &mut sink).unwrap();
        f.event("content_block_delta", r#"{"index":0,"delta":{"type":"input_json_delta","partial_json":"{\"query\":\"rust\"}"}}"#, &mut sink).unwrap();
        f.event("content_block_start", r#"{"index":1,"content_block":{"type":"web_search_tool_result","tool_use_id":"s1","content":[]}}"#, &mut sink).unwrap();
        f.event("message_stop", "{}", &mut sink).unwrap();
        let r = f.finish().unwrap();
        assert_eq!(r.content.len(), 2);
        if let ContentBlock::Opaque { raw, .. } = &r.content[0] {
            assert_eq!(raw["input"]["query"], "rust", "delta 累积的 input 应回填");
        } else {
            panic!()
        }
    }

    #[test]
    fn openai_shape_serializes_opaque_as_text() {
        let req = ChatRequest {
            model_slot: "m".into(),
            messages: vec![Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Opaque {
                    origin: None,
                    raw: serde_json::json!({"type":"server_tool_use","name":"web_search"}),
                }],
            }],
            tools: vec![],
            search_route: None,
        };
        let out = openai_shape::to_request(&req);
        assert_eq!(
            out["messages"][0]["content"][0]["text"],
            "[server_tool_use]"
        );
    }

    /// 手写 web_search 调用不撞供应商原生通道。行为变更说明（R01 / ADR 0095）：
    /// 工具清单与执行侧不再按 `ctx.caps.contains("web")` 猜测，而是共同消费冻结的
    /// `ctx.search_route`——Local（即使 `caps` 含 `web`，如非 Anthropic 槽）照常列出并执行；
    /// Native 不列出且执行报 `native web search`；Unavailable 不列出且执行报原因码。
    #[test]
    fn handwritten_web_search_is_unknown_tool() {
        use crate::search_route::{
            evaluate_route, LocalSearchStatus, ModelTargetBinding, NativeSearchStatus,
            SearchUnavailableReason,
        };
        let reg = crate::tools::Registry::builtin();
        assert!(reg.get("web_search").is_some(), "本地搜索槽在册");
        let target = ModelTargetBinding {
            requested_slot: "default".into(),
            resolved_slot: Some("default".into()),
            fell_back_to_default: false,
            provider_id: Some("p".into()),
            protocol: Some(ProviderKind::OpenAi),
            endpoint_origin: None,
            endpoint_digest: None,
            model: Some("claude-sonnet-4".into()),
            slot_config_digest: None,
        };
        let local_route = evaluate_route(
            target.clone(),
            NativeSearchStatus::ProtocolUnsupported,
            LocalSearchStatus::Ready {
                backend: "brave".into(),
                endpoint_origin: Some("https://api.search.brave.com".into()),
                endpoint_digest: "d".into(),
            },
        );
        let local_ctx = crate::tools::ToolContext {
            caps: ["web".to_string()].into_iter().collect(),
            search_route: Some(local_route),
            ..Default::default()
        };
        assert!(
            reg.defs_for_ctx(Some(&local_ctx))
                .iter()
                .any(|d| d.name == "web_search"),
            "Local route must expose web_search even when caps contains legacy 'web'"
        );

        let native_route = evaluate_route(
            target.clone(),
            NativeSearchStatus::Supported,
            LocalSearchStatus::Unconfigured,
        );
        let native_ctx = crate::tools::ToolContext {
            search_route: Some(native_route),
            ..Default::default()
        };
        assert!(!reg
            .defs_for_ctx(Some(&native_ctx))
            .iter()
            .any(|d| d.name == "web_search"));
        let err = crate::tools::Tool::exec(
            &crate::websearch::WebSearch,
            &crate::db::Db::open_in_memory().unwrap(),
            &serde_json::json!({"query":"x"}),
            &native_ctx,
        )
        .unwrap_err();
        assert!(err.to_string().contains("native web search"));

        let unavail_route = evaluate_route(
            target,
            NativeSearchStatus::ProtocolUnsupported,
            LocalSearchStatus::Unconfigured,
        );
        let unavail_ctx = crate::tools::ToolContext {
            search_route: Some(unavail_route),
            ..Default::default()
        };
        assert!(!reg
            .defs_for_ctx(Some(&unavail_ctx))
            .iter()
            .any(|d| d.name == "web_search"));
        let err_u = crate::tools::Tool::exec(
            &crate::websearch::WebSearch,
            &crate::db::Db::open_in_memory().unwrap(),
            &serde_json::json!({"query":"x"}),
            &unavail_ctx,
        )
        .unwrap_err();
        assert!(err_u
            .to_string()
            .contains(SearchUnavailableReason::ProtocolUnsupported.as_str()));
    }
    proptest::proptest! {
        #[test]
        fn unmodeled_billing_dimensions_never_look_fully_priced(count in 1u64..1_000_000) {
            let mut usage = Usage::from_value(&serde_json::json!({"input_tokens":10,"cache_creation_input_tokens":count}), "input_tokens", "output_tokens");
            usage.observe(&serde_json::json!({"output_tokens":5}), "input_tokens", "output_tokens");
            proptest::prop_assert!(usage.unpriced);
            proptest::prop_assert_eq!(usage.prompt_tokens,10);
            proptest::prop_assert_eq!(usage.completion_tokens,5);
            let standard = Usage::from_value(&serde_json::json!({"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":0,"service_tier":"standard"}), "input_tokens", "output_tokens");
            proptest::prop_assert!(!standard.unpriced);
        }
    }
}
#[cfg(test)]
mod evaluation_model_identity_tests {
    use super::*;
    fn detailed_usage(hit: u64, miss: u64, reasoning: u64, output: u64) -> Value {
        serde_json::json!({
            "prompt_tokens":hit + miss,"completion_tokens":output,
            "prompt_cache_hit_tokens":hit,"prompt_cache_miss_tokens":miss,
            "prompt_tokens_details":{"cached_tokens":hit},
            "completion_tokens_details":{"reasoning_tokens":reasoning}
        })
    }

    proptest::proptest! {
        #[test]
        fn usage_subdivisions_preserve_totals_and_unknown_charges(
            hit in 0u64..1_000_000, miss in 0u64..1_000_000,
            reasoning in 0u64..1_000_000, text in 0u64..1_000_000, extra in 1u64..1_000_000,
        ) {
            let mut value = detailed_usage(hit, miss, reasoning, reasoning + text);
            let usage = Usage::from_value(&value, "prompt_tokens", "completion_tokens");
            proptest::prop_assert!(!usage.unpriced);
            proptest::prop_assert_eq!(usage.prompt_tokens, hit + miss);
            proptest::prop_assert_eq!(usage.completion_tokens, reasoning + text);
            value["prompt_tokens_details"]["audio_tokens"] = extra.into();
            let mut usage = Usage::from_value(&value, "prompt_tokens", "completion_tokens");
            usage.observe(&detailed_usage(hit, miss, reasoning, reasoning + text), "prompt_tokens", "completion_tokens");
            proptest::prop_assert!(usage.unpriced, "later valid totals cannot erase an unknown charge");
        }

        #[test]
        fn contradictory_subdivisions_never_release_unknown_costs(hit in 0u64..1_000_000, miss in 0u64..1_000_000, output in 0u64..1_000_000) {
            let valid = detailed_usage(hit, miss, 0, output);
            for (field, replacement) in [
                ("prompt_cache_hit_tokens", serde_json::json!(hit + 1)),
                ("prompt_cache_miss_tokens", Value::Null),
                ("prompt_tokens_details", serde_json::json!({"cached_tokens":hit + 1})),
                ("completion_tokens_details", serde_json::json!({"reasoning_tokens":output + 1})),
                ("completion_tokens_details", serde_json::json!({"new_charge":1})),
                ("completion_tokens_details", serde_json::json!({"reasoning_tokens":"0"})),
            ] {
                let mut value = valid.clone();
                value[field] = replacement;
                proptest::prop_assert!(Usage::from_value(&value, "prompt_tokens", "completion_tokens").unpriced);
            }
        }
    }

    #[test]
    fn usage_breakdowns_overflow_and_missing_snapshot_totals_stay_unknown() {
        for value in [
            serde_json::json!({"prompt_tokens":0,"completion_tokens":1,"prompt_cache_hit_tokens":u64::MAX,"prompt_cache_miss_tokens":1}),
            serde_json::json!({"prompt_tokens_details":{"cached_tokens":1}}),
            serde_json::json!({"completion_tokens_details":{"reasoning_tokens":1}}),
            serde_json::json!({"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":1}),
        ] {
            assert!(Usage::from_value(&value, "prompt_tokens", "completion_tokens").unpriced);
        }
    }

    #[test]
    fn streamed_usage_breakdowns_match_nonstreaming_totals() {
        let mut fold = openai_shape::SseFold::default();
        let mut sink = |_delta: &StreamDelta| true;
        let value = serde_json::json!({"model":"deepseek-flash","choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}],"usage":detailed_usage(5, 11, 4, 10)});
        fold.data(&value.to_string(), &mut sink).unwrap();
        let usage = fold.finish().unwrap().usage;
        assert!(!usage.unpriced);
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (16, 10));
    }
    #[test]
    fn deepseek_usage_breakdowns_do_not_create_extra_billing_dimensions() {
        // 2026-09-28 live preflight incident: documented subdivisions of totals
        // must not block the next request under a cache-miss upper-bound tariff.
        // Source: api-docs.deepseek.com/api/create-chat-completion (usage schema).
        let response = openai_shape::from_response(&serde_json::json!({
            "model":"deepseek-flash",
            "choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],
            "usage":{
                "prompt_tokens":16,"completion_tokens":10,"total_tokens":26,
                "prompt_cache_hit_tokens":0,"prompt_cache_miss_tokens":16,
                "prompt_tokens_details":{"cached_tokens":0},
                "completion_tokens_details":{"reasoning_tokens":4}
            }
        }))
        .unwrap();
        assert!(
            !response.usage.unpriced,
            "token breakdowns are already inside the two billed totals"
        );
        assert_eq!(
            (
                response.usage.prompt_tokens,
                response.usage.completion_tokens
            ),
            (16, 10)
        );
    }
    #[test]
    fn paid_preflight_reads_supplier_model_identity_not_only_requested_slot() {
        let response=openai_shape::from_response(&serde_json::json!({
            "model":"observed-model-v2", "choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":1,"completion_tokens":1}
        })).unwrap();
        assert_eq!(
            response.usage.observed_model.as_deref(),
            Some("observed-model-v2")
        );
        let response=anthropic_shape::from_response(&serde_json::json!({
            "model":"observed-anthropic-v2", "content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn",
            "usage":{"input_tokens":1,"output_tokens":1}
        })).unwrap();
        assert_eq!(
            response.usage.observed_model.as_deref(),
            Some("observed-anthropic-v2")
        );
    }
}
