//! Authoritative Git remote resolution (`git remote get-url <remote>`).
//!
//! Security boundary (`P0-8`, `INV-ADE-28`):
//! - Executes `/usr/bin/git` with `env_clear()`, disabled hooks/fsmonitor/ext protocol/credential
//!   helper, an independent wall-clock timeout, bounded stdout capture, and PGID reaping.
//! - Strips any embedded `userinfo@` credentials and rejects `ext::`, local paths, traversal
//!   segments, control characters, or secrets detected by `SecretRedactor`.
//! - Zero hardcoded organization names.

use crate::{Error, Result};
use hex_core::SecretRedactor;
use hex_protocol::GitRemoteInfo;
use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use std::{
    io::Read,
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Hard wall-clock deadline for a single `git remote get-url` invocation.
pub const REMOTE_RESOLVE_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum UTF-8 bytes captured from `git remote get-url` stdout.
pub const MAX_REMOTE_URL_BYTES: usize = 4_096;

/// Resolves the authoritative `origin` remote of a canonical repository directory.
pub fn resolve_origin_remote(repo_dir: &Path) -> Result<Option<GitRemoteInfo>> {
    resolve_named_remote(repo_dir, "origin")
}

/// Resolves a named Git remote (e.g., `"origin"`) of a canonical repository directory.
///
/// Returns `Ok(None)` when the remote does not exist or its URL cannot be normalized to an
/// authoritative `(host, owner, repo)` coordinate; returns `Err(Error::Timeout)` on deadline
/// expiration and `Err(Error::Denied)` / `Err(Error::Invalid)` on rejected inputs.
pub fn resolve_named_remote(repo_dir: &Path, remote_name: &str) -> Result<Option<GitRemoteInfo>> {
    if !is_safe_remote_name(remote_name) {
        return Err(Error::Invalid);
    }
    if !repo_dir.is_absolute() || repo_dir.canonicalize()? != repo_dir || !repo_dir.is_dir() {
        return Err(Error::Denied);
    }
    let Some(raw) = run_git_remote_get_url(repo_dir, remote_name, REMOTE_RESOLVE_TIMEOUT)? else {
        return Ok(None);
    };
    Ok(parse_git_remote_url(&raw, remote_name))
}

/// Parses an SSH (`git@host:owner/repo.git`), `ssh://`, `https://`, `http://`, or `git://`
/// remote URL into a credential-free [`GitRemoteInfo`].
#[must_use]
pub fn parse_git_remote_url(raw_url: &str, remote_name: &str) -> Option<GitRemoteInfo> {
    if !is_safe_remote_name(remote_name) {
        return None;
    }
    let trimmed = raw_url.lines().next()?.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_REMOTE_URL_BYTES
        || trimmed.chars().any(char::is_control)
        || trimmed
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("ext::"))
    {
        return None;
    }

    let (authority, path_part) = if let Some((scheme, rest)) = trimmed.split_once("://") {
        let lower_scheme = scheme.to_ascii_lowercase();
        if !matches!(lower_scheme.as_str(), "https" | "http" | "ssh" | "git") {
            return None;
        }
        let (auth, path) = rest.split_once('/')?;
        (auth, path)
    } else if let Some((auth, path)) = trimmed.split_once(':') {
        // SCP-style SSH: `[user@]host:owner/repo[.git]`. Reject local paths like `/a/b:c`.
        if auth.contains('/') || auth.contains('\\') || path.starts_with('/') {
            return None;
        }
        (auth, path)
    } else {
        return None;
    };

    // Strip any embedded credentials (`user:token@host` -> `host`).
    let host_port = match authority.rsplit_once('@') {
        Some((_, host_part)) => host_part,
        None => authority,
    };
    let host = normalize_host(host_port)?;

    // Reject query or fragment smuggling on remote URLs.
    if path_part.contains(['?', '#', '\\']) {
        return None;
    }
    let cleaned_path = path_part.trim_start_matches('/').trim_end_matches('/');
    let without_git = cleaned_path.strip_suffix(".git").unwrap_or(cleaned_path);
    let mut segments = without_git.split('/');
    let owner = segments.next()?;
    let repo = segments.next()?;
    if segments.next().is_some() || !is_safe_slug(owner) || !is_safe_slug(repo) {
        return None;
    }

    let redactor = SecretRedactor::new();
    if redactor.inspect(&host).is_err()
        || redactor.inspect(owner).is_err()
        || redactor.inspect(repo).is_err()
        || redactor.inspect(remote_name).is_err()
    {
        return None;
    }

    Some(GitRemoteInfo {
        host,
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        remote_name: remote_name.to_owned(),
    })
}

