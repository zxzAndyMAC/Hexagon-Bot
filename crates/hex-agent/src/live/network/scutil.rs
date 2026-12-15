//! A dropped request closes the receiver. The blocking owner still kills and
//! waits for the child even if the caller's current-thread runtime shuts down.
use super::*;
use std::{
    io::{ErrorKind, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    time::Instant,
};
use tokio::sync::oneshot;

const LIMIT: usize = 32768;
const POLL: Duration = Duration::from_millis(10);
const TIMEOUT: Duration = Duration::from_secs(1);
type Output = Result<Zeroizing<Vec<u8>>>;

pub(super) async fn system_proxy(url: &Url) -> Result<Option<reqwest::Proxy>> {
    let (tx, rx) = oneshot::channel();
    let deadline = Instant::now() + TIMEOUT;
    tokio::task::spawn_blocking(move || {
        let output = read_proxy(&tx, deadline);
        let _ = tx.send(output);
    });
    let bytes = tokio::time::timeout(TIMEOUT, rx)
        .await
        .map_err(|_| AgentError::Timeout)?
        .map_err(|_| Unavailable)??;
    mac_https(std::str::from_utf8(&bytes).map_err(|_| Unavailable)?, url)
}

fn read_proxy(tx: &oneshot::Sender<Output>, deadline: Instant) -> Output {
    let (reader, writer) = UnixStream::pair().map_err(|_| Unavailable)?;
    reader
        .set_read_timeout(Some(POLL))
        .map_err(|_| Unavailable)?;
    if tx.is_closed() || Instant::now() >= deadline {
        return Err(AgentError::Timeout);
    }
    let child = Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .spawn()
        .map_err(|_| Unavailable)?;
    collect(child, reader, tx, deadline)
}

fn collect(
    mut child: Child,
    mut reader: impl Read,
    tx: &oneshot::Sender<Output>,
    deadline: Instant,
) -> Output {
    let mut output = Zeroizing::new(vec![0u8; LIMIT + 1]);
    let mut used = 0;
    let error = loop {
        if tx.is_closed() {
            break Stale;
        }
        if Instant::now() >= deadline {
            break AgentError::Timeout;
        }
        match reader.read(&mut output[used..]) {
            Ok(0) => match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    output.truncate(used);
                    return Ok(output);
                }
                Ok(Some(_)) => return Err(Unavailable),
                Ok(None) => std::thread::sleep(POLL),
                Err(_) => break Unavailable,
            },
            Ok(n) => {
                used += n;
                if used > LIMIT {
                    break Unavailable;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(_) => break Unavailable,
        }
    };
    let _ = child.kill();
    child.wait().map_err(|_| Unavailable)?;
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    use std::io;
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("fixture"))
        }
    }

    #[tokio::test]
    async fn bounded_read_reaps_child_on_all_exits()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        for mode in [
            "overflow", "broken", "timeout", "cancel", "success", "nonzero",
        ] {
            let (reader, writer) = UnixStream::pair()?;
            reader.set_read_timeout(Some(POLL))?;
            let mut cmd = match mode {
                "success" => Command::new("/usr/bin/true"),
                "nonzero" => Command::new("/usr/bin/false"),
                _ => {
                    let mut c = Command::new("/bin/sleep");
                    c.arg("10");
                    c
                }
            };
            let child = cmd
                .env_clear()
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::from(OwnedFd::from(writer)))
                .spawn()?;
            drop(cmd);
            let pid = Pid::from_raw(child.id() as i32);
            let (tx, rx) = oneshot::channel();
            let handle = tokio::task::spawn_blocking(move || {
                let deadline = Instant::now()
                    + if mode == "timeout" {
                        Duration::from_millis(35)
                    } else {
                        TIMEOUT
                    };
                match mode {
                    "overflow" => collect(child, io::repeat(0), &tx, deadline),
                    "broken" => collect(child, Broken, &tx, deadline),
                    _ => collect(child, reader, &tx, deadline),
                }
            });
            if mode == "cancel" {
                tokio::time::sleep(POLL).await;
                drop(rx);
            }
            let result = tokio::time::timeout(TIMEOUT, handle).await??;
            match mode {
                "success" => assert!(result?.is_empty()),
                "timeout" => assert!(matches!(result, Err(AgentError::Timeout))),
                "cancel" => assert!(matches!(result, Err(Stale))),
                _ => assert!(matches!(result, Err(Unavailable))),
            }
            assert_eq!(kill(pid, None), Err(Errno::ESRCH));
        }
        Ok(())
    }
}
