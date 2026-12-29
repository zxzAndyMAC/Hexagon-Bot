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
            let error = acp_failure(update, self.guard());
            let direct = self.in_flight_direct_effects.contains(key);
            if direct && let Some(summary) = &error {
                self.host().on_failed_effect(key, summary)?;
            }
            committed = direct && !failed && error.is_none();
            if committed {
                self.host().on_direct_effect_settled(key);
            }
            self.host().on_tool_result(key, failed || error.is_some())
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
        *rejected_tool = None;
        let selected = if p["sessionId"] == self.id
            && let Ok(cid) = acp_identifier(&call["toolCallId"])
            // Reusing a pending ID makes any later completion ambiguous.
            && reserve(used, cid)
            && (call["rawInput"].is_object() || location_only)
            && writable
            && let Some(allow) = acp_option(options, "allow_once")
            && let Some(risk) = self.permit_checked(id,p,floor,rejected_tool).await?
        {
            used.insert(cid.to_owned(), true);
            if risk != ToolRiskClass::ReadOnlyProbe {
                self.in_flight_direct_effects.insert(cid.to_owned());
            }
            Some(allow)
        } else if self.check().is_ok() {
            self.host()
                .on_acp_rejection(rejected_tool.get_or_insert_with(|| self.rejection(call)))?;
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

    fn settle_rejected_acp(
        &mut self,
        wire: &mut Acp,
        separate: &mut bool,
        approved_effects_completed: u32,
        reason: &AcpRejectionReason,
    ) -> Result<()> {
        // With committed receipts, an empty summary is more honest than a blanket rejection.
        if approved_effects_completed == 0 && self.text.trim().is_empty() {
            self.push_delta(&Value::String(reason.message()), separate)?;
        }
        wire.steer.expire_pending_into_settled();
        self.steering.extend(wire.steer.drain_settled());
        Ok(())
    }

    pub(in crate::live::native) async fn acp_turn(
        &mut self,
        turn: &mut NativeTurn,
        state: &mut PersistentAcp,
    ) -> Result<()> {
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
        let mut listen = wire.steer.capability() == SteerCapability::OverlappingPrompt;
        let mut deadline = None;
        let mut separate = false;
        let mut rejected_tool = None;
        let mut approved_effects_completed = 0u32;
        loop {
            let mut v = tokio::select! {
                biased;
                () = async {
                    if let Some(t) = deadline {
                        tokio::time::sleep_until(t).await;
                    }
                }, if deadline.is_some() => {
                    wire.steer.expire_pending_into_settled();
                    self.steering.extend(wire.steer.drain_settled());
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
                    let out = wire.steer.start_steer(&self.id, s.steer_id, &s.text, self.guard())?;
                    self.send(frame(out)?).await?;
                    deadline = Some(tokio::time::Instant::now() + Duration::from_millis(ACP_STEER_GRACE_MS));
                    continue;
                }
                incoming = self.pipe.read() => incoming?,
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
            if let Err(err) = self.check() {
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
            if v["method"] == "session/request_permission" && v.get("id").is_some() {
                if !self.text.is_empty() {
                    separate = true;
                }
                self.acp_permission(&v, &mut rejected_tool, &mut state.used_calls)
                    .await?;
                continue;
            }
            if v["method"] == "session/update" {
                let update_kind = v["params"]["update"]["sessionUpdate"].as_str();
                if update_kind != Some("agent_message_chunk") && !self.text.is_empty() {
                    separate = true;
                }
            }
            if v.get("method").is_none() {
                if v["id"] == id {
                    if v.get("error").is_some() && rejected_tool.is_some() && self.check().is_ok() {
                        return self.settle_rejected_acp(
                            wire,
                            &mut separate,
                            approved_effects_completed,
                            rejected_tool.as_ref().ok_or(Denied)?,
                        );
                    }
                    if self.binding().protocol == NativeProtocol::OpenCodeAcp
                        && opencode_acp::inspect_auth_required(&v, self.guard()).is_some()
                    {
                        return Err(Unavailable);
                    }
                    v["id"] = json!(3);
                } else if wire.steer.handle_response(&v) {
                    self.steering.extend(wire.steer.drain_settled());
                    if !wire.steer.has_pending() {
                        deadline = None;
                    }
                    continue;
                } else {
                    return Err(Stale);
                }
            }
            let (events, next) = wire.receive_native(&v, &mut harness, self.guard())?;
            if let Some(out) = next {
                self.send(frame(out)?).await?;
            }
            for event in events {
                match event {
                    Payload::Delta(_, text) => {
                        self.push_delta(&Value::String(text), &mut separate)?;
                    }
                    Payload::Terminal(Stop::Completed) => {
                        if self.text.trim().is_empty()
                            && rejected_tool.is_some()
                            && self.check().is_ok()
                        {
                            return self.settle_rejected_acp(
                                wire,
                                &mut separate,
                                approved_effects_completed,
                                rejected_tool.as_ref().ok_or(Denied)?,
                            );
                        }
                        self.steering.extend(wire.steer.drain_settled());
                        return Ok(());
                    }
                    Payload::Terminal(Stop::Truncated) if !self.text.is_empty() => {
                        wire.steer.expire_pending_into_settled();
                        self.steering.extend(wire.steer.drain_settled());
                        return Ok(());
                    }
                    Payload::Terminal(Stop::Cancelled | Stop::Refused)
                        if rejected_tool.is_some() && self.check().is_ok() =>
                    {
                        return self.settle_rejected_acp(
                            wire,
                            &mut separate,
                            approved_effects_completed,
                            rejected_tool.as_ref().ok_or(Denied)?,
                        );
                    }
                    Payload::Terminal(Stop::Failed(signal)) => return self.failed_signal(&signal),
                    Payload::Terminal(_) => return Err(Denied),
                    _ => {}
                }
            }
        }
    }
}

fn reserve(used: &mut HashMap<String, bool>, id: &str) -> bool {
    (used.len() < MAX_ACP_CALLS || used.contains_key(id))
        && used.insert(id.to_owned(), false).is_none()
}

#[test]
fn replay_retires_pending_acp_id_before_a_late_completion() -> Result<()> {
    let mut used = HashMap::new();
    assert!(reserve(&mut used, "id"));
    used.insert("id".into(), true);
    assert!(!reserve(&mut used, "id"));
    assert!(!opencode_acp::settle_call(
        &mut used,
        "id",
        "completed",
        |_, _| Err(Denied)
    )?);
    assert!(!reserve(&mut used, "id"));
    Ok(())
}
