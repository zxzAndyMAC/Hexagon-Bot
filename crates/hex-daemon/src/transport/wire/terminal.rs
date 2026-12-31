use super::*;
use crate::pty::{Event, Input, Terminal};
use ProcessCleanupStatus as Cleanup;
use PtyStreamEvent as E;
use resources::Owner;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use uuid::Uuid;

#[derive(Default, Clone)]
pub(super) struct Pool {
    jobs: Arc<Mutex<HashMap<PtySessionId, Arc<Job>>>>,
    cli_exits: Arc<Mutex<HashMap<PtySessionId, Cleanup>>>,
    session_guards: Arc<Mutex<HashMap<SessionId, crate::pty::proc_host::ManagedProcSessionGuard>>>,
}
pub(super) struct PtySubGuard(Arc<Job>);
impl PtySubGuard {
    fn new(job: Arc<Job>) -> Self {
        job.subscribers.fetch_add(1, Ordering::AcqRel);
        Self(job)
    }
}
impl Drop for PtySubGuard {
    fn drop(&mut self) {
        self.0.subscribers.fetch_sub(1, Ordering::AcqRel);
    }
}
struct Job {
    pgid: i32,
    owner: Owner,
    input: Input,
    express: AtomicUsize,
    sending: Mutex<()>,
    stop: Arc<AtomicBool>,
    cli_held: AtomicBool,
    subscribers: AtomicUsize,
    log: Arc<Mutex<Log>>,
    tail: Option<Arc<Mutex<crate::pty::cli_lease::BoundedTailRing>>>,
    thread: Mutex<Option<thread::JoinHandle<Result<()>>>>,
}
impl Job {
    fn pinned(&self) -> bool {
        self.cli_held.load(Ordering::Acquire)
            || self.subscribers.load(Ordering::Acquire) > 0
            || !self.log.lock().is_ok_and(|l| l.exit.is_some())
    }
    fn stop(&self) -> Result<Cleanup> {
        self.stop.store(true, Ordering::Release);
        let mut worker = self.thread.lock().map_err(|_| Error::Stopped)?;
        if let Some(t) = worker.take() {
            t.join().map_err(|_| Error::Stopped)??;
        }
        self.log
            .lock()
            .map_err(|_| Error::Stopped)?
            .exit
            .ok_or(Error::Stopped)
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
impl Pool {
    fn active_session_identities(
        &self,
        app: Uuid,
        sid: &SessionId,
    ) -> Result<Vec<crate::pty::port_scan::OwnedProcessIdentity>> {
        let jobs = self.jobs.lock().map_err(|_| Error::Stopped)?;
        let mut active = Vec::new();
        for (id, j) in jobs.iter() {
            if j.owner.app == app
                && j.owner.session.as_ref() == Some(sid)
                && j.pgid > 1
                && !j.stop.load(Ordering::Acquire)
                && j.log.lock().map_err(|_| Error::Stopped)?.exit.is_none()
            {
                active.push(crate::pty::port_scan::OwnedProcessIdentity {
                    proc_id: None,
                    run_ref_id: id.as_str().to_owned(),
                    pid: j.pgid as u32,
                    pgid: j.pgid,
                });
            }
        }
        Ok(active)
    }

    fn evict_for_slot(jobs: &mut HashMap<PtySessionId, Arc<Job>>) {
        if jobs.len() >= 16 {
            jobs.retain(|_, j| j.pinned());
        }
        // Under full 16-slot churn, exited non-CLI jobs can leave the pool map
        // because active subscribers hold their own `PtySubGuard(Arc<Job>)` to
        // drain `PtyStreamEvent::Exited` cleanly without spurious `ResyncRequired`.
        if jobs.len() >= 16 {
            jobs.retain(|_, j| {
                j.cli_held.load(Ordering::Acquire) || !j.log.lock().is_ok_and(|l| l.exit.is_some())
            });
        }
    }

    fn record_cli_exit(&self, id: PtySessionId, status: Cleanup) {
        if let Ok(mut exits) = self.cli_exits.lock() {
            if exits.len() >= 256 && !exits.contains_key(&id) {
                exits.retain(|_, v| *v != Cleanup::Confirmed);
                if exits.len() >= 256 {
                    exits.clear();
                }
            }
            exits.insert(id, status);
        }
    }

    pub(super) fn cli_exit_confirmed(&self, id: &PtySessionId) -> bool {
        self.cli_exits
            .lock()
            .is_ok_and(|exits| exits.get(id) == Some(&Cleanup::Confirmed))
    }

    pub(super) fn reap_exited(&self) {
        if let Ok(mut jobs) = self.jobs.try_lock() {
            jobs.retain(|_, j| j.pinned());
            jobs.shrink_to_fit();
        }
    }
    pub(super) fn release_cli(&self, id: &PtySessionId) {
        if let Ok(jobs) = self.jobs.lock()
            && let Some(job) = jobs.get(id)
        {
            if let Some(tail) = &job.tail
                && let Ok(mut ring) = tail.lock()
            {
                ring.clear();
            }
            job.cli_held.store(false, Ordering::Release);
        }
        if let Ok(mut exits) = self.cli_exits.lock() {
            exits.remove(id);
        }
    }
    pub(super) fn ensure_session_guard(&self, sid: SessionId) {
        if let Ok(mut guards) = self.session_guards.lock() {
            guards.entry(sid.clone()).or_insert_with(|| {
                crate::pty::proc_host::ManagedProcHost::global().session_guard(sid)
            });
        }
    }

    /// Triggers session-level `AgentTreeTeardownGuard` cascade cleanup for managed processes,
    /// staged chunked uploads, and ADE browser contexts (`INV-ADE-06, 09, 16, 26`).
    pub(super) fn teardown_session(&self, sid: &SessionId) -> Result<()> {
        let guard = self
            .session_guards
            .lock()
            .ok()
            .and_then(|mut g| g.remove(sid));
        w3_work::files::shared_chunked_uploads().cleanup_session(sid);
        turns::live::tools::browser_tools::AdeBrowserGateway::global().revoke_session(sid);
        if let Some(g) = guard {
            g.trigger();
        }
        crate::pty::proc_host::ManagedProcHost::global()
            .teardown_session(sid)
            .map(|_| ())
    }

    /// Non-blocking `CancelTurn` cascade: spawns teardown on a short helper thread so
    /// Step 1 of `CancelTurn` never acquires DB locks or exceeds the `<= 50ms` budget.
    pub(super) fn teardown_session_async(&self, sid: SessionId) {
        let guard = self
            .session_guards
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&sid));
        w3_work::files::shared_chunked_uploads().cleanup_session(&sid);
        let _ = thread::Builder::new()
            .name("proc-cancel-teardown".into())
            .spawn(move || {
                if let Some(g) = guard {
                    g.trigger();
                }
                let _ = crate::pty::proc_host::ManagedProcHost::global().teardown_session(&sid);
            });
    }

