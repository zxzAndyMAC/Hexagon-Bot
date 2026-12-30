use super::*;
use crate::platform::{Agent, TrustTier, probe_cache::Live};
use nix::sys::signal::{Signal, killpg};
use nix::{poll::PollFlags, unistd::Pid};
use ring::digest::{Context, SHA256};
use std::io::Read;
use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
const MAX_STDOUT: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
pub(super) fn supported(version: &str) -> bool {
    let mut parts = version.split('.').map(str::parse::<u32>);
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) if (a, b, c) >= (1, 5, 22))
}
// Once try_wait reaps the leader its process group ID is no longer ours to signal.
struct KillOnDrop(Child, bool);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if self.1 {
            return;
        }
        let pid = Pid::from_raw(self.0.id() as i32);
        if pid.as_raw() > 1 {
            let _ = killpg(pid, Signal::SIGKILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub(super) fn decode(bytes: &[u8], scope: &BillingScope, at: u64) -> Probe<Vec<QuotaSnapshot>> {
    if bytes.len() > MAX_STDOUT {
        return Err(ProbeError::Busy);
    }
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| ProbeError::Busy)?;
    if v["num_turns"].as_f64().is_some_and(|n| n != 0.0) {
        return Err(ProbeError::Offline);
    }
    if v["status"] != "SUCCESS" {
        return Err(match v["status"].as_str() {
            Some("OFFLINE" | "NOT_LOGGED_IN" | "UNAUTHENTICATED" | "SIGNED_OUT") => {
                ProbeError::Offline
            }
            _ => ProbeError::Busy,
        });
    }
    if v["num_turns"].as_u64() != Some(0)
        || (!v["conversation_id"].is_null() && v["conversation_id"] != "")
    {
        return Err(ProbeError::Busy);
    }
    parse_windows(scope, Source::AgyUsageCli, at, &v)
}
pub(super) fn run(live: &Live, home: &Path, scope: &BillingScope) -> Probe<Vec<QuotaSnapshot>> {
    let binary = &live.installation;
    if binary.agent() != Agent::Agy
        || !binary.in_controlled_root()
        || binary.trust_tier() != TrustTier::SignedMachO
        || !binary.current_identity()
        || !live.report.version.as_deref().is_some_and(supported)
        || live.report.auth != crate::platform::Auth::Authenticated
    {
        return Err(ProbeError::Offline);
    }
    let deadline = Instant::now() + TIMEOUT;
    let mut file = std::fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(binary.path())
        .map_err(|_| ProbeError::Busy)?;
    let mut ctx = Context::new(&SHA256);
    let mut buf = [0u8; 16 * 1024];
    loop {
        if Instant::now() >= deadline {
            return Err(ProbeError::Busy);
        }
        let n = file.read(&mut buf).map_err(|_| ProbeError::Busy)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    if ctx.finish().as_ref() != binary.binary_sha256().as_bytes()
        || !binary.current_identity()
        || !(if live.direct() {
            live.direct_live()
        } else {
            live.current()
        })
    {
        return Err(ProbeError::ScopeUnknown);
    }
    let mut child = KillOnDrop(
        Command::new(binary.path())
            .args(["usage", "--json"])
            .current_dir("/")
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|_| ProbeError::Busy)?,
        false,
    );
    let mut stdout = child.0.stdout.take().ok_or(ProbeError::Busy)?;
    let mut out = Vec::new();
    loop {
        match crate::platform::ready(&stdout, PollFlags::POLLIN, deadline) {
            Err(Error::Eof) => break,
            Err(_) => return Err(ProbeError::Busy),
            Ok(()) => {}
        }
        let cap = (MAX_STDOUT + 1 - out.len()).min(buf.len());
        let n = stdout.read(&mut buf[..cap]).map_err(|_| ProbeError::Busy)?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_STDOUT {
            return Err(ProbeError::Busy);
        }
        out.extend_from_slice(&buf[..n]);
    }
    while Instant::now() < deadline {
        if let Some(status) = child.0.try_wait().map_err(|_| ProbeError::Busy)? {
            child.1 = true;
            if !status.success() {
                return Err(ProbeError::Offline);
            }
            let at = crate::upgrade::now().map_err(|_| ProbeError::Busy)?;
            return decode(&out, scope, at);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err(ProbeError::Busy)
}
