//! Only the daemon's child search path may be extended. Never change process env.
use crate::{Result, denied};
use nix::unistd::{User, geteuid};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    os::unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_millis(1500);

fn baseline(home: &Path) -> Result<Vec<PathBuf>> {
    if !home.is_absolute() {
        return Err(denied());
    }
    let mut dirs = [
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    .map(PathBuf::from)
    .to_vec();
    dirs.extend(
        [
            ".local/bin",
            ".cargo/bin",
            ".opencode/bin",
            ".volta/bin",
            ".npm-global/bin",
            ".antigravity/antigravity/bin",
        ]
        .map(|d| home.join(d)),
    );
    Ok(dirs)
}

pub(crate) fn search_path(home: &Path, deadline: Instant) -> Result<OsString> {
    let mut dirs = baseline(home)?;
    for (root, leaf) in [
        (".nvm/versions/node", "bin"),
        (".fnm/node-versions", "installation/bin"),
        (".local/share/fnm/node-versions", "installation/bin"),
        (
            "Library/Application Support/fnm/node-versions",
            "installation/bin",
        ),
    ] {
        if Instant::now() >= deadline {
            return Err(denied());
        }
        if let Ok(entries) = fs::read_dir(home.join(root)) {
            let mut versions = entries
                .take(512)
                .take_while(|_| Instant::now() < deadline)
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name();
                    let version = name.to_str()?.strip_prefix('v')?;
                    if version.is_empty()
                        || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    {
                        return None;
                    }
                    let bin = e.path().join(leaf);
                    bin.is_dir().then_some(bin)
                })
                .collect::<Vec<_>>();
            versions.sort();
            dirs.extend(versions.into_iter().take(64));
        }
    }
    std::env::join_paths(dirs).map_err(|_| denied())
}

fn trusted(dir: &Path, home: &Path) -> bool {
    dir.is_absolute()
        && (dir.starts_with(home)
            || dir.starts_with("/opt/homebrew")
            || dir.starts_with("/usr/local"))
        && dir.canonicalize().is_ok_and(|p| p == dir)
        && dir.ancestors().all(|p| {
            fs::symlink_metadata(p).is_ok_and(|m| {
                m.is_dir()
                    && m.mode() & 0o022 == 0
                    && (m.uid() == 0 || m.uid() == geteuid().as_raw())
            })
        })
}

fn merge(base: OsString, home: &Path, output: &[u8]) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&base).collect();
    let path = std::str::from_utf8(output)
        .ok()?
        .strip_prefix("\0HEX_PATH\0")?
        .strip_suffix('\0')?;
    if path.chars().any(char::is_control) || path.len() > 16384 {
        return None;
    }
    for dir in std::env::split_paths(path).take(128) {
        if !dirs.contains(&dir) && trusted(&dir, home) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()
}

fn read(shell: &Path, home: &Path, limit: Duration) -> Option<Vec<u8>> {
    run(
        shell,
        home,
        limit,
        ["-ilc", r#"builtin printf '\0HEX_PATH\0%s\0' "$PATH""#],
    )
}
fn run(shell: &Path, home: &Path, limit: Duration, args: [&str; 2]) -> Option<Vec<u8>> {
    let deadline = Instant::now() + limit;
    let (mut reader, writer) = UnixStream::pair().ok()?;
    let child = Command::new(shell)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .current_dir(home)
        .process_group(0)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(writer)))
        .spawn()
        .ok()?;
    let child = Group {
        child,
        finished: false,
    };
    let mut bytes = Vec::new();
    let result = (|| {
        let mut buf = [0; 4096];
        loop {
            reader
                .set_read_timeout(Some(deadline.checked_duration_since(Instant::now())?))
                .ok()?;
            let n = reader.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
            if bytes.len() > 16400 {
                return None;
            }
        }
        while Instant::now() < deadline {
            #[cfg(target_os = "macos")]
            if crate::native::Native::shell_exited(child.child.id() as i32) == 1 {
                return Some(bytes);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    })();
    drop(reader);
    let mut child = child;
    let success = child.finish();
    result.filter(|_| success)
}

// The blocking job owns the child even after the caller's deadline expires.
struct Group {
    child: std::process::Child,
    finished: bool,
}
impl Drop for Group {
    fn drop(&mut self) {
        if !self.finished {
            self.finish();
        }
    }
}
impl Group {
    fn finish(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        crate::native::Native::retire_shell_group(self.child.id() as i32);
        #[cfg(not(target_os = "macos"))]
        let _ = self.child.kill();
        self.finished = true;
        self.child.wait().is_ok_and(|s| s.success())
    }
}

#[derive(Default, Clone, Copy, Debug, serde::Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Pending,
    Loaded,
    Timeout,
    Busy,
    UnsupportedShell,
    InvalidOutput,
    ProbeFailed,
}

