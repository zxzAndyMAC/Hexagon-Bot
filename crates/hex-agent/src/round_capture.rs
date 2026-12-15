//! Strictly in-process memory accumulator for one HTTP streaming round (`ApiStream`).
//!
//! Captures Anthropic signed thinking (`thinking_delta` + `signature_delta`), `redacted_thinking`,
//! DeepSeek `reasoning_content`, assistant text, and completed tool calls without ever exposing
//! signatures or redacted blobs via `Payload::ThinkingDelta`.
use super::*;
use AgentError::{InvalidFrame, TooLarge};
use std::collections::BTreeMap;

const MAX_THINKING_BYTES: usize = 1024 * 1024;
const MAX_THINKING_BLOCKS: usize = 64;

#[derive(Default)]
struct AnthropicThinkingBuilder {
    thinking: String,
    signature: String,
}

#[derive(Default)]
pub(crate) struct RoundAccumulator {
    thinking_bytes: usize,
    anthropic_active_thinking: BTreeMap<u64, AnthropicThinkingBuilder>,
    anthropic_thinking: BTreeMap<u64, PreservedThinkingBlock>,
    anthropic_text_blocks: BTreeMap<u64, String>,
    openai_text: String,
    openai_reasoning: String,
    responses_items: BTreeMap<String, String>,
    responses_item_order: Vec<String>,
    calls: Vec<ToolCallRecord>,
}

impl RoundAccumulator {
    fn add_thinking_bytes(&mut self, n: usize) -> Result<()> {
        let next = self.thinking_bytes.checked_add(n).ok_or(TooLarge)?;
        if next > MAX_THINKING_BYTES {
            return Err(TooLarge);
        }
        self.thinking_bytes = next;
        Ok(())
    }

    fn total_anthropic_blocks(&self) -> usize {
        self.anthropic_active_thinking
            .len()
            .saturating_add(self.anthropic_thinking.len())
    }

    pub(crate) fn start_anthropic_thinking(
        &mut self,
        idx: u64,
        thinking: &str,
        signature: &str,
    ) -> Result<()> {
        if self.total_anthropic_blocks() >= MAX_THINKING_BLOCKS {
            return Err(InvalidFrame);
        }
        self.add_thinking_bytes(thinking.len().saturating_add(signature.len()))?;
        self.anthropic_active_thinking.insert(
            idx,
            AnthropicThinkingBuilder {
                thinking: thinking.to_owned(),
                signature: signature.to_owned(),
            },
        );
        Ok(())
    }

    pub(crate) fn push_anthropic_thinking_delta(&mut self, idx: u64, delta: &str) -> Result<()> {
        if !self.anthropic_active_thinking.contains_key(&idx)
            && self.total_anthropic_blocks() >= MAX_THINKING_BLOCKS
        {
            return Err(InvalidFrame);
        }
        self.add_thinking_bytes(delta.len())?;
        self.anthropic_active_thinking
            .entry(idx)
            .or_default()
            .thinking
            .push_str(delta);
        Ok(())
    }

    pub(crate) fn push_anthropic_signature_delta(&mut self, idx: u64, sig: &str) -> Result<()> {
        if !self.anthropic_active_thinking.contains_key(&idx)
            && self.total_anthropic_blocks() >= MAX_THINKING_BLOCKS
        {
            return Err(InvalidFrame);
        }
        self.add_thinking_bytes(sig.len())?;
        self.anthropic_active_thinking
            .entry(idx)
            .or_default()
            .signature
            .push_str(sig);
        Ok(())
    }

    pub(crate) fn push_anthropic_redacted(&mut self, idx: u64, data: String) -> Result<()> {
        if data.is_empty() || self.total_anthropic_blocks() >= MAX_THINKING_BLOCKS {
            return Err(InvalidFrame);
        }
        self.add_thinking_bytes(data.len())?;
        self.anthropic_thinking
            .insert(idx, PreservedThinkingBlock::AnthropicRedacted { data });
        Ok(())
    }

    pub(crate) fn finish_anthropic_thinking(&mut self, idx: u64) {
        if let Some(block) = self.anthropic_active_thinking.remove(&idx)
            && !block.signature.is_empty()
        {
            self.anthropic_thinking.insert(
                idx,
                PreservedThinkingBlock::AnthropicSigned {
                    thinking: block.thinking,
                    signature: block.signature,
                },
            );
        }
    }

    pub(crate) fn push_anthropic_text(&mut self, idx: u64, text: &str) {
        self.anthropic_text_blocks
            .entry(idx)
            .or_default()
            .push_str(text);
    }

    pub(crate) fn push_openai_reasoning(&mut self, delta: &str) -> Result<()> {
        self.add_thinking_bytes(delta.len())?;
        self.openai_reasoning.push_str(delta);
        Ok(())
    }

    pub(crate) fn push_openai_text(&mut self, delta: &str) {
        self.openai_text.push_str(delta);
    }

    pub(crate) fn push_responses_delta(&mut self, item_id: &str, delta: &str) {
        if !self.responses_items.contains_key(item_id) {
            self.responses_item_order.push(item_id.to_owned());
        }
        self.responses_items
            .entry(item_id.to_owned())
            .or_default()
            .push_str(delta);
    }

    pub(crate) fn push_responses_snapshot(&mut self, item_id: &str, text: &str) {
        if !self.responses_items.contains_key(item_id) {
            self.responses_item_order.push(item_id.to_owned());
        }
        self.responses_items
            .insert(item_id.to_owned(), text.to_owned());
    }

    pub(crate) fn record_call(&mut self, call_id: &str, name: &str, args: &Value) {
        self.calls.push(ToolCallRecord {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            args: args.clone(),
        });
    }

    pub(crate) fn take_capture(&mut self, api: Api) -> TurnRoundCapture {
        let mut acc = std::mem::take(self);
        match api {
            Api::AnthropicMessages => {
                for (idx, block) in acc.anthropic_active_thinking {
                    if !block.signature.is_empty() {
                        acc.anthropic_thinking.entry(idx).or_insert(
                            PreservedThinkingBlock::AnthropicSigned {
                                thinking: block.thinking,
                                signature: block.signature,
                            },
                        );
                    }
                }
                let mut assistant_text = String::new();
                for block in acc.anthropic_text_blocks.into_values() {
                    assistant_text.push_str(&block);
                }
                TurnRoundCapture {
                    assistant_text,
                    thinking: acc.anthropic_thinking.into_values().collect(),
                    calls: acc.calls,
                }
            }
            Api::OpenAiChat => {
                let thinking = if acc.openai_reasoning.is_empty() {
                    Vec::new()
                } else {
                    vec![PreservedThinkingBlock::OpenAiReasoningContent(
                        acc.openai_reasoning,
                    )]
                };
                TurnRoundCapture {
                    assistant_text: acc.openai_text,
                    thinking,
                    calls: acc.calls,
                }
            }
            Api::OpenAiResponses => {
                let mut assistant_text = String::new();
                for id in acc.responses_item_order {
                    if let Some(chunk) = acc.responses_items.remove(&id) {
                        assistant_text.push_str(&chunk);
                    }
                }
                TurnRoundCapture {
                    assistant_text,
                    thinking: Vec::new(),
                    calls: acc.calls,
                }
            }
        }
    }
}
