//! 50ms / 4 KiB producer-side coalescing for consecutive `TextDelta` and
//! `ReasoningDelta` streams, preserving 0ms TTFT and strict monotonic ordering.
use super::*;
use std::sync::{Arc, Condvar, Mutex};

pub(super) const DELTA_COALESCE_WINDOW: Duration = Duration::from_millis(50);
pub(super) const DELTA_COALESCE_BYTES: usize = 4_096;

pub(super) struct PendingFlush {
    pub reasoning: Option<(String, SafeU64, Option<f64>)>,
    pub text: Option<String>,
    pub ttft_ms: Option<SafeU64>,
    pub rate: Option<f64>,
    rate_source: MeasurementSource,
}

impl PendingFlush {
    fn empty(rate_source: MeasurementSource) -> Self {
        Self {
            reasoning: None,
            text: None,
            ttft_ms: None,
            rate: None,
            rate_source,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.reasoning.is_none() && self.text.is_none()
    }
}

struct BufferState {
    lane: Option<Lane>,
    text: String,
    text_since: Option<Instant>,
    text_primed: bool,
    ttft_sent: bool,
    pending_ttft_ms: Option<SafeU64>,
    reasoning: String,
    reasoning_since: Option<Instant>,
    reasoning_primed: bool,
    reasoning_active: SafeU64,
    reasoning_rate: Option<f64>,
    latest_rate: Option<f64>,
    rate_source: MeasurementSource,
    closed: bool,
}

impl BufferState {
    fn take_text_ttft(&mut self, text: Option<&str>, ttft_ms: Option<SafeU64>) -> Option<SafeU64> {
        if !text.is_some_and(|s| !s.is_empty()) || self.ttft_sent {
            return None;
        }
        let value = self.pending_ttft_ms.take().or(ttft_ms);
        if value.is_some() {
            self.ttft_sent = true;
        }
        value
    }
}

impl Default for BufferState {
    fn default() -> Self {
        Self {
            lane: None,
            text: String::new(),
            text_since: None,
            text_primed: true,
            ttft_sent: false,
            pending_ttft_ms: None,
            reasoning: String::new(),
            reasoning_since: None,
            reasoning_primed: true,
            reasoning_active: SafeU64::ZERO,
            reasoning_rate: None,
            latest_rate: None,
            rate_source: MeasurementSource::Estimated,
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

    // Caller holds the same emission gate as the timer. Check the exact
    // concatenation before it becomes eligible for either kind of drain.
    pub(super) fn check_next_text(
        &self,
        next: &str,
        check: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        let st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
        if st.text.is_empty() {
            check(next)
        } else {
            let mut batch = st.text.clone();
            batch.push_str(next);
            check(&batch)
        }
    }

    pub(super) fn buffer_text(
        &mut self,
        rt: &Runtime,
        token: &TurnCancel,
        lane: &Lane,
        chunk: &str,
        (ttft_ms, rate, rate_source): (Option<SafeU64>, Option<f64>, MeasurementSource),
        force: bool,
    ) -> Result<PendingFlush> {
        let mut flush = PendingFlush::empty(rate_source);
        let mut arm_timer = false;
        {
            let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
            st.lane = Some(lane.clone());
            st.latest_rate = rate;
            st.rate_source = rate_source;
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
                if !st.ttft_sent && st.pending_ttft_ms.is_none() {
                    st.pending_ttft_ms = ttft_ms;
                }
                if st.text_primed || force {
                    st.text.push_str(chunk);
                    flush.text = Some(std::mem::take(&mut st.text));
                    flush.ttft_ms = st.take_text_ttft(flush.text.as_deref(), ttft_ms);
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
                        flush.ttft_ms = st.take_text_ttft(flush.text.as_deref(), ttft_ms);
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
        (rate, rate_source): (Option<f64>, MeasurementSource),
    ) -> Result<PendingFlush> {
        let mut flush = PendingFlush::empty(rate_source);
        let mut arm_timer = false;
        {
            let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
            st.lane = Some(lane.clone());
            st.latest_rate = rate;
            st.rate_source = rate_source;
            if !st.text.is_empty() {
                flush.text = Some(std::mem::take(&mut st.text));
                flush.ttft_ms = st.take_text_ttft(flush.text.as_deref(), None);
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

    pub(super) fn drain_all(
        &mut self,
        ttft_ms: Option<SafeU64>,
        rate: Option<f64>,
        source: MeasurementSource,
    ) -> Result<PendingFlush> {
        let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
        let reasoning = (!st.reasoning.is_empty()).then(|| {
            (
                std::mem::take(&mut st.reasoning),
                st.reasoning_active,
                st.reasoning_rate,
            )
        });
        let text = (!st.text.is_empty()).then(|| std::mem::take(&mut st.text));
        let ttft_ms = st.take_text_ttft(text.as_deref(), ttft_ms);
        st.text_since = None;
        st.reasoning_since = None;
        st.text_primed = true;
        st.reasoning_primed = true;
        Ok(PendingFlush {
            reasoning,
            text,
            ttft_ms,
            rate: rate.or(st.latest_rate),
            rate_source: if rate.is_some() {
                source
            } else {
                st.rate_source
            },
        })
    }

    pub(super) fn claim_text_ttft(&mut self, ttft_ms: Option<SafeU64>) -> Result<Option<SafeU64>> {
        let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
        Ok(st.take_text_ttft(Some("x"), ttft_ms))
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
                let ttft_ms = st.take_text_ttft(text.as_deref(), None);
                st.lane.clone().map(|lane| {
                    (
                        lane,
                        PendingFlush {
                            reasoning,
                            text,
                            ttft_ms,
                            rate: st.latest_rate,
                            rate_source: st.rate_source,
                        },
                    )
                })
            }
        };
        let Some((lane, batch)) = to_flush else {
            continue;
        };
        let stop = token.clone();
        let wrote = rt.store.db.call(move |db| {
            publish_pending(db, &stop, |db| {
                lane.check(db)?;
                emit_pending_flush(db, &lane.active, batch)
            })
        });
        if wrote.is_ok() {
            rt.changes.notify();
        }
    }
}

fn publish_pending(
    db: &mut Connection,
    stop: &TurnCancel,
    write: impl FnOnce(&Connection) -> Result<()>,
) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    stop.publish_if_current(|| {
        require(!stop.is_cancelled())?;
        write(&tx)?;
        tx.commit()?;
        Ok(())
    })
    .ok_or(Error::Denied)?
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
        let mut first_ttft = (!delta.is_empty()).then_some(flush.ttft_ms).flatten();
        a.emit_delta(db, delta, |seq, delta| StreamDeltaEvent::TextDelta {
            session_id: a.session_id.clone(),
            turn_id: a.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            delta,
            ttft_ms: first_ttft.take(),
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
                measurement_source: flush.rate_source,
                timestamp_ms: now()?,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod publication_tests {
    use super::*;
    use std::sync::mpsc::{RecvTimeoutError, channel};

    const WAIT: Duration = Duration::from_secs(5);

    fn insert(db: &Connection) -> Result<()> {
        db.execute(
            "INSERT INTO wire_records(kind,id,body) VALUES('r6','timed','{}')",
            [],
        )?;
        Ok(())
    }

    fn count(store: &Store) -> Result<i64> {
        store.db.call(|db| {
            Ok(db.query_row(
                "SELECT count(*) FROM wire_records WHERE kind='r6'",
                [],
                |row| row.get(0),
            )?)
        })
    }

    #[test]
    fn r6_queued_writer_loses_to_revocation_before_dequeue() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        let token = TurnCancel::default();
        let queued = token.clone();
        let (entered, ready) = channel();
        let (release, hold) = channel();
        let (result, done) = channel();
        store.db.try_post(move |_| {
            let _ = entered.send(());
            let _ = hold.recv_timeout(WAIT);
        });
        ready.recv_timeout(WAIT).map_err(|_| Error::Stopped)?;
        store.db.try_post(move |db| {
            let _ = result.send(publish_pending(db, &queued, insert));
        });
        token.revoke_output();
        release.send(()).map_err(|_| Error::Stopped)?;
        assert!(matches!(done.recv_timeout(WAIT), Ok(Err(Error::Denied))));
        assert!(token.output_revoked() && !token.is_cancelled());
        assert_eq!(count(&store)?, 0);
        Ok(())
    }

    #[test]
    fn r6_admitted_writer_finishes_before_revocation_and_fences_later_writes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        let token = TurnCancel::default();
        let writer = token.clone();
        let (entered, ready) = channel();
        let (release, hold) = channel();
        let (result, done) = channel();
        store.db.try_post(move |db| {
            let first = publish_pending(db, &writer, |tx| {
                insert(tx)?;
                entered.send(()).map_err(|_| Error::Stopped)?;
                hold.recv_timeout(WAIT).map_err(|_| Error::Stopped)?;
                Ok(())
            });
            let _ = result.send(first);
        });
        ready.recv_timeout(WAIT).map_err(|_| Error::Stopped)?;
        let (started, attempt) = channel();
        let (finished, revoked) = channel();
        let reject = token.clone();
        let revoker = std::thread::spawn(move || {
            let _ = started.send(());
            reject.revoke_output();
            let _ = finished.send(());
        });
        attempt.recv_timeout(WAIT).map_err(|_| Error::Stopped)?;
        assert_eq!(
            revoked.recv_timeout(Duration::from_millis(25)),
            Err(RecvTimeoutError::Timeout)
        );
        release.send(()).map_err(|_| Error::Stopped)?;
        done.recv_timeout(WAIT).map_err(|_| Error::Stopped)??;
        revoked.recv_timeout(WAIT).map_err(|_| Error::Stopped)?;
        revoker.join().map_err(|_| Error::Stopped)?;
        assert!(token.output_revoked() && !token.is_cancelled());
        assert!(matches!(
            store.db.call(move |db| publish_pending(db, &token, insert)),
            Err(Error::Denied)
        ));
        assert_eq!(count(&store)?, 1);
        Ok(())
    }

    #[test]
    fn inv_v412_sec3_04_09_ttft_latches_only_on_first_non_empty_text() {
        let mut st = BufferState::default();
        // Empty text and reasoning never latch ttft_ms.
        assert_eq!(st.take_text_ttft(None, Some(SafeU64::from_u32(9651))), None);
        assert_eq!(
            st.take_text_ttft(Some(""), Some(SafeU64::from_u32(9651))),
            None
        );
        assert!(!st.ttft_sent);
        // First non-empty text delta latches authoritative monotonic ttft_ms.
        assert_eq!(
            st.take_text_ttft(Some("hello"), Some(SafeU64::from_u32(9651))),
            Some(SafeU64::from_u32(9651))
        );
        assert!(st.ttft_sent);
        // Subsequent text deltas always emit None.
        assert_eq!(
            st.take_text_ttft(Some(" world"), Some(SafeU64::from_u32(9651))),
            None
        );
    }
}
