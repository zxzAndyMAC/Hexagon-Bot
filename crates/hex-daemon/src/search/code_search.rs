//! Streaming `rg --json` + pure-Rust fallback `⇧⌘F` workspace code search (`INV-P1-SEARCH-04`).

use super::{
    build_sanitized_match,
    fs_walk::{
        glob_matches_path, read_regular_utf8_nofollow, verify_trusted_rg_binary,
        walk_nofollow_files,
    },
    parse_rg_match_line,
    regex_nfa::{BoundedRegex, find_literal_spans},
};
pub use super::{find_trusted_rg, validate_glob_arg};
use crate::{Error, Result};
use hex_core::{HexignoreState, PrivacyShield, SecretRedactor};
use hex_protocol::{
    MAX_CODE_SEARCH_MATCHES, MAX_V38_RESPONSE_PAYLOAD_BYTES, WorkspaceCodeMatch, WorkspaceScopeId,
};
use nix::{
    poll::PollFlags,
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub const CODE_SEARCH_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_SEARCH_QUERY_CHARS: usize = 256;
pub const MAX_SEARCH_GLOB_CHARS: usize = 256;
const MAX_RG_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_RG_PENDING_LINE_BYTES: usize = 1024 * 1024;
const MAX_FALLBACK_FILES: usize = 20_000;
const MAX_FALLBACK_DEPTH: usize = 24;
const FRAME_BUDGET: usize = MAX_V38_RESPONSE_PAYLOAD_BYTES - 1_024;
const RG_ARGS: &str = "--no-config --json --max-filesize 2M --no-follow --hidden --color=never --glob !.git --glob !.git/**";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SearchFlightKey {
    pub session_key: String,
    pub scope_id: WorkspaceScopeId,
}

/// Mutex-protected `(cancelled, pgid)` handle eliminating Dekker & PGID-reuse races.
pub struct FlightHandle(Mutex<(bool, i32)>);

impl FlightHandle {
    pub fn is_cancelled(&self) -> bool {
        self.0.lock().map_or(true, |st| st.0)
    }
    pub fn bind_pgid(&self, pgid: i32) -> bool {
        self.0
            .lock()
            .is_ok_and(|mut st| (!st.0).then(|| st.1 = pgid).is_some())
    }
    pub fn clear_pgid(&self) {
        if let Ok(mut st) = self.0.lock() {
            st.1 = 0;
        }
    }
    pub fn cancel(&self) {
        let pgid = self.0.lock().ok().map_or(0, |mut st| {
            st.0 = true;
            std::mem::replace(&mut st.1, 0)
        });
        if pgid > 1 {
            let _ = killpg(Pid::from_raw(pgid), Signal::SIGKILL);
        }
    }
}

/// Process-wide single-flight code search registry (`0 B` when idle).
#[derive(Default)]
pub struct SearchRegistry {
    next_id: AtomicU64,
    flights: Mutex<HashMap<SearchFlightKey, (u64, Arc<FlightHandle>)>>,
}

impl SearchRegistry {
    pub fn global() -> &'static Self {
        static REG: OnceLock<SearchRegistry> = OnceLock::new();
        REG.get_or_init(Self::default)
    }
    pub fn begin_flight(&self, key: SearchFlightKey) -> Result<(u64, Arc<FlightHandle>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let h = Arc::new(FlightHandle(Mutex::new((false, 0))));
        if let Some((_, old)) = self
            .flights
            .lock()
            .map_err(|_| Error::Stopped)?
            .insert(key, (id, Arc::clone(&h)))
        {
            old.cancel();
        }
        Ok((id, h))
    }
    pub fn cancel_workspace(&self, scope_id: &WorkspaceScopeId) -> usize {
        let mut victims = Vec::new();
        if let Ok(mut m) = self.flights.lock() {
            m.retain(|k, (_, h)| {
                let keep = k.scope_id != *scope_id;
                if !keep {
                    victims.push(Arc::clone(h));
                }
                keep
            });
        }
        for h in &victims {
            h.cancel();
        }
        victims.len()
    }
}

