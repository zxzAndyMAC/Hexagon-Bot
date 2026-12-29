use crate::{
    Result, denied,
    monitor::{Driver, Feed},
    unavailable,
    wire::{self, Peer, metadata},
};
use hex_protocol::{
    ClientFrame, ErrorCode, ExecutionHostId, PROTOCOL_VERSION, ProtocolError, SafeU64, ServerFrame,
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
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    net::UnixStream,
    sync::{Mutex, watch},
    time::{sleep, timeout},
};

// Newly staged executables can take longer than one RPC to expose a socket.
// Authentication, Feed::open and each RPC still have their own deadlines.
const COLD_START: Duration = Duration::from_secs(10);
pub(crate) const IDLE_REAP_INTERVAL: Duration = Duration::from_secs(1);

pub struct Host {
    pub(crate) app: std::sync::OnceLock<std::sync::Weak<tauri::AppHandle>>,
    driver: Driver,
    pub(crate) provider: Option<crate::composer::Provider>,
    pub shell: crate::shell_env::Shell,
    home: PathBuf,
    binary: PathBuf,
    managed: Mutex<Option<Managed>>,
    closing: watch::Sender<bool>,
    suspended: AtomicBool,
    initialized: AtomicBool,
    peer_generation: AtomicU64,
    wake: Arc<crate::wake_monitor::WakeMonitor>,
    // Published after mutual proof, version/epoch checks and the first global event.
    pub ready: tokio::sync::watch::Sender<Option<Arc<Peer>>>,
}

