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

#[derive(Default)]
pub(super) struct Pool {
    jobs: Mutex<HashMap<PtySessionId, Arc<Job>>>,
    session_guards: Mutex<HashMap<SessionId, crate::pty::proc_host::ManagedProcSessionGuard>>,
}
struct Job {
    owner: Owner,
    input: Input,
    express: AtomicUsize,
    sending: Mutex<()>,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Log>>,
    thread: Mutex<Option<thread::JoinHandle<Result<()>>>>,
}
impl Job {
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
            .iter()
            .filter_map(|id| jobs.remove(id))
            .collect::<Vec<_>>();
        drop(jobs);
        let mut result = Ok(());
        for j in retired {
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
            if !matches!(j.stop(), Ok(Cleanup::Confirmed)) || !check() {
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
    text: String,
    markers: Vec<(usize, Event)>,
    lost: usize,
}
impl PendingLine {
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
            let mut start = 0;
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
    changes: Changes,
) -> Result<()> {
    let mut line = PendingLine::default();
    let redact = hex_core::SecretRedactor::new();
    let stopped_by_host = loop {
        let stopping = stop.load(Ordering::Acquire);
        let frame = if stopping {
            None
        } else {
            match p.next_frame(Duration::from_millis(50)) {
                Ok(f) => f,
                Err(Error::Timeout) => continue,
                Err(_) => None,
            }
        };
        let mut ready = String::new();
        let mut l = log.lock().map_err(|_| Error::Stopped)?;
        let Some(frame) = frame else {
            line.feed("", true, &mut ready, &mut l, &id, &redact)?;
            l.text(&id, &ready, 0)?;
            break stopping;
        };
        let text = std::str::from_utf8(&frame.text).map_err(|_| Error::Invalid)?;
        let mut start = 0;
        require(p.wire_offsets().len() == frame.events.len())?;
        for (&offset, event) in p.wire_offsets().iter().zip(frame.events) {
            line.feed(
                &text[start..offset],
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
        line.feed(&text[start..], false, &mut ready, &mut l, &id, &redact)?;
        l.text(&id, &ready, 0)?;
        drop(l);
        changes.notify();
    };
    let report = p.stop()?;
    let cleanup = match report.group_cleanup {
        crate::platform::Cleanup::Confirmed => Cleanup::Confirmed,
        crate::platform::Cleanup::Partial => Cleanup::Partial,
        crate::platform::Cleanup::Unknown => Cleanup::Unknown,
    };
    let mut l = log.lock().map_err(|_| Error::Stopped)?;
    let seq = safe(l.head + 1)?;
    // A shell can trap TERM and return success. Once the monitor chose
    // cancellation, the numeric wait status no longer describes completion.
    // A later stop on an already observed natural EOF cannot rewrite it.
    let code = report.leader_exit.and_then(|e| e.code());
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
    pub(super) fn pty_page(
        &self,
        s: &Session,
        id: &PtySessionId,
        cursor: SafeU64,
    ) -> Result<streams::Page> {
        let job = match self.job(s, id) {
            Err(Error::Rpc(ErrorCode::NotFound)) if cursor != SafeU64::ZERO => {
                return Ok((SafeU64::ZERO, None));
            }
            v => v?,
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
                let title = initial_label.or_else(|| Some(terminal.shell_name().to_owned()));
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
                if jobs.len() >= 16 {
                    jobs.retain(|_, j| !j.log.lock().is_ok_and(|l| l.exit.is_some()));
                }
                if jobs.len() >= 16 {
                    return Err(Error::Rpc(ErrorCode::QuotaExhausted));
                }
                let (token, events, changes, target) =
                    (stop.clone(), log.clone(), self.changes.clone(), id.clone());
                let worker = thread::Builder::new()
                    .name("pty-output".into())
                    .spawn(move || monitor(terminal, target, token, events, changes))?;
                jobs.insert(
                    id,
                    Arc::new(Job {
                        owner,
                        input,
                        express: AtomicUsize::new(0),
                        sending: Mutex::new(()),
                        stop,
                        log,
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
                let ports =
                    crate::pty::proc_host::ManagedProcHost::global().list_ports(&session_id)?;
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
