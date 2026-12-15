//! Same-turn multi-tool rounds, interleaved thinking preservation, and tool-boundary steering.
//!
//! Safety & KV-cache invariants (W33A §3.1):
//! - Tool rounds are strictly appended to the tail of `messages[]` / `input[]`, keeping L0, L1,
//!   and prior L2 bytes 100% immutable so provider prefix caches remain intact.
//! - Anthropic `signature` and `redacted_thinking.data` are opaque cryptographic blobs captured
//!   strictly in process memory and returned verbatim; they never bypass to `ThinkingDelta`,
//!   timelines, or UI broadcasts, and must not be mutated (or entropy-rejected) before resend.
//! - Every `tool_result` and `injected_steer` passes Tier-1 `clean_conversation_text` +
//!   `SecretRedactor` before entering the wire request.
//! - Payloads exceeding `FRAME` (256 KiB) fail closed with `AgentError::TooLarge` rather than
//!   silently truncating structured tool JSON.
use super::*;
use AgentError::{Denied, InvalidFrame, TooLarge};
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_CALL_ID_BYTES: usize = 256;
const MAX_ROUND_TOOLS: usize = 64;

/// Vendor-specific reasoning/thinking blocks captured in memory for same-turn continuation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreservedThinkingBlock {
    /// Anthropic signed thinking block (`thinking` + `signature`), returned verbatim before text/tools.
    AnthropicSigned { thinking: String, signature: String },
    /// Anthropic encrypted `redacted_thinking` block, returned verbatim before text/tools.
    AnthropicRedacted { data: String },
    /// DeepSeek / OpenAI-compatible `reasoning_content` preserved within the same turn and
    /// naturally trimmed across new user turns (because `StructuredPrompt.l2_turns` omits it).
    OpenAiReasoningContent(String),
}

/// One completed tool call parsed from an assistant streaming round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallRecord {
    pub call_id: String,
    pub name: String,
    pub args: Value,
}

/// One host-executed tool result corresponding to a [`ToolCallRecord`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResultRecord {
    pub call_id: String,
    pub content: String,
    pub is_error: bool,
}

/// One completed same-turn round (assistant thinking/text/tool calls + results + optional steer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRound {
    pub assistant_text: String,
    pub thinking: Vec<PreservedThinkingBlock>,
    pub calls: Vec<ToolCallRecord>,
    pub results: Vec<ToolResultRecord>,
    /// Optional steering text injected at the exact tool boundary after this round.
    pub injected_steer: Option<String>,
}

/// In-process memory capture accumulated by `ApiStream` during a single HTTP response round.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnRoundCapture {
    pub assistant_text: String,
    pub thinking: Vec<PreservedThinkingBlock>,
    pub calls: Vec<ToolCallRecord>,
}

/// Wraps a validated live steering instruction in its deterministic XML-like tag.
#[must_use]
pub fn format_steering_instruction(text: &str) -> String {
    format!("<steering_instruction>{text}</steering_instruction>")
}

fn has_illegal_control_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn clean_nullable_payload(s: &str, redactor: &SecretRedactor) -> bool {
    !has_illegal_control_chars(s) && redactor.inspect(s).is_ok()
}

/// Fail-closed validation for one same-turn [`ToolRound`] before wire serialization.
pub fn validate_tool_round(round: &ToolRound, redactor: &SecretRedactor) -> Result<()> {
    if round.calls.len() != round.results.len() || round.calls.len() > MAX_ROUND_TOOLS {
        return Err(InvalidFrame);
    }
    if round.calls.is_empty() && round.injected_steer.is_none() {
        return Err(InvalidFrame);
    }
    if !clean_nullable_payload(&round.assistant_text, redactor) {
        return Err(Denied);
    }
    for block in &round.thinking {
        match block {
            PreservedThinkingBlock::AnthropicSigned {
                thinking,
                signature,
            } => {
                if signature.is_empty()
                    || has_illegal_control_chars(signature)
                    || has_illegal_control_chars(thinking)
                {
                    return Err(InvalidFrame);
                }
            }
            PreservedThinkingBlock::AnthropicRedacted { data } => {
                if data.is_empty() || has_illegal_control_chars(data) {
                    return Err(InvalidFrame);
                }
            }
            PreservedThinkingBlock::OpenAiReasoningContent(text) => {
                if has_illegal_control_chars(text) {
                    return Err(InvalidFrame);
                }
            }
        }
    }
    let mut call_ids = HashSet::with_capacity(round.calls.len());
    for call in &round.calls {
        if call.call_id.is_empty()
            || call.call_id.len() > MAX_CALL_ID_BYTES
            || call.name.is_empty()
            || has_illegal_control_chars(&call.call_id)
            || has_illegal_control_chars(&call.name)
            || !call.args.is_object()
            || !call_ids.insert(call.call_id.as_str())
        {
            return Err(InvalidFrame);
        }
    }
    let mut result_ids = HashSet::with_capacity(round.results.len());
    for res in &round.results {
        if !call_ids.contains(res.call_id.as_str()) || !result_ids.insert(res.call_id.as_str()) {
            return Err(InvalidFrame);
        }
        if !clean_nullable_payload(&res.content, redactor) {
            return Err(Denied);
        }
    }
    if let Some(steer) = &round.injected_steer
        && !clean_conversation_text(steer, redactor)
    {
        return Err(Denied);
    }
    Ok(())
}

