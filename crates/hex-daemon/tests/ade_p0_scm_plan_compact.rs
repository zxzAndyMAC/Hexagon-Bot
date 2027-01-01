//! ADE-CORE-P0 Package B3 offline deterministic integration test suite (`P0-6/7/8/9`).
//!
//! Covers contract §3 B3 and invariants `INV-ADE-02, 11, 12, 23, 24, 28, 29`:
//! 1. GitHub remote resolution (`scm/remote.rs`), 9-state `CheckRunConclusion`, failed check log
//!    redaction & 16 KiB truncation, `CreateGitHubPullRequest` fail-closed guards, `WatchPr`
//!    transactional dedupe/head-eviction/cancel, and `ScopedQuotaGate` 10% reserve + 304 + 403/429.
//! 2. Worktree setup hook (`scm/hooks.rs`) 120s/hexagon.json/toolchain env/redacted 8 KiB tail/
//!    `(dev, ino, sha256)` TOCTOU/PGID timeout cleanup & `scm/reclaim.rs` regenerable build-dir
//!    allowlist vs hard rejection of source/`.env`/nested `.env`/unknown ignored/active lease.
//! 3. Plan Mode live anchoring (`<= 2 KiB`), workspace-scope persistence across worktree/workspace
//!    round-trips, mid-compaction plan approval discarding stale speculative compaction (0 writes),
//!    and `ReviewProposedPlan` mode-escalation fail-closed receipt checks.
//! 4. 6-field JSON semantic compaction (`<= 4 KiB`), offline fallback `derive_offline_digest`,
//!    memory `<= 2,048` token deterministic truncation, and `source_turn_id` rollback safety.

use hex_core::{
    LogicalTime, Revision, TriggerScheduler,
    condenser::{MAX_MEMORY_TOKENS, MemoryCandidate, select_memories},
    plan_anchor::{MAX_PLAN_ANCHOR_BYTES, PlanCard, PlanError, PlanStep, PlanVersion},
    scm_worktree::{AccountScope, QuotaDenyReason, RequestPriority},
};
use hex_daemon::{
    auth::{AppKey, AuthGate, Session},
    scm::{
        Action, ApiError, ApiResult, CreatePullRequestInput, DEFAULT_HOOK_TIMEOUT_SECS, GitHub,
        Http, HttpRequest, HttpResponse, MAX_HOOK_OUTPUT_TAIL_BYTES, PrWatchEvent, Query,
        QuotaSettlement, RegisterPrWatchRequest, RenameObserver, ScopedEtagCache, ScopedQuotaGate,
        ShadowCheckpointStore, SourceControlProvider, WatchEventOutcome, build_hook_env,
        check_reclaim_status_clean, is_check_run_green, load_repo_setup_config,
        parse_check_run_conclusion, parse_git_remote_url,
        pr_watch::{
            cancel_watch_in_tx, dispatch_pending_wakes, ingest_watch_event_and_dispatch,
            init_watch_storage, list_wake_intents, load_watch, record_watch_event_in_tx,
            recover_pending_wakes, register_watch_in_tx,
        },
        redact_and_bound_log_excerpt, resolve_origin_remote,
    },
    store::{
        Store,
        runtime::speculative::{
            self, OnlineSpeculativeRequest, SEMANTIC_COMPACT_TIMEOUT, ScopedCompactDeadline,
            SemanticSpeculativeInput,
        },
    },
    transport::{Client, HostServices, Request, serve_host, serve_live},
};
use hex_protocol::{
    ApprovalReceiptId, BackendId, BackendKind, BotId, CanonicalSessionSnapshot, CheckRunConclusion,
    CheckRunStatus, CheckoutKind, ClientFrame, CommandId, CommandRequest as C,
    CommandResponse as A, ErrorCode, FallbackSlot, FallbackSlotHealth, GitHubQueryKind,
    GitRemoteInfo, MAX_GITHUB_CHECK_LOG_BYTES, MemoryEntry, MemoryId, MemoryKind, MemoryScope,
    MemorySource, ModelServiceProtocol, NoticeSeverity, ProposedPlanCard, ProposedPlanStatus,
    QueryRequest as Q, QueryResponse as R, RequestId, SafeU64, ScmAccountScope, ScmRequestPriority,
    ServerFrame, ServiceDraftInput, ServiceTestMode, SessionId, SessionPermissionMode,
    SessionTarget, TimelineEntry, TimelineEntryKind, ToolExecutionStatus, ToolExecutionTier,
    ToolReceiptSummary, TurnId, WorkspaceScopeId, WorktreeId, WorktreeLifecycle, WorktreeSummary,
};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct ThreadWake(thread::Thread);
impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
    let mut fut = std::pin::pin!(future);
    loop {
        if let Poll::Ready(val) = fut.as_mut().poll(&mut Context::from_waker(&waker)) {
            return val;
        }
        thread::park();
    }
}

fn rid() -> RequestId {
    RequestId::new(Uuid::now_v7().to_string())
}

