//! A live driver belongs to the connection that explicitly selected it.
//! Serialize changes to one turn, never hold a global lock during spawn.
use super::*;
use crate::platform::{self, AgentRef, Host, Inspection, RunRef, WorkspaceRef};
use std::{collections::HashMap, sync::Mutex};
pub(super) type Owners = Mutex<HashMap<Uuid, Uuid>>;
pub(super) struct Runtime<'a> {
    pub(super) kernel: &'a Kernel,
    pub(super) session: &'a Session,
    candidates: HashMap<Uuid, Inspection>,
    pub(super) bindings: HashMap<Uuid, AgentRef>,
    pub(super) guide: Option<platform::Guide>,
    pub(super) preview: Option<Uuid>,
    active: HashMap<Uuid, (Fence, RunRef)>,
}
impl Drop for Runtime<'_> {
    fn drop(&mut self) {
        self.active.clear();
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
            guide: None,
            preview: None,
        }
    }
    pub fn inspect(&mut self, agent: Agent, backend: Uuid, system: bool) -> Result<Reply> {
        if self.candidates.len() >= 32 {
            return Err(Error::Denied);
        }
        let report = if system {
            platform::inspect_system(agent, backend, 1, None)?
        } else {
            let home = PathBuf::from(std::env::var_os("HOME").ok_or(Error::Denied)?);
            platform::inspect(agent, &home, std::ffi::OsStr::new(""), backend, 1, None)?
        };
        let pins = (0..report.count())
            .filter_map(|i| report.candidate(i).map(AgentRef::pin))
            .collect();
        let state = report.installation.clone();
        self.candidates.insert(backend, report);
        Ok(Reply::Candidates(state, pins))
    }
    pub fn bind(&mut self, backend: Uuid, pin: Pin) -> Result<Reply> {
        if self.bindings.len() >= 32 {
            return Err(Error::Denied);
        }
        let report = self.candidates.remove(&backend).ok_or(Error::Denied)?;
        let index = (0..report.count())
            .find(|&i| report.candidate(i).is_some_and(|r| r.pin() == pin))
            .ok_or(Error::Denied)?;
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
    pub fn start(&mut self, f: Fence, mode: Mode) -> Result<Reply> {
        self.exclusive(f, |rt| rt.dispatch(f, mode))
    }
    fn dispatch(&mut self, f: Fence, mode: Mode) -> Result<Reply> {
        if self.active.contains_key(&f.turn) || self.active.len() >= 16 {
            return Err(Error::Denied);
        }
        let agent = self.bindings.get(&f.backend).ok_or(Error::Denied)?;
        if matches!(agent.agent(), Agent::Codex | Agent::Claude) {
            return Err(Error::Denied);
        }
        let cwd = std::env::current_dir()?;
        self.kernel
            .store
            .check_workspace(f, WorkspaceScope::resolve(Some(&cwd))?)?;
        // A stale native binding must never be handed to a fresh process.
        let plan = self.kernel.store.resume(f)?;
        if plan.native.is_none() && f.epoch > 0 && plan.rebuild.is_none() {
            return Err(Error::Invalid);
        }
        let gate = &self.kernel.gate;
        let host = Host::new(gate, self.session);
        let permit = gate.issue(self.session, agent.id(), Op::Run, Duration::from_secs(3))?;
        let mut run = host.start(agent, &WorkspaceRef::bind(&cwd)?, mode, permit)?;
        let initialize=br#"{"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":1,"clientCapabilities":{}}}"#;
        let reply = run.exchange(1, initialize, Duration::from_secs(2))?;
        if reply["result"]["protocolVersion"] != 1 {
            return Err(Error::Denied);
        }
        self.active.insert(f.turn, (f, run));
        Ok(Reply::Ok)
    }
    pub fn running(&self, f: Fence) -> Result<Reply> {
        if self.active.get(&f.turn).is_some_and(|(live, _)| *live == f) {
            Ok(Reply::Ok)
        } else {
            Err(Error::Stale)
        }
    }
    pub fn cancel(&mut self, f: Fence) -> Result<Reply> {
        self.exclusive(f, |rt| {
            rt.kernel.store.cancel(f)?;
            rt.active.remove(&f.turn);
            Ok(Reply::Ok)
        })
    }
    pub fn switch(&mut self, f: Fence, why: Switch) -> Result<Reply> {
        self.exclusive(f, |rt| {
            let next = match rt.kernel.store.switch(f, why) {
                Err(Error::Exhausted) => {
                    rt.active.remove(&f.turn);
                    return Err(Error::Exhausted);
                }
                other => other?,
            };
            // The old process is stopped only after COMMIT. Even if the
            // replacement cannot start, return the committed fence.
            if rt.active.remove(&f.turn).is_some() {
                rt.dispatch(next, Mode::LocalUser).ok();
            }
            Ok(Reply::Started(next))
        })
    }
}
