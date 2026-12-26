//! One exec per match. RunRef retains exclusive wait ownership until group cleanup.
use super::*;
use crate::platform::{Cleanup, RunRef};
use hex_core::{SecretRedactor, user_hooks::*};
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::unistd::{Pid, getpgid};
use std::{
    io::{self, Read, Write},
    os::fd::AsFd,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 64 * 1024;

fn nonblocking(fd: &impl AsFd) -> Result<()> {
    fcntl(fd, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| Error::Stopped)?;
    Ok(())
}

fn drain(reader: &mut impl Read, bytes: &mut Vec<u8>) -> Result<bool> {
    let mut buf = [0; 8192];
    match reader.read(&mut buf) {
        Ok(0) => Ok(true),
        Ok(n) => {
            bytes.extend_from_slice(&buf[..n.min((LIMIT + 1).saturating_sub(bytes.len()))]);
            Ok(false)
        }
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Darwin does not support exec of /dev/fd/N. Execute the hashed copy by
// volume/file ID and keep its read handle open through interpreter startup.
struct Pinned {
    path: std::path::PathBuf,
    _reader: std::fs::File,
    _dir: tempfile::TempDir,
}

fn pin(spec: &UserToolHookSpec, cancel: &TurnCancel, deadline: Instant) -> Result<Option<Pinned>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let Some(expected) = spec.expected_digest else {
        return Ok(None);
    };
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(&spec.command)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 {
        return Err(Error::Denied);
    }
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = dir.path().join("hook");
    let mut copy = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o500)
        .open(&path)?;
    let mut digest = hex_core::Sha256::new();
    let mut buf = [0; 32768];
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        copy.write_all(&buf[..n])?;
    }
    if digest.finalize() != expected {
        return Err(Error::Denied);
    }
    let stamp = copy.metadata()?;
    let path = std::path::PathBuf::from(format!("/.vol/{}/{}", stamp.dev(), stamp.ino()));
    let reader = std::fs::File::open(&path)?;
    let got = reader.metadata()?;
    if (got.dev(), got.ino()) != (stamp.dev(), stamp.ino()) {
        return Err(Error::Denied);
    }
    drop(copy);
    Ok(Some(Pinned {
        path,
        _reader: reader,
        _dir: dir,
    }))
}

fn exec(
    spec: &UserToolHookSpec,
    cwd: &Path,
    mut input: &[u8],
    deadline: Instant,
    command: &Path,
    cancel: &TurnCancel,
) -> Result<(HookExit, Vec<u8>, Vec<u8>)> {
    if cancel.is_cancelled() {
        return Err(Error::Stale);
    }
    if Instant::now() >= deadline {
        return Ok((HookExit::TimedOut, Vec::new(), Vec::new()));
    }
    let (stdin, writer) = io::pipe()?;
    let (mut output, stdout) = io::pipe()?;
    let (mut error, stderr) = io::pipe()?;
    nonblocking(&writer)?;
    nonblocking(&output)?;
    nonblocking(&error)?;
    let env = crate::scm::build_hook_env(
        &[("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")],
        &[],
    )?;
    let mut run = RunRef::launch(
        Command::new(command)
            .args(&spec.args)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .env("HEX_HOOK_DEPTH", "1")
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr),
        false,
    )?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut sink = Some(writer);
    let timed_out = loop {
        if cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        if Instant::now() >= deadline {
            break true;
        }
        if let Some(w) = sink.as_mut() {
            match w.write(input) {
                Ok(n) => input = &input[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => input = &[],
                Err(e) => return Err(e.into()),
            }
            if input.is_empty() {
                sink = None;
            }
        }
        let done = drain(&mut output, &mut out)? & drain(&mut error, &mut err)?;
        // Closing both pipes does not settle the hook. Observe exit without reaping the leader.
        if done && getpgid(Some(Pid::from_raw(run.owned_group()))) == Err(nix::errno::Errno::ESRCH)
        {
            break false;
        }
        thread::sleep(Duration::from_millis(2));
    };
    let report = run.stop();
    let exit = match report.leader_exit.and_then(|s| s.code()) {
        Some(2) => HookExit::Exited(2),
        _ if timed_out => HookExit::TimedOut,
        Some(code) if report.group_cleanup == Cleanup::Confirmed => HookExit::Exited(code),
        _ => HookExit::SpawnFailed,
    };
    Ok((exit, out, err))
}

