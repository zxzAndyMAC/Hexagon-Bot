//! macOS, pinned Chrome for Testing 159.0.8154.59 mac-arm64. See README.
//! Provision the bundle in a trusted, private, non-writable-by-others location.
//! Verification is independent of session startup and is shared on warm reopen.
use crate::{
    BrowserError as Error, BrowserSession, OpenCancel, Result,
    diagnostics::Filter,
    transport::{CdpTransport, Link},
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
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const TREE: &str = "a5c305c39cd5e15970a77530db09d7ed3ac3acf799f601741a682f12115de8da";
const EXE: &str = "Contents/MacOS/Google Chrome for Testing";
const MAX_PACKET: usize = 24 * 1024 * 1024;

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
    busy: Arc<AtomicBool>,
}
impl BrowserDriver {
    pub fn verify(app: &Path, temp_root: &Path) -> Result<Self> {
        let bundle = Bundle::verify(app).map_err(|_| Error::Unverified)?;
        Ok(Self {
            bundle: Arc::new(bundle),
            temp_root: temp_root.canonicalize().map_err(|_| Error::InvalidInput)?,
            busy: Arc::default(),
        })
    }

    pub fn open(
        &self,
        session: SessionId,
        redactor: SecretRedactor,
        cancel: &OpenCancel,
    ) -> Result<BrowserSession> {
        let config = self.clone();
        let link = Link::start(
            {
                let opening = cancel.clone();
                move || Pipe::launch(&config, &opening)
            },
            Filter(redactor),
            cancel,
            self.busy.clone(),
        )?;
        BrowserSession::attach(link, session)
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
        profile.close().map_err(|_| Error::CleanupUnconfirmed)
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

impl Pipe {
    fn launch(driver: &BrowserDriver, cancel: &OpenCancel) -> Result<Self> {
        let exe = driver.bundle.executable()?;
        let (input, writer) = io::pipe().map_err(|_| Error::Disconnected)?;
        let (reader, output) = io::pipe().map_err(|_| Error::Disconnected)?;
        fcntl(&writer, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Disconnected)?;
        let profile = tempfile::Builder::new()
            .prefix("hex-cdp-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&driver.temp_root)
            .map_err(|_| Error::Denied)?;
        let path = profile.path();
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
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        let child = command.spawn().map_err(|_| Error::Disconnected)?;
        drop(command);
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