/// Strictly appends one validated [`ToolRound`] to the tail of an already-built provider body,
/// leaving all L0/L1/L2 prefix entries byte-for-byte untouched.
pub(crate) fn append_tool_round_to_body(
    api: Api,
    body: &mut Value,
    round: &ToolRound,
    redactor: &SecretRedactor,
) -> Result<()> {
    validate_tool_round(round, redactor)?;
    match api {
        Api::AnthropicMessages => append_anthropic_round(body, round),
        Api::OpenAiChat => append_openai_chat_round(body, round),
        Api::OpenAiResponses => append_openai_responses_round(body, round),
    }
}

fn append_anthropic_round(body: &mut Value, round: &ToolRound) -> Result<()> {
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(InvalidFrame)?;

    let mut assistant_blocks = Vec::new();
    for block in &round.thinking {
        match block {
            PreservedThinkingBlock::AnthropicSigned {
                thinking,
                signature,
            } => assistant_blocks.push(json!({
                "type": "thinking",
                "thinking": thinking,
                "signature": signature,
            })),
            PreservedThinkingBlock::AnthropicRedacted { data } => assistant_blocks.push(json!({
                "type": "redacted_thinking",
                "data": data,
            })),
            PreservedThinkingBlock::OpenAiReasoningContent(_) => {}
        }
    }
    if !round.assistant_text.trim().is_empty() {
        assistant_blocks.push(json!({
            "type": "text",
            "text": round.assistant_text,
        }));
    }
    for call in &round.calls {
        assistant_blocks.push(json!({
            "type": "tool_use",
            "id": call.call_id,
            "name": call.name,
            "input": call.args,
        }));
    }
    if assistant_blocks.is_empty() {
        // Maintain Anthropic strict user/assistant alternation even if a round ended silently
        // before a steering instruction arrived.
        assistant_blocks.push(json!({
            "type": "text",
            "text": "(empty response)",
        }));
    }

    let mut user_blocks = Vec::with_capacity(round.results.len() + 1);
    for res in &round.results {
        if res.is_error {
            user_blocks.push(json!({
                "type": "tool_result",
                "tool_use_id": res.call_id,
                "content": res.content,
                "is_error": true,
            }));
        } else {
            user_blocks.push(json!({
                "type": "tool_result",
                "tool_use_id": res.call_id,
                "content": res.content,
            }));
        }
    }
    if let Some(steer) = &round.injected_steer {
        user_blocks.push(json!({
            "type": "text",
            "text": format_steering_instruction(steer),
        }));
    }

    messages.push(json!({
        "role": "assistant",
        "content": Value::Array(assistant_blocks),
    }));
    messages.push(json!({
        "role": "user",
        "content": Value::Array(user_blocks),
    }));
    Ok(())
}

fn append_openai_chat_round(body: &mut Value, round: &ToolRound) -> Result<()> {
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(InvalidFrame)?;

    let mut assistant = json!({
        "role": "assistant",
        "content": round.assistant_text,
    });
    let mut reasoning = String::new();
    for block in &round.thinking {
        if let PreservedThinkingBlock::OpenAiReasoningContent(text) = block {
            reasoning.push_str(text);
        }
    }
    if !reasoning.is_empty() {
        assistant["reasoning_content"] = Value::String(reasoning);
    }
    if !round.calls.is_empty() {
        let encoded_calls: Vec<Value> = round
            .calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.call_id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.args.to_string(),
                    },
                })
            })
            .collect();
        assistant["tool_calls"] = Value::Array(encoded_calls);
    }
    messages.push(assistant);

    for res in &round.results {
        messages.push(json!({
            "role": "tool",
            "tool_call_id": res.call_id,
            "content": res.content,
        }));
    }
    if let Some(steer) = &round.injected_steer {
        messages.push(json!({
            "role": "user",
            "content": format_steering_instruction(steer),
        }));
    }
    Ok(())
}

fn append_openai_responses_round(body: &mut Value, round: &ToolRound) -> Result<()> {
    let input = body.get_mut("input").ok_or(InvalidFrame)?;
    if let Value::String(existing) = input {
        let first = std::mem::take(existing);
        *input = json!([{"role": "user", "content": first}]);
    }
    let items = input.as_array_mut().ok_or(InvalidFrame)?;

    if !round.assistant_text.is_empty() {
        items.push(json!({
            "role": "assistant",
            "content": round.assistant_text,
        }));
    }
    for call in &round.calls {
        items.push(json!({
            "type": "function_call",
            "call_id": call.call_id,
            "name": call.name,
            "arguments": call.args.to_string(),
        }));
    }
    for res in &round.results {
        items.push(json!({
            "type": "function_call_output",
            "call_id": res.call_id,
            "output": res.content,
        }));
    }
    if let Some(steer) = &round.injected_steer {
        items.push(json!({
            "role": "user",
            "content": format_steering_instruction(steer),
        }));
    }
    Ok(())
}

impl DirectLlmBackend {
    /// Builds a structured HTTP request and strictly appends same-turn [`ToolRound`]s to the tail
    /// without mutating L0/L1/L2 prefix bytes. Fails closed with `TooLarge` above `FRAME` (256 KiB).
    pub fn request_structured_with_rounds(
        &self,
        prompt: &StructuredPrompt,
        rounds: &[ToolRound],
        redactor: &SecretRedactor,
    ) -> Result<HttpRequest> {
        prompt.validate(redactor)?;
        let mut req = self.request_structured(prompt)?;
        for round in rounds {
            append_tool_round_to_body(self.api, &mut req.body, round, redactor)?;
        }
        if self.api == Api::AnthropicMessages
            && crate::prompt::count_cache_control_breakpoints(&req.body) > 4
        {
            return Err(InvalidFrame);
        }
        if serde_json::to_vec(&req.body)
            .map_err(|_| InvalidFrame)?
            .len()
            > FRAME
        {
            return Err(TooLarge);
        }
        Ok(req)
    }
}
