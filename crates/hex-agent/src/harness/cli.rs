use super::*;
use AgentError::InvalidFrame;

impl CliVersion {
    fn provider(self) -> Provider {
        match self {
            Self::ClaudeStreamV1 => Provider::Claude,
            Self::CodexExecV1 => Provider::OpenAi,
            Self::GeminiStreamV1 => Provider::Gemini,
        }
    }
    pub(crate) fn receive(
        self,
        v: &Value,
        h: &mut Harness,
        guard: &SecretRedactor,
    ) -> Result<Vec<Payload>> {
        use Payload::*;
        let mut out = vec![];
        let event = v["type"].as_str().ok_or(InvalidFrame)?;
        let fail = || {
            Terminal(Stop::Failed(structured(
                self.provider(),
                v["status"]
                    .as_u64()
                    .and_then(|n| n.try_into().ok())
                    .unwrap_or_default(),
                &v["error"],
                None,
            )))
        };
        match (self, event) {
            (Self::ClaudeStreamV1, "stream_event" | "assistant" | "user") => {
                h.claude(v, event, guard, &mut out)?
            }
            (Self::ClaudeStreamV1, "result") => {
                if v["usage"].is_object() {
                    out.push(usage(&v["usage"], hex_core::CounterBasis::Final))
                }
                if v["is_error"] == false && v["subtype"] == "success" {
                    if let Some(s) = v["result"].as_str() {
                        out.push(Snapshot("assistant".into(), s.into()))
                    }
                    out.push(Terminal(Stop::Completed))
                } else {
                    out.push(fail())
                }
            }
            (Self::CodexExecV1, "item.started" | "item.updated" | "item.completed") => {
                let item = &v["item"];
                let id = string(&item["id"])?;
                match item["type"].as_str() {
                    Some("agent_message") => out.push(Snapshot(id, string(&item["text"])?)),
                    Some("reasoning") => {
                        if let Some(text) = item["text"].as_str() {
                            h.thought(id, text, true, guard, &mut out)?
                        }
                    }
                    Some(
                        kind @ ("command_execution" | "file_change" | "mcp_tool_call"
                        | "web_search" | "tool_call" | "dynamic_tool_call"),
                    ) => h.codex(item, kind, event, guard, &mut out)?,
                    _ => {}
                }
            }
            (Self::CodexExecV1, "turn.completed") => {
                if v["usage"].is_object() {
                    out.push(usage(&v["usage"], hex_core::CounterBasis::Final))
                }
                out.push(Terminal(Stop::Completed))
            }
            (Self::CodexExecV1, "turn.failed") => out.push(fail()),
            (Self::GeminiStreamV1, "message") if v["role"] == "assistant" => {
                let s = string(&v["content"])?;
                out.push(if v["delta"] == true {
                    Delta("assistant".into(), s)
                } else {
                    Snapshot("assistant".into(), s)
                })
            }
            (Self::GeminiStreamV1, "tool_use" | "tool_result") => {
                let phase = if event == "tool_use" {
                    ToolPhase::Started
                } else if v["status"] == "success" && v["error"].is_null() {
                    ToolPhase::Completed
                } else {
                    ToolPhase::Failed
                };
                out.extend(h.tool(
                    &v["tool_id"],
                    v["tool_name"].as_str().unwrap_or_default(),
                    &v["parameters"],
                    Some(v),
                    phase,
                    guard,
                )?)
            }
            (Self::GeminiStreamV1, "result") => {
                if v["stats"].is_object() {
                    out.push(gemini_cli_usage(&v["stats"], hex_core::CounterBasis::Final))
                }
                out.push(if v["status"] == "success" {
                    Terminal(Stop::Completed)
                } else {
                    fail()
                })
            }
            (_, "error") if v["severity"] != "warning" => out.push(fail()),
            _ => {}
        }
        Ok(out)
    }
}

fn gemini_cli_usage(stats: &Value, basis: hex_core::CounterBasis) -> Payload {
    let mut payload = usage(stats, basis);
    if let Payload::Usage { counts, .. } = &mut payload
        && counts.cache_read.is_none()
        && let Some(cached) = stats["cached"]
            .as_u64()
            .or_else(|| stats["cached_tokens"].as_u64())
            .or_else(|| stats["cachedContentTokenCount"].as_u64())
            .or_else(|| stats["cached_content_token_count"].as_u64())
    {
        counts.cache_read = Some(cached);
        counts.cache_read_included_in_input = true;
    }
    payload
}

impl Harness {
    fn tool(
        &mut self,
        id: &Value,
        name: &str,
        input: &Value,
        result: Option<&Value>,
        phase: ToolPhase,
        guard: &SecretRedactor,
    ) -> Result<Option<Payload>> {
        self.tool_layers(id, name, (input, None, result), phase, guard)
    }