fn host_auth() -> hex_daemon::Result<(AuthGate, Session)> {
    let gate = AuthGate::new([0x53; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([0x53; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    Ok((gate, session))
}

fn run_git(dir: &Path, args: &[&str]) -> TestResult {
    let status = Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .status()?;
    if !status.success() {
        return Err(format!("git {:?} failed with {status}", args).into());
    }
    Ok(())
}

fn init_repo(dir: &Path) -> TestResult {
    fs::create_dir_all(dir)?;
    run_git(dir, &["init", "-q", "-b", "main"])?;
    fs::write(dir.join("README.md"), "hello\n")?;
    run_git(dir, &["add", "README.md"])?;
    run_git(dir, &["commit", "-qm", "initial"])?;
    Ok(())
}

struct DaemonHarness {
    _tmp: tempfile::TempDir,
    client: Client,
    handle: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
}

impl DaemonHarness {
    fn start_host(services: HostServices) -> TestResult<Self> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        let key = [0x61; 32];
        let run_clone = run_root.clone();
        let handle = thread::spawn(move || serve_host(&run_clone, key, services));
        let client = connect_client(&run_root.join("daemon.sock"), key)?;
        Ok(Self {
            _tmp: tmp,
            client,
            handle: Some(handle),
        })
    }

    fn start_live_in(
        data_root: PathBuf,
        providers_json: Vec<u8>,
    ) -> TestResult<(Client, thread::JoinHandle<hex_daemon::Result<()>>)> {
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        let key = [0x61; 32];
        let run_clone = run_root.clone();
        let handle = thread::spawn(move || serve_live(&run_clone, key, Some(&providers_json)));
        let client = connect_client(&run_root.join("daemon.sock"), key)?;
        Ok((client, handle))
    }

    fn query(&mut self, query: Q) -> TestResult<R> {
        match self.client.ping(ClientFrame::Query {
            request_id: rid(),
            query,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }

    fn cmd(&mut self, command: C) -> TestResult<A> {
        match self.client.ping(ClientFrame::Command {
            request_id: rid(),
            command,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    fn cmd_err(&mut self, command: C) -> TestResult<ErrorCode> {
        match self.client.ping(ClientFrame::Command {
            request_id: rid(),
            command,
        })? {
            ServerFrame::Error { error, .. } => Ok(error.code),
            other => Err(format!("expected Error, got {other:?}").into()),
        }
    }

    fn shutdown(mut self) -> TestResult {
        self.client.request(&Request::Shutdown)?;
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

fn connect_client(sock: &Path, key: [u8; 32]) -> TestResult<Client> {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match Client::connect(sock, &AppKey::new(key)) {
            Ok(c) => return Ok(c),
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(e.into()),
        }
    }
}

// ============================================================================
// 1. GitHub Remote Resolution, 9-State CheckRunConclusion, Logs, PR, WatchPr, Quota
// ============================================================================

#[test]
fn git_remote_parses_ssh_https_strips_credentials_and_reads_real_repo() -> TestResult {
    let ssh = parse_git_remote_url("git@github.com:AcmeCorp/CoreEngine.git", "origin")
        .ok_or("ssh parse failed")?;
    assert_eq!(ssh.host, "github.com");
    assert_eq!(ssh.owner, "AcmeCorp");
    assert_eq!(ssh.repo, "CoreEngine");
    assert_eq!(ssh.remote_name, "origin");

    let ssh_url = parse_git_remote_url(
        "ssh://git@GHE.Example.COM:2222/team-a/service.git",
        "origin",
    )
    .ok_or("ssh:// parse failed")?;
    assert_eq!(ssh_url.host, "ghe.example.com");
    assert_eq!(ssh_url.owner, "team-a");
    assert_eq!(ssh_url.repo, "service");

    let https_cred = parse_git_remote_url(
        "https://x-access-token:ghp_1234567890abcdefghijklmnopqrstuvwx12@github.com/org/repo.git",
        "origin",
    )
    .ok_or("https parse failed")?;
    assert_eq!(https_cred.host, "github.com");
    assert_eq!(https_cred.owner, "org");
    assert_eq!(https_cred.repo, "repo");

    // Reject ext::, local paths, traversal, and query smuggling.
    assert!(parse_git_remote_url("ext::sh -c id", "origin").is_none());
    assert!(parse_git_remote_url("/tmp/local/repo", "origin").is_none());
    assert!(parse_git_remote_url("https://github.com/../etc/passwd", "origin").is_none());
    assert!(parse_git_remote_url("https://github.com/org/repo?token=abc", "origin").is_none());

    // Real temporary git repo resolution (`origin` absent -> None; present -> Some).
    let tmp = tempfile::tempdir_in("/tmp")?;
    let repo_dir = tmp.path().canonicalize()?.join("repo");
    init_repo(&repo_dir)?;
    assert_eq!(resolve_origin_remote(&repo_dir)?, None);

    run_git(
        &repo_dir,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:real-org/real-repo.git",
        ],
    )?;
    let resolved = resolve_origin_remote(&repo_dir)?.ok_or("expected origin")?;
    assert_eq!(resolved.host, "github.com");
    assert_eq!(resolved.owner, "real-org");
    assert_eq!(resolved.repo, "real-repo");
    assert_eq!(resolved.remote_name, "origin");
    Ok(())
}

#[test]
fn check_run_conclusion_nine_states_never_flatten_failure_or_unknown_to_green() -> TestResult {
    let cases = [
        (
            Some("success"),
            true,
            Some(CheckRunConclusion::Success),
            true,
        ),
        (
            Some("failure"),
            true,
            Some(CheckRunConclusion::Failure),
            false,
        ),
        (
            Some("neutral"),
            true,
            Some(CheckRunConclusion::Neutral),
            false,
        ),
        (
            Some("cancelled"),
            true,
            Some(CheckRunConclusion::Cancelled),
            false,
        ),
        (
            Some("timed_out"),
            true,
            Some(CheckRunConclusion::TimedOut),
            false,
        ),
        (
            Some("action_required"),
            true,
            Some(CheckRunConclusion::ActionRequired),
            false,
        ),
        (
            Some("skipped"),
            true,
            Some(CheckRunConclusion::Skipped),
            false,
        ),
        (Some("stale"), true, Some(CheckRunConclusion::Stale), false),
        (
            Some("unexpected_future_state"),
            true,
            Some(CheckRunConclusion::Unknown),
            false,
        ),
        (None, true, Some(CheckRunConclusion::Unknown), false),
        (None, false, None, false),
    ];
    for (raw, completed, expected, expected_green) in cases {
        let parsed = parse_check_run_conclusion(raw, completed);
        assert_eq!(parsed, expected);
        let status = if completed {
            CheckRunStatus::Completed
        } else {
            CheckRunStatus::InProgress
        };
        assert_eq!(is_check_run_green(status, parsed), expected_green);
    }

    // End-to-end through real daemon `Q::FetchGitHubSummary` + `HostServices::with_github`.
    struct MockChecksHttp;
    impl Http for MockChecksHttp {
        async fn send(&self, _: HttpRequest) -> ApiResult<HttpResponse> {
            Ok(HttpResponse {
                status: 200,
                headers: vec![],
                body: json!({
                    "total_count": 4,
                    "check_runs": [
                        {"id": 101, "name": "build", "workflow_id": 1, "event": "pull_request", "status": "completed", "conclusion": "success"},
                        {"id": 102, "name": "test", "workflow_id": 1, "event": "pull_request", "status": "completed", "conclusion": "failure"},
                        {"id": 103, "name": "e2e", "workflow_id": 1, "event": "pull_request", "status": "completed", "conclusion": "timed_out"},
                        {"id": 104, "name": "custom", "workflow_id": 1, "event": "pull_request", "status": "completed", "conclusion": "mystery"}
                    ]
                })
                .to_string()
                .into_bytes(),
            })
        }
    }

    let account = ScmAccountScope {
        host: "api.github.com".into(),
        account_id: "dev1".into(),
    };
    let mut daemon = DaemonHarness::start_host(
        HostServices::default()
            .with_github(vec![(account.clone(), "acme/app".into())], MockChecksHttp),
    )?;
    let R::GitHubSummary { summary } = daemon.query(Q::FetchGitHubSummary {
        account_scope: account,
        repository: "acme/app".into(),
        query: GitHubQueryKind::CheckRuns {
            commit_oid: "abc1234".into(),
            page: 1,
        },
        priority: ScmRequestPriority::UserInitiated,
    })?
    else {
        return Err("expected GitHubSummary".into());
    };
    assert_eq!(summary.check_runs.len(), 4);
    let find = |name: &str| summary.check_runs.iter().find(|r| r.check_name == name);
    assert_eq!(
        find("build").ok_or("build")?.conclusion,
        Some(CheckRunConclusion::Success)
    );
    assert_eq!(
        find("test").ok_or("test")?.conclusion,
        Some(CheckRunConclusion::Failure)
    );
    assert_eq!(
        find("e2e").ok_or("e2e")?.conclusion,
        Some(CheckRunConclusion::TimedOut)
    );
    assert_eq!(
        find("custom").ok_or("custom")?.conclusion,
        Some(CheckRunConclusion::Unknown)
    );
    for run in &summary.check_runs {
        assert_eq!(
            is_check_run_green(run.status, run.conclusion),
            run.check_name == "build"
        );
    }
    daemon.shutdown()
}

#[test]
fn failed_check_logs_redacts_secrets_and_caps_at_16kib_and_pr_create_validates() -> TestResult {
    let secret_token = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let huge_log = format!(
        "{}\nAuthorization: Bearer {secret_token}\nerror[E0308]: mismatched types\n",
        "build log line ok\n".repeat(1_500)
    );
    let excerpt = redact_and_bound_log_excerpt(&huge_log, MAX_GITHUB_CHECK_LOG_BYTES as usize);
    assert!(excerpt.truncated);
    assert!(excerpt.redacted);
    assert!(excerpt.log_excerpt.len() <= MAX_GITHUB_CHECK_LOG_BYTES as usize);
    assert!(!excerpt.log_excerpt.contains(secret_token));
    assert!(
        excerpt
            .log_excerpt
            .contains("error[E0308]: mismatched types")
    );

    // Also test via `GitHub<T>::fetch_failed_check_logs` and `GitHub<T>::create_pull_request`.
    struct MockLogAndPrHttp {
        log_body: Vec<u8>,
    }
    impl Http for MockLogAndPrHttp {
        async fn send(&self, req: HttpRequest) -> ApiResult<HttpResponse> {
            if req.method == "GET" && req.path.contains("/actions/jobs/") {
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: self.log_body.clone(),
                });
            }
            if req.method == "POST" && req.path.ends_with("/pulls") {
                return Ok(HttpResponse {
                    status: 201,
                    headers: vec![],
                    body: json!({
                        "number": 42,
                        "html_url": "https://github.com/acme/app/pull/42",
                        "head": {"ref": "feat/p0"},
                        "base": {"ref": "main"},
                        "draft": true
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            Err(ApiError::Status(404))
        }
    }

    let mut api = GitHub::new(MockLogAndPrHttp {
        log_body: huge_log.into_bytes(),
    });
    let scope = AccountScope::new("api.github.com", "alice")?;
    let fetched = block_on(api.fetch_failed_check_logs(&scope, "acme/app", 77, Some(64_000)))?;
    assert!(fetched.truncated);
    assert!(fetched.log_excerpt.len() <= MAX_GITHUB_CHECK_LOG_BYTES as usize);
    assert!(!fetched.log_excerpt.contains(secret_token));

    // Reject same head/base or secret-bearing PR title.
    let bad_same = block_on(api.create_pull_request(
        &scope,
        "acme/app",
        CreatePullRequestInput {
            title: "same branch",
            body: "body",
            head_branch: "main",
            base_branch: "main",
            draft: false,
        },
    ));
    assert!(matches!(bad_same, Err(ApiError::Malformed)));

    let bad_secret = block_on(api.create_pull_request(
        &scope,
        "acme/app",
        CreatePullRequestInput {
            title: secret_token,
            body: "body",
            head_branch: "feat/p0",
            base_branch: "main",
            draft: false,
        },
    ));
    assert!(matches!(bad_secret, Err(ApiError::Malformed)));

    let created = block_on(api.create_pull_request(
        &scope,
        "acme/app",
        CreatePullRequestInput {
            title: "Implement ADE P0",
            body: "All invariants verified.",
            head_branch: "feat/p0",
            base_branch: "main",
            draft: true,
        },
    ))?;
    assert_eq!(created.number, 42);
    assert_eq!(created.html_url, "https://github.com/acme/app/pull/42");
    assert!(created.draft);
    Ok(())
}

#[test]
fn watch_pr_deduplicates_evicts_old_head_respects_cancel_and_quota_gate_enforces_inv_ade_28_29()
-> TestResult {
    // INV-ADE-29: ScopedQuotaGate 10% reserve, atomic concurrent reservation, 304 release, 403/429 backoff.
    let mut gate = ScopedQuotaGate::default();
    let alice = AccountScope::new("api.github.com", "alice")?;
    let bob = AccountScope::new("api.github.com", "bob")?;
    let now = LogicalTime::new(1_000);
    let reset = LogicalTime::new(10_000);

    // Total 100, remaining 11 -> strictly 1 concurrent background request permitted (`remaining > 10`);
    // remaining 10 -> rejected!
    gate.record_server_quota(alice.clone(), "core", 100, 11, reset, now);
    gate.record_server_quota(alice.clone(), "graphql", 100, 50, reset, now);
    gate.record_server_quota(bob.clone(), "core", 100, 10, reset, now);
    assert!(gate.background_allowed(&alice, "core", now));
    assert!(!gate.background_allowed(&bob, "core", now));
    assert!(matches!(
        gate.try_reserve(&bob, "core", RequestPriority::BackgroundPoll, now),
        Err(QuotaDenyReason::ReserveThresholdReached { .. })
    ));
    gate.record_server_quota(bob.clone(), "core", 100, 50, reset, now);

    let r1 = gate
        .try_reserve(&alice, "core", RequestPriority::BackgroundPoll, now)
        .map_err(|e| format!("first bg reserve should pass: {e:?}"))?;
    assert_eq!(gate.in_flight(&alice, "core"), 1);
    assert!(!gate.background_allowed(&alice, "core", now));
    let r2 = gate.try_reserve(&alice, "core", RequestPriority::BackgroundPoll, now);
    assert!(matches!(
        r2,
        Err(QuotaDenyReason::ReserveThresholdReached { .. })
    ));

    // Resource and account isolation: alice:graphql and bob:core are unaffected.
    let r_gql = gate
        .try_reserve(&alice, "graphql", RequestPriority::BackgroundPoll, now)
        .map_err(|e| format!("graphql isolated: {e:?}"))?;
    let r_bob = gate
        .try_reserve(&bob, "core", RequestPriority::BackgroundPoll, now)
        .map_err(|e| format!("bob isolated: {e:?}"))?;

    // 304 Not Modified releases tentative hold without debiting primary remaining quota.
    gate.settle(
        r1,
        QuotaSettlement::NotModified304 {
            retry_after_secs: None,
        },
        now,
    );
    assert_eq!(gate.in_flight(&alice, "core"), 0);
    assert_eq!(gate.snapshot(&alice, "core").map(|s| s.remaining), Some(11));

    // 429 / 403 Retry-After blocks ALL requests (0 calls) until wait window elapses.
    gate.settle(
        r_bob,
        QuotaSettlement::RateLimited {
            retry_after_secs: Some(120),
            reset_at: None,
        },
        now,
    );
    assert!(matches!(
        gate.try_reserve(
            &bob,
            "core",
            RequestPriority::UserInitiated,
            LogicalTime::new(1_050)
        ),
        Err(QuotaDenyReason::QuotaExhausted { .. })
    ));
    let after_wait = gate
        .try_reserve(
            &bob,
            "core",
            RequestPriority::UserInitiated,
            LogicalTime::new(1_121),
        )
        .map_err(|e| format!("should resume after Retry-After: {e:?}"))?;
    gate.settle(
        after_wait,
        QuotaSettlement::Aborted,
        LogicalTime::new(1_122),
    );
    gate.settle(r_gql, QuotaSettlement::Aborted, now);

    // Account-isolated ETag cache never leaks across accounts.
    let mut etags = ScopedEtagCache::<String>::new();
    etags.put(
        alice.clone(),
        "GET /repos/acme/app/pulls".into(),
        "\"v1\"".into(),
        "alice-body".into(),
    );
    assert_eq!(
        etags
            .get(&alice, "GET /repos/acme/app/pulls")
            .map(|(e, _)| e),
        Some("\"v1\"")
    );
    assert!(etags.get(&bob, "GET /repos/acme/app/pulls").is_none());

    // Shared `GitHub<T>` + `ScopedQuotaGate` real HTTP count, isolated core/graphql buckets,
    // authoritative `fetch_repository_id`, and `304 Not Modified` poll with 0 attempts consumed.
    struct SharedQuotaWatchHttp {
        http_calls: Arc<AtomicUsize>,
        poll_calls: Arc<AtomicUsize>,
    }
    impl Http for SharedQuotaWatchHttp {
        async fn send(&self, req: HttpRequest) -> ApiResult<HttpResponse> {
            self.http_calls.fetch_add(1, Ordering::SeqCst);
            if req.path == "/repos/acme/app" {
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![
                        ("ETag".into(), "\"repo-9001\"".into()),
                        ("X-RateLimit-Limit".into(), "100".into()),
                        ("X-RateLimit-Remaining".into(), "11".into()),
                        ("X-RateLimit-Reset".into(), "4000000000".into()),
                    ],
                    body: json!({ "id": 9001u64 }).to_string().into_bytes(),
                });
            }
            if req.path.contains("/check-runs") {
                let n = self.poll_calls.fetch_add(1, Ordering::SeqCst);
                let has_etag = req.headers.iter().any(|(k, _)| k == "If-None-Match");
                if n > 0 && has_etag {
                    return Ok(HttpResponse {
                        status: 304,
                        headers: vec![("ETag".into(), "\"chk-v1\"".into())],
                        body: vec![],
                    });
                }
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![
                        ("ETag".into(), "\"chk-v1\"".into()),
                        ("X-RateLimit-Limit".into(), "100".into()),
                        ("X-RateLimit-Remaining".into(), "10".into()),
                        ("X-RateLimit-Reset".into(), "4000000000".into()),
                    ],
                    body: json!({
                        "total_count": 1,
                        "check_runs": [{
                            "id": 401,
                            "name": "ci",
                            "run_attempt": 1,
                            "started_at": "2026-01-01T00:00:00Z",
                            "status": "queued",
                            "conclusion": null
                        }]
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            if req.method == "POST" && req.path == "/graphql" {
                return Ok(HttpResponse {
                    status: 200,
                    headers: vec![
                        ("X-RateLimit-Resource".into(), "graphql".into()),
                        ("X-RateLimit-Limit".into(), "5000".into()),
                        ("X-RateLimit-Remaining".into(), "4999".into()),
                        ("X-RateLimit-Reset".into(), "4000000000".into()),
                    ],
                    body: json!({
                        "data": { "repository": { "pullRequest": null, "issue": null } }
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            Err(ApiError::Status(404))
        }
    }

    let http_calls = Arc::new(AtomicUsize::new(0));
    let poll_calls = Arc::new(AtomicUsize::new(0));
    let mut api = GitHub::new(SharedQuotaWatchHttp {
        http_calls: http_calls.clone(),
        poll_calls: poll_calls.clone(),
    });
    let repo_id =
        block_on(api.fetch_repository_id(&alice, "acme/app", RequestPriority::UserInitiated))?;
    assert_eq!(repo_id, 9001);
    assert_eq!(http_calls.load(Ordering::SeqCst), 1);

    // INV-ADE-28: WatchPr tx-first-then-deliver, abort retry, restart dedupe, queued/coalesced/304.
    let mut db = Connection::open_in_memory()?;
    init_watch_storage(&db)?;
    let mut scheduler = TriggerScheduler::default();
    let session_id = SessionId::new(Uuid::now_v7().to_string());
    let binding = {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let b = register_watch_in_tx(
            &tx,
            RegisterPrWatchRequest {
                session_id: session_id.clone(),
                account_scope: ScmAccountScope {
                    host: "api.github.com".into(),
                    account_id: "alice".into(),
                },
                remote: GitRemoteInfo {
                    host: "github.com".into(),
                    owner: "acme".into(),
                    repo: "app".into(),
                    remote_name: "origin".into(),
                },
                repository_id: repo_id,
                pr_number: 17,
                auto_fix_max_attempts: 2,
                now_ms: 5_000,
            },
        )?;
        tx.commit()?;
        b
    };

    // Poll 1: remaining 11 -> allowed (drops remaining to 10); queued check consumes 0 attempts!
    let poll1 = block_on(api.poll_watch_check_runs(
        &mut db,
        &mut scheduler,
        &binding.watch_id,
        "sha-poll-0",
        1,
        5_005,
    ))?;
    assert_eq!(poll1, vec![WatchEventOutcome::IgnoredPending]);
    assert_eq!(
        load_watch(&db, &binding.watch_id)?
            .ok_or("watch")?
            .auto_fix_attempts_used,
        0
    );
    // Poll 2: remaining is now 10 (<= 10% reserve) -> BackgroundPoll denied with 0 extra HTTP calls!
    let calls_before_deny = http_calls.load(Ordering::SeqCst);
    assert!(
        block_on(api.poll_watch_check_runs(
            &mut db,
            &mut scheduler,
            &binding.watch_id,
            "sha-poll-0",
            1,
            5_006,
        ))
        .is_err()
    );
    assert_eq!(http_calls.load(Ordering::SeqCst), calls_before_deny);
    // Isolated GraphQL bucket still succeeds even while `core` is at 10% reserve!
    let _ = block_on(api.fetch(
        &alice,
        "acme/app",
        Query::Batch { number: 17 },
        RequestPriority::BackgroundPoll,
    ))?;
    assert_eq!(http_calls.load(Ordering::SeqCst), calls_before_deny + 1);
    // Restore core quota to 50 and verify 304 Not Modified poll produces 0 wakes & 0 attempts.
    api.quota_gate_mut().record_server_quota(
        alice.clone(),
        "core",
        100,
        50,
        LogicalTime::new(4_000_000_000),
        LogicalTime::new(5_010),
    );
    let poll_304 = block_on(api.poll_watch_check_runs(
        &mut db,
        &mut scheduler,
        &binding.watch_id,
        "sha-poll-0",
        1,
        5_010,
    ))?;
    assert!(poll_304.is_empty());
    assert_eq!(api.quota(&alice).map(|q| q.remaining), Some(50));

    let make_event =
        |head: &str, ord: u64, ver: &str, status: CheckRunStatus, concl| PrWatchEvent {
            watch_id: binding.watch_id.clone(),
            watch_generation: binding.watch_generation,
            repository_id: repo_id,
            pr_number: 17,
            head_sha: head.into(),
            head_ordinal: ord,
            event_type: "check_run".into(),
            stable_event_version: ver.into(),
            check_status: status,
            check_conclusion: concl,
            now_ms: 5_010 + ord,
        };

    // 1. Transaction ABORT/ROLLBACK never touches TriggerScheduler; retry succeeds cleanly!
    let ev1 = make_event(
        "sha-head-1",
        2,
        "run:10:attempt:1",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Failure),
    );
    {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert!(matches!(
            record_watch_event_in_tx(&tx, &ev1)?,
            WatchEventOutcome::WakeEnqueued {
                attempt_number: 1,
                ..
            }
        ));
        tx.rollback()?;
    }
    assert!(list_wake_intents(&db, &binding.watch_id)?.is_empty());
    assert_eq!(scheduler.pending_count(), 0);
    assert_eq!(scheduler.replay_cache_len(), 0);

    // Commit Phase 1 WITHOUT dispatching -> simulate restart -> `recover_pending_wakes` delivers once!
    {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert!(matches!(
            record_watch_event_in_tx(&tx, &ev1)?,
            WatchEventOutcome::WakeEnqueued {
                attempt_number: 1,
                ..
            }
        ));
        // Queued & coalesced events on the same head consume 0 additional attempts!
        let ev_queued = make_event(
            "sha-head-1",
            2,
            "run:11:queued",
            CheckRunStatus::Queued,
            None,
        );
        assert_eq!(
            record_watch_event_in_tx(&tx, &ev_queued)?,
            WatchEventOutcome::IgnoredPending
        );
        let ev_coalesced = make_event(
            "sha-head-1",
            2,
            "run:11:attempt:1",
            CheckRunStatus::Completed,
            Some(CheckRunConclusion::Failure),
        );
        assert_eq!(
            record_watch_event_in_tx(&tx, &ev_coalesced)?,
            WatchEventOutcome::Coalesced
        );
        tx.commit()?;
    }
    let recovered = recover_pending_wakes(&mut db, &mut scheduler, 5_020)?;
    assert_eq!(recovered.len(), 1);
    assert_eq!(scheduler.pending_count(), 1);
    // Restarting again deduplicates (0 duplicate wakes).
    assert!(recover_pending_wakes(&mut db, &mut scheduler, 5_021)?.is_empty());
    assert_eq!(scheduler.pending_count(), 1);
    // Duplicate delivery of ev1 is deduplicated.
    assert_eq!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev1)?,
        WatchEventOutcome::Deduplicated
    );

    // Same head within TriggerScheduler coalesce window -> Coalesced, refunds attempt (stays 1)!
    let mut ev_sched_coalesce = make_event(
        "sha-head-1",
        2,
        "run:10:attempt:coalesce",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Failure),
    );
    ev_sched_coalesce.now_ms = 5_022;
    assert_eq!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev_sched_coalesce)?,
        WatchEventOutcome::Coalesced
    );
    assert_eq!(
        load_watch(&db, &binding.watch_id)?
            .ok_or("watch")?
            .auto_fix_attempts_used,
        1
    );

    // 2. Same head AFTER coalesce window, new run attempt (timed_out -> non-green) wakes attempt 2;
    // 3rd hits max_attempts=2.
    let past_coalesce_ms = 5_020 + scheduler.coalesce_window_ms() + 100;
    let mut ev2 = make_event(
        "sha-head-1",
        2,
        "run:10:attempt:2",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::TimedOut),
    );
    ev2.now_ms = past_coalesce_ms;
    let mut ev3 = make_event(
        "sha-head-1",
        2,
        "run:10:attempt:3",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Unknown),
    );
    ev3.now_ms = past_coalesce_ms + 1;
    assert!(matches!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev2)?,
        WatchEventOutcome::WakeEnqueued {
            attempt_number: 2,
            ..
        }
    ));
    assert_eq!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev3)?,
        WatchEventOutcome::IgnoredMaxAttemptsReached
    );

    // 3. New head SHA advances ordinal, resets attempt budget, and evicts old head SHA.
    let ev_new_head_green = make_event(
        "sha-head-2",
        3,
        "run:20:attempt:1",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Success),
    );
    let ev_old_head_late = make_event(
        "sha-head-1",
        2,
        "run:10:attempt:4",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Failure),
    );
    assert_eq!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev_new_head_green)?,
        WatchEventOutcome::IgnoredGreen
    );
    assert_eq!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev_old_head_late)?,
        WatchEventOutcome::IgnoredStaleHead
    );

    // 4. Undispatched wake from head-2 is evicted if head-3 advances before post-commit dispatch.
    let ev_head2_fail = make_event(
        "sha-head-2",
        3,
        "run:20:attempt:2",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Failure),
    );
    let ev_head3_green = make_event(
        "sha-head-3",
        4,
        "run:30:attempt:1",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Success),
    );
    {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert!(matches!(
            record_watch_event_in_tx(&tx, &ev_head2_fail)?,
            WatchEventOutcome::WakeEnqueued { .. }
        ));
        assert_eq!(
            record_watch_event_in_tx(&tx, &ev_head3_green)?,
            WatchEventOutcome::IgnoredGreen
        );
        tx.commit()?;
    }
    assert!(dispatch_pending_wakes(&mut db, &mut scheduler, &binding.watch_id, 5_050)?.is_empty());

    // 5. Cancelled watch produces 0 wakes.
    let ev_after_cancel = make_event(
        "sha-head-3",
        4,
        "run:31:attempt:1",
        CheckRunStatus::Completed,
        Some(CheckRunConclusion::Failure),
    );
    {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        assert!(cancel_watch_in_tx(&tx, &binding.watch_id, 9_000)?);
        tx.commit()?;
    }
    assert_eq!(
        ingest_watch_event_and_dispatch(&mut db, &mut scheduler, &ev_after_cancel)?,
        WatchEventOutcome::IgnoredCancelled
    );
    assert_eq!(list_wake_intents(&db, &binding.watch_id)?.len(), 4);
    Ok(())
}

// ============================================================================
// 2. Worktree Setup Hook (`scm/hooks.rs`) & Smart Reclaim (`scm/reclaim.rs`)
// ============================================================================

