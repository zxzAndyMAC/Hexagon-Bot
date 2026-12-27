//! Controlled, bounded, read-only CLI/ACP auth, version, and model probe.
use super::{Agent, AgentRef, Auth, Protocol, model_probe};
use crate::{Error, Result};
use Protocol::{Acp, Cli};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, getpgid};
use serde_json::Value;
use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};
use std::{collections::HashMap, io::Read, path::Path};

pub const PROBE_TIMEOUT: Duration = Duration::from_millis(4_000);
pub const MAX_STREAM_BYTES: usize = 16 * 1024;
pub const AGY_TIMEOUT: Duration = Duration::from_millis(8_000);
pub const CACHE_TTL: Duration = Duration::from_secs(25);
#[cfg(debug_assertions)]
pub(crate) static HASH_READS: AtomicU64 = AtomicU64::new(0);
#[cfg(debug_assertions)]
pub(crate) static TIMER_WAKES: AtomicU64 = AtomicU64::new(0);
/// Process-wide diagnostic counters for isolated idle measurements.
#[cfg(debug_assertions)]
pub fn probe_activity() -> (u64, u64) {
    (
        TIMER_WAKES.load(Ordering::Relaxed),
        HASH_READS.load(Ordering::Relaxed),
    )
}

static EPOCH: AtomicU64 = AtomicU64::new(0);
static TAKES: AtomicU64 = AtomicU64::new(0);
static LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static INLINE_PROBES: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static IN_TAKE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Worker wakeups and actual single-flight calls, scoped to one host launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeEvent {
    Startup,
    TimerPreRefresh,
    ExplicitRequest,
    IdentityDrift,
    CacheInvalidated,
    Interrupted,
    Started(i64, u64, Instant),      // generation, epoch, start
    Finished(i64, Instant, Instant), // generation, end, observed
}

pub struct ProbeObserver {
    pub key: super::probe_cache::Key,
    pub events: std::sync::mpsc::SyncSender<ProbeEvent>,
    pub lost: Arc<AtomicBool>,
}
impl ProbeObserver {
    pub(crate) fn record(&self, event: ProbeEvent) {
        if self.events.try_send(event).is_err() {
            self.lost.store(true, Ordering::Release);
        }
    }
}

/// Cumulative native dispatch and inline probe counts, with peak latency since the last sample.
pub fn dispatch_stats() -> (u64, Duration, u64) {
    (
        TAKES.load(Ordering::Acquire),
        Duration::from_nanos(LONGEST_NS.swap(0, Ordering::AcqRel)),
        INLINE_PROBES.load(Ordering::Acquire),
    )
}

pub(crate) struct DispatchTimer(Instant);
impl DispatchTimer {
    pub(crate) fn start() -> Self {
        IN_TAKE.set(true);
        Self(Instant::now())
    }
}
impl Drop for DispatchTimer {
    fn drop(&mut self) {
        IN_TAKE.set(false);
        LONGEST_NS.fetch_max(self.0.elapsed().as_nanos() as u64, Ordering::Release);
        TAKES.fetch_add(1, Ordering::Release);
    }
}
// Reserve a probe timeout before expiry. A slow agy must not make every
// other driver fork again while its own evidence still has time to live.
pub fn refresh_interval(agent: Agent) -> Duration {
    CACHE_TTL.saturating_sub(if agent == Agent::Agy {
        AGY_TIMEOUT
    } else {
        PROBE_TIMEOUT
    })
}

static ADMISSION_NS: AtomicU64 = AtomicU64::new(0);

pub fn admission_peak() -> Duration {
    Duration::from_nanos(ADMISSION_NS.swap(0, Ordering::AcqRel))
}

pub(crate) fn record_admission(elapsed: Duration) {
    ADMISSION_NS.fetch_max(elapsed.as_nanos() as u64, Ordering::Release);
}

type CacheMap = HashMap<(super::probe_cache::Key, std::path::PathBuf), Arc<OnceLock<ProbeReport>>>;
static CACHE: OnceLock<Mutex<(u64, CacheMap)>> = OnceLock::new();

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    pub legacy_codex: bool,
    pub version: Option<String>,
    pub auth: Auth,
    pub protocol: Protocol,
    pub model_catalog: Vec<model_probe::ProbedModel>,
    pub available_models: Vec<String>,
    pub observed: Instant,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOutput {
    pub timed_out: bool,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

type Wake = std::sync::mpsc::SyncSender<()>;
static WORKERS: Mutex<Vec<std::sync::Weak<Wake>>> = Mutex::new(Vec::new());
pub(crate) fn watch(worker: &Arc<Wake>) -> Result<()> {
    let mut workers = WORKERS.lock().map_err(|_| Error::Stopped)?;
    workers.retain(|w| w.strong_count() > 0);
    workers.push(Arc::downgrade(worker));
    Ok(())
}
pub(crate) fn notify_workers() {
    if let Ok(workers) = WORKERS.lock() {
        for w in workers.iter().filter_map(std::sync::Weak::upgrade) {
            let _ = w.try_send(());
        }
    }
}
pub fn invalidate_cache() {
    EPOCH.fetch_add(1, Ordering::AcqRel);
    notify_workers();
}
pub fn cache_epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}
fn auth_if(ok: bool) -> Auth {
    if ok {
        Auth::Authenticated
    } else {
        Auth::SignedOut
    }
}

