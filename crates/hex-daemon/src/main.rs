#![forbid(unsafe_code)]
use hex_daemon::{Error, Result, platform::Release, transport::serve_with_release};
use std::{io::Read, process::ExitCode};

fn run() -> Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() == 2 && args[1] == "--ade-mcp-stdio" {
        return hex_daemon::mcp::run_ade_mcp_stdio_bridge();
    }
    let root = std::env::args_os().nth(1).ok_or(Error::Invalid)?;
    // The launching shell passes a fresh 256-bit application key via a
    // private pipe. Never accept credentials via argv, env or disk.
    let mut key = zeroize::Zeroizing::new([0; 32]);
    use std::os::fd::AsFd;
    // Avoid buffered read-ahead when the trusted launcher opts into the
    // local generation channel following the application proof.
    let mut bootstrap = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    // Without a complete application key we cannot authenticate even the
    // offline service. Bound the entire preface, including a stalled pipe.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut remaining: &mut [u8] = key.as_mut();
    while !remaining.is_empty() {
        use nix::poll::{PollFd, PollFlags, poll};
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .ok_or(Error::Timeout)?;
        let mut fds = [PollFd::new(bootstrap.as_fd(), PollFlags::POLLIN)];
        if poll(&mut fds, (left.as_millis() + 1) as u16).map_err(|_| Error::Stopped)? == 0 {
            return Err(Error::Timeout);
        }
        let n = bootstrap.read(remaining)?;
        if n == 0 {
            return Err(Error::Eof);
        }
        remaining = &mut remaining[n..];
    }
    // Keep just the owned bootstrap descriptor. A duplicate on fd 0
    // prevents EOF after the producer half-closes a broken handshake.
    nix::unistd::dup2_stdin(std::fs::File::open("/dev/null")?).map_err(|_| Error::Stopped)?;
    // An optional offline release is supplied by the trusted host, never a driver.
    let mut args = std::env::args_os().skip(2);
    let release = if let Some(staged) = args.next() {
        if staged == "--loopback-v1" || staged == "--live-v1" {
            if args.next().is_some() {
                return Err(Error::Invalid);
            }
            let mut data = vec![];
            let synthetic = if staged == "--loopback-v1" {
                bootstrap.take(16385).read_to_end(&mut data)?;
                if data.len() > 16384 {
                    return Err(Error::Invalid);
                }
                Some(data.as_slice())
            } else {
                None
            };
            return hex_daemon::transport::serve_live(std::path::Path::new(&root), *key, synthetic);
        }
        if staged == "--local-composer-v1" {
            if args.next().is_some() {
                return Err(Error::Invalid);
            }
            let fd: std::os::fd::OwnedFd = bootstrap.into();
            return hex_daemon::transport::serve_with_composer(
                std::path::Path::new(&root),
                *key,
                fd.into(),
            );
        }
        let version = args.next().ok_or(Error::Invalid)?;
        let digest = args.next().ok_or(Error::Invalid)?;
        let hex = digest
            .to_str()
            .filter(|s| s.len() == 64 && s.is_ascii())
            .ok_or(Error::Invalid)?;
        let mut sum = [0; 32];
        for (i, b) in sum.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| Error::Invalid)?;
        }
        let home = std::env::var_os("HOME").ok_or(Error::Invalid)?;
        Some(
            Release::codex(version.to_str().ok_or(Error::Invalid)?, sum)?
                .preview(std::path::Path::new(&staged), std::path::Path::new(&home))?,
        )
    } else {
        None
    };
    serve_with_release(std::path::Path::new(&root), *key, release)
}
fn main() -> ExitCode {
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