    pub(super) fn revoke(
        &self,
        scope: &WorkspaceScopeId,
        generation: &str,
        check: fn() -> bool,
    ) -> Result<()> {
        let mut jobs = self.jobs.lock().map_err(|_| Error::Stopped)?;
        let ids = jobs
            .iter()
            .filter(|(_, j)| {
                j.owner.scope.as_ref() == Some(scope)
                    && j.owner.generation.as_deref() == Some(generation)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let retired = ids
            .into_iter()
            .filter_map(|id| jobs.remove(&id).map(|job| (id, job)))
            .collect::<Vec<_>>();
        // Record `Unknown` BEFORE dropping the `jobs` lock so any concurrent
        // `ReconcileCliPtyExit` interleaving fails closed until `stop()` + `check()` confirm.
        for (id, j) in &retired {
            if j.cli_held.load(Ordering::Acquire) {
                self.record_cli_exit(id.clone(), Cleanup::Unknown);
            }
        }
        drop(jobs);
        let mut result = Ok(());
        for (id, j) in retired {
            if let Some(sid) = &j.owner.session {
                let guard = self
                    .session_guards
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(sid));
                if let Some(g) = guard {
                    g.trigger();
                }
                w3_work::files::shared_chunked_uploads().cleanup_session(sid);
            }
            let confirmed = matches!(j.stop(), Ok(Cleanup::Confirmed)) && check();
            if j.cli_held.load(Ordering::Acquire) && confirmed {
                self.record_cli_exit(id, Cleanup::Confirmed);
            }
            if !confirmed {
                result = Err(Error::OutcomeUnknown);
            }
        }
        // Cascade workspace revocation to managed dev servers, staged uploads, and ADE browser (`INV-ADE-09, 16, 26`).
        w3_work::files::shared_chunked_uploads().cleanup_workspace(scope);
        if let Ok(ts) = now() {
            w3_work::files::shared_chunked_uploads().purge_expired(ts.get());
        }
        turns::live::tools::browser_tools::AdeBrowserGateway::global()
            .revoke_workspace(scope, generation);
        if crate::pty::proc_host::ManagedProcHost::global()
            .teardown_workspace(scope, generation)
            .is_err()
        {
            result = Err(Error::OutcomeUnknown);
        }
        result
    }
}

#[derive(Default)]
struct Log {
    // The frozen protocol sends the summary only at start. Retain its
    // final state with the replayable exit, independent of command hints.
    summary: Option<PtySessionSummary>,
    head: u64,
    bytes: usize,
    events: VecDeque<(u64, E, usize)>,
    exit: Option<Cleanup>,
}
impl Log {
    fn push(&mut self, mut event: E) -> Result<()> {
        // A slow subscriber gets ResyncRequired, never a sequence patched
        // over a gap. Retain at most 64 KiB of text and 256 event records.
        let size = match &event {
            E::OutputChunk { data, .. } => data.len(),
            E::Osc7501 { event, .. } => event.status_text.len(),
            E::Exited { cleanup, .. } => {
                self.exit = Some(*cleanup);
                0
            }
        };
        let mut dropped = 0;
        while self.bytes + size > 65536 || self.events.len() >= 256 {
            let (_, _, n) = self.events.pop_front().ok_or(Error::Invalid)?;
            self.bytes -= n;
            dropped += n;
        }
        if dropped > 0
            && let E::OutputChunk { backpressure, .. } = &mut event
        {
            // A single publication may both evict older history and
            // report a line that overran the decoder budget.
            let previous = backpressure
                .as_ref()
                .map_or(0, |v| v.dropped_bytes.get() as usize);
            *backpressure = Some(notice(previous.saturating_add(dropped))?);
        }
        self.bytes += size;
        self.head += 1;
        self.events.push_back((self.head, event, size));
        Ok(())
    }
    fn text(&mut self, id: &PtySessionId, mut data: &str, loss: usize) -> Result<()> {
        let mut loss = loss;
        while !data.is_empty() || loss > 0 {
            let seq = safe(self.head + 1)?;
            let timestamp_ms = now()?;
            let chunk = |s: &str, backpressure| E::OutputChunk {
                pty_session_id: id.clone(),
                seq,
                data: s.to_owned(),
                backpressure,
                timestamp_ms,
            };
            // Sequence numbers belong to published chunks. Budget for any
            // future subscriber (128 bytes, all six-byte JSON escapes), a
            // maximal epoch and a notice even if there is no loss today.
            let test = ServerFrame::StreamEvent {
                subscription_id: SubscriptionId::new("\u{1}".repeat(128)),
                daemon_instance_epoch: safe((1 << 53) - 1)?,
                seq,
                payload: StreamPayload::PtyOutput {
                    event: chunk("", Some(notice(65536)?)),
                },
            };
            let mut budget = 60 * 1024 - json(&test)?.len() - 16;
            let mut bytes = 0;
            for c in data.chars() {
                let n = match c {
                    '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
                    c if c < ' ' => 6,
                    _ => c.len_utf8(),
                };
                if n > budget {
                    break;
                }
                budget -= n;
                bytes += c.len_utf8();
            }
            let (part, tail) = data.split_at(bytes);
            let mut check = test;
            if let ServerFrame::StreamEvent {
                payload: StreamPayload::PtyOutput { event },
                ..
            } = &mut check
            {
                *event = chunk(part, Some(notice((1 << 53) - 1)?));
            }
            valid(
                serde_json::to_vec(&check)
                    .map_err(|_| Error::Invalid)?
                    .len()
                    <= 60 * 1024,
            )?;
            self.push(chunk(
                part,
                if loss > 0 { Some(notice(loss)?) } else { None },
            ))?;
            loss = 0;
            data = tail;
        }
        Ok(())
    }
}
fn notice(n: usize) -> Result<PtyBackpressureNotice> {
    Ok(PtyBackpressureNotice {
        dropped_bytes: safe(n as u64)?,
        truncated: true,
        coalesced_chunks: 0,
    })
}
impl Log {
    fn osc(
        &mut self,
        id: &PtySessionId,
        e: Event,
        redact: &hex_core::SecretRedactor,
    ) -> Result<()> {
        let (phase, status_text, truncated, exit_code, command_label) = match e {
            Event::Status(v) => {
                let phase = if v.state == "done" {
                    Osc7501CommandPhase::CommandCompleted
                } else {
                    Osc7501CommandPhase::StatusUpdate
                };
                let text = format!("{} {}", v.state, v.update.status_text())
                    .trim_end()
                    .to_owned();
                if redact.inspect(&text).is_err() || redact.inspect(&v.title).is_err() {
                    return Ok(());
                }
                (
                    phase,
                    text,
                    v.update.was_truncated(),
                    None,
                    (!v.title.is_empty()).then_some(v.title),
                )
            }
            Event::Finished(code) => (
                Osc7501CommandPhase::CommandCompleted,
                String::new(),
                false,
                Some(i32::from(code)),
                None,
            ),
            Event::Probe => return Ok(()),
        };
        let seq = safe(self.head + 1)?;
        self.push(E::Osc7501 {
            seq,
            event: Osc7501Event {
                pty_session_id: id.clone(),
                phase,
                status_text,
                truncated,
                exit_code,
                command_label,
                duration_ms: None,
                observed_at_ms: now()?,
            },
        })?;
        Ok(())
    }
}

#[derive(Default)]
struct PendingLine {
    published: usize,
    text: String,
    markers: Vec<(usize, Event)>,
    lost: usize,
}
// A partial token can be shorter than the threshold in SecretRedactor.
// Retain the full logical line for inspection across all idle boundaries.
fn risky_tail(text: &str) -> bool {
    let trimmed = text.trim_end();
    let tail = trimmed
        .rsplit(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c))
        .next()
        .unwrap_or("");
    !tail.is_empty()
        && (tail.len() >= 12
            || [
                "sk-",
                "AIza",
                "github_pat_",
                "ghp_",
                "gho_",
                "ghs_",
                "ghu_",
                "ghr_",
                "xox",
                "glpat-",
                "AKIA",
                "ASIA",
                "eyJ",
                "Bearer",
                "Basic",
                "-----BEGIN",
            ]
            .iter()
            .any(|key| key.starts_with(tail) || tail.starts_with(key)))
        || trimmed
            .split_ascii_whitespace()
            .rev()
            .take(2)
            .any(|s| s.eq_ignore_ascii_case("bearer") || s.eq_ignore_ascii_case("basic"))
}
impl PendingLine {
    fn idle(
        &mut self,
        out: &mut Log,
        id: &PtySessionId,
        redact: &hex_core::SecretRedactor,
    ) -> Result<bool> {
        if self.text.len() <= self.published || self.lost != 0 {
            return Ok(false);
        }
        let plain = crate::pty::strip_ansi_escapes(&self.text);
        if redact.inspect(&self.text).is_err()
            || redact.inspect(&plain).is_err()
            || risky_tail(&plain)
        {
            return Ok(false);
        }
        for (offset, event) in self.markers.drain(..) {
            out.text(id, &self.text[self.published..offset], 0)?;
            self.published = offset;
            out.osc(id, event, redact)?;
        }
        out.text(id, &self.text[self.published..], 0)?;
        self.published = self.text.len();
        Ok(true)
    }
    fn feed(
        &mut self,
        text: &str,
        end: bool,
        ready: &mut String,
        out: &mut Log,
        id: &PtySessionId,
        redact: &hex_core::SecretRedactor,
    ) -> Result<()> {
        for part in text.split_inclusive('\n').chain(end.then_some("")) {
            if self.lost > 0 || self.text.len() + part.len() > 65536 {
                self.lost += self.text.len() + part.len();
                self.text.clear();
            } else {
                self.text.push_str(part);
            }
            if !part.ends_with('\n') && !end {
                continue;
            }
            // OSC is not a redaction boundary, nor are ANSI SGR escapes.
            // Inspect both raw and ANSI-stripped text before publishing (`INV-ADE-08`).
            let stripped = crate::pty::strip_ansi_escapes(&self.text);
            let visible = self.lost == 0
                && redact.inspect(&self.text).is_ok()
                && redact.inspect(&stripped).is_ok();
            if !visible && self.lost == 0 {
                ready.push_str("[redacted]\n");
            }
            let mut start = std::mem::take(&mut self.published);
            for (offset, e) in self.markers.drain(..) {
                if visible {
                    ready.push_str(&self.text[start..offset]);
                    start = offset;
                }
                out.text(id, ready, std::mem::take(&mut self.lost))?;
                ready.clear();
                out.osc(id, e, redact)?;
            }
            if visible {
                ready.push_str(&self.text[start..]);
            }
            if self.lost > 0 {
                out.text(id, ready, std::mem::take(&mut self.lost))?;
                ready.clear();
            }
            self.text.clear();
        }
        Ok(())
    }
}
fn monitor(
    mut p: Terminal,
    id: PtySessionId,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Log>>,
    tail: Option<Arc<Mutex<crate::pty::cli_lease::BoundedTailRing>>>,
    changes: Changes,
) -> Result<()> {
    let mut line = PendingLine::default();
    let redact = hex_core::SecretRedactor::new();
    let pump = (|| -> Result<bool> {
        loop {
            let stopping = stop.load(Ordering::Acquire);
            let frame = if stopping {
                None
            } else {
                match p.next_frame(Duration::from_millis(50)) {
                    Ok(f) => f,
                    Err(Error::Timeout) => {
                        let mut out = log.lock().map_err(|_| Error::Stopped)?;
                        if line.idle(&mut out, &id, &redact)? {
                            drop(out);
                            changes.notify();
                        }
                        continue;
                    }
                    Err(_) => None,
                }
            };
            let mut ready = String::new();
            let mut l = log.lock().map_err(|_| Error::Stopped)?;
            let Some(frame) = frame else {
                line.feed("", true, &mut ready, &mut l, &id, &redact)?;
                l.text(&id, &ready, 0)?;
                return Ok(stopping);
            };
            let text = &frame.text;
            if let Some(ring) = &tail
                && let Ok(mut guard) = ring.lock()
            {
                guard.push(&frame.text);
            }
            let mut start = 0;
            require(p.wire_offsets().len() == frame.events.len())?;
            for (&offset, event) in p.wire_offsets().iter().zip(frame.events) {
                line.feed(
                    &String::from_utf8_lossy(text.get(start..offset).ok_or(Error::Invalid)?),
                    false,
                    &mut ready,
                    &mut l,
                    &id,
                    &redact,
                )?;
                start = offset;
                if line.text.is_empty() && line.lost == 0 {
                    l.text(&id, &ready, 0)?;
                    ready.clear();
                    l.osc(&id, event, &redact)?;
                } else if line.markers.len() < 256 {
                    line.markers.push((line.text.len(), event));
                } else {
                    // Keep hostile marker floods bounded like the delivery log.
                    // Drop the whole line, never a potentially sensitive prefix.
                    line.lost += line.text.len();
                    line.text.clear();
                }
            }
            line.feed(
                &String::from_utf8_lossy(&text[start..]),
                false,
                &mut ready,
                &mut l,
                &id,
                &redact,
            )?;
            l.text(&id, &ready, 0)?;
            drop(l);
            changes.notify();
        }
    })();
    let stopped_by_host = pump.unwrap_or(true);
    let report = p.stop();
    let cleanup = match report.as_ref().map(|r| r.group_cleanup) {
        Ok(crate::platform::Cleanup::Confirmed) => Cleanup::Confirmed,
        Ok(crate::platform::Cleanup::Partial) => Cleanup::Partial,
        _ => Cleanup::Unknown,
    };
    let mut l = log.lock().map_err(|_| Error::Stopped)?;
    l.exit = Some(cleanup);
    let seq = safe(l.head + 1)?;
    // A shell can trap TERM and return success. Once the monitor chose
    // cancellation, the numeric wait status no longer describes completion.
    // A later stop on an already observed natural EOF cannot rewrite it.
    let code = report
        .ok()
        .and_then(|r| r.leader_exit)
        .and_then(|e| e.code());
    let summary = l.summary.as_mut().ok_or(Error::Stopped)?;
    summary.state = if stopped_by_host || code.is_none() {
        PtySessionState::Terminated
    } else {
        PtySessionState::Exited
    };
    let exit_code = (summary.state == PtySessionState::Exited)
        .then_some(code)
        .flatten();
    l.push(E::Exited {
        pty_session_id: id,
        seq,
        exit_code,
        cleanup,
        timestamp_ms: now()?,
    })?;
    drop(l);
    changes.notify();
    Ok(())
}
fn size(d: PtyDimensions) -> Result<()> {
    valid((1..=4096).contains(&d.rows) && (1..=4096).contains(&d.cols))
}
impl Kernel {
    fn job(&self, s: &Session, id: &PtySessionId) -> Result<Arc<Job>> {
        let job = self
            .resources
            .terminals
            .jobs
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .cloned()
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        if self.owner(s, job.owner.session.clone(), job.owner.scope.clone())? != job.owner {
            return Err(Error::Denied);
        }
        Ok(job)
    }
    pub(super) fn attach_pty_subscriber(
        &self,
        s: &Session,
        id: &PtySessionId,
    ) -> Option<PtySubGuard> {
        self.job(s, id).ok().map(PtySubGuard::new)
    }

