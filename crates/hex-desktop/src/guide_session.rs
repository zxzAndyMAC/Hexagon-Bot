//! Controlled native PTY login session bridge (`W351 §2.1`).
//! Volatile RAM only: output never hits disk/logs/timeline; inputs use `Zeroizing<Vec<u8>>`.

use crate::{
    Result,
    bridge::Lane,
    busy, denied,
    events::{BackendLoginExitEvent, BackendLoginOutputEvent, GuideEvent, GuideSink},
    invalid,
    invoke::{GuideLoginStarted, probe_backends_frame, sanitize_guide_buffer, validate_guide_id},
    onboard, unavailable,
    wire::Peer,
};
use hex_protocol::{BackendId, ErrorCode, ProtocolError};
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};
use zeroize::Zeroizing;

const REASON_EOF: u8 = 1;
const REASON_CLOSED: u8 = 2;
const REASON_ERROR: u8 = 3;

type StartGate = Arc<Mutex<Option<oneshot::Sender<Result<()>>>>>;

struct ActiveSession(
    u64,
    GuideLoginStarted,
    mpsc::Sender<Zeroizing<Vec<u8>>>,
    watch::Sender<bool>,
);

#[derive(Clone, Default)]
pub struct GuideSessionManager {
    active: Arc<Mutex<Option<ActiveSession>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn clear_slot(slot: &Mutex<Option<ActiveSession>>, info: &GuideLoginStarted) {
    let mut g = lock(slot);
    if g.as_ref().is_some_and(|s| s.1 == *info) {
        *g = None;
    }
}

fn exit_reason(code: u8, outcome: &Result<()>, live: bool) -> &'static str {
    match (code, outcome) {
        (REASON_CLOSED, _) => "closed",
        (REASON_EOF, Ok(())) | (0, Ok(())) => "eof",
        (0, Err(e)) if e.code == ErrorCode::UserCancelled => "closed",
        (0, Err(e)) if e.code == ErrorCode::BackendUnavailable && live => "timeout",
        _ => "error",
    }
}

impl GuideSessionManager {
    pub(crate) async fn start_with_peer(
        &self,
        page: u64,
        backend_id: BackendId,
        peer: Arc<Peer>,
        sink: GuideSink,
    ) -> Result<GuideLoginStarted> {
        validate_guide_id(backend_id.as_str())?;
        let info = GuideLoginStarted {
            session_id: uuid::Uuid::now_v7().to_string(),
            backend_id,
        };
        let (input_tx, input_rx) = mpsc::channel(16);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        {
            let mut g = lock(&self.active);
            if g.is_some() {
                return Err(busy());
            }
            *g = Some(ActiveSession(page, info.clone(), input_tx, cancel_tx));
        }
        let (start_tx, start_rx) = oneshot::channel();
        let gate: StartGate = Arc::new(Mutex::new(Some(start_tx)));
        let reason = Arc::new(AtomicU8::new(0));
        let consumer = UiGuideConsumer {
            info: info.clone(),
            input_rx,
            cancel_rx,
            sink: sink.clone(),
            gate: gate.clone(),
            reason: reason.clone(),
            pending: Zeroizing::new(Vec::new()),
            emit_at: None,
        };
        let (slot, task_info) = (self.active.clone(), info.clone());
        drop(tokio::spawn(async move {
            let outcome =
                onboard::login(peer.clone(), task_info.backend_id.clone(), consumer).await;
            clear_slot(&slot, &task_info);
            if let Some(tx) = lock(&gate).take() {
                let err = match outcome {
                    Err(e) => e,
                    Ok(()) => unavailable(),
                };
                let _ = tx.send(Err(err));
                return;
            }
            let r = exit_reason(reason.load(Ordering::Acquire), &outcome, peer.live());
            sink(GuideEvent::Exit(BackendLoginExitEvent {
                session_id: task_info.session_id,
                backend_id: task_info.backend_id,
                reason: r,
            }));
            if peer.live() {
                let _ = Lane::Command.call(&peer, &probe_backends_frame()).await;
            }
        }));
        match start_rx.await {
            Ok(Ok(())) => Ok(info),
            Ok(Err(err)) => Err(err),
            Err(_) => {
                clear_slot(&self.active, &info);
                Err(unavailable())
            }
        }
    }

