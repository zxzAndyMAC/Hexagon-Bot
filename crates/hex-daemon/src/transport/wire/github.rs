//! The host supplies both the account allowlist and the final HTTP hop.
//! Projection returns only the typed fields and never echoes response bodies.
use super::*;
use crate::scm::{
    self, ApiError, CreatePullRequestInput, GitHub, Http, Query, SourceControlProvider,
    pr_watch::{RegisterPrWatchRequest, register_watch_in_tx},
};
use hex_core::scm_worktree as core;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

const KIND_PR_APPROVAL_RECEIPT: &str = "B3PrApprovalReceipt";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredPrApprovalReceipt {
    app: uuid::Uuid,
    epoch: SafeU64,
    target: String,
    expected: String,
    resource: [u8; 32],
    decision: [u8; 32],
    expires_at_ms: SafeU64,
}

trait GitHubBridge: Send + Sync {
    fn resolve_account(
        &self,
        preferred: Option<&ScmAccountScope>,
        remote_host: &str,
        repository: &str,
    ) -> Option<ScmAccountScope>;
    fn is_allowed(&self, account: &ScmAccountScope, repository: &str) -> bool;
    fn create_pull_request(
        &self,
        scope: &core::AccountScope,
        repository: &str,
        input: CreatePullRequestInput<'_>,
    ) -> Result<scm::CreatedPullRequest>;
    fn fetch_repository_id(&self, scope: &core::AccountScope, repository: &str) -> Result<u64>;
}

struct LiveGitHubBridge<T> {
    allowed: Vec<(ScmAccountScope, String)>,
    api: Arc<Mutex<GitHub<T>>>,
}

impl<T: Http + Send + 'static> GitHubBridge for LiveGitHubBridge<T> {
    fn resolve_account(
        &self,
        preferred: Option<&ScmAccountScope>,
        remote_host: &str,
        repository: &str,
    ) -> Option<ScmAccountScope> {
        if let Some(pref) = preferred {
            return self
                .allowed
                .iter()
                .find(|(a, r)| {
                    a == pref && r == repository && scm::hosts_compatible(&a.host, remote_host)
                })
                .map(|(a, _)| a.clone());
        }
        let mut matches = self
            .allowed
            .iter()
            .filter(|(a, r)| r == repository && scm::hosts_compatible(&a.host, remote_host));
        let first = matches.next()?;
        // Fail-closed on ambiguous multi-account match unless the worktree pins an account.
        if matches.next().is_some() {
            return None;
        }
        Some(first.0.clone())
    }

    fn is_allowed(&self, account: &ScmAccountScope, repository: &str) -> bool {
        self.allowed
            .iter()
            .any(|(a, r)| a == account && r == repository)
    }

    fn create_pull_request(
        &self,
        scope: &core::AccountScope,
        repository: &str,
        input: CreatePullRequestInput<'_>,
    ) -> Result<scm::CreatedPullRequest> {
        let mut api = self.api.try_lock().map_err(|_| Error::Exhausted)?;
        wait(api.create_pull_request(scope, repository, input))?.map_err(|e| match e {
            ApiError::Quota(_) => Error::Rpc(ErrorCode::QuotaExhausted),
            ApiError::Malformed => Error::Invalid,
            _ => Error::Exhausted,
        })
    }

    fn fetch_repository_id(&self, scope: &core::AccountScope, repository: &str) -> Result<u64> {
        let mut api = self.api.try_lock().map_err(|_| Error::Exhausted)?;
        wait(api.fetch_repository_id(scope, repository, core::RequestPriority::UserInitiated))?
            .map_err(|e| match e {
                ApiError::Quota(_) => Error::Rpc(ErrorCode::QuotaExhausted),
                ApiError::Malformed => Error::Invalid,
                _ => Error::Exhausted,
            })
    }
}

fn bridges() -> &'static Mutex<HashMap<usize, Arc<dyn GitHubBridge>>> {
    static BRIDGES: OnceLock<Mutex<HashMap<usize, Arc<dyn GitHubBridge>>>> = OnceLock::new();
    BRIDGES.get_or_init(|| Mutex::new(HashMap::new()))
}

struct BridgeDropGuard(Arc<AtomicUsize>);

impl Drop for BridgeDropGuard {
    fn drop(&mut self) {
        let key = self.0.load(Ordering::Acquire);
        if key != 0
            && let Ok(mut map) = bridges().lock()
        {
            map.remove(&key);
        }
    }
}

