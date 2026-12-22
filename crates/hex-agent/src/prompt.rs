//! Four-layer prompt cache contract and vendor wire mapping (W32B2 §3.2).
use super::*;
use AgentError::{Denied, InvalidFrame, TooLarge};
use serde_json::json;
use std::collections::HashSet;

const MAX_ANTHROPIC_CACHE_BREAKPOINTS: usize = 4;
const CONVERSATION_SUMMARY_HEADER: &str = "[Conversation summary]\n";
const CONVERSATION_CONTEXT_ANCHOR: &str = "[Conversation context]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptTurnRole {
    User,
    Assistant,
}

impl PromptTurnRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptTurn {
    pub role: PromptTurnRole,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuredPrompt {
    pub l0_system: String,
    pub l1_workspace_memory: Option<String>,
    pub l2_compaction_summary: Option<String>,
    pub l2_turns: Vec<PromptTurn>,
    pub l3_user_input: String,
    /// Populated by upper layers only when the target endpoint is confirmed to support
    /// OpenAI `prompt_cache_key` (0-PII 64-hex). Omitted on the wire whenever `None`.
    pub prompt_cache_key: Option<String>,
}

pub struct StructuredDirectLlm {
    pub backend: DirectLlmBackend,
    pub prompt: StructuredPrompt,
}

impl StructuredPrompt {
    /// Fail-closed Tier-1 validation over every prompt layer plus total `FRAME` byte cap.
    pub fn validate(&self, redactor: &SecretRedactor) -> Result<()> {
        let valid_opt = |opt: Option<&str>| {
            opt.is_none_or(|s| s.is_empty() || clean_conversation_text(s, redactor))
        };
        if !clean_conversation_text(&self.l3_user_input, redactor)
            || !valid_opt(Some(&self.l0_system))
            || !valid_opt(self.l1_workspace_memory.as_deref())
            || !valid_opt(self.l2_compaction_summary.as_deref())
            || self
                .l2_turns
                .iter()
                .any(|t| !clean_conversation_text(&t.content, redactor))
        {
            return Err(Denied);
        }
        if let Some(key) = &self.prompt_cache_key
            && !valid_prompt_cache_key(key, redactor)
        {
            return Err(Denied);
        }
        let serialized_len = json!({
            "l0": &self.l0_system,
            "l1": &self.l1_workspace_memory,
            "l2_summary": &self.l2_compaction_summary,
            "l2_turns": self.l2_turns.iter().map(|t| &t.content).collect::<Vec<_>>(),
            "l3": &self.l3_user_input,
            "key": &self.prompt_cache_key,
        })
        .to_string()
        .len();
        if serialized_len > FRAME {
            return Err(TooLarge);
        }
        Ok(())
    }

    /// Project a verified `HandoffCapsule` into the 4-layer cache-friendly layout:
    /// L0 (`constraints[0]` + real non-placeholder `soul_markdown`),
    /// L1 (`constraints[1..]` + `<<< >>>` fenced `memory_snippets`),
    /// L2 (`timeline_digest` + `decisions` + natural Markdown `completed_tool_receipts`),
    /// and L3 (`goal`).
    pub fn from_capsule(capsule: &HandoffCapsule, redactor: &SecretRedactor) -> Result<Self> {
        crate::draft::validate_capsule(capsule, redactor)?;
        let identity = &capsule.identity_header;
        let real_soul = (!hex_core::is_placeholder_soul(&identity.soul_markdown))
            .then_some(identity.soul_markdown.as_str())
            .filter(|s| !s.trim().is_empty());

        let l0_system = capsule
            .constraints
            .first()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .chain(real_soul)
            .collect::<Vec<_>>()
            .join("\n\n");

        let mut l1_parts: Vec<String> = capsule
            .constraints
            .iter()
            .skip(1)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect();
        if let Some(fenced_mem) = hex_core::format_fenced_memory(&identity.memory_snippets) {
            l1_parts.push(fenced_mem);
        }
        let l1_workspace_memory = (!l1_parts.is_empty()).then(|| l1_parts.join("\n\n"));

        let mut l2_parts: Vec<String> = std::iter::once(&capsule.timeline_digest)
            .chain(&capsule.decisions)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect();
        let receipt_pairs: Vec<(String, String)> = capsule
            .completed_tool_receipts
            .iter()
            .map(|r| (r.tool_name.clone(), r.summary.clone()))
            .collect();
        if let Some(receipts_md) = hex_core::format_completed_receipts(&receipt_pairs) {
            l2_parts.push(receipts_md);
        }
        let l2_compaction_summary = (!l2_parts.is_empty()).then(|| l2_parts.join("\n\n"));

        let prompt = Self {
            l0_system,
            l1_workspace_memory,
            l2_compaction_summary,
            l2_turns: Vec::new(),
            l3_user_input: capsule.goal.clone(),
            prompt_cache_key: None,
        };
        prompt.validate(redactor)?;
        Ok(prompt)
    }
}

impl AgentDriver for StructuredDirectLlm {
    fn model(&self) -> Option<&str> {
        Some(&self.backend.model)
    }
    fn mode(&self) -> Mode {
        Mode::HostMediated
    }
    fn open(&self, spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Session> {
        if spec.credential_ref.is_none() {
            return Err(Denied);
        }
        self.prompt.validate(host.redactor())?;
        let req = self.backend.request_structured(&self.prompt)?;
        Session::start(
            spec,
            host,
            Protocol::Api(Box::new(ApiStream::new(
                self.backend.api,
                &self.backend.tools,
            ))),
            Some(Outbound::Http(req)),
        )
    }
}

impl DirectLlmBackend {
    pub fn request_structured(&self, prompt: &StructuredPrompt) -> Result<HttpRequest> {
        if self.max_tokens == 0 || self.model.is_empty() || prompt.l3_user_input.trim().is_empty() {
            return Err(InvalidFrame);
        }
        let (endpoint, body) = match self.api {
            Api::AnthropicMessages => (
                "https://api.anthropic.com/v1/messages",
                self.build_anthropic_body(prompt)?,
            ),
            Api::OpenAiResponses => (
                "https://api.openai.com/v1/responses",
                self.build_openai_responses_body(prompt)?,
            ),
            Api::OpenAiChat => (
                "https://api.openai.com/v1/chat/completions",
                self.build_openai_chat_body(prompt)?,
            ),
        };
        if self.api == Api::AnthropicMessages
            && count_cache_control_breakpoints(&body) > MAX_ANTHROPIC_CACHE_BREAKPOINTS
        {
            return Err(InvalidFrame);
        }
        if body.to_string().len() > FRAME {
            return Err(TooLarge);
        }
        Ok(HttpRequest {
            method: "POST",
            endpoint,
            headers: self.api.headers(),
            body,
        })
    }

