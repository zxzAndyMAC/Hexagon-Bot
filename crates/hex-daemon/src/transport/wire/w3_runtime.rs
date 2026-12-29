use super::*;
use crate::platform::w3_power::Assertion;
use hex_core::{
    self as core, KeepAwakeLeaseId, KeepAwakeLeaseScope, KeepAwakeTracker, LogicalTime,
};
use rusqlite::OptionalExtension;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
mod update;
pub use update::UpdateRelease;
pub(super) use update::{approval_plan, update_plan};

#[derive(Clone, Default)]
pub(in crate::transport) struct State {
    power: Arc<Mutex<Power>>,
    mode_change: Arc<Mutex<()>>,
    plans: Arc<Mutex<Vec<update::Plan>>>,
}

struct Power {
    start: Instant,
    tracker: KeepAwakeTracker,
    turns: std::collections::BTreeMap<KeepAwakeLeaseId, core::TurnId>,
    assertion: Option<Assertion>,
    preference: KeepAwakeMode,
    timer: Option<(SafeU64, Instant)>,
}

impl Default for Power {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            // Native clients can each own 16 runs in addition to the 64 live lanes.
            tracker: KeepAwakeTracker::new(
                core::KeepAwakeConfig::new(core::DEFAULT_KEEP_AWAKE_MAX_TTL_MS, 32 * 16 + 64)
                    .unwrap_or_else(|_| unreachable!()),
            ),
            turns: Default::default(),
            assertion: None,
            preference: KeepAwakeMode::AutoWhileActive,
            timer: None,
        }
    }
}

pub(in crate::transport) struct Lease {
    id: KeepAwakeLeaseId,
    power: Arc<Mutex<Power>>,
    changes: Changes,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut p = self.power.lock().unwrap_or_else(|e| e.into_inner());
        let at = p.time();
        p.turns.remove(&self.id);
        let _ = p.tracker.release(self.id, at);
        p.reconcile();
        self.changes.notify();
    }
}
impl State {
    pub(in crate::transport) fn load(store: &Store) -> Result<Self> {
        update::recover(store)?;
        let state = Self::default();
        let saved: Option<String> = store.db.call(|db| {
            Ok(db
                .query_row(
                    "SELECT body FROM wire_records WHERE kind='KeepAwake' AND id='host'",
                    [],
                    |r| r.get(0),
                )
                .optional()?)
        })?;
        if let Some(value) = saved {
            let mut p = state.power.lock().map_err(|_| Error::Stopped)?;
            p.preference = decode(value)?;
            let mode = p.preference;
            p.set(mode);
        }
        Ok(state)
    }
    pub(in crate::transport) fn tick(&self, changes: &Changes) {
        let mut p = self.power.lock().unwrap_or_else(|e| e.into_inner());
        if p.timer.is_some_and(|(_, until)| Instant::now() >= until) {
            p.timer = None;
            let mode = p.preference;
            p.set(mode);
            changes.notify();
        }
        let at = p.time();
        if p.tracker.earliest_expiry().is_some_and(|expiry| {
            expiry.saturating_sub(at) < core::DEFAULT_KEEP_AWAKE_MAX_TTL_MS / 2
        }) {
            for (id, turn) in p.turns.clone() {
                let _ = p.tracker.release(id, at);
                p.acquire(id, turn);
            }
            p.reconcile();
        }
        if p.assertion.as_mut().is_some_and(|a| !a.live()) {
            p.assertion = None;
            p.reconcile();
            changes.notify();
        }
    }
    pub(in crate::transport) fn turn(&self, turn: core::TurnId, changes: Changes) -> Arc<Lease> {
        let id = KeepAwakeLeaseId::from_uuid(turn.as_uuid());
        let mut p = self.power.lock().unwrap_or_else(|e| e.into_inner());
        p.turns.insert(id, turn);
        p.acquire(id, turn);
        p.reconcile();
        changes.notify();
        Arc::new(Lease {
            id,
            power: self.power.clone(),
            changes,
        })
    }
}
impl Power {
    fn acquire(&mut self, id: KeepAwakeLeaseId, turn: core::TurnId) {
        // Reconcile once after a renewal batch so a live assertion never flickers.
        let _effects = self.tracker.acquire(
            id,
            KeepAwakeLeaseScope::Turn(turn),
            core::DEFAULT_KEEP_AWAKE_MAX_TTL_MS,
            "active turn",
            self.time(),
        );
    }
    fn time(&self) -> LogicalTime {
        LogicalTime::new(self.start.elapsed().as_millis() as u64)
    }
    fn set(&mut self, mode: KeepAwakeMode) {
        let mode = match mode {
            KeepAwakeMode::Off => core::KeepAwakeMode::Off,
            KeepAwakeMode::AutoWhileActive => core::KeepAwakeMode::AutoWhileActive,
            KeepAwakeMode::AlwaysOn => core::KeepAwakeMode::AlwaysOn,
        };
        let _ = self.tracker.set_mode(mode, self.time());
        self.reconcile();
    }
    fn reconcile(&mut self) {
        if !self.tracker.assertion_active() {
            self.assertion = None;
        } else if self.assertion.is_none() {
            self.assertion = Assertion::acquire().ok();
        }
    }
    fn state(&mut self) -> KeepAwakeState {
        let active_assertion = self.assertion.as_mut().is_some_and(Assertion::live);
        KeepAwakeState {
            mode: match self.tracker.mode() {
                core::KeepAwakeMode::Off => KeepAwakeMode::Off,
                core::KeepAwakeMode::AutoWhileActive => KeepAwakeMode::AutoWhileActive,
                core::KeepAwakeMode::AlwaysOn => KeepAwakeMode::AlwaysOn,
            },
            active_assertion,
            active_task_count: self.turns.len() as u32,
            expires_at_ms: self.timer.as_ref().map(|(at, _)| *at),
            last_error: (self.tracker.active_lease_count() != self.turns.len()
                || (self.tracker.assertion_active() && !active_assertion))
                .then(|| "system_assertion_unavailable".into()),
        }
    }
}
fn set_mode(k: &Kernel, mode: KeepAwakeMode, ttl: Option<SafeU64>) -> Result<KeepAwakeState> {
    let _change = k
        .runtime_state
        .mode_change
        .lock()
        .map_err(|_| Error::Stopped)?;
    let timer = if let Some(ms) = ttl {
        valid((1..=core::DEFAULT_KEEP_AWAKE_MAX_TTL_MS).contains(&ms.get()))?;
        Some((
            now()?.checked_add(ms.get()).ok_or(Error::Invalid)?,
            Instant::now() + Duration::from_millis(ms.get()),
        ))
    } else {
        k.store.db.write(move |db| {
            db.execute(
                "INSERT INTO wire_records VALUES('KeepAwake','host',?)
                 ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body",
                [json(&mode)?],
            )?;
            Ok(())
        })?;
        None
    };
    let mut p = k.runtime_state.power.lock().map_err(|_| Error::Stopped)?;
    if timer.is_none() {
        p.preference = mode;
    }
    p.timer = timer;
    p.set(mode);
    k.changes.notify();
    Ok(p.state())
}

