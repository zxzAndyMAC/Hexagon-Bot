//! No client RPC can create an OS run. The trusted executor must first publish
//! a reservation, then consume admission, and report independent cleanup.
use super::*;
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use uuid::Uuid;
const TTL: Duration = Duration::from_secs(2);
#[derive(Default, Clone)]
pub struct CuaSupervisor(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    revision: u32,
    challenged: std::collections::HashSet<SubscriptionId>,
    runs: Vec<Run>,
    changes: Changes,
    owner: Option<(Uuid, SubscriptionId, Instant)>,
}
pub(super) type Terminal = Arc<std::sync::OnceLock<CuaRunSnapshot>>;
struct Run {
    terminal: Terminal,
    snapshot: CuaRunSnapshot,
    phase: Lease,
}
#[derive(PartialEq, Eq)]
enum Lease {
    Waiting,
    Issued,
    Draining,
    Quarantined,
}
impl Run {
    fn finish(&self, ts: SafeU64) {
        let mut end = self.snapshot.clone();
        (end.state, end.status_summary) = if self.phase == Lease::Issued {
            (CuaRunState::Completed, "Cleanup confirmed".into())
        } else {
            (
                CuaRunState::Aborted,
                "Reservation or execution stopped".into(),
            )
        };
        end.updated_at_ms = ts;
        let _ = self.terminal.set(end);
    }
}
impl State {
    fn update(&mut self) {
        self.owner = None;
        self.revision += 1;
        self.challenged.clear();
        self.changes.notify();
    }
    fn ready(&self) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() < TTL)
    }
}
pub(super) struct Challenge {
    pub seq: SafeU64,
    pub sent: Instant,
    pub accepted: Option<bool>,
}
impl CuaSupervisor {
    fn state(&self) -> Result<MutexGuard<'_, State>> {
        self.0.lock().map_err(|_| Error::Stopped)
    }
    pub(in crate::transport) fn attach(&self, changes: Changes) -> Result<()> {
        let mut state = self.state()?;
        state.owner = None;
        state.changes = changes;
        Ok(())
    }
    pub fn prepare(&self, session_id: SessionId, target: CuaTarget) -> Result<CuaRunId> {
        let mut state = self.state()?;
        require(
            !state
                .runs
                .iter()
                .any(|r| r.snapshot.session_id == session_id)
                && state.runs.len() < 16,
        )?;
        let cua_run_id = CuaRunId::new(fresh());
        let ts = now()?;
        let snapshot = CuaRunSnapshot {
            session_id,
            cua_run_id: cua_run_id.clone(),
            host_id: ExecutionHostId::local(),
            target,
            state: CuaRunState::PausedForDecision,
            status_summary: "Waiting for emergency shortcut".into(),
            decision_prompt: None,
            started_at_ms: ts,
            updated_at_ms: ts,
        };
        valid(json(&snapshot)?.len() <= 3000)?;
        state.runs.push(Run {
            snapshot,
            phase: Lease::Waiting,
            terminal: Default::default(),
        });
        state.update();
        Ok(cua_run_id)
    }
    /// Single admission. Write steps subsequently require a live lease check.
    pub fn admit(&self, id: &CuaRunId) -> Result<bool> {
        let mut state = self.state()?;
        if !state.ready() {
            return Ok(false);
        }
        let Some(run) = state
            .runs
            .iter_mut()
            .find(|r| r.snapshot.cua_run_id == *id && r.phase == Lease::Waiting)
        else {
            return Ok(false);
        };
        run.phase = Lease::Issued;
        Ok(true)
    }
    /// Sweep a due shortcut lease and report the next wakeup for the host
    /// event loop. A supplied instant can only invalidate authority. All
    /// positive permission checks still consult the real monotonic clock.
    pub fn expire_shortcut(&self, at: Instant) -> Result<Option<Duration>> {
        let mut state = self.state()?;
        let Some((_, _, sent)) = state.owner.as_ref() else {
            return Ok(None);
        };
        let remaining = (*sent + TTL).saturating_duration_since(at);
        if !remaining.is_zero() {
            return Ok(Some(remaining));
        }
        // The monitor responds only to increasing seq. Expiring a lease
        // changes the proof required even if the visible runs are identical.
        if state
            .runs
            .iter()
            .any(|r| matches!(r.phase, Lease::Waiting | Lease::Issued))
        {
            state.update();
        } else {
            state.owner = None;
        }
        Ok(None)
    }
    pub fn permitted(&self, id: &CuaRunId) -> Result<bool> {
        let state = self.state()?;
        Ok(state.ready()
            && state.runs.iter().any(|r| {
                r.snapshot.cua_run_id == *id
                    && r.phase == Lease::Issued
                    && r.snapshot.state == CuaRunState::RunningBackground
            }))
    }
    pub fn cleanup(&self, id: &CuaRunId, cleanup: ProcessCleanupStatus) -> Result<()> {
        let mut state = self.state()?;
        let index = state
            .runs
            .iter()
            .position(|r| r.snapshot.cua_run_id == *id && r.phase != Lease::Waiting)
            .ok_or(Error::Stale)?;
        if cleanup == ProcessCleanupStatus::Confirmed {
            state.runs[index].finish(now()?);
            state.runs.remove(index);
        } else {
            let run = &mut state.runs[index];
            run.phase = Lease::Quarantined;
            run.snapshot.status_summary = "Cleanup unconfirmed".into();
            run.snapshot.state = CuaRunState::PausedForDecision;
            run.snapshot.updated_at_ms = now()?;
        }
        state.update();
        Ok(())
    }
    // A subscriber retains a receipt only for runs it has observed. Fill it
    // under the same lock as removal so coalescing cannot erase termination.
    pub(super) fn observe(
        &self,
        session: Option<&SessionId>,
        observed: &mut std::collections::HashMap<CuaRunId, Terminal>,
    ) -> Result<Vec<StreamPayload>> {
        let state = self.state()?;
        let mut items = vec![];
        for terminal in observed.values() {
            if let Some(snapshot) = terminal.get() {
                items.push(StreamPayload::CuaUpdated {
                    snapshot: snapshot.clone(),
                });
            }
        }
        for run in &state.runs {
            if session.is_none_or(|s| s == &run.snapshot.session_id) {
                observed.insert(run.snapshot.cua_run_id.clone(), run.terminal.clone());
                items.push(StreamPayload::CuaUpdated {
                    snapshot: run.snapshot.clone(),
                });
            }
        }
        Ok(items)
    }
    pub(super) fn global(&self, epoch: SafeU64) -> Result<(SafeU64, CuaGlobalSnapshot)> {
        let state = self.state()?;
        let active_runs: Vec<_> = state.runs.iter().map(|r| r.snapshot.clone()).collect();
        Ok((
            safe(state.revision as u64 + 1)?,
            CuaGlobalSnapshot {
                instance_epoch: epoch,
                active_run_count: active_runs.len() as u32,
                active_runs,
            },
        ))
    }
    pub(in crate::transport) fn disconnect(
        &self,
        subject: Uuid,
        subscription: Option<&SubscriptionId>,
    ) {
        if let Ok(mut state) = self.state()
            && state
                .owner
                .as_ref()
                .is_some_and(|(s, id, _)| *s == subject && subscription.is_none_or(|i| i == id))
        {
            state.owner = None;
        }
    }
    // Reusing S on this revision would recreate an indistinguishable S:seq
    // challenge after expiry, unsubscribe or disconnect. Keep it read-only.
    pub(super) fn challenge(&self, id: &SubscriptionId, seq: SafeU64) -> Result<Option<Challenge>> {
        let mut state = self.state()?;
        if state.runs.is_empty()
            || seq.get() != state.revision as u64 + 1
            || id.as_str().parse::<hex_core::UuidV7>().is_err()
            || state.challenged.len() >= 4096
            || !state.challenged.insert(id.clone())
        {
            return Ok(None);
        }
        Ok(Some(Challenge {
            seq,
            sent: Instant::now(),
            accepted: None,
        }))
    }
    pub(super) fn register(
        &self,
        subject: Uuid,
        id: &SubscriptionId,
        round: &mut Challenge,
        value: bool,
    ) -> Result<()> {
        let mut state = self.state()?;
        require(
            round.sent.elapsed() < TTL
                && round.seq.get() == state.revision as u64 + 1
                && !state.runs.is_empty(),
        )?;
        if let Some(previous) = round.accepted {
            return require(previous == value);
        }
        if value {
            require(
                !state.ready()
                    || state
                        .owner
                        .as_ref()
                        .is_some_and(|(s, sub, _)| *s == subject && sub == id),
            )?;
            state.owner = Some((subject, id.clone(), round.sent));
        }
        round.accepted = Some(value);
        Ok(())
    }
    pub(super) fn stop(&self, session_id: Option<SessionId>) -> Result<A> {
        let start = Instant::now();
        let scope = if session_id.is_some() {
            CuaStopScope::SessionOnly
        } else {
            CuaStopScope::LocalCuaAndBrowserWriteLeases
        };
        let mut state = self.state()?;
        let mut outcome = CuaStopOutcome::Rejected;
        let mut count = 0;
        let mut last = None;
        let mut changed = false;
        let ts = now()?;
        state.runs.retain_mut(|run| {
            if session_id
                .as_ref()
                .is_some_and(|id| *id != run.snapshot.session_id)
            {
                return true;
            }
            count += 1;
            last = Some(run.snapshot.cua_run_id.clone());
            match run.phase {
                Lease::Waiting => {
                    if count == 1 {
                        outcome = CuaStopOutcome::Stopped;
                    }
                    changed = true;
                    run.finish(ts);
                    return false;
                }
                Lease::Quarantined => outcome = CuaStopOutcome::Quarantined,
                Lease::Issued | Lease::Draining => {
                    if outcome != CuaStopOutcome::Quarantined {
                        outcome = CuaStopOutcome::Draining;
                    }
                    if run.phase == Lease::Issued {
                        run.phase = Lease::Draining;
                        run.snapshot.state = CuaRunState::PausedForDecision;
                        run.snapshot.status_summary = "Frozen pending cleanup".into();
                        run.snapshot.updated_at_ms = ts;
                        changed = true;
                    }
                }
            }
            true
        });
        if changed {
            state.update()
        }
        let (state, cleanup, reason) = match outcome {
            CuaStopOutcome::Rejected => (
                CuaRunState::Idle,
                ProcessCleanupStatus::Unknown,
                "No managed run in scope",
            ),
            CuaStopOutcome::Stopped => (
                CuaRunState::Aborted,
                ProcessCleanupStatus::Confirmed,
                "Unissued reservations revoked",
            ),
            CuaStopOutcome::Draining => (
                CuaRunState::PausedForDecision,
                ProcessCleanupStatus::Partial,
                "Frozen pending cleanup",
            ),
            CuaStopOutcome::Quarantined => (
                CuaRunState::PausedForDecision,
                ProcessCleanupStatus::Unknown,
                "Cleanup unconfirmed",
            ),
        };
        Ok(A::CuaEmergencyStopped {
            ack: CuaEmergencyStopAck {
                session_id,
                scope,
                cua_run_id: if count == 1 { last } else { None },
                outcome,
                affected_run_count: count,
                frozen_within_ms: safe(start.elapsed().as_millis() as u64)?,
                state,
                cleanup,
                reason: Some(reason.into()),
            },
        })
    }
}
impl CuaSupervisor {
    pub(super) fn control(&self, id: CuaRunId, action: CuaControlAction) -> Result<A> {
        let mut state = self.state()?;
        let ready = state.ready();
        let run = state
            .runs
            .iter_mut()
            .find(|r| r.snapshot.cua_run_id == id)
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        require(run.phase == Lease::Issued)?;
        let snapshot = &mut run.snapshot;
        let (next, message) = match action {
            CuaControlAction::TakeOver if snapshot.state != CuaRunState::HumanTakeover => {
                (CuaRunState::HumanTakeover, "Human control")
            }
            CuaControlAction::HandBackToAgent
                if ready && snapshot.state == CuaRunState::HumanTakeover =>
            {
                (CuaRunState::RunningBackground, "Background control")
            }
            CuaControlAction::Resume
                if ready && snapshot.state == CuaRunState::PausedForDecision =>
            {
                (CuaRunState::RunningBackground, "Background control")
            }
            CuaControlAction::Terminate => {
                run.phase = Lease::Draining;
                (CuaRunState::PausedForDecision, "Frozen pending cleanup")
            }
            _ => return Err(Error::Denied),
        };
        snapshot.state = next;
        snapshot.updated_at_ms = now()?;
        snapshot.status_summary = message.into();
        let snapshot = snapshot.clone();
        state.update();
        Ok(A::CuaControlAck { snapshot })
    }
}