    fn build_anthropic_body(&self, prompt: &StructuredPrompt) -> Result<Value> {
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "max_tokens": self.max_tokens,
            "messages": build_anthropic_messages(prompt),
        });
        if let Some(system_blocks) = build_anthropic_system(prompt) {
            body["system"] = Value::Array(system_blocks);
        }
        if let Some(tools) = encode_tools(Api::AnthropicMessages, &self.tools, true)? {
            body["tools"] = tools;
        }
        Ok(body)
    }

    fn build_openai_responses_body(&self, prompt: &StructuredPrompt) -> Result<Value> {
        let mut input = build_openai_l2_messages(prompt);
        input.push(json!({"role": "user", "content": prompt.l3_user_input}));
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "max_output_tokens": self.max_tokens,
            "input": Value::Array(input),
        });
        if let Some(instructions) = join_system_layers(prompt) {
            body["instructions"] = Value::String(instructions);
        }
        if let Some(key) = &prompt.prompt_cache_key {
            body["prompt_cache_key"] = Value::String(key.clone());
        }
        if let Some(tools) = encode_tools(Api::OpenAiResponses, &self.tools, false)? {
            body["tools"] = tools;
        }
        Ok(body)
    }

    fn build_openai_chat_body(&self, prompt: &StructuredPrompt) -> Result<Value> {
        let mut messages = Vec::new();
        if let Some(system_text) = join_system_layers(prompt) {
            messages.push(json!({"role": "system", "content": system_text}));
        }
        messages.extend(build_openai_l2_messages(prompt));
        messages.push(json!({"role": "user", "content": prompt.l3_user_input}));
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "stream_options": {"include_usage": true},
            "max_tokens": self.max_tokens,
            "messages": Value::Array(messages),
        });
        // W32B2 §3.2 / §7: Strict third-party OpenAI-compatible gateways (vLLM/Ollama/proxies)
        // reject unknown `prompt_cache_key` with HTTP 400. Emit strictly when upper layer opts in.
        if let Some(key) = &prompt.prompt_cache_key {
            body["prompt_cache_key"] = Value::String(key.clone());
        }
        if let Some(tools) = encode_tools(Api::OpenAiChat, &self.tools, false)? {
            body["tools"] = tools;
        }
        Ok(body)
    }
}

/// Deterministically sort tools by `t.name` across all vendors so L0 prefix bytes stay stable.
pub(crate) fn encode_tools(
    api: Api,
    tools: &[ToolDefinition],
    mark_last_ephemeral: bool,
) -> Result<Option<Value>> {
    if tools.is_empty() {
        return Ok(None);
    }
    let mut names = HashSet::with_capacity(tools.len());
    let mut ordered: Vec<&ToolDefinition> = Vec::with_capacity(tools.len());
    for tool in tools {
        if tool.schema["type"] != "object"
            || tool.name.is_empty()
            || !names.insert(tool.name.as_str())
        {
            return Err(InvalidFrame);
        }
        ordered.push(tool);
    }
    ordered.sort_by(|a, b| a.name.cmp(&b.name));
    let mut encoded: Vec<Value> = ordered
        .into_iter()
        .map(|t| match api {
            Api::OpenAiResponses => {
                json!({"type": "function", "name": t.name, "parameters": t.schema})
            }
            Api::OpenAiChat => {
                json!({"type": "function", "function": {"name": t.name, "parameters": t.schema}})
            }
            Api::AnthropicMessages => json!({"name": t.name, "input_schema": t.schema}),
        })
        .collect();
    if mark_last_ephemeral
        && api == Api::AnthropicMessages
        && let Some(last) = encoded.last_mut()
    {
        last["cache_control"] = json!({"type": "ephemeral"});
    }
    Ok(Some(Value::Array(encoded)))
}