struct FlightGuard<'a>(&'a SearchRegistry, SearchFlightKey, u64);
impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut m) = self.0.flights.lock()
            && m.get(&self.1).is_some_and(|(c, _)| *c == self.2)
        {
            m.remove(&self.1);
        }
    }
}

#[derive(Clone, Debug)]
pub enum CodeSearchEngine {
    Auto,
    PureRust,
    Ripgrep(PathBuf),
}

#[derive(Clone, Debug)]
pub struct CodeSearchRequest<'a> {
    pub root: &'a Path,
    pub shield: &'a PrivacyShield,
    pub query: &'a str,
    pub is_regex: bool,
    pub case_sensitive: bool,
    pub include_glob: Option<&'a str>,
    pub exclude_glob: Option<&'a str>,
    pub max_matches: u32,
    pub flight_key: SearchFlightKey,
    pub engine: CodeSearchEngine,
    pub timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct CodeSearchResponse {
    pub matches: Vec<WorkspaceCodeMatch>,
    pub truncated: bool,
}

struct Ctx<'a> {
    req: &'a CodeSearchRequest<'a>,
    root_fd: &'a File,
    inc: Option<String>,
    exc: Option<String>,
    flight: &'a FlightHandle,
    dl: Instant,
    max: usize,
    used: usize,
    truncated: bool,
    matches: Vec<WorkspaceCodeMatch>,
}

impl Ctx<'_> {
    fn push(&mut self, entry: WorkspaceCodeMatch) -> bool {
        let sz = serde_json::to_vec(&entry).map_or(FRAME_BUDGET, |v| v.len()) + 2;
        if self.matches.len() >= self.max || self.used + sz > FRAME_BUDGET {
            self.truncated = true;
            return true;
        }
        self.used += sz;
        self.matches.push(entry);
        self.matches.len() >= self.max
    }
}

