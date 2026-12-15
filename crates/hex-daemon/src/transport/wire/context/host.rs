//! One launcher lifetime. Relay workers borrow the authenticated application
//! only during preflight. Each utility request keeps its own cancellation token.
use super::*;
use hex_agent::live::TurnCancel;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock, Weak},
};
use uuid::Uuid;

#[derive(Default)]
pub(in crate::transport) struct TurnHost {
    kernel: RwLock<Weak<Kernel>>,
    requests: Mutex<Option<HashMap<Uuid, TurnCancel>>>,
}

pub(in crate::transport) struct Running<'a>(&'a TurnHost);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let host = self.0;
        let pending = host
            .requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        for token in pending.into_iter().flat_map(HashMap::into_values) {
            token.cancel();
        }
        // Wait out any synchronous capability lookup before the launcher drops
        // its strong reference. A turn worker must never own Engine teardown.
        *host.kernel.write().unwrap_or_else(|e| e.into_inner()) = Weak::new();
    }
}

impl TurnHost {
    pub(in crate::transport) fn attach(&self, kernel: &Arc<Kernel>) -> Result<Running<'_>> {
        *self.kernel.write().map_err(|_| Error::Stopped)? = Arc::downgrade(kernel);
        *self.requests.lock().map_err(|_| Error::Stopped)? = Some(HashMap::new());
        Ok(Running(self))
    }

    pub(in crate::transport::wire) fn running(&self) -> Result<()> {
        if self.requests.lock().map_err(|_| Error::Stopped)?.is_none() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    pub(in crate::transport::wire) fn utility<T>(
        &self,
        id: Uuid,
        token: TurnCancel,
        submit: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.requests
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_mut()
            .ok_or(Error::Stopped)?
            .insert(id, token);
        let result = submit();
        self.requests
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_mut()
            .ok_or(Error::Stopped)?
            .remove(&id);
        result
    }

    pub(in crate::transport::wire) fn check_recipient(
        &self,
        scope: Option<WorkspaceScopeId>,
        bot: &Bot,
    ) -> Result<()> {
        self.running()?;
        let host = self.kernel.read().map_err(|_| Error::Stopped)?;
        let k = host.upgrade().ok_or(Error::Stopped)?;
        let principal = k.resources.principal.get().ok_or(Error::Denied)?;
        k.check_capabilities(principal, scope, bot)
    }
}
