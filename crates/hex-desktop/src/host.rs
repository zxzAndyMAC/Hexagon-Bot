use crate::{
    Result, denied, unavailable,
    wire::{self, Peer, metadata},
};
use hex_protocol::{
    ClientFrame, ErrorCode, ExecutionHostId, PROTOCOL_VERSION, ProtocolError, ServerFrame,
};
use nix::unistd::geteuid;
use std::{
    fs::{self, DirBuilder, File},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    net::UnixStream,
    sync::Mutex,
    time::{sleep, timeout},
};

pub struct Host {
    home: PathBuf,
    binary: PathBuf,
    managed: Mutex<Option<Managed>>,
    closing: AtomicBool,
    // Only published after mutual authentication and a matching Pong.
    pub ready: tokio::sync::watch::Sender<Option<Arc<Peer>>>,
}

struct Managed {
    child: Child,
    #[cfg(test)]
    phases: [Duration; 5],
    peer: Arc<Peer>,
}

// Cancellation or failed bootstrap must not orphan a child. Never signal a PID
// obtained from the filesystem or from peer credentials.
impl Drop for Managed {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn trusted_binary(binary: &Path) -> Result<&Path> {
    let dir = binary.parent().ok_or_else(denied)?;
    if !binary.is_absolute() {
        return Err(denied());
    }
    for path in [dir, binary] {
        let m = fs::symlink_metadata(path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => unavailable(),
            _ => denied(),
        })?;
        if m.is_symlink()
            || (m.uid() != 0 && m.uid() != geteuid().as_raw())
            || m.mode() & 0o6022 != 0
            || (path == binary && (!m.is_file() || m.mode() & 0o111 == 0))
        {
            return Err(denied());
        }
    }
    if binary.canonicalize().map_err(|_| denied())? != binary {
        return Err(denied());
    }
    Ok(dir)
}

fn prepare(home: &Path) -> Result<PathBuf> {
    if !home.is_absolute()
        || home.canonicalize().map_err(|_| denied())? != home
        || !metadata(home)?.is_some_and(|m| m.is_dir() && m.mode() & 0o022 == 0)
    {
        return Err(denied());
    }
    let mut path = home.to_owned();
    for name in [".hexagon", "v2", "run"] {
        path.push(name);
        match DirBuilder::new().mode(0o700).create(&path) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(denied()),
            _ => {}
        }
        let dir = metadata(&path)?.ok_or_else(denied)?;
        if !dir.is_dir() || dir.mode() & 0o022 != 0 {
            return Err(denied());
        }
    }
    Ok(path)
}

async fn vacant(run: &Path) -> Result<()> {
    let existing = wire::endpoint(run)?.is_some();
    let lock = run.join("daemon.lock");
    let external =
        || ProtocolError::new(ErrorCode::Unauthorized, "Unmanaged daemon; no session key");
    if let Some(m) = metadata(&lock)? {
        if !m.is_file() || m.nlink() != 1 {
            return Err(denied());
        }
        // Probe without waiting. The daemon itself arbitrates racing launches.
        let file = File::open(lock).map_err(|_| denied())?;
        file.try_lock().map_err(|_| external())?;
    }
    if existing {
        match timeout(wire::LIMIT, UnixStream::connect(run.join("daemon.sock"))).await {
            Ok(Err(e)) if e.kind() == ErrorKind::ConnectionRefused => (),
            _ => return Err(external()),
        }
    }
    Ok(())
}

impl Host {
    pub fn new(home: PathBuf, binary: PathBuf) -> Self {
        Self {
            home,
            binary,
            managed: Mutex::new(None),
            closing: AtomicBool::new(false),
            ready: tokio::sync::watch::channel(None).0,
        }
    }

