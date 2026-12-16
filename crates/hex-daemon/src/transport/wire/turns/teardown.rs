//! RAII cascading cancellation tree (`AgentTreeTeardownGuard`).
//! At-most-once top-down teardown, `pgid > 1` safety, symlink-safe temp cleanup, outbox revoke.
use hex_agent::live::TurnCancel;
use nix::fcntl::{AtFlags, OFlag, open};
use nix::sys::signal::{Signal, killpg};
use nix::sys::stat::{Mode, SFlag, fstatat};
use nix::unistd::{Pid, UnlinkatFlags, unlinkat};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TeardownScope {
    Session,
    Wave,
    Turn,
    SubAgent,
}
pub trait ProcessKiller: Send + Sync {
    fn kill_process_group(&self, pgid: i32);
}
#[derive(Debug, Default)]
pub struct UnixProcessKiller;
impl ProcessKiller for UnixProcessKiller {
    fn kill_process_group(&self, pgid: i32) {
        if pgid > 1 {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGTERM);
        }
    }
}
pub type OutboxRevoker = Box<dyn FnOnce() + Send + 'static>;
#[derive(Default)]
struct Resources {
    children: Vec<Weak<Node>>,
    pgids: Vec<i32>,
    temps: Vec<PathBuf>,
    revokers: Vec<OutboxRevoker>,
}
struct Node {
    scope: TeardownScope,
    cancelled: AtomicBool,
    cancel: TurnCancel,
    temp_root: Option<PathBuf>,
    res: Mutex<Resources>,
    killer: Arc<dyn ProcessKiller>,
}
impl Node {
    fn trigger(&self) -> bool {
        if self
            .cancelled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.cancel.cancel();
        let res = self
            .res
            .lock()
            .map_or_else(|_| Resources::default(), |mut g| std::mem::take(&mut *g));
        for c in res.children.into_iter().filter_map(|w| w.upgrade()) {
            c.trigger();
        }
        for pgid in res.pgids.into_iter().filter(|&p| p > 1) {
            self.killer.kill_process_group(pgid);
        }
        for path in res.temps {
            safe_remove_temp(self.temp_root.as_deref(), &path);
        }
        for revoke in res.revokers {
            revoke();
        }
        true
    }
    fn push<T>(&self, item: T, add: impl FnOnce(&mut Resources, T), now: impl FnOnce(T)) {
        if let Ok(mut g) = self.res.lock()
            && !self.cancelled.load(Ordering::Acquire)
        {
            add(&mut g, item);
            return;
        }
        now(item);
    }
}
pub struct AgentTreeTeardownGuard(Arc<Node>);
impl AgentTreeTeardownGuard {
    pub fn new(scope: TeardownScope, temp_root: Option<PathBuf>) -> Self {
        Self::with_killer(scope, temp_root, Arc::new(UnixProcessKiller))
    }
    pub fn with_killer(
        scope: TeardownScope,
        temp_root: Option<PathBuf>,
        killer: Arc<dyn ProcessKiller>,
    ) -> Self {
        Self(Arc::new(Node {
            scope,
            cancelled: AtomicBool::new(false),
            cancel: TurnCancel::default(),
            temp_root,
            res: Mutex::default(),
            killer,
        }))
    }
    pub fn spawn_child(&self, scope: TeardownScope) -> Self {
        let child = Self::with_killer(scope, self.0.temp_root.clone(), Arc::clone(&self.0.killer));
        self.add_child(&child);
        child
    }
    pub fn scope(&self) -> TeardownScope {
        self.0.scope
    }
    pub fn cancel_token(&self) -> TurnCancel {
        self.0.cancel.clone()
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }
    pub fn live_child_count(&self) -> usize {
        self.0.res.lock().map_or(0, |g| {
            g.children.iter().filter(|w| w.strong_count() > 0).count()
        })
    }
    pub fn add_child(&self, child: &Self) {
        self.0.push(
            Arc::downgrade(&child.0),
            |g, w| {
                g.children.retain(|x| x.strong_count() > 0);
                g.children.push(w);
            },
            |_| {
                child.trigger();
            },
        );
    }
    pub fn register_pgid(&self, pgid: i32) {
        if pgid > 1 {
            self.0.push(
                pgid,
                |g, p| g.pgids.push(p),
                |p| self.0.killer.kill_process_group(p),
            );
        }
    }
    pub fn register_temp_path(&self, path: PathBuf) {
        let root = self.0.temp_root.as_deref();
        self.0
            .push(path, |g, p| g.temps.push(p), |p| safe_remove_temp(root, &p));
    }
    pub fn register_revoker(&self, revoker: OutboxRevoker) {
        self.0.push(revoker, |g, r| g.revokers.push(r), |r| r());
    }
    pub fn trigger(&self) -> bool {
        self.0.trigger()
    }
}
impl Drop for AgentTreeTeardownGuard {
    fn drop(&mut self) {
        self.0.trigger();
    }
}
fn safe_remove_temp(root: Option<&Path>, path: &Path) {
    let _ = (|| -> Option<()> {
        let (root, parent, name) = (root?, path.parent()?, path.file_name()?);
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return None;
        }
        let (cr, cp) = (root.canonicalize().ok()?, parent.canonicalize().ok()?);
        cp.starts_with(&cr).then_some(())?;
        let fl = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let fd = open(&cp, fl, Mode::empty()).ok()?;
        let st = fstatat(&fd, name, AtFlags::AT_SYMLINK_NOFOLLOW).ok()?;
        if (SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT) == SFlag::S_IFREG {
            let _ = unlinkat(&fd, name, UnlinkatFlags::NoRemoveDir);
        }
        Some(())
    })();
}
