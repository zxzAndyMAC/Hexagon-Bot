//! 50ms / 4 KiB producer-side coalescing for consecutive `TextDelta` and
//! `ReasoningDelta` streams, preserving 0ms TTFT and strict monotonic ordering.
use super::*;
use std::sync::{Arc, Condvar, Mutex};

pub(super) const DELTA_COALESCE_WINDOW: Duration = Duration::from_millis(50);
pub(super) const DELTA_COALESCE_BYTES: usize = 4_096;

#[derive(Default)]
pub(super) struct PendingFlush {
    pub reasoning: Option<(String, SafeU64, Option<f64>)>,
    pub text: Option<String>,
    pub rate: Option<f64>,
}

impl PendingFlush {
    pub(super) fn is_empty(&self) -> bool {
        self.reasoning.is_none() && self.text.is_none()
    }
}

struct BufferState {
    lane: Option<Lane>,
    text: String,
    text_since: Option<Instant>,
    text_primed: bool,
    reasoning: String,
    reasoning_since: Option<Instant>,
    reasoning_primed: bool,
    reasoning_active: SafeU64,
    reasoning_rate: Option<f64>,
    latest_rate: Option<f64>,
    closed: bool,
}

impl Default for BufferState {
    fn default() -> Self {
        Self {
            lane: None,
            text: String::new(),
            text_since: None,
            text_primed: true,
            reasoning: String::new(),
            reasoning_since: None,
            reasoning_primed: true,
            reasoning_active: SafeU64::ZERO,
            reasoning_rate: None,
            latest_rate: None,
            closed: false,
        }
    }
}

pub(super) struct DeltaCoalescer {
    gate: Arc<Mutex<()>>,
    inner: Arc<(Mutex<BufferState>, Condvar)>,
    flusher: Option<WorkerHandle>,
}

impl Default for DeltaCoalescer {
    fn default() -> Self {
        Self {
            gate: Arc::new(Mutex::new(())),
            inner: Arc::new((Mutex::new(BufferState::default()), Condvar::new())),
            flusher: None,
        }
    }
}

impl Drop for DeltaCoalescer {
    fn drop(&mut self) {
        self.close();
    }
}

impl DeltaCoalescer {
    pub(super) fn gate(&self) -> Arc<Mutex<()>> {
        self.gate.clone()
    }

    pub(super) fn close(&mut self) {
        if let Ok(mut st) = self.inner.0.lock() {
            st.closed = true;
            self.inner.1.notify_all();
        }
        if let Some(handle) = self.flusher.take() {
            let _ = handle.join();
        }
    }

    pub(super) fn reset(&mut self) {
        self.close();
        self.inner = Arc::new((Mutex::new(BufferState::default()), Condvar::new()));
    }

    pub(super) fn buffer_text(
        &mut self,
        rt: &Runtime,
        token: &TurnCancel,
        lane: &Lane,
        chunk: &str,
        rate: Option<f64>,
        force: bool,
    ) -> Result<PendingFlush> {
        let mut flush = PendingFlush::default();
        let mut arm_timer = false;
        {
            let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
            st.lane = Some(lane.clone());
            st.latest_rate = rate;
            if !st.reasoning.is_empty() {
                flush.reasoning = Some((
                    std::mem::take(&mut st.reasoning),
                    st.reasoning_active,
                    st.reasoning_rate,
                ));
                st.reasoning_since = None;
                st.reasoning_primed = true;
            }
            if !chunk.is_empty() {
                if st.text_primed || force {
                    st.text.push_str(chunk);
                    flush.text = Some(std::mem::take(&mut st.text));
                    st.text_since = None;
                    st.text_primed = force;
                    flush.rate = rate;
                } else {
                    if st.text.is_empty() {
                        st.text_since = Some(Instant::now());
                    }
                    st.text.push_str(chunk);
                    let due = st.text.len() >= DELTA_COALESCE_BYTES
                        || st
                            .text_since
                            .is_some_and(|t| t.elapsed() >= DELTA_COALESCE_WINDOW);
                    if due {
                        flush.text = Some(std::mem::take(&mut st.text));
                        st.text_since = None;
                        flush.rate = rate;
                    } else {
                        arm_timer = true;
                    }
                }
            }
        }
        if arm_timer {
            self.ensure_flusher(rt, token);
            self.inner.1.notify_one();
        }
        Ok(flush)
    }

    pub(super) fn buffer_reasoning(
        &mut self,
        rt: &Runtime,
        token: &TurnCancel,
        lane: &Lane,
        chunk: &str,
        active: SafeU64,
        rate: Option<f64>,
    ) -> Result<PendingFlush> {
        let mut flush = PendingFlush::default();
        let mut arm_timer = false;
        {
            let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
            st.lane = Some(lane.clone());
            st.latest_rate = rate;
            if !st.text.is_empty() {
                flush.text = Some(std::mem::take(&mut st.text));
                st.text_since = None;
                st.text_primed = true;
            }
            if !chunk.is_empty() {
                st.reasoning_active = active;
                st.reasoning_rate = rate;
                if st.reasoning_primed {
                    st.reasoning.push_str(chunk);
                    flush.reasoning = Some((std::mem::take(&mut st.reasoning), active, rate));
                    st.reasoning_since = None;
                    st.reasoning_primed = false;
                    flush.rate = rate;
                } else {
                    if st.reasoning.is_empty() {
                        st.reasoning_since = Some(Instant::now());
                    }
                    st.reasoning.push_str(chunk);
                    let due = st.reasoning.len() >= DELTA_COALESCE_BYTES
                        || st
                            .reasoning_since
                            .is_some_and(|t| t.elapsed() >= DELTA_COALESCE_WINDOW);
                    if due {
                        flush.reasoning = Some((std::mem::take(&mut st.reasoning), active, rate));
                        st.reasoning_since = None;
                        flush.rate = rate;
                    } else {
                        arm_timer = true;
                    }
                }
            }
        }
        if arm_timer {
            self.ensure_flusher(rt, token);
            self.inner.1.notify_one();
        }
        Ok(flush)
    }

