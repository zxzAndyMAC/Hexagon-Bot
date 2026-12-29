//! macOS signed Chrome/Chromium bundles and session-private CDP pipes.
//! Provision the bundle in a trusted, private, non-writable-by-others location.
//! Verification is independent of session startup and is shared on warm reopen.
use crate::{
    BrowserError as Error, BrowserSession, OpenCancel, Result,
    dev_proxy::DevProxy,
    diagnostics::Filter,
    transport::{CdpTransport, Gate, Link, Opening},
};
use command_fds::{CommandFdExt, FdMapping};
use hex_core::{SecretRedactor, SessionId};
use nix::{
    errno::Errno,
    fcntl::{FcntlArg, OFlag, fcntl},
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Write},
    os::{
        fd::AsFd,
        unix::{
            fs::{MetadataExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const CFT: &str = "Google Chrome for Testing.app";
const MAX_PACKET: usize = 24 * 1024 * 1024;

/// Mandatory proxy bypass list for dev-egress sessions so Chromium cannot
/// silently bypass the controlled loopback proxy for `127.0.0.1` / `localhost`.
pub const DEV_PROXY_BYPASS_LIST: &str = "<-loopback>";

/// Deterministic Chromium launch flags enforcing dev-egress isolation (`INV-ADE-17`).
pub fn dev_chromium_args(proxy_port: u16) -> Result<Vec<String>> {
    if proxy_port == 0 {
        return Err(Error::InvalidInput);
    }
    Ok(vec![
        format!("--proxy-server=http://127.0.0.1:{proxy_port}"),
        format!("--proxy-bypass-list={DEV_PROXY_BYPASS_LIST}"),
        "--disable-quic".to_owned(),
        "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1".to_owned(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned(),
        "--disable-features=AsyncDns,DnsOverHttps,MediaRouter,DialMediaRouteProvider,OptimizationHints,Translate,BackForwardCache,GlobalMediaControls,AutofillServerCommunication,ServiceWorkerBypassFetchHandler,SpareRendererForSitePerProcess".to_owned(),
    ])
}

/// Builds a restrictive macOS Seatbelt egress profile permitting outbound TCP
/// ONLY to `localhost:<proxy_port>` (CDP runs over inherited pipes 3 and 4).
pub fn dev_seatbelt_profile(proxy_port: u16, profile_dir: &Path) -> Result<String> {
    if proxy_port == 0 {
        return Err(Error::InvalidInput);
    }
    let dir = profile_dir.to_str().ok_or(Error::Denied)?;
    if dir.is_empty() || dir.contains(['"', '\\']) || dir.chars().any(char::is_control) {
        return Err(Error::Denied);
    }
    Ok(format!(
        "(version 1)\n\
         (allow default)\n\
         (deny network-outbound)\n\
         (deny network-inbound)\n\
         (deny network-bind)\n\
         (allow network-outbound (remote tcp \"localhost:{proxy_port}\"))\n\
         (allow file-read* file-write* (subpath \"{dir}\"))\n"
    ))
}

/// Compatibility helper for profile consumers. Chrome helpers must initialize their own sandbox.
pub fn dev_egress_containment_check(
    proxy_port: u16,
    profile_dir: &Path,
    sandbox_exec: &Path,
) -> Result<String> {
    if !sandbox_exec.is_file() {
        return Err(Error::Unsupported);
    }
    dev_seatbelt_profile(proxy_port, profile_dir)
}

#[derive(PartialEq)]
struct Stamp(u64, u64, i64, i64, u64);
fn stamp(m: &fs::Metadata) -> Stamp {
    Stamp(m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len())
}

struct Bundle {
    root: PathBuf,
    exe: PathBuf,
    files: Vec<(PathBuf, Stamp)>,
}

fn candidates(data: &Path, executable: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = vec![data.join(CFT)];
    if let Some(contents) = executable.and_then(|p| {
        p.ancestors().find(|a| {
            a.ends_with("Contents")
                && a.parent()
                    .and_then(Path::extension)
                    .is_some_and(|e| e == "app")
        })
    }) {
        paths.push(contents.join("Resources").join(CFT));
    }
    paths.push(Path::new("/Applications").join(CFT));
    if let Some(cache) = home.map(|h| h.join("Library/Caches/ms-playwright"))
        && cache.canonicalize().is_ok_and(|p| p == cache)
        && let Ok(versions) = fs::read_dir(cache)
    {
        let mut versions: Vec<_> = versions
            .flatten()
            .filter_map(|e| {
                let n = e
                    .file_name()
                    .to_str()?
                    .strip_prefix("chromium-")?
                    .parse::<u64>()
                    .ok()?;
                Some((std::cmp::Reverse(n), e.path()))
            })
            .collect();
        versions.sort();
        for (_, dir) in versions {
            let platform = if cfg!(target_arch = "aarch64") {
                "chrome-mac-arm64"
            } else {
                "chrome-mac-x64"
            };
            paths.push(dir.join(platform).join(CFT));
        }
    }
    paths.push("/Applications/Google Chrome.app".into());
    paths.push("/Applications/Chromium.app".into());
    paths
}

fn trusted(m: &fs::Metadata, uid: u32, user: bool) -> bool {
    (m.uid() == uid || !user && m.uid() == 0)
        && (m.file_type().is_symlink() || m.mode() & 0o002 == 0)
}

impl Bundle {
    fn verify(root: &Path) -> io::Result<Self> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        if !root.is_absolute() || root.canonicalize()?.as_os_str() != root.as_os_str() {
            return Err(invalid());
        }
        let user = root.components().any(|c| c.as_os_str() == "ms-playwright");
        let uid = Command::new("/usr/bin/id").env_clear().arg("-u").output()?;
        if !uid.status.success() {
            return Err(invalid());
        }
        let uid = String::from_utf8_lossy(&uid.stdout)
            .trim()
            .parse()
            .map_err(|_| invalid())?;
        for dir in root.ancestors().skip(1) {
            let m = dir.symlink_metadata()?;
            let cache_dir = user && dir.components().any(|c| c.as_os_str() == "ms-playwright");
            if !trusted(&m, uid, cache_dir)
                && !(m.uid() == 0 && !cache_dir && m.mode() & 0o1000 != 0)
            {
                return Err(invalid());
            }
        }
        let requirement = match root.file_name().and_then(|n| n.to_str()) {
            Some(CFT) => {
                r#"anchor apple generic and certificate leaf[subject.OU] = "EQHXZ8M8AV" and identifier "com.google.chrome.for.testing""#
            }
            Some("Google Chrome.app") => {
                r#"anchor apple generic and certificate leaf[subject.OU] = "EQHXZ8M8AV" and identifier "com.google.Chrome""#
            }
            Some("Chromium.app") => {
                r#"anchor apple generic and identifier "org.chromium.Chromium" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"#
            }
            _ => return Err(invalid()),
        };
        let mut files = Vec::new();
        let mut todo = vec![root.to_owned()];
        while let Some(path) = todo.pop() {
            let m = fs::symlink_metadata(&path)?;
            if !trusted(&m, uid, user) {
                return Err(invalid());
            }
            if m.is_symlink() {
                if !path.canonicalize()?.starts_with(root) {
                    return Err(invalid());
                }
            } else if m.is_dir() {
                for e in fs::read_dir(&path)? {
                    todo.push(e?.path());
                }
            } else if !m.is_file() {
                return Err(invalid());
            }
            files.push((path, stamp(&m)));
        }
        let plist = root.join("Contents/Info.plist");
        if plist.canonicalize()? != plist {
            return Err(invalid());
        }
        let name = Command::new("/usr/bin/plutil")
            .env_clear()
            .args(["-extract", "CFBundleExecutable", "raw", "-o", "-"])
            .arg(plist)
            .output()?;
        let executable = std::str::from_utf8(&name.stdout)
            .map_err(|_| invalid())?
            .trim_end_matches('\n');
        if !name.status.success() || root.file_stem().is_none_or(|s| s != executable) {
            return Err(invalid());
        }
        let exe = root.join("Contents/MacOS").join(executable);
        if exe.canonicalize()? != exe || !exe.is_file() || exe.metadata()?.mode() & 0o111 == 0 {
            return Err(invalid());
        }
        let status = Command::new("/usr/bin/codesign")
            .env_clear()
            .arg("--verify")
            .arg(format!("-R={requirement}"))
            .arg(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(invalid());
        }
        Ok(Self {
            root: root.to_owned(),
            exe,
            files,
        })
    }

    fn executable(&self) -> Result<PathBuf> {
        for (path, expected) in &self.files {
            if stamp(&fs::symlink_metadata(path).map_err(|_| Error::Unverified)?) != *expected {
                return Err(Error::Unverified);
            }
        }
        Ok(self.exe.clone())
    }
}

/// Keep one driver per controller across reopens. The ownership gate is shared
/// across clones, including while a timed-out worker finishes reaping.
#[derive(Clone)]
pub struct BrowserDriver {
    bundle: Arc<Bundle>,
    temp_root: PathBuf,
    gate: Arc<Gate>,
    controls: Vec<u16>,
}
impl BrowserDriver {
    pub fn verify(app: &Path, temp_root: &Path) -> Result<Self> {
        let bundle = Bundle::verify(app).map_err(|_| Error::Unverified)?;
        Ok(Self {
            bundle: Arc::new(bundle),
            temp_root: temp_root.canonicalize().map_err(|_| Error::InvalidInput)?,
            gate: Arc::default(),
            controls: Vec::new(),
        })
    }

    pub fn discover(data: &Path, temp_root: &Path) -> Option<Self> {
        candidates(
            data,
            std::env::current_exe().ok().as_deref(),
            std::env::home_dir().as_deref(),
        )
        .into_iter()
        .find_map(|path| Self::verify(&path, temp_root).ok())
    }
    // Launch Services may change the executable ctime. Reauthenticate the
    // complete bundle on drift without replacing the live ownership gate.
    pub fn refresh(&mut self) -> Result<()> {
        if self.bundle.executable().is_err() {
            self.wait_for_cleanup()?;
            self.bundle =
                Arc::new(Bundle::verify(&self.bundle.root).map_err(|_| Error::Unverified)?);
        }
        Ok(())
    }
    pub fn with_control_ports(mut self, ports: &[u16]) -> Self {
        self.controls = ports.to_vec();
        self
    }

    pub fn open(
        &self,
        session: SessionId,
        redactor: SecretRedactor,
        cancel: &OpenCancel,
    ) -> Result<BrowserSession> {
        let opening = Opening::new(cancel);
        let config = self.clone();
        let link = Link::start(
            move |budget| Pipe::launch(&config, budget),
            Filter(redactor),
            opening,
            self.gate.clone(),
        )?;
        BrowserSession::attach(link, session)
    }

    /// Opens an isolated dev-egress Chromium session forced through `proxy`
    /// while preserving Chromium’s own multi-process sandbox.
    pub fn open_dev(
        &self,
        session: SessionId,
        proxy: DevProxy,
        redactor: SecretRedactor,
        cancel: &OpenCancel,
    ) -> Result<BrowserSession> {
        let proxy_port = proxy.port();
        if proxy_port == 0 || proxy.is_revoked() {
            return Err(Error::Denied);
        }
        let opening = Opening::new(cancel);
        let config = self.clone();
        let link = Link::start(
            move |budget| Pipe::launch_dev(&config, proxy_port, budget),
            Filter(redactor),
            opening,
            self.gate.clone(),
        )?;
        BrowserSession::attach_dev(link, session, proxy)
    }

    /// Confirm completion after an open or drain timeout. Busy means the
    /// controller still owns a live or retiring worker. Never bypass its gate.
    pub fn wait_for_cleanup(&self) -> Result<()> {
        self.gate.confirm()
    }
}

struct Owner {
    child: Child,
    profile: Option<TempDir>,
    group: Pid,
}

impl Owner {
    fn reap(&mut self) -> Result<()> {
        let Some(profile) = self.profile.take() else {
            return Ok(());
        };
        let terminated = self.terminate();
        profile.close().map_err(|_| Error::CleanupUnconfirmed)?;
        terminated
    }

    fn terminate(&mut self) -> Result<()> {
        // Never reap before the last signal. The unreaped leader pins its PID.
        // Do not signal a stored PGID after wait, even on repeated close.
        let owns = self.group.as_raw() > 1 && getpgid(Some(self.group)) == Ok(self.group);
        if owns {
            let _ = killpg(self.group, Signal::SIGTERM);
            thread::sleep(Duration::from_millis(80));
            let _ = killpg(self.group, Signal::SIGKILL);
        }
        let _ = self.child.kill();
        self.child.wait().map_err(|_| Error::CleanupUnconfirmed)?;
        let until = Instant::now() + Duration::from_millis(1200);
        while killpg(self.group, None) != Err(Errno::ESRCH) {
            if Instant::now() >= until {
                return Err(Error::CleanupUnconfirmed);
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.reap();
    }
}

struct Pipe {
    owner: Owner,
    public_proxy: Option<DevProxy>,
    signal: io::PipeReader,
    wake: crate::transport::Wake,
    reader: io::PipeReader,
    writer: io::PipeWriter,
    data: Vec<u8>,
    start: usize,
    scanned: usize,
}

// Keep ownership of the dedicated directory through all fallible pre-spawn
// steps. A failed close takes precedence over the original launch error.
fn start_owned(
    profile: TempDir,
    opening: &Opening,
    configure: impl FnOnce(&Path) -> Result<Command>,
    close: impl FnOnce(TempDir) -> io::Result<()>,
) -> Result<Owner> {
    let prepared = opening.check().and_then(|()| configure(profile.path()));
    let started = prepared
        .and_then(|mut command| opening.spawn(|| command.spawn().map_err(|_| Error::Disconnected)));
    let child = match started {
        Ok(child) => child,
        Err(error) => {
            close(profile).map_err(|_| Error::CleanupUnconfirmed)?;
            return Err(error);
        }
    };
    let group = Pid::from_raw(child.id() as i32);
    let mut owner = Owner {
        child,
        profile: Some(profile),
        group,
    };
    if group.as_raw() <= 1 || getpgid(Some(group)) != Ok(group) {
        owner.reap()?;
        return Err(Error::Disconnected);
    }
    Ok(owner)
}

fn browser_command(exe: PathBuf, path: &Path, proxy_port: u16) -> Result<Command> {
    let cache = path.join("cache");
    fs::create_dir(&cache).map_err(|_| Error::Denied)?;
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).map_err(|_| Error::Denied)?;
    for dir in [path, &cache] {
        let m = dir.symlink_metadata().map_err(|_| Error::Denied)?;
        if !m.is_dir()
            || m.mode() & 0o777 != 0o700
            || dir.canonicalize().map_err(|_| Error::Denied)? != dir
        {
            return Err(Error::Denied);
        }
    }
    // macOS forbids a second Seatbelt initialization in Chromium helpers.
    let mut command = Command::new(exe);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", path)
        .env("TMPDIR", path)
        .env("CFFIXED_USER_HOME", path)
        .env("MAC_CHROMIUM_TMPDIR", path)
        .current_dir(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--remote-debugging-pipe",
            "--incognito",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-extensions",
            "--disable-crashpad-for-testing",
            "--disable-breakpad",
            "--disable-crash-reporter",
            "--disable-default-apps",
            "--disable-domain-reliability",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disk-cache-size=1",
            "--window-size=800,600",
            "--disable-client-side-phishing-detection",
            "--disable-notifications",
            "--mute-audio",
        ])
        .args(dev_chromium_args(proxy_port)?);
    for (prefix, p) in [("--user-data-dir=", path), ("--disk-cache-dir=", &cache)] {
        let mut arg = std::ffi::OsString::from(prefix);
        arg.push(p);
        command.arg(arg);
    }
    Ok(command)
}

impl Pipe {
    fn launch(driver: &BrowserDriver, opening: &Opening) -> Result<Self> {
        let proxy = DevProxy::public(&driver.controls)?;
        let mut pipe = Self::launch_dev(driver, proxy.port(), opening)?;
        pipe.public_proxy = Some(proxy);
        Ok(pipe)
    }

    fn launch_dev(driver: &BrowserDriver, proxy_port: u16, opening: &Opening) -> Result<Self> {
        opening.check()?;
        let (signal, sender) = io::pipe().map_err(|_| Error::Disconnected)?;
        for fd in [signal.as_fd(), sender.as_fd()] {
            fcntl(fd, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Disconnected)?;
        }
        let wake = Arc::new(move || {
            // A full pipe already carries the wakeup.
            let _ = (&sender).write_all(&[1]);
        });
        let (input, writer) = io::pipe().map_err(|_| Error::Disconnected)?;
        let (reader, output) = io::pipe().map_err(|_| Error::Disconnected)?;
        fcntl(&writer, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Disconnected)?;
        let profile = tempfile::Builder::new()
            .prefix("hex-cdp-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&driver.temp_root)
            .map_err(|_| Error::Denied)?;
        let owner = start_owned(
            profile,
            opening,
            |path| {
                let mut command = browser_command(driver.bundle.executable()?, path, proxy_port)?;
                command
                    .arg("about:blank")
                    .fd_mappings(vec![
                        FdMapping {
                            parent_fd: input.into(),
                            child_fd: 3,
                        },
                        FdMapping {
                            parent_fd: output.into(),
                            child_fd: 4,
                        },
                    ])
                    .map_err(|_| Error::Disconnected)?;
                Ok(command)
            },
            TempDir::close,
        )?;
        Ok(Self {
            owner,
            public_proxy: None,
            signal,
            wake,
            reader,
            writer,
            data: Vec::new(),
            start: 0,
            scanned: 0,
        })
    }
}

fn poll_limit(end: Option<Instant>) -> PollTimeout {
    end.map_or(PollTimeout::NONE, |end| {
        let left = end.saturating_duration_since(Instant::now());
        PollTimeout::try_from(left.as_nanos().div_ceil(1_000_000) as u64)
            .unwrap_or(PollTimeout::MAX)
    })
}

impl CdpTransport for Pipe {
    fn waker(&self) -> Option<crate::transport::Wake> {
        Some(self.wake.clone())
    }

    fn send(&mut self, packet: Value) -> Result<()> {
        let method = packet["method"].as_str().ok_or(Error::Protocol)?;
        if method.starts_with("Runtime.") && method != "Runtime.enable" {
            return Err(Error::Denied);
        }
        let mut frame = serde_json::to_vec(&packet).map_err(|_| Error::Protocol)?;
        if frame.len() > 32768 {
            return Err(Error::InvalidInput);
        }
        frame.push(0);
        // A stalled peer cannot block dialog handling or cancellation forever.
        let until = Instant::now() + Duration::from_millis(150);
        let mut rest = frame.as_slice();
        while !rest.is_empty() {
            if Instant::now() >= until {
                return Err(Error::Timeout);
            }
            match self.writer.write(rest) {
                Ok(0) => return Err(Error::Disconnected),
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let mut fds = [PollFd::new(self.writer.as_fd(), PollFlags::POLLOUT)];
                    match poll(&mut fds, poll_limit(Some(until))) {
                        Ok(0) => return Err(Error::Timeout),
                        Err(Errno::EINTR) | Ok(_) => {}
                        Err(_) => return Err(Error::Disconnected),
                    }
                }
                Err(_) => return Err(Error::Disconnected),
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Value>> {
        self.receive_timeout(Some(Duration::from_millis(32)))
    }

    fn receive_timeout(&mut self, limit: Option<Duration>) -> Result<Option<Value>> {
        let end = limit.map(|t| Instant::now() + t);
        let mut scanned = self.scanned;
        loop {
            if let Some(n) = self.data[scanned..].iter().position(|b| *b == 0) {
                let end = scanned + n;
                if end - self.start > MAX_PACKET {
                    return Err(Error::Protocol);
                }
                let message = serde_json::from_slice(&self.data[self.start..end])
                    .map_err(|_| Error::Protocol)?;
                self.start = end + 1;
                self.scanned = self.start;
                return Ok(Some(message));
            }
            if self.start != 0 {
                self.data.drain(..self.start);
                self.start = 0;
            }
            scanned = self.data.len();
            self.scanned = scanned;
            if scanned > MAX_PACKET {
                return Err(Error::Protocol);
            }
            let mut fds = [
                PollFd::new(self.reader.as_fd(), PollFlags::POLLIN),
                PollFd::new(self.signal.as_fd(), PollFlags::POLLIN),
            ];
            match poll(&mut fds, poll_limit(end)) {
                Ok(0) => return Ok(None),
                Err(Errno::EINTR) => continue,
                Err(_) => return Err(Error::Disconnected),
                Ok(_) => {}
            }
            if !fds[1].revents().ok_or(Error::Disconnected)?.is_empty() {
                let _ = self
                    .signal
                    .read(&mut [0; 4096])
                    .map_err(|_| Error::Disconnected)?;
                return Ok(None);
            }
            let mut buf = [0; 65536];
            let n = self
                .reader
                .read(&mut buf)
                .map_err(|_| Error::Disconnected)?;
            if n == 0 {
                return Err(Error::Disconnected);
            }
            self.data.extend_from_slice(&buf[..n]);
        }
    }

    fn shutdown(&mut self) -> Result<()> {
        self.owner.reap()
    }
}

#[cfg(test)]
mod live;

#[cfg(test)]
mod startup_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn profile_is_explicitly_closed_on_every_start_failure()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let root = std::env::var_os("HEX_BROWSER_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let sandbox = tempfile::tempdir_in(root)?;
        for expected in [
            Error::Protocol,
            Error::Cancelled,
            Error::Timeout,
            Error::Disconnected,
        ] {
            let profile = tempfile::tempdir_in(sandbox.path())?;
            let path = profile.path().to_owned();
            let signal = OpenCancel::default();
            let mut opening = Opening::new(&signal);
            if expected == Error::Timeout {
                opening.until = Instant::now();
            }
            let closed = AtomicBool::new(false);
            let result = start_owned(
                profile,
                &opening,
                |dir| {
                    if expected == Error::Protocol {
                        return Err(Error::Protocol);
                    }
                    if expected == Error::Cancelled {
                        signal.cancel();
                    }
                    Ok(Command::new(dir.join("missing-test-executable")))
                },
                |profile| {
                    closed.store(true, Ordering::Release);
                    profile.close()
                },
            );
            assert_eq!(result.err(), Some(expected));
            assert!(closed.load(Ordering::Acquire) && !path.exists());
        }
        Ok(())
    }

    #[test]
    fn failed_profile_removal_quarantines_original_launch_error()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let root = std::env::var_os("HEX_BROWSER_TEST_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let sandbox = tempfile::tempdir_in(root)?;
        let profile = tempfile::tempdir_in(sandbox.path())?;
        let path = profile.path().to_owned();
        let gate = Arc::<Gate>::default();
        let open = Opening::new(&OpenCancel::default());
        let result = Link::start(
            move |budget| -> Result<Pipe> {
                let _owner = start_owned(
                    profile,
                    budget,
                    |_| Err(Error::Protocol),
                    |dir| {
                        let _path = dir.keep();
                        Err(io::ErrorKind::PermissionDenied.into())
                    },
                )?;
                Err(Error::Protocol)
            },
            Filter(SecretRedactor::new()),
            open,
            gate.clone(),
        );
        assert_eq!(result.err(), Some(Error::CleanupUnconfirmed));
        assert!(path.exists());
        assert_eq!(gate.confirm(), Err(Error::CleanupUnconfirmed));
        let next = Link::start(
            |_| -> Result<Pipe> { Err(Error::Protocol) },
            Filter(SecretRedactor::new()),
            Opening::new(&OpenCancel::default()),
            gate,
        );
        assert_eq!(next.err(), Some(Error::CleanupUnconfirmed));
        sandbox.close()?;
        Ok(())
    }
}

#[cfg(test)]
mod isolation_tests {
    use super::*;
    type Test = std::result::Result<(), Box<dyn std::error::Error>>;
    #[test]
    fn both_proxy_modes_share_the_isolated_launch_contract() -> Test {
        for port in [23456, 45678] {
            let d = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()?;
            let profile = d.path().canonicalize()?;
            let exe = PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
            let cmd = browser_command(exe.clone(), &profile, port)?;
            assert_eq!(cmd.get_program(), exe);
            assert_eq!(cmd.get_current_dir(), Some(profile.as_path()));
            let env: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
            assert_eq!(env.len(), 5);
            for key in ["MAC_CHROMIUM_TMPDIR", "CFFIXED_USER_HOME", "HOME", "TMPDIR"] {
                assert_eq!(env[std::ffi::OsStr::new(key)], Some(profile.as_os_str()));
            }
            assert_eq!(
                env[std::ffi::OsStr::new("PATH")],
                Some(std::ffi::OsStr::new("/usr/bin:/bin"))
            );
            let args: Vec<_> = cmd.get_args().filter_map(|a| a.to_str()).collect();
            for arg in [
                "--headless=new",
                "--incognito",
                "--remote-debugging-pipe",
                "--no-first-run",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-quic",
                "--disable-default-apps",
                "--disable-domain-reliability",
                "--disable-extensions",
                "--use-mock-keychain",
                "--password-store=basic",
                "--disable-client-side-phishing-detection",
                "--disable-notifications",
                "--mute-audio",
                "--disable-crash-reporter",
                "--no-default-browser-check",
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--proxy-bypass-list=<-loopback>",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                &format!("--proxy-server=http://127.0.0.1:{port}"),
                &format!("--user-data-dir={}", profile.display()),
                &format!("--disk-cache-dir={}/cache", profile.display()),
            ] {
                assert!(args.contains(&arg), "{arg}");
            }
            assert_eq!(
                args.iter()
                    .filter(|a| a.starts_with("--proxy-server="))
                    .count(),
                1
            );
            assert!(args.iter().all(|a| !a.contains("sandbox")
                && !a.starts_with("--remote-debugging-port")
                && !a.contains("no-proxy-server")
                && !a.contains("direct://")
                && !a.contains("single-process")));
            assert_eq!(profile.join("cache").metadata()?.mode() & 0o777, 0o700);
        }
        Ok(())
    }
    #[test]
    fn order_permissions_escape_and_stamp() -> Test {
        let d = tempfile::tempdir()?;
        let root = d.path().canonicalize()?;
        let cache = root.join("Library/Caches/ms-playwright");
        for ver in ["999", "1000", "other"] {
            fs::create_dir_all(cache.join(format!("chromium-{ver}")))?;
        }
        let paths = candidates(
            &root,
            Some(Path::new(
                "/Applications/Hexagon.app/Contents/MacOS/hex-daemon",
            )),
            Some(&root),
        );
        assert_eq!(paths.len(), 7);
        assert_eq!(paths[0], root.join(CFT));
        assert!(paths[1].starts_with("/Applications/Hexagon.app/Contents/Resources"));
        assert_eq!(paths[2], Path::new("/Applications").join(CFT));
        assert!(paths[3].starts_with(cache.join("chromium-1000")));
        assert!(paths[4].starts_with(cache.join("chromium-999")));
        assert!(paths[5].ends_with("Google Chrome.app") && paths[6].ends_with("Chromium.app"));
        fs::create_dir(&paths[0])?;
        fs::set_permissions(&paths[0], fs::Permissions::from_mode(0o777))?;
        let meta = paths[0].metadata()?;
        assert!(!trusted(&meta, meta.uid(), true));
        assert!(Bundle::verify(&paths[0]).is_err());
        fs::set_permissions(&paths[0], fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::symlink(&cache, paths[0].join("escape"))?;
        assert!(Bundle::verify(&paths[0]).is_err());
        let exe = root.join("executable");
        fs::write(&exe, "original")?;
        let bundle = Bundle {
            root,
            exe: exe.clone(),
            files: vec![(exe.clone(), stamp(&exe.metadata()?))],
        };
        assert_eq!(bundle.executable()?, exe);
        fs::rename(&exe, bundle.root.join("old"))?;
        fs::write(&exe, "replaced")?;
        assert_eq!(bundle.executable(), Err(Error::Unverified));
        Ok(())
    }
}
