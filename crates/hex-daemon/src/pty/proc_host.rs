//! Session-scoped managed background dev server host (`P0-3`, `INV-ADE-06, 07, 08, 09, 10`).

pub use super::{ProcLogSlice, StartProcOutcome, StartProcRequest, StopProcOutcome};
use super::{
    ProcSlot, ProcSlotMeta,
    decode::pump_pipe_to_ring,
    now_ms,
    port_scan::{OwnedProcessIdentity, PortScanner},
    spawn_managed_child, stop_managed_run, validate_start_proc_req,
};
use crate::{
    Error, Result,
    transport::wire::turns::teardown::{AgentTreeTeardownGuard, TeardownScope},
};
use hex_protocol::{
    ErrorCode, MAX_MANAGED_PROCESS_LOG_READ_BYTES, MAX_MANAGED_PROCESS_LOG_RING_BYTES,
    MAX_MANAGED_PROCESSES_PER_SESSION, ManagedPortSummary, ManagedProcessId, ManagedProcessStatus,
    ManagedProcessSummary, ProcessCleanupStatus, SafeU64, SessionId, WorkspaceScopeId,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

const RING_CAP: usize = MAX_MANAGED_PROCESS_LOG_RING_BYTES as usize;
const DEFAULT_STOP_GRACE: Duration = Duration::from_secs(2);
const INITIAL_READY_WAIT: Duration = Duration::from_millis(150);

/// Public RAII session guard backed by `AgentTreeTeardownGuard` (`INV-ADE-06, 09`).
pub struct ManagedProcSessionGuard(AgentTreeTeardownGuard);

impl ManagedProcSessionGuard {
    pub fn trigger(&self) -> bool {
        self.0.trigger()
    }
}

/// Host managing session-scoped background dev servers (`INV-ADE-06, 07, 08, 09, 10`).
pub struct ManagedProcHost {
    scanner: Arc<PortScanner>,
    stop_grace: Duration,
    next_owner_gen: AtomicU64,
    slots: Mutex<HashMap<ManagedProcessId, Arc<ProcSlot>>>,
    session_guards: Mutex<HashMap<SessionId, AgentTreeTeardownGuard>>,
    tainted_sessions: Mutex<HashSet<SessionId>>,
    #[cfg(test)]
    pre_install_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Default for ManagedProcHost {
    fn default() -> Self {
        Self::new(Arc::new(PortScanner::default()), DEFAULT_STOP_GRACE)
    }
}

impl ManagedProcHost {
    pub fn new(scanner: Arc<PortScanner>, stop_grace: Duration) -> Self {
        Self {
            scanner,
            stop_grace,
            next_owner_gen: AtomicU64::new(1),
            slots: Mutex::new(HashMap::new()),
            session_guards: Mutex::new(HashMap::new()),
            tainted_sessions: Mutex::new(HashSet::new()),
            #[cfg(test)]
            pre_install_hook: Mutex::new(None),
        }
    }

    pub fn global() -> &'static Arc<Self> {
        static HOST: OnceLock<Arc<ManagedProcHost>> = OnceLock::new();
        HOST.get_or_init(|| Arc::new(ManagedProcHost::default()))
    }

    #[cfg(test)]
    pub(crate) fn set_pre_install_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        if let Ok(mut slot) = self.pre_install_hook.lock() {
            *slot = hook;
        }
    }

    pub fn is_session_tainted(&self, session_id: &SessionId) -> bool {
        self.tainted_sessions
            .lock()
            .is_ok_and(|s| s.contains(session_id))
    }

    pub fn mark_session_tainted(&self, session_id: SessionId) {
        if let Ok(mut s) = self.tainted_sessions.lock() {
            s.insert(session_id);
        }
    }

    pub fn session_guard(self: &Arc<Self>, session_id: SessionId) -> ManagedProcSessionGuard {
        let guard = AgentTreeTeardownGuard::new(TeardownScope::Session, None);
        self.bind_teardown_guard(session_id, &guard);
        ManagedProcSessionGuard(guard)
    }

    pub(crate) fn bind_teardown_guard(
        self: &Arc<Self>,
        session_id: SessionId,
        guard: &AgentTreeTeardownGuard,
    ) {
        let host = Arc::clone(self);
        guard.register_revoker(Box::new(move || {
            let _ = host.teardown_session(&session_id);
        }));
    }

    fn ensure_session_guard(&self, session_id: &SessionId, pgid: i32) {
        if let Ok(mut guards) = self.session_guards.lock() {
            let guard = guards
                .entry(session_id.clone())
                .or_insert_with(|| AgentTreeTeardownGuard::new(TeardownScope::Session, None));
            if pgid > 1 {
                guard.register_pgid(pgid);
            }
        }
    }

    pub fn start_process(&self, req: StartProcRequest) -> Result<StartProcOutcome> {
        let cmd_trim = validate_start_proc_req(&req)?;
        if self.is_session_tainted(&req.session_id) {
            return Err(Error::Denied);
        }
        let started_at_ms = now_ms()?;
        let owner_gen = self.next_owner_gen.fetch_add(1, Ordering::AcqRel);
        let meta = ProcSlotMeta::from_req(&req, cmd_trim, owner_gen, started_at_ms);
        let proc_id = meta.proc_id.clone();
        let slot = Arc::new(ProcSlot::new(meta, RING_CAP));
        {
            let mut map = self.slots.lock().map_err(|_| Error::Stopped)?;
            let active = map
                .values()
                .filter(|s| s.meta.session_id == req.session_id && s.is_active())
                .count();
            if active >= MAX_MANAGED_PROCESSES_PER_SESSION as usize {
                return Err(Error::Rpc(ErrorCode::QuotaExhausted));
            }
            map.insert(proc_id.clone(), Arc::clone(&slot));
        }
        if let Err(err) = self.spawn_into_slot(&slot, &req) {
            if let Ok(mut map) = self.slots.lock()
                && !slot.state.lock().is_ok_and(|s| s.stop_requested)
            {
                map.remove(&proc_id);
            }
            return Err(err);
        }
        let mut ready = req.ready_pattern.is_none();
        if !ready
            && let Ok(g) = slot.ready_signal.0.lock()
            && let Ok((g, _)) = slot
                .ready_signal
                .1
                .wait_timeout_while(g, INITIAL_READY_WAIT, |r| !*r)
        {
            ready = *g;
        }
        let initial_log = slot
            .ring
            .lock()
            .map_or_else(|_| String::new(), |r| r.read_from(0, 4096).0);
        Ok(StartProcOutcome {
            process: slot.summary(Vec::new()),
            initial_log,
            ready,
        })
    }

    fn spawn_into_slot(&self, slot: &Arc<ProcSlot>, req: &StartProcRequest) -> Result<()> {
        if slot.state.lock().is_ok_and(|s| s.stop_requested) {
            slot.finish_terminal(
                ManagedProcessStatus::Terminated,
                ProcessCleanupStatus::Confirmed,
                None,
            );
            return Err(Error::Stopped);
        }
        let (run, reader, redactor, isolated_home) = match spawn_managed_child(req) {
            Ok(parts) => parts,
            Err(err) => {
                slot.finish_terminal(
                    ManagedProcessStatus::Failed,
                    ProcessCleanupStatus::Confirmed,
                    None,
                );
                return Err(err);
            }
        };
        #[cfg(test)]
        if let Some(hook) = self.pre_install_hook.lock().ok().and_then(|h| h.clone()) {
            hook();
        }
        let pgid = run.owned_group();
        {
            let mut st = slot.state.lock().map_err(|_| Error::Stopped)?;
            if st.stop_requested || st.terminal {
                drop(st);
                drop(reader);
                let (cleanup, code) = stop_managed_run(run, &slot.ring, self.stop_grace);
                drop(isolated_home);
                if cleanup != ProcessCleanupStatus::Confirmed {
                    self.mark_session_tainted(req.session_id.clone());
                }
                slot.finish_terminal(ManagedProcessStatus::Terminated, cleanup, code);
                return Err(Error::Stopped);
            }
            slot.pgid.store(pgid as u64, Ordering::Release);
            slot.pid.store(pgid as u64, Ordering::Release);
            let slot_bg = Arc::clone(slot);
            let ready_pat = req.ready_pattern.clone();
            let handle = thread::Builder::new()
                .name("proc-log".into())
                .spawn(move || {
                    let mut hit = ready_pat.is_none();
                    pump_pipe_to_ring(reader, redactor, &slot_bg.ring, |clean| {
                        if !hit && ready_pat.as_deref().is_some_and(|p| clean.contains(p)) {
                            hit = true;
                            slot_bg.mark_ready();
                        }
                    });
                    if let Ok(mut s) = slot_bg.state.lock()
                        && !s.stop_requested
                        && !s.terminal
                        && s.status != ManagedProcessStatus::Terminated
                    {
                        s.status = ManagedProcessStatus::Exited;
                    }
                })?;
            st.isolated_home = Some(isolated_home);
            st.run = Some(run);
            st.reader = Some(handle);
            st.spawning = false;
            st.status = if req.ready_pattern.is_none() {
                ManagedProcessStatus::Ready
            } else {
                ManagedProcessStatus::Running
            };
        }
        self.ensure_session_guard(&req.session_id, pgid);
        slot.terminal_cv.notify_all();
        Ok(())
    }

    pub fn read_log(
        &self,
        session_id: &SessionId,
        proc_id: &ManagedProcessId,
        cursor: SafeU64,
        max_bytes: Option<u32>,
    ) -> Result<ProcLogSlice> {
        let slot = self.verified_slot(session_id, proc_id)?;
        let cap = max_bytes
            .unwrap_or(MAX_MANAGED_PROCESS_LOG_READ_BYTES)
            .clamp(1, MAX_MANAGED_PROCESS_LOG_READ_BYTES) as usize;
        let (log_chunk, next, dropped, eof) = slot
            .ring
            .lock()
            .map_err(|_| Error::Stopped)?
            .read_from(cursor.get(), cap);
        Ok(ProcLogSlice {
            session_id: session_id.clone(),
            proc_id: proc_id.clone(),
            cursor,
            next_cursor: SafeU64::new(next).map_err(|_| Error::Invalid)?,
            dropped_bytes: SafeU64::new(dropped).map_err(|_| Error::Invalid)?,
            log_chunk,
            redacted: true,
            eof,
        })
    }

    pub fn list_processes(&self, session_id: &SessionId) -> Result<Vec<ManagedProcessSummary>> {
        let map = self.slots.lock().map_err(|_| Error::Stopped)?;
        let mut out: Vec<_> = map
            .values()
            .filter(|s| &s.meta.session_id == session_id)
            .map(|s| s.summary(Vec::new()))
            .collect();
        out.sort_by_key(|s| s.started_at_ms.get());
        Ok(out)
    }

    pub fn list_ports(&self, session_id: &SessionId) -> Result<Vec<ManagedPortSummary>> {
        let owned = self.owned_identities(session_id)?;
        self.scanner
            .scan_session_ports(session_id.as_str(), session_id, &owned)
    }

    pub fn owned_port_grant(
        &self,
        session_id: &SessionId,
        port: u16,
    ) -> Option<(ManagedProcessId, String, u64)> {
        let proc_id = self
            .list_ports(session_id)
            .ok()?
            .into_iter()
            .find(|p| p.port == port)?
            .proc_id?;
        let slot = self.verified_slot(session_id, &proc_id).ok()?;
        slot.is_active().then(|| {
            (
                proc_id,
                slot.meta.run_ref_id.clone(),
                slot.meta.owner_generation,
            )
        })
    }

    pub fn stop_process(
        &self,
        session_id: &SessionId,
        proc_id: &ManagedProcessId,
    ) -> Result<StopProcOutcome> {
        let slot = self.verified_slot(session_id, proc_id)?;
        let cleanup = slot.stop_internal(self.stop_grace);
        if cleanup != ProcessCleanupStatus::Confirmed {
            self.mark_session_tainted(session_id.clone());
            return Err(Error::OutcomeUnknown);
        }
        Ok(StopProcOutcome {
            session_id: session_id.clone(),
            proc_id: proc_id.clone(),
            cleanup,
            stopped_at_ms: now_ms()?,
        })
    }

    pub fn teardown_session(&self, session_id: &SessionId) -> Result<ProcessCleanupStatus> {
        let guard = self
            .session_guards
            .lock()
            .ok()
            .and_then(|mut m| m.remove(session_id));
        let res = self.teardown_matching(|s| &s.meta.session_id == session_id);
        if let Some(g) = guard {
            g.trigger();
        }
        res
    }

    pub fn teardown_workspace(
        &self,
        scope_id: &WorkspaceScopeId,
        generation: &str,
    ) -> Result<ProcessCleanupStatus> {
        self.teardown_matching(|s| {
            &s.meta.workspace_scope_id == scope_id && s.meta.generation == generation
        })
    }

    fn teardown_matching(&self, pred: impl Fn(&ProcSlot) -> bool) -> Result<ProcessCleanupStatus> {
        let targets: Vec<_> = self
            .slots
            .lock()
            .map_err(|_| Error::Stopped)?
            .values()
            .filter(|s| pred(s))
            .cloned()
            .collect();
        let mut worst = ProcessCleanupStatus::Confirmed;
        for slot in targets {
            let c = slot.stop_internal(self.stop_grace);
            if c != ProcessCleanupStatus::Confirmed {
                worst = c;
                self.mark_session_tainted(slot.meta.session_id.clone());
            }
        }
        (worst == ProcessCleanupStatus::Confirmed)
            .then_some(worst)
            .ok_or(Error::OutcomeUnknown)
    }

    fn verified_slot(
        &self,
        session_id: &SessionId,
        proc_id: &ManagedProcessId,
    ) -> Result<Arc<ProcSlot>> {
        let slot = self
            .slots
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(proc_id)
            .cloned()
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        (&slot.meta.session_id == session_id)
            .then_some(slot)
            .ok_or(Error::Denied)
    }

    fn owned_identities(&self, session_id: &SessionId) -> Result<Vec<OwnedProcessIdentity>> {
        let map = self.slots.lock().map_err(|_| Error::Stopped)?;
        Ok(map
            .values()
            .filter(|s| &s.meta.session_id == session_id && s.is_active())
            .filter_map(|s| {
                let pid = u32::try_from(s.pid.load(Ordering::Acquire)).ok()?;
                let pgid = i32::try_from(s.pgid.load(Ordering::Acquire)).ok()?;
                (pid > 1 && pgid > 1).then(|| OwnedProcessIdentity {
                    proc_id: s.meta.proc_id.clone(),
                    run_ref_id: s.meta.run_ref_id.clone(),
                    pid,
                    pgid,
                })
            })
            .collect())
    }
}

impl Drop for ManagedProcHost {
    fn drop(&mut self) {
        if let Ok(map) = self.slots.lock() {
            for slot in map.values() {
                let _ = slot.stop_internal(Duration::from_millis(200));
            }
        }
    }
}