pub fn search_workspace_code(
    registry: &SearchRegistry,
    req: &CodeSearchRequest<'_>,
) -> Result<CodeSearchResponse> {
    if matches!(req.shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    if req.query.is_empty()
        || req.query.chars().count() > MAX_SEARCH_QUERY_CHARS
        || req.query.contains(['\0', '\n', '\r'])
    {
        return Err(Error::Invalid);
    }
    let inc = match req.include_glob {
        Some(g) => Some(validate_glob_arg(g, true)?),
        None => None,
    };
    let exc = match req.exclude_glob {
        Some(g) => Some(validate_glob_arg(g, false)?),
        None => None,
    };
    let re = if req.is_regex {
        Some(BoundedRegex::compile(req.query, req.case_sensitive)?)
    } else {
        None
    };
    let root_fd = crate::scm::open_dir_nofollow(req.root)?;
    let (fid, flight) = registry.begin_flight(req.flight_key.clone())?;
    let _guard = FlightGuard(registry, req.flight_key.clone(), fid);
    let mut ctx = Ctx {
        req,
        root_fd: &root_fd,
        inc,
        exc,
        flight: &flight,
        dl: Instant::now() + req.timeout.min(CODE_SEARCH_TIMEOUT),
        max: req.max_matches.clamp(1, MAX_CODE_SEARCH_MATCHES) as usize,
        used: 0,
        truncated: false,
        matches: Vec::new(),
    };
    let rg_bin = match &req.engine {
        CodeSearchEngine::Auto => find_trusted_rg(Some(req.root)),
        CodeSearchEngine::PureRust => None,
        CodeSearchEngine::Ripgrep(p) => verify_trusted_rg_binary(p, Some(req.root)),
    };
    if let Some(rg) = rg_bin {
        run_rg_json(&rg, &mut ctx)?;
    } else {
        run_pure_rust(&mut ctx, re.as_ref());
    }
    Ok(CodeSearchResponse {
        matches: ctx.matches,
        truncated: ctx.truncated,
    })
}

fn run_rg_json(rg_bin: &Path, ctx: &mut Ctx<'_>) -> Result<()> {
    if ctx.flight.is_cancelled() {
        ctx.truncated = true;
        return Ok(());
    }
    let mut cmd = Command::new(rg_bin);
    cmd.env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("LC_ALL", "C"),
            ("RIPGREP_CONFIG_PATH", ""),
        ])
        .current_dir(ctx.req.root)
        .args(RG_ARGS.split(' '));
    if !ctx.req.is_regex {
        cmd.arg("--fixed-strings");
    }
    if !ctx.req.case_sensitive {
        cmd.arg("--ignore-case");
    }
    if let Some(ref g) = ctx.inc {
        cmd.args(["--glob", g]);
    }
    if let Some(ref g) = ctx.exc {
        cmd.args(["--glob", &format!("!{g}")]);
    }
    cmd.args(["--", ctx.req.query, "."])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|_| Error::Denied)?;
    let group = Pid::from_raw(child.id() as i32);
    if group.as_raw() <= 1
        || getpgid(Some(group)) != Ok(group)
        || !ctx.flight.bind_pgid(group.as_raw())
    {
        ctx.flight.clear_pgid();
        crate::scm::reap_pgid(&mut child, group);
        ctx.truncated = true;
        return Ok(());
    }
    let redactor = SecretRedactor::new();
    if let Some(mut stdout) = child.stdout.take() {
        let (mut total, mut pending, mut tmp) = (0usize, Vec::new(), [0u8; 8192]);
        'read: while !ctx.flight.is_cancelled() && Instant::now() < ctx.dl {
            let slice = (Instant::now() + Duration::from_millis(20)).min(ctx.dl);
            match crate::platform::ready(&stdout, PollFlags::POLLIN, slice) {
                Err(Error::Timeout) => continue,
                Err(_) => break,
                Ok(()) => {}
            }
            let n = match stdout.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            total = total.saturating_add(n);
            pending.extend_from_slice(&tmp[..n]);
            let mut start = 0usize;
            while let Some(pos) = pending[start..].iter().position(|&b| b == b'\n') {
                let line = &pending[start..start + pos];
                start += pos + 1;
                if let Some(m) = parse_rg_match_line(line, ctx.root_fd, ctx.req.shield, &redactor)
                    && ctx.push(m)
                {
                    ctx.truncated = true;
                    break 'read;
                }
            }
            pending.drain(..start);
            if pending.len() > MAX_RG_PENDING_LINE_BYTES || total >= MAX_RG_STDOUT_BYTES {
                ctx.truncated = true;
                break;
            }
        }
        ctx.truncated |= ctx.flight.is_cancelled() || Instant::now() >= ctx.dl;
    }
    ctx.flight.clear_pgid();
    crate::scm::reap_pgid(&mut child, group);
    Ok(())
}

fn run_pure_rust(ctx: &mut Ctx<'_>, regex: Option<&BoundedRegex>) {
    let (mut files, redactor) = (0usize, SecretRedactor::new());
    let (root_fd, shield, flight, dl) = (ctx.root_fd, ctx.req.shield, ctx.flight, ctx.dl);
    let abort = || flight.is_cancelled() || Instant::now() >= dl;
    walk_nofollow_files(root_fd, shield, MAX_FALLBACK_DEPTH, |dir, name, rel| {
        if ctx.truncated || files >= MAX_FALLBACK_FILES || abort() {
            ctx.truncated = true;
            return false;
        }
        let skip = ctx
            .inc
            .as_deref()
            .is_some_and(|g| !glob_matches_path(g, rel))
            || ctx
                .exc
                .as_deref()
                .is_some_and(|g| glob_matches_path(g, rel));
        if skip {
            return true;
        }
        files += 1;
        let Some(text) = read_regular_utf8_nofollow(dir, name, MAX_SEARCH_FILE_BYTES) else {
            return true;
        };
        for (idx, line) in text.lines().enumerate() {
            if idx & 63 == 0 && abort() {
                ctx.truncated = true;
                return false;
            }
            let (spans, aborted) = match regex {
                Some(re) => re.find_all_byte_spans(line, &abort),
                None => find_literal_spans(line, ctx.req.query, ctx.req.case_sensitive, &abort),
            };
            if aborted {
                ctx.truncated = true;
                return false;
            }
            if !spans.is_empty() {
                let m = build_sanitized_match(rel, idx as u32 + 1, line, &spans, &redactor);
                if ctx.push(m) {
                    return false;
                }
            }
        }
        true
    });
}