    pub(super) fn pty_page(
        &self,
        s: &Session,
        id: &PtySessionId,
        cursor: SafeU64,
        attached: Option<&PtySubGuard>,
    ) -> Result<streams::Page> {
        let job = if let Some(guard) = attached {
            let job = guard.0.clone();
            if self.owner(s, job.owner.session.clone(), job.owner.scope.clone())? != job.owner {
                return Err(Error::Denied);
            }
            job
        } else {
            match self.job(s, id) {
                Err(Error::Rpc(ErrorCode::NotFound)) if cursor != SafeU64::ZERO => {
                    return Ok((SafeU64::ZERO, None));
                }
                v => v?,
            }
        };
        let l = job.log.lock().map_err(|_| Error::Stopped)?;
        let next = l
            .events
            .iter()
            .find(|(seq, _, _)| *seq == cursor.get() + 1)
            .map(|(_, e, _)| {
                (
                    cursor.checked_add(1).unwrap_or(cursor),
                    StreamPayload::PtyOutput { event: e.clone() },
                )
            });
        Ok((safe(l.head)?, next))
    }

    /// Clean daemon shutdown: reap live PTYs and durably mark CLI leases whose process
    /// groups were explicitly confirmed exited (`Cleanup::Confirmed`) as `reconciling_on_exit`.
    pub(in crate::transport) fn shutdown_cli_ptys(&self) {
        let drained: Vec<(PtySessionId, Arc<Job>)> = self
            .resources
            .terminals
            .jobs
            .lock()
            .map(|mut jobs| jobs.drain().collect())
            .unwrap_or_default();
        let mut confirmed_ids = Vec::new();
        for (id, job) in drained {
            let is_cli = job.cli_held.load(Ordering::Acquire);
            if matches!(job.stop(), Ok(Cleanup::Confirmed)) && (self.cleanup_check)() && is_cli {
                confirmed_ids.push(id);
            }
        }
        if let Ok(exits) = self.resources.terminals.cli_exits.lock() {
            for (id, status) in exits.iter() {
                if *status == Cleanup::Confirmed {
                    confirmed_ids.push(id.clone());
                }
            }
        }
        if !confirmed_ids.is_empty() {
            let _ = self.store.db.write(move |db| {
                for id in confirmed_ids {
                    let _ = db.execute(
                        "UPDATE cli_interop_leases SET state='reconciling_on_exit' WHERE pty_session_id=?1 AND state='cli_pty_owner'",
                        [id.as_str()],
                    );
                }
                Ok(())
            });
        }
    }
    pub(super) fn terminal(&self, s: &Session, c: C) -> Result<A> {
        // Serialize just dispatch against the unbind commit. No SQLite
        // transaction owns a process or waits on a master descriptor.
        let _delivery = self.store.mcp.boundary.read().map_err(|_| Error::Denied)?;
        match c {
            C::StartPtySession {
                session_id,
                workspace_scope_id,
                dimensions,
                initial_label,
            } => {
                size(dimensions)?;
                if let Some(label) = &initial_label {
                    clean(label)?;
                }
                let owner = self.owner(s, session_id.clone(), workspace_scope_id.clone())?;
                let _admission = self
                    .store
                    .scm
                    .admission
                    .try_read()
                    .map_err(|_| Error::Denied)?;
                self.resources.trees.admit_terminal(&owner)?;
                let cwd = workspace_scope_id
                    .as_ref()
                    .map(|id| self.directory(id))
                    .transpose()?
                    .unwrap_or_else(|| "/".into());
                let key = Uuid::now_v7();
                self.authorize(s, key, Op::Run)?;
                let id = PtySessionId::new(key.to_string());
                let terminal = if initial_label.is_some() {
                    Terminal::managed_interactive(&cwd, dimensions, None, None)?
                } else {
                    Terminal::managed(&cwd, dimensions)?
                };
                let title = initial_label
                    .filter(|s| s != "interactive")
                    .or_else(|| Some(terminal.shell_name().to_owned()));
                let pty = PtySessionSummary {
                    pty_session_id: id.clone(),
                    session_id,
                    workspace_scope_id,
                    dimensions,
                    state: PtySessionState::Running,
                    started_at_ms: now()?,
                    title,
                    raw_ansi: true,
                };
                let pgid = terminal.owned_group();
                let input = terminal.input()?;
                let stop = Arc::new(AtomicBool::new(false));
                let log = Arc::new(Mutex::new(Log {
                    summary: Some(pty.clone()),
                    ..Log::default()
                }));
                if self.owner(s, owner.session.clone(), owner.scope.clone())? != owner {
                    return Err(Error::Denied);
                }
                if let Some(sid) = &owner.session {
                    self.resources.terminals.ensure_session_guard(sid.clone());
                }
                let mut jobs = self
                    .resources
                    .terminals
                    .jobs
                    .lock()
                    .map_err(|_| Error::Stopped)?;
                Pool::evict_for_slot(&mut jobs);
                if jobs.len() >= 16 {
                    return Err(Error::Rpc(ErrorCode::QuotaExhausted));
                }
                let (token, events, changes, target) =
                    (stop.clone(), log.clone(), self.changes.clone(), id.clone());
                let worker = thread::Builder::new()
                    .name("pty-output".into())
                    .spawn(move || monitor(terminal, target, token, events, None, changes))?;
                jobs.insert(
                    id,
                    Arc::new(Job {
                        pgid,
                        owner,
                        input,
                        express: AtomicUsize::new(0),
                        sending: Mutex::new(()),
                        stop,
                        cli_held: AtomicBool::new(false),
                        subscribers: AtomicUsize::new(0),
                        log,
                        tail: None,
                        thread: Mutex::new(Some(worker)),
                    }),
                );
                Ok(A::PtySessionStarted { pty })
            }
            C::WritePtyInput {
                pty_session_id,
                data,
                lane,
            } => {
                let j = self.job(s, &pty_session_id)?;
                valid(!data.is_empty() && data.len() <= MAX_PTY_INPUT_BYTES)?;
                if let Some(sid) = j.owner.session.clone() {
                    let mode = self
                        .store
                        .db
                        .call(move |db| turns::approval::effective_session_permission(db, &sid))?;
                    if mode == hex_core::SessionPermissionMode::ReadOnlyPlan {
                        return Err(Error::Denied);
                    }
                }
                // Express reserves the next grant before locking. A standard
                // sender yields to express between 4 KiB blocks while accepting
                // up to MAX_PTY_INPUT_BYTES (16 KiB) per request (`P0-4`, `INV-ADE-13`).
                let mut n = 0;
                if lane == PtyInputLane::Express {
                    j.express.fetch_add(1, Ordering::AcqRel);
                }
                let step = if lane == PtyInputLane::Express {
                    MAX_PTY_INPUT_BYTES
                } else {
                    4096
                };
                let result = (|| -> Result<()> {
                    while n < data.len() {
                        let _lock = j.sending.lock().map_err(|_| Error::Stopped)?;
                        if lane == PtyInputLane::Standard && j.express.load(Ordering::Acquire) > 0 {
                            break;
                        }
                        if j.stop.load(Ordering::Acquire) {
                            return Err(Error::Stopped);
                        }
                        let mut end = (n + step).min(data.len());
                        while !data.is_char_boundary(end) {
                            end -= 1;
                        }
                        let slice = &data.as_bytes()[n..end];
                        match j.input.send_partial(slice) {
                            Ok(0) => break,
                            Ok(written) => {
                                n += written;
                                if written < slice.len() {
                                    break;
                                }
                            }
                            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                break;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(())
                })();
                if lane == PtyInputLane::Express {
                    j.express.fetch_sub(1, Ordering::AcqRel);
                }
                result?;
                Ok(A::PtyInputAccepted {
                    pty_session_id,
                    accepted_bytes: safe(n as u64)?,
                    lane,
                })
            }
            C::ResizePtySession {
                pty_session_id,
                dimensions,
            } => {
                size(dimensions)?;
                let job = self.job(s, &pty_session_id)?;
                job.input.resize(dimensions)?;
                let mut log = job.log.lock().map_err(|_| Error::Stopped)?;
                log.summary.as_mut().ok_or(Error::Stopped)?.dimensions = dimensions;
                Ok(A::PtySessionResized {
                    pty_session_id,
                    dimensions,
                })
            }
            C::TerminatePtySession { pty_session_id, .. } => {
                let cleanup = self.job(s, &pty_session_id)?.stop()?;
                Ok(A::PtySessionTerminated {
                    pty_session_id,
                    cleanup,
                })
            }
            C::StartManagedProcess {
                session_id,
                workspace_scope_id,
                command,
                ready_pattern,
                port_hint,
                cwd_rel,
            } => {
                let root = w3_work::files::Root::load(
                    self,
                    s,
                    session_id.clone(),
                    workspace_scope_id.clone(),
                )?;
                let sid_chk = session_id.clone();
                let r_chk = root.clone();
                self.store.db.call(move |db| {
                    r_chk.check(db)?;
                    if turns::approval::effective_session_permission(db, &sid_chk)?
                        == hex_core::SessionPermissionMode::ReadOnlyPlan
                    {
                        return Err(Error::Denied);
                    }
                    Ok(())
                })?;
                let cwd_clean = cwd_rel
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && *d != ".")
                    .map(str::to_owned);
                let _pinned = root.dir(cwd_clean.as_deref())?;
                let cwd = cwd_clean
                    .as_deref()
                    .map_or_else(|| root.path().to_path_buf(), |rel| root.path().join(rel));
                self.resources
                    .terminals
                    .ensure_session_guard(session_id.clone());
                let out = crate::pty::proc_host::ManagedProcHost::global().start_process(
                    crate::pty::StartProcRequest {
                        session_id,
                        workspace_scope_id,
                        generation: root.generation,
                        cwd,
                        cwd_rel: cwd_clean,
                        command,
                        ready_pattern,
                        port_hint,
                        env_config: crate::pty::ShellEnvConfig::default(),
                        secret_canaries: Vec::new(),
                    },
                )?;
                Ok(A::ManagedProcessStarted {
                    process: out.process,
                    initial_log: out.initial_log,
                    ready: out.ready,
                })
            }
            C::StopManagedProcess {
                session_id,
                proc_id,
            } => {
                let sid_chk = session_id.clone();
                self.store.db.call(move |db| {
                    if turns::approval::effective_session_permission(db, &sid_chk)?
                        == hex_core::SessionPermissionMode::ReadOnlyPlan
                    {
                        return Err(Error::Denied);
                    }
                    Ok(())
                })?;
                let out = crate::pty::proc_host::ManagedProcHost::global()
                    .stop_process(&session_id, &proc_id)?;
                Ok(A::ManagedProcessStopped {
                    session_id: out.session_id,
                    proc_id: out.proc_id,
                    cleanup: out.cleanup,
                    stopped_at_ms: out.stopped_at_ms,
                })
            }
            _ => Err(Error::Invalid),
        }
    }

    pub(super) fn start_cli_pty(
        &self,
        s: &Session,
        session_id: SessionId,
        workspace_scope_id: Option<WorkspaceScopeId>,
        spec: crate::pty::cli_lease::CliSpawnSpec,
        dimensions: PtyDimensions,
    ) -> Result<PtySessionSummary> {
        size(dimensions)?;
        let owner = self.owner(s, Some(session_id.clone()), workspace_scope_id.clone())?;
        let key = Uuid::now_v7();
        self.authorize(s, key, Op::Run)?;
        let id = PtySessionId::new(key.to_string());
        let terminal = Terminal::managed_exec(
            &spec.program,
            &spec.args,
            &spec.cwd,
            spec.home.as_deref(),
            dimensions,
            &spec.env_allowlist,
            spec.title.clone(),
        )?;
        let pty = PtySessionSummary {
            pty_session_id: id.clone(),
            session_id: Some(session_id),
            workspace_scope_id,
            dimensions,
            state: PtySessionState::Running,
            started_at_ms: now()?,
            title: Some(spec.title),
            raw_ansi: true,
        };
        let pgid = terminal.owned_group();
        let input = terminal.input()?;
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Log {
            summary: Some(pty.clone()),
            ..Log::default()
        }));
        let tail = Arc::new(Mutex::new(crate::pty::cli_lease::BoundedTailRing::new()));
        let mut jobs = self
            .resources
            .terminals
            .jobs
            .lock()
            .map_err(|_| Error::Stopped)?;
        Pool::evict_for_slot(&mut jobs);
        if jobs.len() >= 16 {
            return Err(Error::Rpc(ErrorCode::QuotaExhausted));
        }
        let (token, events, tail_worker, changes, target) = (
            stop.clone(),
            log.clone(),
            tail.clone(),
            self.changes.clone(),
            id.clone(),
        );
        let worker = thread::Builder::new()
            .name("cli-pty-output".into())
            .spawn(move || monitor(terminal, target, token, events, Some(tail_worker), changes))?;
        jobs.insert(
            id,
            Arc::new(Job {
                pgid,
                owner,
                input,
                express: AtomicUsize::new(0),
                sending: Mutex::new(()),
                stop,
                cli_held: AtomicBool::new(true),
                subscribers: AtomicUsize::new(0),
                log,
                tail: Some(tail),
                thread: Mutex::new(Some(worker)),
            }),
        );
        Ok(pty)
    }

    pub(super) fn wait_and_take_cli_pty_tail(
        &self,
        s: &Session,
        pty_session_id: &PtySessionId,
        grace_ms: u64,
    ) -> Result<(Cleanup, String)> {
        let job = self.job(s, pty_session_id)?;
        let grace = std::time::Instant::now() + Duration::from_millis(grace_ms);
        while std::time::Instant::now() < grace {
            if job.log.lock().is_ok_and(|l| l.exit.is_some()) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let cleanup = job.stop()?;
        let tail = job
            .tail
            .as_ref()
            .and_then(|t| t.lock().ok().map(|r| r.snapshot_utf8()))
            .unwrap_or_default();
        Ok((cleanup, tail))
    }

    pub(super) fn distill_cli_tail_via_utility(
        &self,
        input: &hex_core::cli_interop::DistillationInput,
        turns: u32,
    ) -> (Option<String>, Vec<String>, Vec<String>, bool) {
        use rusqlite::OptionalExtension;
        let backend = self
            .store
            .db
            .call(|db| {
                let q = "SELECT backend FROM background_utility_route WHERE singleton=1";
                Ok(db
                    .query_row(q, [], |r| r.get::<_, String>(0))
                    .optional()?
                    .map(BackendId::new))
            })
            .ok()
            .flatten();
        let raw = backend.and_then(|b| {
            let prompt = format!(
                "Return JSON {{\"goal\":str,\"edits\":[str],\"pending\":[str],\"auth_changed\":bool}}.\nPTY:\n{}\nDIFF:\n{}",
                input.pty_tail, input.diff_stat
            );
            turns::live::utility::infer_bounded(
                self.providers.clone(),
                b,
                prompt,
                Duration::from_secs(6),
                None,
            )
            .ok()
            .flatten()
        });
        crate::pty::parse_or_fallback_distill(raw.as_deref(), input, turns)
    }

    pub(super) fn commit_cli_interop_delta(
        db: &Connection,
        lease: &CliInteropLeaseView,
        summary: &mut CliInteropReconcileSummary,
    ) -> Result<()> {
        let mut sess = SessionSummary::get(db, &lease.session_id)?;
        let su = Uuid::parse_str(lease.session_id.as_str()).map_err(|_| Error::Invalid)?;
        let bu = Uuid::parse_str(lease.bot_id.as_str()).map_err(|_| Error::Invalid)?;
        let back_u = Uuid::parse_str(lease.backend_id.as_str()).unwrap_or_else(|_| Uuid::now_v7());
        let (tk, own) = match &sess.target {
            SessionTarget::DirectBot { bot_id } => (
                "bot",
                Uuid::parse_str(bot_id.as_str()).map_err(|_| Error::Invalid)?,
            ),
            SessionTarget::GroupChat { group_id } => (
                "group",
                Uuid::parse_str(group_id.as_str()).map_err(|_| Error::Invalid)?,
            ),
        };
        let cu = Bot::find(db, &lease.bot_id)?
            .and_then(|b| Uuid::parse_str(b.fallback_chain_id.as_str()).ok())
            .unwrap_or_else(Uuid::now_v7);
        let (tu, au) = (Uuid::now_v7(), Uuid::now_v7());
        db.execute("INSERT OR IGNORE INTO fallback_chains VALUES(?)", [cu])?;
        db.execute(
            "INSERT OR IGNORE INTO bots VALUES(?,?)",
            rusqlite::params![bu, cu],
        )?;
        db.execute(
            "INSERT OR IGNORE INTO sessions VALUES(?,?,?,?)",
            rusqlite::params![
                su,
                tk,
                own,
                sess.workspace.scope_id().map(WorkspaceScopeId::as_str)
            ],
        )?;
        db.execute(
            "INSERT INTO turns VALUES(?1,?2,?3,0,'closed')",
            rusqlite::params![tu, su, bu],
        )?;
        db.execute(
            "INSERT INTO attempts VALUES(?1,?2,0,?3,'closed',1)",
            rusqlite::params![au, tu, back_u],
        )?;
        let q_ev = "INSERT INTO canonical_events SELECT ?1,?2,coalesce(max(seq),0)+1,?3,'cli_interop_delta',?4 FROM canonical_events WHERE session_id=?2 RETURNING seq";
        let seq: i64 = db.query_row(
            q_ev,
            rusqlite::params![Uuid::now_v7(), su, au, json(summary)?],
            |r| r.get(0),
        )?;
        summary.synced_through_seq = Some(safe(seq.max(0) as u64)?);
        let kind = TimelineEntryKind::CliInteropDelta {
            lease_id: lease.lease_id.clone(),
            backend_id: lease.backend_id.clone(),
            handoff_mode: lease.handoff_mode,
            summary: summary.clone(),
        };
        summary.timeline_entry_seq = Some(sessions::append(db, &mut sess, kind)?);
        let q_bb = "INSERT INTO backend_bindings(id,session_id,bot_id,backend_id,native_session_id,synced_through_seq) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(session_id,bot_id,backend_id) DO UPDATE SET synced_through_seq=max(backend_bindings.synced_through_seq,excluded.synced_through_seq)";
        db.execute(
            q_bb,
            rusqlite::params![Uuid::now_v7(), su, bu, back_u, au, seq],
        )?;
        Ok(())
    }

    pub(super) fn decode_cli_lease_row(
        r: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<(CliInteropLeaseView, Option<String>)> {
        let state = match r.get::<_, String>(5)?.as_str() {
            "quiescing_for_cli" => CliInteropLeaseState::QuiescingForCli,
            "cli_pty_owner" => CliInteropLeaseState::CliPtyOwner,
            "reconciling_on_exit" => CliInteropLeaseState::ReconcilingOnExit,
            _ => CliInteropLeaseState::StructuredActive,
        };
        let handoff_mode = if r.get::<_, String>(6)? == "shared_service_attach" {
            CliInteropHandoffMode::SharedServiceAttach
        } else {
            CliInteropHandoffMode::ExclusiveLeaseHandoff
        };
        let started_at_ms =
            SafeU64::new(r.get::<_, i64>(10)?.max(0) as u64).unwrap_or(SafeU64::ZERO);
        let reconciled_at_ms = r
            .get::<_, Option<i64>>(11)?
            .and_then(|v| SafeU64::new(v.max(0) as u64).ok());
        let last_reconcile = r
            .get::<_, Option<String>>(9)?
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        Ok((
            CliInteropLeaseView {
                lease_id: UuidV7::new(r.get::<_, String>(0)?),
                session_id: SessionId::new(r.get::<_, String>(1)?),
                bot_id: BotId::new(r.get::<_, String>(2)?),
                backend_id: BackendId::new(r.get::<_, String>(3)?),
                native_session_id: r.get(4)?,
                state,
                handoff_mode,
                pty_session_id: r.get::<_, Option<String>>(7)?.map(PtySessionId::new),
                started_at_ms,
                reconciled_at_ms,
                last_reconcile,
            },
            r.get(8)?,
        ))
    }

    pub(super) fn resolve_cli_backend_bin(&self, back_id: &BackendId) -> Result<(String, String)> {
        let pick = |list: Vec<AgentBackendStatus>| {
            list.into_iter()
                .find(|b| b.backend_id == *back_id)
                .map(|b| {
                    let bin = match b.orthogonal.installation {
                        InstallationState::Available {
                            resolved_path: p, ..
                        }
                        | InstallationState::Ambiguous { pinned_path: p, .. } => p,
                        _ => None,
                    };
                    (b.display_name, bin)
                })
        };
        match pick(self.backends(true)?) {
            Some((n, Some(p))) => Ok((n, p)),
            Some(_) => match pick(self.scan(Some(false))?) {
                Some((n, Some(p))) => Ok((n, p)),
                Some(_) => Err(Error::Rpc(ErrorCode::BackendUnavailable)),
                None => Err(Error::Rpc(ErrorCode::NotFound)),
            },
            None => Err(Error::Rpc(ErrorCode::NotFound)),
        }
    }

    pub(super) fn cli_writer_busy(
        db: &Connection,
        sid: &SessionId,
        bid: &BotId,
        nid: Option<&str>,
    ) -> Result<bool> {
        let mem = turns::active_all(db)?
            .into_iter()
            .any(|(s, t)| s == *sid && t.bot_id == *bid);
        let qn = "SELECT EXISTS(SELECT 1 FROM native_turns WHERE session=?1 AND subject=?2 AND pending=1)";
        if mem
            || cli_interop::has_active_cli_lease(db, sid, bid)?
            || db.query_row(qn, rusqlite::params![sid.as_str(), bid.as_str()], |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Ok(true);
        }
        let qt = "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=?1 AND bot_id=?2 AND status IN ('running','live'))";
        if let (Ok(su), Ok(bu)) = (Uuid::parse_str(sid.as_str()), Uuid::parse_str(bid.as_str()))
            && db.query_row(qt, rusqlite::params![su, bu], |r| r.get::<_, bool>(0))?
        {
            return Ok(true);
        }
        let qid = "SELECT EXISTS(SELECT 1 FROM cli_interop_leases WHERE native_session_id=?1 AND state!='structured_active')";
        Ok(nid.map_or(Ok(false), |id| db.query_row(qid, [id], |r| r.get(0)))?)
    }

    pub(super) fn terminal_query(&self, s: &Session, q: Q) -> Result<R> {
        let _ = s;
        match q {
            Q::ListManagedProcesses { session_id } => {
                let sid_chk = session_id.clone();
                self.store.db.call(move |db| {
                    let _ = SessionSummary::get(db, &sid_chk)?;
                    Ok(())
                })?;
                let processes =
                    crate::pty::proc_host::ManagedProcHost::global().list_processes(&session_id)?;
                Ok(R::ManagedProcessList {
                    session_id,
                    processes,
                    max_per_session: MAX_MANAGED_PROCESSES_PER_SESSION,
                })
            }
            Q::ReadManagedProcessLog {
                session_id,
                proc_id,
                cursor,
                max_bytes,
            } => {
                let sid_chk = session_id.clone();
                self.store.db.call(move |db| {
                    let _ = SessionSummary::get(db, &sid_chk)?;
                    Ok(())
                })?;
                let slice = crate::pty::proc_host::ManagedProcHost::global().read_log(
                    &session_id,
                    &proc_id,
                    cursor,
                    max_bytes,
                )?;
                Ok(R::ManagedProcessLog {
                    session_id: slice.session_id,
                    proc_id: slice.proc_id,
                    cursor: slice.cursor,
                    next_cursor: slice.next_cursor,
                    dropped_bytes: slice.dropped_bytes,
                    log_chunk: slice.log_chunk,
                    redacted: slice.redacted,
                    eof: slice.eof,
                })
            }
            Q::ListManagedPorts { session_id } => {
                let sid_chk = session_id.clone();
                self.store.db.call(move |db| {
                    let _ = SessionSummary::get(db, &sid_chk)?;
                    Ok(())
                })?;
                let app = self.gate.application(s)?;
                let extra = self
                    .resources
                    .terminals
                    .active_session_identities(app, &session_id)?;
                let ports = crate::pty::proc_host::ManagedProcHost::global()
                    .list_ports_with_extra(&session_id, extra)?;
                Ok(R::ManagedPortList {
                    session_id,
                    ports,
                    scanned_at_ms: now()?,
                })
            }
            _ => Err(Error::Invalid),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn inv_v410_sec10_ansi_and_idle_boundaries() -> Result<()> {
        let guard = hex_core::SecretRedactor::new();
        for secret in [
            "sk-abc\x1b[31mdefghijk",
            "ghp_123456789abc",
            "AKIA123456789abc",
            "github_pat_123456789",
            "Bearer aBcDeFgH123456789",
        ] {
            for split in 1..secret.len() {
                let mut line = PendingLine::default();
                let id = PtySessionId::new("test");
                let mut log = Log::default();
                let mut ready = String::new();
                line.feed(&secret[..split], false, &mut ready, &mut log, &id, &guard)?;
                assert!(!line.idle(&mut log, &id, &guard)?, "{secret} {split}");
                line.feed(
                    &format!("{}\n", &secret[split..]),
                    false,
                    &mut ready,
                    &mut log,
                    &id,
                    &guard,
                )?;
                assert_eq!(ready, "[redacted]\n");
            }
        }
        Ok(())
    }

    #[test]
    fn inv_v413_sec8_cli_exit_provenance_fail_closed_under_revoke_interleaving() {
        let pool = Pool::default();
        let id = PtySessionId::new("pty-race-01");
        assert!(!pool.cli_exit_confirmed(&id));
        // Simulates Pool::revoke recording Unknown BEFORE dropping the jobs lock.
        pool.record_cli_exit(id.clone(), Cleanup::Unknown);
        assert!(
            !pool.cli_exit_confirmed(&id),
            "in-flight or failed revoke must stay fail-closed"
        );
        pool.record_cli_exit(id.clone(), Cleanup::Partial);
        assert!(
            !pool.cli_exit_confirmed(&id),
            "partial process-group cleanup must stay fail-closed"
        );
        pool.record_cli_exit(id.clone(), Cleanup::Confirmed);
        assert!(pool.cli_exit_confirmed(&id));
        pool.release_cli(&id);
        assert!(!pool.cli_exit_confirmed(&id));
    }

    #[test]
    fn inv_v413_sec8_whitebox_pinned_exited_job_survives_reap_and_16_slot_eviction() -> Result<()> {
        use std::sync::Weak;

        let dir = tempfile::tempdir()?;
        let data_root = dir.path().join("data");
        std::fs::create_dir_all(&data_root)?;
        let main = Store::open(&data_root)?;
        let epoch = safe(1)?;
        let enabled = false;
        let telemetry = crate::telemetry_store::Telemetry::open(&data_root)?;
        let assets = Arc::new(crate::assets::AssetStore::open(&data_root)?);
        let logs = crate::transport::logs::Logs::new(&data_root, enabled, main.clone())?;
        let changes = super::Changes::default();
        struct NoopStore;
        impl crate::platform::SecretStore for NoopStore {
            fn put(&self, _: Uuid, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn read(&self, _: Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
                Err(Error::Denied)
            }
            fn remove(&self, _: Uuid) -> Result<()> {
                Ok(())
            }
        }
        let vault = Arc::new(crate::platform::Vault::new(
            Box::new(NoopStore) as crate::platform::LocalStore
        ));
        let key = [0x42u8; 32];
        let providers = super::Providers::stored(key, &main, vault.clone(), Default::default())?;
        let runtime_state = super::w3_runtime::State::load(&main)?;
        let host =
            crate::transport::HostServices::default().with_home_dir(dir.path().to_path_buf());
        let quota_collector = crate::telemetry_store::collectors::ReadOnlyQuotaCollector::new(
            host.quota_source_factory.clone(),
        );
        let kernel = Kernel {
            turn_host: Default::default(),
            assets,
            hiring: Arc::new(crate::hiring::HiringRuntime::default()),
            voice: Arc::new(crate::voice::VoiceRuntime::new()),
            receipts: Default::default(),
            drafts: Default::default(),
            resources: super::Resources::default(),
            app_update: Default::default(),
            quota_collector,
            host,
            epoch,
            backends: Default::default(),
            cua: Default::default(),
            logs: logs.clone(),
            turns: super::Engine::new(
                main.clone(),
                changes.clone(),
                logs,
                telemetry.clone(),
                providers.clone(),
                runtime_state.clone(),
                None,
            )?,
            runtime_state,
            online: None,
            providers,
            changes,
            cleanup_check: || true,
            vault,
            accounts: Default::default(),
            plans: Default::default(),
            composer: None,
            installer: None,
            owners: crate::transport::runtime::Owners::default(),
            native: Default::default(),
            gate: crate::auth::AuthGate::new(key),
            store: main,
            telemetry,
        };

        let challenge = kernel.gate.challenge()?;
        let sig = ring::hmac::sign(
            &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &key),
            challenge.bytes(),
        );
        let mut proof = [0u8; 32];
        proof.copy_from_slice(sig.as_ref());
        let session = kernel.gate.accept(challenge, &proof)?;
        let owner = kernel.owner(&session, None, None)?;

        let mut dummy_term = Terminal::managed_exec(
            std::path::Path::new("/usr/bin/true"),
            &[],
            dir.path(),
            None,
            PtyDimensions { cols: 80, rows: 24 },
            &[],
            "whitebox-dummy".into(),
        )?;

        let target_pty_id = PtySessionId::new(Uuid::now_v7().to_string());
        let mut target_log = Log::default();
        target_log.push(E::OutputChunk {
            pty_session_id: target_pty_id.clone(),
            seq: safe(1)?,
            data: "pinned-slow-sub-payload\n".into(),
            backpressure: None,
            timestamp_ms: now()?,
        })?;
        target_log.push(E::Exited {
            pty_session_id: target_pty_id.clone(),
            seq: safe(2)?,
            exit_code: Some(0),
            cleanup: Cleanup::Confirmed,
            timestamp_ms: now()?,
        })?;
        assert!(target_log.exit.is_some());

        let target_job = Arc::new(Job {
            pgid: 0,
            owner: owner.clone(),
            input: dummy_term.input()?,
            express: AtomicUsize::new(0),
            sending: Mutex::new(()),
            stop: Arc::new(AtomicBool::new(true)),
            cli_held: AtomicBool::new(false),
            subscribers: AtomicUsize::new(0),
            log: Arc::new(Mutex::new(target_log)),
            tail: None,
            thread: Mutex::new(None),
        });
        let job_weak: Weak<Job> = Arc::downgrade(&target_job);
        kernel
            .resources
            .terminals
            .jobs
            .lock()
            .map_err(|_| Error::Stopped)?
            .insert(target_pty_id.clone(), target_job);

        // 1. Pin exited target Job via active PtySubGuard.
        let guard = kernel
            .attach_pty_subscriber(&session, &target_pty_id)
            .ok_or(Error::Stopped)?;
        assert_eq!(guard.0.subscribers.load(Ordering::Acquire), 1);
        assert!(guard.0.pinned());

        // 2. Idle reap_exited() MUST retain the exited target Job while pinned.
        kernel.resources.terminals.reap_exited();
        assert!(
            kernel
                .resources
                .terminals
                .jobs
                .lock()
                .map_err(|_| Error::Stopped)?
                .contains_key(&target_pty_id),
            "idle reap_exited() must retain exited target job while pinned by PtySubGuard"
        );

        // 3. Fill all 16 live pool slots so Pool::evict_for_slot runs and deterministically
        //    evicts target_pty_id from Pool.jobs while PtySubGuard still retains Arc<Job>.
        let make_live_job = || -> Result<Arc<Job>> {
            Ok(Arc::new(Job {
                pgid: 0,
                owner: owner.clone(),
                input: dummy_term.input()?,
                express: AtomicUsize::new(0),
                sending: Mutex::new(()),
                stop: Arc::new(AtomicBool::new(false)),
                cli_held: AtomicBool::new(false),
                subscribers: AtomicUsize::new(0),
                log: Arc::new(Mutex::new(Log::default())),
                tail: None,
                thread: Mutex::new(None),
            }))
        };
        {
            let mut jobs = kernel
                .resources
                .terminals
                .jobs
                .lock()
                .map_err(|_| Error::Stopped)?;
            for _ in 0..15 {
                let live_id = PtySessionId::new(Uuid::now_v7().to_string());
                jobs.insert(live_id, make_live_job()?);
            }
            assert_eq!(jobs.len(), 16);
            Pool::evict_for_slot(&mut jobs);
            assert!(
                !jobs.contains_key(&target_pty_id),
                "16-slot evict_for_slot must deterministically evict exited target_pty_id from Pool.jobs"
            );
            assert_eq!(jobs.len(), 15);
            let sixteenth_id = PtySessionId::new(Uuid::now_v7().to_string());
            jobs.insert(sixteenth_id, make_live_job()?);
            assert_eq!(jobs.len(), 16);
        }

        // Fresh subscriber without PtySubGuard sees (head=0, None) -> ResyncRequired(0).
        let (fresh_head, fresh_next) = kernel.pty_page(&session, &target_pty_id, safe(1)?, None)?;
        assert_eq!(fresh_head, SafeU64::ZERO);
        assert!(fresh_next.is_none());

        // 4. Slow subscriber reads pty_page via held PtySubGuard from its original cursor (0)
        //    and receives OutputChunk followed by EXACTLY ONE Exited (never ResyncRequired).
        let mut cursor = SafeU64::ZERO;
        let mut exits = 0usize;
        let mut saw_payload = false;
        loop {
            let (head, next) = kernel.pty_page(&session, &target_pty_id, cursor, Some(&guard))?;
            match next {
                Some((seq, StreamPayload::PtyOutput { event })) => {
                    assert_eq!(seq.get(), cursor.get() + 1);
                    cursor = seq;
                    match event {
                        E::OutputChunk { data, .. } => {
                            assert_eq!(data, "pinned-slow-sub-payload\n");
                            saw_payload = true;
                        }
                        E::Exited {
                            exit_code, cleanup, ..
                        } => {
                            assert_eq!(exit_code, Some(0));
                            assert_eq!(cleanup, Cleanup::Confirmed);
                            exits += 1;
                        }
                        E::Osc7501 { .. } => {}
                    }
                }
                Some(_) => return Err(Error::Invalid),
                None => {
                    // head == cursor guarantees streams::pump NEVER emits ResyncRequired.
                    assert_eq!(head, cursor);
                    break;
                }
            }
        }
        assert!(saw_payload);
        assert_eq!(exits, 1);

        // 5. Dropping PtySubGuard releases the final Arc<Job> (zero handle/Arc leak).
        drop(guard);
        assert!(
            job_weak.upgrade().is_none(),
            "dropping PtySubGuard after pool eviction must release the final Arc<Job>"
        );

        kernel
            .resources
            .terminals
            .jobs
            .lock()
            .map_err(|_| Error::Stopped)?
            .clear();
        let _ = dummy_term.stop();
        Ok(())
    }
    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 48,
            rng_seed: proptest::test_runner::RngSeed::Fixed(0x18_2026_1214),
            failure_persistence: None,
            ..Default::default()
        })]
        #[test]
        fn escaped_frame_budget_and_sequence(
            pattern in prop::collection::vec(prop::sample::select(vec!['"', '\\','\u{1}', '\r','\t','界','😁','x']),1..25),
            size in 10000..65536usize,
            start in 0..999999u64,
        ){
            let mut log=Log{head:start,..Default::default()};
            let id=PtySessionId::new(Uuid::now_v7().to_string());
            let mut input=String::new();
            for c in pattern.iter().cycle(){if input.len()+c.len_utf8()>size{break}input.push(*c);}
            prop_assert!(log.text(&id,&input,0).is_ok());
            let mut output=String::new();
            for (i,(n,e,_)) in log.events.into_iter().enumerate(){
                prop_assert_eq!(n,start+i as u64+1);
                let E::OutputChunk{seq,data,backpressure,..}=&e else{return Err(TestCaseError::fail("chunk"))};
                prop_assert_eq!(seq.get(),n);prop_assert!(backpressure.is_none());output.push_str(data);
                let frame=ServerFrame::StreamEvent{
                    subscription_id:SubscriptionId::new("\u{2}".repeat(128)),
                    daemon_instance_epoch:SafeU64::new(9007199254740991).map_err(|_| TestCaseError::fail("epoch"))?,
                    seq:*seq,payload:StreamPayload::PtyOutput{event:e}
                };
                prop_assert!(json(&frame).is_ok_and(|s|s.len()<=60*1024));
            }
            prop_assert_eq!(output,input);
        }
    }
}