fn read_cap(
    mut r: impl Read + std::os::fd::AsFd,
    done: &AtomicBool,
    stop: &AtomicBool,
    end: Instant,
) -> Vec<u8> {
    let (mut out, mut buf) = (Vec::new(), [0u8; 4096]);
    while Instant::now() < end && !stop.load(Ordering::Acquire) {
        let slice = end.min(Instant::now() + Duration::from_millis(20));
        match super::process::ready(&r, nix::poll::PollFlags::POLLIN, slice) {
            Err(Error::Timeout) => continue,
            Err(_) => break,
            Ok(()) => {}
        }
        match r.read(&mut buf) {
            Ok(n) if n > 0 => out.extend_from_slice(&buf[..n.min(MAX_STREAM_BYTES - out.len())]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => break,
        }
    }
    done.store(true, Ordering::Release);
    out
}

pub fn run_bounded(cmd: &mut Command, home: &Path, timeout: Duration) -> Result<RunOutput> {
    run(cmd, home, timeout, &AtomicBool::new(false))
}

fn run(cmd: &mut Command, home: &Path, timeout: Duration, stop: &AtomicBool) -> Result<RunOutput> {
    if stop.load(Ordering::Acquire) {
        return Err(Error::Stopped);
    }
    cmd.current_dir("/").env_clear();
    cmd.env("HOME", home).env("NO_COLOR", "1");
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    cmd.stderr(Stdio::piped()).process_group(0);
    if IN_TAKE.get() {
        INLINE_PROBES.fetch_add(1, Ordering::Release);
    }
    let mut child = cmd.spawn()?;
    let pgid = Pid::from_raw(child.id() as i32);
    if pgid.as_raw() <= 1 || matches!(getpgid(Some(pgid)), Ok(g) if g != pgid) {
        let _ = (child.kill(), child.wait());
        return Err(Error::Denied);
    }
    let so = child.stdout.take().ok_or(Error::Invalid)?;
    let se = child.stderr.take().ok_or(Error::Invalid)?;
    let done = [AtomicBool::new(false), AtomicBool::new(false)];
    let eof = || done[0].load(Ordering::Acquire) && done[1].load(Ordering::Acquire);
    let deadline = Instant::now() + timeout;
    let (timed_out, out, err) = std::thread::scope(|s| {
        let t1 = s.spawn(|| read_cap(so, &done[0], stop, deadline));
        let t2 = s.spawn(|| read_cap(se, &done[1], stop, deadline));
        // Retain exclusive wait ownership until the last group signal.
        while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
            if eof() && exited(pgid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let timed_out = Instant::now() >= deadline || stop.load(Ordering::Acquire);
        if !matches!(getpgid(Some(pgid)), Ok(g) if g != pgid) {
            if timed_out {
                let _ = killpg(pgid, Signal::SIGTERM);
                std::thread::sleep(Duration::from_millis(50));
            }
            if killpg(pgid, Signal::SIGKILL).is_err() {
                let _ = child.kill();
            }
        } else {
            let _ = child.kill();
        }
        let j = |t: std::thread::ScopedJoinHandle<'_, Vec<u8>>| t.join().unwrap_or_default();
        (timed_out, j(t1), j(t2))
    });
    let reaping = Instant::now() + Duration::from_millis(600);
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success() && !timed_out,
            Ok(None) if Instant::now() < reaping => std::thread::sleep(Duration::from_millis(5)),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted && Instant::now() < reaping => {}
            _ => return Err(Error::OutcomeUnknown),
        }
    };
    let r = hex_core::SecretRedactor::new();
    let stdout = r.redact_for_diagnostic(&String::from_utf8_lossy(&out));
    let stderr = r.redact_for_diagnostic(&String::from_utf8_lossy(&err));
    Ok(RunOutput {
        timed_out,
        success,
        stdout,
        stderr,
    })
}

// Observe exit without reaping the leader before the final group signal.
fn exited(pid: Pid) -> bool {
    if getpgid(Some(pid)) == Err(nix::errno::Errno::ESRCH) {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, state)| state.starts_with(['Z', 'X']))
        })
    }
    #[cfg(not(target_os = "linux"))]
    false
}

