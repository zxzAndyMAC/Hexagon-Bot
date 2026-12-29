//! Singleflight FD-capped loopback TCP port scanner (`P0-3`, `INV-ADE-10`).
//!
//! Coalesces concurrent scans per scope so N parallel callers spawn strictly 1 child
//! process running `/bin/sh -c 'ulimit -n 256; exec /usr/sbin/lsof -nP -iTCP -sTCP:LISTEN'`
//! without modifying the parent daemon's `RLIMIT_NOFILE`.

use crate::{Error, Result, platform::RunRef};
use hex_protocol::{ManagedPortSummary, ManagedProcessId, SafeU64, SessionId};
use nix::{
    poll::PollFlags,
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use std::{
    collections::HashMap,
    io::Read,
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const PORT_SCAN_FD_SOFT_LIMIT: u32 = 256;
pub const DEFAULT_PORT_SCAN_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_SCAN_OUTPUT_BYTES: usize = 512 * 1024;

/// Session-owned process identity registered from an active `RunRef`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedProcessIdentity {
    pub proc_id: Option<ManagedProcessId>,
    pub run_ref_id: String,
    pub pid: u32,
    pub pgid: i32,
}

/// Raw TCP LISTEN entry parsed from `lsof -nP -iTCP -sTCP:LISTEN`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedListenSocket {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub protocol: String,
}

/// Outcome of executing a single port-scan probe.
#[derive(Clone, Debug)]
pub enum ScanExecResult {
    Output(String),
    TimedOut,
    Failed,
}

/// Injectable scanner backend (production uses `LsofPortScanRunner`).
pub trait PortScanRunner: Send + Sync {
    fn run_scan(&self, timeout: Duration) -> ScanExecResult;
    fn pgid_of(&self, pid: u32) -> Option<i32> {
        let raw = i32::try_from(pid).ok()?;
        if raw <= 1 {
            return None;
        }
        getpgid(Some(Pid::from_raw(raw))).ok().map(Pid::as_raw)
    }
}

/// Production FD-capped `lsof` runner isolating `ulimit -n 256` inside the child shell only.
#[derive(Default)]
pub struct LsofPortScanRunner;

impl PortScanRunner for LsofPortScanRunner {
    fn run_scan(&self, timeout: Duration) -> ScanExecResult {
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "ulimit -n 256; exec /usr/sbin/lsof -nP -iTCP -sTCP:LISTEN",
        ])
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        let Ok(mut run) = RunRef::launch(&mut cmd, false) else {
            return ScanExecResult::Failed;
        };
        drop(cmd);
        let Ok((stdin, mut stdout)) = run.take_stdio() else {
            let _ = run.stop();
            return ScanExecResult::Failed;
        };
        drop(stdin);

        let deadline = Instant::now() + timeout;
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut timed_out = false;
        loop {
            if Instant::now() >= deadline {
                timed_out = true;
                break;
            }
            let slice = (Instant::now() + Duration::from_millis(25)).min(deadline);
            match crate::platform::ready(&stdout, PollFlags::POLLIN, slice) {
                Ok(()) => match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let keep = MAX_SCAN_OUTPUT_BYTES.saturating_sub(raw.len());
                        raw.extend_from_slice(&buf[..n.min(keep)]);
                        if raw.len() >= MAX_SCAN_OUTPUT_BYTES {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Err(Error::Eof) => break,
                Err(Error::Timeout) => continue,
                Err(_) => break,
            }
        }
        drop(stdout);
        let pgid = run.owned_group();
        if timed_out {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
        }
        let report = run.stop();
        if timed_out {
            return ScanExecResult::TimedOut;
        }
        // `lsof` exits 1 when zero sockets match; empty output is still valid.
        if report.leader_exit.is_none() {
            return ScanExecResult::Failed;
        }
        ScanExecResult::Output(String::from_utf8_lossy(&raw).into_owned())
    }
}

struct InFlight {
    result: Mutex<Option<ScanExecResult>>,
    done: Condvar,
}

/// Singleflight-coalesced port scanner enforcing `INV-ADE-10`.
pub struct PortScanner {
    runner: Arc<dyn PortScanRunner>,
    timeout: Duration,
    flights: Mutex<HashMap<String, Arc<InFlight>>>,
}

impl Default for PortScanner {
    fn default() -> Self {
        Self::new(Arc::new(LsofPortScanRunner), DEFAULT_PORT_SCAN_TIMEOUT)
    }
}

impl PortScanner {
    pub fn new(runner: Arc<dyn PortScanRunner>, timeout: Duration) -> Self {
        Self {
            runner,
            timeout,
            flights: Mutex::new(HashMap::new()),
        }
    }