fn lookup_bridge(fetch: &Fetch) -> Option<Arc<dyn GitHubBridge>> {
    let key = std::ptr::from_ref(fetch.as_ref()).cast::<()>().addr();
    bridges().lock().ok()?.get(&key).cloned()
}

pub(super) type Fetch = Box<dyn Fn(Q) -> Result<R> + Send + Sync>;
struct Wait(std::thread::Thread);
impl Wake for Wait {
    fn wake(self: Arc<Self>) {
        self.0.unpark()
    }
}
fn wait<T>(future: impl Future<Output = T>) -> Result<T> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let w = Waker::from(Arc::new(Wait(std::thread::current())));
    let mut f = std::pin::pin!(future);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(&w)) {
            return Ok(v);
        }
        let left = end
            .checked_duration_since(std::time::Instant::now())
            .ok_or(Error::Timeout)?;
        std::thread::park_timeout(left);
    }
}
impl HostServices {
    pub fn with_github(
        self,
        allowed: Vec<(ScmAccountScope, String)>,
        http: impl Http + Send + 'static,
    ) -> Self {
        let api = Arc::new(Mutex::new(GitHub::new(http)));
        let bridge: Arc<dyn GitHubBridge> = Arc::new(LiveGitHubBridge {
            allowed: allowed.clone(),
            api: api.clone(),
        });
        let key_slot = Arc::new(AtomicUsize::new(0));
        let guard = BridgeDropGuard(key_slot.clone());
        let mut host = self;
        let fetch: Fetch = Box::new(move |req| {
            let _keep_alive = &guard;
            match req {
                Q::FetchGitHubSummary {
                    account_scope,
                    repository,
                    query,
                    priority,
                } => {
                    if !allowed
                        .iter()
                        .any(|(a, r)| a == &account_scope && r == &repository)
                    {
                        return Err(Error::Denied);
                    }
                    let scope =
                        core::AccountScope::new(&account_scope.host, &account_scope.account_id)
                            .map_err(|_| Error::Invalid)?;
                    if scope.host() != account_scope.host
                        || scope.account_id() != account_scope.account_id
                    {
                        return Err(Error::Denied);
                    }
                    clean(&scope_key(&account_scope, &repository))?;
                    let priority = match priority {
                        ScmRequestPriority::BackgroundPoll => core::RequestPriority::BackgroundPoll,
                        ScmRequestPriority::UserInitiated => core::RequestPriority::UserInitiated,
                    };
                    let q = match query.clone() {
                        GitHubQueryKind::PullRequests { page } => Query::Pulls { page },
                        GitHubQueryKind::Issues { page } => Query::Issues { page },
                        GitHubQueryKind::BatchByNumber { number } => Query::Batch { number },
                        GitHubQueryKind::CheckRuns { commit_oid, page } => {
                            clean(&commit_oid)?;
                            Query::Checks {
                                commit: commit_oid,
                                page,
                            }
                        }
                    };
                    let mut api = api.try_lock().map_err(|_| Error::Exhausted)?;
                    let data =
                        wait(api.fetch(&scope, &repository, q, priority))?.map_err(
                            |e| match e {
                                ApiError::Quota(_) => Error::Rpc(ErrorCode::QuotaExhausted),
                                ApiError::Malformed => Error::Invalid,
                                _ => Error::Exhausted,
                            },
                        )?;
                    let (hit, next) = api.page;
                    let quota = api
                        .quota(&scope)
                        .map(|v| -> Result<_> {
                            Ok(ScmQuotaReserveSnapshot {
                                limit: v.limit,
                                remaining: v.remaining,
                                remaining_percent: 100.0 * v.remaining as f32
                                    / v.limit.max(1) as f32,
                                reserve_ratio_bps: 1000,
                                background_poll_allowed: api
                                    .background(&scope)
                                    .map_err(|_| Error::Invalid)?,
                                reset_at_ms: safe(v.reset_at.as_u64().saturating_mul(1000))?,
                                updated_at_ms: safe(v.updated_at.as_u64().saturating_mul(1000))?,
                            })
                        })
                        .transpose()?;
                    drop(api);
                    let mut page = GitHubSummaryPage {
                        account_scope,
                        repository,
                        etag_cache_hit: hit,
                        not_modified_304: hit,
                        quota,
                        pull_requests: vec![],
                        issues: vec![],
                        check_runs: vec![],
                        has_next_page: next,
                    };
                    match query {
                        GitHubQueryKind::PullRequests { .. } => {
                            page.pull_requests =
                                array(&data)?.iter().map(pull).collect::<Result<_>>()?
                        }
                        GitHubQueryKind::Issues { .. } => {
                            page.issues = array(&data)?
                                .iter()
                                .filter(|v| v.get("pull_request").is_none())
                                .map(issue)
                                .collect::<Result<_>>()?
                        }
                        GitHubQueryKind::BatchByNumber { .. } => {
                            let repo = data
                                .get("repository")
                                .filter(|v| v.is_object())
                                .ok_or(Error::Invalid)?;
                            if !repo["pullRequest"].is_null() {
                                page.pull_requests.push(pull(&repo["pullRequest"])?);
                            }
                            if !repo["issue"].is_null() {
                                page.issues.push(issue(&repo["issue"])?);
                            }
                        }
                        GitHubQueryKind::CheckRuns { .. } => page.check_runs = checks(&data)?,
                    }
                    hex_core::SecretRedactor::new()
                        .inspect(&json(&page)?)
                        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                    Ok(R::GitHubSummary {
                        summary: Box::new(page),
                    })
                }
                Q::FetchGitHubFailedCheckLogs {
                    account_scope,
                    repository,
                    run_id,
                    max_bytes,
                } => {
                    if !allowed
                        .iter()
                        .any(|(a, r)| a == &account_scope && r == &repository)
                    {
                        return Err(Error::Denied);
                    }
                    let scope =
                        core::AccountScope::new(&account_scope.host, &account_scope.account_id)
                            .map_err(|_| Error::Invalid)?;
                    if scope.host() != account_scope.host
                        || scope.account_id() != account_scope.account_id
                    {
                        return Err(Error::Denied);
                    }
                    valid(run_id.get() > 0)?;
                    let mut api = api.try_lock().map_err(|_| Error::Exhausted)?;
                    let excerpt = wait(api.fetch_failed_check_logs(
                        &scope,
                        &repository,
                        run_id.get(),
                        max_bytes,
                    ))?
                    .map_err(|e| match e {
                        ApiError::Quota(_) => Error::Rpc(ErrorCode::QuotaExhausted),
                        ApiError::Malformed => Error::Invalid,
                        _ => Error::Exhausted,
                    })?;
                    drop(api);
                    hex_core::SecretRedactor::new()
                        .inspect(&excerpt.log_excerpt)
                        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                    Ok(R::GitHubFailedCheckLogs {
                        account_scope,
                        repository,
                        run_id,
                        log_excerpt: excerpt.log_excerpt,
                        truncated: excerpt.truncated,
                        redacted: excerpt.redacted,
                        fetched_at_ms: now()?,
                    })
                }
                _ => Err(Error::Invalid),
            }
        });
        let key = std::ptr::from_ref(fetch.as_ref()).cast::<()>().addr();
        key_slot.store(key, Ordering::Release);
        if let Ok(mut map) = bridges().lock() {
            map.insert(key, bridge);
        }
        host.github = Some(fetch);
        host
    }
}
fn scope_key(a: &ScmAccountScope, repo: &str) -> String {
    format!("{} {} {repo}", a.host, a.account_id)
}
fn array(v: &Value) -> Result<&[Value]> {
    v.as_array()
        .filter(|a| a.len() <= 100)
        .map(Vec::as_slice)
        .ok_or(Error::Invalid)
}
fn text(v: &Value) -> Result<String> {
    Ok(v.as_str().ok_or(Error::Invalid)?.into())
}
fn number(v: &Value) -> Result<u32> {
    v["number"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(Error::Invalid)
}
fn optional(v: &Value, a: &str, b: &str) -> Option<String> {
    v.pointer(a)
        .or_else(|| v.pointer(b))?
        .as_str()
        .map(Into::into)
}
fn updated(v: &Value) -> Result<Option<SafeU64>> {
    optional(v, "/updated_at", "/updatedAt")
        .as_deref()
        .and_then(scm::timestamp)
        .map(safe)
        .transpose()
}
fn pull(v: &Value) -> Result<GitHubPullRequestSummary> {
    Ok(GitHubPullRequestSummary {
        number: number(v)?,
        title: text(&v["title"])?,
        state: text(&v["state"])?,
        draft: v["draft"]
            .as_bool()
            .or_else(|| v["isDraft"].as_bool())
            .ok_or(Error::Invalid)?,
        head_ref: optional(v, "/head/ref", "/headRefName"),
        base_ref: optional(v, "/base/ref", "/baseRefName"),
        author_login: optional(v, "/user/login", "/author/login"),
        updated_at_ms: updated(v)?,
    })
}
fn issue(v: &Value) -> Result<GitHubIssueSummary> {
    let labels = v.pointer("/labels/nodes").unwrap_or(&v["labels"]);
    Ok(GitHubIssueSummary {
        number: number(v)?,
        title: text(&v["title"])?,
        state: text(&v["state"])?,
        author_login: optional(v, "/user/login", "/author/login"),
        labels: array(labels)?
            .iter()
            .map(|l| text(l.get("name").unwrap_or(l)))
            .collect::<Result<_>>()?,
        updated_at_ms: updated(v)?,
    })
}
fn checks(v: &Value) -> Result<Vec<GitHubCheckRunSummary>> {
    use core::CheckRunStatus as S;
    let rows = array(&v["check_runs"])?
        .iter()
        .map(|r| {
            let start = r["started_at"]
                .as_str()
                .and_then(scm::timestamp)
                .unwrap_or_default();
            scm::check_entry(r, start).map_err(|_| Error::Invalid)
        })
        .collect::<Result<Vec<_>>>()?;
    scm::rank_check_entries(rows)
        .into_iter()
        .map(|entry| {
            let r = entry.sample;
            Ok(GitHubCheckRunSummary {
                run_id: safe(r.run_id)?,
                pipeline_id: r.pipeline_id,
                trigger_event: r.trigger_event,
                check_name: r.check_name,
                attempt: r.attempt,
                started_at_ms: safe(r.started_at.as_u64())?,
                status: match r.status {
                    S::Cancelled => CheckRunStatus::Cancelled,
                    S::Superseded => CheckRunStatus::Superseded,
                    S::Queued => CheckRunStatus::Queued,
                    S::InProgress => CheckRunStatus::InProgress,
                    S::Completed => CheckRunStatus::Completed,
                },
                conclusion: entry.conclusion,
            })
        })
        .collect()
}

/// Byte-aligned approval binding for `CommandRequest::CreateGitHubPullRequest`
/// (exact mirror of `crates/hex-desktop/src/approval.rs::inspect_w34a`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::transport::wire) struct PrApprovalBinding {
    pub target: String,
    pub expected: String,
    pub resource: [u8; 32],
    pub decision: [u8; 32],
}

