use super::*;

impl<H: NativeHost> Run<'_, H> {
    pub(in crate::live::native) fn observe_read<'a>(
        &self,
        id: &Value,
        op: Option<&'static str>,
        paths: impl Iterator<Item = &'a Value>,
        failed: Option<bool>,
    ) {
        let Ok(key) = super::super::session::acp_identifier(id) else {
            return;
        };
        let targets = paths
            .take(65)
            .map(|p| {
                p.as_str()
                    .filter(|s| s.len() <= 4096)
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        self.host().on_telemetry(ReadTool {
            key: key.to_owned(),
            op,
            targets,
            failed,
        });
    }

    pub(in crate::live::native) fn read_paths(input: &Value) -> impl Iterator<Item = &Value> {
        super::super::session::NativeBinding::PATH_KEYS
            .split_ascii_whitespace()
            .filter_map(|k| input.get(k))
    }

    pub(in crate::live::native) fn observe_codex_telemetry(
        &self,
        v: &Value,
        active: &str,
        usage: &mut CodexUsage,
    ) {
        let p = &v["params"];
        let item = &p["item"];
        if v.get("id").is_none()
            && v["method"] == "item/completed"
            && p["threadId"] == self.id
            && p["turnId"] == active
            && item["type"] == "commandExecution"
            && matches!(
                item["status"].as_str(),
                Some("completed" | "failed" | "cancelled")
            )
        {
            let actions = item["commandActions"].as_array().filter(|actions| {
                actions
                    .iter()
                    .all(|a| matches!(a["type"].as_str(), Some("read" | "listFiles" | "search")))
            });
            let op = match actions
                .and_then(|a| a.first())
                .and_then(|a| a["type"].as_str())
            {
                Some("search") => Some("search"),
                Some("listFiles") => Some("list_dir"),
                Some("read") => Some("read_file"),
                _ => None,
            };
            self.observe_read(
                &item["id"],
                op,
                actions.into_iter().flatten().filter_map(|a| a.get("path")),
                Some(
                    item["status"] != "completed"
                        || item["exitCode"].as_i64().is_some_and(|n| n != 0)
                        || !item["error"].is_null(),
                ),
            );
        }
        if let Some(event) = usage.observe(v, &self.id, active) {
            if let Usage { .. } = &event
                && let Some(n) = usage.last_seen.and_then(|last| last.input)
            {
                self.host().on_telemetry(ContextUsed(n));
            }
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
        if matches!(
            u["sessionUpdate"].as_str(),
            Some("tool_call" | "tool_call_update")
        ) && (u["kind"].is_null() || matches!(u["kind"].as_str(), Some("read" | "search")))
        {
            let paths = Self::read_paths(&u["rawInput"]).chain(
                u["locations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|l| &l["path"]),
            );
            self.observe_read(
                &u["toolCallId"],
                match u["kind"].as_str() {
                    Some("search") => Some("search"),
                    Some("read") => Some("read_file"),
                    _ => None,
                },
                paths,
                match u["status"].as_str() {
                    Some("failed" | "cancelled") => Some(true),
                    Some("completed") => Some(
                        super::super::gemini::acp_failure(u, self.guard(), self.binding())
                            .is_some(),
                    ),
                    _ => None,
                },
            );
        }
        let event = match u["sessionUpdate"].as_str() {
            Some("agent_thought_chunk") => Some(Reasoning),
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
        let mut usage = CodexUsage::default();
        let mut v = json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"1",
            "tokenUsage":{"last":{"inputTokens":10,"cachedInputTokens":4,"outputTokens":8,
            "reasoningOutputTokens":2},"total":{"outputTokens":140}}}});
        let end = json!({"type":"turn.completed","usage":{"input_tokens":6,"cached_input_tokens":5,
            "output_tokens":3,"reasoning_output_tokens":1}});
        assert!(
            matches!(exec(&end), Some(Usage { counts, basis: Final, .. })
            if counts.normalize().total == Some(9))
        );
        assert!(usage.observe(&v, "t", "2").is_none());
        assert!(usage.observe(&v, "u", "1").is_none());
        assert!(
            matches!(usage.observe(&v,"t","1"), Some(Usage { counts, .. })
            if counts.normalize().uncached_input == Some(6) && counts.normalize().output_total == Some(8))
        );
        v = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
            "primary":{"usedPercent":33,"email":"private"},"account":"private","secondary":null}}});
        assert!(
            matches!(usage.observe(&v,"t","1"), Some(RateLimits { payload, .. })
            if payload == json!({"primary":{"usedPercent":33}}))
        );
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

    fn counts(i: u64, cache: u64, o: u64, r: u64) -> Value {
        json!({"inputTokens":i,"cachedInputTokens":cache,"outputTokens":o,"reasoningOutputTokens":r})
    }

    #[test]
    fn codex_resume_partial_duplicate_and_recovery() {
        let a = counts(12000, 2000, 150, 80);
        let b = counts(13000, 12000, 40, 10);
        let total = counts(25000, 14000, 190, 90);
        for prior in [0, 100000] {
            let mut state = CodexUsage::default();
            let mut observe = |last: &Value, total: Value| {
                let frame = json!({"method":"thread/tokenUsage/updated","params":{
                    "threadId":"t","turnId":"u","tokenUsage":{"last":last,"total":total}}});
                match state.observe(&frame, "t", "u") {
                    Some(Usage {
                        counts,
                        basis: Cumulative,
                        ..
                    }) => Some(counts),
                    _ => None,
                }
            };
            let warm = prior / 10;
            let first = counts(prior + 12000, warm + 2000, 150 + warm, 80 + warm / 2);
            assert_eq!(observe(&a, first.clone()), counters(&a));
            assert_eq!(observe(&a, first), None);
            assert_eq!(
                observe(
                    &b,
                    counts(prior + 25000, warm + 14000, 190 + warm, 90 + warm / 2)
                ),
                counters(&total)
            );
            assert_eq!(observe(&b, Value::Null), None);
            assert_eq!(
                observe(&a, json!({"outputTokens":340})),
                counters(&counts(37000, 16000, 340, 170))
            );
            assert_eq!(
                observe(
                    &a,
                    counts(prior + 37000, warm + 16000, 340 + warm, 170 + warm / 2)
                ),
                None
            );
            assert_eq!(
                observe(
                    &b,
                    counts(prior + 50000, warm + 28000, 380 + warm, 180 + warm / 2)
                ),
                counters(&counts(50000, 28000, 380, 180))
            );
        }
    }

    #[test]
    fn codex_seeded_steps_and_invalid_baseline_never_poison_the_turn() {
        let mut state = CodexUsage::default();
        let mut seed = 0x0411_0986_u32;
        let mut input = 0;
        let mut output = 0;
        assert!(
            state
                .step(&json!({"last":counts(8,1,2,1),"total":counts(9,8,3,1)}))
                .is_none()
        );
        for i in 1..=96 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = u64::from(seed % 4096) + i;
            input += n;
            output += i;
            let total = if i % 3 == 1 {
                json!({"outputTokens":output})
            } else {
                counts(9000 + input, 0, output, 0)
            };
            let u = json!({"last":counts(n,0,i,0),"total":total});
            assert_eq!(state.step(&u), counters(&counts(input, 0, output, 0)));
            assert_eq!(state.step(&u), None);
            assert!(
                state
                    .step(&json!({"last":counts(u64::MAX,0,1,0)}))
                    .is_none()
            );
        }
    }

    #[test]
    fn acp_high_water_and_claude_delta_keep_inclusion_semantics() {
        let mut acp = AcpUsage::default();
        let mut emit = |v: Value| match acp_usage(&v) {
            Some(Payload::Usage { counts, .. }) => acp.observe(counts),
            _ => None,
        };
        assert!(emit(counts(100, 10, 20, 8)).is_some());
        assert!(emit(counts(105, 90, 21, 9)).is_none());
        assert!(emit(counts(110, 10, 19, 7)).is_none());
        assert!(
            emit(json!({"input":120,"output":25,"cache":{"read":15},"thoughtTokens":10})).is_none()
        );
        assert!(emit(counts(140, 30, 28, 9)).is_some());
        let mut claude = ClaudeUsage::default();
        let _ = claude.observe(
            &json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"usage":{"input_tokens":5,"output_tokens":1,"reasoning_output_tokens":2}}}}),
        );
        assert!(
            matches!(claude.observe(&json!({"type":"stream_event","event":{
            "type":"message_delta","usage":{"output_tokens":2}}})), Some(Usage {counts,..})
            if counts.output==Some(2) && counts.reasoning.is_none())
        );
        let mut claude = ClaudeUsage::default();
        let _ = claude.observe(
            &json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"usage":{"input_tokens":3,"output_tokens":9}}}}),
        );
        assert!(
            matches!(claude.observe(&json!({"type":"stream_event","event":{
            "type":"message_delta","usage":{"output_tokens":2}}})), Some(Usage { counts, .. }) if counts.output == Some(9))
        );
    }
}
