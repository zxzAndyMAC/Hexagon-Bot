use super::*;
impl<H: NativeHost> Run<'_, H> {
    // RPC IDs identify requests. ACP updates correlate only by session and
    // toolCallId, so a terminal ID must stay retired even on failure or reordering.
    fn settle_acp_update(&mut self, v: &Value, used: &mut HashMap<String, bool>) -> Result<bool> {
        let p = &v["params"];
        let update = &p["update"];
        if v["jsonrpc"] != "2.0"
            || v.get("id").is_some()
            || v["method"] != "session/update"
            || p["sessionId"] != self.id
            || update["sessionUpdate"] != "tool_call_update"
        {
            return Ok(false);
        }
        let Ok(cid) = acp_identifier(&update["toolCallId"]) else {
            return Ok(false);
        };
        let status = update["status"].as_str().unwrap_or_default();
        let mut committed = false;
        let pending = opencode_acp::settle_call(used, cid, status, |key, failed| {
            let error = acp_failure(update, self.guard(), self.binding());
            let direct = self.in_flight_direct_effects.contains(key);
            if direct && let Some(summary) = &error {
                self.host().on_failed_effect(key, summary)?;
            }
            committed = direct && !failed && error.is_none();
            if committed {
                self.host().on_direct_effect_settled(key);
            }
            self.host()
                .on_tool_result(key, failed || error.is_some())
                .inspect_err(|e| self.mark_denied(*e, AcpDiagnostic::DeniedToolResult))
        })?;
        if pending {
            self.in_flight_direct_effects.remove(cid);
        }
        Ok(committed)
    }
    async fn acp_permission(
        &mut self,
        v: &Value,
        rejected_tool: &mut Option<AcpRejectionReason>,
        used: &mut HashMap<String, bool>,
    ) -> Result<()> {
        let p = &v["params"];
        let call = &p["toolCall"];
        let id = &v["id"];
        let floor = self.binding().acp_floor(call);
        let options = p["options"].as_array().map_or(&[][..], Vec::as_slice);
        let location_only = (floor == ToolRiskClass::ReadOnlyProbe
            || (call["kind"] == "edit"
                && call["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|p| p["type"] == "diff" && p["newText"].is_string())
                })))
            && call["rawInput"].is_null()
            && call["locations"].as_array().is_some_and(|locations| {
                !locations.is_empty()
                    && locations
                        .iter()
                        .all(|l| l["path"].as_str().is_some_and(|s| !s.is_empty()))
            });
        let writable =
            self.binding()
                .targets_writable(&call["rawInput"], &call["locations"], floor);
        let mut reason = None;
        let selected = if p["sessionId"] == self.id
            && let Ok(cid) = acp_identifier(&call["toolCallId"])
            // Reusing a pending ID makes any later completion ambiguous.
            && reserve(used, cid)
            && (call["rawInput"].is_object() || location_only)
            && writable
            && let Some(allow) = acp_option(options, "allow_once")
            && let Some(risk) = self.permit_checked(id, p, floor, &mut reason).await?
        {
            used.insert(cid.to_owned(), true);
            if risk != ToolRiskClass::ReadOnlyProbe {
                *rejected_tool = None;
                self.in_flight_direct_effects.insert(cid.to_owned());
            }
            Some(allow)
        } else if self.check().is_ok() {
            let reason = reason.unwrap_or_else(|| self.rejection(call));
            self.reject(rejected_tool.insert(reason), call)?;
            acp_option(options, "reject_once")
        } else {
            None
        };
        let outcome = match selected {
            Some(option) => json!({"outcome":"selected","optionId":option}),
            None => json!({"outcome":"cancelled"}),
        };
        self.send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}))
            .await
    }

    pub(in crate::live::native) async fn acp_turn(
        &mut self,
        turn: &mut NativeTurn,
        state: &mut PersistentAcp,
    ) -> Result<Option<AcpDiagnostic>> {
        let wire = &mut state.wire;
        // wire::Acp owns one prompt slot (id 3). Translate the external IDs so
        // delayed replies can never complete another prompt on this process.
        let id = if self.sequence == 0 {
            3
        } else {
            wire.steer.reserve_id()?
        };
        self.sequence = id;
        let mut prompt = state.prompt.clone();
        prompt["id"] = json!(id);
        let text = if !state.resumed
            && !state.meta_append_supported
            && self.turn == 1
            && let Some(payload) = &self.prompt_payload
            && payload.system_instructions.is_some()
        {
            payload.format_turn1_fallback(&turn.prompt)
        } else {
            turn.prompt.clone()
        };
        prompt["params"]["prompt"][0]["text"] =
            if self.binding().agy_plan() && (!state.meta_append_supported || state.resumed) {
                json!(format!("{NO_ARTIFACTS}\n{text}"))
            } else {
                json!(text)
            };
        turn.append_images(
            &mut prompt["params"]["prompt"],
            self.binding().protocol,
            state.image,
        )?;
        self.send(prompt).await?;
        let mut harness = crate::harness::Harness::default();
        let mut usage = super::super::telemetry::AcpUsage::default();
        let mut listen = self.acp_steering(wire.steer.capability());
        let mut deadline = None;
        let mut separate = false;
        let mut rejected_tool = None;
        let mut approved_effects_completed = 0u32;
        let (host, number) = (self.host(), self.turn);
        let report = |e, rpc, eof| {
            if let Some(cause) = AcpDiagnostic::failure(e, rpc, eof) {
                host.on_acp_diagnostic(number, cause);
            }
        };
        'prompt: loop {
            let mut eof = false;
            let mut v = tokio::select! {
                biased;
                () = async {
                    if let Some(t) = deadline {
                        tokio::time::sleep_until(t).await;
                    }
                }, if deadline.is_some() => {
                    wire.steer.expire_pending_into_settled();
                    self.record_steer(wire.steer.drain_settled())?;
                    deadline = None;
                    continue;
                }
                next = turn.steer.recv(), if listen && !wire.steer.has_pending() => {
                    let Some(s) = next else {
                        listen = false;
                        continue;
                    };
                    if self.steering.len() >= 64 || s.steer_id.len() > 256 || s.text.len() > 65536 {
                        return Err(Denied);
                    }
                    let out = wire.steer.start_steer(&self.id, s.steer_id, &s.text, self.guard(), self.continuity_anchor())?;
                    self.send(frame(out)?).await?;
                    deadline = Some(tokio::time::Instant::now() + Duration::from_millis(ACP_STEER_GRACE_MS));
                    continue;
                }
                incoming = self.pipe.read_with_eof(&mut eof) => incoming.inspect_err(|e| report(*e, false, eof))?,
            };
            if v["jsonrpc"] != "2.0" {
                return Err(AgentError::Incompatible);
            }
            self.tool_observed |= v["method"] == "session/request_permission"
                || matches!(
                    v["params"]["update"]["sessionUpdate"].as_str(),
                    Some("tool_call" | "tool_call_update")
                );
            if self.settle_acp_update(&v, &mut state.used_calls)? {
                approved_effects_completed += 1;
            }
            // Drain already-buffered updates and the terminal reply after child exit.
            // A new permission request still needs a live process.
            let permission = v["method"] == "session/request_permission" && v.get("id").is_some();
            let current = if permission {
                self.check()
            } else {
                self.binding_ok()
            };
            if let Err(err) = current {
                if self.binding_ok().is_ok() {
                    for _ in 0..64 {
                        let Ok(Ok(rem)) =
                            tokio::time::timeout(Duration::from_millis(50), self.pipe.read()).await
                        else {
                            break;
                        };
                        self.settle_acp_update(&rem, &mut state.used_calls)?;
                    }
                }
                return Err(err);
            }
            if permission {
                if !self.text.is_empty() {
                    separate = true;
                }
                self.acp_permission(&v, &mut rejected_tool, &mut state.used_calls)
                    .await?;
                continue;
            }
            if v["method"] == "session/update"
                && !self.text.is_empty()
                && v["params"]["update"]["sessionUpdate"] != "agent_message_chunk"
            {
                separate = true;
            }
            if v.get("method").is_none() {
                if v["id"] == id {
                    if v.get("error").is_some()
                        && rejected_tool.is_some()
                        && self.binding_ok().is_ok()
                    {
                        break 'prompt;
                    }
                    if self.binding().protocol == NativeProtocol::OpenCodeAcp
                        && opencode_acp::inspect_auth_required(&v, self.guard()).is_some()
                    {
                        return Err(Unavailable);
                    }
                    v["id"] = json!(3);
                } else if wire.steer.handle_response(&v) {
                    self.record_steer(wire.steer.drain_settled())?;
                    if !wire.steer.has_pending() {
                        deadline = None;
                    }
                    continue;
                } else {
                    return Err(Stale);
                }
            }
            let prompt_error = v.get("method").is_none() && v.get("error").is_some();
            let (events, next) = wire
                .receive_native(&v, &mut harness, self.guard())
                .inspect_err(|e| report(*e, prompt_error, false))?;
            if let Some(out) = next {
                self.send(frame(out)?).await?;
            }
            self.observe_acp_phase(&v);
            for event in events {
                match event {
                    Payload::Usage {
                        counts,
                        basis,
                        source,
                    } => {
                        if let Some(sample) = usage.event(counts, basis, source) {
                            self.host().on_telemetry(sample);
                        }
                    }
                    Payload::ContextUsed(n) => self
                        .host()
                        .on_telemetry(crate::live::NativeTelemetryEvent::ContextUsed(n)),
                    Payload::Delta(_, text) => {
                        self.push_delta(&Value::String(text), &mut separate)
                            .inspect_err(|e| {
                                if *e == Denied {
                                    self.mark_output_denied()
                                }
                            })?;
                    }
                    Payload::Terminal(
                        stop @ (Stop::Completed | Stop::Cancelled | Stop::Refused),
                    ) if rejected_tool.is_some()
                        && self.binding_ok().is_ok()
                        && (stop != Stop::Completed || self.text.trim().is_empty()) =>
                    {
                        break 'prompt;
                    }
                    Payload::Terminal(Stop::Failed(signal)) => return self.failed_signal(&signal),
                    Payload::Terminal(stop) => {
                        self.record_steer(wire.steer.drain_settled())?;
                        if stop == Stop::Completed {
                            return Ok(None);
                        }
                        if matches!(stop, Stop::Truncated | Stop::TurnLimit)
                            && self.in_flight_direct_effects.is_empty()
                            && (!self.text.trim().is_empty() || approved_effects_completed > 0)
                        {
                            return AcpDiagnostic::limit(stop).map(Some);
                        }
                        return Err(self.acp_terminal_failure(stop));
                    }
                    _ => {}
                }
            }
        }
        // With committed receipts, an empty summary is more honest than a blanket rejection.
        if approved_effects_completed == 0 && self.text.trim().is_empty() {
            let message = rejected_tool.ok_or(Denied)?.message();
            self.push_delta(&Value::String(message), &mut separate)?;
        }
        wire.steer.expire_pending_into_settled();
        self.record_steer(wire.steer.drain_settled())?;
        Ok(None)
    }
}

#[path = "acp_ids.rs"]
mod ids;
use ids::reserve;