struct Managed {
    child: Child,
    port: Option<crate::composer::Port>,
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

#[cfg(test)]
pub(crate) fn search_path(home: &Path) -> Result<std::ffi::OsString> {
    crate::shell_env::search_path(home, Instant::now() + wire::LIMIT)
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

const INSTANCE_BUSY: &str =
    "Hexagon is already running in another instance. Quit it before opening this version.";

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
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                let code = if existing {
                    ErrorCode::Conflict
                } else {
                    ErrorCode::Unauthorized
                };
                return Err(ProtocolError::new(code, INSTANCE_BUSY));
            }
            Err(_) => return Err(external()),
        }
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
    #[cfg(test)]
    pub fn new(home: PathBuf, binary: PathBuf) -> Self {
        Self::with_driver(home, binary, Arc::new(|_| {}))
    }

    pub fn with_driver(home: PathBuf, binary: PathBuf, driver: Driver) -> Self {
        Self {
            app: Default::default(),
            driver,
            shell: Default::default(),
            provider: None,
            home,
            binary,
            managed: Mutex::new(None),
            closing: watch::channel(false).0,
            suspended: AtomicBool::new(false),
            initialized: AtomicBool::new(false),
            peer_generation: AtomicU64::new(0),
            wake: Arc::new(crate::wake_monitor::WakeMonitor::new()),
            ready: tokio::sync::watch::channel(None).0,
        }
    }

    pub fn wake_monitor(&self) -> &Arc<crate::wake_monitor::WakeMonitor> {
        &self.wake
    }

    pub fn closing_receiver(&self) -> watch::Receiver<bool> {
        self.closing.subscribe()
    }

    /// Immediately dispatches the private authenticated UDS `ZeroSecretLeases` frame
    /// to `hex-daemon` on macOS sleep or screen-lock (0 WebView involvement).
    pub async fn dispatch_zero_secret_leases(
        &self,
        reason: hex_protocol::SecretLeaseZeroizeReason,
    ) -> Result<()> {
        let peer = self.current()?;
        crate::wake_monitor::send_zero_secret_leases(&peer, reason).await
    }

    #[cfg(test)]
    pub fn notify_system_wake(&self) -> u64 {
        self.wake.record_wake()
    }

    async fn launch(&self) -> Result<(Managed, UnixStream)> {
        #[cfg(test)]
        let start = Instant::now();
        let run = prepare(&self.home)?;
        if let Err(error) = vacant(&run).await {
            #[cfg(target_os = "macos")]
            if error.message == INSTANCE_BUSY
                && let Some(app) = self.app.get().and_then(std::sync::Weak::upgrade)
            {
                static SHOWN: std::sync::Once = std::sync::Once::new();
                SHOWN.call_once(|| {
                    let message = error.message.clone();
                    let _ = app.run_on_main_thread(move || {
                        rfd::MessageDialog::new()
                            .set_title("Hexagon")
                            .set_description(message)
                            .show();
                    });
                });
            }
            return Err(error);
        }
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
        let mut command = Command::new(&self.binary);
        command.arg(&run);
        let adapter = if let Some(provider) = &self.provider {
            let (socket, stdin) = crate::composer::pair()?;
            command.arg("--local-composer-v1").stdin(stdin);
            Some((socket, provider.clone()))
        } else {
            // The managed run entry restores only daemon-authorized routes.
            // --live-v1 would opt into the older, separate Keychain policy.
            command.stdin(Stdio::piped());
            None
        };
        let child = command
            .current_dir(dir)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.shell.path(&self.home).await?)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;
        drop(command);
        let peer = Arc::new(Peer::new(run, child.id(), key));
        let mut owned = Managed {
            child,
            port: None,
            peer,
            #[cfg(test)]
            phases: [Duration::ZERO; 5],
        };
        if let Some(seal) = seal {
            seal.check(&self.binary)?;
        }
        #[cfg(test)]
        let spawned = Instant::now();
        if let Some((socket, provider)) = adapter {
            owned.port = Some(crate::composer::connect(socket, &owned.peer.key, provider).await?);
        } else {
            owned
                .child
                .stdin
                .take()
                .ok_or_else(unavailable)?
                .write_all(owned.peer.key.as_ref())
                .map_err(|_| unavailable())?;
        }
        let mut backoff = [2, 4, 8].into_iter();
        loop {
            if *self.closing.borrow()
                || owned.child.try_wait().map_err(|_| unavailable())?.is_some()
            {
                return Err(unavailable());
            }
            // Socket bind can precede chmod. Never connect until all checks pass.
            if let Ok(Some(_)) = wire::endpoint(&owned.peer.run) {
                #[cfg(test)]
                let connecting = Instant::now();
                match owned.peer.connect().await {
                    Ok(io) => {
                        #[cfg(test)]
                        let connected = Instant::now();
                        #[cfg(test)]
                        {
                            owned.phases = [
                                spawning - start,
                                spawned - spawning,
                                connecting - spawned,
                                connected - connecting,
                                Duration::ZERO,
                            ];
                        }
                        return Ok((owned, io));
                    }
                    Err(e) if e.code == ErrorCode::BackendUnavailable => (),
                    Err(e) => return Err(e),
                }
            }
            sleep(Duration::from_millis(backoff.next().unwrap_or(20))).await;
        }
    }

    async fn bootstrap(&self) -> Result<(Managed, Feed)> {
        let (mut owned, io) = self.launch().await?;
        #[cfg(test)]
        let connected = Instant::now();
        let (epoch, feed) = Feed::open(io).await?;
        Arc::get_mut(&mut owned.peer).ok_or_else(unavailable)?.epoch = epoch;
        #[cfg(test)]
        {
            owned.phases[4] = connected.elapsed();
        }
        Ok((owned, feed))
    }

    // Test the typed lanes against an incomplete offline sidecar without
    // publishing a ready generation or enabling application commands.
    #[cfg(test)]
    pub async fn sample(&self) -> Result<Arc<Peer>> {
        let (mut owned, mut io) = timeout(COLD_START, self.launch())
            .await
            .map_err(|_| unavailable())??;
        let (_, epoch) = ping_on(&mut io).await?;
        Arc::get_mut(&mut owned.peer).ok_or_else(unavailable)?.epoch = epoch;
        let peer = owned.peer.clone();
        *self.managed.lock().await = Some(owned);
        Ok(peer)
    }

    // Only creation/reaping is serialized. No RPC or stream holds this lock.
    pub async fn peer(&self) -> Result<Arc<Peer>> {
        let mut slot = self.managed.lock().await;
        if *self.closing.borrow() || self.suspended.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let feed = if let Some(m) = slot.as_mut()
            && m.child.try_wait().map_err(|_| unavailable())?.is_none()
        {
            if m.peer.live() {
                return Ok(m.peer.clone());
            }
            // Same owned child, new proof, local generation and subscription.
            self.publish_peer(None);
            let mut next = Peer::new(m.peer.run.clone(), m.peer.pid, m.peer.key.clone());
            let (epoch, feed) = Feed::open(next.connect().await?).await?;
            next.epoch = epoch;
            m.peer = Arc::new(next);
            feed
        } else {
            if let Some(old) = slot.take() {
                old.peer.end(wire::End::Lost);
            }
            self.publish_peer(None);
            let (managed, feed) = timeout(COLD_START, self.bootstrap())
                .await
                .map_err(|_| unavailable())??;
            *slot = Some(managed);
            feed
        };
        if *self.closing.borrow() || self.suspended.load(Ordering::Acquire) {
            *slot = None;
            return Err(unavailable());
        }
        let peer = slot.as_ref().ok_or_else(unavailable)?.peer.clone();
        self.initialized.store(true, Ordering::Release);
        self.publish_peer(Some(peer.clone()));
        drop(tokio::spawn(feed.follow(peer.clone(), self.driver.clone())));
        Ok(peer)
    }

    pub async fn bound(&self) -> Result<Arc<Peer>> {
        let ready = self.ready.borrow().clone();
        match ready {
            Some(peer) if peer.live() => Ok(peer),
            // Only the first launch may be joined. Never queue an earlier
            // generation's UI request across a reconnect.
            None if !self.initialized.load(Ordering::Acquire) => self.peer().await,
            _ => Err(unavailable()),
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    fn publish_peer(&self, peer: Option<Arc<Peer>>) {
        // Publish the new gesture fence under the watch writer lock.
        self.ready.send_modify(|slot| {
            *slot = peer;
            self.peer_generation.fetch_add(1, Ordering::Release);
        });
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn peer_generation(&self) -> u64 {
        self.peer_generation.load(Ordering::Acquire)
    }

    pub fn current(&self) -> Result<Arc<Peer>> {
        self.ready
            .borrow()
            .clone()
            .filter(|p| p.live())
            .ok_or_else(unavailable)
    }

    pub async fn supervise(&self) {
        let mut shutdown = self.closing.subscribe();
        tokio::select! {
            biased;
            _ = shutdown.wait_for(|closing|*closing) => (),
            _ = self.reconnect_loop() => (),
        }
    }

    async fn wake_race_peer(&self, existing: &Arc<Peer>) {
        if *self.closing.borrow() || self.suspended.load(Ordering::Acquire) {
            return;
        }
        let outcome = crate::wake_monitor::race_wake_reconnect(
            async { ping(existing).await.is_ok() },
            async {
                let mut next = Peer::new(existing.run.clone(), existing.pid, existing.key.clone());
                let io = next.connect().await.ok()?;
                let (epoch, feed) = Feed::open(io).await.ok()?;
                next.epoch = epoch;
                Some((Arc::new(next), feed))
            },
            crate::wake_monitor::WAKE_RACE_WINDOW,
        )
        .await;
        match outcome {
            crate::wake_monitor::WakeRaceOutcome::KeptExisting => {}
            crate::wake_monitor::WakeRaceOutcome::Replaced((fresh, feed)) => {
                let mut slot = self.managed.lock().await;
                if *self.closing.borrow() || self.suspended.load(Ordering::Acquire) {
                    fresh.end(wire::End::Shutdown);
                    return;
                }
                if let Some(m) = slot.as_mut()
                    && Arc::ptr_eq(&m.peer, existing)
                {
                    let old = std::mem::replace(&mut m.peer, fresh.clone());
                    old.end(wire::End::Lost);
                    self.publish_peer(Some(fresh.clone()));
                    drop(tokio::spawn(feed.follow(fresh, self.driver.clone())));
                } else {
                    fresh.end(wire::End::Lost);
                }
            }
            crate::wake_monitor::WakeRaceOutcome::BothFailed => {
                existing.end(wire::End::Lost);
                self.reap();
            }
        }
    }

    async fn reconnect_loop(&self) {
        let mut delay = 50;
        let wake_notify = self.wake.notify_handle();
        let mut last_seen_wake_epoch = self.wake.current_epoch();
        loop {
            if let Ok(peer) = self.peer().await {
                let since = Instant::now();
                loop {
                    let current_wake = self.wake.current_epoch();
                    if current_wake > last_seen_wake_epoch {
                        last_seen_wake_epoch = current_wake;
                        self.wake_race_peer(&peer).await;
                        if !peer.live() {
                            break;
                        }
                        continue;
                    }
                    tokio::select! {
                        _ = peer.ended() => break,
                        _ = wake_notify.notified() => {
                            last_seen_wake_epoch = self.wake.current_epoch();
                            self.wake_race_peer(&peer).await;
                            if !peer.live() {
                                break;
                            }
                        }
                        _ = sleep(IDLE_REAP_INTERVAL) => self.reap(),
                    }
                }
                if since.elapsed() >= wire::LIMIT {
                    delay = 50;
                }
                // P2-1: If wake_race_peer already installed a healthy live replacement peer,
                // loop immediately without paying a redundant backoff sleep.
                if self.ready.borrow().as_ref().is_some_and(|p| p.live()) {
                    delay = 50;
                    continue;
                }
            }
            let current_wake = self.wake.current_epoch();
            if current_wake > last_seen_wake_epoch {
                last_seen_wake_epoch = current_wake;
                delay = 50;
                continue;
            }
            tokio::select! {
                _ = sleep(Duration::from_millis(delay)) => {
                    delay = (delay * 2).min(3200);
                }
                _ = wake_notify.notified() => {
                    last_seen_wake_epoch = self.wake.current_epoch();
                    delay = 50;
                }
            }
        }
    }

    // A controllable child exercises ownership/reaping with an independent
    // same-process mock UDS. Its PID is never used as a socket credential.
    #[cfg(test)]
    pub async fn test_child(&self, peer: Arc<Peer>) -> std::io::Result<std::process::ChildStdin> {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("child stdin"))?;
        *self.managed.lock().await = Some(Managed {
            child,
            port: None,
            peer: peer.clone(),
            phases: [Duration::ZERO; 5],
        });
        self.publish_peer(Some(peer));
        Ok(input)
    }

    #[cfg(test)]
    pub async fn phases(&self) -> Option<[Duration; 5]> {
        self.managed.lock().await.as_ref().map(|m| m.phases)
    }

    pub fn reap(&self) {
        if let Ok(mut slot) = self.managed.try_lock()
            && let Some(m) = slot.as_mut()
            && matches!(m.child.try_wait(), Ok(Some(_)))
        {
            m.peer.end(wire::End::Lost);
            *slot = None;
            self.publish_peer(None);
        }
    }

    pub fn begin_close(&self) {
        self.closing.send_replace(true);
        if let Some(peer) = self.ready.borrow().as_ref() {
            peer.end(wire::End::Shutdown);
        }
    }
    /// Non-terminal graceful daemon restart: shuts down the old daemon (`wire::shutdown`),
    /// re-verifies `HEX_BUNDLED_DAEMON_SHA256`, mints a fresh 256-bit RAM session key,
    /// launches a new daemon, and attaches a new `Feed` without closing the desktop window.
    pub async fn restart(&self) -> Result<Arc<Peer>> {
        let mut slot = self.managed.lock().await;
        if *self.closing.borrow() {
            return Err(unavailable());
        }
        self.suspended.store(false, Ordering::Release);
        self.publish_peer(None);
        if let Some(mut old) = slot.take() {
            old.peer.end(wire::End::Shutdown);
            if matches!(old.child.try_wait(), Ok(None)) {
                let _ = timeout(wire::LIMIT, async {
                    let _ = wire::shutdown(&old.peer).await;
                    while matches!(old.child.try_wait(), Ok(None)) {
                        sleep(Duration::from_millis(5)).await;
                    }
                })
                .await;
            }
            // Drop guarantees child kill+wait if graceful shutdown timed out.
            drop(old);
        }
        if *self.closing.borrow() {
            return Err(unavailable());
        }
        let (managed, feed) = timeout(COLD_START, self.bootstrap())
            .await
            .map_err(|_| unavailable())??;
        if *self.closing.borrow() {
            return Err(unavailable());
        }
        let peer = managed.peer.clone();
        *slot = Some(managed);
        self.initialized.store(true, Ordering::Release);
        self.publish_peer(Some(peer.clone()));
        drop(tokio::spawn(feed.follow(peer.clone(), self.driver.clone())));
        Ok(peer)
    }

    #[cfg(test)]
    pub fn is_suspended(&self) -> bool {
        self.suspended.load(Ordering::Acquire)
    }

    /// Non-terminal graceful daemon suspension for hot-upgrade bundle swap: marks `suspended`
    /// before shutting down the managed daemon to block `reconnect_loop()` from respawning the
    /// old binary during swap/TrialBoot, without setting `closing = true`.
    pub async fn suspend_for_upgrade(&self) -> Result<()> {
        if *self.closing.borrow() {
            return Err(unavailable());
        }
        self.suspended.store(true, Ordering::Release);
        let mut slot = self.managed.lock().await;
        if *self.closing.borrow() {
            return Err(unavailable());
        }
        self.publish_peer(None);
        if let Some(mut old) = slot.take() {
            old.peer.end(wire::End::Shutdown);
            if matches!(old.child.try_wait(), Ok(None)) {
                let _ = timeout(wire::LIMIT, async {
                    let _ = wire::shutdown(&old.peer).await;
                    while matches!(old.child.try_wait(), Ok(None)) {
                        sleep(Duration::from_millis(5)).await;
                    }
                })
                .await;
            }
            drop(old);
        }
        Ok(())
    }

    pub async fn stop(&self) -> Result<()> {
        self.begin_close();
        let managed = self.managed.lock().await.take();
        self.publish_peer(None);
        let Some(mut managed) = managed else {
            return Ok(());
        };
        managed.peer.end(wire::End::Shutdown);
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
    let mut link = peer.lease(&ClientFrame::Ping { seq: 0 }).await?;
    let (elapsed, epoch) = ping_on(&mut link.io).await?;
    peer.check_epoch(epoch)?;
    link.park();
    Ok(elapsed)
}

pub async fn ping_on(io: &mut UnixStream) -> Result<(Duration, SafeU64)> {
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
            daemon_instance_epoch,
        } if echo == seq => Ok((start.elapsed(), daemon_instance_epoch)),
        ServerFrame::Pong {
            protocol_version, ..
        } if protocol_version != PROTOCOL_VERSION => Err(ProtocolError::new(
            ErrorCode::ProtocolVersionMismatch,
            "Unexpected daemon version",
        )),
        _ => Err(crate::invalid()),
    }
}

#[tokio::test]
async fn inv_v46_existing_instance_keeps_its_lock() -> std::io::Result<()> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let tmp = tempfile::tempdir()?;
    let run = tmp.path();
    fs::set_permissions(run, fs::Permissions::from_mode(0o700))?;
    let lock = File::create(run.join("daemon.lock"))?;
    lock.lock()?;
    let path = run.join("daemon.sock");
    let _listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    assert!(
        matches!(vacant(run).await, Err(e) if e.code == ErrorCode::Conflict
        && e.message.contains("another instance"))
    );
    assert!(matches!(
        File::open(run.join("daemon.lock"))?.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    Ok(())
}