pub(in crate::transport::wire) fn pr_approval_binding(
    workspace_scope_id: &WorkspaceScopeId,
    worktree_id: &WorktreeId,
    remote: &GitRemoteInfo,
    tree: &WorktreeSummary,
    input: &CreatePullRequestInput<'_>,
) -> Result<PrApprovalBinding> {
    let resource = receipts::digest(&(
        "CreateGitHubPullRequest",
        workspace_scope_id,
        worktree_id,
        &remote.host,
        &remote.owner,
        &remote.repo,
        &tree.branch_name,
        &tree.head_oid,
    ))?;
    let decision = receipts::digest(&(
        "CreateGitHubPullRequest",
        workspace_scope_id,
        worktree_id,
        input.title,
        input.body,
        input.base_branch,
        input.draft,
    ))?;
    Ok(PrApprovalBinding {
        target: worktree_id.as_str().to_owned(),
        expected: hex_core::ContentDigest::from_bytes(resource).to_hex(),
        resource,
        decision,
    })
}

/// Handles `QueryRequest::ResolveWorkspaceGitRemote` for B4 wiring (`P0-8`).
pub(in crate::transport::wire) fn resolve_workspace_git_remote(
    k: &Kernel,
    s: &Session,
    workspace_scope_id: WorkspaceScopeId,
) -> Result<R> {
    k.owner(s, None, Some(workspace_scope_id.clone()))?;
    let path = k.directory(&workspace_scope_id)?;
    let remote = scm::resolve_origin_remote(&path)?;
    Ok(R::WorkspaceGitRemote {
        workspace_scope_id,
        remote,
    })
}

