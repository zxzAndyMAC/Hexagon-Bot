use super::*;

pub(crate) struct ProcessPause(Arc<ManagedProcHost>, WorkspaceScopeId);

impl Drop for ProcessPause {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.0.hosts.lock() {
            registry.reviews.remove(&self.1);
        }
    }
}

impl ManagedProcHost {
    // Pipe EOF can precede the last write. Only confirmed cleanup or an absent
    // group with an exited, still-owned leader can establish quiescence.
    pub(crate) fn workspace_busy(&self, scope: &WorkspaceScopeId) -> Result<bool> {
        let slots = self.slots.lock().map_err(|_| Error::Stopped)?;
        for slot in slots
            .values()
            .filter(|s| &s.meta.workspace_scope_id == scope)
        {
            let state = slot.state.lock().map_err(|_| Error::Stopped)?;
            if state.terminal && state.cleanup == Some(ProcessCleanupStatus::Confirmed) {
                continue;
            }
            if let Some(run) = &state.run {
                let pgid = run.owned_group();
                if nix::unistd::getpgid(Some(nix::unistd::Pid::from_raw(pgid)))
                    == Err(nix::errno::Errno::ESRCH)
                    && crate::platform::RunRef::group_absent(pgid)
                {
                    continue;
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    // Serialize review admission with slot installation. Hold no mutex across
    // checkpoint I/O or while awaiting the user's decision.
    pub(crate) fn pause_workspace(
        self: &Arc<Self>,
        scope: &WorkspaceScopeId,
    ) -> Result<Option<ProcessPause>> {
        let mut registry = self.hosts.lock().map_err(|_| Error::Stopped)?;
        if self.workspace_busy(scope)? || !registry.reviews.insert(scope.clone()) {
            return Ok(None);
        }
        Ok(Some(ProcessPause(Arc::clone(self), scope.clone())))
    }

    pub(super) fn discard_failed_slot(&self, slot: &ProcSlot) {
        if let Ok(mut map) = self.slots.lock()
            && slot.state.lock().is_ok_and(|s| !s.stop_requested)
        {
            map.remove(&slot.meta.proc_id);
        }
    }

    pub(super) fn install_slot(&self, slot: &Arc<ProcSlot>) -> Result<()> {
        // Lock order `hosts -> slots` serializes slot installation against final-host sweeps.
        let hosts = self.hosts.lock().map_err(|_| Error::Stopped)?;
        if hosts.reviews.contains(&slot.meta.workspace_scope_id) {
            return Err(Error::Rpc(ErrorCode::Conflict));
        }
        let mut map = self.slots.lock().map_err(|_| Error::Stopped)?;
        let active = map
            .values()
            .filter(|s| s.meta.session_id == slot.meta.session_id && s.is_active())
            .count();
        if active >= MAX_MANAGED_PROCESSES_PER_SESSION as usize {
            return Err(Error::Rpc(ErrorCode::QuotaExhausted));
        }
        map.insert(slot.meta.proc_id.clone(), Arc::clone(slot));

        Ok(())
    }
}