pub fn parse_semver(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|raw| {
        let t = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-');
        let c = t.trim_start_matches(['v', 'V']).split(['-', '+']).next()?;
        let v: Vec<_> = c.split('.').collect();
        (v.len() == 3 && v.iter().all(|s| s.parse::<u32>().is_ok())).then(|| v.join("."))
    })
}
pub fn valid_model_id(id: &str) -> bool {
    let ok = |b: &u8| b.is_ascii_alphanumeric() || b"._-/:@".contains(b);
    let b = id.as_bytes();
    let base = (1..=256).contains(&b.len()) && b[0].is_ascii_alphanumeric() && b.iter().all(ok);
    base && !id.contains("..") && !id.contains("//")
}
pub fn parse_codex_auth(success: bool, stdout: &str, stderr: &str) -> Auth {
    let low = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    auth_if(success && !low.contains("not logged in") && !low.contains("logged out"))
}
pub fn parse_claude_auth(success: bool, stdout: &str) -> Auth {
    let ok = serde_json::from_str::<Value>(stdout.trim())
        .is_ok_and(|v| v["loggedIn"] == true || v["authenticated"] == true);
    auth_if(success && ok)
}
/// Legacy list API only. Production discovery uses the full catalog.
pub fn parse_agy_models(success: bool, stdout: &str) -> (Auth, Vec<String>) {
    let out: Vec<_> = model_probe::entries(if success { stdout } else { "" }, 16)
        .into_iter()
        .map(|m| m.wire_id)
        .collect();
    (auth_if(!out.is_empty()), out)
}
fn read_gemini(home: &Path, name: &str) -> Option<Value> {
    let fl = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK;
    let mut o = std::fs::OpenOptions::new();
    o.read(true).custom_flags(fl);
    let f = o.open(home.join(".gemini").join(name)).ok()?;
    let len = f.metadata().ok().filter(|m| m.is_file())?.len();
    let mut b = zeroize::Zeroizing::new(Vec::new());
    let ok = (1..=65536).contains(&len) && f.take(65537).read_to_end(&mut b).is_ok();
    (ok && b.len() <= 65536).then(|| serde_json::from_slice(&b).ok())?
}
pub fn inspect_gemini_auth(home: &Path, now_ms: u64) -> Auth {
    if let Some(v) = read_gemini(home, "oauth_creds.json")
        && v.as_object().is_some_and(|m| !m.is_empty())
    {
        let e = &v["expiry_date"];
        let f64_u64 = |x: f64| (x >= 0.0).then_some(x as u64);
        if let Some(ms) = e.as_u64().or_else(|| e.as_f64().and_then(f64_u64)) {
            return if ms > now_ms {
                Auth::Authenticated
            } else {
                Auth::Expired
            };
        }
        let tok = |k: &str| v[k].as_str().is_some_and(|s| !s.is_empty());
        if tok("access_token") || tok("refresh_token") || tok("id_token") {
            return Auth::Authenticated;
        }
    }
    let ga = read_gemini(home, "google_accounts.json");
    auth_if(ga.is_some_and(|v| v["active"].as_str().is_some_and(|s| !s.trim().is_empty())))
}
pub fn parse_opencode_auth(success: bool, stdout: &str) -> Auth {
    let row = |line: &str| {
        let (mut it, mut s) = (line.chars(), String::new());
        while let Some(c) = it.next() {
            if c == '\x1b' && it.next() == Some('[') {
                let _ = it.find(|b| ('@'..='~').contains(b));
            } else if c != '\x1b' {
                s.push(c);
            }
        }
        let (t, l) = (s.trim(), s.trim().to_ascii_lowercase());
        let pfx = l == "none" || l.starts_with("credentials") || l.starts_with("provider");
        let nil = l.contains("no credentials")
            || l.contains("no providers")
            || l.contains("0 credentials");
        let ok = !t.is_empty() && !t.chars().all(|c| "─━═-|│┌┐└┘├┤┬┴┼ ".contains(c));
        ok && !pfx && !nil
    };
    auth_if(success && stdout.lines().any(row))
}
pub(crate) fn unknown() -> ProbeReport {
    ProbeReport {
        legacy_codex: false,
        version: None,
        auth: Auth::Unknown,
        protocol: Protocol::Unknown,
        available_models: Vec::new(),
        model_catalog: vec![],
        observed: Instant::now(),
    }
}

