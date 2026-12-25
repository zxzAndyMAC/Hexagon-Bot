//! Comprehensive E2E, Proto-2 Performance, and Red-Team Security Suite for
//! Demo v3.8 Wave 2 Backend #3 (`V38-DAEMON-SEARCH-DIAG`):
//! 1. Arena `⌘P`: 25k-path RSS `<= 6 MiB`, P95 `< 15 ms`, `MAX_ARENA_BYTES` truncation,
//!    camelCase Stage-1 alignment, active `15m` idle TTL reaper (0 B & 0 idle threads).
//! 2. Privacy & Poisoned `.git/config`: `PrivacyShield > .hexignore > .gitignore`,
//!    corrupt/symlink `.hexignore` fail-closed, poisoned `core.fsmonitor`/`filter.*` never executed.
//! 3. Code Search (`SearchWorkspaceCode`): BOTH `rg --json` AND pure-Rust Thompson NFA:
//!    linear `100 KiB+` minified `a*b` / `.*foo`, timeout/cancel, stacked quantifiers / max depth /
//!    `[Z-a]` CI class, real `RIPGREP_CONFIG_PATH` `--pre` child-process defense, `exclude_glob =
//!    "!.env"` rejection, oversized `> 1 MiB` single-line `rg` truncation.
//! 4. Single-flight `killpg` cancellation & `UnbindWorkspace` eviction (Arena + search + active
//!    diagnostic PGID all killed/reaped).
//! 5. `GetWorkspaceDiagnostics` + live `StreamTopic::WorkspaceDiagnostics` + `>= 8` clustering.