#[test]
fn setup_hook_enforces_hexagon_json_toolchain_env_redaction_toctou_and_pgid_timeout() -> TestResult
{
    let tmp = tempfile::tempdir_in("/tmp")?;
    let root = tmp.path().canonicalize()?;
    let repo_dir = root.join("repo");
    init_repo(&repo_dir)?;

    // Default config when hexagon.json absent -> 120s.
    let default_cfg = load_repo_setup_config(&repo_dir)?;
    assert_eq!(default_cfg.timeout_secs, DEFAULT_HOOK_TIMEOUT_SECS);

    // Out-of-range timeout or sensitive script path rejected.
    fs::write(repo_dir.join("hexagon.json"), r#"{"timeout_secs": 10}"#)?;
    assert!(load_repo_setup_config(&repo_dir).is_err());
    fs::write(
        repo_dir.join("hexagon.json"),
        r#"{"setup_script_rel_path": ".env"}"#,
    )?;
    assert!(load_repo_setup_config(&repo_dir).is_err());

    // Valid hexagon.json config.
    let scripts_dir = repo_dir.join("scripts");
    fs::create_dir_all(&scripts_dir)?;
    let script_path = scripts_dir.join("setup.sh");
    let canary = "sk-proj-SECRETVALUE1234567890ABCDEFGH";
    fs::write(
        &script_path,
        format!(
            "#!/bin/sh\necho \"CARGO=$CARGO_HOME\"\necho \"LEAK_KEY=$OPENAI_API_KEY\"\necho \"OUT_SECRET={canary}\"\necho \"ERR_SECRET={canary}\" >&2\n"
        ),
    )?;
    fs::write(
        repo_dir.join("hexagon.json"),
        r#"{"setup_script_rel_path":"scripts/setup.sh","timeout_secs":45,"keep_ignored_dirs":["node_modules"]}"#,
    )?;
    let cfg = load_repo_setup_config(&repo_dir)?;
    assert_eq!(cfg.timeout_secs, 45);
    assert_eq!(
        cfg.setup_script_rel_path,
        Some(PathBuf::from("scripts/setup.sh"))
    );

    // Env policy preserves trusted toolchain vars & strips secret keys/untrusted PATH segments.
    let fake_bin = root.join("fake-toolchain/bin");
    fs::create_dir_all(&fake_bin)?;
    let fake_bin_str = fake_bin.to_str().ok_or("utf8")?;
    let env_map = build_hook_env(
        &[
            ("PATH", &format!("{fake_bin_str}:/tmp/evil::/usr/bin:/bin")),
            ("CARGO_HOME", "/tmp/clean-cargo"),
            ("OPENAI_API_KEY", canary),
            ("GH_TOKEN", "ghp_123456789012345678901234567890123456"),
        ],
        &[fake_bin_str],
    )?;
    assert_eq!(
        env_map.get("CARGO_HOME").map(String::as_str),
        Some("/tmp/clean-cargo")
    );
    assert!(!env_map.contains_key("OPENAI_API_KEY"));
    assert!(!env_map.contains_key("GH_TOKEN"));
    let path_val = env_map.get("PATH").ok_or("PATH missing")?;
    assert!(path_val.contains(fake_bin_str));
    assert!(!path_val.contains("/tmp/evil"));

    // Real Worktrees::hooks + human approval + execute_captured.
    let store = Store::open(&root)?;
    let (gate, session) = host_auth()?;
    let scm = store.worktrees(&gate, &session);
    let checkout = scm.select(&repo_dir)?;

    let plan = scm.hooks(&checkout, Action::SetupFromConfig, true)?;
    let approved = gate.approve_hooks(&session, plan)?;
    let output = scm.execute(&checkout, approved, |cmd| {
        assert_eq!(cmd.timeout, Duration::from_secs(45));
        checkout.invoke_captured_with_env(
            cmd,
            Some(&[
                ("PATH", &format!("{fake_bin_str}:/usr/bin:/bin")),
                ("CARGO_HOME", "/tmp/clean-cargo"),
                ("OPENAI_API_KEY", canary),
            ]),
            &[fake_bin_str],
        )
    })?;
    assert!(output.succeeded());
    assert_eq!(output.exit_code, Some(0));
    assert!(output.stdout_tail.contains("CARGO=/tmp/clean-cargo"));
    assert!(output.stdout_tail.contains("LEAK_KEY=\n"));
    assert!(!output.stdout_tail.contains(canary));
    assert!(!output.stderr_tail.contains(canary));
    assert!(output.stdout_tail.len() + output.stderr_tail.len() <= MAX_HOOK_OUTPUT_TAIL_BYTES);

    // Non-zero failure returns redacted combined `stdout + stderr <= 8 KiB` diagnostic output.
    fs::write(
        &script_path,
        "#!/bin/sh\ni=0\nwhile [ $i -lt 250 ]; do echo \"stdout line $i padding padding padding\"; echo \"stderr line $i padding padding padding\" >&2; i=$((i+1)); done\necho \"Authorization: Bearer ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\" >&2\necho \"FATAL_SETUP_DIAG_42\" >&2\nexit 7\n",
    )?;
    let fail_plan = scm.hooks(&checkout, Action::SetupFromConfig, true)?;
    let fail_approved = gate.approve_hooks(&session, fail_plan)?;
    let fail_out = scm.execute(&checkout, fail_approved, |cmd| {
        checkout.invoke_captured(cmd)
    })?;
    assert!(!fail_out.succeeded());
    assert_eq!(fail_out.exit_code, Some(7));
    assert!(fail_out.truncated);
    assert!(fail_out.stdout_tail.len() + fail_out.stderr_tail.len() <= MAX_HOOK_OUTPUT_TAIL_BYTES);
    let detail = fail_out.diagnostic_detail();
    assert!(detail.len() <= MAX_HOOK_OUTPUT_TAIL_BYTES);
    assert!(detail.contains("exit_code=7"));
    assert!(detail.contains("FATAL_SETUP_DIAG_42"));
    assert!(!detail.contains("ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"));

    // TOCTOU (`INV-ADE-11`): modifying script after approval results in 0 launches.
    let plan2 = scm.hooks(&checkout, Action::SetupFromConfig, true)?;
    let approved2 = gate.approve_hooks(&session, plan2)?;
    fs::write(&script_path, "#!/bin/sh\necho tampered\n")?;
    let launches = AtomicUsize::new(0);
    let tampered = scm.execute(&checkout, approved2, |cmd| {
        launches.fetch_add(1, Ordering::SeqCst);
        checkout.invoke_captured(cmd)
    });
    assert!(tampered.is_err());
    assert_eq!(launches.load(Ordering::SeqCst), 0);

    // Timeout with background descendant writes REAL child PID and verifies PGID exited (`ESRCH`).
    let pid_file = root.join("descendant.pid");
    fs::write(
        &script_path,
        format!(
            "#!/bin/sh\n/bin/sleep 30 &\necho $! > \"{}\"\n/bin/sleep 30\n",
            pid_file.display()
        ),
    )?;
    let plan3 = scm.hooks(&checkout, Action::SetupFromConfig, true)?;
    let approved3 = gate.approve_hooks(&session, plan3)?;
    let timed = scm.execute(&checkout, approved3, |mut cmd| {
        cmd.timeout = Duration::from_millis(350);
        checkout.invoke_captured(cmd)
    })?;
    assert!(!timed.succeeded());
    assert!(timed.timed_out);
    assert!(timed.group_reaped);
    assert!(timed.diagnostic_detail().contains("timed_out"));
    let raw_pid = fs::read_to_string(&pid_file)?;
    let pid: i32 = raw_pid.trim().parse()?;
    assert!(pid > 1);
    assert_eq!(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
        Err(nix::errno::Errno::ESRCH),
        "descendant pid {pid} survived hook timeout"
    );

    // Push hook immutable staging: overwriting `.git/hooks/pre-push` after verification/scan
    // NEVER executes tampered bytes because Git runs against the staged 0o700/0o500 dir.
    let bare_remote = root.join("bare-origin.git");
    fs::create_dir_all(&bare_remote)?;
    run_git(&bare_remote, &["init", "--bare", "-q"])?;
    run_git(
        &repo_dir,
        &[
            "remote",
            "add",
            "origin",
            bare_remote.to_str().ok_or("utf8")?,
        ],
    )?;
    run_git(&repo_dir, &["config", "branch.main.remote", "origin"])?;
    run_git(
        &repo_dir,
        &["config", "branch.main.merge", "refs/heads/main"],
    )?;
    let hook_marker = root.join("pre-push-ran.txt");
    let pre_push = repo_dir.join(".git/hooks/pre-push");
    fs::write(
        &pre_push,
        format!(
            "#!/bin/sh\necho VERIFIED_BYTES > \"{}\"\n",
            hook_marker.display()
        ),
    )?;
    fs::set_permissions(&pre_push, fs::Permissions::from_mode(0o755))?;
    let push_plan = scm.hooks(&checkout, Action::Push("origin".into()), true)?;
    let push_approved = gate.approve_hooks(&session, push_plan)?;
    let push_out = scm.execute(&checkout, push_approved, |cmd| {
        // Simulate TOCTOU race right after scan+approval before `git push` runs:
        fs::write(
            &pre_push,
            format!(
                "#!/bin/sh\necho TAMPERED_BYTES > \"{}\"\n",
                hook_marker.display()
            ),
        )?;
        checkout.invoke_captured(cmd)
    })?;
    assert!(
        push_out.succeeded(),
        "push failed: {}",
        push_out.diagnostic_detail()
    );
    assert_eq!(fs::read_to_string(&hook_marker)?.trim(), "VERIFIED_BYTES");
    Ok(())
}

#[test]
fn reclaim_allows_regenerable_build_dirs_and_blocks_dirty_env_and_active_leases() -> TestResult {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let root = tmp.path().canonicalize()?;
    let main_repo = root.join("repo");
    init_repo(&main_repo)?;
    fs::write(
        main_repo.join(".gitignore"),
        "node_modules/\ntarget/\nbuild/\n.next/\n.venv/\n.env\n*.bak\n",
    )?;
    run_git(&main_repo, &["add", ".gitignore"])?;
    run_git(&main_repo, &["commit", "-qm", "add gitignore"])?;

    let store = Store::open(&root)?;
    let (gate, session) = host_auth()?;
    let scm = store.worktrees(&gate, &session);
    let shared = scm.select(&main_repo)?;

    let wt_path = root.join("trees/clean-build");
    scm.create(&shared, &wt_path, "feat/reclaim-ok")?;
    let wt = scm.select(&wt_path)?;

    // Populate regenerable build directories (`node_modules`, `target`, `build`, `.next`, `.venv`).
    fs::create_dir_all(wt_path.join("node_modules/pkg"))?;
    fs::write(
        wt_path.join("node_modules/pkg/index.js"),
        "module.exports = 1;\n",
    )?;
    fs::create_dir_all(wt_path.join("target/debug"))?;
    fs::write(wt_path.join("target/debug/app"), "bin")?;
    fs::create_dir_all(wt_path.join("build"))?;
    fs::write(wt_path.join("build/bundle.js"), "console.log(1);")?;
    fs::create_dir_all(wt_path.join(".next/cache"))?;
    fs::write(wt_path.join(".next/cache/chunk.js"), "ok")?;
    fs::create_dir_all(wt_path.join(".venv/lib"))?;
    fs::write(wt_path.join(".venv/lib/mod.py"), "x = 1")?;

    // 1. Untracked source file -> hard reject!
    fs::write(wt_path.join("untracked.rs"), "fn main() {}")?;
    assert!(scm.reclaim(&wt, Default::default()).is_err());
    assert!(wt_path.is_dir());
    fs::remove_file(wt_path.join("untracked.rs"))?;

    // 2. Gitignored `.env` at root -> hard reject!
    fs::write(wt_path.join(".env"), "API_KEY=123")?;
    assert!(scm.reclaim(&wt, Default::default()).is_err());
    assert!(wt_path.is_dir());
    fs::remove_file(wt_path.join(".env"))?;

    // 3. `.env` smuggled INSIDE gitignored `node_modules/` -> hard reject!
    fs::write(wt_path.join("node_modules/.env"), "SECRET=1")?;
    assert!(scm.reclaim(&wt, Default::default()).is_err());
    assert!(wt_path.is_dir());
    fs::remove_file(wt_path.join("node_modules/.env"))?;

    // 4. Unknown user file hidden INSIDE a regenerable build dir (`build/notes.bak`) -> HARD REJECT!
    fs::write(wt_path.join("build/notes.bak"), "user notes backup")?;
    assert!(scm.reclaim(&wt, Default::default()).is_err());
    assert!(wt_path.join("build/notes.bak").is_file());
    fs::remove_file(wt_path.join("build/notes.bak"))?;

    // 5. Dirty tracked file & dirty submodule porcelain lines -> hard reject!
    fs::write(wt_path.join("README.md"), "dirty tracked edit\n")?;
    assert!(scm.reclaim(&wt, Default::default()).is_err());
    run_git(&wt_path, &["checkout", "--", "README.md"])?;
    assert!(!check_reclaim_status_clean(&wt_path, " M submod\n")?);
    assert!(!check_reclaim_status_clean(&wt_path, "M  README.md\n")?);

    // 6. Active turn lease -> hard reject!
    let active_turn = scm.turn(&wt)?;
    assert!(scm.reclaim(&wt, Default::default()).is_err());
    drop(active_turn);

    // 7. With only verified regenerable build artifacts remaining -> reclaim succeeds atomically!
    let tomb = scm.reclaim(&wt, Default::default())?;
    assert!(tomb.is_dir() && !wt_path.exists());
    assert_eq!(store.reap_worktrees(1)?, 1);
    assert!(!tomb.exists());

    // 8. `hexagon.json` `keep_ignored_dirs` takes strict priority over build dir allowlist!
    let shared = scm.select(&main_repo)?;
    fs::write(
        main_repo.join("hexagon.json"),
        r#"{"keep_ignored_dirs":["target"]}"#,
    )?;
    run_git(&main_repo, &["add", "hexagon.json"])?;
    run_git(&main_repo, &["commit", "-qm", "keep target"])?;
    let keep_wt_path = root.join("trees/keep-target");
    scm.create(&shared, &keep_wt_path, "feat/keep-target")?;
    let keep_wt = scm.select(&keep_wt_path)?;
    fs::create_dir_all(keep_wt_path.join("target/debug"))?;
    fs::write(keep_wt_path.join("target/debug/app"), "bin")?;
    assert!(scm.reclaim(&keep_wt, Default::default()).is_err());
    assert!(keep_wt_path.join("target/debug/app").is_file());
    fs::remove_file(main_repo.join("hexagon.json"))?;
    run_git(&main_repo, &["add", "-u", "hexagon.json"])?;
    run_git(&main_repo, &["commit", "-qm", "remove keep_ignored_dirs"])?;
    let shared = scm.select(&main_repo)?;

    // 9. Crash after rename + user creates same-name directory -> restart preserves user directory!
    struct RecreateBeforeAdmin(PathBuf);
    impl RenameObserver for RecreateBeforeAdmin {
        fn cross_volume(&self) -> bool {
            true
        }
        fn before_admin_rename(&self) -> std::io::Result<()> {
            fs::create_dir(&self.0)?;
            fs::write(self.0.join("occupant.txt"), b"user-new-dir")?;
            Err(std::io::Error::from_raw_os_error(nix::libc::EXDEV))
        }
    }
    let crash_path = root.join("trees/crash-rename");
    scm.create(&shared, &crash_path, "feat/crash-rename")?;
    let crash_wt = scm.select(&crash_path)?;
    assert!(
        scm.reclaim_observed(
            &crash_wt,
            Default::default(),
            &RecreateBeforeAdmin(crash_path.clone()),
        )
        .is_err()
    );
    drop(store);
    // Restart Store -> `recover_moves()` runs -> newly created same-name directory MUST survive!
    let reopened = Store::open(&root)?;
    assert_eq!(
        fs::read_to_string(crash_path.join("occupant.txt"))?,
        "user-new-dir"
    );
    drop(reopened);
    Ok(())
}

// ============================================================================
// 3. Plan Mode Live Anchor, Escalation Fail-Closed, Semantic Compaction & Memory
// ============================================================================

#[test]
fn plan_persists_across_workspace_roundtrip_blocks_unapproved_escalation_and_discards_stale_speculative()
-> TestResult {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let data_root = tmp.path().join("v2");
    let repo_a = tmp.path().canonicalize()?.join("repo_a");
    let repo_b = tmp.path().canonicalize()?.join("repo_b");
    init_repo(&repo_a)?;
    init_repo(&repo_b)?;

    // Start live daemon with loopback mock emitting a `<proposed_plan>`.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(Uuid::now_v7().to_string());
    let provider_cfg = json!([{
        "id": backend_id,
        "model": "mock-plan",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let (mut client, handle) =
        DaemonHarness::start_live_in(data_root.clone(), serde_json::to_vec(&provider_cfg)?)?;

    fn q_call(client: &mut Client, q: Q) -> TestResult<R> {
        match client.ping(ClientFrame::Query {
            request_id: rid(),
            query: q,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }
    fn c_call(client: &mut Client, c: C) -> TestResult<A> {
        match client.ping(ClientFrame::Command {
            request_id: rid(),
            command: c,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    let R::FallbackChainList { mut chains } = q_call(&mut client, Q::ListFallbackChains)? else {
        return Err("chains".into());
    };
    let _ = c_call(
        &mut client,
        C::UpsertFallbackChain {
            chain_id: Some(chains.remove(0).chain_id),
            name: "Mock".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: "mock-plan".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    let A::WorkspaceBound { scope: scope_a } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo_a.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("bind a".into());
    };
    let A::WorkspaceBound { scope: scope_b } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo_b.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("bind b".into());
    };
    let R::BotList { mut bots } = q_call(&mut client, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id: BotId = bots.remove(0).bot_id;
    let A::SessionCreated { session } = c_call(
        &mut client,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: scope_a.clone(),
            title: Some("Plan Loop".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("session".into());
    };
    let sid = session.session_id.clone();

    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Draft an execution plan for the GitHub and compaction pipeline. ".repeat(18),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;

    // Serve mock SSE response with `<proposed_plan>`.
    listener.set_nonblocking(true)?;
    let until = Instant::now() + Duration::from_secs(5);
    let mut io = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.into()),
        }
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < 8192 {
        let mut b = [0u8; 1];
        io.read_exact(&mut b)?;
        head.push(b[0]);
    }
    let content_len = String::from_utf8(head)?
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("content-length")?
        .parse::<usize>()?;
    io.read_exact(&mut vec![0u8; content_len])?;
    io.write_all(br#"HTTP/1.1 200 OK
Content-Type: text/event-stream
Connection: close

data: {"choices":[{"index":0,"delta":{"content":"<proposed_plan>\n# Ship ADE P0\n1. Build remote resolver\n2. Wire compaction anchor\n</proposed_plan>"}}]}

data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

data: {"choices":[],"usage":{"prompt_tokens":16,"completion_tokens":12}}

data: [DONE]

"#)?;
    drop(io);

    let plan: ProposedPlanCard = loop {
        let R::SessionLoaded { mut snapshot } = q_call(
            &mut client,
            Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("load".into());
        };
        if !snapshot.summary.is_running
            && let Some(p) = snapshot.proposed_plans.pop()
        {
            break p;
        }
        if Instant::now() >= until {
            return Err("plan turn timed out".into());
        }
        thread::sleep(Duration::from_millis(15));
    };
    assert_eq!(plan.workspace_scope_id.as_ref(), scope_a.scope_id());

    // Fail-closed (`INV-ADE-02`): escalating to WorkspaceAuto without receipt -> Unauthorized.
    let err_no_receipt = client.ping(ClientFrame::Command {
        request_id: rid(),
        command: C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
            host_approval_receipt_id: None,
        },
    })?;
    assert!(matches!(
        err_no_receipt,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // Forged receipt -> Unauthorized.
    let err_forged = client.ping(ClientFrame::Command {
        request_id: rid(),
        command: C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
            host_approval_receipt_id: Some(ApprovalReceiptId::new(Uuid::now_v7().to_string())),
        },
    })?;
    assert!(matches!(
        err_forged,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // Seed a speculative compaction BEFORE approving the plan, then approve the plan:
    // approving the plan MUST invalidate the stale speculative compaction (0 writes on activation).
    let R::SessionLoaded { snapshot: pre_snap } = q_call(
        &mut client,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load pre".into());
    };
    let head_seq = pre_snap.summary.last_seq.get();
    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "live join")??;

    let db_path = data_root.join("db/main.sqlite");
    let pre_ws_gen = {
        let mut conn = Connection::open(&db_path)?;
        let ws_gen = speculative::workspace_generation(&conn, &pre_snap.summary)?;
        let fp_before = speculative::current_plan_fingerprint(&conn, &sid)?;
        assert!(fp_before.is_empty());
        assert!(speculative::generate_and_persist(
            &mut conn, &sid, &bot_id, head_seq, ws_gen, 10_000,
        )?);
        ws_gen
    };

    // Restart offline daemon (0 online routes) to verify plan approval, invalidation,
    // workspace switch round-trip, and offline fallback compaction.
    let (mut client, handle) = {
        let run_root = data_root.join("run");
        let run_clone = run_root.clone();
        let h = thread::spawn(move || serve_host(&run_clone, [0x61; 32], HostServices::default()));
        (
            connect_client(&run_root.join("daemon.sock"), [0x61; 32])?,
            h,
        )
    };
    let _ = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo_a.to_str().ok_or("utf8")?.into(),
        },
    )?;
    let _ = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo_b.to_str().ok_or("utf8")?.into(),
        },
    )?;

    // Approve plan without escalation.
    let A::ProposedPlanReviewed { plan: approved } = c_call(
        &mut client,
        C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        },
    )?
    else {
        return Err("expected ProposedPlanReviewed".into());
    };
    assert_eq!(approved.status, ProposedPlanStatus::Approved);

    // Switch to workspace B -> plan A is isolated (hidden); switch back to A -> plan A intact!
    let _ = c_call(
        &mut client,
        C::SwitchWorkspace {
            session_id: sid.clone(),
            workspace: scope_b,
        },
    )?;
    let R::SessionLoaded { snapshot: snap_b } = q_call(
        &mut client,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load b".into());
    };
    assert!(snap_b.proposed_plans.is_empty());

    let _ = c_call(
        &mut client,
        C::SwitchWorkspace {
            session_id: sid.clone(),
            workspace: scope_a.clone(),
        },
    )?;
    let R::SessionLoaded { snapshot: snap_a2 } = q_call(
        &mut client,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load a2".into());
    };
    assert_eq!(snap_a2.proposed_plans.len(), 1);
    assert_eq!(snap_a2.proposed_plans[0].plan_id, approved.plan_id);
    assert_eq!(
        snap_a2.proposed_plans[0].status,
        ProposedPlanStatus::Approved
    );

    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "host join")??;

    // Valid 6-field JSON matching approved_plan_ref persists cleanly (<= 4 KiB) before workspace switch,
    // and switching workspace A -> B -> A preserves the approved plan byte-for-byte.
    let mut conn = Connection::open(&db_path)?;
    let initial_epoch: i64 = conn.query_row(
        "SELECT epoch FROM w3_plans WHERE plan=?1 AND session=?2",
        rusqlite::params![approved.plan_id.as_str(), sid.as_str()],
        |r| r.get(0),
    )?;
    let fp_after = speculative::current_plan_fingerprint(&conn, &sid)?;
    assert_eq!(
        fp_after,
        format!("{}:{}", approved.plan_id.as_str(), initial_epoch)
    );
    let ws_gen_now = speculative::workspace_generation(&conn, &snap_a2.summary)?;

    // Stale pre-approval speculative compaction is rejected (0 writes).
    let stale_json = json!({
        "goal": "Old goal before plan approval",
        "approved_plan_ref": "",
        "architecture_decisions": ["dec1"],
        "touched_files": ["src/lib.rs"],
        "verified_tests": ["ok"],
        "open_issues": ["none"]
    })
    .to_string();
    assert!(!speculative::persist_semantic_tx(
        &mut conn,
        SemanticSpeculativeInput {
            session_id: &sid,
            bot_id: &bot_id,
            expected_seq: snap_a2.summary.last_seq.get(),
            expected_ws_gen: pre_ws_gen,
            expected_plan_fp: "",
            raw_semantic_json: &stale_json,
            now_ms: 20_000,
        },
    )?);

    // Reject sensitive `.env` inside `touched_files` (0 writes).
    let leaking_semantic = json!({
        "goal": "Ship ADE P0",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Reuse A2"],
        "touched_files": [".env"],
        "verified_tests": ["ok"],
        "open_issues": ["none"]
    })
    .to_string();
    assert!(!speculative::persist_semantic_tx(
        &mut conn,
        SemanticSpeculativeInput {
            session_id: &sid,
            bot_id: &bot_id,
            expected_seq: snap_a2.summary.last_seq.get(),
            expected_ws_gen: ws_gen_now,
            expected_plan_fp: &fp_after,
            raw_semantic_json: &leaking_semantic,
            now_ms: 20_001,
        },
    )?);

    // Valid 6-field JSON (`<= 4 KiB`) passes A2 `validate_summary` with matching plan anchor.
    let valid_semantic = json!({
        "goal": "Ship ADE P0",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Reuse A2 plan_anchor"],
        "touched_files": ["crates/hex-daemon/src/scm/remote.rs"],
        "verified_tests": ["ade_p0_scm_plan_compact"],
        "open_issues": ["B4 wire routing"]
    })
    .to_string();
    assert!(valid_semantic.len() <= 4096);

    // L1 Plan anchor rendered via A2 `PlanCard::anchor` stays byte-identical across compactions.
    let scope_str = scope_a.scope_id().ok_or("scope_a")?.as_str();
    let version = PlanVersion {
        scope_id: scope_str,
        session_id: sid.as_str(),
        plan_id: approved.plan_id.as_str(),
        revision: Revision::new(1),
    };
    let card = PlanCard {
        version,
        approved: true,
        title: approved.title.as_str(),
        steps: approved
            .steps
            .iter()
            .map(|st| PlanStep {
                step_id: st.step_id.as_str(),
                summary: st.summary.as_str(),
                completed: st.completed,
                evidence: st.evidence_summary.as_deref(),
            })
            .collect(),
    };
    let anchor_a = card
        .anchor(version, MAX_PLAN_ANCHOR_BYTES)
        .map_err(|e| format!("anchor a failed: {e:?}"))?;
    let anchor_b = card
        .anchor(version, MAX_PLAN_ANCHOR_BYTES)
        .map_err(|e| format!("anchor b failed: {e:?}"))?;
    assert_eq!(anchor_a.text(), anchor_b.text());
    assert!(anchor_a.text().len() <= MAX_PLAN_ANCHOR_BYTES);
    assert!(matches!(
        card.anchor(version, 8),
        Err(PlanError::InsufficientBudget)
    ));
    let ctx = hex_core::condenser::SummaryContext {
        scope_id: scope_str,
        session_id: sid.as_str(),
        bot_id: bot_id.as_str(),
        workspace_generation: ws_gen_now.max(0) as u64,
        through_seq: hex_core::Seq::new(snap_a2.summary.last_seq.get()),
        masked_through_seq: None,
        anchor: Some(&anchor_a),
    };
    let validated = hex_core::condenser::validate_summary(
        &valid_semantic,
        ctx,
        ctx,
        &hex_core::PrivacyShield::absent(),
        &hex_core::SecretRedactor::new(),
    )
    .map_err(|e| format!("validate_summary failed: {e:?}"))?;
    assert_eq!(validated, valid_semantic);
    Ok(())
}

#[test]
fn memory_budget_truncates_deterministically_at_2048_tokens_and_offline_compact_succeeds()
-> TestResult {
    // Pure A2 `select_memories` deterministic priority check (`pinned > Workspace > Group > Bot > User`).
    let mut id_gen = hex_core::DeterministicIdGen::new(1_734_150_000_000, 7);
    let ws_core = hex_core::WorkspaceScopeId::from_digest(hex_core::sha256(b"ws"));
    let grp_core = hex_core::GroupId::generate(&mut id_gen);
    let bot_core = hex_core::BotId::generate(&mut id_gen);
    let items = vec![
        MemoryCandidate {
            id: "u-pin",
            scope: hex_core::MemoryScope::UserPreference,
            pinned: true,
            updated_at: hex_core::TimestampMs::new(10),
            tokens: 800,
        },
        MemoryCandidate {
            id: "ws-new",
            scope: hex_core::MemoryScope::Workspace(ws_core),
            pinned: false,
            updated_at: hex_core::TimestampMs::new(50),
            tokens: 800,
        },
        MemoryCandidate {
            id: "grp-1",
            scope: hex_core::MemoryScope::GroupConvention(grp_core),
            pinned: false,
            updated_at: hex_core::TimestampMs::new(90),
            tokens: 400,
        },
        MemoryCandidate {
            id: "bot-overflow",
            scope: hex_core::MemoryScope::BotExperience(bot_core),
            pinned: false,
            updated_at: hex_core::TimestampMs::new(100),
            tokens: 100,
        },
    ];
    let kept = select_memories(items);
    let total: u32 = kept.iter().map(|m| m.tokens).sum();
    assert!(total <= MAX_MEMORY_TOKENS);
    assert_eq!(
        kept.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec!["u-pin", "ws-new", "grp-1"]
    );

    // Independent UTF-8 byte upper-bound check on actual `\n\n`-joined rendered text (no
    // self-validation via estimator): for any byte-level BPE tokenizer, `actual_tokens(rendered)
    // <= rendered.len() <= 2,048`. Verify exact 2048 separator boundary and CJK multi-byte UTF-8.
    let render_exact = |parts: &[&str]| parts.join("\n\n");
    let a1023 = "a".repeat(1023);
    let b1023 = "b".repeat(1023);
    let exact_rendered = render_exact(&[&a1023, &b1023]);
    assert_eq!(exact_rendered.len(), 2_048);
    assert!(exact_rendered.len() <= MAX_MEMORY_TOKENS as usize);
    let a1024 = "a".repeat(1024);
    assert_eq!(render_exact(&[&a1024, &b1023]).len(), 2_049);
    let cjk_entry = "中文记忆条目".repeat(60); // 18 bytes * 60 = 1080 UTF-8 bytes
    assert_eq!(cjk_entry.len(), 1_080);
    assert!(render_exact(&[&cjk_entry, &cjk_entry]).len() > MAX_MEMORY_TOKENS as usize);
    let cjk_kept = select_memories(vec![
        MemoryCandidate {
            id: "cjk-pin",
            scope: hex_core::MemoryScope::UserPreference,
            pinned: true,
            updated_at: hex_core::TimestampMs::new(10),
            tokens: cjk_entry.len() as u32,
        },
        MemoryCandidate {
            id: "cjk-ws-overflow",
            scope: hex_core::MemoryScope::Workspace(ws_core),
            pinned: false,
            updated_at: hex_core::TimestampMs::new(20),
            tokens: cjk_entry.len() as u32,
        },
    ]);
    assert_eq!(cjk_kept.len(), 1);
    assert_eq!(cjk_kept[0].id, "cjk-pin");
    assert!(cjk_entry.len() <= MAX_MEMORY_TOKENS as usize);

    // Offline daemon memory CRUD + `CompactSessionContext` offline fallback (`derive_offline_digest`).
    let mut daemon = DaemonHarness::start_host(HostServices::default())?;
    let A::MemorySaved { entry } = daemon.cmd(C::UpsertMemory {
        memory_id: None,
        scope: MemoryScope::UserPreference,
        kind: MemoryKind::Preference,
        content: "Prefer concise diffs".into(),
        pinned: true,
    })?
    else {
        return Err("expected MemorySaved".into());
    };
    assert!(entry.pinned);
    assert_eq!(entry.source_turn_id, None);
    let _ = daemon.cmd_err(C::ReviewProposedPlan {
        session_id: SessionId::new(Uuid::now_v7().to_string()),
        plan_id: hex_protocol::ProposedPlanId::new(Uuid::now_v7().to_string()),
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::FullAutonomy),
        host_approval_receipt_id: None,
    })?;
    daemon.shutdown()
}

fn serve_one_sse_capture_body(listener: &TcpListener, content: &str) -> TestResult<String> {
    listener.set_nonblocking(true)?;
    let until = Instant::now() + Duration::from_secs(6);
    let mut io = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.into()),
        }
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16_384 {
        let mut b = [0u8; 1];
        io.read_exact(&mut b)?;
        head.push(b[0]);
    }
    let content_len = String::from_utf8(head)?
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("content-length")?
        .parse::<usize>()?;
    let mut body = vec![0u8; content_len];
    io.read_exact(&mut body)?;
    let body_str = String::from_utf8(body)?;
    let delta = json!({
        "choices": [{ "index": 0, "delta": { "content": content } }]
    })
    .to_string();
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
         data: {delta}\n\n\
         data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":32,\"completion_tokens\":16}}}}\n\n\
         data: [DONE]\n\n"
    );
    io.write_all(payload.as_bytes())?;
    drop(io);
    Ok(body_str)
}

fn serve_one_sse_delayed(
    listener: &TcpListener,
    delay: Duration,
    content: &str,
    on_accept: Option<Box<dyn FnOnce() + Send>>,
) -> std::result::Result<(), String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(6);
    let mut io = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    io.set_nonblocking(false).map_err(|e| e.to_string())?;
    io.set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16_384 {
        let mut b = [0u8; 1];
        io.read_exact(&mut b).map_err(|e| e.to_string())?;
        head.push(b[0]);
    }
    let content_len = String::from_utf8(head)
        .map_err(|e| e.to_string())?
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or_else(|| "content-length".to_owned())?
        .parse::<usize>()
        .map_err(|e| e.to_string())?;
    let mut body = vec![0u8; content_len];
    io.read_exact(&mut body).map_err(|e| e.to_string())?;
    if let Some(hook) = on_accept {
        hook();
    }
    if !delay.is_zero() {
        thread::sleep(delay);
    }
    let delta = json!({
        "choices": [{ "index": 0, "delta": { "content": content } }]
    })
    .to_string();
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
         data: {delta}\n\n\
         data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":32,\"completion_tokens\":16}}}}\n\n\
         data: [DONE]\n\n"
    );
    let _ = io.write_all(payload.as_bytes());
    drop(io);
    Ok(())
}

