//! Interrupt the transport, then let its owning worker apply ManualSwitch.
//! The foreground scheduler must never borrow or reconstruct a live runtime.
use super::*;
use std::sync::{Arc, Mutex};
pub(super) type Mailbox = Arc<Mutex<Pending>>;
#[derive(Default)]
pub(super) struct Pending {
    pub lane: Option<Lane>,
    pub request: Option<(usize, mpsc::SyncSender<Result<A>>)>,
}
impl Workers {
    pub(in crate::transport::wire::turns) fn manual(
        &self,
        rt: &Runtime,
        cmd: &C,
        reply: &mpsc::SyncSender<Result<A>>,
    ) -> Result<bool> {
        let C::SwitchTurnBackend {
            session_id,
            turn_id,
            bot_id,
            target_backend_id,
            target_model_id,
            policy: MidTurnSwitchPolicy::AbortAndHandoff,
        } = cmd
        else {
            return Ok(false);
        };
        for (id, (control, _)) in &self.0 {
            if turn_id.as_ref().is_some_and(|v| v != id) {
                continue;
            }
            let mut mailbox = control.1.lock().map_err(|_| Error::Stopped)?;
            let Some(lane) = &mailbox.lane else { continue };
            if lane.active.session_id != *session_id || lane.active.summary.bot_id != *bot_id {
                continue;
            }
            let state = &lane.state;
            require(
                mailbox.request.is_none()
                    && lane.receipt.is_none()
                    && *state.run_state() == core::RunState::Running,
            )?;
            let index = state
                .chain()
                .slots()
                .iter()
                .position(|slot| {
                    slot.backend_id.to_string() == target_backend_id.as_str()
                        && slot.model_id == *target_model_id
                })
                .ok_or(Error::Exhausted)?;
            state
                .chain()
                .check_slot_eligible(
                    index,
                    state.attempted_slots(),
                    state.exhausted_pools(),
                    &Default::default(),
                    lane.clock(),
                )
                .map_err(|_| Error::Exhausted)?;
            let checked = lane.clone();
            rt.store.db.call(move |db| checked.check(db))?;
            let mut token = control.0.lock().map_err(|_| Error::Stopped)?;
            require(!token.is_cancelled())?;
            mailbox.request = Some((index, reply.clone()));
            // Cancel only this transport. The fresh token is already reachable
            // by an immediately following workspace revoke or CancelTurn.
            std::mem::take(&mut *token).cancel();
            drop(token);
            drop(mailbox);
            rt.providers.observe(LoopbackStage::Manual)?;
            return Ok(true);
        }
        Ok(false)
    }
}
type Reply = mpsc::SyncSender<Result<A>>;
impl Host {
    pub(super) fn manual(&mut self, runtime: &mut agent::TurnRuntime) -> Result<Option<Reply>> {
        // Closing this mailbox also prevents a late request from waiting
        // for a worker which has already returned from its transport.
        let request = {
            let mut pending = self.control.1.lock().map_err(|_| Error::Stopped)?;
            pending.lane = None;
            pending.request.take()
        };
        let Some((target_slot_index, reply)) = request else {
            return Ok(None);
        };
        self.token = self.control.0.lock().map_err(|_| Error::Stopped)?.clone();
        let attempt = runtime.state().epoch();
        require(!self.token.is_cancelled() && self.lane.receipt.is_none())?;
        let capsule_required_tokens = self.lane.text.len() as u32;
        runtime
            .control(
                self,
                Input::ManualSwitch {
                    target_slot_index,
                    expected_epoch: Some(attempt),
                    capsule_required_tokens,
                    target_input_budget: 128000,
                },
            )
            .map_err(|_| Error::Stale)?;
        require(self.lane.pending.is_some() && runtime.state().epoch() != attempt)?;
        self.output.clear();
        Ok(Some(reply))
    }
    pub(super) fn acknowledge_switch(&self, reply: Reply) {
        let a = &self.lane.active;
        let _ = reply.send(Ok(A::TurnBackendSwitched {
            session_id: a.session_id.clone(),
            bot_id: a.summary.bot_id.clone(),
            new_attempt_epoch: Some(a.summary.attempt_epoch),
            applied_policy: MidTurnSwitchPolicy::AbortAndHandoff,
        }));
    }
}