fn is_safe_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

fn is_safe_slug(seg: &str) -> bool {
    !matches!(seg, "" | "." | "..")
        && seg.len() <= 128
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn normalize_host(host_port: &str) -> Option<String> {
    if host_port.is_empty() || host_port.len() > 255 || host_port.contains(['/', '\\', ' ']) {
        return None;
    }
    // Reject bracketed IPv6 or literal IPs without valid DNS labels for GitHub/GHE hosts.
    let raw_host = match host_port.rsplit_once(':') {
        Some((h, port)) => {
            if port.is_empty()
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().is_none_or(|p| p == 0)
            {
                return None;
            }
            h
        }
        None => host_port,
    };
    let lower = raw_host.to_ascii_lowercase();
    if lower.is_empty() || lower.starts_with('.') || lower.ends_with('.') {
        return None;
    }
    let valid_labels = lower.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    valid_labels.then_some(lower)
}

fn run_git_remote_get_url(
    repo_dir: &Path,
    remote_name: &str,
    timeout: Duration,
) -> Result<Option<String>> {
    let mut cmd = Command::new("/usr/bin/git");
    cmd.env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(repo_dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "credential.helper=",
            "remote",
            "get-url",
            "--",
            remote_name,
        ])
        .process_group(0);

    let mut child = cmd.spawn()?;
    let group = Pid::from_raw(child.id() as i32);
    if group.as_raw() <= 1 || getpgid(Some(group)) != Ok(group) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Denied);
    }

    let Some(mut stdout) = child.stdout.take() else {
        reap_group(&mut child, group);
        return Err(Error::Invalid);
    };

    let deadline = Instant::now() + timeout;
    let mut output = Vec::with_capacity(256);
    let mut buf = [0u8; 512];
    let mut timed_out = false;
    let mut exceeded = false;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            timed_out = true;
            break;
        }
        let ms = remaining.as_nanos().div_ceil(1_000_000).min(1_000) as u16;
        let mut fds = [PollFd::new(stdout.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(ms)) {
            Err(Errno::EINTR) | Ok(0) => continue,
            Err(err) => {
                reap_group(&mut child, group);
                return Err(std::io::Error::from_raw_os_error(err as i32).into());
            }
            Ok(_) => {}
        }
        let Some(revents) = fds[0].revents() else {
            break;
        };
        if revents.contains(PollFlags::POLLIN) {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if output.len().saturating_add(n) > MAX_REMOTE_URL_BYTES {
                        exceeded = true;
                        break;
                    }
                    output.extend_from_slice(&buf[..n]);
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    reap_group(&mut child, group);
                    return Err(err.into());
                }
            }
        } else if revents.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)
        {
            break;
        }
    }

    drop(stdout);
    if timed_out {
        reap_group(&mut child, group);
        return Err(Error::Timeout);
    }
    if exceeded {
        reap_group(&mut child, group);
        return Err(Error::Invalid);
    }

    let status = wait_bounded(&mut child, group, deadline)?;
    if !status.success() {
        return Ok(None);
    }
    let text = String::from_utf8(output).map_err(|_| Error::Invalid)?;
    Ok(Some(text))
}

fn wait_bounded(
    child: &mut std::process::Child,
    group: Pid,
    deadline: Instant,
) -> Result<std::process::ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            let _ = killpg(group, Signal::SIGKILL);
            return Ok(status);
        }
        if Instant::now() >= deadline {
            reap_group(child, group);
            return Err(Error::Timeout);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn reap_group(child: &mut std::process::Child, group: Pid) {
    let _ = killpg(group, Signal::SIGTERM);
    thread::sleep(Duration::from_millis(20));
    let _ = killpg(group, Signal::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
    let until = Instant::now() + Duration::from_millis(200);
    while killpg(group, None) != Err(Errno::ESRCH) && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
}