/// Handles `QueryRequest::FetchGitHubFailedCheckLogs` via the host GitHub bridge (`P0-8`).
pub(in crate::transport::wire) fn fetch_failed_check_logs(
    k: &Kernel,
    s: &Session,
    q: Q,
) -> Result<R> {
    k.gate.application(s)?;
    k.host.github.as_ref().ok_or(Error::Denied)?(q)
}

fn consume_stored_pr_receipt(
    db: &Connection,
    receipt_id: &ApprovalReceiptId,
    app: uuid::Uuid,
    epoch: SafeU64,
    binding: &PrApprovalBinding,
) -> Result<()> {
    let raw: String = db
        .query_row(
            "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
            params![KIND_PR_APPROVAL_RECEIPT, receipt_id.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Denied)?;
    let stored: StoredPrApprovalReceipt = decode(raw)?;
    require(
        stored.app == app
            && stored.epoch == epoch
            && stored.expires_at_ms > now()?
            && stored.target == binding.target
            && stored.expected == binding.expected
            && stored.resource == binding.resource
            && stored.decision == binding.decision,
    )?;
    let deleted = db.execute(
        "DELETE FROM wire_records WHERE kind=?1 AND id=?2",
        params![KIND_PR_APPROVAL_RECEIPT, receipt_id.as_str()],
    )?;
    require(deleted == 1)?;
    Ok(())
}

struct CreatePrDispatchEnv<'a> {
    fetch: Option<&'a Fetch>,
    worktrees: Vec<WorktreeSummary>,
    repo_dir: &'a std::path::Path,
}

