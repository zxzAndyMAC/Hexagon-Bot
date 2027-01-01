#![forbid(unsafe_code)]
use super::*;
use nix::sys::signal::{Signal, killpg};
use std::os::unix::process::ExitStatusExt;

const POLL: Duration = Duration::from_millis(5);
const BUDGET: Duration = Duration::from_millis(1500);

#[cfg(any(
    target_os = "android",
    target_os = "freebsd",
    target_os = "haiku",
    all(target_os = "linux", not(target_env = "uclibc"))
))]
fn grace(id: Pid) {
    use nix::sys::wait::{Id, WaitPidFlag as F, WaitStatus, waitid};
    let end = Instant::now() + Duration::from_millis(250);
    while Instant::now() < end {
        match waitid(Id::Pid(id), F::WEXITED | F::WNOHANG | F::WNOWAIT) {
            Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => std::thread::sleep(POLL),
            _ => break,
        }
    }
}

#[cfg(not(any(
    target_os = "android",
    target_os = "freebsd",
    target_os = "haiku",
    all(target_os = "linux", not(target_env = "uclibc"))
)))]
fn grace(id: Pid) {
    // Darwin reports ESRCH for an exited, unreaped leader. Keep the full fallback
    // grace unless exit is observable, and keep the PID reserved through KILL.
    let until = Instant::now() + Duration::from_millis(120);
    while Instant::now() < until {
        if cfg!(target_os = "macos") && getpgid(Some(id)) == Err(Errno::ESRCH) {
            break;
        }
        std::thread::sleep(POLL);
    }
}

fn confirm(id: Pid) -> Cleanup {
    confirm_with(|| killpg(id, None))
}

fn confirm_with(mut probe: impl FnMut() -> nix::Result<()>) -> Cleanup {
    let until = Instant::now() + BUDGET;
    loop {
        match probe() {
            Err(Errno::ESRCH) => return Cleanup::Confirmed,
            // Darwin can report EPERM while the last descendant is exiting.
            Err(e) if !matches!(e, Errno::EINTR | Errno::EPERM) => return Cleanup::Unknown,
            Ok(()) if Instant::now() >= until => return Cleanup::Partial,
            _ if Instant::now() >= until => return Cleanup::Unknown,
            _ => std::thread::sleep(POLL),
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.child.stdin.take();
        self.child.stdout.take();
        // Keep the leader unreaped until the last signal pins the PGID.
        let owned = self.owned();
        if !owned {
            let _ = self.child.kill();
        } else if killpg(self.id, Signal::SIGTERM) != Err(Errno::ESRCH) {
            grace(self.id);
            if !self.owned() || killpg(self.id, Signal::SIGKILL).is_err() {
                let _ = self.child.kill();
            }
        }
        let until = Instant::now() + BUDGET;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(exit)) => break Some(exit),
                Err(e) if e.kind() != std::io::ErrorKind::Interrupted => break None,
                _ if Instant::now() >= until => break None,
                _ => std::thread::sleep(POLL),
            }
        };
        let group = if owned && status.is_some() {
            confirm(self.id)
        } else {
            Cleanup::Unknown
        };
        let _ = self.cancel.0.exit.set(GroupExit {
            leader_reaped: status.is_some(),
            code: status.and_then(|s| s.code()),
            signal: status.and_then(|s| s.signal()),
            group,
        });
    }
}

#[cfg(test)]
#[test]
fn v414_group_term_grace() -> std::io::Result<()> {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    let cancel = TurnCancel::default();
    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        "trap 'sleep 0.07; exit 23' TERM; printf x; while :; do :; done",
    ])
    .process_group(0)
    .stdout(std::process::Stdio::piped());
    let mut group =
        Group::start(&mut cmd, cancel.clone()).map_err(|_| std::io::Error::other("start"))?;
    group
        .child
        .stdout
        .as_mut()
        .ok_or(std::io::ErrorKind::BrokenPipe)?
        .read_exact(&mut [0])?;
    drop(group);
    let exit = cancel.group_exit().ok_or(std::io::ErrorKind::NotFound)?;
    assert_eq!(exit.code, Some(23));
    assert_eq!(exit.group, Cleanup::Confirmed);
    Ok(())
}

#[cfg(test)]
#[test]
fn v414_probe_waits_for_group_and_preserves_partial() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut child = Command::new("/bin/sleep")
        .arg("5")
        .process_group(0)
        .spawn()?;
    let id = Pid::from_raw(child.id() as i32);
    let result = confirm(id);
    child.kill()?;
    child.wait()?;
    assert_eq!(result, Cleanup::Partial);
    let mut child = Command::new("/bin/sleep")
        .arg("0.75")
        .process_group(0)
        .spawn()?;
    let id = Pid::from_raw(child.id() as i32);
    let waiter = std::thread::spawn(move || child.wait());
    let result = confirm(id);
    waiter.join().map_err(|_| std::io::Error::other("wait"))??;
    assert_eq!(result, Cleanup::Confirmed);
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn v414_fast_exit_keeps_pid_reserved_without_sleeping_out_grace() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let cancel = TurnCancel::default();
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("5").process_group(0);
    let group =
        Group::start(&mut cmd, cancel.clone()).map_err(|_| std::io::Error::other("start"))?;
    let start = Instant::now();
    drop(group);
    let elapsed = start.elapsed();
    let exit = cancel.group_exit().ok_or(std::io::ErrorKind::NotFound)?;
    assert!(exit.leader_reaped && exit.group == Cleanup::Confirmed);
    assert!(elapsed < Duration::from_millis(100), "{elapsed:?}");
    Ok(())
}

#[cfg(test)]
#[test]
fn v414_probe_requires_esrch_after_transient_permission_error() {
    let mut probes = [Err(Errno::EPERM), Err(Errno::ESRCH)].into_iter();
    assert_eq!(
        confirm_with(|| probes.next().unwrap_or(Err(Errno::EINVAL))),
        Cleanup::Confirmed
    );
    assert_eq!(probes.len(), 0);
    assert_eq!(confirm_with(|| Err(Errno::EPERM)), Cleanup::Unknown);
    assert_eq!(confirm_with(|| Err(Errno::EINVAL)), Cleanup::Unknown);
}