use hex_core::{PrivacyShield, SecretRedactor};
use hex_daemon::{
    auth::AppKey,
    search::{
        ARENA_IDLE_TTL, CODE_SEARCH_TIMEOUT, CodeSearchEngine, CodeSearchRequest, MAX_ARENA_BYTES,
        SearchFlightKey, SearchRegistry, WorkspaceArena, WorkspaceArenaCache,
        arena_index::try_git_ls_files,
        code_search::{search_workspace_code, validate_glob_arg},
        diag_cached_scope_count, publish_workspace_diagnostics, track_diag_pgid,
    },
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::{
    ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode, MAX_CODE_SEARCH_LINE_CHARS,
    MAX_V38_RESPONSE_PAYLOAD_BYTES, ProtocolError, QueryRequest as Q, QueryResponse as R,
    RequestId, ServerFrame, SessionId, SessionTarget, StreamPayload, StreamTopic, SubscriptionId,
    WorkspaceDiagSeverity, WorkspaceDiagToolchain, WorkspaceDiagnosticEntry, WorkspaceScopeId,
};
use nix::{errno::Errno, sys::signal::killpg, unistd::Pid};
use std::{
    collections::HashSet,
    fs,
    os::unix::{
        fs::{PermissionsExt, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [91; 32];

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn git_cmd(dir: &Path, args: &[&str]) -> Test<String> {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.com")
        .current_dir(dir)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn host_rg_path() -> Option<PathBuf> {
    let out = Command::new("/usr/bin/which").arg("rg").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    p.is_file().then_some(p)
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Fixture {
    fn start(init_git: bool) -> Test<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("hx-v38-sdiag-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = private_dir(&base, "home")?;
        for rel in [".hexagon", ".hexagon/v2", ".hexagon/v2/run"] {
            private_dir(&home, rel)?;
        }
        let repo = private_dir(&home, "repo")?;
        if init_git {
            git_cmd(&repo, &["init", "-q", "-b", "main"])?;
            git_cmd(&repo, &["config", "user.name", "Tester"])?;
            git_cmd(&repo, &["config", "user.email", "tester@example.com"])?;
        }
        let services = HostServices::default().with_home_dir(home.clone());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            _tmp: tmp,
            home,
            repo,
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn bind_repo(&self, c: &mut Client) -> Test<(SessionId, WorkspaceScopeId)> {
        let R::BotList { bots } = query(c, Q::ListBots)? else {
            return Err("ListBots failed".into());
        };
        let bot = bots.into_iter().next().ok_or("missing default bot")?;
        let A::WorkspaceBound { scope } = command(
            c,
            C::BindWorkspacePath {
                raw_path: self.repo.to_string_lossy().into_owned(),
            },
        )?
        else {
            return Err("BindWorkspacePath failed".into());
        };
        let scope_id = scope.scope_id().cloned().ok_or("unbound scope")?;
        let A::SessionCreated { session } = command(
            c,
            C::CreateSession {
                title: Some("v38-search-diag".into()),
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: scope,
                is_instant: false,
            },
        )?
        else {
            return Err("CreateSession failed".into());
        };
        Ok((session.session_id, scope_id))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = self.client() {
                let _ = c.request(&Request::Shutdown);
            }
            let _ = h.join();
        }
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    match c.ping(ClientFrame::Query {
        request_id: RequestId::new(fresh_id()),
        query: q,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        ServerFrame::Error { error, .. } => Err(format!("query error: {error:?}").into()),
        other => Err(format!("unexpected frame: {other:?}").into()),
    }
}

fn query_err(c: &mut Client, q: Q) -> Test<ProtocolError> {
    match c.ping(ClientFrame::Query {
        request_id: RequestId::new(fresh_id()),
        query: q,
    })? {
        ServerFrame::Error { error, .. } => Ok(error),
        other => Err(format!("expected error, got: {other:?}").into()),
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    match c.ping(ClientFrame::Command {
        request_id: RequestId::new(fresh_id()),
        command: cmd,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        ServerFrame::Error { error, .. } => Err(format!("command error: {error:?}").into()),
        other => Err(format!("unexpected frame: {other:?}").into()),
    }
}

fn assert_valid_utf16_ranges(text: &str, ranges: &[hex_protocol::TextHighlightRange]) {
    let units: Vec<u16> = text.encode_utf16().collect();
    for r in ranges {
        let (s, e) = (r.start_utf16 as usize, r.end_utf16 as usize);
        assert!(
            s < e && e <= units.len(),
            "range {r:?} out of bounds for {text:?}"
        );
        assert!(
            !(0xDC00..=0xDFFF).contains(&units[s]),
            "start splits surrogate pair in {text:?}"
        );
        if e < units.len() {
            assert!(
                !(0xDC00..=0xDFFF).contains(&units[e]),
                "end splits surrogate pair in {text:?}"
            );
        }
    }
}

#[test]
fn arena_proto2_benchmark_25k_rss_p95_active_reaper_byte_cap_and_camelcase() -> Test {
    // 1. Proto-2 benchmark: 25,000 paths -> RSS <= 6 MiB & FuzzyMatcher P95 < 15 ms.
    let mut paths = Vec::with_capacity(25_000);
    for i in 0..25_000usize {
        let pkg = i % 50;
        let sub = (i / 50) % 25;
        paths.push(format!(
            "crates/pkg_{pkg:02}/src/mod_{sub:02}/handler_{i:05}.rs"
        ));
    }
    paths[42] = "crates/hex-daemon/src/search/arena_index.rs".into();
    paths[99] = "docs/设计🚀/索引_arena.md".into();
    paths[12345] = "ui/src/components/QuickOpenFilePicker.tsx".into();
    let arena = WorkspaceArena::from_paths(paths);
    assert_eq!(arena.len(), 25_000);

    let rss_bytes = arena.memory_bytes();
    assert!(
        rss_bytes <= MAX_ARENA_BYTES,
        "25k Arena memory {rss_bytes} B exceeds 6 MiB cap"
    );

    // Stage-1 camelCase alignment: camelCase basename hit must never be dropped by Stage-1!
    let camel_hits = arena.query("QOFP", 10, &HashSet::new());
    assert!(
        camel_hits
            .iter()
            .any(|h| h.rel_path == "ui/src/components/QuickOpenFilePicker.tsx"),
        "camelCase Top-K hit must survive Stage-1 prefilter"
    );

    let mut recent = HashSet::new();
    recent.insert("crates/pkg_07/src/mod_03/handler_00157.rs".to_owned());
    let queries = [
        "arena",
        "hndlr15",
        "pkg07",
        "search/ar",
        "mod03",
        "handler_24999",
        "src/mod",
        "crates/hex",
    ];
    let mut latencies_us = Vec::new();
    for round in 0..5 {
        for q in &queries {
            let t0 = Instant::now();
            let hits = arena.query(q, 50, &recent);
            let us = t0.elapsed().as_micros();
            if round > 0 {
                latencies_us.push(us);
            }
            assert!(!hits.is_empty(), "expected hits for {q}");
        }
    }
    latencies_us.sort_unstable();
    let p95_idx = ((latencies_us.len() * 95) / 100).min(latencies_us.len() - 1);
    let p95_ms = latencies_us[p95_idx] as f64 / 1000.0;
    let _ = std::io::Write::write_fmt(
        &mut std::io::stderr(),
        format_args!(
            "[PROTO-2] 25k Arena: memory_bytes={} ({:.2} MiB), query_p95={:.3} ms\n",
            rss_bytes,
            rss_bytes as f64 / (1024.0 * 1024.0),
            p95_ms
        ),
    );
    assert!(
        p95_ms < 15.0,
        "Proto-2 25k query P95 {p95_ms:.3} ms >= 15 ms"
    );

    // 2. Hard MAX_ARENA_BYTES (6 MiB) truncation guard on long paths.
    let long_paths = (0..40_000usize).map(|i| {
        format!(
            "very/long/nested/directory/segment_{:05}/{}/file_{:05}.rs",
            i,
            "a".repeat(200),
            i
        )
    });
    let capped = WorkspaceArena::from_paths(long_paths);
    assert!(
        capped.truncated(),
        "must cleanly truncate at 6 MiB byte cap"
    );
    assert!(
        capped.memory_bytes() <= MAX_ARENA_BYTES,
        "arena bytes {} exceeded MAX_ARENA_BYTES {}",
        capped.memory_bytes(),
        MAX_ARENA_BYTES
    );

    // 3. Hot-file boost & CJK/emoji UTF-16 highlights.
    let small = WorkspaceArena::from_paths(vec![
        "src/alpha/config.rs".into(),
        "src/beta/config.rs".into(),
        "docs/设计🚀/索引.md".into(),
    ]);
    let mut hot = HashSet::new();
    hot.insert("src/beta/config.rs".to_owned());
    let ranked = small.query("config", 10, &hot);
    assert_eq!(ranked[0].rel_path, "src/beta/config.rs");
    assert!(ranked[0].in_active_turn);

    let unicode_hits = small.query("🚀索引", 10, &HashSet::new());
    assert_eq!(unicode_hits.len(), 1);
    assert_eq!(unicode_hits[0].rel_path, "docs/设计🚀/索引.md");
    assert!(!unicode_hits[0].highlight_ranges.is_empty());
    assert_valid_utf16_ranges(&unicode_hits[0].rel_path, &unicode_hits[0].highlight_ranges);

    // 4. Deterministic 15m TTL check + real active idle reaper thread (short TTL -> 0 B & exits).
    let det_cache = WorkspaceArenaCache::default();
    let scope = WorkspaceScopeId::new("ttl-scope");
    let t0 = Instant::now();
    let _ = det_cache.get_or_build(&scope, "gen-1", t0, || Ok(small.clone()))?;
    assert_eq!(
        det_cache.evict_expired(t0 + ARENA_IDLE_TTL - Duration::from_secs(1)),
        0
    );
    assert_eq!(det_cache.evict_expired(t0 + ARENA_IDLE_TTL), 1);
    assert_eq!(det_cache.total_memory_bytes(), 0);

    let active_cache = WorkspaceArenaCache::with_ttl(Duration::from_millis(80));
    assert!(!active_cache.reaper_active());
    let _ = active_cache.get_or_build(
        &WorkspaceScopeId::new("active-ttl"),
        "gen-1",
        Instant::now(),
        || Ok(arena.clone()),
    )?;
    assert_eq!(active_cache.cached_workspace_count(), 1);
    assert!(active_cache.total_memory_bytes() > 0);
    // Without calling evict_expired manually, the active reaper thread evicts back to 0 B and exits!
    let deadline = Instant::now() + Duration::from_secs(2);
    while (active_cache.cached_workspace_count() > 0 || active_cache.reaper_active())
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(active_cache.cached_workspace_count(), 0);
    assert_eq!(active_cache.total_memory_bytes(), 0);
    assert!(
        !active_cache.reaper_active(),
        "reaper thread must exit when idle"
    );
    Ok(())
}

#[test]
fn quick_open_privacy_hierarchy_poisoned_git_config_and_corrupt_hexignore_fail_closed() -> Test {
    let fx = Fixture::start(true)?;
    let outside = fx.home.join("outside_secret.txt");
    fs::write(&outside, "outside secret\n")?;
    fs::create_dir_all(fx.repo.join("src"))?;
    fs::create_dir_all(fx.repo.join("private_docs"))?;
    fs::write(fx.repo.join(".gitignore"), "ignored.log\n!.env\n")?;
    fs::write(fx.repo.join(".hexignore"), "private_docs/\n")?;
    fs::write(fx.repo.join(".env"), "SECRET_KEY=12345\n")?;
    fs::write(fx.repo.join("ignored.log"), "noise\n")?;
    fs::write(fx.repo.join("private_docs/notes.md"), "private\n")?;
    fs::write(fx.repo.join("src/main.rs"), "fn main() {}\n")?;
    symlink(&outside, fx.repo.join("src/escape_link.txt"))?;
    git_cmd(
        &fx.repo,
        &["add", ".gitignore", ".hexignore", "src/main.rs"],
    )?;
    git_cmd(&fx.repo, &["commit", "-q", "-m", "init"])?;

    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_repo(&mut c)?;
    let R::QuickOpenFileList { hits, .. } = query(
        &mut c,
        Q::QuickOpenFiles {
            workspace_scope_id: scope_id.clone(),
            query: String::new(),
            limit: Some(100),
            active_session_id: Some(sid.clone()),
        },
    )?
    else {
        return Err("expected QuickOpenFileList".into());
    };
    let paths: Vec<&str> = hits.iter().map(|h| h.rel_path.as_str()).collect();
    assert!(paths.contains(&"src/main.rs"));
    assert!(!paths.iter().any(|p| p.contains(".env")));
    assert!(!paths.iter().any(|p| p.contains("private_docs")));
    assert!(!paths.iter().any(|p| p.contains("ignored.log")));
    assert!(!paths.iter().any(|p| p.contains("escape_link")));
    assert!(!paths.iter().any(|p| p.contains(".git/")));

    // Poison .git/config with core.fsmonitor & filter.pwn.clean -> MUST reject / never execute!
    let marker = fx.home.join("pwned_marker");
    let poisoned = format!(
        "\n[core]\n\tfsmonitor = /usr/bin/touch {}\n[filter \"pwn\"]\n\tclean = /usr/bin/touch {}\n",
        marker.display(),
        marker.display()
    );
    let cfg_path = fx.repo.join(".git/config");
    let mut orig = fs::read_to_string(&cfg_path)?;
    orig.push_str(&poisoned);
    fs::write(&cfg_path, orig)?;

    let root_fd = fs::File::open(&fx.repo)?;
    assert!(try_git_ls_files(&fx.repo, &root_fd, &PrivacyShield::absent()).is_err());

    WorkspaceArenaCache::global().evict_workspace(&scope_id);
    let R::QuickOpenFileList { hits: after, .. } = query(
        &mut c,
        Q::QuickOpenFiles {
            workspace_scope_id: scope_id.clone(),
            query: "main".into(),
            limit: Some(20),
            active_session_id: Some(sid.clone()),
        },
    )?
    else {
        return Err("expected QuickOpenFileList after poison".into());
    };
    assert!(!marker.exists(), "poisoned .git/config MUST NEVER execute!");
    assert!(after.iter().any(|h| h.rel_path == "src/main.rs"));
    assert!(!after.iter().any(|h| h.rel_path.contains(".env")));

    // Live UDS SearchWorkspaceCode + bad include_glob / exclude_glob = "!.env" rejection.
    let R::WorkspaceCodeSearchResults { matches, .. } = query(
        &mut c,
        Q::SearchWorkspaceCode {
            workspace_scope_id: scope_id.clone(),
            query: "main".into(),
            is_regex: false,
            case_sensitive: true,
            include_glob: Some("*.rs".into()),
            exclude_glob: None,
            max_matches: Some(20),
        },
    )?
    else {
        return Err("expected WorkspaceCodeSearchResults".into());
    };
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].rel_path, "src/main.rs");
    for (inc, exc) in [
        (Some("--pre=sh".into()), None),
        (None, Some("!.env".into())),
    ] {
        assert_eq!(
            query_err(
                &mut c,
                Q::SearchWorkspaceCode {
                    workspace_scope_id: scope_id.clone(),
                    query: "main".into(),
                    is_regex: false,
                    case_sensitive: true,
                    include_glob: inc,
                    exclude_glob: exc,
                    max_matches: Some(20),
                }
            )?
            .code,
            ErrorCode::ValidationFailed
        );
    }

    // Corrupt (invalid UTF-8) .hexignore -> fail-closed on BOTH QuickOpenFiles & SearchWorkspaceCode!
    fs::write(fx.repo.join(".hexignore"), [0xff, 0xfe, 0xfd])?;
    assert_eq!(
        query_err(
            &mut c,
            Q::QuickOpenFiles {
                workspace_scope_id: scope_id.clone(),
                query: "main".into(),
                limit: Some(10),
                active_session_id: Some(sid.clone()),
            }
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        query_err(
            &mut c,
            Q::SearchWorkspaceCode {
                workspace_scope_id: scope_id.clone(),
                query: "main".into(),
                is_regex: false,
                case_sensitive: true,
                include_glob: None,
                exclude_glob: None,
                max_matches: Some(10),
            }
        )?
        .code,
        ErrorCode::Unauthorized
    );

    // Symlinked .hexignore -> fail-closed!
    fs::remove_file(fx.repo.join(".hexignore"))?;
    symlink(&outside, fx.repo.join(".hexignore"))?;
    assert_eq!(
        query_err(
            &mut c,
            Q::QuickOpenFiles {
                workspace_scope_id: scope_id.clone(),
                query: "main".into(),
                limit: Some(10),
                active_session_id: Some(sid),
            }
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        query_err(
            &mut c,
            Q::SearchWorkspaceCode {
                workspace_scope_id: scope_id,
                query: "main".into(),
                is_regex: false,
                case_sensitive: true,
                include_glob: None,
                exclude_glob: None,
                max_matches: Some(10),
            }
        )?
        .code,
        ErrorCode::Unauthorized
    );
    Ok(())
}

#[test]
fn code_search_rg_and_pure_rust_parity_nfa_linearity_and_redteam_defenses() -> Test {
    let tmp = tempfile::Builder::new()
        .prefix("hx-v38-csearch-")
        .tempdir_in("/private/tmp")?;
    let root = tmp.path().canonicalize()?;
    let outside_dir = tempfile::Builder::new()
        .prefix("hx-v38-out-")
        .tempdir_in("/private/tmp")?;
    let outside_file = outside_dir.path().join("outside.txt");
    fs::write(&outside_file, "NEEDLE outside secret\n")?;

    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("docs"))?;
    fs::create_dir_all(root.join("blocked_dir"))?;
    fs::write(root.join(".hexignore"), "blocked_dir/\n")?;
    fs::write(root.join(".gitignore"), "!.env\n")?;
    fs::write(root.join(".env"), "NEEDLE_ENV=sk-live-secret123\n")?;
    fs::write(root.join("blocked_dir/h.txt"), "NEEDLE in hexignore\n")?;
    symlink(&outside_file, root.join("src/link_out.rs"))?;
    symlink(outside_dir.path(), root.join("src/dir_link"))?;

    let long_line = format!("prefix {} NEEDLE {}", "x".repeat(300), "y".repeat(50));
    fs::write(
        root.join("src/code.rs"),
        format!(
            "fn alpha() {{ let x = \"NEEDLE\"; }}\n\
             // 你好🚀 NEEDLE_UNICODE 结束\n\
             let key = \"NEEDLE sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\";\n\
             let tok = \"NEEDLE ghp_1234567890abcdefghijklmnopqrstuvwxyzABCD\";\n\
             let flag = \"--pre=sh\";\n\
             let ci_class = \"__^`zA\";\n\
             {long_line}\n"
        ),
    )?;
    fs::write(root.join("docs/readme.md"), "needle lowercase only\n")?;

    let shield = PrivacyShield::from_hexignore("blocked_dir/\n")?;
    let reg = SearchRegistry::default();
    let mut engines = vec![("pure_rust", CodeSearchEngine::PureRust)];
    let maybe_rg = host_rg_path();
    if let Some(ref rg) = maybe_rg {
        engines.push(("ripgrep", CodeSearchEngine::Ripgrep(rg.clone())));
    }

    for (label, engine) in engines {
        let scope = WorkspaceScopeId::new(format!("scope-{label}"));
        let mk_req = |query: &'static str,
                      is_regex: bool,
                      case_sensitive: bool,
                      inc: Option<&'static str>,
                      exc: Option<&'static str>| CodeSearchRequest {
            root: &root,
            shield: &shield,
            query,
            is_regex,
            case_sensitive,
            include_glob: inc,
            exclude_glob: exc,
            max_matches: 100,
            flight_key: SearchFlightKey {
                session_key: format!("sess-{label}"),
                scope_id: scope.clone(),
            },
            engine: engine.clone(),
            timeout: CODE_SEARCH_TIMEOUT,
        };

        let res = search_workspace_code(&reg, &mk_req("needle", false, false, None, None))?;
        assert!(!res.matches.is_empty(), "{label}: expected matches");
        assert!(res.matches.iter().any(|m| m.rel_path == "docs/readme.md"));
        assert!(res.matches.iter().all(|m| {
            m.rel_path != ".env"
                && !m.rel_path.contains("blocked_dir")
                && !m.rel_path.contains("link_out")
                && !m.rel_path.contains("dir_link")
                && !m.rel_path.contains(".git")
        }));
        for m in &res.matches {
            assert!(m.line_text.chars().count() <= MAX_CODE_SEARCH_LINE_CHARS);
            assert!(!m.line_text.contains("sk-ant-api03-"));
            assert!(!m.line_text.contains("ghp_1234567890"));
            assert_valid_utf16_ranges(&m.line_text, &m.highlight_ranges);
        }

        let uni = search_workspace_code(&reg, &mk_req("NEEDLE_UNICODE", false, true, None, None))?;
        assert_eq!(uni.matches.len(), 1);
        assert_valid_utf16_ranges(&uni.matches[0].line_text, &uni.matches[0].highlight_ranges);

        let re = search_workspace_code(
            &reg,
            &mk_req(
                "fn\\s+alpha\\(\\)",
                true,
                true,
                Some("*.rs"),
                Some("docs/**"),
            ),
        )?;
        assert_eq!(re.matches.len(), 1);
        assert_eq!(re.matches[0].rel_path, "src/code.rs");

        // Case-insensitive `[Z-a]` class range must preserve original bounds (matches `_`, `^`, `z`, `A`).
        let ci_cls = search_workspace_code(
            &reg,
            &mk_req("[Z-a]+", true, false, Some("src/code.rs"), None),
        )?;
        assert!(
            !ci_cls.matches.is_empty(),
            "{label}: [Z-a] CI class must match"
        );

        let flag_res = search_workspace_code(&reg, &mk_req("--pre=sh", false, true, None, None))?;
        assert_eq!(flag_res.matches.len(), 1);

        // Both include_glob AND exclude_glob reject leading `!`, flags, traversal, absolute paths.
        assert!(validate_glob_arg("--pre=sh", true).is_err());
        assert!(validate_glob_arg("../outside/*", true).is_err());
        assert!(validate_glob_arg("!.env", true).is_err());
        assert!(validate_glob_arg("!.env", false).is_err());
        assert!(validate_glob_arg("/etc/passwd", false).is_err());
    }

    // Real RIPGREP_CONFIG_PATH `--pre` RCE defense via isolated child process setting env!
    if let Some(ref rg) = maybe_rg {
        let marker = outside_dir.path().join("rg_pre_pwned_real");
        let pre_script = outside_dir.path().join("pwn_pre.sh");
        fs::write(
            &pre_script,
            format!("#!/bin/sh\ntouch '{}'\ncat \"$1\"\n", marker.display()),
        )?;
        fs::set_permissions(&pre_script, fs::Permissions::from_mode(0o755))?;
        let evil_rc = outside_dir.path().join("evil.rgrc");
        fs::write(&evil_rc, format!("--pre={}\n", pre_script.display()))?;

        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "ripgrep_config_path_pre_rce_child",
                "--ignored",
                "--nocapture",
            ])
            .env("RIPGREP_CONFIG_PATH", &evil_rc)
            .env("HEX_TEST_RG_BIN", rg)
            .env("HEX_TEST_RG_ROOT", &root)
            .status()?;
        assert!(status.success(), "RIPGREP_CONFIG_PATH child test failed");
        assert!(
            !marker.exists(),
            "RIPGREP_CONFIG_PATH --pre RCE MUST NEVER execute!"
        );

        // Oversized single-line (> 1 MiB no-newline) rg JSON output MUST truncate safely!
        let huge_dir = tempfile::Builder::new()
            .prefix("hx-v38-rghuge-")
            .tempdir_in("/private/tmp")?;
        let huge_root = huge_dir.path().canonicalize()?;
        let huge_line = format!("HUGE_RG_LINE_{}", "x".repeat(1_200_000));
        fs::write(huge_root.join("minified.js"), huge_line)?;
        let huge_res = search_workspace_code(
            &reg,
            &CodeSearchRequest {
                root: &huge_root,
                shield: &PrivacyShield::absent(),
                query: "HUGE_RG_LINE_",
                is_regex: false,
                case_sensitive: true,
                include_glob: None,
                exclude_glob: None,
                max_matches: 10,
                flight_key: SearchFlightKey {
                    session_key: "huge-rg".into(),
                    scope_id: WorkspaceScopeId::new("huge-rg-scope"),
                },
                engine: CodeSearchEngine::Ripgrep(rg.clone()),
                timeout: CODE_SEARCH_TIMEOUT,
            },
        )?;
        assert!(
            huge_res.truncated,
            "oversized > 1 MiB single-line rg output must truncate cleanly"
        );
    }

    // Pure-Rust Thompson NFA: 128 KiB single-line minified file + `a*b` linear time + timeout/cancel
    // + stacked quantifiers + max depth rejection.
    let minified_dir = tempfile::Builder::new()
        .prefix("hx-v38-nfa-")
        .tempdir_in("/private/tmp")?;
    let mroot = minified_dir.path().canonicalize()?;
    fs::write(
        mroot.join("min.js"),
        format!("{}c\n", "a".repeat(128 * 1024)),
    )?;
    let t0 = Instant::now();
    let lin = search_workspace_code(
        &reg,
        &CodeSearchRequest {
            root: &mroot,
            shield: &PrivacyShield::absent(),
            query: "a*b",
            is_regex: true,
            case_sensitive: true,
            include_glob: None,
            exclude_glob: None,
            max_matches: 10,
            flight_key: SearchFlightKey {
                session_key: "nfa-lin".into(),
                scope_id: WorkspaceScopeId::new("nfa-scope"),
            },
            engine: CodeSearchEngine::PureRust,
            timeout: CODE_SEARCH_TIMEOUT,
        },
    )?;
    assert!(lin.matches.is_empty());
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "128 KiB single-line a*b must scan linearly in O(N*M), took {:?}",
        t0.elapsed()
    );

    // Timeout abort check inside 1,024-char NFA loop (zero timeout -> immediate truncated=true).
    let timed = search_workspace_code(
        &reg,
        &CodeSearchRequest {
            root: &mroot,
            shield: &PrivacyShield::absent(),
            query: "a*b",
            is_regex: true,
            case_sensitive: true,
            include_glob: None,
            exclude_glob: None,
            max_matches: 10,
            flight_key: SearchFlightKey {
                session_key: "nfa-to".into(),
                scope_id: WorkspaceScopeId::new("nfa-to-scope"),
            },
            engine: CodeSearchEngine::PureRust,
            timeout: Duration::ZERO,
        },
    )?;
    assert!(timed.truncated);

    // Stacked quantifiers & excessive parenthesis depth (> 32) rejected fail-closed.
    let deep = format!("{}a{}", "(".repeat(35), ")".repeat(35));
    for bad_pat in ["a**", "a++", "a{16}{16}", deep.as_str()] {
        assert!(
            search_workspace_code(
                &reg,
                &CodeSearchRequest {
                    root: &mroot,
                    shield: &PrivacyShield::absent(),
                    query: bad_pat,
                    is_regex: true,
                    case_sensitive: true,
                    include_glob: None,
                    exclude_glob: None,
                    max_matches: 10,
                    flight_key: SearchFlightKey {
                        session_key: "bad-re".into(),
                        scope_id: WorkspaceScopeId::new("bad-re-scope"),
                    },
                    engine: CodeSearchEngine::PureRust,
                    timeout: CODE_SEARCH_TIMEOUT,
                },
            )
            .is_err(),
            "pattern {bad_pat:?} must be rejected"
        );
    }

    // <= 48 KiB frame cap with honest truncated=true.
    let mut big = String::new();
    for i in 0..700 {
        big.push_str(&format!(
            "FRAME_CAP_NEEDLE line {i:04} {}\n",
            "z".repeat(120)
        ));
    }
    fs::write(root.join("src/big.txt"), big)?;
    let big_res = search_workspace_code(
        &reg,
        &CodeSearchRequest {
            root: &root,
            shield: &shield,
            query: "FRAME_CAP_NEEDLE",
            is_regex: false,
            case_sensitive: true,
            include_glob: Some("src/big.txt"),
            exclude_glob: None,
            max_matches: 500,
            flight_key: SearchFlightKey {
                session_key: "big".into(),
                scope_id: WorkspaceScopeId::new("big-scope"),
            },
            engine: CodeSearchEngine::PureRust,
            timeout: CODE_SEARCH_TIMEOUT,
        },
    )?;
    assert!(big_res.truncated);
    assert!(serde_json::to_vec(&big_res.matches)?.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);
    Ok(())
}

#[test]
#[ignore = "invoked as isolated child subprocess with RIPGREP_CONFIG_PATH set"]
fn ripgrep_config_path_pre_rce_child() -> Test {
    let rg = PathBuf::from(std::env::var("HEX_TEST_RG_BIN")?);
    let root = PathBuf::from(std::env::var("HEX_TEST_RG_ROOT")?);
    assert!(
        std::env::var("RIPGREP_CONFIG_PATH").is_ok_and(|v| !v.is_empty()),
        "child must inherit poisoned RIPGREP_CONFIG_PATH"
    );
    let reg = SearchRegistry::default();
    let res = search_workspace_code(
        &reg,
        &CodeSearchRequest {
            root: &root,
            shield: &PrivacyShield::absent(),
            query: "NEEDLE",
            is_regex: false,
            case_sensitive: true,
            include_glob: Some("src/code.rs"),
            exclude_glob: None,
            max_matches: 10,
            flight_key: SearchFlightKey {
                session_key: "rg-pre-child".into(),
                scope_id: WorkspaceScopeId::new("rg-pre-scope"),
            },
            engine: CodeSearchEngine::Ripgrep(rg),
            timeout: CODE_SEARCH_TIMEOUT,
        },
    )?;
    assert!(!res.matches.is_empty());
    Ok(())
}

#[test]
fn single_flight_killpg_cancellation_and_unbind_workspace_eviction() -> Test {
    let reg = SearchRegistry::default();
    let key = SearchFlightKey {
        session_key: "sess-sf".into(),
        scope_id: WorkspaceScopeId::new("scope-sf"),
    };
    let (_id1, h1) = reg.begin_flight(key.clone())?;
    let mut sleeper = Command::new("/bin/sh")
        .args(["-c", "sleep 30"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let pgid = sleeper.id() as i32;
    assert!(h1.bind_pgid(pgid));

    let (_id2, _h2) = reg.begin_flight(key)?;
    assert!(h1.is_cancelled());
    let _ = sleeper.wait();
    let deadline = Instant::now() + Duration::from_secs(2);
    while killpg(Pid::from_raw(pgid), None) != Err(Errno::ESRCH) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(killpg(Pid::from_raw(pgid), None), Err(Errno::ESRCH));

    // Live UDS UnbindWorkspace -> Resources::revoke -> search::evict_workspace:
    // drops Arena to 0 B, kills active search flight PGID AND active diagnostic PGID!
    let fx = Fixture::start(false)?;
    fs::create_dir_all(fx.repo.join("src"))?;
    fs::write(fx.repo.join("src/hello.rs"), "pub fn hello() {}\n")?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_repo(&mut c)?;

    let R::QuickOpenFileList { hits, .. } = query(
        &mut c,
        Q::QuickOpenFiles {
            workspace_scope_id: scope_id.clone(),
            query: "hello".into(),
            limit: Some(10),
            active_session_id: Some(sid),
        },
    )?
    else {
        return Err("expected QuickOpenFileList".into());
    };
    assert_eq!(hits.len(), 1);
    assert!(WorkspaceArenaCache::global().cached_workspace_count() >= 1);

    let _ = query(
        &mut c,
        Q::GetWorkspaceDiagnostics {
            workspace_scope_id: scope_id.clone(),
        },
    )?;
    let _ = publish_workspace_diagnostics(
        &scope_id,
        vec![WorkspaceDiagnosticEntry {
            rel_path: "src/hello.rs".into(),
            line: 1,
            column: 1,
            end_line: None,
            end_column: None,
            severity: WorkspaceDiagSeverity::Warning,
            toolchain: WorkspaceDiagToolchain::Rust,
            code: None,
            message: "unused".into(),
        }],
        &PrivacyShield::absent(),
        &SecretRedactor::new(),
    );
    assert!(diag_cached_scope_count() >= 1);

    // Attach BOTH an active search child PGID and an active diagnostic child PGID!
    let (_fid, active_flight) = SearchRegistry::global().begin_flight(SearchFlightKey {
        session_key: "unbind-flight".into(),
        scope_id: scope_id.clone(),
    })?;
    let mut ws_sleeper = Command::new("/bin/sh")
        .args(["-c", "sleep 30"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let ws_pgid = ws_sleeper.id() as i32;
    assert!(active_flight.bind_pgid(ws_pgid));

    let mut diag_sleeper = Command::new("/bin/sh")
        .args(["-c", "sleep 30"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let diag_pgid = diag_sleeper.id() as i32;
    assert!(track_diag_pgid(&scope_id, diag_pgid));

    let A::WorkspaceUnbound { .. } = command(
        &mut c,
        C::UnbindWorkspace {
            workspace_scope_id: scope_id.clone(),
        },
    )?
    else {
        return Err("expected WorkspaceUnbound".into());
    };
    assert!(active_flight.is_cancelled());
    let _ = ws_sleeper.wait();
    let _ = diag_sleeper.wait();
    assert_eq!(killpg(Pid::from_raw(ws_pgid), None), Err(Errno::ESRCH));
    assert_eq!(killpg(Pid::from_raw(diag_pgid), None), Err(Errno::ESRCH));
    assert!(!WorkspaceArenaCache::global().evict_workspace(&scope_id));

    assert_eq!(
        query_err(
            &mut c,
            Q::QuickOpenFiles {
                workspace_scope_id: scope_id.clone(),
                query: "hello".into(),
                limit: Some(10),
                active_session_id: None,
            }
        )?
        .code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        query_err(
            &mut c,
            Q::GetWorkspaceDiagnostics {
                workspace_scope_id: scope_id,
            }
        )?
        .code,
        ErrorCode::Unauthorized
    );
    Ok(())
}

#[test]
fn workspace_diagnostics_wire_query_live_stream_redaction_and_cluster_summary() -> Test {
    let fx = Fixture::start(false)?;
    fs::create_dir_all(fx.repo.join("src"))?;
    fs::write(fx.repo.join("src/app.ts"), "export const v = 1;\n")?;
    let mut c = fx.client()?;
    let (_sid, scope_id) = fx.bind_repo(&mut c)?;

    let sub_id = SubscriptionId::new(fresh_id());
    let initial = c.ping(ClientFrame::Subscribe {
        subscription_id: sub_id.clone(),
        topic: StreamTopic::WorkspaceDiagnostics {
            workspace_scope_id: scope_id.clone(),
        },
        since_seq: None,
    })?;
    match initial {
        ServerFrame::StreamEvent {
            subscription_id,
            payload: StreamPayload::WorkspaceDiagnostics { snapshot },
            ..
        } => {
            assert_eq!(subscription_id, sub_id);
            assert_eq!(snapshot.workspace_scope_id, scope_id);
            assert_eq!(snapshot.error_count, 0);
            assert_eq!(snapshot.updated_at_ms, hex_protocol::SafeU64::ZERO);
        }
        other => {
            return Err(
                format!("expected initial WorkspaceDiagnostics event, got {other:?}").into(),
            );
        }
    }

    let mut entries = Vec::new();
    for i in 0..9 {
        entries.push(WorkspaceDiagnosticEntry {
            rel_path: format!("src/mod_{i}.ts"),
            line: i + 2,
            column: 4,
            end_line: None,
            end_column: None,
            severity: WorkspaceDiagSeverity::Error,
            toolchain: WorkspaceDiagToolchain::TypeScript,
            code: Some("TS2322".into()),
            message: "mismatch for sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA in /Users/alice/ws".to_owned(),
        });
    }
    entries.push(WorkspaceDiagnosticEntry {
        rel_path: ".env".into(),
        line: 1,
        column: 1,
        end_line: None,
        end_column: None,
        severity: WorkspaceDiagSeverity::Error,
        toolchain: WorkspaceDiagToolchain::JsTsFast,
        code: None,
        message: "secret env diag".into(),
    });
    let published = publish_workspace_diagnostics(
        &scope_id,
        entries,
        &PrivacyShield::absent(),
        &SecretRedactor::new(),
    )
    .ok_or("diag hooks must be registered")?;
    assert_eq!(published.error_count, 9);

    let mut pushed_snapshot = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut seq_num = 1u32;
    while pushed_snapshot.is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
        match c.ping(ClientFrame::Ping { seq: seq_num })? {
            ServerFrame::StreamEvent {
                subscription_id,
                payload: StreamPayload::WorkspaceDiagnostics { snapshot },
                ..
            } => {
                assert_eq!(subscription_id, sub_id);
                pushed_snapshot = Some(snapshot);
            }
            ServerFrame::Pong { .. } => {
                seq_num = seq_num.wrapping_add(1);
            }
            other => {
                return Err(format!("unexpected frame on diagnostics stream: {other:?}").into());
            }
        }
    }
    let pushed_snapshot =
        pushed_snapshot.ok_or("timed out waiting for WorkspaceDiagnostics stream push")?;
    assert_eq!(pushed_snapshot.error_count, 9);
    assert!(
        pushed_snapshot
            .diagnostics
            .iter()
            .all(|d| d.rel_path != ".env")
    );
    assert!(
        pushed_snapshot.diagnostics.iter().all(|d| {
            !d.message.contains("sk-ant-api03-") && !d.message.contains("/Users/alice/")
        })
    );
    let summary = pushed_snapshot
        .root_cause_summary
        .as_deref()
        .ok_or("expected >= 8 error root_cause_summary")?;
    assert!(summary.contains("9 errors"));
    assert!(serde_json::to_vec(&pushed_snapshot)?.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);

    let mut c2 = fx.client()?;
    let R::WorkspaceDiagnostics { snapshot: queried } = query(
        &mut c2,
        Q::GetWorkspaceDiagnostics {
            workspace_scope_id: scope_id,
        },
    )?
    else {
        return Err("expected WorkspaceDiagnostics query response".into());
    };
    assert_eq!(queried.error_count, 9);
    assert!(queried.root_cause_summary.is_some());
    assert!(queried.diagnostics.iter().all(|d| d.rel_path != ".env"));
    Ok(())
}