/// Authoritative command dispatch for `CommandRequest::CreateGitHubPullRequest` (`P0-8`,
/// `INV-ADE-02`): validates receipt presence, live bridge, inputs, active worktree, authoritative
/// origin remote, and matching allowlisted account BEFORE consuming the one-time receipt.
fn dispatch_create_pull_request_command(
    env: CreatePrDispatchEnv<'_>,
    consume_receipt: impl FnOnce(ApprovalReceiptId, PrApprovalBinding, C) -> Result<()>,
    c: C,
) -> Result<A> {
    let C::CreateGitHubPullRequest {
        ref workspace_scope_id,
        ref worktree_id,
        ref title,
        ref body,
        ref base_branch,
        draft,
        ref host_approval_receipt_id,
    } = c
    else {
        return Err(Error::Invalid);
    };
    let receipt = host_approval_receipt_id.as_ref().ok_or(Error::Denied)?;
    let fetch = env.fetch.ok_or(Error::Denied)?;
    let bridge = lookup_bridge(fetch).ok_or(Error::Denied)?;
    valid(
        !title.trim().is_empty()
            && title.len() <= MAX_GITHUB_PR_TITLE_BYTES
            && body.len() <= MAX_GITHUB_PR_BODY_BYTES
            && !base_branch.trim().is_empty(),
    )?;
    clean(title)?;
    clean(base_branch)?;
    hex_core::SecretRedactor::new()
        .inspect(body)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    let tree = env
        .worktrees
        .into_iter()
        .find(|w| &w.worktree_id == worktree_id && &w.workspace_scope_id == workspace_scope_id)
        .ok_or(Error::Denied)?;
    if tree.lifecycle != WorktreeLifecycle::Active
        || tree.head_oid.is_none()
        || tree.branch_name == *base_branch
    {
        return Err(Error::Denied);
    }
    let remote = scm::resolve_origin_remote(env.repo_dir)?.ok_or(Error::Denied)?;
    let repository = format!("{}/{}", remote.owner, remote.repo);
    // Validate matching allowlisted account and AccountScope BEFORE consuming any receipt.
    let account_scope = bridge
        .resolve_account(tree.account_scope.as_ref(), &remote.host, &repository)
        .ok_or(Error::Denied)?;
    let scope = core::AccountScope::new(&account_scope.host, &account_scope.account_id)
        .map_err(|_| Error::Invalid)?;
    let pr_input = CreatePullRequestInput {
        title,
        body,
        head_branch: &tree.branch_name,
        base_branch,
        draft,
    };
    let binding = pr_approval_binding(workspace_scope_id, worktree_id, &remote, &tree, &pr_input)?;
    require(
        binding.target == worktree_id.as_str()
            && !binding.expected.is_empty()
            && binding.resource != [0u8; 32]
            && binding.decision != [0u8; 32],
    )?;
    consume_receipt(receipt.clone(), binding, c.clone())?;
    let created = bridge.create_pull_request(&scope, &repository, pr_input)?;
    Ok(A::GitHubPullRequestCreated {
        workspace_scope_id: workspace_scope_id.clone(),
        worktree_id: worktree_id.clone(),
        repository,
        pr_number: safe(created.number)?,
        url: created.html_url,
        head_ref: created.head_ref,
        base_ref: created.base_ref,
        draft: created.draft,
        created_at_ms: now()?,
    })
}

