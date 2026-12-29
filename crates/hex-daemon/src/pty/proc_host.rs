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

#[derive(Default)]
struct HostRegistry {
    next_host_id: u64,
    active_hosts: HashSet<u64>,
    host_sessions: HashMap<u64, HashSet<SessionId>>,
}

/// Host managing session-scoped background dev servers (`INV-ADE-06, 07, 08, 09, 10`).
pub struct ManagedProcHost {
    scanner: Arc<PortScanner>,
    stop_grace: Duration,
    next_owner_gen: AtomicU64,
    hosts: Mutex<HostRegistry>,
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
            hosts: Mutex::new(HostRegistry::default()),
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
    pub fn register_host(&self) -> u64 {
        let Ok(mut reg) = self.hosts.lock() else {
            return 0;
        };
        reg.next_host_id = reg.next_host_id.saturating_add(1);
        let id = reg.next_host_id;
        reg.active_hosts.insert(id);
        id
    }
    pub fn bind_session_to_host(&self, host_id: u64, session_id: SessionId) {
        if host_id > 0
            && let Ok(mut reg) = self.hosts.lock()
        {
            reg.host_sessions
                .entry(host_id)
                .or_default()
                .insert(session_id);
        }
    }
    pub fn is_session_tainted(&self, sid: &SessionId) -> bool {
        self.tainted_sessions.lock().is_ok_and(|s| s.contains(sid))
    }
    pub fn mark_session_tainted(&self, sid: SessionId) {
        if let Ok(mut s) = self.tainted_sessions.lock() {
            s.insert(sid);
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
    pub fn ensure_session_guard_entry(&self, session_id: &SessionId) {
        self.ensure_session_guard(session_id, 0);
    }
    fn ensure_session_guard(&self, session_id: &SessionId, pgid: i32) {
        if let Ok(mut guards) = self.session_guards.lock() {
            let g = guards
                .entry(session_id.clone())
                .or_insert_with(|| AgentTreeTeardownGuard::new(TeardownScope::Session, None));
            if pgid > 1 {
                g.register_pgid(pgid);
            }
        }
    }
    pub fn start_process(&self, req: StartProcRequest) -> Result<StartProcOutcome> {
        let cmd_trim = validate_start_proc_req(&req)?;
        if self.is_session_tainted(&req.session_id) {
            return Err(Error::Denied);
        }
        let owner_gen = self.next_owner_gen.fetch_add(1, Ordering::AcqRel);
        let meta = ProcSlotMeta::from_req(&req, cmd_trim, owner_gen, now_ms()?);
        let proc_id = meta.proc_id.clone();
        let slot = Arc::new(ProcSlot::new(meta, RING_CAP));
        {
            // Lock order `hosts -> slots` serializes slot installation against final-host sweeps.
            let _hosts = self.hosts.lock().map_err(|_| Error::Stopped)?;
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
        use ManagedProcessStatus::{Exited, Failed, Ready, Running, Terminated};
        let confirmed = ProcessCleanupStatus::Confirmed;
        if slot.state.lock().is_ok_and(|s| s.stop_requested) {
            slot.finish_terminal(Terminated, confirmed, None);
            return Err(Error::Stopped);
        }
        let (run, reader, redactor, isolated_home) = match spawn_managed_child(req) {
            Ok(parts) => parts,
            Err(err) => {
                slot.finish_terminal(Failed, confirmed, None);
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
                drop((st, reader));
                let (cleanup, code) = stop_managed_run(run, &slot.ring, self.stop_grace);
                drop(isolated_home);
                if cleanup != confirmed {
                    self.mark_session_tainted(req.session_id.clone());
                }
                slot.finish_terminal(Terminated, cleanup, code);
                return Err(Error::Stopped);
            }
            slot.pgid.store(pgid as u64, Ordering::Release);
            slot.pid.store(pgid as u64, Ordering::Release);
            let (slot_bg, ready_pat) = (Arc::clone(slot), req.ready_pattern.clone());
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
                        && s.status != Terminated
                    {
                        s.status = Exited;
                    }
                })?;
            st.isolated_home = Some(isolated_home);
            st.run = Some(run);
            st.reader = Some(handle);
            st.spawning = false;
            st.status = if req.ready_pattern.is_none() {
                Ready
            } else {
                Running
            };
        }
        self.ensure_session_guard(&req.session_id, pgid);
        slot.terminal_cv.notify_all();
        Ok(())
    }
    pub fn read_log(
        &self,
        sid: &SessionId,
        id: &ManagedProcessId,
        cursor: SafeU64,
        max_bytes: Option<u32>,
    ) -> Result<ProcLogSlice> {
        let slot = self.verified_slot(sid, id)?;
        let cap = max_bytes
            .unwrap_or(MAX_MANAGED_PROCESS_LOG_READ_BYTES)
            .clamp(1, MAX_MANAGED_PROCESS_LOG_READ_BYTES) as usize;
        let (log_chunk, next, dropped, eof) = slot
            .ring
            .lock()
            .map_err(|_| Error::Stopped)?
            .read_from(cursor.get(), cap);
        Ok(ProcLogSlice {
            session_id: sid.clone(),
            proc_id: id.clone(),
            cursor,
            next_cursor: SafeU64::new(next).map_err(|_| Error::Invalid)?,
            dropped_bytes: SafeU64::new(dropped).map_err(|_| Error::Invalid)?,
            log_chunk,
            redacted: true,
            eof,
        })
    }
    pub fn list_processes(&self, sid: &SessionId) -> Result<Vec<ManagedProcessSummary>> {
        let map = self.slots.lock().map_err(|_| Error::Stopped)?;
        let mut out: Vec<_> = map
            .values()
            .filter(|s| &s.meta.session_id == sid)
            .map(|s| s.summary(Vec::new()))
            .collect();
        out.sort_by_key(|s| s.started_at_ms.get());
        Ok(out)
    }
    pub fn list_ports(&self, sid: &SessionId) -> Result<Vec<ManagedPortSummary>> {
        self.list_ports_with_extra(sid, Vec::new())
    }
    pub(crate) fn list_ports_with_extra(
        &self,
        sid: &SessionId,
        extra: Vec<OwnedProcessIdentity>,
    ) -> Result<Vec<ManagedPortSummary>> {
        let mut owned = extra;
        let map = self.slots.lock().map_err(|_| Error::Stopped)?;
        for s in map
            .values()
            .filter(|s| &s.meta.session_id == sid && s.is_active())
        {
            let pid = u32::try_from(s.pid.load(Ordering::Acquire)).unwrap_or_default();
            let pgid = i32::try_from(s.pgid.load(Ordering::Acquire)).unwrap_or_default();
            if pid > 1 && pgid > 1 {
                owned.push(OwnedProcessIdentity {
                    proc_id: Some(s.meta.proc_id.clone()),
                    run_ref_id: s.meta.run_ref_id.clone(),
                    pid,
                    pgid,
                });
            }
        }
        drop(map);
        self.scanner.scan_session_ports(sid.as_str(), sid, &owned)
    }
    pub fn owned_port_grant(
        &self,
        sid: &SessionId,
        port: u16,
    ) -> Option<(ManagedProcessId, String, u64)> {
        let ports = self.list_ports(sid).ok()?;
        let id = ports.into_iter().find(|p| p.port == port)?.proc_id?;
        let slot = self.verified_slot(sid, &id).ok()?;
        slot.is_active()
            .then(|| (id, slot.meta.run_ref_id.clone(), slot.meta.owner_generation))
    }
    pub fn stop_process(&self, sid: &SessionId, id: &ManagedProcessId) -> Result<StopProcOutcome> {
        let slot = self.verified_slot(sid, id)?;
        let cleanup = slot.stop_internal(self.stop_grace);
        if cleanup != ProcessCleanupStatus::Confirmed {
            self.mark_session_tainted(sid.clone());
            return Err(Error::OutcomeUnknown);
        }
        Ok(StopProcOutcome {
            session_id: sid.clone(),
            proc_id: id.clone(),
            cleanup,
            stopped_at_ms: now_ms()?,
        })
    }
    pub fn teardown_session(&self, sid: &SessionId) -> Result<ProcessCleanupStatus> {
        let targets = self.snapshot_slots(|s| &s.meta.session_id == sid)?;
        let guards = self.take_guards(Some(std::slice::from_ref(sid)));
        self.finish_teardown(targets, guards)
    }
    pub fn teardown_workspace(
        &self,
        scope: &WorkspaceScopeId,
        gen_id: &str,
    ) -> Result<ProcessCleanupStatus> {
        let targets = self.snapshot_slots(|s| {
            &s.meta.workspace_scope_id == scope && s.meta.generation == gen_id
        })?;
        self.finish_teardown(targets, Vec::new())
    }
    /// Tears down `host_id` sessions; if `unregister` empties `active_hosts`, sweeps all
    /// pre-existing slots atomically under `hosts -> slots -> session_guards`.
    pub fn teardown_host(&self, host_id: u64, unregister: bool) -> Vec<SessionId> {
        let (sids, targets, guards) = {
            let Ok(mut reg) = self.hosts.lock() else {
                return Vec::new();
            };
            let sids: Vec<SessionId> = reg
                .host_sessions
                .remove(&host_id)
                .map_or_else(Vec::new, |s| s.into_iter().collect());
            let sweep = unregister && {
                reg.active_hosts.remove(&host_id);
                reg.active_hosts.is_empty()
            };
            let owned: HashSet<&SessionId> = sids.iter().collect();
            let targets = self
                .snapshot_slots(|s| sweep || owned.contains(&s.meta.session_id))
                .unwrap_or_default();
            let guards = self.take_guards((!sweep).then_some(sids.as_slice()));
            (sids, targets, guards)
        };
        let _ = self.finish_teardown(targets, guards);
        sids
    }
    pub fn teardown_all(&self) {
        let targets = self.snapshot_slots(|_| true).unwrap_or_default();
        let _ = self.finish_teardown(targets, self.take_guards(None));
    }
    fn take_guards(&self, only: Option<&[SessionId]>) -> Vec<AgentTreeTeardownGuard> {
        let Ok(mut m) = self.session_guards.lock() else {
            return Vec::new();
        };
        match only {
            None => m.drain().map(|(_, g)| g).collect(),
            Some(sids) => sids.iter().filter_map(|sid| m.remove(sid)).collect(),
        }
    }
    fn snapshot_slots(&self, pred: impl Fn(&ProcSlot) -> bool) -> Result<Vec<Arc<ProcSlot>>> {
        let map = self.slots.lock().map_err(|_| Error::Stopped)?;
        Ok(map.values().filter(|s| pred(s)).cloned().collect())
    }
    fn finish_teardown(
        &self,
        targets: Vec<Arc<ProcSlot>>,
        guards: Vec<AgentTreeTeardownGuard>,
    ) -> Result<ProcessCleanupStatus> {
        let mut worst = ProcessCleanupStatus::Confirmed;
        for slot in targets {
            let c = slot.stop_internal(self.stop_grace);
            if c != ProcessCleanupStatus::Confirmed {
                worst = c;
                self.mark_session_tainted(slot.meta.session_id.clone());
            }
        }
        guards.into_iter().for_each(|g| {
            g.trigger();
        });
        (worst == ProcessCleanupStatus::Confirmed)
            .then_some(worst)
            .ok_or(Error::OutcomeUnknown)
    }
    fn verified_slot(&self, sid: &SessionId, id: &ManagedProcessId) -> Result<Arc<ProcSlot>> {
        let map = self.slots.lock().map_err(|_| Error::Stopped)?;
        let slot = map.get(id).ok_or(Error::Rpc(ErrorCode::NotFound))?.clone();
        (&slot.meta.session_id == sid)
            .then_some(slot)
            .ok_or(Error::Denied)
    }
}

impl Drop for ManagedProcHost {
    fn drop(&mut self) {
        if let Ok(map) = self.slots.lock() {
            map.values().for_each(|s| {
                let _ = s.stop_internal(Duration::from_millis(200));
            });
        }
    }
}