pub(super) struct Reply {
    pub decision: HookDecision,
    pub updated: Option<Value>,
    pub feedback: String,
    pub warning: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Verdict {
    decision: String,
    updated_input: Option<Value>,
    reason: Option<String>,
    feedback: Option<String>,
}

fn parse(bytes: &[u8], pre: bool) -> (HookStdout, Option<Verdict>) {
    let invalid = (HookStdout::InvalidJson, None);
    if bytes.len() > LIMIT {
        return invalid;
    }
    let Ok(s) = std::str::from_utf8(bytes) else {
        return invalid;
    };
    let s = s.trim();
    if s.is_empty() {
        return (HookStdout::Empty, None);
    }
    let Ok(value) = serde_json::from_str::<Value>(s) else {
        return if s.starts_with(['{', '[', '"']) {
            invalid
        } else {
            (HookStdout::Text, None)
        };
    };
    if value
        .get("updatedInput")
        .is_some_and(|v| !pre || !v.is_object())
    {
        return invalid;
    }
    let Ok(v) = serde_json::from_str::<Verdict>(s) else {
        return invalid;
    };
    let decision = match v.decision.as_str() {
        "allow" => HookDecision::Allow,
        "ask" if pre => HookDecision::Ask,
        "deny" => HookDecision::Deny,
        _ => return invalid,
    };
    (
        HookStdout::Json(decision, v.updated_input.is_some()),
        Some(v),
    )
}

pub(super) fn invoke(
    spec: &UserToolHookSpec,
    cwd: &Path,
    input: &[u8],
    cancel: &TurnCancel,
) -> Result<Reply> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(spec.timeout_ms));
    let attempted = match pin(spec, cancel, deadline) {
        Ok(pinned) => {
            let command = pinned
                .as_ref()
                .map_or_else(|| Path::new(&spec.command), |p| p.path.as_path());
            exec(spec, cwd, input, deadline, command, cancel)
        }
        Err(Error::Timeout) => Ok((HookExit::TimedOut, Vec::new(), Vec::new())),
        Err(e) => return Err(e),
    };
    let (exit, out, err) = match attempted {
        Ok(v) => v,
        Err(Error::Stale) => return Err(Error::Stale),
        Err(_) => (HookExit::SpawnFailed, Vec::new(), Vec::new()),
    };
    let (stdout, verdict) = parse(&out, spec.event == HookEvent::PreToolUse);
    let outcome = evaluate_user_hook_exit(exit, stdout, spec.on_failure);
    let warning = outcome.warning;
    if warning {
        let _ = writeln!(
            io::stderr(),
            "User hook produced no usable verdict ({})",
            match exit {
                HookExit::TimedOut => "timeout",
                HookExit::SpawnFailed => "launch or cleanup",
                HookExit::Exited(_) => "exit or output",
            }
        );
    }
    let mut updated = None;
    // A replacement is a proposal only. No caller can execute it as Allow.
    let decision = if outcome.updated_input()
        && let HookStdout::Json(d, true) = stdout
    {
        updated = verdict.as_ref().and_then(|v| v.updated_input.clone());
        d
    } else {
        outcome.merge(HookDecision::Allow, None)
    };
    let text = if matches!(exit, HookExit::Exited(0)) {
        verdict
            .and_then(|v| v.reason.or(v.feedback))
            .unwrap_or_default()
    } else if err.len() <= LIMIT {
        String::from_utf8(err).unwrap_or_default()
    } else {
        String::new()
    };
    Ok(Reply {
        decision,
        updated,
        feedback: hook_feedback(&text, &SecretRedactor::new()),
        warning,
    })
}

#[cfg(test)]
#[test]
fn checked_copy_survives_source_and_name_replacement() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source");
    let bytes = b"#!/bin/sh\nexit 2\n";
    std::fs::write(&source, bytes)?;
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700))?;
    let mut spec = UserToolHookSpec::new(
        "pin",
        HookEvent::PreToolUse,
        source.to_str().ok_or(Error::Invalid)?,
    );
    spec.expected_digest = Some(hex_core::sha256(bytes));
    let cancel = TurnCancel::default();
    let deadline = Instant::now() + Duration::from_millis(u64::from(spec.timeout_ms));
    let pinned = pin(&spec, &cancel, deadline)?.ok_or(Error::Denied)?;
    let name = pinned._dir.path().join("hook");
    std::fs::rename(&name, pinned._dir.path().join("moved"))?;
    for path in [&name, &source] {
        std::fs::write(path, "#!/bin/sh\ntouch forbidden\n")?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    let result = exec(&spec, dir.path(), b"{}", deadline, &pinned.path, &cancel)?;
    assert!(matches!(result.0, HookExit::Exited(2)));
    assert!(!dir.path().join("forbidden").exists());
    assert!(pin(&spec, &cancel, deadline).is_err());
    let expired = Instant::now();
    assert!(matches!(pin(&spec, &cancel, expired), Err(Error::Timeout)));
    cancel.cancel();
    assert!(pin(&spec, &cancel, deadline).is_err());
    Ok(())
}
