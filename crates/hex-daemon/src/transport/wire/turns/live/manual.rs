//! Interrupt the transport, then let its owning worker apply ManualSwitch.
//! The foreground scheduler must never borrow or reconstruct a live runtime.
use super::*;
use std::sync::{Arc, Mutex};
pub(super) type Mailbox = Arc<Mutex<Pending>>;
#[derive(Default)]
pub(super) struct Pending {
    pub lane: Option<Lane>,
    pub request: Option<(usize, Reply, Option<String>)>,
    pub steer: steer::SteerMailbox,
}
impl Workers {
    pub(in crate::transport::wire::turns) fn manual(
        &self,
        rt: &Runtime,
        cmd: &C,
        reply: &mpsc::SyncSender<Result<A>>,
    ) -> Result<bool> {
        let (session_id, turn_id, bot_id, target_backend_id, target_model_id) = match cmd {
            C::SwitchTurnBackend {
                session_id,
                turn_id,
                bot_id,
                target_backend_id,
                target_model_id,
                policy: MidTurnSwitchPolicy::AbortAndHandoff,
            } => (
                session_id,
                turn_id.as_ref(),
                bot_id,
                target_backend_id,
                target_model_id,
            ),
            C::SelectTurnModel {
                session_id,
                bot_id,
                backend_id,
                model_id,
                policy: MidTurnSwitchPolicy::AbortAndHandoff,
                ..
            } => (session_id, None, bot_id, backend_id, model_id),
            _ => return Ok(false),
        };
        for (id, entry) in &self.entries {
            let control = &entry.control;
            if turn_id.is_some_and(|v| v != id) {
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
                    && !lane.has_tool()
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
            let select = matches!(cmd, C::SelectTurnModel { .. });
            let command = cmd.clone();
            let providers = rt.providers.clone();
            checked.resources.check(&providers, target_backend_id)?;
            rt.store.db.call(move |db| {
                checked.check(db)?;
                context::writable(db, &checked.active.session_id)?;
                if select {
                    selection::validate(db, &command, &providers)?;
                }
                Ok(())
            })?;
            let mut token = control.0.lock().map_err(|_| Error::Stopped)?;
            require(!token.is_cancelled())?;
            let effort = if let C::SelectTurnModel { effort, .. } = cmd {
                effort.clone()
            } else {
                None
            };
            mailbox.request = Some((index, (reply.clone(), select), effort));
            // Preemption iron law: ManualSwitch (AbortAndHandoff) always preempts & drains SteerMailbox.
            mailbox.steer.drain_preempted();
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
type Reply = (mpsc::SyncSender<Result<A>>, bool);
impl Host {
    pub(super) fn manual(&mut self, runtime: &mut agent::TurnRuntime) -> Result<Option<Reply>> {
        // Closing this mailbox also prevents a late request from waiting
        // for a worker which has already returned from its transport.
        let request = {
            let mut pending = self.control.1.lock().map_err(|_| Error::Stopped)?;
            pending.lane = None;
            pending.request.take()
        };
        let Some((target_slot_index, reply, effort)) = request else {
            return Ok(None);
        };
        self.token = self.control.0.lock().map_err(|_| Error::Stopped)?.clone();
        let attempt = runtime.state().epoch();
        if reply.1 {
            self.lane.manual_effort = Some((target_slot_index, effort));
        }
        require(!self.token.is_cancelled() && !self.lane.has_tool())?;
        let slot = self
            .lane
            .state
            .chain()
            .slot(target_slot_index)
            .ok_or(Error::Invalid)?
            .clone();
        let target_input_budget = self.rt.store.db.call(move |db| {
            context::input_budget(db, &slot.backend_id.to_string().into(), &slot.model_id)
        })?;
        let capsule_required_tokens = self.lane.text.len() as u32;
        runtime
            .control(
                self,
                Input::ManualSwitch {
                    target_slot_index,
                    expected_epoch: Some(attempt),
                    capsule_required_tokens,
                    target_input_budget,
                },
            )
            .map_err(|_| Error::Stale)?;
        require(self.lane.pending.is_some() && runtime.state().epoch() != attempt)?;
        self.output.clear();
        Ok(Some(reply))
    }
    pub(super) fn acknowledge_switch(&self, reply: Reply) {
        let a = &self.lane.active;
        if reply.1 {
            let session = a.session_id.clone();
            let bot = a.summary.bot_id.clone();
            let _ = reply.0.send(
                self.rt
                    .store
                    .db
                    .call(move |db| selection::ack(db, &session, &bot)),
            );
            return;
        }
        let _ = reply.0.send(Ok(A::TurnBackendSwitched {
            session_id: a.session_id.clone(),
            bot_id: a.summary.bot_id.clone(),
            new_attempt_epoch: Some(a.summary.attempt_epoch),
            applied_policy: MidTurnSwitchPolicy::AbortAndHandoff,
        }));
    }
}