    pub(super) fn drain_all(&mut self, rate: Option<f64>) -> Result<PendingFlush> {
        let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
        let reasoning = (!st.reasoning.is_empty()).then(|| {
            (
                std::mem::take(&mut st.reasoning),
                st.reasoning_active,
                st.reasoning_rate,
            )
        });
        let text = (!st.text.is_empty()).then(|| std::mem::take(&mut st.text));
        st.text_since = None;
        st.reasoning_since = None;
        st.text_primed = true;
        st.reasoning_primed = true;
        Ok(PendingFlush {
            reasoning,
            text,
            rate: rate.or(st.latest_rate),
        })
    }

    fn ensure_flusher(&mut self, rt: &Runtime, token: &TurnCancel) {
        if self.flusher.is_some() {
            return;
        }
        let gate = self.gate.clone();
        let inner = self.inner.clone();
        let rt = rt.clone();
        let token = token.clone();
        if let Ok(handle) = spawn_worker("delta-coalesce", move || {
            flusher_loop(gate, inner, rt, token);
        }) {
            self.flusher = Some(handle);
        }
    }
}

fn flusher_loop(
    gate: Arc<Mutex<()>>,
    inner: Arc<(Mutex<BufferState>, Condvar)>,
    rt: Runtime,
    token: TurnCancel,
) {
    loop {
        let wait = {
            let Ok(mut st) = inner.0.lock() else { return };
            loop {
                if st.closed || token.is_cancelled() {
                    return;
                }
                let next = [st.text_since, st.reasoning_since]
                    .into_iter()
                    .flatten()
                    .map(|since| since + DELTA_COALESCE_WINDOW)
                    .min();
                match next {
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            break Some(Duration::ZERO);
                        }
                        let (next_st, _) = match inner.1.wait_timeout(st, deadline - now) {
                            Ok(pair) => pair,
                            Err(_) => return,
                        };
                        st = next_st;
                    }
                    None => {
                        st = match inner.1.wait(st) {
                            Ok(guard) => guard,
                            Err(_) => return,
                        };
                    }
                }
            }
        };
        if wait.is_none() || token.is_cancelled() {
            return;
        }
        let Ok(_emit_guard) = gate.lock() else { return };
        let to_flush = {
            let Ok(mut st) = inner.0.lock() else { return };
            if st.closed || token.is_cancelled() {
                return;
            }
            let now = Instant::now();
            let text_due = !st.text.is_empty()
                && st
                    .text_since
                    .is_some_and(|t| now.duration_since(t) >= DELTA_COALESCE_WINDOW);
            let reason_due = !st.reasoning.is_empty()
                && st
                    .reasoning_since
                    .is_some_and(|t| now.duration_since(t) >= DELTA_COALESCE_WINDOW);
            if !text_due && !reason_due {
                None
            } else {
                let reasoning = reason_due.then(|| {
                    st.reasoning_since = None;
                    (
                        std::mem::take(&mut st.reasoning),
                        st.reasoning_active,
                        st.reasoning_rate,
                    )
                });
                let text = text_due.then(|| {
                    st.text_since = None;
                    std::mem::take(&mut st.text)
                });
                st.lane.clone().map(|lane| {
                    (
                        lane,
                        PendingFlush {
                            reasoning,
                            text,
                            rate: st.latest_rate,
                        },
                    )
                })
            }
        };
        let Some((lane, batch)) = to_flush else {
            continue;
        };
        let stop = token.clone();
        let wrote = rt.store.db.write(move |db| {
            require(!stop.is_cancelled())?;
            lane.check(db)?;
            emit_pending_flush(db, &lane.active, batch)
        });
        if wrote.is_ok() {
            rt.changes.notify();
        }
    }
}

pub(super) fn emit_pending_flush(db: &Connection, a: &Active, flush: PendingFlush) -> Result<()> {
    let t = &a.summary;
    if let Some((delta, active, rate)) = flush.reasoning {
        a.emit_delta(db, delta, |seq, delta| StreamDeltaEvent::ReasoningDelta {
            session_id: a.session_id.clone(),
            turn_id: a.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            delta,
            elapsed_ms: active,
            live_tok_per_sec: rate,
        })?;
    }
    if let Some(delta) = flush.text {
        a.emit_delta(db, delta, |seq, delta| StreamDeltaEvent::TextDelta {
            session_id: a.session_id.clone(),
            turn_id: a.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            delta,
        })?;
    }
    if let Some(live_tok_per_sec) = flush.rate {
        usage::publish(
            db,
            &a.turn_id,
            UsageMicroCardTick {
                live_tok_per_sec,
                primary_backend_id: Some(t.backend_id.clone()),
                primary_backend_name: Some(t.model_id.clone()),
                primary_remaining_percent: None,
                measurement_source: MeasurementSource::Estimated,
                timestamp_ms: now()?,
            },
        )?;
    }
    Ok(())
}
