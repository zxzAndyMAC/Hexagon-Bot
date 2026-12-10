//! Launch the local, hash-pinned debug host. No path, pin or approval comes
//! from MCP. A unique private image directory keeps validation and execution
//! on the same bytes even when a development build replaces its output.
use computer_use_contract::frame;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use thiserror::Error;

pub const HOST: &str = "hexagon-computer-worker";
pub const LIBRARY: &str = "libHexagonComputerUse.dylib";
const DEADLINE: Duration = Duration::from_secs(8);

#[derive(Debug, Error)]
pub enum Error {
    #[error("unsupported_capability")]
    Unsupported,
    #[error("identity_mismatch")]
    Identity,
    #[error("incompatible_version")]
    Version,
    #[error("invalid_handshake")]
    Handshake,
    #[error("worker_disconnected")]
    Disconnected,
    #[error("worker_timeout")]
    Timeout,
    #[error("worker_cleanup_failed")]
    Cleanup {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("worker_io")]
    Io(#[source] io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut => Self::Timeout,
            io::ErrorKind::InvalidData => Self::Handshake,
            io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof => Self::Disconnected,
            _ => Self::Io(e),
        }
    }
}

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub abi: u32,
    pub main_loop: bool,
    pub actions: bool,
    /// Nonprompting AX, Screen Recording and PostEvent bits. No approval.
    pub permissions: u8,
    /// Read-only capture preparation state; zero never starts preparation.
    pub preparation: u8,
    pub image: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    protocol: u32,
    seq: u32,
    pid: u32,
    challenge: String,
    method: String,
    facts: Value,
}

fn pin_image(source: &Path, dest: &Path, expected: &str, mode: u32) -> Result<(), Error> {
    // C02: re-open neither trust nor source after hashing. Pin the copied
    // bytes in a directory private to this launch, then verify the signature.
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)
        .map_err(|_| Error::Identity)?;
    const LIMIT: u64 = 128 * 1024 * 1024;
    if !f.metadata()?.is_file() || f.metadata()?.len() > LIMIT {
        return Err(Error::Identity);
    }
    let mut out = File::create_new(dest)?;
    if io::copy(&mut f.take(LIMIT + 1), &mut out)? > LIMIT {
        return Err(Error::Identity);
    }
    drop(out);
    let mut hash = Sha256::new();
    io::copy(&mut File::open(dest)?, &mut hash)?;
    if format!("{:x}", hash.finalize()) != expected {
        return Err(Error::Identity);
    }
    fs::set_permissions(dest, Permissions::from_mode(mode))?;
    let status = Command::new("/usr/bin/codesign")
        .env_clear()
        .args(["--verify", "--strict"])
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(Error::Identity);
    }
    Ok(())
}

