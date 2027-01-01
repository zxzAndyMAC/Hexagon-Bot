//! Per-turn bounded `SteerMailbox` (`h2A` queue, max depth 8) with `Cancel`/`ManualSwitch`
//! preemption and runtime-negotiated ACP capability registry.

use super::*;
use hex_agent::live::{SteerDisposition as AgentSteerDisp, SteerPayload};
use hex_core::{
    SteerCapability as CoreSteerCap, TurnSteerPhase, markdown_export::strip_host_home_prefixes,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, mpsc},
};

pub const MAX_STEER_QUEUE_DEPTH: usize = 8;
pub const MAX_STEER_PREVIEW_BYTES: usize = 256;

struct SteerEnvelope {
    steer_id: String,
    text: String,
    preview: String,
    responder: Option<mpsc::SyncSender<SteerDisposition>>,
}

pub(super) struct InFlightSteer {
    pub(super) full_text: String,
    pub(super) preview: String,
    pub(super) responder: Option<mpsc::SyncSender<SteerDisposition>>,
}

pub(super) struct Confirmed {
    pub id: String,
    pub entry: InFlightSteer,
    pub redactor: core::SecretRedactor,
    pub secret: zeroize::Zeroizing<Vec<u8>>,
}

struct MailboxInner {
    confirmed: VecDeque<Arc<Confirmed>>,
    queue: VecDeque<SteerEnvelope>,
    in_flight: HashMap<String, InFlightSteer>,
    reserved: usize,
    phase: TurnSteerPhase,
    capability: CoreSteerCap,
    is_maintenance: bool,
    preempted: bool,
    next_seq: u64,
}

/// RAII capacity reservation ensuring concurrent steers never exceed `MAX_STEER_QUEUE_DEPTH`
/// and failed attachment redemptions release the reserved slot automatically.
pub(in crate::transport::wire::turns) struct SteerReservation {
    mailbox: SteerMailbox,
    active: bool,
}

impl Drop for SteerReservation {
    fn drop(&mut self) {
        if self.active
            && let Ok(mut inner) = self.mailbox.inner.lock()
        {
            inner.reserved = inner.reserved.saturating_sub(1);
        }
    }
}

impl SteerReservation {
    pub(in crate::transport::wire::turns) fn commit(
        mut self,
        text: String,
        preview: String,
        wait_disposition: bool,
    ) -> Result<(u64, Option<mpsc::Receiver<SteerDisposition>>)> {
        let mut inner = self.mailbox.inner.lock().map_err(|_| Error::Stopped)?;
        self.active = false;
        inner.reserved = inner.reserved.saturating_sub(1);
        if inner.preempted {
            return Err(Error::Stale);
        }
        let seq = inner.next_seq;
        inner.next_seq = inner.next_seq.saturating_add(1);
        let (tx, rx) = if wait_disposition {
            let (s, r) = mpsc::sync_channel(1);
            (Some(s), Some(r))
        } else {
            (None, None)
        };
        inner.queue.push_back(SteerEnvelope {
            steer_id: fresh(),
            text,
            preview,
            responder: tx,
        });
        drop(inner);
        self.mailbox.wake.notify_one();
        Ok((seq, rx))
    }
}

/// Per-turn bounded `SteerMailbox` (`<= 8` queued entries) with `Cancel`/`ManualSwitch` preemption.
#[derive(Clone)]
pub(in crate::transport::wire::turns) struct SteerMailbox {
    inner: Arc<Mutex<MailboxInner>>,
    pub(super) wake: Arc<agent::live::SteerNotify>,
}

impl Default for SteerMailbox {
    fn default() -> Self {
        Self::new(CoreSteerCap::Unsupported, false)
    }
}

