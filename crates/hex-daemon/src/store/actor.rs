use crate::{Error, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

type Job = Box<dyn FnOnce(&mut Connection) + Send>;
struct Writer {
    activity: std::sync::OnceLock<Arc<dyn Fn() + Send + Sync>>,
    path: PathBuf,
    queue: Option<mpsc::SyncSender<Job>>,
    handle: Option<thread::JoinHandle<()>>,
    pending_jobs: Arc<AtomicUsize>,
    incremental_vacuum_enabled: Arc<AtomicBool>,
    reclaim_pending: Arc<AtomicBool>,
    // Held across queue drain and join, including the last Actor clone.
    _lease: Option<Arc<crate::upgrade::Lease>>,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
#[derive(Clone)]
pub struct Actor(Arc<Writer>);
impl Actor {
    pub(crate) fn open(
        path: &Path,
        identity: [u8; 4],
        lease: Option<Arc<crate::upgrade::Lease>>,
        schema: &str,
    ) -> Result<Self> {
        let resolved = path
            .parent()
            .ok_or(Error::Invalid)?
            .canonicalize()?
            .join(path.file_name().ok_or(Error::Invalid)?);
        let mut db = Connection::open_with_flags(
            &resolved,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        // Set INCREMENTAL before WAL/DDL creates page 1 so brand-new DBs get
        // auto_vacuum == 2 at 0ms cost; legacy auto_vacuum == 0 DBs start immediately.
        let empty: bool =
            db.query_row("SELECT count(*) = 0 FROM sqlite_master", [], |r| r.get(0))?;
        if empty {
            db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
        }
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::Invalid);
        }
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF; PRAGMA cache_size=-512; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;",
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expected = i32::from_be_bytes(identity);
        let app: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match (version, app) {
            (0, 0)
                if !tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master)", [], |r| {
                    r.get::<_, bool>(0)
                })? =>
            {
                tx.pragma_update(None, "application_id", expected)?;
                tx.execute_batch(schema)?;
                tx.execute_batch("PRAGMA user_version=1")?;
            }
            (1, id) if id == expected => {}
            (0 | 2, id)
                if identity == *b"HXDB" && (id == expected || (id == 0 && version == 0)) => {}
            _ => return Err(Error::Invalid),
        }
        if identity == *b"HXDB" {
            crate::upgrade::migrate(&tx)?;
        }
        tx.commit()?;
        let auto_vacuum: i64 = db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
        let incremental_vacuum_enabled = Arc::new(AtomicBool::new(auto_vacuum == 2));
        let reclaim_pending = Arc::new(AtomicBool::new(false));
        let pending_jobs = Arc::new(AtomicUsize::new(0));
        let (queue, rx) = mpsc::sync_channel::<Job>(128);
        let handle = thread::Builder::new()
            .name("sqlite-writer".into())
            .spawn(move || {
                for job in rx {
                    job(&mut db);
                }
            })?;
        Ok(Self(Arc::new(Writer {
            activity: Default::default(),
            path: resolved,
            queue: Some(queue),
            handle: Some(handle),
            pending_jobs,
            incremental_vacuum_enabled,
            reclaim_pending,
            _lease: lease,
        })))
    }
    pub(crate) fn on_activity(&self, notify: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.0.activity.set(notify);
    }
    pub fn incremental_vacuum_enabled(&self) -> bool {
        self.0.incremental_vacuum_enabled.load(Ordering::Acquire)
    }
    pub fn set_incremental_vacuum_enabled(&self, enabled: bool) {
        self.0
            .incremental_vacuum_enabled
            .store(enabled, Ordering::Release);
    }
    pub fn is_queue_idle(&self) -> bool {
        self.0.pending_jobs.load(Ordering::Acquire) == 0
    }
    pub fn db_path(&self) -> &Path {
        &self.0.path
    }
    pub fn mark_reclaim_pending(&self) {
        self.0.reclaim_pending.store(true, Ordering::Release);
    }
    pub fn clear_reclaim_pending(&self) {
        self.0.reclaim_pending.store(false, Ordering::Release);
    }
    pub fn reclaim_pending(&self) -> bool {
        self.0.reclaim_pending.load(Ordering::Acquire)
    }
    pub fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.0.pending_jobs.fetch_add(1, Ordering::AcqRel);
        let counter = Arc::clone(&self.0.pending_jobs);
        let sent = self.0.queue.as_ref().ok_or(Error::Stopped).and_then(|q| {
            q.send(Box::new(move |db| {
                let res = f(db);
                counter.fetch_sub(1, Ordering::AcqRel);
                let _ = tx.send(res);
            }))
            .map_err(|_| Error::Stopped)
        });
        if let Err(err) = sent {
            self.0.pending_jobs.fetch_sub(1, Ordering::AcqRel);
            return Err(err);
        }
        rx.recv().map_err(|_| Error::Stopped)?
    }
    /// Best-effort wake only. Callers must retain work durably if this
    /// queue is full, or if the operation itself cannot commit.
    pub(crate) fn try_post(&self, job: impl FnOnce(&mut Connection) + Send + 'static) {
        if let Some(queue) = &self.0.queue {
            let counter = Arc::clone(&self.0.pending_jobs);
            self.0.pending_jobs.fetch_add(1, Ordering::AcqRel);
            if queue
                .try_send(Box::new(move |db| {
                    job(db);
                    counter.fetch_sub(1, Ordering::AcqRel);
                }))
                .is_err()
            {
                self.0.pending_jobs.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
    pub fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.write_transaction(move |tx| {
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
    }

    pub(crate) fn write_transaction<T: Send + 'static>(
        &self,
        f: impl FnOnce(rusqlite::Transaction<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let activity = self.0.activity.get().cloned();
        self.call(move |db| {
            let before = db.total_changes();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = f(tx)?;
            if db.total_changes() != before
                && let Some(notify) = activity
            {
                notify();
            }
            Ok(value)
        })
    }
}
