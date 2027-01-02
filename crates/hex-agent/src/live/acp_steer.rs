//! Native ACP `_session/steering` state machine with 1,500ms `promptRequired` grace window.
//!
//! Fail-closed honesty invariant (W33A §3.2):
//! - Only negotiate `SteerCapability::OverlappingPrompt` when `initialize` explicitly advertises
//!   `agentCapabilities.steering` or `agentCapabilities.sessionSteering`; otherwise report
//!   `SteerCapability::CancelAndRequeue`.
//! - Never blind-retry a timed-out or disconnected `_session/steering` RPC; report
//!   `SteerDisposition::Unknown` and suppress any late response for expired RPC IDs.
use crate::{
    AgentError, Outbound, Result, SecretRedactor, clean_conversation_text, live::SteerDisposition,
    wire::rpc,
};
use hex_core::SteerCapability;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

const MAX_EXPIRED_IDS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingAcpSteer {
    rpc_id: u64,
    steer_id: String,
}

/// Per-session ACP steering state held inside `wire::Acp`.
#[derive(Debug)]
pub(crate) struct AcpSteerState {
    capability: SteerCapability,
    capability_announced: bool,
    next_rpc_id: u64,
    pending: Option<PendingAcpSteer>,
    expired_rpc_ids: HashSet<u64>,
    settled: VecDeque<(String, SteerDisposition)>,
}

impl AcpSteerState {
    pub(crate) fn new(prompt_rpc_id: u64) -> Self {
        Self {
            capability: SteerCapability::Unsupported,
            capability_announced: false,
            next_rpc_id: prompt_rpc_id.saturating_add(1),
            pending: None,
            expired_rpc_ids: HashSet::new(),
            settled: VecDeque::new(),
        }
    }

    pub(crate) fn capability(&self) -> SteerCapability {
        self.capability
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Detects steering support from the ACP `initialize` result's `agentCapabilities`.
    pub(crate) fn observe_initialize(&mut self, init_result: &Value, prompt_rpc_id: u64) {
        let caps = &init_result["agentCapabilities"];
        let supported = caps["steering"] == true
            || caps["sessionSteering"] == true
            || caps["steering"].is_object()
            || caps["sessionSteering"].is_object();
        self.capability = if supported {
            SteerCapability::OverlappingPrompt
        } else {
            SteerCapability::CancelAndRequeue
        };
        // Ensure steer RPC IDs never collide with initialize/new/load/prompt RPC IDs.
        let floor = prompt_rpc_id.saturating_add(1);
        if self.next_rpc_id < floor {
            self.next_rpc_id = floor;
        }
    }

    /// Returns the negotiated capability once after `initialize` completes.
    pub(crate) fn take_announced_capability(&mut self) -> Option<SteerCapability> {
        if self.capability_announced || self.capability == SteerCapability::Unsupported {
            return None;
        }
        self.capability_announced = true;
        Some(self.capability)
    }

    // Persistent prompts and steering share a single monotonically increasing ID space.
    pub(super) fn reserve_id(&mut self) -> Result<u64> {
        let rpc_id = self.next_rpc_id;
        self.next_rpc_id = self
            .next_rpc_id
            .checked_add(1)
            .ok_or(AgentError::InvalidFrame)?;
        Ok(rpc_id)
    }

    /// Builds one `_session/steering` JSON-RPC request when `OverlappingPrompt` is active.
    pub(crate) fn start_steer(
        &mut self,
        session_id: &str,
        steer_id: String,
        text: &str,
        redactor: &SecretRedactor,
        anchor: Option<String>,
    ) -> Result<Outbound> {
        if self.capability != SteerCapability::OverlappingPrompt {
            return Err(AgentError::Incompatible);
        }
        if self.pending.is_some() || steer_id.is_empty() {
            return Err(AgentError::Conflict);
        }
        if !clean_conversation_text(text, redactor) {
            return Err(AgentError::Denied);
        }
        let rpc_id = self.reserve_id()?;
        let prompt: Vec<_> = anchor
            .as_deref()
            .into_iter()
            .chain([text])
            .map(|s| json!({"type":"text","text":s}))
            .collect();
        let frame = rpc(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "_session/steering",
            "params": {
                "sessionId": session_id,
                "prompt": prompt,
            }
        }))?;
        self.pending = Some(PendingAcpSteer { rpc_id, steer_id });
        Ok(frame)
    }

    /// Handles a JSON-RPC response if its `id` belongs to an active or recently-expired steer.
    /// Returns `true` when the frame was consumed by the steering state machine.
    pub(crate) fn handle_response(&mut self, v: &Value) -> bool {
        let Some(id) = v.get("id").and_then(Value::as_u64) else {
            return false;
        };
        if self.expired_rpc_ids.remove(&id) {
            // Late reply after 1,500ms grace window already settled as `Unknown`: absorb safely.
            return true;
        }
        let matches_pending = self.pending.as_ref().is_some_and(|p| p.rpc_id == id);
        if !matches_pending {
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        let disposition = if let Some(err) = v.get("error") {
            if is_prompt_required_error(err) {
                SteerDisposition::QueuedAfterActive
            } else {
                SteerDisposition::Unknown
            }
        } else if v.get("result").is_some() {
            SteerDisposition::Injected
        } else {
            SteerDisposition::Unknown
        };
        self.settled.push_back((pending.steer_id, disposition));
        true
    }

    /// Expires an in-flight steer (grace window elapsed, pipe write failure, EOF, or prompt exit),
    /// settling it honestly as [`SteerDisposition::Unknown`] with zero blind retries.
    pub(crate) fn settle_pending_unknown(&mut self) -> Option<(String, SteerDisposition)> {
        let pending = self.pending.take()?;
        if self.expired_rpc_ids.len() >= MAX_EXPIRED_IDS {
            self.expired_rpc_ids.clear();
        }
        self.expired_rpc_ids.insert(pending.rpc_id);
        Some((pending.steer_id, SteerDisposition::Unknown))
    }

    /// Expires any in-flight steer into the settled queue so the caller drains it uniformly.
    pub(crate) fn expire_pending_into_settled(&mut self) {
        if let Some(settled) = self.settle_pending_unknown() {
            self.settled.push_back(settled);
        }
    }

    pub(crate) fn drain_settled(&mut self) -> Vec<(String, SteerDisposition)> {
        self.settled.drain(..).collect()
    }
}