pub(super) fn quota(k: &Kernel, backend_id: Option<BackendId>) -> Result<R> {
    let (windows, observed_at_ms) = quota_samples(k, &backend_id)?;
    fit_frame_vec(windows, |windows| R::QuotaWindows {
        backend_id: backend_id.clone(),
        windows,
        observed_at_ms,
    })
}

fn quota_samples(k: &Kernel, backend: &Option<BackendId>) -> Result<(Vec<QuotaWindow>, SafeU64)> {
    let mut windows = Vec::new();
    for route in k
        .providers
        .all()
        .iter()
        .filter(|r| backend.as_ref().is_none_or(|id| id == &r.id))
    {
        if k.providers.valid_now(&route.id).is_err() {
            continue;
        }
        let pool = route.pool.parse().map_err(|_| Error::Invalid)?;
        let samples = k.telemetry.subscription_windows(pool)?;
        if !k
            .providers
            .route(&route.id)
            .is_some_and(|live| Arc::ptr_eq(&live, route))
        {
            continue;
        }
        for mut w in samples {
            w.backend_id = Some(route.id.clone());
            windows.push(w);
        }
    }
    if backend.is_none() {
        windows.extend(k.store.db.call(|db| services::spend_warning(db))?);
    }
    let observed = windows
        .iter()
        .map(|w| w.observed_at_ms)
        .max()
        .unwrap_or(SafeU64::ZERO);
    Ok((windows, observed))
}
pub(super) fn snapshot(k: &Kernel, topic: &StreamTopic) -> Result<StreamPayload> {
    Ok(match topic {
        StreamTopic::KeepAwake => StreamPayload::KeepAwakeChanged {
            state: k
                .runtime_state
                .power
                .lock()
                .map_err(|_| Error::Stopped)?
                .state(),
        },
        StreamTopic::QuotaWindows { backend_id } => {
            let (windows, observed_at_ms) = quota_samples(k, backend_id)?;
            StreamPayload::QuotaWindowsChanged {
                backend_id: backend_id.clone(),
                windows,
                observed_at_ms,
            }
        }
        _ => return Err(Error::Invalid),
    })
}
pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    Ok(match q {
        Q::GetQuotaWindows { backend_id } => return quota(k, backend_id),
        Q::GetKeepAwake => R::KeepAwake {
            state: k
                .runtime_state
                .power
                .lock()
                .map_err(|_| Error::Stopped)?
                .state(),
        },
        Q::CheckBackendUpdate { backend_id } => R::BackendUpdateList {
            updates: update::check(k, backend_id)?,
        },
        _ => return Err(Error::Invalid),
    })
}
pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::SetKeepAwakeMode {
            mode,
            ttl_ms,
            reason,
        } => {
            if let Some(reason) = reason {
                valid(reason.len() <= 256)?;
                clean(&reason)?;
            }
            Ok(A::KeepAwakeUpdated {
                state: set_mode(k, mode, ttl_ms)?,
            })
        }
        C::PrepareBackendUpdate { backend_id } => update::prepare(k, s, backend_id),
        C::ConfirmBackendUpdate {
            plan_id,
            expected_pin,
            approval_receipt_id,
        } => update::confirm(k, s, plan_id, expected_pin, approval_receipt_id),
        _ => Err(Error::Invalid),
    }
}
