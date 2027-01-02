//! Same-turn multi-tool HTTP loop with per-round fresh `RequestId`, `ToolStepGuard`,
//! non-blocking approval wait (HTTP socket released), and tool-boundary `h2A` Live Steer.
use super::*;
use crate::prompt::count_cache_control_breakpoints;
use crate::prompt_rounds::append_tool_round_to_body;
use AgentError::{InvalidFrame, TooLarge};
use reqwest::header::RETRY_AFTER;
use tokio::sync::oneshot;

/// Host-mediated tool invocation parsed from an assistant streaming round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallIntent {
    pub call_id: String,
    pub name: String,
    pub args: Value,
}

/// Completed tool execution returned by the host (or denied by the human reviewer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallExecution {
    pub content: String,
    pub is_error: bool,
}

/// Synchronous or async-awaitable result returned by [`LiveHost::begin_tool_execution`].
pub enum ToolExecutionOutcome {
    /// Tool finished immediately (or was rejected synchronously).
    Ready(ToolCallExecution),
    /// Tool is awaiting asynchronous human approval or completion; `LiveTurn` awaits it
    /// inside `tokio::select!(biased; cancel, approval)` with the HTTP socket already dropped.
    Pending(oneshot::Receiver<Result<ToolCallExecution>>),
}

/// Live steering instruction dequeued from the host's `h2A` SteerMailbox at a tool boundary
/// or during an active ACP turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteerPayload {
    pub steer_id: String,
    pub text: String,
}

/// Authoritative outcome reported for a live steering attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SteerDisposition {
    /// Delivered cleanly into the active turn without killing the process or tearing context.
    Injected,
    /// Turn was opening/preparing or completing (`promptRequired`); queued safely for follow-up.
    QueuedAfterActive,
    /// Caller or policy selected explicit cancel-and-requeue fallback.
    InterruptedForRequeue,
    /// Transport disconnected or exceeded 1,500ms ACP grace window; outcome honestly unknown.
    Unknown,
}