    pub(crate) fn write_session(&self, page: u64, session_id: &str, input: String) -> Result<()> {
        let bytes = Zeroizing::new(input.into_bytes());
        validate_guide_id(session_id)?;
        if !(1..=1_024).contains(&bytes.len()) {
            return Err(invalid());
        }
        let g = lock(&self.active);
        let Some(s) = g.as_ref() else {
            return Err(ProtocolError::new(ErrorCode::NotFound, "No active login"));
        };
        if s.0 != page || s.1.session_id != session_id {
            return Err(denied());
        }
        s.2.try_send(bytes).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => busy(),
            mpsc::error::TrySendError::Closed(_) => unavailable(),
        })
    }

    pub(crate) fn close_session(&self, page: u64, session_id: &str) -> Result<()> {
        validate_guide_id(session_id)?;
        let g = lock(&self.active);
        let Some(s) = g.as_ref() else {
            return Ok(());
        };
        if s.0 != page || s.1.session_id != session_id {
            return Err(denied());
        }
        let _ = s.3.send(true);
        Ok(())
    }

    pub(crate) fn close_all(&self) {
        if let Some(s) = lock(&self.active).take() {
            let _ = s.3.send(true);
        }
    }
}

struct UiGuideConsumer {
    info: GuideLoginStarted,
    input_rx: mpsc::Receiver<Zeroizing<Vec<u8>>>,
    cancel_rx: watch::Receiver<bool>,
    sink: GuideSink,
    gate: StartGate,
    reason: Arc<AtomicU8>,
    pending: Zeroizing<Vec<u8>>,
    emit_at: Option<Instant>,
}

impl UiGuideConsumer {
    fn cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    fn finish(&mut self, code: u8) -> Result<()> {
        self.flush(true);
        self.reason.store(code, Ordering::Release);
        Ok(())
    }

    fn flush(&mut self, force: bool) {
        let now = Instant::now();
        if self.pending.is_empty() || (!force && self.emit_at.is_some_and(|t| now < t)) {
            return;
        }
        for (chunk, urls) in sanitize_guide_buffer(&mut self.pending, force) {
            (self.sink)(GuideEvent::Output(BackendLoginOutputEvent {
                session_id: self.info.session_id.clone(),
                backend_id: self.info.backend_id.clone(),
                chunk,
                urls,
            }));
            self.emit_at = Some(now + Duration::from_millis(50));
        }
    }

    async fn write_bytes(&mut self, guide: &mut onboard::Guide<'_>, bytes: &[u8]) -> Result<()> {
        if let Err(err) = guide.write(bytes).await {
            let _ = self.finish(REASON_ERROR);
            return Err(err);
        }
        Ok(())
    }
}

impl onboard::Consumer for UiGuideConsumer {
    async fn consume(mut self, guide: &mut onboard::Guide<'_>) -> Result<()> {
        let cancelled = self.cancelled();
        if let Some(tx) = lock(&self.gate).take() {
            let _ = tx.send(
                (!cancelled)
                    .then_some(())
                    .ok_or_else(|| ProtocolError::new(ErrorCode::UserCancelled, "Cancelled")),
            );
        }
        if cancelled {
            return self.finish(REASON_CLOSED);
        }
        loop {
            while !self.cancelled()
                && let Ok(bytes) = self.input_rx.try_recv()
            {
                self.write_bytes(guide, &bytes).await?;
            }
            if self.cancelled() {
                return self.finish(REASON_CLOSED);
            }
            match guide.read().await {
                Ok(onboard::Read::Data(bytes)) => {
                    if self.pending.is_empty() && !bytes.is_empty() && self.emit_at.is_none() {
                        self.emit_at = Some(Instant::now() + Duration::from_millis(50));
                    }
                    let room = (64 * 1_024_usize).saturating_sub(self.pending.len());
                    self.pending
                        .extend_from_slice(&bytes[..bytes.len().min(room)]);
                    self.flush(false);
                }
                Ok(onboard::Read::Eof) => return self.finish(REASON_EOF),
                Ok(onboard::Read::Pending) => {
                    self.flush(false);
                    let now = Instant::now();
                    let wait = match self.emit_at {
                        Some(t) if !self.pending.is_empty() && t > now => t - now,
                        _ => Duration::from_millis(25),
                    };
                    let next = tokio::select! {
                        biased;
                        () = async { let _ = self.cancel_rx.wait_for(|&c| c).await; } => None,
                        maybe = self.input_rx.recv() => maybe.map(Some),
                        () = tokio::time::sleep(wait) => Some(None),
                    };
                    match next {
                        None => return self.finish(REASON_CLOSED),
                        Some(Some(bytes)) => self.write_bytes(guide, &bytes).await?,
                        Some(None) => self.flush(false),
                    }
                }
                Err(err) => {
                    let _ = self.finish(REASON_ERROR);
                    return Err(err);
                }
            }
        }
    }
}
