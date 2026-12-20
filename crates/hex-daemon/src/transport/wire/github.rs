//! The host supplies both the account allowlist and the final HTTP hop.
//! Projection returns only the typed fields and never echoes response bodies.
use super::*;
use crate::scm::{self, ApiError, GitHub, Http, Query, SourceControlProvider};
use hex_core::scm_worktree as core;
use serde_json::Value;
use std::{
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker},
};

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
        let api = Mutex::new(GitHub::new(http));
        let mut host = self;
        host.github = Some(Box::new(move |req| {
            let Q::FetchGitHubSummary {
                account_scope,
                repository,
                query,
                priority,
            } = req
            else {
                return Err(Error::Invalid);
            };
            if !allowed
                .iter()
                .any(|(a, r)| a == &account_scope && r == &repository)
            {
                return Err(Error::Denied);
            }
            let scope = core::AccountScope::new(&account_scope.host, &account_scope.account_id)
                .map_err(|_| Error::Invalid)?;
            if scope.host() != account_scope.host || scope.account_id() != account_scope.account_id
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
            let data = wait(api.fetch(&scope, &repository, q, priority))?.map_err(|e| match e {
                ApiError::Quota(_) => Error::Rpc(ErrorCode::QuotaExhausted),
                ApiError::Malformed => Error::Invalid,
                _ => Error::Exhausted,
            })?;
            let (hit, next) = api.page;
            let quota = api
                .quota(&scope)
                .map(|v| -> Result<_> {
                    Ok(ScmQuotaReserveSnapshot {
                        limit: v.limit,
                        remaining: v.remaining,
                        remaining_percent: 100.0 * v.remaining as f32 / v.limit.max(1) as f32,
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
                    page.pull_requests = array(&data)?.iter().map(pull).collect::<Result<_>>()?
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
        }));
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
            scm::check_sample(r, start).map_err(|_| Error::Invalid)
        })
        .collect::<Result<Vec<_>>>()?;
    scm::rank_checks(rows)
        .into_iter()
        .map(|r| {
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
                conclusion: None,
            })
        })
        .collect()
}