    /// Scans loopback TCP LISTEN sockets belonging strictly to `owned` processes for `session_id`.
    /// Concurrent callers sharing `scope_key` coalesce onto a single underlying child scan.
    pub fn scan_session_ports(
        &self,
        scope_key: &str,
        session_id: &SessionId,
        owned: &[OwnedProcessIdentity],
    ) -> Result<Vec<ManagedPortSummary>> {
        if owned.is_empty() {
            return Ok(Vec::new());
        }
        let exec = self.coalesced_scan(scope_key)?;
        let raw = match exec {
            ScanExecResult::Output(s) => s,
            ScanExecResult::TimedOut => return Err(Error::OutcomeUnknown),
            ScanExecResult::Failed => return Err(Error::OutcomeUnknown),
        };
        let observed = parse_lsof_listen_output(&raw);
        let observed_at_ms = now_ms()?;
        let mut out = Vec::new();
        // script(1) creates another session; interactive shells also assign new job groups.
        // Never use ancestry to confer a managed-process grant.
        let tree = if owned.iter().any(|o| o.proc_id.is_none()) && !observed.is_empty() {
            super::PtyChildren::snapshot()?
        } else {
            Default::default()
        };
        for sock in observed {
            let pid_pgid = self.runner.pgid_of(sock.pid);
            let owner = owned
                .iter()
                .find(|o| o.pid == sock.pid || (o.pgid > 1 && pid_pgid == Some(o.pgid)))
                .or_else(|| {
                    let mut pid = i32::try_from(sock.pid).ok()?;
                    if pid <= 1 || tree.is_empty() {
                        return None;
                    }
                    let sid = nix::unistd::getsid(Some(Pid::from_raw(pid))).ok()?.as_raw();
                    for _ in 0..8 {
                        let parent = tree.get(&pid)?.0;
                        if let Some(owner) = owned.iter().find(|o| {
                            o.proc_id.is_none() && o.pgid > 1 && (o.pgid == sid || o.pgid == parent)
                        }) {
                            return Some(owner);
                        }
                        if parent <= 1 || parent == pid {
                            break;
                        }
                        pid = parent;
                    }
                    None
                });
            let Some(owner) = owner else {
                continue;
            };
            let duplicate = out
                .iter()
                .any(|p: &ManagedPortSummary| p.port == sock.port && p.host == sock.host);
            if duplicate {
                continue;
            }
            out.push(ManagedPortSummary {
                port: sock.port,
                host: sock.host,
                protocol: sock.protocol,
                session_id: session_id.clone(),
                proc_id: owner.proc_id.clone(),
                run_ref_id: Some(owner.run_ref_id.clone()),
                observed_at_ms,
            });
        }
        out.sort_by_key(|p| p.port);
        Ok(out)
    }

    fn coalesced_scan(&self, scope_key: &str) -> Result<ScanExecResult> {
        let (flight, is_leader) = {
            let mut map = self.flights.lock().map_err(|_| Error::Stopped)?;
            if let Some(existing) = map.get(scope_key) {
                (Arc::clone(existing), false)
            } else {
                let created = Arc::new(InFlight {
                    result: Mutex::new(None),
                    done: Condvar::new(),
                });
                map.insert(scope_key.to_owned(), Arc::clone(&created));
                (created, true)
            }
        };

        if is_leader {
            let outcome = self.runner.run_scan(self.timeout);
            if let Ok(mut map) = self.flights.lock() {
                map.remove(scope_key);
            }
            if let Ok(mut slot) = flight.result.lock() {
                *slot = Some(outcome.clone());
                flight.done.notify_all();
            }
            return Ok(outcome);
        }

        let guard = flight.result.lock().map_err(|_| Error::Stopped)?;
        let guard = flight
            .done
            .wait_while(guard, |slot| slot.is_none())
            .map_err(|_| Error::Stopped)?;
        guard.clone().ok_or(Error::OutcomeUnknown)
    }
}

/// Parses `lsof -nP -iTCP -sTCP:LISTEN` output, retaining ONLY loopback-reachable TCP
/// listeners (`127.0.0.1`, `[::1]`, `localhost`, or wildcard `*`) and rejecting non-loopback IPs.
pub fn parse_lsof_listen_output(stdout: &str) -> Vec<ObservedListenSocket> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("COMMAND") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 9 {
            continue;
        }
        let Ok(pid) = cols[1].parse::<u32>() else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        let is_listen = cols.last().is_some_and(|c| *c == "(LISTEN)");
        if !is_listen {
            continue;
        }
        let addr_col = cols[cols.len() - 2];
        let Some((raw_host, raw_port)) = addr_col.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = raw_port.parse::<u16>() else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let normalized_host = match raw_host {
            "127.0.0.1" | "localhost" => "127.0.0.1",
            "[::1]" => "[::1]",
            "*" => {
                let ip_ver = cols.get(4).copied().unwrap_or("IPv4");
                if ip_ver.eq_ignore_ascii_case("IPv6") {
                    "[::1]"
                } else {
                    "127.0.0.1"
                }
            }
            _ => continue,
        };
        out.push(ObservedListenSocket {
            pid,
            host: normalized_host.to_owned(),
            port,
            protocol: "http".to_owned(),
        });
    }
    out
}

fn now_ms() -> Result<SafeU64> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis() as u64;
    SafeU64::new(ms).map_err(|_| Error::Invalid)
}