fn text_block(text: &str, cached: bool) -> Value {
    if cached {
        json!({"type": "text", "text": text, "cache_control": {"type": "ephemeral"}})
    } else {
        json!({"type": "text", "text": text})
    }
}

fn system_layers(prompt: &StructuredPrompt) -> (Option<&str>, Option<&str>) {
    let l0 = (!prompt.l0_system.is_empty()).then_some(prompt.l0_system.as_str());
    let l1 = prompt
        .l1_workspace_memory
        .as_deref()
        .filter(|s| !s.is_empty());
    (l0, l1)
}

fn join_system_layers(prompt: &StructuredPrompt) -> Option<String> {
    match system_layers(prompt) {
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
        (Some(a), None) => Some(a.to_owned()),
        (None, Some(b)) => Some(b.to_owned()),
        (None, None) => None,
    }
}

fn build_anthropic_system(prompt: &StructuredPrompt) -> Option<Vec<Value>> {
    match system_layers(prompt) {
        (Some(a), Some(b)) => Some(vec![text_block(a, false), text_block(b, true)]),
        (Some(a), None) => Some(vec![text_block(a, true)]),
        (None, Some(b)) => Some(vec![text_block(b, true)]),
        (None, None) => None,
    }
}

fn l2_summary_text(prompt: &StructuredPrompt) -> Option<String> {
    prompt
        .l2_compaction_summary
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|summary| format!("{CONVERSATION_SUMMARY_HEADER}{summary}"))
}

fn build_openai_l2_messages(prompt: &StructuredPrompt) -> Vec<Value> {
    let mut messages = Vec::new();
    if let Some(summary) = l2_summary_text(prompt) {
        messages.push(json!({"role": "user", "content": summary}));
    }
    for turn in &prompt.l2_turns {
        messages.push(json!({"role": turn.role.as_str(), "content": turn.content}));
    }
    messages
}

fn build_anthropic_messages(prompt: &StructuredPrompt) -> Value {
    let mut l2_msgs: Vec<(PromptTurnRole, String)> = Vec::new();
    if let Some(summary) = l2_summary_text(prompt) {
        l2_msgs.push((PromptTurnRole::User, summary));
    }
    for turn in &prompt.l2_turns {
        if l2_msgs.is_empty() && turn.role == PromptTurnRole::Assistant {
            l2_msgs.push((PromptTurnRole::User, CONVERSATION_CONTEXT_ANCHOR.to_owned()));
        }
        if let Some((last_role, last_content)) = l2_msgs.last_mut()
            && *last_role == turn.role
        {
            last_content.push_str("\n\n");
            last_content.push_str(&turn.content);
        } else {
            l2_msgs.push((turn.role, turn.content.clone()));
        }
    }

    let Some((last_role, last_text)) = l2_msgs.pop() else {
        return json!([{"role": "user", "content": prompt.l3_user_input}]);
    };

    let mark_l2_tail = prompt.l2_turns.len() >= 2;
    let mut messages: Vec<Value> = l2_msgs
        .into_iter()
        .map(|(role, content)| json!({"role": role.as_str(), "content": content}))
        .collect();

    match last_role {
        PromptTurnRole::Assistant => {
            let content = if mark_l2_tail {
                Value::Array(vec![text_block(&last_text, true)])
            } else {
                Value::String(last_text)
            };
            messages.push(json!({"role": "assistant", "content": content}));
            messages.push(json!({"role": "user", "content": prompt.l3_user_input}));
        }
        PromptTurnRole::User => {
            // Merge trailing L2 user turn and volatile L3 input into one user message with
            // distinct blocks so Anthropic alternation holds while L2 carries the breakpoint.
            messages.push(json!({
                "role": "user",
                "content": [
                    text_block(&last_text, mark_l2_tail),
                    text_block(&prompt.l3_user_input, false),
                ],
            }));
        }
    }
    Value::Array(messages)
}

pub(crate) fn count_cache_control_breakpoints(v: &Value) -> usize {
    match v {
        Value::Object(map) => {
            usize::from(map.contains_key("cache_control"))
                + map
                    .values()
                    .map(count_cache_control_breakpoints)
                    .sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_cache_control_breakpoints).sum(),
        _ => 0,
    }
}

fn valid_prompt_cache_key(key: &str, redactor: &SecretRedactor) -> bool {
    // Contract §3.2 canonical form is a 64-char lowercase hex SHA-256 digest (0 PII).
    // Random 64-hex digests trigger `SecretRedactor`'s high-entropy hex detector, so canonical
    // 64-hex keys are accepted directly while non-canonical keys pass full Tier-2 hygiene.
    if key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return true;
    }
    key.len() <= 128
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && clean_metadata_field(key, redactor)
}
