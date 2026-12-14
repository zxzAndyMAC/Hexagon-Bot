//! One permit per transport, scoped to an immutable workspace generation.
//! Never keep a registry lock across SQLite calls, cancellation, probes or I/O.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};

#[derive(Serialize, Deserialize)]
struct Closing {
    generation: String,
}
record!(Closing, String, generation);
#[derive(Default)]
struct State {
    closing: HashSet<String>,
    running: HashMap<String, Entry>,
}
struct Entry {
    generation: String,
    token: TurnCancel,
    admitted: bool,
}
#[derive(Clone, Default)]
pub(in crate::transport::wire) struct Registry(Arc<(Mutex<State>, Condvar)>);
pub(super) struct Lease {
    registry: Registry,
    request: String,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let (lock, wake) = &*self.registry.0;
        lock.lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .remove(&self.request);
        wake.notify_all();
    }
}
impl Lease {
    pub(super) fn admit(&self) -> bool {
        let Ok(mut state) = self.registry.0.0.lock() else {
            return false;
        };
        let Some(entry) = state.running.get(&self.request) else {
            return false;
        };
        if state.closing.contains(&entry.generation) || entry.token.is_cancelled() {
            return false;
        }
        if let Some(entry) = state.running.get_mut(&self.request) {
            entry.admitted = true;
            return true;
        }
        false
    }
}
fn bound(db: &Connection, id: &WorkspaceScopeId) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT generation FROM workspace_bindings WHERE scope=?",
            [id.as_str()],
            |r| r.get(0),
        )
        .optional()?)
}
pub(super) fn open(db: &Connection, generation: &str) -> Result<()> {
    require(Closing::find(db, &generation.to_owned())?.is_none())
}
pub(in crate::transport::wire) fn check_bind(db: &Connection, id: &WorkspaceScopeId) -> Result<()> {
    if let Some(gen_id) = bound(db, id)? {
        open(db, &gen_id)?;
    }
    Ok(())
}
impl Providers {
    pub(super) fn register(
        &self,
        db: &Connection,
        lane: &Lane,
        request: String,
        token: TurnCancel,
    ) -> Result<Option<Lease>> {
        let scope = if let Some(id) = &lane.draft {
            compose::online::check(db, id)?.scope
        } else {
            SessionSummary::get(db, &lane.active.session_id)?
                .workspace
                .scope_id()
                .cloned()
        };
        let Some(id) = scope else { return Ok(None) };
        let generation = workspace::generation(db, &id)?;
        open(db, &generation)?;
        let registry = self.registry().ok_or(Error::Denied)?;
        let mut state = registry.0.0.lock().map_err(|_| Error::Stopped)?;
        require(!state.closing.contains(&generation) && !state.running.contains_key(&request))?;
        state.running.insert(
            request.clone(),
            Entry {
                generation,
                token,
                admitted: false,
            },
        );
        Ok(Some(Lease {
            registry: registry.clone(),
            request,
        }))
    }
    pub(in crate::transport::wire) fn close_workspace(
        &self,
        store: &Store,
        id: WorkspaceScopeId,
    ) -> Result<ClosingGuard> {
        let Some(registry) = self.registry() else {
            return Ok(ClosingGuard::Offline);
        };
        let generation = store.db.write(move |db| {
            let generation = bound(db, &id)?;
            if let Some(generation) = generation.clone() {
                Closing { generation }.save(db)?;
            }
            Ok(generation)
        })?;
        let Some(generation) = generation else {
            return Ok(ClosingGuard::Absent);
        };
        let (lock, wake) = &*registry.0;
        let tokens = {
            let mut state = lock.lock().map_err(|_| Error::Stopped)?;
            state.closing.insert(generation.clone());
            state
                .running
                .values()
                .filter(|e| e.generation == generation)
                .map(|e| e.token.clone())
                .collect::<Vec<_>>()
        };
        for t in tokens {
            t.cancel();
        }
        self.observe(LoopbackStage::Closing)?;
        let busy = |s: &mut State| {
            s.running
                .values()
                .any(|e| e.generation == generation && e.admitted)
        };
        let (mut state, _) = wake
            .wait_timeout_while(
                lock.lock().map_err(|_| Error::Stopped)?,
                Duration::from_secs(2),
                busy,
            )
            .map_err(|_| Error::Stopped)?;
        if busy(&mut state) {
            return Err(Error::Timeout);
        }
        // The durable Closing row prevents new reservations until the final
        // generation CAS. The in-memory tombstone still fences old holders.
        Ok(ClosingGuard::Existing(registry.clone(), generation))
    }
}
pub(in crate::transport::wire) enum ClosingGuard {
    Offline,
    Absent,
    Existing(Registry, String),
}
impl ClosingGuard {
    pub(in crate::transport::wire) fn commit(
        self,
        db: &Connection,
        id: &WorkspaceScopeId,
    ) -> Result<()> {
        if matches!(self, Self::Absent) {
            require(bound(db, id)?.is_none())?;
        }
        if let Self::Existing(registry, generation) = self {
            require(bound(db, id)?.as_ref() == Some(&generation))?;
            Closing::remove(db, &generation)?;
            registry
                .0
                .0
                .lock()
                .map_err(|_| Error::Stopped)?
                .closing
                .remove(&generation);
        }
        workspace::revoke(db, id)
    }
}