fn is_prompt_required_error(err: &Value) -> bool {
    let contains_tag = |s: &str| {
        let lower = s.to_ascii_lowercase();
        lower.contains("promptrequired") || lower.contains("prompt_required")
    };
    err["message"].as_str().is_some_and(contains_tag)
        || err["type"].as_str().is_some_and(contains_tag)
        || err["code"].as_str().is_some_and(contains_tag)
        || err["data"].as_str().is_some_and(contains_tag)
        || err["data"]["code"].as_str().is_some_and(contains_tag)
        || err["data"]["reason"].as_str().is_some_and(contains_tag)
        || err["data"]["type"].as_str().is_some_and(contains_tag)
}

#[cfg(unix)]
impl<H: crate::live::LiveHost> crate::live::LiveTurn<'_, H> {
    pub(super) fn flush_acp_steer_events(
        &mut self,
        deadline: &mut Option<tokio::time::Instant>,
    ) -> Result<()> {
        if let Some(cap) = self.session.acp_take_announced_capability() {
            let fence = self.session.dispatch().clone();
            self.host.report_steer_capability(&fence, cap)?;
        }
        for (steer_id, disposition) in self.session.take_acp_steer_dispositions() {
            let fence = self.session.dispatch().clone();
            self.host.resolve_steer(&fence, &steer_id, disposition)?;
        }
        if !self.session.acp_has_pending_steer() {
            *deadline = None;
        }
        Ok(())
    }

    pub(super) async fn try_dispatch_acp_steer(
        &mut self,
        stdin: &mut Option<tokio::process::ChildStdin>,
        deadline: &mut Option<tokio::time::Instant>,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        if !self.session.acp_in_prompt_phase()
            || self.session.steer_capability() != SteerCapability::OverlappingPrompt
            || self.session.acp_has_pending_steer()
        {
            return Ok(());
        }
        self.check()?;
        let fence = self.session.dispatch().clone();
        let Some(steer) = self.host.poll_steer(&fence)? else {
            return Ok(());
        };
        let frame = self.session.acp_build_steer(
            steer.steer_id.clone(),
            &steer.text,
            self.host.redactor(),
        )?;
        let Outbound::Rpc(line) = frame else {
            return Err(AgentError::Denied);
        };
        let write_ok = if let Some(input) = stdin.as_mut() {
            input.write_all(&line).await.is_ok() && input.flush().await.is_ok()
        } else {
            false
        };
        if !write_ok {
            if let Some((steer_id, disposition)) = self.session.expire_acp_steer_unknown() {
                self.host.resolve_steer(&fence, &steer_id, disposition)?;
            }
            return Ok(());
        }
        let grace_ms = self.host.acp_steer_grace_ms();
        *deadline = Some(tokio::time::Instant::now() + std::time::Duration::from_millis(grace_ms));
        Ok(())
    }
}
