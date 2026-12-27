//! A live driver belongs to the connection that explicitly selected it.
//! Serialize changes to one turn. Dispatches may run concurrently, but a
//! directory revoke waits for their shared native-use guards.
use super::*;
use crate::platform::{self, AgentRef, Host, Inspection, RunRef, WorkspaceRef};
use crate::platform::{Phase, Startup};
use std::{collections::HashMap, sync::Mutex};
pub(super) struct ActiveRun {
    run: RunRef,
    power: Option<Arc<wire::w3_runtime::Lease>>,
}
impl ActiveRun {
    pub(super) fn stop(&mut self) -> platform::StopReport {
        let report = self.run.stop();
        self.power.take();
        report
    }
}
impl std::ops::Deref for ActiveRun {
    type Target = RunRef;
    fn deref(&self) -> &RunRef {
        &self.run
    }
}
type SharedRun = Arc<Mutex<ActiveRun>>;
type Consumer = (String, std::sync::Weak<Mutex<ActiveRun>>);
#[derive(Default)]
pub(super) struct NativeRuns {
    pub(super) barrier: std::sync::RwLock<()>,
    consumers: Mutex<Vec<Consumer>>,
}
impl NativeRuns {
    pub(super) fn reap(&self) {
        use nix::{
            errno::Errno,
            unistd::{Pid, getpgid},
        };
        // Darwin hides an exited leader from getpgid. Keep exclusive wait
        // ownership until stop has finished signalling the verified group.
        let mut refs = self.consumers.lock().unwrap_or_else(|e| e.into_inner());
        refs.retain(|(_, weak)| {
            let Some(run) = weak.upgrade() else {
                return false;
            };
            let Ok(mut run) = run.try_lock() else {
                return true;
            };
            if run.stopped() {
                return false;
            }
            if getpgid(Some(Pid::from_raw(run.owned_group()))) == Err(Errno::ESRCH) {
                run.stop();
                return false;
            }
            true
        });
    }
    fn track(&self, scope: String, run: ActiveRun) -> Result<SharedRun> {
        let run = Arc::new(Mutex::new(run));
        let mut refs = self.consumers.lock().map_err(|_| Error::Stopped)?;
        refs.retain(|(_, r)| r.strong_count() > 0);
        refs.push((scope, Arc::downgrade(&run)));
        Ok(run)
    }
    pub(super) fn stop(&self, id: &str) {
        // Only an owned, live child can be signalled. A persisted PID or
        // a session identifier is never used as process authority.
        let mut refs = self.consumers.lock().unwrap_or_else(|e| e.into_inner());
        refs.retain(|(scope, r)| {
            if scope != id {
                return r.strong_count() > 0;
            }
            if let Some(run) = r.upgrade() {
                run.lock().unwrap_or_else(|e| e.into_inner()).stop();
            }
            false
        });
    }
}
pub(super) type Owners = Mutex<HashMap<TurnId, Uuid>>;
pub(super) struct Runtime<'a> {
    pub(super) kernel: &'a Kernel,
    pub(super) session: &'a Session,
    candidates: HashMap<BackendId, Inspection>,
    pub(super) bindings: HashMap<BackendId, AgentRef>,
    pub(super) references: HashMap<BackendId, Uuid>,
    pub(super) revoked: HashMap<BackendId, Revocation>,
    pub(super) guide_stop: Option<Termination>,
    pub(super) guide: Option<platform::Guide>,
    pub(super) preview: Option<Uuid>,
    pub(super) active: HashMap<TurnId, (Fence, SharedRun)>,
}
impl Drop for Runtime<'_> {
    fn drop(&mut self) {
        self.active.clear();
        if let Ok(mut accounts) = self.kernel.accounts.lock() {
            accounts.retain(|_, account| account.disconnect(self.session.subject()));
        }
        if let Ok(mut owners) = self.kernel.owners.lock() {
            owners.retain(|_, owner| *owner != self.session.subject());
        }
    }
}
impl<'a> Runtime<'a> {
    pub fn new(kernel: &'a Kernel, session: &'a Session) -> Self {
        Self {
            kernel,
            session,
            candidates: HashMap::new(),
            bindings: HashMap::new(),
            active: HashMap::new(),
            revoked: HashMap::new(),
            references: HashMap::new(),
            guide_stop: None,
            guide: None,
            preview: None,
        }
    }
    pub fn inspect(&mut self, agent: Agent, backend: BackendId, system: bool) -> Result<Reply> {
        if self.candidates.len() >= 32 {
            return Err(Error::Denied);
        }
        let report = if system {
            platform::inspect_system(agent, backend, 1, None)?
        } else {
            let home = self.kernel.home()?;
            platform::inspect(agent, &home, std::ffi::OsStr::new(""), backend, 1, None)?
        };
        let pins = (0..report.count())
            .filter_map(|i| report.candidate(i).map(AgentRef::pin))
            .collect();
        let state = Discovery {
            observed_at: report.observed_at,
            reason: report.reason,
            candidate_sources: report.candidate_sources.clone(),
            installation: report.installation.clone(),
            auth: report.auth.clone(),
            protocol: report.protocol.clone(),
            profile: backend,
            adapter: 1,
        };
        self.candidates.insert(backend, report);
        Ok(Reply::Candidates(state, pins))
    }
    pub fn bind(&mut self, backend: BackendId, pin: Pin) -> Result<Reply> {
        // Replacing the selected AgentRef would orphan the purpose bound
        // to a protected item and prevent the owner from revoking it.
        if self.bindings.len() >= 32
            || self
                .kernel
                .accounts
                .lock()
                .map_err(|_| Error::Denied)?
                .get(&backend)
                .is_some_and(|h| h.owned_by(self.session.subject()))
        {
            return Err(Error::Denied);
        }
        let report = self.candidates.remove(&backend).ok_or(Error::Denied)?;
        let index = (0..report.count())
            .find(|&i| report.candidate(i).is_some_and(|r| r.pin() == pin))
            .ok_or(Error::Denied)?;
        self.revoked.remove(&backend);
        self.bindings.insert(backend, report.choose(index)?);
        Ok(Reply::Ok)
    }
    fn exclusive(
        &mut self,
        f: Fence,
        work: impl FnOnce(&mut Self) -> Result<Reply>,
    ) -> Result<Reply> {
        {
            let mut owners = self.kernel.owners.lock().map_err(|_| Error::Stopped)?;
            if *owners.entry(f.turn).or_insert(self.session.subject()) != self.session.subject() {
                return Err(Error::Denied);
            }
        }
        let outcome = work(self);
        if !self.active.contains_key(&f.turn) {
            self.kernel
                .owners
                .lock()
                .map_err(|_| Error::Stopped)?
                .remove(&f.turn);
        }
        outcome
    }
    pub fn start(&mut self, f: Fence, mode: Mode, credential: bool) -> Result<Reply> {
        self.exclusive(f, |rt| rt.dispatch(f, mode, credential))
    }
    fn dispatch(&mut self, f: Fence, mode: Mode, credential: bool) -> Result<Reply> {
        let timing = Startup::new();
        let result = self.dispatch_timed(f, mode, credential, &timing);
        if result.is_err() || self.kernel.logs.enabled() {
            self.kernel.logs.dispatch(f, &timing, result.as_ref().err());
        }
        result
    }
    fn dispatch_timed(
        &mut self,
        f: Fence,
        mode: Mode,
        credential: bool,
        timing: &Startup,
    ) -> Result<Reply> {
        // Revocation may have stopped an owned run on a different peer.
        // Reclaim its slot before applying the per-connection limit.
        {
            let mut owners = self.kernel.owners.lock().map_err(|_| Error::Stopped)?;
            self.active.retain(|turn, (_, run)| {
                if run.lock().unwrap_or_else(|e| e.into_inner()).stopped() {
                    owners.remove(turn);
                    return false;
                }
                true
            });
        }
        if self.active.contains_key(&f.turn) || self.active.len() >= 16 {
            return Err(Error::Denied);
        }
        let agent = self.bindings.get(&f.backend).ok_or(Error::Denied)?;
        if matches!(agent.agent(), Agent::Codex | Agent::Claude | Agent::Devin) {
            return Err(Error::Denied);
        }
        timing.mark(Phase::Workspace);
        let cwd = std::env::current_dir()?;
        self.kernel
            .store
            .check_workspace(f, WorkspaceScope::resolve(Some(&cwd))?)?;
        if mode != Mode::LocalUser {
            return Err(Error::Denied);
        }
        timing.mark(Phase::Barrier);
        if let Some(group) = self.kernel.store.cleanup_barrier(f)? {
            if !RunRef::group_absent(group) || !(self.kernel.cleanup_check)() {
                return Ok(Reply::CleanupPending(f));
            }
            self.kernel.store.confirmed(f, group)?;
        }
        timing.mark(Phase::Grant);
        let gate = &self.kernel.gate;
        let mut host = Host::new(gate, self.session);
        host.startup = Some(timing);
        let permit = gate.issue(self.session, agent.id(), Op::Run, Duration::from_secs(3))?;
        let workspace = WorkspaceRef::bind(&cwd)?;
        let vault = &self.kernel.vault;
        let grant = if credential {
            let accounts = self.kernel.accounts.lock().map_err(|_| Error::Denied)?;
            let handle = accounts.get(&f.backend).ok_or(Error::Denied)?.live()?;
            let key_permit = gate.issue(
                self.session,
                agent.id(),
                Op::Keychain,
                Duration::from_secs(3),
            )?;
            Some(vault.grant(&host, handle, key_permit)?)
        } else {
            None
        };
        // Denied credentials must not change another client's write fence.
        timing.mark(Phase::Import);
        let plan = self.kernel.store.prepare_import(f)?;
        let power = self.kernel.runtime_state.turn(
            f.turn.to_string().parse().map_err(|_| Error::Invalid)?,
            self.kernel.changes.clone(),
        );
        let mut run = if let Some(grant) = grant {
            host.start_with_credential(agent, &workspace, mode, permit, vault, grant)?
        } else {
            host.start(agent, &workspace, mode, permit)?
        };
        timing.mark(Phase::Initialize);
        let initialize=br#"{"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":1,"clientCapabilities":{}}}"#;
        // One request deadline, including discovery recheck, spawn and OS
        // first-exec work. Reserve 300 ms of the client's 3 s for cleanup
        // and the reply. Never extend the grant or retry an initialization.
        let remaining = Duration::from_millis(2700)
            .checked_sub(timing.start.elapsed())
            .ok_or(Error::Timeout)?;
        let reply = run.exchange(1, initialize, remaining)?;
        timing.mark(Phase::Protocol);
        if reply["result"]["protocolVersion"] != 1 {
            return Err(Error::Denied);
        }
        timing.mark(Phase::Restore);
        let history = self.kernel.store.history(f, plan.through)?;
        let native = if plan.rebuild.is_some() || !history.is_empty() {
            if reply["result"]["capabilities"]["experimental"]["hexagonRestore"] != true {
                return Err(Error::Denied);
            }
            Some(restore(&mut run, f, plan.through, plan.rebuild, history)?)
        } else {
            None
        };
        timing.mark(Phase::Commit);
        self.kernel.store.complete_import(f, native, plan.through)?;
        let scope =
            native_workspace::native(&self.kernel.store, f.session)?.ok_or(Error::Denied)?;
        let run = self.kernel.native.track(
            scope,
            ActiveRun {
                run,
                power: Some(power),
            },
        )?;
        self.active.insert(f.turn, (f, run));
        if credential {
            self.capabilities(f)
        } else {
            Ok(Reply::Ok)
        }
    }
    pub fn capabilities(&self, f: Fence) -> Result<Reply> {
        self.running(f)?;
        let mut caps = self
            .active
            .get(&f.turn)
            .ok_or(Error::Stale)?
            .1
            .lock()
            .map_err(|_| Error::Stopped)?
            .capabilities();
        caps.protocol = platform::Protocol::Acp;
        Ok(Reply::Capabilities(caps))
    }
    pub fn running(&self, f: Fence) -> Result<Reply> {
        if self
            .active
            .get(&f.turn)
            .is_some_and(|(live, run)| *live == f && run.lock().is_ok_and(|r| !r.stopped()))
        {
            Ok(Reply::Ok)
        } else {
            Err(Error::Stale)
        }
    }
    pub fn cancel(&mut self, f: Fence) -> Result<Reply> {
        self.exclusive(f, |rt| {
            rt.kernel.store.cancel(f)?;
            match rt.active.remove(&f.turn) {
                Some((_, run)) => Ok(Reply::Stopped(
                    run.lock().map_err(|_| Error::Stopped)?.stop().into(),
                )),
                None => Ok(Reply::Ok),
            }
        })
    }
    pub fn switch(&mut self, f: Fence, why: Switch) -> Result<Reply> {
        self.exclusive(f, |rt| {
            let next = match rt.kernel.store.transition(
                f,
                why,
                rt.active
                    .get(&f.turn)
                    .map(|(_, run)| {
                        run.lock()
                            .map(|r| r.owned_group())
                            .map_err(|_| Error::Stopped)
                    })
                    .transpose()?,
            ) {
                Err(Error::Exhausted) => {
                    rt.active.remove(&f.turn);
                    return Err(Error::Exhausted);
                }
                other => other?,
            };
            // The old process is stopped only after COMMIT. Even if the
            // replacement cannot start, return the committed fence.
            if let Some((_, old)) = rt.active.remove(&f.turn) {
                let stopped = old.lock().map_err(|_| Error::Stopped)?.stop();
                if stopped.group_cleanup != platform::Cleanup::Confirmed {
                    return Ok(Reply::CleanupPending(next));
                }
                match rt.dispatch(next, Mode::LocalUser, false) {
                    Ok(Reply::CleanupPending(_)) => return Ok(Reply::CleanupPending(next)),
                    Ok(Reply::Ok) => {}
                    _ => return Ok(Reply::Suspended(next)),
                }
            }
            Ok(Reply::Started(next))
        })
    }
}

