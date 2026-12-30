use super::*;

impl<H: NativeHost> Run<'_, H> {
    pub(in crate::live::native) fn observe_codex_telemetry(&self, v: &Value, active: &str) {
        if let Some(event) = codex(v, &self.id, active) {
            self.host().on_telemetry(event);
        }
    }

    pub(in crate::live::native) fn observe_exec_telemetry(&self, v: &Value) {
        if let Some(event) = exec(v) {
            self.host().on_telemetry(event);
        }
    }

    pub(in crate::live::native) fn observe_acp_phase(&self, v: &Value) {
        let p = &v["params"];
        if v["method"] != "session/update" || p["sessionId"] != self.id || v.get("id").is_some() {
            return;
        }
        let u = &p["update"];
        let event = match u["sessionUpdate"].as_str() {
            Some("agent_thought_chunk") => Some(Generation),
            Some("tool_call" | "tool_call_update") => tool(
                &u["toolCallId"],
                !matches!(
                    u["status"].as_str(),
                    Some("completed" | "failed" | "cancelled")
                ),
            ),
            _ => None,
        };
        if let Some(ev) = event {
            self.host().on_telemetry(ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_filters_other_turns_and_private_fields() {
        let mut v = json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"1",
            "tokenUsage":{"last":{"inputTokens":10,"cachedInputTokens":4,"outputTokens":8,
            "reasoningOutputTokens":2},"total":{"outputTokens":140}}}});
        let end = json!({"type":"turn.completed","usage":{"input_tokens":6,"cached_input_tokens":5,
            "output_tokens":3,"reasoning_output_tokens":1}});
        assert!(
            matches!(exec(&end), Some(Usage { counts, basis: Final, .. })
            if counts.normalize().total == Some(9))
        );
        assert!(codex(&v, "t", "2").is_none());
        assert!(codex(&v, "u", "1").is_none());
        assert!(matches!(codex(&v,"t","1"), Some(Usage { counts, .. })
            if counts.normalize().uncached_input == Some(6) && counts.normalize().output_total == Some(8)));
        v = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
            "primary":{"usedPercent":33,"email":"private"},"account":"private","secondary":null}}});
        assert!(matches!(codex(&v,"t","1"), Some(RateLimits { payload, .. })
            if payload == json!({"primary":{"usedPercent":33}})));
    }

    #[test]
    fn claude_delta_preserves_cache_and_result_replaces_totals() {
        let mut state = ClaudeUsage::default();
        let _ = state.observe(
            &json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"usage":{"input_tokens":5,"cache_read_input_tokens":8,"output_tokens":1}}}}),
        );
        let delta = json!({"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":7}}});
        for _ in 0..2 {
            assert!(matches!(state.observe(&delta), Some(Usage { counts, .. })
                if counts.normalize().total == Some(20)));
        }
        assert!(
            matches!(state.observe(&json!({"type":"result","usage":{"input_tokens":5,"output_tokens":7}})),
            Some(Usage { counts, basis: Final, .. }) if counts.output == Some(7))
        );
    }
}