impl SteerMailbox {
    pub(in crate::transport::wire::turns) fn new(
        capability: CoreSteerCap,
        is_maintenance: bool,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(MailboxInner {
                confirmed: VecDeque::new(),
                queue: VecDeque::new(),
                in_flight: HashMap::new(),
                reserved: 0,
                phase: TurnSteerPhase::OpeningOrPreparing,
                capability,
                is_maintenance,
                preempted: false,
                next_seq: 1,
            })),
            wake: Default::default(),
        }
    }

    pub(in crate::transport::wire::turns) fn set_phase(&self, phase: TurnSteerPhase) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.phase = phase;
        }
    }

    pub(in crate::transport::wire::turns) fn set_capability(&self, cap: CoreSteerCap) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.capability = cap;
        }
    }

    pub(in crate::transport::wire::turns) fn state_snapshot(
        &self,
    ) -> (TurnSteerPhase, CoreSteerCap, bool, bool) {
        self.inner.lock().map_or(
            (
                TurnSteerPhase::TerminalOrIdle,
                CoreSteerCap::Unsupported,
                false,
                true,
            ),
            |g| (g.phase, g.capability, g.is_maintenance, g.preempted),
        )
    }

    pub(in crate::transport::wire::turns) fn try_reserve(&self) -> Result<SteerReservation> {
        let mut inner = self.inner.lock().map_err(|_| Error::Stopped)?;
        if inner.preempted {
            return Err(Error::Stale);
        }
        if inner.queue.len().saturating_add(inner.reserved) >= MAX_STEER_QUEUE_DEPTH {
            return Err(Error::Rpc(ErrorCode::QuotaExhausted));
        }
        inner.reserved = inner.reserved.saturating_add(1);
        Ok(SteerReservation {
            mailbox: self.clone(),
            active: true,
        })
    }

    #[cfg(test)]
    pub(in crate::transport::wire::turns) fn enqueue(
        &self,
        text: String,
        preview: String,
        wait_disposition: bool,
    ) -> Result<(u64, Option<mpsc::Receiver<SteerDisposition>>)> {
        self.try_reserve()?.commit(text, preview, wait_disposition)
    }

    pub(in crate::transport::wire::turns) fn pop_next(&self) -> Option<SteerPayload> {
        let mut inner = self.inner.lock().ok()?;
        if inner.preempted {
            return None;
        }
        let env = inner.queue.pop_front()?;
        inner.in_flight.insert(
            env.steer_id.clone(),
            InFlightSteer {
                full_text: env.text.clone(),
                preview: env.preview,
                responder: env.responder,
            },
        );
        Some(SteerPayload {
            steer_id: env.steer_id,
            text: env.text,
        })
    }

    pub(super) fn settle(&self, steer_id: &str) -> Option<InFlightSteer> {
        self.inner.lock().ok()?.in_flight.remove(steer_id)
    }

    // ACK and preemption compete for the same in-flight entry. The writer
    // alone consumes the confirmed prefix, and only after SQLite commits it.
    pub(super) fn confirm(&self, id: &str, redactor: &core::SecretRedactor, secret: &[u8]) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.in_flight.remove(id)
        {
            inner.confirmed.push_back(Arc::new(Confirmed {
                id: id.to_owned(),
                entry,
                redactor: redactor.clone(),
                secret: secret.to_vec().into(),
            }));
        }
    }

    pub(super) fn confirmed(&self) -> Result<Vec<Arc<Confirmed>>> {
        let inner = self.inner.lock().map_err(|_| Error::Stopped)?;
        Ok(inner.confirmed.iter().cloned().collect())
    }

    pub(super) fn committed(&self, outcomes: Vec<SteerDisposition>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for (ack, outcome) in inner.confirmed.drain(..outcomes.len()).zip(outcomes) {
            if let Some(tx) = &ack.entry.responder {
                let _ = tx.try_send(outcome);
            }
        }
    }

    /// Immediately preempts and drains every queued/in-flight steer (`CancelTurn` / `ManualSwitch`).
    pub(in crate::transport::wire::turns) fn drain_preempted(&self) -> usize {
        let mut count = 0usize;
        if let Ok(mut inner) = self.inner.lock() {
            inner.preempted = true;
            while let Some(env) = inner.queue.pop_front() {
                if let Some(tx) = env.responder {
                    let _ = tx.send(SteerDisposition::InterruptedForRequeue);
                }
                count += 1;
            }
            for (_, entry) in inner.in_flight.drain() {
                if let Some(tx) = entry.responder {
                    let _ = tx.send(SteerDisposition::InterruptedForRequeue);
                }
                count += 1;
            }
        }
        self.wake.notify_one();
        count
    }

    pub(in crate::transport::wire::turns) fn reset_for_new_attempt(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.preempted = false;
            inner.phase = TurnSteerPhase::OpeningOrPreparing;
        }
    }
}

/// Tracks runtime-negotiated ACP steering capabilities per `BackendId`.
#[derive(Clone, Default)]
pub(in crate::transport::wire) struct AcpCapabilityRegistry {
    map: Arc<Mutex<HashMap<BackendId, SteerCapability>>>,
}

impl AcpCapabilityRegistry {
    pub(in crate::transport::wire) fn record(&self, backend_id: &BackendId, cap: CoreSteerCap) {
        if let Ok(mut m) = self.map.lock() {
            m.insert(backend_id.clone(), to_wire_capability(cap));
        }
    }

    pub(in crate::transport::wire) fn get(
        &self,
        backend_id: &BackendId,
    ) -> Option<SteerCapability> {
        self.map.lock().ok()?.get(backend_id).copied()
    }
}

pub(in crate::transport::wire) fn to_wire_capability(cap: CoreSteerCap) -> SteerCapability {
    match cap {
        CoreSteerCap::ActiveToolBoundary => SteerCapability::ActiveToolBoundary,
        CoreSteerCap::OverlappingPrompt => SteerCapability::OverlappingPrompt,
        CoreSteerCap::CancelAndRequeue => SteerCapability::CancelAndRequeue,
        CoreSteerCap::Unsupported => SteerCapability::Unsupported,
    }
}

pub(in crate::transport::wire::turns) fn to_wire_disposition(
    disp: AgentSteerDisp,
) -> SteerDisposition {
    match disp {
        AgentSteerDisp::Injected => SteerDisposition::Injected,
        AgentSteerDisp::QueuedAfterActive => SteerDisposition::QueuedAfterActive,
        AgentSteerDisp::InterruptedForRequeue => SteerDisposition::InterruptedForRequeue,
        AgentSteerDisp::Unknown => SteerDisposition::Unknown,
    }
}

/// Redacts secrets, strips host home prefixes, flattens control chars, and bounds to `<= 256` B.
pub(in crate::transport::wire::turns) fn format_steer_preview(text: &str, secret: &[u8]) -> String {
    let clean = tools::sanitize_for_model(text, secret);
    let stripped = strip_host_home_prefixes(&clean);
    let mut flat = String::with_capacity(stripped.len().min(MAX_STEER_PREVIEW_BYTES));
    let mut prev_ws = true;
    for ch in stripped.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !prev_ws {
                flat.push(' ');
                prev_ws = true;
            }
        } else {
            flat.push(ch);
            prev_ws = false;
        }
        if flat.len() >= MAX_STEER_PREVIEW_BYTES {
            break;
        }
    }
    let trimmed = flat.trim();
    if trimmed.len() <= MAX_STEER_PREVIEW_BYTES {
        trimmed.to_owned()
    } else {
        trimmed[..trimmed.floor_char_boundary(MAX_STEER_PREVIEW_BYTES)].to_owned()
    }
}
