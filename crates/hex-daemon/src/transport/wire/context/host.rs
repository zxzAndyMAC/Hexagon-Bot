//! One launcher lifetime. Relay workers borrow the authenticated application
//! only during preflight. Each utility request keeps its own cancellation token.
use super::*;
use hex_agent::live::TurnCancel;
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, RwLock, Weak},
};
use uuid::Uuid;

#[derive(Default)]
pub(in crate::transport) struct TurnHost {
    kernel: RwLock<Weak<Kernel>>,
    requests: Mutex<Option<HashMap<Uuid, TurnCancel>>>,
    active_workers: Mutex<usize>,
    workers_idle: Condvar,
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
        let mut active = host
            .active_workers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while *active > 0 {
            active = host
                .workers_idle
                .wait(active)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub(in crate::transport::wire) struct WorkerGuard {
    kernel: Option<Arc<Kernel>>,
    host: Arc<TurnHost>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        // Drop strong `Arc<Kernel>` BEFORE signaling idle so `Running::drop`
        // never returns while a turn worker still holds a strong reference.
        self.kernel.take();
        let mut active = self
            .host
            .active_workers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        if *active == 0 {
            self.host.workers_idle.notify_all();
        }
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

    fn track(self: &Arc<Self>, kernel: Option<Arc<Kernel>>) -> Result<WorkerGuard> {
        let mut active = self.active_workers.lock().map_err(|_| Error::Stopped)?;
        *active = active.checked_add(1).ok_or(Error::Exhausted)?;
        Ok(WorkerGuard {
            kernel,
            host: self.clone(),
        })
    }

    // Serialize admission with Running::drop taking the request registry.
    // Neither the registry nor the kernel is held during transport or settlement.
    pub(in crate::transport::wire) fn track_meter(
        self: &Arc<Self>,
        id: Uuid,
    ) -> Result<WorkerGuard> {
        let requests = self.requests.lock().map_err(|_| Error::Stopped)?;
        let token = requests
            .as_ref()
            .and_then(|map| map.get(&id))
            .ok_or(Error::Stopped)?;
        if token.is_cancelled() {
            return Err(Error::Stopped);
        }
        self.track(None)
    }

    /// Invokes lock-free `context::automatic_with_kernel` strictly outside any
    /// SQLite write transaction and without holding `self.kernel.read()` across
    /// network I/O (`INV-ADE-19`, `INV-ADE-24`).
    pub(in crate::transport::wire) fn automatic_compact(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<bool> {
        self.running()?;
        let guard = {
            let host = self.kernel.read().map_err(|_| Error::Stopped)?;
            let k = host.upgrade().ok_or(Error::Stopped)?;
            self.track(Some(k))?
        };
        let k = guard.kernel.as_ref().ok_or(Error::Stopped)?;
        context::automatic_with_kernel(k, id)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r2_metered_worker_shutdown_closes_admission_and_waits_for_release() -> Result<()> {
        let host = Arc::new(TurnHost::default());
        let id = Uuid::now_v7();
        let token = TurnCancel::default();
        *host.requests.lock().map_err(|_| Error::Stopped)? =
            Some(HashMap::from([(id, token.clone())]));
        std::thread::scope(|scope| -> Result<()> {
            let guard = host.track_meter(id)?;
            let running = Running(&host);
            let shutdown = scope.spawn(move || drop(running));
            let start = std::time::Instant::now();
            while !token.is_cancelled() {
                assert!(start.elapsed() < std::time::Duration::from_secs(2));
                std::thread::yield_now();
            }
            assert!(host.track_meter(id).is_err());
            assert!(!shutdown.is_finished());
            // An unwinding worker also releases the last permit.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _permit = guard;
                std::panic::resume_unwind(Box::new(()));
            }));
            assert!(result.is_err());
            shutdown.join().map_err(|_| Error::Stopped)?;
            assert_eq!(*host.active_workers.lock().map_err(|_| Error::Stopped)?, 0);
            Ok(())
        })
    }
}