/// Handles `CommandRequest::CreateGitHubPullRequest` using the host's injected GitHub bridge
/// (`P0-8`, `INV-ADE-02`). Validates matching allowlisted account & live HTTP sender BEFORE
/// consuming the one-time human approval receipt (fail-closed, 0 HTTP calls on rejection).
pub(in crate::transport::wire) fn create_pull_request_command(
    k: &Kernel,
    s: &Session,
    c: C,
) -> Result<A> {
    let C::CreateGitHubPullRequest {
        ref workspace_scope_id,
        ref host_approval_receipt_id,
        ..
    } = c
    else {
        return Err(Error::Invalid);
    };
    let receipt = host_approval_receipt_id.as_ref().ok_or(Error::Denied)?;
    let R::WorktreeList { worktrees, .. } = k.worktree_list(s, workspace_scope_id.clone())? else {
        return Err(Error::Denied);
    };
    let path = k.directory(workspace_scope_id)?;
    let app = k.gate.application(s)?;
    let epoch = k.epoch;
    let grant = match k.take_grant(s, receipt) {
        Ok(g) => Some(g),
        Err(Error::Denied) => None,
        Err(e) => return Err(e),
    };
    dispatch_create_pull_request_command(
        CreatePrDispatchEnv {
            fetch: k.host.github.as_ref(),
            worktrees,
            repo_dir: &path,
        },
        move |receipt_owned, binding_for_tx, cmd_for_grant| {
            k.store.db.write(move |db| {
                if let Some(g) = grant {
                    g.consume(db, &cmd_for_grant)
                } else {
                    consume_stored_pr_receipt(db, &receipt_owned, app, epoch, &binding_for_tx)
                }
            })
        },
        c,
    )
}

impl HostServices {
    /// Mints a host-trusted one-time `CreateGitHubPullRequest` approval receipt bound to exact
    /// `(app, epoch, resource_digest, decision_digest)` inside `wire_records` (`INV-ADE-02`).
    pub fn mint_pr_approval_receipt_in_db(
        db: &Connection,
        app: uuid::Uuid,
        epoch: SafeU64,
        remote: &GitRemoteInfo,
        tree: &WorktreeSummary,
        input: &CreatePullRequestInput<'_>,
    ) -> Result<ApprovalReceiptId> {
        let binding = pr_approval_binding(
            &tree.workspace_scope_id,
            &tree.worktree_id,
            remote,
            tree,
            input,
        )?;
        let receipt_id = ApprovalReceiptId::new(fresh());
        let stored = StoredPrApprovalReceipt {
            app,
            epoch,
            target: binding.target,
            expected: binding.expected,
            resource: binding.resource,
            decision: binding.decision,
            expires_at_ms: SafeU64::new(now()?.get().saturating_add(60_000))
                .map_err(|_| Error::Invalid)?,
        };
        db.execute(
            "INSERT INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
            params![
                KIND_PR_APPROVAL_RECEIPT,
                receipt_id.as_str(),
                json(&stored)?
            ],
        )?;
        Ok(receipt_id)
    }

    /// Dispatches `CommandRequest::CreateGitHubPullRequest` directly through the authoritative
    /// daemon command handler with the injected GitHub HTTP bridge (`P0-8`, `INV-ADE-02`).
    pub fn execute_create_github_pull_request_command(
        &self,
        db: &mut Connection,
        worktrees: Vec<WorktreeSummary>,
        repo_dir: &std::path::Path,
        auth: (uuid::Uuid, SafeU64),
        command: C,
    ) -> Result<A> {
        let (app, epoch) = auth;
        dispatch_create_pull_request_command(
            CreatePrDispatchEnv {
                fetch: self.github.as_ref(),
                worktrees,
                repo_dir,
            },
            |receipt_owned, binding_for_tx, _cmd| {
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                consume_stored_pr_receipt(&tx, &receipt_owned, app, epoch, &binding_for_tx)?;
                tx.commit()?;
                Ok(())
            },
            command,
        )
    }
}

