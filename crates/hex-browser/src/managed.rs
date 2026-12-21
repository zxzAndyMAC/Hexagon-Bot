//! macOS, pinned Chrome for Testing 159.0.8154.59 mac-arm64. See README.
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
    poll::{PollFd, PollFlags, poll},
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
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

const TREE: &str = "a5c305c39cd5e15970a77530db09d7ed3ac3acf799f601741a682f12115de8da";
const EXE: &str = "Contents/MacOS/Google Chrome for Testing";
const MAX_PACKET: usize = 24 * 1024 * 1024;
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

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
        "--disable-features=ServiceWorkerBypassFetchHandler,AsyncDns".to_owned(),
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

/// Fail-closed check (`INV-ADE-17`): verifies macOS egress containment can be
/// enforced before launching a dev-egress renderer.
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
    files: Vec<(PathBuf, Stamp)>,
}

impl Bundle {
    fn verify(root: &Path) -> io::Result<Self> {
        let mut bundle = Bundle {
            root: root.canonicalize()?,
            files: Vec::new(),
        };
        let mut hash = Sha256::new();
        bundle.walk(Path::new(""), &mut hash)?;
        if hash
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != TREE
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(bundle)
    }

    fn walk(&mut self, relative: &Path, hash: &mut Sha256) -> io::Result<()> {
        let dir = self.root.join(relative);
        self.files
            .push((dir.clone(), stamp(&fs::symlink_metadata(&dir)?)));
        let mut children = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by_key(|file| file.file_name());
        for child in children {
            let rel = relative.join(child.file_name());
            hash.update(rel.as_os_str().as_encoded_bytes());
            hash.update([0]);
            let path = child.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                hash.update(b"D");
                self.walk(&rel, hash)?;
                continue;
            }
            self.files.push((path.clone(), stamp(&meta)));
            if meta.is_symlink() {
                hash.update(b"L");
                hash.update(fs::read_link(path)?.as_os_str().as_encoded_bytes());
                hash.update([0]);
            } else if meta.is_file() {
                hash.update(b"F");
                let mut file = File::open(path)?;
                let mut content = Sha256::new();
                let mut buffer = [0; 65536];
                loop {
                    let n = file.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    content.update(&buffer[..n]);
                }
                hash.update(content.finalize());
            } else {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(())
    }

    fn executable(&self) -> Result<PathBuf> {
        for (path, expected) in &self.files {
            if stamp(&fs::symlink_metadata(path).map_err(|_| Error::Unverified)?) != *expected {
                return Err(Error::Unverified);
            }
        }
        Ok(self.root.join(EXE))
    }
}

/// Keep one driver per controller across reopens. The ownership gate is shared
/// across clones, including while a timed-out worker finishes reaping.
#[derive(Clone)]
pub struct BrowserDriver {
    bundle: Arc<Bundle>,
    temp_root: PathBuf,
    gate: Arc<Gate>,
}
impl BrowserDriver {
    pub fn verify(app: &Path, temp_root: &Path) -> Result<Self> {
        let bundle = Bundle::verify(app).map_err(|_| Error::Unverified)?;
        Ok(Self {
            bundle: Arc::new(bundle),
            temp_root: temp_root.canonicalize().map_err(|_| Error::InvalidInput)?,
            gate: Arc::default(),
        })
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
    /// with Seatbelt single-port TCP containment and `Network.setBypassServiceWorker(true)`.
    /// Fails closed (`Error::Unsupported`) if renderer egress cannot be constrained (`INV-ADE-17`).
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
        if !Path::new(SANDBOX_EXEC).is_file() {
            proxy.revoke();
            return Err(Error::Unsupported);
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

fn browser_command(exe: PathBuf, path: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .env_clear()
        .env("HOME", path)
        .env("TMPDIR", path)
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
            // A single on-demand target does not need a speculative spare
            // renderer. Site isolation and the sandbox remain enabled.
            "--disable-features=MediaRouter,OptimizationHints,SpareRendererForSitePerProcess",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disk-cache-size=1",
            "--window-size=800,600",
        ])
        .arg({
            let mut arg = std::ffi::OsString::from("--user-data-dir=");
            arg.push(path);
            arg
        });
    #[cfg(test)]
    command
        .arg("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1")
        .arg("--no-proxy-server");
    command
}

fn browser_command_dev(
    exe: PathBuf,
    path: &Path,
    proxy_port: u16,
    seatbelt_profile: &str,
) -> Result<Command> {
    let dev_args = dev_chromium_args(proxy_port)?;
    let mut command = Command::new(SANDBOX_EXEC);
    command
        .arg("-p")
        .arg(seatbelt_profile)
        .arg(exe)
        .env_clear()
        .env("HOME", path)
        .env("TMPDIR", path)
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
        ])
        .args(dev_args)
        .arg({
            let mut arg = std::ffi::OsString::from("--user-data-dir=");
            arg.push(path);
            arg
        });
    Ok(command)
}

impl Pipe {
    fn launch_dev(driver: &BrowserDriver, proxy_port: u16, opening: &Opening) -> Result<Self> {
        let exe = driver.bundle.executable()?;
        opening.check()?;
        let (input, writer) = io::pipe().map_err(|_| Error::Disconnected)?;
        let (reader, output) = io::pipe().map_err(|_| Error::Disconnected)?;
        fcntl(&writer, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Disconnected)?;
        let profile = tempfile::Builder::new()
            .prefix("hex-cdp-dev-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&driver.temp_root)
            .map_err(|_| Error::Denied)?;
        let owner = start_owned(
            profile,
            opening,
            |path| {
                let seatbelt =
                    dev_egress_containment_check(proxy_port, path, Path::new(SANDBOX_EXEC))?;
                let mut command = browser_command_dev(exe, path, proxy_port, &seatbelt)?;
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
            reader,
            writer,
            data: Vec::new(),
            start: 0,
            scanned: 0,
        })
    }

    fn launch(driver: &BrowserDriver, opening: &Opening) -> Result<Self> {
        let exe = driver.bundle.executable()?;
        opening.check()?;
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
                let mut command = browser_command(exe, path);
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
            reader,
            writer,
            data: Vec::new(),
            start: 0,
            scanned: 0,
        })
    }
}

impl CdpTransport for Pipe {
    fn send(&mut self, packet: Value) -> Result<()> {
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
                    thread::sleep(Duration::from_millis(1))
                }
                Err(_) => return Err(Error::Disconnected),
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Value>> {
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
            if poll(
                &mut [PollFd::new(self.reader.as_fd(), PollFlags::POLLIN)],
                2u16,
            )
            .map_err(|_| Error::Disconnected)?
                == 0
            {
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