    async fn launch(&self) -> Result<Managed> {
        #[cfg(test)]
        let start = Instant::now();
        let run = prepare(&self.home)?;
        vacant(&run).await?;
        let dir = trusted_binary(&self.binary)?;
        let seal = if crate::trust::EMBEDDED || !cfg!(debug_assertions) {
            Some(crate::trust::bundled(
                &self.binary,
                option_env!("HEX_BUNDLED_DAEMON_SHA256"),
            )?)
        } else {
            None
        };
        let key = wire::random()?;
        #[cfg(test)]
        let spawning = Instant::now();
        let child = Command::new(&self.binary)
            .arg(&run)
            .current_dir(dir)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        let peer = Arc::new(Peer {
            run,
            pid: child.id(),
            key,
        });
        let mut owned = Managed {
            child,
            peer,
            #[cfg(test)]
            phases: [Duration::ZERO; 5],
        };
        if let Some(seal) = seal {
            seal.check(&self.binary)?;
        }
        #[cfg(test)]
        let spawned = Instant::now();
        owned
            .child
            .stdin
            .take()
            .ok_or_else(unavailable)?
            .write_all(owned.peer.key.as_ref())
            .map_err(|_| unavailable())?;
        loop {
            if self.closing.load(Ordering::Acquire)
                || owned.child.try_wait().map_err(|_| unavailable())?.is_some()
            {
                return Err(unavailable());
            }
            // Socket bind can precede chmod. Never connect until all checks pass.
            if let Ok(Some(_)) = wire::endpoint(&owned.peer.run) {
                #[cfg(test)]
                let connecting = Instant::now();
                match owned.peer.connect().await {
                    Ok(mut io) => {
                        #[cfg(test)]
                        let connected = Instant::now();
                        ping_on(&mut io).await?;
                        #[cfg(test)]
                        {
                            owned.phases = [
                                spawning - start,
                                spawned - spawning,
                                connecting - spawned,
                                connected - connecting,
                                connected.elapsed(),
                            ];
                        }
                        return Ok(owned);
                    }
                    Err(e) if e.code == ErrorCode::BackendUnavailable => (),
                    Err(e) => return Err(e),
                }
            }
            sleep(Duration::from_micros(100)).await;
        }
    }

    // Only creation/reaping is serialized. No RPC or stream holds this lock.
    pub async fn peer(&self) -> Result<Arc<Peer>> {
        let mut slot = self.managed.lock().await;
        if self.closing.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        if let Some(m) = slot.as_mut()
            && m.child.try_wait().map_err(|_| unavailable())?.is_none()
        {
            return Ok(m.peer.clone());
        }
        *slot = None;
        self.ready.send_replace(None);
        let managed = timeout(wire::LIMIT, self.launch())
            .await
            .map_err(|_| unavailable())??;
        if self.closing.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let peer = managed.peer.clone();
        *slot = Some(managed);
        self.ready.send_replace(Some(peer.clone()));
        Ok(peer)
    }

    #[cfg(test)]
    pub async fn phases(&self) -> Option<[Duration; 5]> {
        self.managed.lock().await.as_ref().map(|m| m.phases)
    }

    // Transport failures do not prove inactivity. Release only on process exit.
    pub fn reap(&self) {
        if let Ok(mut slot) = self.managed.try_lock()
            && let Some(m) = slot.as_mut()
            && matches!(m.child.try_wait(), Ok(Some(_)))
        {
            *slot = None;
            self.ready.send_replace(None);
        }
    }

    pub async fn stop(&self) -> Result<()> {
        self.closing.store(true, Ordering::Release);
        let managed = self.managed.lock().await.take();
        self.ready.send_replace(None);
        let Some(mut managed) = managed else {
            return Ok(());
        };
        if managed
            .child
            .try_wait()
            .map_err(|_| unavailable())?
            .is_some()
        {
            return Ok(());
        }
        timeout(wire::LIMIT, async {
            wire::shutdown(&managed.peer).await?;
            while managed
                .child
                .try_wait()
                .map_err(|_| unavailable())?
                .is_none()
            {
                sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| unavailable())?
    }
}

pub async fn ping(peer: &Peer) -> Result<Duration> {
    let mut io = peer.connect().await?;
    ping_on(&mut io).await
}

pub async fn ping_on(io: &mut UnixStream) -> Result<Duration> {
    let seq = getrandom::u32().map_err(|_| denied())?;
    let start = Instant::now();
    wire::send(io, &ClientFrame::Ping { seq }).await?;
    let reply = timeout(wire::LIMIT, wire::receive(io))
        .await
        .map_err(|_| unavailable())??;
    match reply {
        ServerFrame::Pong {
            seq: echo,
            protocol_version: PROTOCOL_VERSION,
            host: ExecutionHostId::LocalHost,
            ..
        } if echo == seq => Ok(start.elapsed()),
        ServerFrame::Pong {
            protocol_version, ..
        } if protocol_version != PROTOCOL_VERSION => Err(ProtocolError::new(
            ErrorCode::ProtocolVersionMismatch,
            "Unexpected daemon version",
        )),
        _ => Err(crate::invalid()),
    }
}