/// Handles `CommandRequest::WatchGitHubPullRequest` (`P0-8`, `INV-ADE-28`, `INV-ADE-29`).
/// Fetches the authoritative numeric repository ID via the host's injected GitHub bridge
/// sharing the same `ScopedQuotaGate` rather than hashing the repository name.
pub(in crate::transport::wire) fn watch_pull_request(k: &Kernel, s: &Session, c: C) -> Result<A> {
    let C::WatchGitHubPullRequest {
        session_id,
        account_scope,
        repository,
        pr_number,
        auto_fix_max_attempts,
    } = c
    else {
        return Err(Error::Invalid);
    };
    valid(pr_number.get() > 0 && auto_fix_max_attempts <= MAX_GITHUB_AUTO_FIX_ATTEMPTS)?;
    clean(&repository)?;
    let fetch = k.host.github.as_ref().ok_or(Error::Denied)?;
    let bridge = lookup_bridge(fetch).ok_or(Error::Denied)?;
    require(bridge.is_allowed(&account_scope, &repository))?;
    let sid = session_id.clone();
    let scope_id = k.store.db.call(move |db| {
        let summary = SessionSummary::get(db, &sid)?;
        require(!summary.archived)?;
        summary.workspace.scope_id().cloned().ok_or(Error::Denied)
    })?;
    k.owner(s, Some(session_id.clone()), Some(scope_id.clone()))?;
    let path = k.directory(&scope_id)?;
    let remote = scm::resolve_origin_remote(&path)?.ok_or(Error::Denied)?;
    let expected_repo = format!("{}/{}", remote.owner, remote.repo);
    if expected_repo != repository || !scm::hosts_compatible(&account_scope.host, &remote.host) {
        return Err(Error::Denied);
    }
    let scope = core::AccountScope::new(&account_scope.host, &account_scope.account_id)
        .map_err(|_| Error::Invalid)?;
    let repo_id = bridge.fetch_repository_id(&scope, &expected_repo)?;
    let ts = now()?.get();
    let req = RegisterPrWatchRequest {
        session_id: session_id.clone(),
        account_scope: account_scope.clone(),
        remote,
        repository_id: repo_id,
        pr_number: pr_number.get(),
        auto_fix_max_attempts,
        now_ms: ts,
    };
    let binding = k.store.db.write(move |db| register_watch_in_tx(db, req))?;
    Ok(A::GitHubPullRequestWatched {
        session_id,
        account_scope: binding.account_scope,
        repository: binding.repository,
        pr_number,
        auto_fix_max_attempts: binding.auto_fix_max_attempts,
        watch_generation: safe(binding.watch_generation)?,
        watched_at_ms: safe(binding.updated_at_ms)?,
    })
}