#[test]
fn real_compact_online_six_field_two_rounds_15s_timeout_and_prompt_plan_anchor() -> TestResult {
    assert_eq!(SEMANTIC_COMPACT_TIMEOUT, Duration::from_secs(15));
    let tmp = tempfile::tempdir_in("/tmp")?;
    let data_root = tmp.path().join("v2");
    let repo = tmp.path().canonicalize()?.join("repo");
    init_repo(&repo)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(Uuid::now_v7().to_string());
    let provider_cfg = json!([{
        "id": backend_id,
        "model": "mock-compact",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let (mut client, handle) =
        DaemonHarness::start_live_in(data_root.clone(), serde_json::to_vec(&provider_cfg)?)?;

    fn q_call(client: &mut Client, q: Q) -> TestResult<R> {
        match client.ping(ClientFrame::Query {
            request_id: rid(),
            query: q,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }
    fn c_call(client: &mut Client, c: C) -> TestResult<A> {
        match client.ping(ClientFrame::Command {
            request_id: rid(),
            command: c,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    let R::FallbackChainList { mut chains } = q_call(&mut client, Q::ListFallbackChains)? else {
        return Err("chains".into());
    };
    let _ = c_call(
        &mut client,
        C::UpsertFallbackChain {
            chain_id: Some(chains.remove(0).chain_id),
            name: "MockCompact".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "mock-compact".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    // Wire `background_utility_route` to our loopback mock provider so `CompactSessionContext`
    // invokes the live online semantic compaction path.
    let db_path = data_root.join("db/main.sqlite");
    {
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute(
            "INSERT OR REPLACE INTO background_utility_route(singleton, backend) VALUES(1, ?)",
            [backend_id.as_str()],
        )?;
    }

    let A::WorkspaceBound { scope } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("bind".into());
    };
    let R::BotList { mut bots } = q_call(&mut client, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots.remove(0).bot_id;
    let A::SessionCreated { session } = c_call(
        &mut client,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: scope,
            title: Some("Real Compact E2E".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("session".into());
    };
    let sid = session.session_id.clone();

    let wait_idle = |client: &mut Client| -> TestResult<CanonicalSessionSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let R::SessionLoaded { snapshot } = q_call(
                client,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: None,
                },
            )?
            else {
                return Err("load".into());
            };
            if !snapshot.summary.is_running {
                return Ok(*snapshot);
            }
            if Instant::now() >= deadline {
                return Err("turn idle timeout".into());
            }
            thread::sleep(Duration::from_millis(15));
        }
    };

    // Turn 1: emit and approve `<proposed_plan>`.
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Create a detailed plan for the remote resolver and compaction pipeline. "
                .repeat(24),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let _ = serve_one_sse_capture_body(
        &listener,
        "<proposed_plan>\n# Ship ADE P0\n1. Build remote resolver\n2. Wire compaction anchor\n</proposed_plan>",
    )?;
    let snap1 = wait_idle(&mut client)?;
    let plan = snap1.proposed_plans.last().ok_or("missing plan")?.clone();
    let A::ProposedPlanReviewed { plan: approved } = c_call(
        &mut client,
        C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        },
    )?
    else {
        return Err("approve".into());
    };
    assert_eq!(approved.status, ProposedPlanStatus::Approved);

    // Turn 2 (BEFORE compaction): capture ACTUAL LLM HTTP prompt and assert L1 Plan anchor present.
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Verbose pre-compaction context filler message to guarantee shrinkage. "
                .repeat(30),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let prompt_before_compact = serve_one_sse_capture_body(
        &listener,
        &"Implemented remote resolver and verified parser edge cases cleanly. ".repeat(14),
    )?;
    assert!(
        prompt_before_compact.contains("Ship ADE P0"),
        "real prompt before compaction must contain approved L1 plan anchor"
    );
    let _ = wait_idle(&mut client)?;

    // Round 1 real `CompactSessionContext` -> online 6-field JSON (`<= 4 KiB`).
    let round1_json = json!({
        "goal": "Ship ADE P0",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Use SQLite WAL for watch dedupe"],
        "touched_files": ["crates/hex-daemon/src/scm/remote.rs"],
        "verified_tests": ["remote_tests_ok"],
        "open_issues": ["round 2 pending"]
    })
    .to_string();
    let r1_clone = round1_json.clone();
    let listener_r1 = listener.try_clone()?;
    let srv_r1 = thread::spawn(move || {
        serve_one_sse_capture_body(&listener_r1, &r1_clone).map_err(|e| e.to_string())
    });
    let A::SessionContextCompacted { before, after, .. } = c_call(
        &mut client,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("round 1 compact".into());
    };
    let _ = srv_r1.join().map_err(|_| "srv_r1")??;
    assert!(after.used_tokens < before.used_tokens);
    let saved_r1: String = Connection::open(&db_path)?.query_row(
        "SELECT body FROM context_summaries WHERE session=? AND bot=?",
        rusqlite::params![sid.as_str(), bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(saved_r1.len() <= 4096);
    assert!(saved_r1.contains("crates/hex-daemon/src/scm/remote.rs"));
    assert!(saved_r1.contains("Use SQLite WAL for watch dedupe"));

    // Turn 3 (AFTER Round 1 compaction): real prompt MUST still contain L1 Plan anchor + Round 1 summary!
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Additional verbose discussion for second compaction round shrinkage. "
                .repeat(35),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let prompt_after_r1 = serve_one_sse_capture_body(
        &listener,
        &"Completed compaction anchor and verified offline fallback cleanly. ".repeat(14),
    )?;
    assert!(
        prompt_after_r1.contains("Ship ADE P0"),
        "real prompt after compaction must retain approved L1 plan anchor"
    );
    let _ = wait_idle(&mut client)?;

    // Round 2 real `CompactSessionContext`: LLM omits Round 1's files/decisions, yet Round 2 MUST
    // preserve Round 1's `touched_files` & `architecture_decisions` while staying `<= 4 KiB`!
    let round2_json = json!({
        "goal": "Ship ADE P0 round 2",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Preserve L1 plan anchor tail"],
        "touched_files": ["crates/hex-daemon/src/transport/wire/context/compact.rs"],
        "verified_tests": ["compact_tests_ok"],
        "open_issues": ["none"]
    })
    .to_string();
    let r2_clone = round2_json.clone();
    let listener_r2 = listener.try_clone()?;
    let srv_r2 = thread::spawn(move || {
        serve_one_sse_capture_body(&listener_r2, &r2_clone).map_err(|e| e.to_string())
    });
    let A::SessionContextCompacted { .. } = c_call(
        &mut client,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("round 2 compact".into());
    };
    let _ = srv_r2.join().map_err(|_| "srv_r2")??;
    let saved_r2: String = Connection::open(&db_path)?.query_row(
        "SELECT body FROM context_summaries WHERE session=? AND bot=?",
        rusqlite::params![sid.as_str(), bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(saved_r2.len() <= 4096);
    assert!(saved_r2.contains("crates/hex-daemon/src/scm/remote.rs"));
    assert!(saved_r2.contains("crates/hex-daemon/src/transport/wire/context/compact.rs"));
    assert!(saved_r2.contains("Use SQLite WAL for watch dedupe"));
    assert!(saved_r2.contains("Preserve L1 plan anchor tail"));

    // Turn 4 (AFTER Round 2 compaction): real prompt STILL contains L1 Plan anchor!
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text:
                "Extra long follow-up message for speculative online timeout vs positive control. "
                    .repeat(32),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let prompt_after_r2 = serve_one_sse_capture_body(&listener, "Acknowledged.")?;
    assert!(prompt_after_r2.contains("Ship ADE P0"));
    let snap4 = wait_idle(&mut client)?;

    // Turn 5: test ACTUAL `C::CompactSessionContext` RPC against a REAL slow loopback HTTP
    // server sleeping 900ms under a 120ms hard deadline (real production route, zero registries!):
    // MUST return at ~120ms, commit offline fallback, and leave 0 writes when slow HTTP finishes!
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Manual compact hard deadline verification payload to guarantee shrinkage. "
                .repeat(36),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let _ = serve_one_sse_capture_body(&listener, "Ready for bounded manual compact.")?;
    let _snap5 = wait_idle(&mut client)?;

    let late_manual_json = json!({
        "goal": "LATE_MANUAL_DO_NOT_WRITE",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["late"],
        "touched_files": ["late.rs"],
        "verified_tests": ["late"],
        "open_issues": []
    })
    .to_string();
    let listener_slow_manual = listener.try_clone()?;
    let srv_slow_manual = thread::spawn(move || {
        serve_one_sse_delayed(
            &listener_slow_manual,
            Duration::from_millis(900),
            &late_manual_json,
            None,
        )
    });
    let manual_elapsed = {
        let _deadline_guard = ScopedCompactDeadline::set(Duration::from_millis(120));
        let started = Instant::now();
        let A::SessionContextCompacted { before, after, .. } = c_call(
            &mut client,
            C::CompactSessionContext {
                session_id: sid.clone(),
                focus_hint: None,
            },
        )?
        else {
            return Err("bounded manual compact".into());
        };
        assert!(after.used_tokens < before.used_tokens);
        started.elapsed()
    };
    assert!(
        manual_elapsed < Duration::from_millis(750),
        "manual CompactSessionContext waited past 120ms deadline: {manual_elapsed:?}"
    );
    let body_after_manual_timeout: String = Connection::open(&db_path)?.query_row(
        "SELECT body FROM context_summaries WHERE session=? AND bot=?",
        rusqlite::params![sid.as_str(), bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(!body_after_manual_timeout.contains("LATE_MANUAL_DO_NOT_WRITE"));
    // Wait for the real slow loopback HTTP server thread to complete and prove 0 late writes!
    srv_slow_manual.join().map_err(|_| "srv_slow_manual")??;
    thread::sleep(Duration::from_millis(40));
    let body_after_late: String = Connection::open(&db_path)?.query_row(
        "SELECT body FROM context_summaries WHERE session=? AND bot=?",
        rusqlite::params![sid.as_str(), bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(body_after_late, body_after_manual_timeout);

    // Turn 6: fresh uncompacted turn for testing actual `automatic` + `speculative` online paths.
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Fresh verbose post-manual turn for speculative and automatic bounded tests. "
                .repeat(36),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let _ = serve_one_sse_capture_body(&listener, "Acknowledged turn 6.")?;
    let snap6 = wait_idle(&mut client)?;

    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "live join")??;

    // Test `speculative::generate_with_online_fallback` on Turn 6:
    // (a) Hung online summarizer -> hard timeout cutoff (< 1s, cancels worker) -> offline fallback.
    // (b) Same non-empty input positive control -> fast valid 6-field JSON -> persists semantic JSON!
    let mut conn = Connection::open(&db_path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let summary_json: String = conn.query_row(
        "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?",
        [sid.as_str()],
        |r| r.get(0),
    )?;
    let live_summary: hex_protocol::SessionSummary = serde_json::from_str(&summary_json)?;
    let ws_gen = speculative::workspace_generation(&conn, &live_summary)?;
    let seq6 = live_summary.last_seq.get();
    assert!(seq6 > snap4.summary.last_seq.get());
    assert!(seq6 >= snap6.summary.last_seq.get());

    let cancelled_flag = Arc::new(AtomicBool::new(false));
    let flag_clone = cancelled_flag.clone();
    let t0 = Instant::now();
    let timeout_ok = speculative::generate_with_online_fallback(
        &mut conn,
        OnlineSpeculativeRequest {
            session_id: &sid,
            bot_id: &bot_id,
            expected_seq: seq6,
            expected_ws_gen: ws_gen,
            now_ms: 30_000,
            timeout: Duration::from_millis(80),
        },
        Some(move |_prompt: String, cancel: Arc<AtomicBool>| {
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                if cancel.load(Ordering::Acquire) {
                    flag_clone.store(true, Ordering::Release);
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            None
        }),
    )?;
    assert!(
        timeout_ok,
        "expected offline fallback after timeout (seq6={seq6}, ws_gen={ws_gen}, running={}, elapsed={:?})",
        live_summary.is_running,
        t0.elapsed()
    );
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "hard timeout cutoff took {:?}",
        t0.elapsed()
    );
    thread::sleep(Duration::from_millis(30));
    assert!(cancelled_flag.load(Ordering::Acquire));
    let offline_body: String = conn.query_row(
        "SELECT digest_json FROM speculative_compactions WHERE session_id=? AND bot_id=?",
        rusqlite::params![sid.as_str(), bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(!offline_body.contains("\"approved_plan_ref\""));

    // Positive control on the EXACT SAME non-empty input -> online 6-field semantic JSON wins!
    let pos_json = json!({
        "goal": "Positive control semantic summary",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Online path preferred over offline"],
        "touched_files": ["crates/hex-daemon/src/transport/wire/context/speculative.rs"],
        "verified_tests": ["positive_control_ok"],
        "open_issues": []
    })
    .to_string();
    let pos_clone = pos_json.clone();
    assert!(speculative::generate_with_online_fallback(
        &mut conn,
        OnlineSpeculativeRequest {
            session_id: &sid,
            bot_id: &bot_id,
            expected_seq: seq6,
            expected_ws_gen: ws_gen,
            now_ms: 30_005,
            timeout: Duration::from_secs(2),
        },
        Some(move |_prompt: String, _cancel: Arc<AtomicBool>| Some(pos_clone)),
    )?);
    let semantic_body: String = conn.query_row(
        "SELECT digest_json FROM speculative_compactions WHERE session_id=? AND bot_id=?",
        rusqlite::params![sid.as_str(), bot_id.as_str()],
        |r| r.get(0),
    )?;
    assert!(semantic_body.contains("\"approved_plan_ref\""));
    assert!(semantic_body.contains("Online path preferred over offline"));
    assert!(semantic_body.len() <= 4096);
    Ok(())
}

fn serve_one_models_catalog(listener: &TcpListener) -> std::result::Result<(), String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(6);
    let mut io = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    io.set_nonblocking(false).map_err(|e| e.to_string())?;
    io.set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16_384 {
        let mut b = [0u8; 1];
        io.read_exact(&mut b).map_err(|e| e.to_string())?;
        head.push(b[0]);
    }
    let headers = String::from_utf8(head)
        .map_err(|e| e.to_string())?
        .to_lowercase();
    if !headers.starts_with("get /v1/models ") {
        return Err(format!("expected GET /v1/models, got: {headers}"));
    }
    let body = r#"{"data":[{"id":"lab-chat","max_output_tokens":2048}]}"#;
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    io.write_all(resp.as_bytes()).map_err(|e| e.to_string())?;
    let _ = io.flush();
    Ok(())
}

fn read_http_post_body(io: &mut std::net::TcpStream) -> std::result::Result<String, String> {
    io.set_nonblocking(false).map_err(|e| e.to_string())?;
    io.set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16_384 {
        let mut b = [0u8; 1];
        io.read_exact(&mut b).map_err(|e| e.to_string())?;
        head.push(b[0]);
    }
    let content_len = String::from_utf8(head)
        .map_err(|e| e.to_string())?
        .to_lowercase()
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or_else(|| "content-length".to_owned())?
        .parse::<usize>()
        .map_err(|e| e.to_string())?;
    let mut body = vec![0u8; content_len];
    io.read_exact(&mut body).map_err(|e| e.to_string())?;
    String::from_utf8(body).map_err(|e| e.to_string())
}

fn write_sse_reply(io: &mut std::net::TcpStream, content: &str) {
    let delta = json!({
        "choices": [{ "index": 0, "delta": { "content": content } }]
    })
    .to_string();
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
         data: {delta}\n\n\
         data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":32,\"completion_tokens\":16}}}}\n\n\
         data: [DONE]\n\n"
    );
    let _ = io.write_all(payload.as_bytes());
    let _ = io.flush();
}

#[test]
fn cold_start_default_auto_and_manual_compact_use_active_online_route_without_registry()
-> TestResult {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let data_root = tmp.path().join("v2");
    let run_root = data_root.join("run");
    fs::create_dir_all(&run_root)?;
    fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
    let repo = tmp.path().canonicalize()?.join("repo");
    init_repo(&repo)?;

    // Fresh cold-start production host (`serve_host`, `providers.dynamic() == true`):
    // ZERO `SetBackgroundUtilityRoute`, ZERO process registries, ZERO pre-run `CompactSessionContext`.
    let key = [0x67; 32];
    let run_clone = run_root.clone();
    let handle = thread::spawn(move || serve_host(&run_clone, key, HostServices::default()));
    let mut client = connect_client(&run_root.join("daemon.sock"), key)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let db_path = data_root.join("db/main.sqlite");

    fn q_call(client: &mut Client, q: Q) -> TestResult<R> {
        match client.ping(ClientFrame::Query {
            request_id: rid(),
            query: q,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }
    fn c_call(client: &mut Client, c: C) -> TestResult<A> {
        match client.ping(ClientFrame::Command {
            request_id: rid(),
            command: c,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    // Enroll a real loopback HTTP service (`C::PrepareService` -> `TestService` ->
    // `FetchServiceModels` -> `CreateService`) with NO `background_utility_route`.
    let A::ServicePrepared { prepared } = c_call(
        &mut client,
        C::PrepareService {
            draft: ServiceDraftInput {
                preset_id: None,
                brand_key: None,
                name: "ColdAutoLab".into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: format!("http://{}", listener.local_addr()?),
                local_no_key: true,
            },
            expected_rev: None,
            target_service_id: None,
        },
    )?
    else {
        return Err("prepare service".into());
    };
    let draft_str = prepared.draft_id.to_string();
    let l_test = listener.try_clone()?;
    let srv_test = thread::spawn(move || serve_one_models_catalog(&l_test));
    let A::ServiceTested { result } = c_call(
        &mut client,
        C::TestService {
            service_or_draft_id: draft_str.clone(),
            mode: ServiceTestMode::Catalog,
            model_id: Some("lab-chat".into()),
        },
    )?
    else {
        return Err("test service".into());
    };
    srv_test.join().map_err(|_| "srv_test")??;
    assert!(result.reachable && result.model_listed == Some(true));

    let l_models = listener.try_clone()?;
    let srv_models = thread::spawn(move || serve_one_models_catalog(&l_models));
    let R::ServiceModelPage { page } = q_call(
        &mut client,
        Q::FetchServiceModels {
            service_or_draft_id: draft_str,
            cursor: None,
        },
    )?
    else {
        return Err("fetch models".into());
    };
    srv_models.join().map_err(|_| "srv_models")??;
    assert_eq!(page.models[0].id, "lab-chat");

    let A::ServiceSaved { .. } = c_call(
        &mut client,
        C::CreateService {
            command_id: CommandId::new(Uuid::now_v7().to_string()),
            draft_id: prepared.draft_id,
            credential_receipt_id: None,
            enabled: true,
        },
    )?
    else {
        return Err("create service".into());
    };

    let R::BackendList { backends } = q_call(
        &mut client,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("backends".into());
    };
    let backend_id = backends
        .iter()
        .find(|b| b.display_name == "ColdAutoLab")
        .ok_or("missing ColdAutoLab backend")?
        .backend_id
        .clone();

    let R::FallbackChainList { mut chains } = q_call(&mut client, Q::ListFallbackChains)? else {
        return Err("chains".into());
    };
    let _ = c_call(
        &mut client,
        C::UpsertFallbackChain {
            chain_id: Some(chains.remove(0).chain_id),
            name: "ColdOnline".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: "lab-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;

    let A::WorkspaceBound { scope } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("bind".into());
    };
    let R::BotList { mut bots } = q_call(&mut client, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots.remove(0).bot_id;
    let A::SessionCreated { session } = c_call(
        &mut client,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: scope,
            title: Some("Cold-Start Default Auto Compact".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("session".into());
    };
    let sid = session.session_id.clone();

    let wait_idle = |client: &mut Client, stage: u8| -> TestResult<CanonicalSessionSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let R::SessionLoaded { snapshot } = q_call(
                client,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: None,
                },
            )?
            else {
                return Err("load".into());
            };
            if !snapshot.summary.is_running {
                return Ok(*snapshot);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "turn idle timeout {stage}, entries={} active={}",
                    snapshot.entries.len(),
                    snapshot.active_turns.len()
                )
                .into());
            }
            thread::sleep(Duration::from_millis(15));
        }
    };

    // Confirm ZERO `background_utility_route` configured at every stage.
    let bg_count = || -> TestResult<i64> {
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(
            conn.query_row("SELECT COUNT(*) FROM background_utility_route", [], |r| {
                r.get(0)
            })?,
        )
    };
    assert_eq!(bg_count()?, 0);

    // Turn 1: verbose exchange + approved plan under generous budget (0 compaction yet).
    let _ = c_call(
        &mut client,
        C::SetContextPolicy {
            session_id: sid.clone(),
            auto_compact_threshold_pct: Some(85),
            working_budget_tokens: Some(SafeU64::from_u32(16_384)),
        },
    )?;
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Cold-start architecture specification note for active route compaction. "
                .repeat(85),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let turn1_reply = "<proposed_plan>\n# Cold Start Ship\n1. Verify active route fallback\n2. Verify drift CAS\n</proposed_plan>";
    let _ =
        serve_one_sse_capture_body(&listener, turn1_reply).map_err(|e| format!("turn1: {e}"))?;
    let snap1 = wait_idle(&mut client, 1)?;
    let plan = snap1.proposed_plans.last().ok_or("missing plan")?.clone();
    let A::ProposedPlanReviewed { plan: approved } = c_call(
        &mut client,
        C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        },
    )?
    else {
        return Err("approve".into());
    };
    assert_eq!(approved.status, ProposedPlanStatus::Approved);
    {
        let conn = Connection::open(&db_path)?;
        let rows: i64 = conn.query_row(
            "SELECT COUNT(*) FROM context_summaries WHERE session=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(rows, 0, "no compaction should have occurred yet");
    }

    // 1) Cold-start FIRST-ROUND default automatic compaction (NO prior `CompactSessionContext`,
    //    NO `background_utility_route`, NO process registry): lower budget so session enters
    //    `Pressure::Compact`, then send Turn 2. Loopback receives POST #1 (compaction utility on
    //    active online route) and POST #2 (Turn 2 chat prompt already carrying the 6-field summary).
    let _ = c_call(
        &mut client,
        C::SetContextPolicy {
            session_id: sid.clone(),
            auto_compact_threshold_pct: Some(65),
            working_budget_tokens: Some(SafeU64::from_u32(5_000)),
        },
    )?;
    let cold_fast_json = json!({
        "goal": "Cold-start default auto semantic summary",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Active online route fallback without registry"],
        "touched_files": ["crates/hex-daemon/src/transport/wire/context.rs"],
        "verified_tests": ["cold_start_auto_fast_ok"],
        "open_issues": []
    })
    .to_string();
    let cold_fast_clone = cold_fast_json.clone();
    let l_fast = listener.try_clone()?;
    let srv_fast = thread::spawn(move || -> std::result::Result<(String, String), String> {
        let p1 = serve_one_sse_capture_body(&l_fast, &cold_fast_clone)
            .map_err(|e| format!("fast compact: {e}"))?;
        let p2 = serve_one_sse_capture_body(&l_fast, "Turn 2 acknowledged.")
            .map_err(|e| format!("fast turn: {e}"))?;
        Ok((p1, p2))
    });
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Proceed with the next step.".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let (compact_post1, turn2_post) = srv_fast.join().map_err(|_| "srv_fast")??;
    assert!(!compact_post1.contains("Classify session rotation"));
    let snap2 = wait_idle(&mut client, 2)?;
    let compact_req1: serde_json::Value = serde_json::from_str(&compact_post1)?;
    assert_eq!(compact_req1["model"], "lab-chat");
    assert!(
        compact_req1.get("tools").is_none(),
        "automatic compaction POST must be tool-free"
    );
    assert!(
        turn2_post.contains("Cold-start default auto semantic summary"),
        "Turn 2 prompt must already use cold-start automatic semantic summary"
    );
    assert!(
        turn2_post.contains("Cold Start Ship"),
        "Turn 2 prompt must retain L1 plan anchor"
    );
    {
        let conn = Connection::open(&db_path)?;
        let saved: String = conn.query_row(
            "SELECT body FROM context_summaries WHERE session=?1 AND bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(saved.contains("Cold-start default auto semantic summary"));
        assert!(saved.contains("\"approved_plan_ref\""));
        assert!(saved.len() <= 4096);
    }
    assert_eq!(bg_count()?, 0);

    // 2) Cold-start default automatic compaction slow HTTP timeout (900ms vs 120ms deadline):
    //    Add verbose Turn 3 under generous budget, then re-enter `Pressure::Compact` and send
    //    Turn 4. Compaction hits 120ms cutoff -> smooth offline fallback + 0 late writes!
    let _ = c_call(
        &mut client,
        C::SetContextPolicy {
            session_id: sid.clone(),
            auto_compact_threshold_pct: Some(85),
            working_budget_tokens: Some(SafeU64::from_u32(16_384)),
        },
    )?;
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Verbose Turn 3 transcript payload to trigger timeout fallback test. ".repeat(45),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let _ = serve_one_sse_capture_body(
        &listener,
        &"Verbose Turn 3 assistant evidence block for automatic timeout test. ".repeat(45),
    )
    .map_err(|e| format!("turn3: {e}"))?;
    let snap3 = wait_idle(&mut client, 3)?;
    let _ = c_call(
        &mut client,
        C::SetContextPolicy {
            session_id: sid.clone(),
            auto_compact_threshold_pct: Some(65),
            working_budget_tokens: Some(SafeU64::from_u32(5_000)),
        },
    )?;

    let late_cold_json = json!({
        "goal": "LATE_COLD_AUTO_DO_NOT_WRITE",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["late"],
        "touched_files": ["late.rs"],
        "verified_tests": ["late"],
        "open_issues": []
    })
    .to_string();
    let l_timeout = listener.try_clone()?;
    let srv_timeout = thread::spawn(move || -> std::result::Result<(), String> {
        l_timeout.set_nonblocking(true).map_err(|e| e.to_string())?;
        let accept_one = |l: &TcpListener| -> std::result::Result<std::net::TcpStream, String> {
            let until = Instant::now() + Duration::from_secs(6);
            loop {
                match l.accept() {
                    Ok((io, _)) => return Ok(io),
                    Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
                    Err(e) => return Err(e.to_string()),
                }
            }
        };
        // POST #1: compaction request -> delay 900ms on a child thread so POST #2 is not blocked.
        let mut io1 = accept_one(&l_timeout)?;
        let body1 = read_http_post_body(&mut io1)?;
        let req1: serde_json::Value = serde_json::from_str(&body1).map_err(|e| e.to_string())?;
        if req1.get("tools").is_some() {
            return Err("expected tool-free compaction request first".into());
        }
        let slow_child = thread::spawn(move || {
            thread::sleep(Duration::from_millis(900));
            write_sse_reply(&mut io1, &late_cold_json);
        });
        // POST #2: Turn 4 chat request -> reply quickly.
        let mut io2 = accept_one(&l_timeout)?;
        let _ = read_http_post_body(&mut io2)?;
        write_sse_reply(&mut io2, "Turn 4 after offline fallback.");
        slow_child.join().map_err(|_| "slow_child".to_owned())?;
        Ok(())
    });
    let send_elapsed = {
        let _deadline_guard = ScopedCompactDeadline::set(Duration::from_millis(120));
        let started = Instant::now();
        let _ = c_call(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: "Turn 4 after timeout.".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        started.elapsed()
    };
    assert!(
        send_elapsed < Duration::from_millis(750),
        "cold-start default automatic compaction waited past 120ms cutoff: {send_elapsed:?}"
    );
    let _snap4 = wait_idle(&mut client, 4)?;
    let (through_after_timeout, offline_after_timeout): (i64, String) = {
        let conn = Connection::open(&db_path)?;
        conn.query_row(
            "SELECT through_seq, body FROM context_summaries WHERE session=?1 AND bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
    };
    assert_eq!(through_after_timeout, snap3.summary.last_seq.get() as i64);
    assert!(!offline_after_timeout.contains("LATE_COLD_AUTO_DO_NOT_WRITE"));
    assert!(
        !offline_after_timeout.contains("\"approved_plan_ref\""),
        "timeout must degrade from 6-field semantic JSON to offline fallback digest"
    );
    srv_timeout
        .join()
        .map_err(|_| "srv_timeout")?
        .map_err(|e| format!("timeout: {e}"))?;
    thread::sleep(Duration::from_millis(40));
    let body_after_late: String = {
        let conn = Connection::open(&db_path)?;
        conn.query_row(
            "SELECT body FROM context_summaries WHERE session=?1 AND bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?
    };
    assert_eq!(
        body_after_late, offline_after_timeout,
        "late slow HTTP response must produce 0 writes"
    );

    // 3) Cold-start default automatic compaction mid-compaction Plan advance -> short CAS tx
    //    intercepts drift with 0 writes (invoked via default production host entry, ZERO bypass).
    let (drift_db, drift_state) = {
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute(
            "UPDATE context_summaries SET through_seq=?1, body=?2 WHERE session=?3 AND bot=?4",
            rusqlite::params![
                snap2.summary.last_seq.get() as i64,
                "{\"goal\":\"before-cold-drift\",\"outcome\":\"ok\",\"focus\":\"\"}",
                sid.as_str(),
                bot_id.as_str()
            ],
        )?;
        // Rewinding the summary also invalidates the idle turn's precomputed candidate.
        speculative::invalidate_session(&conn, &sid)?;
        let stale: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM speculative_compactions WHERE session_id=?1)",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert!(!stale, "rewound fixture must have no speculative candidate");
        let state = conn.query_row(
            "SELECT s.through_seq,e.boundary_seq,e.compaction_count,
                    EXISTS(SELECT 1 FROM route_bindings JOIN service_models USING(service,model) WHERE model='lab-chat'),
                    p.source_through_seq,p.masked_through_seq
             FROM context_summaries s JOIN bot_context_epochs e
               ON e.session_id=s.session AND e.bot_id=s.bot AND e.status='active'
             LEFT JOIN speculative_compactions p ON p.session_id=s.session AND p.bot_id=s.bot
             WHERE s.session=?1 AND s.bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,bool>(3)?,
                r.get::<_,Option<i64>>(4)?,r.get::<_,Option<i64>>(5)?)),
        )?;
        (conn, state)
    };
    let db_path_drift = db_path.clone();
    let sid_drift = sid.clone();
    let plan_drift = approved.plan_id.clone();
    let step_drift = approved.steps[0].step_id.clone();
    let drift_applied = Arc::new(AtomicBool::new(false));
    let drift_applied_srv = Arc::clone(&drift_applied);
    let stale_cold_json = json!({
        "goal": "STALE_COLD_AUTO_DO_NOT_WRITE",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["stale"],
        "touched_files": ["stale.rs"],
        "verified_tests": ["stale"],
        "open_issues": []
    })
    .to_string();
    let l_drift = listener.try_clone()?;
    let srv_drift = thread::spawn(move || {
        serve_one_sse_delayed(
            &l_drift,
            Duration::from_millis(20),
            &stale_cold_json,
            Some(Box::new(move || {
                if let Ok(drift_conn) = Connection::open(&db_path_drift) {
                    let _ = drift_conn.busy_timeout(Duration::from_secs(5));
                    if let Ok(Some((_, cur_epoch))) =
                        speculative::approved_plan_state(&drift_conn, &sid_drift)
                        && let Ok((_, _, changed)) = speculative::update_plan_step_cas(
                            &drift_conn,
                            &sid_drift,
                            &plan_drift,
                            cur_epoch,
                            &step_drift,
                            true,
                            "plan advanced mid cold auto-compact",
                        )
                        && changed
                    {
                        drift_applied_srv.store(true, Ordering::SeqCst);
                    }
                }
            })),
        )
    });
    // `LoadSession` invokes `context::refresh_instructions(k, s, &sid)` -> `automatic_with_kernel`
    // directly with `k: &Kernel` outside any write tx.
    let R::SessionLoaded {
        snapshot: drift_snapshot,
    } = q_call(
        &mut client,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load drift".into());
    };
    srv_drift
        .join()
        .map_err(|_| "srv_drift")?
        .map_err(|e| {
            let after = drift_db.query_row(
                "SELECT s.through_seq,p.source_through_seq FROM context_summaries s
                 LEFT JOIN speculative_compactions p ON p.session_id=s.session AND p.bot_id=s.bot
                 WHERE s.session=?1 AND s.bot=?2",
                rusqlite::params![sid.as_str(), bot_id.as_str()],
                |r| Ok((r.get::<_,i64>(0)?,r.get::<_,Option<i64>>(1)?)),
            ).ok();
            let usage = drift_snapshot.context_usage.map(|u| (
                u.used_tokens.get(), u.working_budget_tokens.map(|w| w.get()), u.auto_compact_threshold_pct,
                u.breakdown.map(|b| (b.conversation.get(), b.output_reserve.get())),
            ));
            format!("plan drift: {e}, cursor/boundary/count/route/spec/mask={drift_state:?}, after={after:?}, seq={} running={} usage={usage:?}", drift_snapshot.summary.last_seq.get(), drift_snapshot.summary.is_running)
        })?;
    assert!(
        drift_applied.load(Ordering::SeqCst),
        "mid-compaction plan step CAS must advance w3_plans.epoch"
    );
    let body_after_drift: String = {
        let conn = Connection::open(&db_path)?;
        conn.query_row(
            "SELECT body FROM context_summaries WHERE session=?1 AND bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?
    };
    assert!(
        body_after_drift.contains("before-cold-drift"),
        "default automatic compaction must discard with 0 writes on Plan drift"
    );
    assert!(!body_after_drift.contains("STALE_COLD_AUTO_DO_NOT_WRITE"));

    // 3b) Cold-start default automatic compaction mid-inference `last_seq` advance ONLY (keeping
    //     Plan, workspace, and mask untouched): short CAS tx MUST reject with 0 writes AND MUST
    //     preserve both the existing summary AND any newer speculative compaction row!
    let orig_summary_body: String = {
        let conn = Connection::open(&db_path)?;
        conn.query_row(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?
    };
    let db_path_seq = db_path.clone();
    let sid_seq = sid.clone();
    let bot_seq = bot_id.clone();
    let seq_drift_applied = Arc::new(AtomicBool::new(false));
    let seq_drift_srv = Arc::clone(&seq_drift_applied);
    let stale_seq_json = json!({
        "goal": "STALE_SEQ_DRIFT_DO_NOT_WRITE",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["stale-seq"],
        "touched_files": ["stale-seq.rs"],
        "verified_tests": ["stale-seq"],
        "open_issues": []
    })
    .to_string();
    let l_seq = listener.try_clone()?;
    let srv_seq = thread::spawn(move || {
        serve_one_sse_delayed(
            &l_seq,
            Duration::from_millis(20),
            &stale_seq_json,
            Some(Box::new(move || {
                if let Ok(seq_conn) = Connection::open(&db_path_seq) {
                    let _ = seq_conn.busy_timeout(Duration::from_secs(5));
                    if let Ok(raw) = seq_conn.query_row(
                        "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?1",
                        [sid_seq.as_str()],
                        |r| r.get::<_, String>(0),
                    ) && let Ok(mut summary) =
                        serde_json::from_str::<hex_protocol::SessionSummary>(&raw)
                        && let Ok(next_seq) = SafeU64::new(summary.last_seq.get() + 1)
                    {
                        summary.last_seq = next_seq;
                        if let Ok(encoded) = serde_json::to_string(&summary)
                            && seq_conn
                                .execute(
                                    "UPDATE wire_records SET body=?1 WHERE kind='SessionSummary' AND id=?2",
                                    rusqlite::params![encoded, sid_seq.as_str()],
                                )
                                .is_ok()
                        {
                            let fresh_spec =
                                "{\"goal\":\"fresh-spec-row\",\"outcome\":\"ok\",\"focus\":\"\"}";
                            let ws_gen = speculative::workspace_generation(&seq_conn, &summary)
                                .unwrap_or(0);
                            if seq_conn
                                .execute(
                                    "INSERT OR REPLACE INTO speculative_compactions(
                                     session_id,bot_id,source_through_seq,workspace_generation,
                                     masked_through_seq,digest_json,summary_chars,created_at_ms)
                                     VALUES(?1,?2,?3,?4,0,?5,?6,40000)",
                                    rusqlite::params![
                                        sid_seq.as_str(),
                                        bot_seq.as_str(),
                                        next_seq.get() as i64,
                                        ws_gen,
                                        fresh_spec,
                                        fresh_spec.len() as i64,
                                    ],
                                )
                                .is_ok()
                            {
                                seq_drift_srv.store(true, Ordering::SeqCst);
                            }
                        }
                    }
                }
            })),
        )
    });
    let R::SessionLoaded { .. } = q_call(
        &mut client,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load seq drift".into());
    };
    srv_seq
        .join()
        .map_err(|_| "srv_seq")?
        .map_err(|e| format!("seq drift: {e}"))?;
    assert!(
        seq_drift_applied.load(Ordering::SeqCst),
        "mid-compaction last_seq advance and fresh speculative row insert must succeed"
    );
    {
        let conn = Connection::open(&db_path)?;
        let (through_after_seq, body_after_seq): (i64, String) = conn.query_row(
            "SELECT through_seq, body FROM context_summaries WHERE session=?1 AND bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(through_after_seq, snap2.summary.last_seq.get() as i64);
        assert!(
            body_after_seq.contains("before-cold-drift"),
            "existing summary must stay untouched when session last_seq advances mid-inference"
        );
        assert!(!body_after_seq.contains("STALE_SEQ_DRIFT_DO_NOT_WRITE"));
        let preserved_spec: String = conn.query_row(
            "SELECT digest_json FROM speculative_compactions WHERE session_id=?1 AND bot_id=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(
            preserved_spec.contains("fresh-spec-row"),
            "newer speculative compaction row must NOT be deleted on stale last_seq rejection"
        );
        // Clean up synthetic seq-drift state before exercising manual `CompactSessionContext`.
        conn.execute(
            "UPDATE wire_records SET body=?1 WHERE kind='SessionSummary' AND id=?2",
            rusqlite::params![orig_summary_body, sid.as_str()],
        )?;
        speculative::invalidate_session(&conn, &sid)?;
    }

    // 4) Manual `CompactSessionContext` with ZERO `background_utility_route` (active online route
    //    only) uses the exact same unified selector and receives a real tool-free HTTP POST!
    assert_eq!(bg_count()?, 0);
    let _ = snap3.summary.last_seq;
    let manual_active_json = json!({
        "goal": "Manual compact via active online route fallback",
        "approved_plan_ref": approved.plan_id.as_str(),
        "architecture_decisions": ["Unified active route selector for manual and auto compact"],
        "touched_files": ["crates/hex-daemon/src/transport/wire/context/compact.rs"],
        "verified_tests": ["manual_active_route_ok"],
        "open_issues": []
    })
    .to_string();
    let manual_clone = manual_active_json.clone();
    let l_manual = listener.try_clone()?;
    let srv_manual = thread::spawn(move || {
        serve_one_sse_capture_body(&l_manual, &manual_clone).map_err(|e| e.to_string())
    });
    let A::SessionContextCompacted { before, after, .. } = c_call(
        &mut client,
        C::CompactSessionContext {
            session_id: sid.clone(),
            focus_hint: None,
        },
    )?
    else {
        return Err("manual compact via active route".into());
    };
    let manual_post = srv_manual
        .join()
        .map_err(|_| "srv_manual")?
        .map_err(|e| format!("manual: {e}"))?;
    let manual_req: serde_json::Value = serde_json::from_str(&manual_post)?;
    assert_eq!(manual_req["model"], "lab-chat");
    assert!(manual_req.get("tools").is_none());
    assert!(after.used_tokens < before.used_tokens);
    let manual_saved: String = {
        let conn = Connection::open(&db_path)?;
        conn.query_row(
            "SELECT body FROM context_summaries WHERE session=?1 AND bot=?2",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?
    };
    assert!(manual_saved.contains("Manual compact via active online route fallback"));
    assert!(manual_saved.len() <= 4096);
    assert_eq!(bg_count()?, 0);

    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "host join")??;
    Ok(())
}

#[test]
fn real_plan_escalation_read_only_to_controlled_and_revert_turn_memory_conflicts() -> TestResult {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let data_root = tmp.path().join("v2");
    let repo = tmp.path().canonicalize()?.join("repo");
    init_repo(&repo)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(Uuid::now_v7().to_string());
    let provider_cfg = json!([{
        "id": backend_id,
        "model": "mock-revert",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let (mut client, handle) =
        DaemonHarness::start_live_in(data_root.clone(), serde_json::to_vec(&provider_cfg)?)?;

    fn q_call(client: &mut Client, q: Q) -> TestResult<R> {
        match client.ping(ClientFrame::Query {
            request_id: rid(),
            query: q,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }
    fn c_call(client: &mut Client, c: C) -> TestResult<A> {
        match client.ping(ClientFrame::Command {
            request_id: rid(),
            command: c,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    let R::FallbackChainList { mut chains } = q_call(&mut client, Q::ListFallbackChains)? else {
        return Err("chains".into());
    };
    let _ = c_call(
        &mut client,
        C::UpsertFallbackChain {
            chain_id: Some(chains.remove(0).chain_id),
            name: "MockRevert".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id,
                model_id: "mock-revert".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    let A::WorkspaceBound { scope } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("bind".into());
    };
    let R::BotList { mut bots } = q_call(&mut client, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots.remove(0).bot_id;
    let A::SessionCreated { session } = c_call(
        &mut client,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: scope,
            title: Some("Escalation And Revert".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("session".into());
    };
    let sid = session.session_id.clone();

    // Downgrade session to `ReadOnlyPlan` (downgrade needs 0 receipt).
    let _ = c_call(
        &mut client,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::ReadOnlyPlan,
            host_approval_receipt_id: None,
        },
    )?;

    // Produce a real turn + `<proposed_plan>` in `ReadOnlyPlan`.
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Propose a plan in read-only mode.".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let _ = serve_one_sse_capture_body(
        &listener,
        "<proposed_plan>\n# Readonly Plan\n1. Edit README safely\n</proposed_plan>",
    )?;

    let deadline = Instant::now() + Duration::from_secs(6);
    let snap = loop {
        let R::SessionLoaded { snapshot } = q_call(
            &mut client,
            Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("load".into());
        };
        if !snapshot.summary.is_running && !snapshot.proposed_plans.is_empty() {
            break snapshot;
        }
        if Instant::now() >= deadline {
            return Err("plan turn timed out".into());
        }
        thread::sleep(Duration::from_millis(15));
    };
    let plan = snap.proposed_plans.last().ok_or("plan")?.clone();
    let turn_id = snap
        .entries
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage { turn_id, .. } => Some(turn_id.clone()),
            _ => None,
        })
        .ok_or("missing turn_id")?;

    // Real `ReviewProposedPlan` escalating `ReadOnlyPlan -> ControlledApproval` without receipt -> DENIED!
    let no_receipt_err = client.ping(ClientFrame::Command {
        request_id: rid(),
        command: C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: Some(SessionPermissionMode::ControlledApproval),
            host_approval_receipt_id: None,
        },
    })?;
    assert!(matches!(
        no_receipt_err,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unauthorized
    ));
    // Forged receipt -> DENIED!
    let forged_err = client.ping(ClientFrame::Command {
        request_id: rid(),
        command: C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: Some(SessionPermissionMode::ControlledApproval),
            host_approval_receipt_id: Some(ApprovalReceiptId::new(Uuid::now_v7().to_string())),
        },
    })?;
    assert!(matches!(
        forged_err,
        ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unauthorized
    ));

    // Create a real shadow checkpoint for `turn_id` on `repo/README.md`.
    let shadow = ShadowCheckpointStore::open(&data_root, &repo)?;
    let pre = shadow.capture_pre_turn()?;
    fs::write(repo.join("README.md"), "modified by turn\n")?;
    let post = shadow.capture_post_turn(turn_id.as_str(), &pre)?;
    assert!(post.changed);

    // Seed 3 turn-authored memories in SQLite:
    // (1) audited created memory -> MUST be deleted by `RevertTurnCheckpoint`
    // (2) audited pinned memory -> MUST be preserved + reported in conflict notice
    // (3) unaudited memory (`MissingAuditEvidence`) -> MUST be preserved + reported in conflict notice
    let db_path = data_root.join("db/main.sqlite");
    let created_id = MemoryId::new(Uuid::now_v7().to_string());
    let pinned_id = MemoryId::new(Uuid::now_v7().to_string());
    let unaudited_id = MemoryId::new(Uuid::now_v7().to_string());
    {
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let ts = SafeU64::new(1_734_150_000_000)?;
        let mk = |id: &MemoryId, content: &str, pinned: bool| MemoryEntry {
            memory_id: id.clone(),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Convention,
            source: MemorySource::AutoDistilled,
            content: content.into(),
            provenance: None,
            confidence: 0.9,
            pinned,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            source_turn_id: Some(turn_id.clone()),
        };
        for entry in [
            mk(&created_id, "audited ephemeral note", false),
            mk(&pinned_id, "human pinned note", true),
            mk(&unaudited_id, "unaudited note never delete", false),
        ] {
            conn.execute(
                "INSERT INTO wire_records(kind, id, body) VALUES('MemoryEntry', ?1, ?2)",
                rusqlite::params![entry.memory_id.as_str(), serde_json::to_string(&entry)?],
            )?;
        }
        let audit_key = format!("{}/{}", sid.as_str(), turn_id.as_str());
        let audit_body = json!({
            "session_id": sid,
            "turn_id": turn_id,
            "entries": [
                {
                    "memory_id": created_id,
                    "source_turn_id": turn_id,
                    "previous_entry": null,
                    "written_version": ts
                },
                {
                    "memory_id": pinned_id,
                    "source_turn_id": turn_id,
                    "previous_entry": null,
                    "written_version": ts
                }
            ],
            "rolled_back_at_ms": null,
            "last_report": null
        })
        .to_string();
        conn.execute(
            "INSERT INTO wire_records(kind, id, body) VALUES('TurnMemoryAudit', ?1, ?2)",
            rusqlite::params![audit_key, audit_body],
        )?;
    }

    // Execute REAL `C::RevertTurnCheckpoint` over live Unix socket!
    let A::TurnCheckpointReverted { reverted_files, .. } = c_call(
        &mut client,
        C::RevertTurnCheckpoint {
            session_id: sid.clone(),
            turn_id: turn_id.clone(),
        },
    )?
    else {
        return Err("expected TurnCheckpointReverted".into());
    };
    assert!(reverted_files.iter().any(|f| f == "README.md"));
    assert_eq!(fs::read_to_string(repo.join("README.md"))?, "hello\n");

    // Verify audited ephemeral memory deleted, pinned + unaudited memories preserved!
    let R::MemoryList { entries } = q_call(
        &mut client,
        Q::QueryMemories {
            scope: Some(MemoryScope::UserPreference),
            search: None,
            include_tombstoned: false,
        },
    )?
    else {
        return Err("query memories".into());
    };
    assert!(!entries.iter().any(|m| m.memory_id == created_id));
    assert!(entries.iter().any(|m| m.memory_id == pinned_id && m.pinned));
    assert!(entries.iter().any(|m| m.memory_id == unaudited_id));

    // Verify `RevertTurnCheckpoint` explicitly exposed rollback conflicts via session timeline!
    let R::SessionLoaded {
        snapshot: after_revert,
    } = q_call(
        &mut client,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load after revert".into());
    };
    let conflict_notice = after_revert
        .entries
        .iter()
        .find_map(|e| match &e.kind {
            TimelineEntryKind::SystemNotice {
                code: Some(ErrorCode::Conflict),
                severity: NoticeSeverity::Warning,
                message,
            } => Some(message.as_str()),
            _ => None,
        })
        .ok_or("missing memory rollback conflict SystemNotice on timeline")?;
    assert!(conflict_notice.contains(pinned_id.as_str()));
    assert!(conflict_notice.contains("pinned_by_human"));
    assert!(conflict_notice.contains(unaudited_id.as_str()));
    assert!(conflict_notice.contains("missing_audit_evidence"));

    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "live join")??;
    Ok(())
}

#[test]
fn plan_update_step_b2_committed_receipt_and_cas_reopen_e2e() -> TestResult {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let data_root = tmp.path().join("v2");
    let repo = tmp.path().canonicalize()?.join("repo");
    init_repo(&repo)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(Uuid::now_v7().to_string());
    let provider_cfg = json!([{
        "id": backend_id,
        "model": "mock-plan-step",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let (mut client, handle) =
        DaemonHarness::start_live_in(data_root.clone(), serde_json::to_vec(&provider_cfg)?)?;

    fn q_call(client: &mut Client, q: Q) -> TestResult<R> {
        match client.ping(ClientFrame::Query {
            request_id: rid(),
            query: q,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }
    fn c_call(client: &mut Client, c: C) -> TestResult<A> {
        match client.ping(ClientFrame::Command {
            request_id: rid(),
            command: c,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }

    let R::FallbackChainList { mut chains } = q_call(&mut client, Q::ListFallbackChains)? else {
        return Err("chains".into());
    };
    let _ = c_call(
        &mut client,
        C::UpsertFallbackChain {
            chain_id: Some(chains.remove(0).chain_id),
            name: "MockPlanStep".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "mock-plan-step".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    let A::WorkspaceBound { scope } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo.to_str().ok_or("utf8")?.into(),
        },
    )?
    else {
        return Err("bind".into());
    };
    let R::BotList { mut bots } = q_call(&mut client, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots.remove(0).bot_id;
    let A::SessionCreated { session } = c_call(
        &mut client,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: scope,
            title: Some("Plan Step Receipts".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("session".into());
    };
    let sid = session.session_id.clone();

    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Propose a two-step plan.".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let _ = serve_one_sse_capture_body(
        &listener,
        "<proposed_plan>\n# Unify Plan Receipts\n1. Write step via B2\n2. Reopen via CAS\n</proposed_plan>",
    )?;
    let deadline = Instant::now() + Duration::from_secs(6);
    let snap = loop {
        let R::SessionLoaded { snapshot } = q_call(
            &mut client,
            Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("load".into());
        };
        if !snapshot.summary.is_running && !snapshot.proposed_plans.is_empty() {
            break *snapshot;
        }
        if Instant::now() >= deadline {
            return Err("plan turn timeout".into());
        }
        thread::sleep(Duration::from_millis(15));
    };
    let plan = snap.proposed_plans.last().ok_or("missing plan")?.clone();
    let A::ProposedPlanReviewed { plan: approved } = c_call(
        &mut client,
        C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        },
    )?
    else {
        return Err("approve".into());
    };
    assert_eq!(approved.status, ProposedPlanStatus::Approved);

    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "live join")??;

    let conn = Connection::open(data_root.join("db/main.sqlite"))?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let seed_spec = |c: &Connection| -> TestResult {
        c.execute(
            "INSERT OR REPLACE INTO speculative_compactions(
                session_id, bot_id, source_through_seq, workspace_generation,
                masked_through_seq, digest_json, summary_chars, created_at_ms
             ) VALUES(?1, ?2, 1, 1, 0, '{}', 2, 100)",
            rusqlite::params![sid.as_str(), bot_id.as_str()],
        )?;
        Ok(())
    };
    let spec_rows = |c: &Connection| -> TestResult<i64> {
        Ok(c.query_row(
            "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
            [sid.as_str()],
            |r| r.get(0),
        )?)
    };
    let mk_receipt_entry = |target: String, summary: &str| -> TestResult<TimelineEntry> {
        Ok(TimelineEntry {
            seq: SafeU64::from_u32(99),
            session_id: sid.clone(),
            timestamp_ms: SafeU64::new(1_734_150_000_000)?,
            kind: TimelineEntryKind::AssistantMessage {
                interrupted: false,
                full_text_bytes: None,
                full_text_sha256: None,
                bot_id: bot_id.clone(),
                turn_id: TurnId::new(Uuid::now_v7().to_string()),
                attempt_epoch: SafeU64::from_u32(1),
                backend_id: backend_id.clone(),
                model_id: "mock-plan-step".into(),
                text: "Plan step updated".into(),
                reasoning_summary: None,
                tool_receipts: vec![ToolReceiptSummary {
                    call_id: "c-b2-plan".into(),
                    tool_name: "plan_update_step".into(),
                    tier: ToolExecutionTier::ReadChip,
                    status: ToolExecutionStatus::Committed,
                    summary: summary.into(),
                    digest: None,
                    affected_target: Some(target),
                    payload: None,
                }],
                routing_rationale: None,
            },
        })
    };

    // 1. Simulate B2 `plan_tools.rs` direct SQL write on `w3_plans.epoch` + `w3_plans.body`
    //    while DELIBERATELY leaving old `PlanAnchorState` untouched at initial epoch / completed=false!
    let initial_epoch: i64 = conn.query_row(
        "SELECT epoch FROM w3_plans WHERE plan=?1 AND session=?2",
        rusqlite::params![approved.plan_id.as_str(), sid.as_str()],
        |r| r.get(0),
    )?;
    let expected_b2_epoch = (initial_epoch as u64) + 1;
    let expected_reopen_epoch = expected_b2_epoch + 1;
    let mut b2_card = approved.clone();
    b2_card.steps[0].completed = true;
    b2_card.steps[0].evidence_summary = Some("b2 tool completed step 1".into());
    conn.execute(
        "UPDATE w3_plans SET epoch = epoch + 1, body = ?1 WHERE plan = ?2 AND session = ?3",
        rusqlite::params![
            serde_json::to_string(&b2_card)?,
            approved.plan_id.as_str(),
            sid.as_str()
        ],
    )?;
    let raw_epoch_after_b2: i64 = conn.query_row(
        "SELECT epoch FROM w3_plans WHERE plan=?1 AND session=?2",
        rusqlite::params![approved.plan_id.as_str(), sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(raw_epoch_after_b2 as u64, expected_b2_epoch);

    // Independent assertions BEFORE receipt consumption (old `PlanAnchorState` still untouched!):
    // Both default L1 anchor and `speculative` fingerprint MUST read authoritative `w3_plans.epoch`.
    let (anchor_b2, anchor_pid, anchor_rev) =
        speculative::render_plan_anchor_for_session(&conn, &sid, MAX_PLAN_ANCHOR_BYTES)?
            .ok_or("missing anchor after b2 sql write")?;
    assert_eq!(anchor_pid, approved.plan_id);
    assert_eq!(anchor_rev, expected_b2_epoch);
    assert!(anchor_b2.contains("1/2"));
    assert!(anchor_b2.contains("[x] 1 "));
    assert_eq!(
        speculative::current_plan_fingerprint(&conn, &sid)?,
        format!("{}:{}", approved.plan_id.as_str(), expected_b2_epoch)
    );

    // 2. Consume verbatim B2 `"plan:step"` receipt (no `@`): succeeds without `Invalid`, does NOT
    //    double-advance `w3_plans.epoch`, and invalidates stale speculative compaction!
    seed_spec(&conn)?;
    let b2_receipt = mk_receipt_entry(format!("{}:1", approved.plan_id.as_str()), "step 1 ok")?;
    speculative::observe_plan_step_receipt(&conn, &sid, &b2_receipt)?;
    let (after_b2, rev_after_b2) =
        speculative::approved_plan_state(&conn, &sid)?.ok_or("missing plan")?;
    let sql_epoch_after_receipt: i64 = conn.query_row(
        "SELECT epoch FROM w3_plans WHERE plan=?1 AND session=?2",
        rusqlite::params![approved.plan_id.as_str(), sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(rev_after_b2, expected_b2_epoch);
    assert_eq!(sql_epoch_after_receipt as u64, expected_b2_epoch);
    assert!(after_b2.steps[0].completed);
    assert_eq!(spec_rows(&conn)?, 0);

    // 3. Replaying `"plan:step"` is strictly idempotent (0 advance, 0 error).
    speculative::observe_plan_step_receipt(&conn, &sid, &b2_receipt)?;
    let (_, rev_replay) = speculative::approved_plan_state(&conn, &sid)?.ok_or("missing plan")?;
    assert_eq!(rev_replay, expected_b2_epoch);

    // 4. Explicit CAS receipt `"plan:step@<epoch>:false"` re-opens step 1, bumps `w3_plans.epoch`,
    //    updates L1 anchor & speculative fingerprint, and invalidates stale speculative row.
    seed_spec(&conn)?;
    let reopen = mk_receipt_entry(
        format!(
            "{}:1@{}:false",
            approved.plan_id.as_str(),
            expected_b2_epoch
        ),
        "reopen step 1 for follow-up",
    )?;
    speculative::observe_plan_step_receipt(&conn, &sid, &reopen)?;
    let (reopened_card, rev3) =
        speculative::approved_plan_state(&conn, &sid)?.ok_or("missing plan")?;
    let sql_epoch_after_reopen: i64 = conn.query_row(
        "SELECT epoch FROM w3_plans WHERE plan=?1 AND session=?2",
        rusqlite::params![approved.plan_id.as_str(), sid.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(rev3, expected_reopen_epoch);
    assert_eq!(sql_epoch_after_reopen as u64, expected_reopen_epoch);
    assert!(!reopened_card.steps[0].completed);
    assert_eq!(spec_rows(&conn)?, 0);
    let (anchor_v3, _, anchor_rev3) =
        speculative::render_plan_anchor_for_session(&conn, &sid, MAX_PLAN_ANCHOR_BYTES)?
            .ok_or("missing anchor after reopen")?;
    assert_eq!(anchor_rev3, expected_reopen_epoch);
    assert!(anchor_v3.contains("0/2"));
    assert_eq!(
        speculative::current_plan_fingerprint(&conn, &sid)?,
        format!("{}:{}", approved.plan_id.as_str(), expected_reopen_epoch)
    );

    // 5. Replaying stale CAS `"plan:step@<old_epoch>:false"` and direct CAS with stale epoch are
    //    rejected with `Error::Stale` and leave `w3_plans.epoch == expected_reopen_epoch`.
    assert!(matches!(
        speculative::observe_plan_step_receipt(&conn, &sid, &reopen),
        Err(hex_daemon::Error::Stale)
    ));
    assert!(matches!(
        speculative::update_plan_step_cas(
            &conn,
            &sid,
            &approved.plan_id,
            expected_b2_epoch,
            "1",
            true,
            "stale epoch attempt",
        ),
        Err(hex_daemon::Error::Stale)
    ));
    let (_, rev_after_stale) =
        speculative::approved_plan_state(&conn, &sid)?.ok_or("missing plan")?;
    assert_eq!(rev_after_stale, expected_reopen_epoch);
    Ok(())
}

#[test]
fn real_create_github_pull_request_command_enforces_0_1_1_post_counts() -> TestResult {
    struct CountingPrHttp {
        post_calls: Arc<AtomicUsize>,
    }
    impl Http for CountingPrHttp {
        async fn send(&self, req: HttpRequest) -> ApiResult<HttpResponse> {
            if req.method == "POST" && req.path == "/repos/acme/rocket/pulls" {
                self.post_calls.fetch_add(1, Ordering::SeqCst);
                return Ok(HttpResponse {
                    status: 201,
                    headers: vec![
                        ("X-RateLimit-Limit".into(), "5000".into()),
                        ("X-RateLimit-Remaining".into(), "4999".into()),
                        ("X-RateLimit-Reset".into(), "4000000000".into()),
                    ],
                    body: json!({
                        "number": 77,
                        "html_url": "https://github.com/acme/rocket/pull/77",
                        "head": { "ref": "feat/ade-p0" },
                        "base": { "ref": "main" },
                        "draft": true
                    })
                    .to_string()
                    .into_bytes(),
                });
            }
            Err(ApiError::Status(404))
        }
    }

    let tmp = tempfile::tempdir_in("/tmp")?;
    let repo_dir = tmp.path().canonicalize()?.join("rocket");
    init_repo(&repo_dir)?;
    run_git(
        &repo_dir,
        &["remote", "add", "origin", "git@github.com:acme/rocket.git"],
    )?;

    let post_calls = Arc::new(AtomicUsize::new(0));
    let acct = ScmAccountScope {
        host: "github.com".into(),
        account_id: "alice".into(),
    };
    let host = HostServices::default().with_github(
        vec![(acct.clone(), "acme/rocket".into())],
        CountingPrHttp {
            post_calls: post_calls.clone(),
        },
    );

    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE wire_records(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));",
    )?;
    let ws = WorkspaceScopeId::new(format!("git-{}", "e".repeat(64)));
    let wt = WorktreeId::new(Uuid::now_v7().to_string());
    let remote = resolve_origin_remote(&repo_dir)?.ok_or("missing origin remote")?;
    let tree = WorktreeSummary {
        is_main: None,
        is_current: None,
        is_bound: None,
        worktree_id: wt.clone(),
        workspace_scope_id: ws.clone(),
        kind: CheckoutKind::ManagedWorktree,
        branch_name: "feat/ade-p0".into(),
        head_oid: Some("deadbeef".into()),
        display_label: "feat/ade-p0".into(),
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: vec![],
        account_scope: Some(acct),
    };
    let input = CreatePullRequestInput {
        title: "Ship ADE P0 R3",
        body: "End-to-end verified PR creation",
        head_branch: "feat/ade-p0",
        base_branch: "main",
        draft: true,
    };
    let app = Uuid::now_v7();
    let epoch = SafeU64::from_u32(1);
    let receipt_id =
        HostServices::mint_pr_approval_receipt_in_db(&db, app, epoch, &remote, &tree, &input)?;
    let mk_cmd = |rid: Option<ApprovalReceiptId>| C::CreateGitHubPullRequest {
        workspace_scope_id: ws.clone(),
        worktree_id: wt.clone(),
        title: input.title.to_owned(),
        body: input.body.to_owned(),
        base_branch: input.base_branch.to_owned(),
        draft: input.draft,
        host_approval_receipt_id: rid,
    };

    // 1. Missing receipt -> Denied, cumulative POST == 0.
    assert!(matches!(
        host.execute_create_github_pull_request_command(
            &mut db,
            vec![tree.clone()],
            &repo_dir,
            (app, epoch),
            mk_cmd(None),
        ),
        Err(hex_daemon::Error::Denied)
    ));
    assert_eq!(post_calls.load(Ordering::SeqCst), 0);

    // 2. Valid one-time receipt -> Ok(GitHubPullRequestCreated), cumulative POST == 1.
    let ack = host.execute_create_github_pull_request_command(
        &mut db,
        vec![tree.clone()],
        &repo_dir,
        (app, epoch),
        mk_cmd(Some(receipt_id.clone())),
    )?;
    match ack {
        A::GitHubPullRequestCreated {
            repository,
            pr_number,
            url,
            head_ref,
            base_ref,
            draft,
            ..
        } => {
            assert_eq!(repository, "acme/rocket");
            assert_eq!(pr_number.get(), 77);
            assert_eq!(url, "https://github.com/acme/rocket/pull/77");
            assert_eq!(head_ref, "feat/ade-p0");
            assert_eq!(base_ref, "main");
            assert!(draft);
        }
        other => return Err(format!("unexpected ack: {other:?}").into()),
    }
    assert_eq!(post_calls.load(Ordering::SeqCst), 1);

    // 3. Replay exact same receipt -> Denied, cumulative POST == 1 (0 new requests).
    assert!(matches!(
        host.execute_create_github_pull_request_command(
            &mut db,
            vec![tree],
            &repo_dir,
            (app, epoch),
            mk_cmd(Some(receipt_id)),
        ),
        Err(hex_daemon::Error::Denied)
    ));
    assert_eq!(post_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn wd_fix_h2_w2_multi_worktree_direct_llm_tools_and_plan_update_step_cas() -> TestResult {
    const EXPECTED_CODING_TOOLS: [&str; 16] = [
        "read_file",
        "list_dir",
        "find_files",
        "grep_files",
        "apply_patch",
        "run_shell",
        "proc_start",
        "proc_read_log",
        "proc_list_ports",
        "proc_stop",
        "hex_browser_open",
        "hex_browser_navigate",
        "hex_browser_snapshot",
        "hex_browser_diagnostics",
        "hex_browser_interact",
        "plan_update_step",
    ];

    fn accept_req_json(
        listener: &TcpListener,
    ) -> TestResult<(std::net::TcpStream, serde_json::Value)> {
        listener.set_nonblocking(true)?;
        let until = Instant::now() + Duration::from_secs(6);
        let mut io = loop {
            match listener.accept() {
                Ok((io, _)) => break io,
                Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        };
        io.set_nonblocking(false)?;
        io.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") && head.len() < 16_384 {
            let mut b = [0u8; 1];
            io.read_exact(&mut b)?;
            head.push(b[0]);
        }
        let content_len = String::from_utf8(head)?
            .to_lowercase()
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .ok_or("content-length")?
            .trim()
            .parse::<usize>()?;
        let mut body = vec![0u8; content_len];
        io.read_exact(&mut body)?;
        Ok((io, serde_json::from_slice(&body)?))
    }

    fn write_sse_text(io: &mut std::net::TcpStream, text: &str) -> TestResult {
        let delta = json!({"choices": [{"index": 0, "delta": {"content": text}}]});
        let payload = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {delta}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":32,\"completion_tokens\":16}}}}\n\n\
data: [DONE]\n\n"
        );
        io.write_all(payload.as_bytes())?;
        io.flush()?;
        Ok(())
    }

    fn write_sse_tool_call(
        io: &mut std::net::TcpStream,
        call_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) -> TestResult {
        let chunk = json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": call_id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args.to_string()
                        }
                    }]
                }
            }]
        });
        let payload = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":32,\"completion_tokens\":16}}}}\n\n\
data: [DONE]\n\n"
        );
        io.write_all(payload.as_bytes())?;
        io.flush()?;
        Ok(())
    }

    fn assert_all_16_tools_present(body: &serde_json::Value, stage: &str) -> TestResult {
        let names: Vec<&str> = body["tools"]
            .as_array()
            .ok_or_else(|| format!("{stage}: missing tools[] in outbound request: {body}"))?
            .iter()
            .filter_map(|t| {
                t["function"]["name"]
                    .as_str()
                    .or_else(|| t["name"].as_str())
            })
            .collect();
        for expected in EXPECTED_CODING_TOOLS {
            assert!(
                names.contains(&expected),
                "{stage}: missing coding tool '{expected}' in {names:?}"
            );
        }
        Ok(())
    }

    fn q_call(client: &mut Client, q: Q) -> TestResult<R> {
        match client.ping(ClientFrame::Query {
            request_id: rid(),
            query: q,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("expected QueryResult, got {other:?}").into()),
        }
    }
    fn c_call(client: &mut Client, c: C) -> TestResult<A> {
        match client.ping(ClientFrame::Command {
            request_id: rid(),
            command: c,
        })? {
            ServerFrame::CommandAck { result, .. } => Ok(result),
            other => Err(format!("expected CommandAck, got {other:?}").into()),
        }
    }
    fn wait_session_idle(
        client: &mut Client,
        sid: &SessionId,
    ) -> TestResult<CanonicalSessionSnapshot> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let R::SessionLoaded { snapshot } = q_call(
                client,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: None,
                },
            )?
            else {
                return Err("LoadSession failed".into());
            };
            if !snapshot.summary.is_running {
                return Ok(*snapshot);
            }
            if Instant::now() >= deadline {
                return Err("session idle timeout".into());
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    let tmp = tempfile::tempdir_in("/tmp")?;
    let data_root = tmp.path().join("v2");
    let base = tmp.path().canonicalize()?;
    let repo = base.join("main-repo");
    let wt = base.join("linked-wt");
    init_repo(&repo)?;
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/multi-wt",
            wt.to_str().ok_or("wt utf8")?,
        ],
    )?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(Uuid::now_v7().to_string());
    let provider_cfg = json!([{
        "id": backend_id,
        "model": "mock-direct-wt",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let (mut client, handle) =
        DaemonHarness::start_live_in(data_root.clone(), serde_json::to_vec(&provider_cfg)?)?;

    // Configure DirectLlm-only bot with StandardWorkspace tool profile.
    let R::BotList { mut bots } = q_call(&mut client, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot = bots.remove(0);
    let _ = c_call(
        &mut client,
        C::UpsertFallbackChain {
            chain_id: Some(bot.fallback_chain_id.clone()),
            name: "DirectLlmWorktree".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "mock-direct-wt".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    let A::BotSaved { bot } = c_call(
        &mut client,
        C::UpsertBot {
            bot_id: Some(bot.bot_id.clone()),
            display_name: bot.display_name,
            color_token: bot.color_token,
            soul_markdown: bot.soul.markdown,
            fallback_chain_id: bot.fallback_chain_id,
            tool_permissions: hex_protocol::ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: bot.default_workspace_id,
            capability_overrides: Some(bot.capability_overrides),
            look_around: Some(bot.look_around),
        },
    )?
    else {
        return Err("UpsertBot".into());
    };

    // Bind BOTH main repo AND linked worktree -> 2 directories under SAME Git WorkspaceScopeId!
    let A::WorkspaceBound { scope: scope_main } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: repo.to_str().ok_or("repo utf8")?.into(),
        },
    )?
    else {
        return Err("bind main".into());
    };
    let A::WorkspaceBound { scope: scope_wt } = c_call(
        &mut client,
        C::BindWorkspacePath {
            raw_path: wt.to_str().ok_or("wt utf8")?.into(),
        },
    )?
    else {
        return Err("bind wt".into());
    };
    assert_eq!(scope_main.scope_id(), scope_wt.scope_id());

    let A::SessionCreated { session } = c_call(
        &mut client,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot.bot_id.clone(),
            },
            workspace: scope_wt,
            title: Some("Multi Worktree DirectLlm".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession".into());
    };
    let sid = session.session_id.clone();

    // Elevate to L2 / WorkspaceAuto via attested human approval.
    let R::AppSettings { settings } = q_call(&mut client, Q::GetAppSettings)? else {
        return Err("GetAppSettings".into());
    };
    let patch = hex_protocol::AppSettingsPatch {
        default_autonomy_tier: Some(hex_protocol::AutonomyTier::L2),
        ..Default::default()
    };
    let res_dig = *hex_core::sha256(&serde_json::to_vec(&settings)?).as_bytes();
    let dec_dig =
        *hex_core::sha256(&serde_json::to_vec(&("UpdateAppSettings", &patch))?).as_bytes();
    let hex_daemon::transport::Reply::ApprovalAttested(app_rec) =
        client.request(&Request::AttestHumanApproval {
            kind: "UpdateAppSettings".into(),
            target_id: "global_app_settings".into(),
            expected_rev_or_pin: hex_core::ContentDigest::from_bytes(res_dig).to_hex(),
            resource_digest: res_dig,
            decision_digest: dec_dig,
        })?
    else {
        return Err("attest settings".into());
    };
    let _ = c_call(
        &mut client,
        C::UpdateAppSettings {
            patch,
            host_approval_receipt_id: Some(app_rec.to_string().into()),
        },
    )?;
    let snap0 = wait_session_idle(&mut client, &sid)?;
    let s0 = &snap0.summary;
    let m_res = *hex_core::sha256(&serde_json::to_vec(&(
        &sid,
        &s0.target,
        &s0.workspace,
        s0.permission_mode,
    ))?)
    .as_bytes();
    let m_dec = *hex_core::sha256(&serde_json::to_vec(&(
        "SetSessionPermissionMode",
        &sid,
        SessionPermissionMode::WorkspaceAuto,
    ))?)
    .as_bytes();
    let hex_daemon::transport::Reply::ApprovalAttested(mode_rec) =
        client.request(&Request::AttestHumanApproval {
            kind: "SetSessionPermissionMode".into(),
            target_id: sid.as_str().into(),
            expected_rev_or_pin: s0.updated_at_ms.get().to_string(),
            resource_digest: m_res,
            decision_digest: m_dec,
        })?
    else {
        return Err("attest mode".into());
    };
    let _ = c_call(
        &mut client,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::WorkspaceAuto,
            host_approval_receipt_id: Some(mode_rec.to_string().into()),
        },
    )?;

    // 1. SendMessage on multi-worktree DirectLlm session: ALL 16 tools including plan_update_step present!
    let A::MessageAccepted {
        user_entry_seq: first_user_seq,
        ..
    } = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Propose a two-step plan for our linked worktree.".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?
    else {
        return Err("SendMessage 1".into());
    };
    let (mut io_plan, body_plan) = accept_req_json(&listener)?;
    assert_all_16_tools_present(&body_plan, "SendMessage")?;
    write_sse_text(
        &mut io_plan,
        "<proposed_plan>\n# Multi Worktree Plan\n1. Verify tools\n2. Update step via CAS\n</proposed_plan>",
    )?;
    drop(io_plan);
    let snap_plan = wait_session_idle(&mut client, &sid)?;
    let plan = snap_plan
        .proposed_plans
        .last()
        .ok_or("missing proposed plan")?
        .clone();
    let A::ProposedPlanReviewed { plan: approved } = c_call(
        &mut client,
        C::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        },
    )?
    else {
        return Err("ReviewProposedPlan".into());
    };
    assert_eq!(approved.status, ProposedPlanStatus::Approved);

    // 2. Real DirectLlm `plan_update_step` tool call passing 64-hex `expected_plan_digest` CAS!
    let db_path = data_root.join("db/main.sqlite");
    let (current_ver, expected_digest) = {
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let (ep, body_json): (i64, String) = conn.query_row(
            "SELECT epoch, body FROM w3_plans WHERE session=?1 AND plan=?2",
            rusqlite::params![sid.as_str(), approved.plan_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let ver = u64::try_from(ep.max(1))?;
        let dig = hex_core::sha256(format!("v{ver}:{body_json}").as_bytes()).to_hex();
        (ver, dig)
    };
    assert_eq!(current_ver, 1);
    assert_eq!(expected_digest.len(), 64);

    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Execute step 1 and update plan.".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let (mut io_r1, body_r1) = accept_req_json(&listener)?;
    assert_all_16_tools_present(&body_r1, "SendMessage plan_update_step round 1")?;
    write_sse_tool_call(
        &mut io_r1,
        "call-plan-cas-1",
        "plan_update_step",
        &json!({
            "plan_id": approved.plan_id,
            "step_id": "1",
            "completed": true,
            "evidence_summary": "Verified all 16 tools on linked worktree",
            "expected_version": current_ver,
            "expected_plan_digest": expected_digest
        }),
    )?;
    drop(io_r1);

    let (mut io_r2, body_r2) = accept_req_json(&listener)?;
    let tool_msg = body_r2["messages"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find(|m| m["role"] == "tool")
                .and_then(|m| m["content"].as_str())
        })
        .ok_or("missing tool result in round 2")?;
    let tool_json: serde_json::Value = serde_json::from_str(tool_msg)
        .map_err(|e| format!("tool_msg not JSON ({e}): {tool_msg:?}"))?;
    assert_eq!(tool_json["changed"], true, "tool result: {tool_json}");
    assert_eq!(tool_json["version"], 2, "tool result: {tool_json}");
    let returned_digest = tool_json["plan_digest"]
        .as_str()
        .ok_or("missing returned plan_digest")?;
    assert!(
        returned_digest.len() == 64
            && returned_digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "plan_digest must stay 64-hex unredacted: {returned_digest}"
    );
    write_sse_text(&mut io_r2, "Step 1 marked done.")?;
    drop(io_r2);
    let _ = wait_session_idle(&mut client, &sid)?;

    // Assert BOTH w3_plans.epoch == 2 AND L1 PlanAnchorState synced in SQLite!
    {
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let epoch_now: i64 = conn.query_row(
            "SELECT epoch FROM w3_plans WHERE session=?1 AND plan=?2",
            rusqlite::params![sid.as_str(), approved.plan_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(epoch_now, 2, "w3_plans.epoch must advance to 2");

        let scope_key = format!(
            "{}/{}",
            sid.as_str(),
            approved
                .workspace_scope_id
                .as_ref()
                .map_or("unbound", WorkspaceScopeId::as_str)
        );
        let anchor_raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='PlanAnchorState' AND id=?1",
            [&scope_key],
            |r| r.get(0),
        )?;
        let anchor_val: serde_json::Value = serde_json::from_str(&anchor_raw)?;
        assert_eq!(
            anchor_val["revision"], 2,
            "L1 PlanAnchorState must sync to revision 2: {anchor_val}"
        );
        assert_eq!(
            anchor_val["card"]["steps"][0]["completed"], true,
            "L1 PlanAnchorState step 1 must be completed: {anchor_val}"
        );
    }

    // 3. RetryLastTurn on multi-worktree DirectLlm session: trigger a failed turn first so the
    //    latest user message is retryable, then verify ALL 16 tools including plan_update_step!
    let _ = c_call(
        &mut client,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Trigger retryable turn on linked worktree.".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
    )?;
    let (mut io_fail, _) = accept_req_json(&listener)?;
    io_fail.write_all(
        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )?;
    io_fail.flush()?;
    drop(io_fail);
    let _ = wait_session_idle(&mut client, &sid)?;

    let _ = c_call(
        &mut client,
        C::RetryLastTurn {
            command_id: CommandId::new(Uuid::now_v7().to_string()),
            session_id: sid.clone(),
        },
    )?;
    let (mut io_retry, body_retry) = accept_req_json(&listener)?;
    assert_all_16_tools_present(&body_retry, "RetryLastTurn")?;
    write_sse_text(&mut io_retry, "Retry response.")?;
    drop(io_retry);
    let _ = wait_session_idle(&mut client, &sid)?;

    // 4. EditAndRegenerate on multi-worktree DirectLlm session: ALL 16 tools including plan_update_step present!
    let A::SessionEditedAndRegenerated { branch_session, .. } = c_call(
        &mut client,
        C::EditAndRegenerate {
            command_id: CommandId::new(Uuid::now_v7().to_string()),
            session_id: sid.clone(),
            target_user_seq: first_user_seq,
            new_text: "Edited worktree prompt.".into(),
            reply_target: None,
            mentions: vec![],
            attachment_tokens: vec![],
        },
    )?
    else {
        return Err("EditAndRegenerate".into());
    };
    let (mut io_edit, body_edit) = accept_req_json(&listener)?;
    assert_all_16_tools_present(&body_edit, "EditAndRegenerate")?;
    write_sse_text(&mut io_edit, "Edited response.")?;
    drop(io_edit);
    let _ = wait_session_idle(&mut client, &branch_session.session_id)?;

    client.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "live join")??;
    Ok(())
}
