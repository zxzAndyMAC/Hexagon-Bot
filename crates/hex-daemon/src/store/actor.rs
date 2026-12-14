use crate::{Error, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::{
    path::Path,
    sync::{Arc, mpsc},
    thread,
};

type Job = Box<dyn FnOnce(&mut Connection) + Send>;
struct Writer {
    queue: Option<mpsc::SyncSender<Job>>,
    handle: Option<thread::JoinHandle<()>>,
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
pub(crate) struct Actor(Arc<Writer>);
impl Actor {
    pub fn open(
        path: &Path,
        identity: [u8; 4],
        lease: Option<Arc<crate::upgrade::Lease>>,
        schema: &str,
    ) -> Result<Self> {
        let mut db = Connection::open_with_flags(
            path.parent()
                .ok_or(Error::Invalid)?
                .canonicalize()?
                .join(path.file_name().ok_or(Error::Invalid)?),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::Invalid);
        }
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;",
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
        let (queue, rx) = mpsc::sync_channel::<Job>(128);
        let handle = thread::Builder::new()
            .name("sqlite-writer".into())
            .spawn(move || {
                for job in rx {
                    job(&mut db)
                }
            })?;
        Ok(Self(Arc::new(Writer {
            queue: Some(queue),
            handle: Some(handle),
            _lease: lease,
        })))
    }
    pub fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.0
            .queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .send(Box::new(move |db| {
                let _ = tx.send(f(db));
            }))
            .map_err(|_| Error::Stopped)?;
        rx.recv().map_err(|_| Error::Stopped)?
    }
    /// Best-effort wake only. Callers must retain work durably if this
    /// queue is full, or if the operation itself cannot commit.
    pub(crate) fn try_post(&self, job: impl FnOnce(&mut Connection) + Send + 'static) {
        if let Some(queue) = &self.0.queue {
            let _ = queue.try_send(Box::new(job));
        }
    }
    pub fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
    }
}
