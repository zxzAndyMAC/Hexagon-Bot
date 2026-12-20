//! Controlled, bounded, read-only CLI/ACP auth, version, and model probe.
use super::{Agent, AgentRef, Auth, Protocol};
use crate::{Error, Result, ids::BackendId};
use Protocol::{Acp, Cli};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, getpgid};
use serde_json::Value;
use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};
use std::{collections::HashMap, io::Read, path::Path};

pub const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);
pub const MAX_STREAM_BYTES: usize = 16 * 1024;
const CACHE_TTL: Duration = Duration::from_secs(25);
static EPOCH: AtomicU64 = AtomicU64::new(0);
type CacheMap = HashMap<(BackendId, [u8; 32], Agent), (Instant, ProbeReport)>;
static CACHE: OnceLock<Mutex<(u64, CacheMap)>> = OnceLock::new();

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    pub version: Option<String>,
    pub auth: Auth,
    pub protocol: Protocol,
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

pub fn invalidate_cache() {
    EPOCH.fetch_add(1, Ordering::AcqRel);
}
pub(crate) fn cache_epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}
fn auth_if(ok: bool) -> Auth {
    if ok {
        Auth::Authenticated
    } else {
        Auth::SignedOut
    }
}

fn read_cap(mut r: impl Read, done: &AtomicBool) -> Vec<u8> {
    let (mut out, mut buf) = (Vec::new(), [0u8; 4096]);
    loop {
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
    cmd.current_dir("/").env_clear();
    cmd.env("HOME", home).env("NO_COLOR", "1");
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    cmd.stderr(Stdio::piped()).process_group(0);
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
    let (exit, out, err) = std::thread::scope(|s| {
        let t1 = s.spawn(|| read_cap(so, &done[0]));
        let t2 = s.spawn(|| read_cap(se, &done[1]));
        let (deadline, mut exit) = (Instant::now() + timeout, None);
        loop {
            exit = exit.or_else(|| child.try_wait().ok().flatten());
            let left = deadline.saturating_duration_since(Instant::now());
            if (exit.is_some() && eof()) || left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
        if exit.is_none() || !eof() {
            if !matches!(getpgid(Some(pgid)), Ok(g) if g != pgid) {
                let _ = killpg(pgid, Signal::SIGTERM);
                std::thread::sleep(Duration::from_millis(50));
                let _ = killpg(pgid, Signal::SIGKILL);
            } else {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        let j = |t: std::thread::ScopedJoinHandle<'_, Vec<u8>>| t.join().unwrap_or_default();
        (exit, j(t1), j(t2))
    });
    let r = hex_core::SecretRedactor::new();
    let stdout = r.redact_for_diagnostic(&String::from_utf8_lossy(&out));
    let stderr = r.redact_for_diagnostic(&String::from_utf8_lossy(&err));
    let (timed_out, success) = (exit.is_none(), exit.is_some_and(|s| s.success()));
    Ok(RunOutput {
        timed_out,
        success,
        stdout,
        stderr,
    })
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
pub fn parse_agy_models(success: bool, stdout: &str) -> (Auth, Vec<String>) {
    let (mut out, hdr) = (Vec::new(), "model models id name available error error:");
    let ok = |t: &str| !hdr.split(' ').any(|w| w.eq_ignore_ascii_case(t)) && valid_model_id(t);
    for l in stdout.lines().filter(|_| success) {
        let t = l.trim().trim_start_matches(['-', '*', '•']).trim();
        if let Some(tok) = t.split_whitespace().next()
            && ok(tok)
            && !out.iter().any(|m: &String| m == tok)
            && out.len() < 16
        {
            out.push(tok.to_owned());
        }
    }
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
fn probe_uncached(agent: &AgentRef, home: &Path) -> ProbeReport {
    let mut rep = ProbeReport {
        version: None,
        auth: Auth::Unknown,
        protocol: Protocol::Unknown,
        available_models: Vec::new(),
        observed: Instant::now(),
    };
    let (args, proto, models) = match agent.agent() {
        Agent::Codex => ("login status", Cli, "default"),
        Agent::Claude => ("auth status --json", Cli, "default sonnet opus haiku"),
        Agent::Agy => ("models", Acp, ""),
        Agent::Gemini => ("", Cli, "default gemini-2.5-pro gemini-2.5-flash"),
        Agent::OpenCode => ("auth list", Acp, ""),
        Agent::Devin => return rep,
    };
    let run = |a: &str| {
        let mut c = agent.command().ok()?;
        let r = run_bounded(c.args(a.split_whitespace()), home, PROBE_TIMEOUT).ok()?;
        (!r.timed_out).then_some(r)
    };
    let Some(v) = run("--version") else {
        return rep;
    };
    let auth_out = (!args.is_empty()).then(|| run(args)).flatten();
    rep.version = parse_semver(&format!("{}\n{}", v.stdout, v.stderr));
    let avail: Vec<_> = models.split_whitespace().map(str::to_owned).collect();
    (rep.auth, rep.available_models) = if args.is_empty() {
        let now = UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64);
        (inspect_gemini_auth(home, now), avail)
    } else if let Some(r) = auth_out {
        match agent.agent() {
            Agent::Codex => (parse_codex_auth(r.success, &r.stdout, &r.stderr), avail),
            Agent::Claude => (parse_claude_auth(r.success, &r.stdout), avail),
            Agent::Agy => parse_agy_models(r.success, &r.stdout),
            Agent::OpenCode => (parse_opencode_auth(r.success, &r.stdout), avail),
            _ => return rep,
        }
    } else {
        return rep;
    };
    (rep.protocol, rep.observed) = (proto, Instant::now());
    rep
}
pub fn probe_agent(agent: &AgentRef, home: &Path) -> ProbeReport {
    let (p, ep) = (agent.pin(), cache_epoch());
    let key = (p.profile(), p.fingerprint_bytes(), agent.agent());
    let store = CACHE.get_or_init(|| Mutex::new((0, HashMap::new())));
    if let Ok(mut g) = store.lock() {
        if g.0 != ep {
            *g = (ep, HashMap::new());
        }
        g.1.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        if let Some((_, rep)) = g.1.get(&key) {
            return rep.clone();
        }
    }
    let rep = probe_uncached(agent, home);
    if let Ok(mut g) = store.lock()
        && cache_epoch() == ep
    {
        if g.0 != ep {
            *g = (ep, HashMap::new());
        }
        g.1.insert(key, (rep.observed, rep.clone()));
    }
    rep
}