impl<H: LiveHost> LiveTurn<'_, H> {
    pub(super) async fn http(
        &mut self,
        mut b: HttpBinding,
        mut req: HttpRequest,
        media: Media,
        observed: &mut Observation,
    ) -> Result<()> {
        let slot = self.lane.current_slot(self.session.dispatch())?;
        if req.body["model"] != slot.model_id {
            return Err(Denied);
        }
        let audit = req.finalize(b.api, b.requested, b.confirmed.as_ref())?;
        let limit = media.encode(b.api, &mut req)?;
        let is_draft = self.lane.draft.is_some();
        let max_steps = u32::from(self.host.max_tool_steps().clamp(1, 200));
        let mut step_guard = hex_core::ToolStepGuard::new(max_steps).map_err(|_| Denied)?;
        let mut round_index: u32 = 0;
        let mut rounds_bytes: usize = 0;
        let mut pending_injected_steer: Option<String> = None;

        if !is_draft {
            self.session.set_defer_completed_terminal(true);
        }
        if !b.key.is_empty()
            && let Protocol::Api(stream) = &mut self.session.protocol
        {
            stream.echo_guard = Some(b.key.clone());
        }

        loop {
            let request = post(&b, &req, limit).await?;
            self.check()?;
            if round_index == 0 {
                observed.effort = Some(audit);
            }
            observed.submitted = true;

            let mut response = request.send().await.map_err(|_| Unavailable)?;
            let status = response.status().as_u16();
            observed.status = Some(status);
            if response.status().is_success()
                && let Some(sid) = pending_injected_steer.take()
            {
                self.host.resolve_steer(
                    self.session.dispatch(),
                    &sid,
                    SteerDisposition::Injected,
                )?;
            }
            let rl_headers = extract_rate_limit_headers(response.headers());
            let observation = b
                .on_response
                .as_mut()
                .map(|route| route(status, &rl_headers));
            if !rl_headers.is_empty() {
                observed.rate_limit_headers = rl_headers;
                let fence = self.session.dispatch().clone();
                self.host
                    .observe_rate_limit_headers(&fence, &observed.rate_limit_headers);
            }
            let retry = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.trim().parse().ok());
            self.session.headers(status, retry)?;
            if let Protocol::Api(stream) = &mut self.session.protocol {
                stream.retry_ms = response
                    .headers()
                    .get("retry-after-ms")
                    .and_then(|v| v.to_str().ok()?.trim().parse().ok());
            }

            // A credential-bound 429 is terminal. Do not let a provider error body
            // turn it into a cross-slot quota transfer or consume a replacement key.
            if status == 429
                && (b.url.scheme() == "https" || !matches!(observation, None | Some(Ok(None))))
            {
                return self.eof();
            }
            observation.transpose()?;
            let mut ended_round = false;
            while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
                if let Err(err) = self.feed(&chunk) {
                    if let Protocol::Api(stream) = &self.session.protocol
                        && stream.echo_guard_triggered
                    {
                        observed.redaction_blocked = true;
                    }
                    return Err(err);
                }
                if self.session.terminal().is_some() {
                    if let Some(draft) = &mut self.lane.draft
                        && let Protocol::Api(stream) = &mut self.session.protocol
                    {
                        draft.echo_guard = stream.echo_guard.take();
                    }
                    return Ok(());
                }
                if self.session.take_round_completed() {
                    ended_round = true;
                    break;
                }
                tokio::task::yield_now().await;
            }
            // Release the HTTP response & underlying socket BEFORE tool execution or
            // human approval waits so long approvals never pin an upstream connection.
            drop(response);

            if !ended_round {
                let res = self.eof();
                if res.is_err()
                    && let Protocol::Api(stream) = &self.session.protocol
                    && stream.echo_guard_triggered
                {
                    observed.redaction_blocked = true;
                }
                return res;
            }
            if is_draft {
                return self.commit_terminal(Stop::Completed);
            }

            let capture = self.session.take_api_round_capture();
            if capture.calls.is_empty() {
                self.check()?;
                let fence = self.session.dispatch().clone();
                let Some(steer) = self.host.poll_steer(&fence)? else {
                    return self.commit_terminal(Stop::Completed);
                };
                if matches!(
                    step_guard.try_advance_step(),
                    hex_core::ToolStepDecision::HardStopNeedsHuman { .. }
                ) {
                    self.host.resolve_steer(
                        &fence,
                        &steer.steer_id,
                        SteerDisposition::QueuedAfterActive,
                    )?;
                    return self.commit_terminal(Stop::Completed);
                }
                let round = ToolRound {
                    assistant_text: capture.assistant_text,
                    thinking: capture.thinking,
                    calls: Vec::new(),
                    results: Vec::new(),
                    injected_steer: Some(steer.text),
                };
                self.prepare_next_round(
                    b.api,
                    &mut req,
                    &round,
                    limit,
                    &mut rounds_bytes,
                    observed,
                )?;
                pending_injected_steer = Some(steer.steer_id);
                round_index = round_index.saturating_add(1);
                continue;
            }

            if matches!(
                step_guard.try_advance_step(),
                hex_core::ToolStepDecision::HardStopNeedsHuman { .. }
            ) {
                return self.commit_terminal(Stop::TurnLimit);
            }

            let fence = self.session.dispatch().clone();
            let mut results = Vec::with_capacity(capture.calls.len());
            let mut saw_terminal = false;
            for call in &capture.calls {
                self.check()?;
                let intent = ToolCallIntent {
                    call_id: call.call_id.clone(),
                    name: call.name.clone(),
                    args: call.args.clone(),
                };
                let outcome = match self.host.begin_tool_execution(&fence, intent) {
                    Ok(outcome) => outcome,
                    // The host already projected these intents. Finish executable siblings
                    // in either order, but never send a partial result set to the provider.
                    Err(AgentError::Incompatible)
                        if matches!(
                            call.name.as_str(),
                            "ask_user" | "request_approval" | "count"
                        ) =>
                    {
                        saw_terminal = true;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                let exec = match outcome {
                    ToolExecutionOutcome::Ready(exec) => exec,
                    ToolExecutionOutcome::Pending(rx) => {
                        let cancel = self.cancel.clone();
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => return Err(Stale),
                            res = rx => match res {
                                Ok(Ok(exec)) => exec,
                                Ok(Err(err)) => return Err(err),
                                Err(_) => {
                                    return Err(if self.cancel.is_cancelled() {
                                        Stale
                                    } else {
                                        Unavailable
                                    });
                                }
                            }
                        }
                    }
                };
                self.check()?;
                self.session.touch_activity(self.host.now().as_u64());
                results.push(ToolResultRecord {
                    call_id: call.call_id.clone(),
                    content: exec.content,
                    is_error: exec.is_error,
                });
            }

            if saw_terminal {
                return self.commit_terminal(Stop::Completed);
            }
            self.check()?;
            let steer = self.host.poll_steer(&fence)?;
            let steer_id = steer.as_ref().map(|s| s.steer_id.clone());
            let round = ToolRound {
                assistant_text: capture.assistant_text,
                thinking: capture.thinking,
                calls: capture.calls,
                results,
                injected_steer: steer.map(|s| s.text),
            };
            self.prepare_next_round(b.api, &mut req, &round, limit, &mut rounds_bytes, observed)?;
            pending_injected_steer = steer_id;
            round_index = round_index.saturating_add(1);
        }
    }

    fn commit_terminal(&mut self, stop: Stop) -> Result<()> {
        self.check()?;
        self.session
            .commit_terminal(&mut self.lane.port(self.host), stop)
    }

    fn prepare_next_round(
        &mut self,
        api: Api,
        req: &mut HttpRequest,
        round: &ToolRound,
        limit: usize,
        rounds_bytes: &mut usize,
        observed: &mut Observation,
    ) -> Result<()> {
        let before_len = serde_json::to_vec(&req.body)
            .map_err(|_| InvalidFrame)?
            .len();
        if let Err(err) = append_tool_round_to_body(api, &mut req.body, round, self.host.redactor())
        {
            if err == Denied {
                self.cancel.revoke_output();
                observed.redaction_blocked = true;
            }
            return Err(err);
        }
        if api == Api::AnthropicMessages && count_cache_control_breakpoints(&req.body) > 4 {
            return Err(InvalidFrame);
        }
        let after_len = serde_json::to_vec(&req.body)
            .map_err(|_| InvalidFrame)?
            .len();
        let added = after_len.saturating_sub(before_len);
        *rounds_bytes = rounds_bytes.saturating_add(added);
        if after_len > limit || *rounds_bytes > FRAME {
            return Err(TooLarge);
        }

        // Hard invariant (W33A §3.2): every subsequent LLM HTTP round MUST mint a fresh
        // RequestId so UsageLedger records each round without IdentityConflict.
        let current_fence = self.session.dispatch().clone();
        let next_request = self.host.next_tool_round_request(&current_fence)?;
        let now = self.host.now();
        let next_fence = self
            .lane
            .advance_tool_round(&current_fence, next_request, now)?;
        self.session.advance_api_round(next_fence);
        self.check()
    }
}
