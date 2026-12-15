//! Pull-driven terminal. Status and shell markers are untrusted display data only.
mod decode;
mod screen;
use crate::{
    Error, Result,
    auth::{AuthGate, Op, Session},
    platform::{Permit, RunRef, StopReport},
    store::Store,
};
pub use decode::*;
use nix::{
    fcntl::{FcntlArg, FdFlag, OFlag, fcntl},
    pty::openpty,
    sys::termios::{self, LocalFlags, SetArg},
};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Write},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Master = Arc<Mutex<Option<File>>>;
pub struct Input(std::sync::Weak<Mutex<Option<File>>>);
impl Input {
    pub(crate) fn resize(&self, size: hex_protocol::PtyDimensions) -> Result<()> {
        let owner = self.0.upgrade().ok_or(Error::Stopped)?;
        let fd = owner
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_clone()?;
        // nix has no safe TIOCSWINSZ wrapper. Use the system utility on a
        // duplicate master, never a path or a command supplied by the shell.
        let status = Command::new("/bin/stty")
            .env_clear()
            .args([
                "rows",
                &size.rows.to_string(),
                "cols",
                &size.cols.to_string(),
            ])
            .stdin(fd)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::Stopped)
        }
    }
    /// Independent O_NONBLOCK lane. Never queues input for later delivery.
    pub fn send(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > 512 {
            return Err(Error::Invalid);
        }
        let owner = self.0.upgrade().ok_or(Error::Stopped)?;
        let mut fd = owner.lock().map_err(|_| Error::Stopped)?;
        let n = fd.as_mut().ok_or(Error::Stopped)?.write(bytes)?;
        if n != bytes.len() {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }
}