#[derive(Default, Clone, Copy, serde::Serialize)]
pub struct Report {
    status: Status,
    directory_count: usize,
}

#[derive(Default)]
pub struct Shell {
    report: std::sync::Mutex<Report>,
    slot: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>>,
}

fn probe(home: &Path, deadline: Instant) -> Option<(OsString, Status)> {
    let base = search_path(home, deadline).ok()?;
    let user = User::from_uid(geteuid()).ok()??;
    if user.dir != home || !matches!(user.shell.to_str()?, "/bin/bash" | "/bin/zsh") {
        return Some((base, Status::UnsupportedShell));
    }
    let left = deadline.checked_duration_since(Instant::now())?;
    let Some(data) = read(&user.shell, home, left) else {
        return Some((
            base,
            if Instant::now() >= deadline {
                Status::Timeout
            } else {
                Status::ProbeFailed
            },
        ));
    };
    Some(match merge(base.clone(), home, &data) {
        Some(path) => (path, Status::Loaded),
        None => (base, Status::InvalidOutput),
    })
}
impl Shell {
    pub fn report(&self) -> Result<Report> {
        self.report.lock().map(|v| *v).map_err(|_| denied())
    }
    pub async fn path(&self, home: &Path) -> Result<OsString> {
        let start = Instant::now();
        let fallback = std::env::join_paths(baseline(home)?).map_err(|_| denied())?;
        *self.report.lock().map_err(|_| denied())? = Report::default();
        let slot = self
            .slot
            .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1)))
            .clone()
            .try_acquire_owned();
        let (path, status) = if let Ok(permit) = slot {
            let home = home.to_owned();
            let deadline = start + LIMIT - Duration::from_millis(50);
            let job = tauri::async_runtime::spawn_blocking(move || {
                let _permit = permit;
                probe(&home, deadline)
            });
            match tokio::time::timeout_at((start + LIMIT).into(), job).await {
                Ok(Ok(Some(result))) => result,
                Err(_) => (fallback, Status::Timeout),
                _ if Instant::now() >= deadline => (fallback, Status::Timeout),
                _ => (fallback, Status::ProbeFailed),
            }
        } else {
            (fallback, Status::Busy)
        };
        *self.report.lock().map_err(|_| denied())? = Report {
            status,
            directory_count: std::env::split_paths(&path).count(),
        };
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn group_leader_exits_first_and_pipe_holder_is_reaped() -> std::io::Result<()> {
        let t = tempfile::tempdir()?;
        let path = Path::new("/bin/sh");
        let start = Instant::now();
        assert!(
            run(
                path,
                t.path(),
                Duration::from_millis(900),
                ["-c", "/bin/sleep 15 & echo $! >child; exit 0"]
            )
            .is_none()
        );
        assert!(start.elapsed() < LIMIT);
        let pid = fs::read_to_string(t.path().join("child"))?;
        let until = Instant::now() + Duration::from_secs(1);
        while Command::new("/bin/kill")
            .env_clear()
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()?
            .success()
        {
            assert!(Instant::now() < until, "shell descendant still present");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            run(
                path,
                t.path(),
                Duration::from_millis(900),
                ["-c", "printf ok"]
            ),
            Some(b"ok".to_vec())
        );
        Ok(())
    }

    #[test]
    fn no_env_or_output_injection() -> std::io::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let base: OsString = "/usr/bin:/bin".into();
        let input = format!(
            "\0HEX_PATH\0/bin:.:/tmp:{}:{}\0",
            root.display(),
            root.display()
        );
        let result =
            merge(base.clone(), root, input.as_bytes()).ok_or(std::io::ErrorKind::InvalidData)?;
        let dirs: Vec<_> = std::env::split_paths(&result).collect();
        assert_eq!(&dirs[..2], [Path::new("/usr/bin"), Path::new("/bin")]);
        assert_eq!(dirs.len(), 2 + usize::from(trusted(root, root)));
        assert_eq!(merge(base.clone(), root, b"noise\0HEX_PATH\0/bin\0"), None);
        assert_eq!(merge(base, root, b"\0HEX_PATH\0/bin\nKEY=s\0"), None);
        let fake = root.join("test-shell");
        fs::write(&fake, "#!/bin/sh\nexec /bin/sleep 3\n")?;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700))?;
        let start = Instant::now();
        assert_eq!(read(&fake, root, Duration::from_millis(80)), None);
        assert!(start.elapsed() < LIMIT);
        Ok(())
    }
}