// Explicitly negotiated, side-effect-free context import. A fresh process
// has no trusted prefix. Rebuild from the visible snapshot even on switchback.
// A positive receipt binds this attempt, cursor and exact bytes. The SQL
// writer checks the head again when accepting the receipt.
fn restore(
    run: &mut RunRef,
    f: Fence,
    through: i64,
    capsule: Option<Box<crate::store::HandoffCapsule>>,
    history: Vec<(i64, String)>,
) -> Result<Uuid> {
    use ring::digest::{SHA256, digest};
    use serde_json::json;
    let native = Uuid::now_v7();
    let payload = json!({"native":native,"attemptId":f.attempt,"through":through,
        "capsule":capsule,"messages":history,"allowEffects":false});
    let bytes = serde_json::to_vec(&payload).map_err(|_| Error::Invalid)?;
    let hash: String = digest(&SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let request = json!({"id":2,"jsonrpc":"2.0","method":"_hexagon/restore","params":{
        "payload":payload,"payloadHash":hash}});
    let raw = serde_json::to_vec(&request).map_err(|_| Error::Invalid)?;
    let ack = run.exchange(2, &raw, Duration::from_secs(2))?;
    let applied = &ack["result"];
    if ack.get("error").is_some()
        || applied["applied"] != true
        || applied["attemptId"] != f.attempt.to_string()
        || applied["through"] != through
        || applied["payloadHash"] != hash
    {
        return Err(Error::Denied);
    }
    Ok(native)
}