    fn tool_layers(
        &mut self,
        id: &Value,
        name: &str,
        (input, item, result): (&Value, Option<&Value>, Option<&Value>),
        phase: ToolPhase,
        guard: &SecretRedactor,
    ) -> Result<Option<Payload>> {
        let Some(id) = self.active(id, guard)? else {
            return Ok(None);
        };
        let argument = path(input)?;
        let outer = item.map(path).transpose()?.flatten();
        let target = result.map(path).transpose()?.flatten();
        let args = item.filter(|_| !input.is_object()).unwrap_or(input);
        let mut detail = classify(name, args, argument.or(outer), guard);
        let argument = argument.map(identity);
        let outer = outer.map(identity);
        let target = target.map(identity);
        let mut key = match detail {
            Some(ToolDetail::FileEdit { .. }) => argument.or(outer),
            _ => None,
        };
        if let Some(Call::Single(old @ ToolDetail::FileEdit { .. }, Scope::One(previous))) =
            self.calls.get(id)
            && (detail.is_none() || key == Some(*previous) || (item.is_some() && key.is_some()))
        {
            detail = Some(old.clone());
            key = Some(*previous);
        }
        if let (Some(ToolDetail::FileEdit { diff: summary, .. }), Some(key)) = (&mut detail, key) {
            // A pathless Codex patch is ambiguous if any layer names a different file.
            let layers = [(target, result), (outer, item), (argument, Some(input))];
            let unscoped = if item.is_some() {
                layers.iter().all(|(p, _)| p.is_none_or(|p| p == key))
            } else {
                argument.is_none_or(|p| p == key)
            };
            for (scope, material) in layers {
                if let Some(value) = material
                    && scope.map_or(unscoped, |p| p == key)
                    && let Some(patch) = diff(value, guard)
                {
                    *summary = Some(patch);
                    break;
                }
            }
        }
        let file = key.map_or(Scope::Unset, Scope::One);
        let output = result.or(item).unwrap_or(input);
        self.record(id, detail, output, phase, guard, file)
            .map(Some)
    }

    fn partial(&mut self, v: &Value, guard: &SecretRedactor, out: &mut Vec<Payload>) -> Result<()> {
        let e = &v["event"];
        let index = e["index"].as_u64().unwrap_or(0);
        let d = &e["delta"];
        if e["type"] == "message_start" {
            self.message = e["message"]["id"].as_str().unwrap_or_default().into();
        } else if d["type"] == "text_delta" {
            out.push(Payload::Delta("assistant".into(), string(&d["text"])?))
        } else if d["type"] == "thinking_delta" {
            self.thought(
                format!("{}:{index}", self.message),
                d["thinking"].as_str().ok_or(InvalidFrame)?,
                false,
                guard,
                out,
            )?
        } else if e["type"] == "content_block_start" {
            let b = &e["content_block"];
            if b["type"] == "tool_use" {
                out.extend(self.tool(
                    &b["id"],
                    b["name"].as_str().unwrap_or_default(),
                    &b["input"],
                    Some(&Value::Null),
                    ToolPhase::Started,
                    guard,
                )?);
            } else if b["type"] == "thinking"
                && let Some(s) = b["thinking"].as_str()
            {
                self.thought(format!("{}:{index}", self.message), s, true, guard, out)?
            }
        }
        Ok(())
    }

    fn claude(
        &mut self,
        v: &Value,
        event: &str,
        guard: &SecretRedactor,
        out: &mut Vec<Payload>,
    ) -> Result<()> {
        let message = &v["message"];
        if event == "stream_event" {
            return self.partial(v, guard, out);
        }
        let mut text = String::new();
        let Some(blocks) = message["content"].as_array() else {
            return if event == "user" {
                Ok(())
            } else {
                Err(InvalidFrame)
            };
        };
        for (index, b) in blocks.iter().enumerate() {
            match (event, b["type"].as_str()) {
                ("assistant", Some("text")) => text += &string(&b["text"])?,
                ("assistant", Some("thinking")) => {
                    let id = message["id"].as_str().unwrap_or(&self.message);
                    let key = format!("{id}:{index}");
                    self.thought(
                        key,
                        b["thinking"].as_str().ok_or(InvalidFrame)?,
                        true,
                        guard,
                        out,
                    )?
                }
                ("assistant", Some("tool_use")) => out.extend(self.tool(
                    &b["id"],
                    b["name"].as_str().unwrap_or_default(),
                    &b["input"],
                    Some(&Value::Null),
                    ToolPhase::Started,
                    guard,
                )?),
                ("user", Some("tool_result")) => {
                    let phase = if b["is_error"] == true {
                        ToolPhase::Failed
                    } else {
                        ToolPhase::Completed
                    };
                    let result = v.get("tool_use_result").filter(|r| r.is_object());
                    out.extend(self.tool(&b["tool_use_id"], "", b, result, phase, guard)?)
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            out.push(Payload::Snapshot("assistant".into(), text))
        }
        Ok(())
    }

    fn codex(
        &mut self,
        item: &Value,
        kind: &str,
        event: &str,
        guard: &SecretRedactor,
        out: &mut Vec<Payload>,
    ) -> Result<()> {
        let phase = match item["status"].as_str() {
            Some("failed" | "declined" | "cancelled") => ToolPhase::Failed,
            _ if !item["error"].is_null() => ToolPhase::Failed,
            _ if event == "item.started" => ToolPhase::Started,
            _ if event == "item.completed" => ToolPhase::Completed,
            _ => ToolPhase::Updated,
        };
        let id = &item["id"];
        if kind == "file_change" {
            return self.codex_files(item, phase, guard, out);
        }
        let name = pick(item, &["name", "tool_name"]).unwrap_or(kind);
        let result = item.get("result").filter(|v| v.is_object());
        if matches!(kind, "tool_call" | "dynamic_tool_call") {
            let layers = (&item["arguments"], Some(item), result);
            out.extend(self.tool_layers(id, name, layers, phase, guard)?);
        } else {
            let args = item
                .get("arguments")
                .filter(|a| a.is_object() && kind != "mcp_tool_call");
            let result = result.or(args.map(|_| item));
            out.extend(self.tool(id, name, args.unwrap_or(item), result, phase, guard)?);
        }
        Ok(())
    }
}