pub struct RestoredReadonly {
    pub text: String,
}
fn history(store: &Store) -> Result<rusqlite::Connection> {
    use rusqlite::OpenFlags as F;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let root = crate::upgrade::data_root(&store.root);
    let parent = root.symlink_metadata()?;
    let uid = nix::unistd::geteuid().as_raw();
    if !parent.is_dir() || parent.uid() != uid || parent.mode() & 0o7777 != 0o700 {
        return Err(Error::Denied);
    }
    let path = root.canonicalize()?.join("terminal.sqlite");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.uid() != uid || m.mode() & 0o7777 != 0o600 {
        return Err(Error::Denied);
    }
    let db = rusqlite::Connection::open_with_flags(
        &path,
        F::SQLITE_OPEN_READ_WRITE | F::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(500))?;
    let opened = path.symlink_metadata()?;
    if (m.dev(), m.ino()) != (opened.dev(), opened.ino()) {
        return Err(Error::Denied);
    }
    if db.query_row("SELECT count(*) = 0 FROM sqlite_master", [], |r| {
        r.get::<_, bool>(0)
    })? {
        db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
    }
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
    )?;
    if db.query_row("PRAGMA trusted_schema", [], |r| r.get::<_, bool>(0))?
        || db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))? != "wal"
        || db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))? != 2
    {
        return Err(Error::Denied);
    }
    db.execute_batch("CREATE TABLE IF NOT EXISTS tails(id BLOB PRIMARY KEY, text TEXT NOT NULL CHECK(length(CAST(text AS BLOB))<=65536));")?;
    Ok(db)
}
impl RestoredReadonly {
    pub fn load(
        store: &Store,
        gate: &AuthGate,
        s: &Session,
        id: Uuid,
        permit: Permit,
    ) -> Result<Self> {
        gate.consume(s, id, Op::Read, permit)?;
        let text =
            history(store)?.query_row("SELECT text FROM tails WHERE id=?", [id], |r| r.get(0))?;
        Ok(Self { text })
    }
}
#[derive(Default)]
struct Scroll {
    line: Vec<u8>,
    rows: VecDeque<String>,
    size: usize,
    overflow: bool,
}
impl Scroll {
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            match b {
                b'\n' => {
                    if !self.overflow
                        && let Ok(line) = std::str::from_utf8(&self.line)
                        && crate::memory::validate(line).is_ok()
                    {
                        self.size += line.len() + 1;
                        self.rows.push_back(line.to_owned());
                        while self.size > 65536 || self.rows.len() > 1024 {
                            if let Some(old) = self.rows.pop_front() {
                                self.size -= old.len() + 1
                            }
                        }
                    }
                    self.line.clear();
                    self.overflow = false;
                }
                b'\r' => {}
                _ if self.line.len() < 8192 => self.line.push(b),
                _ => self.overflow = true,
            }
        }
    }
    fn snapshot(&self) -> String {
        self.rows.iter().fold(String::new(), |mut a, l| {
            a.push_str(l);
            a.push('\n');
            a
        })
    }
}
struct Writer {
    tx: mpsc::SyncSender<String>,
    join: thread::JoinHandle<Result<()>>,
}
impl Writer {
    fn start(store: &Store, id: Uuid) -> Result<Self> {
        let mut db = history(store)?;
        let (tx, rx) = mpsc::sync_channel::<String>(1);
        let join = thread::Builder::new()
            .name("terminal-history".into())
            .spawn(move || {
                for text in rx {
                    let t =
                        db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    t.execute(
                        "INSERT OR REPLACE INTO tails VALUES(?,?)",
                        rusqlite::params![id, text],
                    )?;
                    t.execute(
                        "DELETE FROM tails WHERE rowid NOT IN
     (SELECT rowid FROM tails ORDER BY rowid DESC LIMIT 64)",
                        [],
                    )?;
                    t.commit()?;
                }
                Ok(())
            })?;
        Ok(Self { tx, join })
    }
}
pub struct Terminal {
    run: RunRef,
    master: Master,
    decoder: Decoder,
    born: Instant,
    probe: Option<Instant>,
    scroll: Scroll,
    writer: Option<Writer>,
    saved: Instant,
    statuses: HashMap<String, Status>,
    updated: Option<Instant>,
}
impl Terminal {
    pub fn open(
        store: &Store,
        gate: &AuthGate,
        s: &Session,
        id: Uuid,
        permit: Permit,
    ) -> Result<Self> {
        gate.consume(s, id, Op::Run, permit)?;
        Self::launch(
            std::path::Path::new("/"),
            None,
            Some(Writer::start(store, id)?),
        )
    }
    pub(crate) fn managed(
        cwd: &std::path::Path,
        size: hex_protocol::PtyDimensions,
    ) -> Result<Self> {
        // The authenticated wire owns a bounded, memory-only ring. No second
        // SQLite writer, scrollback on disk, or restored process identity.
        Self::launch(
            cwd,
            Some(nix::pty::Winsize {
                ws_col: size.cols,
                ws_row: size.rows,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
            None,
        )
    }
    fn launch(
        cwd: &std::path::Path,
        size: Option<nix::pty::Winsize>,
        writer: Option<Writer>,
    ) -> Result<Self> {
        let p = openpty(size.as_ref(), None).map_err(|_| Error::Denied)?;
        for fd in [&p.master, &p.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(|_| Error::Denied)?;
        }
        fcntl(&p.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Denied)?;
        let mut attrs = termios::tcgetattr(&p.slave).map_err(|_| Error::Denied)?;
        attrs
            .local_flags
            .remove(LocalFlags::ECHO | LocalFlags::ECHONL);
        termios::tcsetattr(&p.slave, SetArg::TCSANOW, &attrs).map_err(|_| Error::Denied)?;
        let mut cmd = Command::new("/bin/sh");
        // An interactive shell splits background jobs into new process
        // groups. Script mode keeps ordinary descendants in our owned PGID.
        cmd.arg("/dev/stdin")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("PS1", "")
            .env("PS2", "")
            .current_dir(cwd)
            .stdin(p.slave.try_clone()?)
            .stdout(p.slave.try_clone()?)
            .stderr(p.slave);
        let run = RunRef::launch(&mut cmd, true)?;
        Ok(Self {
            run,
            master: Arc::new(Mutex::new(Some(p.master.into()))),
            decoder: Default::default(),
            born: Instant::now(),
            probe: None,
            scroll: Default::default(),
            writer,
            saved: Instant::now(),
            statuses: Default::default(),
            updated: None,
        })
    }
    pub fn input(&self) -> Result<Input> {
        Ok(Input(Arc::downgrade(&self.master)))
    }
    /// Each pull grants at most 64 KiB. No reader, no credits, no queue.
    pub(crate) fn wire_offsets(&self) -> &[usize] {
        &self.decoder.offsets
    }
    pub fn next_frame(&mut self, wait: Duration) -> Result<Option<Frame>> {
        let mut fd = self
            .master
            .lock()
            .map_err(|_| Error::Stopped)?
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_clone()?;
        // Reserve room for up to three carried UTF-8 bytes.
        let mut buf = [0; 65533];
        let mut n = match crate::platform::ready(
            &fd,
            nix::poll::PollFlags::POLLIN,
            Instant::now().checked_add(wait).ok_or(Error::Invalid)?,
        ) {
            Err(Error::Eof) => 0,
            e => {
                e?;
                fd.read(&mut buf)?
            }
        };
        if n == 0 {
            self.stop()?;
            return Ok(None);
        }
        // Coalesce burst writes within a 10ms / 65,533 B micro-window without holding `master`.
        let burst_deadline = Instant::now() + Duration::from_millis(10);
        while n < buf.len() && Instant::now() < burst_deadline {
            match crate::platform::ready(&fd, nix::poll::PollFlags::POLLIN, burst_deadline) {
                Ok(()) => match fd.read(&mut buf[n..]) {
                    Ok(0) => break,
                    Ok(read) => n += read,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                },
                Err(Error::Timeout | Error::Eof) => break,
                Err(_) => break,
            }
        }
        let mut frame = self.decoder.parse(
            &buf[..n],
            hex_core::LogicalTime::new(self.born.elapsed().as_millis() as u64),
            self.writer.is_none(),
        );
        self.scroll.push(&frame.text);
        if self.saved.elapsed() >= Duration::from_millis(500)
            && let Some(w) = &self.writer
        {
            let _ = w.tx.try_send(self.scroll.snapshot());
            self.saved = Instant::now();
        }
        let mut commands = vec![];
        for e in frame.events {
            match e {
                Event::Probe
                    if self
                        .probe
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) =>
                {
                    // Never inject terminal replies into a canonical shell
                    // command line. A probe consumer switches to raw input.
                    let Ok(attrs) = termios::tcgetattr(&fd) else {
                        continue;
                    };
                    if attrs
                        .local_flags
                        .intersects(LocalFlags::ICANON | LocalFlags::ECHO)
                    {
                        continue;
                    }
                    self.probe = Some(Instant::now());
                    self.input()?.send(b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\")?;
                }
                Event::Status(_) if self.writer.is_none() => commands.push(e),
                Event::Status(s) => {
                    if s.state == "clear" {
                        self.statuses.remove(&s.id);
                    } else if self.statuses.len() < 32 || self.statuses.contains_key(&s.id) {
                        self.statuses.insert(s.id.clone(), s);
                    }
                }
                Event::Finished(_) => commands.push(e),
                _ => {}
            }
        }
        frame.events = commands;
        Ok(Some(frame))
    }
    pub fn statuses(&mut self) -> Option<&HashMap<String, Status>> {
        if self
            .updated
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return None;
        }
        self.updated = Some(Instant::now());
        Some(&self.statuses)
    }
    pub fn stop(&mut self) -> Result<StopReport> {
        self.statuses.clear();
        let report = self.run.stop();
        self.master.lock().map_err(|_| Error::Stopped)?.take();
        if let Some(w) = self.writer.take() {
            self.scroll.push(b"\n");
            let _ = w.tx.send(self.scroll.snapshot());
            drop(w.tx);
            w.join.join().map_err(|_| Error::Stopped)??;
        }
        Ok(report)
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