fn probe_uncached(agent: &AgentRef, home: &Path, stop: &AtomicBool) -> ProbeReport {
    let mut rep = unknown();
    let (args, proto, models) = match agent.agent() {
        Agent::Codex => ("login status", Cli, "default"),
        Agent::Claude => ("auth status --json", Cli, "default sonnet opus haiku"),
        Agent::Agy => ("models", Acp, ""),
        Agent::Gemini => ("", Cli, "default gemini-2.5-pro gemini-2.5-flash"),
        Agent::OpenCode => ("auth list", Acp, "default"),
        Agent::Devin => return rep,
    };
    let timeout = if agent.agent() == Agent::Agy {
        AGY_TIMEOUT
    } else {
        PROBE_TIMEOUT
    };
    let run = |a: &str| {
        let mut c = agent.command().ok()?;
        let r = run(c.args(a.split_whitespace()), home, timeout, stop).ok()?;
        (!r.timed_out).then_some(r)
    };
    let Some(v) = run("--version").filter(|v| v.success) else {
        return rep;
    };
    rep.version = parse_semver(&format!("{}\n{}", v.stdout, v.stderr));
    if rep.version.is_none() {
        return rep;
    }
    let auth_out = (!args.is_empty()).then(|| run(args)).flatten();
    let avail: Vec<_> = models.split_whitespace().map(str::to_owned).collect();
    (rep.auth, rep.available_models) = if args.is_empty() {
        let now = UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64);
        (inspect_gemini_auth(home, now), avail)
    } else if let Some(r) = auth_out {
        match agent.agent() {
            Agent::Codex => (parse_codex_auth(r.success, &r.stdout, &r.stderr), avail),
            Agent::Claude => (parse_claude_auth(r.success, &r.stdout), avail),
            Agent::Agy => {
                if r.success {
                    rep.model_catalog = model_probe::agy(&r.stdout);
                }
                (auth_if(!rep.model_catalog.is_empty()), vec![])
            }
            Agent::OpenCode => (parse_opencode_auth(r.success, &r.stdout), avail),
            _ => return rep,
        }
    } else {
        return rep;
    };
    if agent.agent() == Agent::Codex
        && rep.auth == Auth::Authenticated
        && let Some(help) = run("--help").filter(|out| out.success)
    {
        let has = |name: &str| {
            help.stdout
                .lines()
                .any(|line| line.split_whitespace().next() == Some(name))
        };
        rep.legacy_codex = has("exec") && !has("app-server");
    }
    match agent.agent() {
        Agent::Codex => rep.model_catalog = model_probe::codex(home),
        Agent::Claude => {
            rep.model_catalog = rep
                .available_models
                .iter()
                .map(|id| model_probe::claude(id))
                .collect()
        }
        Agent::Gemini | Agent::OpenCode => {
            rep.model_catalog = rep
                .available_models
                .iter()
                .map(|id| model_probe::simple(id, hex_protocol::EffortSpec::Unsupported))
                .collect()
        }
        _ => {}
    }
    rep.available_models = rep.model_catalog.iter().map(|m| m.id.clone()).collect();
    (rep.protocol, rep.observed) = (proto, Instant::now());
    rep
}
pub(crate) fn cached() -> Option<ProbeReport> {
    let cache = CACHE.get()?.lock().ok()?;
    if cache.0 != cache_epoch() {
        return None;
    }
    cache
        .1
        .values()
        .filter_map(|v| v.get())
        .filter(|r| r.observed.elapsed() < CACHE_TTL)
        .max_by_key(|r| r.observed)
        .cloned()
}

pub fn probe_agent(agent: &AgentRef, home: &Path) -> ProbeReport {
    let Ok(key) = super::probe_cache::Key::verified(agent) else {
        return unknown();
    };
    refresh(agent, home, &AtomicBool::new(false), key, CACHE_TTL, None)
}

pub(crate) fn refresh(
    agent: &AgentRef,
    home: &Path,
    stop: &AtomicBool,
    key: super::probe_cache::Key,
    age: Duration,
    trace: Option<(&ProbeObserver, i64)>,
) -> ProbeReport {
    let ep = cache_epoch();
    let store = CACHE.get_or_init(|| Mutex::new((0, HashMap::new())));
    let slot = {
        let Ok(mut g) = store.lock() else {
            return unknown();
        };
        if ep != cache_epoch() {
            return unknown();
        }
        if g.0 != ep {
            *g = (ep, HashMap::new());
        }
        let lookup = (key, home.to_owned());
        g.1.retain(|k, slot| {
            let ttl = if k == &lookup { age } else { CACHE_TTL };
            slot.get().is_none_or(|r| r.observed.elapsed() < ttl)
        });
        Arc::clone(g.1.entry(lookup).or_default())
    };
    let report = slot.get_or_init(|| {
        let Some((o, generation)) = trace else {
            return probe_uncached(agent, home, stop);
        };
        o.record(ProbeEvent::Started(generation, ep, Instant::now()));
        let r = probe_uncached(agent, home, stop);
        o.record(ProbeEvent::Finished(generation, Instant::now(), r.observed));
        r
    });
    if ep != cache_epoch() || stop.load(Ordering::Acquire) || !agent.current_identity() {
        return unknown();
    }
    report.clone()
}
