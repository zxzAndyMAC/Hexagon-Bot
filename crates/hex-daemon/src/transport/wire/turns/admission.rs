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
    generation: Option<String>,
    owner: String,
    token: TurnCancel,
    admitted: bool,
}
#[derive(Clone, Default)]
pub(in crate::transport::wire) struct Registry(Arc<(Mutex<State>, Condvar)>);
pub(super) struct Lease {
    registry: Registry,
    request: String,
}
impl Entry {
    fn matches(&self, key: &str) -> bool {
        self.owner == key || self.generation.as_deref() == Some(key)
    }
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
        if state.closing.iter().any(|key| entry.matches(key)) || entry.token.is_cancelled() {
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
pub(in crate::transport::wire) fn open(db: &Connection, generation: &str) -> Result<()> {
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
        let generation = scope
            .as_ref()
            .map(|id| workspace::generation(db, id))
            .transpose()?;
        if let Some(id) = &generation {
            open(db, id)?;
        }
        let owner = owner_key(&lane.active.turn_id, lane.draft.is_some());
        open(db, &owner)?;
        let registry = self.registry().ok_or(Error::Denied)?;
        let mut state = registry.0.0.lock().map_err(|_| Error::Stopped)?;
        require(!state.running.contains_key(&request))?;
        state.running.insert(
            request.clone(),
            Entry {
                generation,
                owner,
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
        let Some(_) = self.registry() else {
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
        self.drain(&generation, LoopbackStage::Closing)?;
        Ok(ClosingGuard::Existing(generation))
    }
    fn drain(&self, key: &str, stage: LoopbackStage) -> Result<()> {
        let registry = self.registry().ok_or(Error::Denied)?;
        let (lock, wake) = &*registry.0;
        let tokens = {
            let mut state = lock.lock().map_err(|_| Error::Stopped)?;
            state.closing.insert(key.to_owned());
            state
                .running
                .values()
                .filter(|e| e.matches(key))
                .map(|e| e.token.clone())
                .collect::<Vec<_>>()
        };
        for t in tokens {
            t.cancel();
        }
        // Every registered token is now permanently cancelled. The writer's
        // Closing marker blocks a later reservation, even after a timeout.
        lock.lock().map_err(|_| Error::Stopped)?.closing.remove(key);
        self.observe(stage)?;
        let busy = |s: &mut State| s.running.values().any(|e| e.matches(key) && e.admitted);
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
        Ok(())
    }
    pub(in crate::transport::wire) fn stop_turn(
        &self,
        store: &Store,
        session: SessionId,
        turn: TurnId,
    ) -> Result<bool> {
        if self.registry().is_none() {
            return Ok(false);
        }
        let key = owner_key(&turn, false);
        let generation = key.clone();
        let online = store.db.write(move |db| {
            let a = Active::get(db, &turn)?;
            require(
                a.session_id == session && a.summary.state != TurnState::PausedUnknownSideEffect,
            )?;
            if a.online {
                Closing { generation }.save(db)?;
            }
            Ok(a.online)
        })?;
        if online {
            self.drain(&key, LoopbackStage::Stopping)?;
        }
        Ok(online)
    }
    pub(in crate::transport::wire) fn stop_draft(&self, store: &Store, id: DraftId) -> Result<()> {
        if self.registry().is_none() {
            return Ok(());
        }
        let key = draft_key(&id);
        let generation = key.clone();
        let generating = store.db.write(move |db| {
            if compose::online::generating(db, &id)? {
                Closing { generation }.save(db)?;
                return Ok(true);
            }
            Ok(false)
        })?;
        if generating {
            self.drain(&key, LoopbackStage::Stopping)?;
        }
        Ok(())
    }
}
pub(super) fn owner_key(id: &TurnId, draft: bool) -> String {
    format!("{}-{}", if draft { "draft" } else { "turn" }, id)
}
pub(in crate::transport::wire) fn draft_key(id: &DraftId) -> String {
    format!("draft-{id}")
}
pub(in crate::transport::wire) fn release(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "DELETE FROM wire_records WHERE kind='Closing' AND id=?",
        [id],
    )?;
    Ok(())
}
pub(in crate::transport::wire) enum ClosingGuard {
    Offline,
    Absent,
    Existing(String),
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
        if let Self::Existing(generation) = self {
            require(bound(db, id)?.as_ref() == Some(&generation))?;
            Closing::remove(db, &generation)?;
        }
        workspace::revoke(db, id)
    }
}