#[cfg(test)]
mod ade_p0_tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn pr_approval_binding_matches_desktop_digest_format() -> TestResult {
        let ws = WorkspaceScopeId::new(format!("git-{}", "c".repeat(64)));
        let wt = WorktreeId::new(fresh());
        let remote = GitRemoteInfo {
            host: "github.com".into(),
            owner: "acme".into(),
            repo: "rocket".into(),
            remote_name: "origin".into(),
        };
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
            account_scope: None,
        };
        let input = CreatePullRequestInput {
            title: "Add ADE P0",
            body: "Detailed summary",
            head_branch: "feat/ade-p0",
            base_branch: "main",
            draft: true,
        };
        let binding = pr_approval_binding(&ws, &wt, &remote, &tree, &input)?;
        let expected_resource = receipts::digest(&(
            "CreateGitHubPullRequest",
            &ws,
            &wt,
            &remote.host,
            &remote.owner,
            &remote.repo,
            &tree.branch_name,
            &tree.head_oid,
        ))?;
        let expected_decision = receipts::digest(&(
            "CreateGitHubPullRequest",
            &ws,
            &wt,
            input.title,
            input.body,
            input.base_branch,
            input.draft,
        ))?;
        assert_eq!(binding.target, wt.as_str());
        assert_eq!(
            binding.expected,
            hex_core::ContentDigest::from_bytes(expected_resource).to_hex()
        );
        assert_eq!(binding.resource, expected_resource);
        assert_eq!(binding.decision, expected_decision);
        Ok(())
    }

    #[test]
    fn live_github_bridge_checks_account_before_receipt_and_counts_http_calls() -> TestResult {
        use std::sync::atomic::AtomicUsize;

        struct CountingPrHttp {
            pr_calls: Arc<AtomicUsize>,
            repo_calls: Arc<AtomicUsize>,
        }
        impl Http for CountingPrHttp {
            async fn send(
                &self,
                req: crate::scm::HttpRequest,
            ) -> crate::scm::ApiResult<crate::scm::HttpResponse> {
                if req.method == "POST" && req.path.ends_with("/pulls") {
                    self.pr_calls.fetch_add(1, Ordering::SeqCst);
                    return Ok(crate::scm::HttpResponse {
                        status: 201,
                        headers: vec![
                            ("X-RateLimit-Limit".into(), "5000".into()),
                            ("X-RateLimit-Remaining".into(), "4999".into()),
                            ("X-RateLimit-Reset".into(), "4000000000".into()),
                        ],
                        body: serde_json::json!({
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
                if req.method == "GET" && req.path == "/repos/acme/rocket" {
                    self.repo_calls.fetch_add(1, Ordering::SeqCst);
                    return Ok(crate::scm::HttpResponse {
                        status: 200,
                        headers: vec![
                            ("ETag".into(), "\"repo-77\"".into()),
                            ("X-RateLimit-Limit".into(), "5000".into()),
                            ("X-RateLimit-Remaining".into(), "4998".into()),
                            ("X-RateLimit-Reset".into(), "4000000000".into()),
                        ],
                        body: serde_json::json!({ "id": 987_654_321u64 })
                            .to_string()
                            .into_bytes(),
                    });
                }
                Err(ApiError::Status(404))
            }
        }

        let pr_calls = Arc::new(AtomicUsize::new(0));
        let repo_calls = Arc::new(AtomicUsize::new(0));
        let acct = ScmAccountScope {
            host: "github.com".into(),
            account_id: "alice".into(),
        };
        let host = HostServices::default().with_github(
            vec![(acct.clone(), "acme/rocket".into())],
            CountingPrHttp {
                pr_calls: pr_calls.clone(),
                repo_calls: repo_calls.clone(),
            },
        );
        let fetch = host.github.as_ref().ok_or("missing github fetch")?;
        let bridge = lookup_bridge(fetch).ok_or("missing bridge")?;

        // Account resolution fails closed on unknown repo/host before touching any receipt.
        assert!(
            bridge
                .resolve_account(None, "github.com", "other/repo")
                .is_none()
        );
        assert!(
            bridge
                .resolve_account(None, "ghe.local", "acme/rocket")
                .is_none()
        );
        assert_eq!(
            bridge.resolve_account(None, "github.com", "acme/rocket"),
            Some(acct.clone())
        );

        let tmp = tempfile::tempdir_in("/tmp")?;
        let repo_dir = tmp.path().canonicalize()?.join("rocket");
        std::fs::create_dir_all(&repo_dir)?;
        let run_git = |args: &[&str]| -> TestResult {
            let status = std::process::Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(&repo_dir)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .status()?;
            if !status.success() {
                return Err(format!("git {args:?} failed").into());
            }
            Ok(())
        };
        run_git(&["init", "-q", "-b", "main"])?;
        run_git(&["remote", "add", "origin", "git@github.com:acme/rocket.git"])?;

        let mut db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE wire_records(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));",
        )?;
        let ws = WorkspaceScopeId::new(format!("git-{}", "d".repeat(64)));
        let wt = WorktreeId::new(fresh());
        let remote = scm::resolve_origin_remote(&repo_dir)?.ok_or("missing remote")?;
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
            account_scope: Some(acct.clone()),
        };
        let input = CreatePullRequestInput {
            title: "Ship R2",
            body: "Verified summary",
            head_branch: "feat/ade-p0",
            base_branch: "main",
            draft: true,
        };
        let app = uuid::Uuid::now_v7();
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

        // Call 1 (missing receipt) via real CreateGitHubPullRequest command -> Denied, POST == 0.
        assert!(matches!(
            host.execute_create_github_pull_request_command(
                &mut db,
                vec![tree.clone()],
                &repo_dir,
                (app, epoch),
                mk_cmd(None),
            ),
            Err(Error::Denied)
        ));
        assert_eq!(pr_calls.load(Ordering::SeqCst), 0);

        // Call 2 (valid one-time receipt) via real command -> GitHubPullRequestCreated, POST == 1.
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
        assert_eq!(pr_calls.load(Ordering::SeqCst), 1);

        // Call 3 (replay exact same receipt) via real command -> Denied, POST == 1 (0 new calls).
        assert!(matches!(
            host.execute_create_github_pull_request_command(
                &mut db,
                vec![tree],
                &repo_dir,
                (app, epoch),
                mk_cmd(Some(receipt_id)),
            ),
            Err(Error::Denied)
        ));
        assert_eq!(pr_calls.load(Ordering::SeqCst), 1);

        // Authoritative repository_id resolved via GET /repos/acme/rocket (never name-hashed).
        let scope = core::AccountScope::new(&acct.host, &acct.account_id).map_err(|_| "scope")?;
        let repo_id = bridge.fetch_repository_id(&scope, "acme/rocket")?;
        assert_eq!(repo_id, 987_654_321);
        assert_eq!(repo_calls.load(Ordering::SeqCst), 1);

        // Dropping HostServices auto-unregisters the bridge entry (0 leak).
        let key = std::ptr::from_ref(fetch.as_ref()).cast::<()>().addr();
        drop(bridge);
        drop(host);
        assert!(bridges().lock().map_err(|_| "lock")?.get(&key).is_none());
        Ok(())
    }
}