struct TimedPipe {
    pipe: ChildStdout,
    until: Instant,
}
impl Read for TimedPipe {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            let left = self.until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let mut fd = libc::pollfd {
                fd: self.pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll only borrows the live, exclusively owned pipe descriptor.
            let rc = unsafe { libc::poll(&mut fd, 1, left.as_millis().max(1) as i32) };
            if rc == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if rc > 0 {
                return self.pipe.read(bytes);
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
}

fn checked_reply(
    data: &[u8],
    seq: u32,
    pid: u32,
    challenge: &str,
    method: &str,
) -> Result<Value, Error> {
    let reply: Response = serde_json::from_slice(data).map_err(|_| Error::Handshake)?;
    if reply.protocol != 1 {
        return Err(Error::Version);
    }
    if reply.seq != seq
        || reply.pid != pid
        || reply.challenge != challenge
        || reply.method != method
    {
        return Err(Error::Handshake);
    }
    Ok(reply.facts)
}

struct Connection {
    child: Child,
    input: ChildStdin,
    output: BufReader<TimedPipe>,
    seq: u32,
    challenge: String,
}

impl Connection {
    fn exchange(&mut self, method: &'static str) -> Result<Value, Error> {
        self.seq = self.seq.checked_add(1).ok_or(Error::Handshake)?;
        let request =
            json!({"protocol":1,"seq":self.seq,"method":method,"challenge":self.challenge});
        frame::write_frame(&mut self.input, &request, 512)?;
        self.output.get_mut().until = Instant::now() + DEADLINE;
        let data = frame::read_frame(&mut self.output, 8192)?.ok_or(Error::Disconnected)?;
        checked_reply(&data, self.seq, self.child.id(), &self.challenge, method)
    }
}

impl Connection {
    fn close(mut self) -> Result<(), Error> {
        if self.exchange("close")? != json!({}) {
            return Err(Error::Handshake);
        }
        let until = Instant::now() + DEADLINE;
        while Instant::now() < until {
            if let Some(status) = self.child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(Error::Disconnected)
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(Error::Timeout)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Drop on failed handshake, EOF, timeout and caller abandonment. The
        // verified C02 host creates no descendants. wait also reaps a zombie.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct NativeHost {
    connection: Option<Connection>,
    facts: Probe,
    images: TempDir,
}

impl NativeHost {
    /// The embedding host supplies independently trusted SHA-256 pins and a
    /// private scratch parent. Never derive pins from an untrusted launch request.
    pub fn launch(
        directory: &Path,
        scratch: &Path,
        host_sha256: &str,
        library_sha256: &str,
    ) -> Result<Self, Error> {
        if !cfg!(target_os = "macos") {
            return Err(Error::Unsupported);
        }
        if !directory.is_absolute()
            || directory.canonicalize().map_err(|_| Error::Identity)? != directory
        {
            return Err(Error::Identity);
        }
        let images = tempfile::Builder::new()
            .prefix("hexagon-worker-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(scratch.canonicalize()?)?;
        let host = images.path().join(HOST);
        let library = images.path().join(LIBRARY);
        pin_image(&directory.join(HOST), &host, host_sha256, 0o500)?;
        pin_image(&directory.join(LIBRARY), &library, library_sha256, 0o400)?;
        let mut token = [0u8; 32];
        getrandom::fill(&mut token).map_err(|_| Error::Handshake)?;
        let mut child = Command::new(host)
            .env_clear()
            .env("TMPDIR", images.path())
            .env("HOME", images.path())
            .env("CFFIXED_USER_HOME", images.path())
            .env("XDG_CACHE_HOME", images.path())
            .current_dir(images.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child.stdin.take().expect("configured pipe");
        let output = BufReader::new(TimedPipe {
            pipe: child.stdout.take().expect("configured pipe"),
            until: Instant::now() + DEADLINE,
        });
        let mut connection = Connection {
            child,
            input,
            output,
            seq: 0,
            challenge: token.iter().map(|b| format!("{b:02x}")).collect(),
        };
        let facts: Probe =
            serde_json::from_value(connection.exchange("hello")?).map_err(|_| Error::Handshake)?;
        if facts.abi != 1 {
            return Err(Error::Version);
        }
        if !facts.main_loop
            || facts.actions
            || facts.permissions > 7
            || facts.preparation > 3
            || facts.image.canonicalize().ok().as_ref() != Some(&library)
        {
            return Err(Error::Handshake);
        }
        Ok(Self {
            connection: Some(connection),
            facts,
            images,
        })
    }
    /// Snapshot of nonprompting startup checks. Use ping for current liveness.
    pub fn probe(&self) -> &Probe {
        &self.facts
    }
    pub fn pid(&self) -> Option<u32> {
        self.connection.as_ref().map(|c| c.child.id())
    }

    pub fn ping(&mut self) -> Result<(), Error> {
        let result = self
            .connection
            .as_mut()
            .ok_or(Error::Disconnected)?
            .exchange("ping");
        if matches!(&result,Ok(facts) if *facts==json!({})) {
            return Ok(());
        }
        self.connection.take();
        Err(result.err().unwrap_or(Error::Handshake))
    }

    pub fn close(mut self) -> Result<(), Error> {
        let exit = self
            .connection
            .take()
            .ok_or(Error::Disconnected)
            .and_then(Connection::close);
        // C02 review: TempDir's destructor ignores removal errors. A successful
        // close receipt must cover reaping AND reclamation of this exact pair.
        let path = self.images.path().to_owned();
        self.images
            .close()
            .map_err(|source| Error::Cleanup { path, source })?;
        exit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::io::Write;

    proptest! {
        #[test]
        fn private_reply_requires_this_version_process_request_and_challenge(
            version in any::<bool>(), pid in any::<bool>(), seq in any::<bool>(),
            token in any::<bool>(), method in any::<bool>()
        ) {
            let value=json!({"protocol":if version {1}else{2},"pid":if pid {10}else{11},
                "seq":if seq {2}else{1},"challenge":if token {"ours"}else{"old"},
                "method":if method {"ping"}else{"hello"},"facts":{}});
            let result=checked_reply(&serde_json::to_vec(&value).unwrap(),2,10,"ours","ping");
            prop_assert_eq!(result.is_ok(),version && pid && seq && token && method);
            if !version {prop_assert!(matches!(result,Err(Error::Version)));}
        }
    }

    #[test]
    fn incomplete_pipe_has_one_deadline_even_after_a_partial_reply() {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(b"partial").unwrap();
        let mut reader = BufReader::new(TimedPipe {
            pipe: child.stdout.take().unwrap(),
            until: Instant::now() + Duration::from_millis(80),
        });
        let result = frame::read_frame(&mut reader, 8192);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wrong_path_hash_or_signature_never_starts_a_worker_or_retains_images() {
        let images = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let dir = images.path().canonicalize().unwrap();
        let bytes = b"synthetic non-executable fixture";
        fs::write(dir.join(HOST), bytes).unwrap();
        for digest in ["0".repeat(64), format!("{:x}", Sha256::digest(bytes))] {
            assert!(matches!(
                NativeHost::launch(&dir, scratch.path(), &digest, "unused"),
                Err(Error::Identity)
            ));
            assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 0);
        }
        let alias = dir.join("alias");
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        assert!(matches!(
            NativeHost::launch(&alias, scratch.path(), "unused", "unused"),
            Err(Error::Identity)
        ));
    }
}
