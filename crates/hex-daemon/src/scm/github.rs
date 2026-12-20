//! HTTP transport owns TLS, origin allowlisting and credential resolution.
//! The account travels with every request, including conditional requests.
use hex_core::{BasisPoints, LogicalTime, SecretRedactor, scm_worktree::*};
use hex_protocol::{
    CheckRunConclusion, CheckRunStatus as WireCheckRunStatus, MAX_GITHUB_CHECK_LOG_BYTES,
    MAX_GITHUB_PR_BODY_BYTES, MAX_GITHUB_PR_TITLE_BYTES,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    time::{SystemTime, UNIX_EPOCH},
};
#[derive(thiserror::Error, Debug)]
pub enum ApiError {
    #[error("transport")]
    Io(#[from] std::io::Error),
    #[error("HTTP {0}")]
    Status(u16),
    #[error("GraphQL errors")]
    Graphql,
    #[error("invalid SCM request or response")]
    Malformed,
    #[error("quota denied")]
    Quota(QuotaDenyReason),
}
pub type ApiResult<T> = Result<T, ApiError>;
pub struct HttpRequest {
    pub scope: AccountScope,
    pub method: &'static str,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}
pub trait Http: Sync {
    fn send(&self, request: HttpRequest) -> impl Future<Output = ApiResult<HttpResponse>> + Send;
}
#[derive(Clone)]
pub enum Query {
    Pulls { page: u32 },
    Issues { page: u32 },
    Checks { commit: String, page: u32 },
    Batch { number: u32 },
}
pub trait SourceControlProvider {
    fn fetch(
        &mut self,
        scope: &AccountScope,
        repo: &str,
        query: Query,
        priority: RequestPriority,
    ) -> impl Future<Output = ApiResult<Value>> + Send;
}
type CacheKey = (AccountScope, &'static str, String, String, String);
pub struct GitHub<T> {
    http: T,
    quota_gate: ScopedQuotaGate,
    cache: BTreeMap<CacheKey, (String, Value, bool)>,
    pub(crate) page: (bool, bool),
}

/// Deduplicated check run paired with its 9-state [`CheckRunConclusion`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRunEntry {
    pub sample: CheckRunSample,
    pub conclusion: Option<CheckRunConclusion>,
}

/// Input parameters for creating a GitHub pull request (`P0-8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreatePullRequestInput<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub head_branch: &'a str,
    pub base_branch: &'a str,
    pub draft: bool,
}

/// Confirmed pull request summary returned by GitHub REST API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedPullRequest {
    pub number: u64,
    pub html_url: String,
    pub head_ref: String,
    pub base_ref: String,
    pub draft: bool,
}

/// Redacted, length-bounded excerpt of a failed GitHub check run log (`<= 16 KiB`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedCheckLogExcerpt {
    pub log_excerpt: String,
    pub truncated: bool,
    pub redacted: bool,
}

/// Maps GitHub's `conclusion` string across all 9 [`CheckRunConclusion`] states (`P0-8`, `INV-ADE-28`).
///
/// A completed run with an absent or unrecognized conclusion maps to [`CheckRunConclusion::Unknown`]
/// so it is never flattened into a green success state.
#[must_use]
pub fn parse_check_run_conclusion(
    raw: Option<&str>,
    completed: bool,
) -> Option<CheckRunConclusion> {
    match raw.map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("success") => Some(CheckRunConclusion::Success),
        Some(s) if s.eq_ignore_ascii_case("failure") => Some(CheckRunConclusion::Failure),
        Some(s) if s.eq_ignore_ascii_case("neutral") => Some(CheckRunConclusion::Neutral),
        Some(s) if s.eq_ignore_ascii_case("cancelled") => Some(CheckRunConclusion::Cancelled),
        Some(s) if s.eq_ignore_ascii_case("timed_out") => Some(CheckRunConclusion::TimedOut),
        Some(s) if s.eq_ignore_ascii_case("action_required") => {
            Some(CheckRunConclusion::ActionRequired)
        }
        Some(s) if s.eq_ignore_ascii_case("skipped") => Some(CheckRunConclusion::Skipped),
        Some(s) if s.eq_ignore_ascii_case("stale") => Some(CheckRunConclusion::Stale),
        Some(_) => Some(CheckRunConclusion::Unknown),
        None if completed => Some(CheckRunConclusion::Unknown),
        None => None,
    }
}

/// Returns `true` ONLY when a check run is completed with explicit [`CheckRunConclusion::Success`].
#[must_use]
pub const fn is_check_run_green(
    status: WireCheckRunStatus,
    conclusion: Option<CheckRunConclusion>,
) -> bool {
    matches!(
        (status, conclusion),
        (
            WireCheckRunStatus::Completed,
            Some(CheckRunConclusion::Success)
        )
    )
}

fn parse_retry_after_secs(r: &HttpResponse) -> Option<u64> {
    r.header("Retry-After")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&s| s > 0)
}

fn resource_for(r: &HttpResponse, default_resource: &str) -> String {
    r.header("X-RateLimit-Resource")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_resource.to_owned())
}
fn slug(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn now() -> ApiResult<LogicalTime> {
    Ok(LogicalTime::new(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ApiError::Malformed)?
            .as_secs(),
    ))
}
impl<T: Http + Send> SourceControlProvider for GitHub<T> {
    async fn fetch(
        &mut self,
        scope: &AccountScope,
        repo: &str,
        query: Query,
        priority: RequestPriority,
    ) -> ApiResult<Value> {
        let (owner, name) = repo.split_once('/').ok_or(ApiError::Malformed)?;
        if !slug(owner) || !slug(name) || !slug(scope.host()) {
            return Err(ApiError::Malformed);
        }
        let default_resource = if matches!(query, Query::Batch { .. }) {
            "graphql"
        } else {
            "core"
        };
        let enterprise = !matches!(scope.host(), "api.github.com" | "github.com");
        let (method, path, body) = match query {
            Query::Batch { number } if number > 0 => {
                let query = "query($owner:String!, $name:String!, $number:Int!) { repository(owner:$owner,name:$name){ pullRequest(number:$number){number title state isDraft updatedAt headRefName baseRefName author{login}} issue(number:$number){number title state updatedAt author{login} labels(first:100){nodes{name}}} } }";
                (
                    "POST",
                    if enterprise {
                        "/api/graphql"
                    } else {
                        "/graphql"
                    }
                    .into(),
                    json!({"query":query,"variables":{"owner":owner,"name":name,"number":number}})
                        .to_string(),
                )
            }
            _ => {
                let (part, page) = match query {
                    Query::Pulls { page } => ("pulls".into(), page),
                    Query::Issues { page } => ("issues".into(), page),
                    Query::Checks { commit, page } if slug(&commit) => {
                        (format!("commits/{commit}/check-runs"), page)
                    }
                    _ => return Err(ApiError::Malformed),
                };
                if page == 0 {
                    return Err(ApiError::Malformed);
                }
                let prefix = if enterprise { "/api/v3" } else { "" };
                (
                    "GET",
                    format!("{prefix}/repos/{repo}/{part}?page={page}&per_page=100"),
                    String::new(),
                )
            }
        };
        let accept = "application/vnd.github+json".to_owned();
        let key = (
            scope.clone(),
            method,
            path.clone(),
            accept.clone(),
            body.clone(),
        );
        let mut headers = vec![
            ("Accept".into(), accept),
            ("User-Agent".into(), "hex-daemon".into()),
        ];
        if method == "POST" {
            headers.push(("Content-Type".into(), "application/json".into()))
        }
        if let Some((etag, _, _)) = self.cache.get(&key) {
            headers.push(("If-None-Match".into(), etag.clone()))
        }
        let r = self
            .send_with_quota(
                scope,
                default_resource,
                priority,
                HttpRequest {
                    scope: scope.clone(),
                    method,
                    path,
                    headers,
                    body,
                },
            )
            .await?;
        if r.status == 304 {
            return self
                .cache
                .get(&key)
                .filter(|(tag, _, _)| r.header("ETag").is_none_or(|v| v == tag))
                .map(|(_, v, next)| {
                    self.page = (true, *next);
                    v.clone()
                })
                .ok_or(ApiError::Status(304));
        }
        if !(200..300).contains(&r.status) {
            return Err(ApiError::Status(r.status));
        }
        if r.body.len() > 4 * 1024 * 1024 {
            return Err(ApiError::Malformed);
        }
        let mut v: Value = serde_json::from_slice(&r.body).map_err(|_| ApiError::Malformed)?;
        if method == "POST" {
            if v.get("errors").is_some() {
                return Err(ApiError::Graphql);
            }
            v = v.get_mut("data").ok_or(ApiError::Malformed)?.take();
        }
        self.page = (
            false,
            r.header("Link").is_some_and(|s| s.contains("rel=\"next\"")),
        );
        self.cache.remove(&key);
        if let Some(etag) = r
            .header("ETag")
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            && r.body.len() <= 65536
        {
            if self.cache.len() >= 256 {
                self.cache.pop_first();
            }
            self.cache
                .insert(key, (etag.into(), v.clone(), self.page.1));
        }
        Ok(v)
    }
}
impl<T: Http + Send> GitHub<T> {
    pub fn new(http: T) -> Self {
        Self {
            http,
            quota_gate: ScopedQuotaGate::default(),
            cache: Default::default(),
            page: (false, false),
        }
    }
    pub fn quota(&self, s: &AccountScope) -> Option<AccountQuotaSnapshot> {
        self.quota_gate
            .snapshot(s, "core")
            .or_else(|| self.quota_gate.snapshot(s, "graphql"))
    }
    pub fn quota_for_resource(
        &self,
        s: &AccountScope,
        resource: &str,
    ) -> Option<AccountQuotaSnapshot> {
        self.quota_gate.snapshot(s, resource)
    }
    pub fn quota_gate(&self) -> &ScopedQuotaGate {
        &self.quota_gate
    }
    pub fn quota_gate_mut(&mut self) -> &mut ScopedQuotaGate {
        &mut self.quota_gate
    }
    /// Resolves the authoritative numeric GitHub repository ID via `GET /repos/{owner}/{repo}`
    /// sharing the same [`ScopedQuotaGate`] and conditional ETag cache (`INV-ADE-28`, `INV-ADE-29`).
    pub async fn fetch_repository_id(
        &mut self,
        scope: &AccountScope,
        repo: &str,
        priority: RequestPriority,
    ) -> ApiResult<u64> {
        let (owner, name) = repo.split_once('/').ok_or(ApiError::Malformed)?;
        if !slug(owner) || !slug(name) || !slug(scope.host()) {
            return Err(ApiError::Malformed);
        }
        let enterprise = !matches!(scope.host(), "api.github.com" | "github.com");
        let prefix = if enterprise { "/api/v3" } else { "" };
        let path = format!("{prefix}/repos/{repo}");
        let accept = "application/vnd.github+json".to_owned();
        let key = (
            scope.clone(),
            "GET",
            path.clone(),
            accept.clone(),
            String::new(),
        );
        let mut headers = vec![
            ("Accept".into(), accept),
            ("User-Agent".into(), "hex-daemon".into()),
        ];
        if let Some((etag, _, _)) = self.cache.get(&key) {
            headers.push(("If-None-Match".into(), etag.clone()));
        }
        let r = self
            .send_with_quota(
                scope,
                "core",
                priority,
                HttpRequest {
                    scope: scope.clone(),
                    method: "GET",
                    path,
                    headers,
                    body: String::new(),
                },
            )
            .await?;
        if r.status == 304 {
            let cached = self
                .cache
                .get(&key)
                .filter(|(tag, _, _)| r.header("ETag").is_none_or(|v| v == tag))
                .map(|(_, v, _)| v.clone())
                .ok_or(ApiError::Status(304))?;
            return cached["id"]
                .as_u64()
                .filter(|&id| id > 0)
                .ok_or(ApiError::Malformed);
        }
        if !(200..300).contains(&r.status) {
            return Err(ApiError::Status(r.status));
        }
        if r.body.len() > 4 * 1024 * 1024 {
            return Err(ApiError::Malformed);
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|_| ApiError::Malformed)?;
        let repo_id = v["id"]
            .as_u64()
            .filter(|&id| id > 0)
            .ok_or(ApiError::Malformed)?;
        self.cache.remove(&key);
        if let Some(etag) = r
            .header("ETag")
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            && r.body.len() <= 65536
        {
            if self.cache.len() >= 256 {
                self.cache.pop_first();
            }
            self.cache.insert(key, (etag.into(), v, false));
        }
        Ok(repo_id)
    }
    async fn send_with_quota(
        &mut self,
        scope: &AccountScope,
        default_resource: &str,
        priority: RequestPriority,
        request: HttpRequest,
    ) -> ApiResult<HttpResponse> {
        let current = now()?;
        let reservation = self
            .quota_gate
            .try_reserve(scope, default_resource, priority, current)
            .map_err(ApiError::Quota)?;
        let resp = match self.http.send(request).await {
            Ok(r) => r,
            Err(err) => {
                self.quota_gate.settle(
                    reservation,
                    QuotaSettlement::Aborted,
                    now().unwrap_or(current),
                );
                return Err(err);
            }
        };
        let settled_at = now()?;
        let server_res = resource_for(&resp, default_resource);
        let parsed_quota = match (
            resp.header("X-RateLimit-Limit")
                .and_then(|n| n.parse::<u32>().ok()),
            resp.header("X-RateLimit-Remaining")
                .and_then(|n| n.parse::<u32>().ok()),
            resp.header("X-RateLimit-Reset")
                .and_then(|n| n.parse::<u64>().ok()),
        ) {
            (Some(limit), Some(remaining), Some(reset)) => {
                Some((limit, remaining, LogicalTime::new(reset)))
            }
            _ => None,
        };
        if resp.status == 304 {
            let retry_after_secs = parse_retry_after_secs(&resp);
            self.quota_gate.settle(
                reservation,
                QuotaSettlement::NotModified304 { retry_after_secs },
                settled_at,
            );
        } else if resp.status == 429
            || (resp.status == 403
                && (resp.header("Retry-After").is_some()
                    || resp
                        .header("X-RateLimit-Remaining")
                        .and_then(|n| n.parse::<u32>().ok())
                        == Some(0)))
        {
            if let Some((limit, remaining, reset_at)) = parsed_quota {
                self.quota_gate.record_server_quota(
                    scope.clone(),
                    &server_res,
                    limit,
                    remaining,
                    reset_at,
                    settled_at,
                );
            }
            let retry_after_secs = parse_retry_after_secs(&resp);
            let reset_at = resp
                .header("X-RateLimit-Reset")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(LogicalTime::new);
            self.quota_gate.settle(
                reservation,
                QuotaSettlement::RateLimited {
                    retry_after_secs,
                    reset_at,
                },
                settled_at,
            );
        } else if let Some((limit, remaining, reset_at)) = parsed_quota {
            self.quota_gate.settle(
                reservation,
                QuotaSettlement::ServerQuota {
                    limit,
                    remaining,
                    reset_at,
                },
                settled_at,
            );
            if server_res != default_resource {
                self.quota_gate.record_server_quota(
                    scope.clone(),
                    &server_res,
                    limit,
                    remaining,
                    reset_at,
                    settled_at,
                );
            }
        } else {
            self.quota_gate.settle(
                reservation,
                QuotaSettlement::Consumed { cost: 1 },
                settled_at,
            );
        }
        Ok(resp)
    }
    pub async fn checks_with_conclusions(
        &mut self,
        s: &AccountScope,
        repo: &str,
        commit: &str,
        priority: RequestPriority,
    ) -> ApiResult<Vec<CheckRunEntry>> {
        let mut runs = vec![];
        for page in 1..=32 {
            let v = self
                .fetch(
                    s,
                    repo,
                    Query::Checks {
                        commit: commit.into(),
                        page,
                    },
                    priority,
                )
                .await?;
            let rows = v["check_runs"].as_array().ok_or(ApiError::Malformed)?;
            for row in rows {
                let started = row["started_at"]
                    .as_str()
                    .and_then(timestamp)
                    .unwrap_or_default();
                runs.push(check_entry(row, started)?);
            }
            if rows.len() < 100
                || v["total_count"]
                    .as_u64()
                    .is_some_and(|n| n <= runs.len() as u64)
            {
                return Ok(rank_check_entries(runs));
            }
        }
        Err(ApiError::Malformed)
    }
    /// Polls PR check runs sharing this client's [`ScopedQuotaGate`], treating `304 Not Modified`
    /// as zero-attempt, zero-wake, and committing events before dispatching wakes (`INV-ADE-28`).
    pub async fn poll_watch_check_runs(
        &mut self,
        db: &mut rusqlite::Connection,
        scheduler: &mut hex_core::TriggerScheduler,
        watch_id: &str,
        head_sha: &str,
        head_ordinal: u64,
        now_ms: u64,
    ) -> crate::Result<Vec<crate::scm::pr_watch::WatchEventOutcome>> {
        use crate::scm::pr_watch::{
            PrWatchEvent, WatchEventOutcome, ingest_watch_event_and_dispatch, load_watch,
        };
        let Some(binding) = load_watch(db, watch_id)? else {
            return Err(crate::Error::Denied);
        };
        if binding.cancelled {
            return Ok(vec![WatchEventOutcome::IgnoredCancelled]);
        }
        let scope = AccountScope::new(
            &binding.account_scope.host,
            &binding.account_scope.account_id,
        )
        .map_err(|_| crate::Error::Invalid)?;
        let entries = self
            .checks_with_conclusions(
                &scope,
                &binding.repository,
                head_sha,
                RequestPriority::BackgroundPoll,
            )
            .await
            .map_err(|e| match e {
                ApiError::Quota(_) => crate::Error::Rpc(hex_protocol::ErrorCode::QuotaExhausted),
                ApiError::Malformed => crate::Error::Invalid,
                _ => crate::Error::Exhausted,
            })?;
        if self.page.0 {
            return Ok(Vec::new());
        }
        let mut outcomes = Vec::with_capacity(entries.len());
        for entry in entries {
            let status = match entry.sample.status {
                CheckRunStatus::Queued => WireCheckRunStatus::Queued,
                CheckRunStatus::InProgress => WireCheckRunStatus::InProgress,
                CheckRunStatus::Completed => WireCheckRunStatus::Completed,
                CheckRunStatus::Cancelled => WireCheckRunStatus::Cancelled,
                CheckRunStatus::Superseded => WireCheckRunStatus::Superseded,
            };
            let event = PrWatchEvent {
                watch_id: binding.watch_id.clone(),
                watch_generation: binding.watch_generation,
                repository_id: binding.repository_id,
                pr_number: binding.pr_number,
                head_sha: head_sha.to_owned(),
                head_ordinal,
                event_type: "check_run".into(),
                stable_event_version: format!(
                    "{}:{}:{:?}:{:?}",
                    entry.sample.run_id, entry.sample.attempt, status, entry.conclusion
                ),
                check_status: status,
                check_conclusion: entry.conclusion,
                now_ms,
            };
            outcomes.push(ingest_watch_event_and_dispatch(db, scheduler, &event)?);
        }
        Ok(outcomes)
    }
    pub async fn create_pull_request(
        &mut self,
        scope: &AccountScope,
        repo: &str,
        input: CreatePullRequestInput<'_>,
    ) -> ApiResult<CreatedPullRequest> {
        let (owner, name) = repo.split_once('/').ok_or(ApiError::Malformed)?;
        if !slug(owner)
            || !slug(name)
            || !slug(scope.host())
            || input.title.trim().is_empty()
            || input.title.len() > MAX_GITHUB_PR_TITLE_BYTES
            || input.body.len() > MAX_GITHUB_PR_BODY_BYTES
            || input.head_branch.trim().is_empty()
            || input.base_branch.trim().is_empty()
            || input.head_branch == input.base_branch
            || input.title.chars().any(char::is_control)
            || input.head_branch.chars().any(char::is_control)
            || input.base_branch.chars().any(char::is_control)
        {
            return Err(ApiError::Malformed);
        }
        let redactor = SecretRedactor::new();
        if redactor.inspect(input.title).is_err() || redactor.inspect(input.body).is_err() {
            return Err(ApiError::Malformed);
        }
        let enterprise = !matches!(scope.host(), "api.github.com" | "github.com");
        let prefix = if enterprise { "/api/v3" } else { "" };
        let path = format!("{prefix}/repos/{repo}/pulls");
        let body = json!({
            "title": input.title,
            "body": input.body,
            "head": input.head_branch,
            "base": input.base_branch,
            "draft": input.draft,
        })
        .to_string();
        let headers = vec![
            ("Accept".into(), "application/vnd.github+json".into()),
            ("Content-Type".into(), "application/json".into()),
            ("User-Agent".into(), "hex-daemon".into()),
        ];
        let r = self
            .send_with_quota(
                scope,
                "core",
                RequestPriority::UserInitiated,
                HttpRequest {
                    scope: scope.clone(),
                    method: "POST",
                    path,
                    headers,
                    body,
                },
            )
            .await?;
        if !(200..300).contains(&r.status) {
            return Err(ApiError::Status(r.status));
        }
        if r.body.len() > 4 * 1024 * 1024 {
            return Err(ApiError::Malformed);
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|_| ApiError::Malformed)?;
        let number = v["number"]
            .as_u64()
            .filter(|&n| n > 0)
            .ok_or(ApiError::Malformed)?;
        let html_url = v["html_url"]
            .as_str()
            .filter(|u| {
                u.starts_with("https://")
                    && !u.contains('@')
                    && !u.chars().any(char::is_control)
                    && redactor.inspect(u).is_ok()
            })
            .ok_or(ApiError::Malformed)?
            .to_owned();
        let head_ref = v
            .pointer("/head/ref")
            .and_then(Value::as_str)
            .unwrap_or(input.head_branch)
            .to_owned();
        let base_ref = v
            .pointer("/base/ref")
            .and_then(Value::as_str)
            .unwrap_or(input.base_branch)
            .to_owned();
        let draft = v["draft"].as_bool().unwrap_or(input.draft);
        Ok(CreatedPullRequest {
            number,
            html_url,
            head_ref,
            base_ref,
            draft,
        })
    }
    pub async fn fetch_failed_check_logs(
        &mut self,
        scope: &AccountScope,
        repo: &str,
        run_id: u64,
        max_bytes: Option<u32>,
    ) -> ApiResult<FailedCheckLogExcerpt> {
        let (owner, name) = repo.split_once('/').ok_or(ApiError::Malformed)?;
        if !slug(owner) || !slug(name) || !slug(scope.host()) || run_id == 0 {
            return Err(ApiError::Malformed);
        }
        let cap = max_bytes
            .unwrap_or(MAX_GITHUB_CHECK_LOG_BYTES)
            .min(MAX_GITHUB_CHECK_LOG_BYTES) as usize;
        if cap == 0 {
            return Err(ApiError::Malformed);
        }
        let enterprise = !matches!(scope.host(), "api.github.com" | "github.com");
        let prefix = if enterprise { "/api/v3" } else { "" };
        let path = format!("{prefix}/repos/{repo}/actions/jobs/{run_id}/logs");
        let headers = vec![
            ("Accept".into(), "application/vnd.github+json".into()),
            ("User-Agent".into(), "hex-daemon".into()),
        ];
        let r = self
            .send_with_quota(
                scope,
                "core",
                RequestPriority::UserInitiated,
                HttpRequest {
                    scope: scope.clone(),
                    method: "GET",
                    path,
                    headers,
                    body: String::new(),
                },
            )
            .await?;
        if !(200..300).contains(&r.status) {
            return Err(ApiError::Status(r.status));
        }
        if r.body.len() > 4 * 1024 * 1024 {
            return Err(ApiError::Malformed);
        }
        let raw = String::from_utf8_lossy(&r.body);
        Ok(redact_and_bound_log_excerpt(&raw, cap))
    }
    pub async fn checks(
        &mut self,
        s: &AccountScope,
        repo: &str,
        commit: &str,
        priority: RequestPriority,
    ) -> ApiResult<Vec<CheckRunSample>> {
        let mut runs = vec![];
        for page in 1..=32 {
            let v = self
                .fetch(
                    s,
                    repo,
                    Query::Checks {
                        commit: commit.into(),
                        page,
                    },
                    priority,
                )
                .await?;
            let rows = v["check_runs"].as_array().ok_or(ApiError::Malformed)?;
            for row in rows {
                let started = row["started_at"]
                    .as_str()
                    .and_then(timestamp)
                    .unwrap_or_default();
                let sample = check_sample(row, started)?;
                runs.push(sample);
            }
            if rows.len() < 100
                || v["total_count"]
                    .as_u64()
                    .is_some_and(|n| n <= runs.len() as u64)
            {
                return Ok(rank_checks(runs));
            }
        }
        Err(ApiError::Malformed)
    }
}

pub(crate) fn rank_checks(mut runs: Vec<CheckRunSample>) -> Vec<CheckRunSample> {
    let mut missing = std::collections::BTreeSet::new();
    let group = |r: &CheckRunSample| {
        (
            r.pipeline_id.clone(),
            r.trigger_event.clone(),
            r.check_name.clone(),
            r.attempt,
        )
    };
    for sample in &runs {
        if sample.started_at.as_u64() == 0 {
            missing.insert(group(sample));
        }
    }
    // Never rank an ISO timestamp against a run ID. Only for
    // incomplete groups tie the time rank of this attempt, so
    // core's run_id tie-break applies independent of page order.
    for sample in &mut runs {
        if missing.contains(&group(sample)) {
            sample.started_at = LogicalTime::new(0);
        }
    }
    dedupe_superseded_check_runs(&runs)
}

pub(crate) fn check_entry(row: &Value, started: u64) -> ApiResult<CheckRunEntry> {
    let sample = check_sample(row, started)?;
    let completed = row["status"].as_str() == Some("completed");
    let conclusion = parse_check_run_conclusion(row["conclusion"].as_str(), completed);
    Ok(CheckRunEntry { sample, conclusion })
}

pub(crate) fn rank_check_entries(entries: Vec<CheckRunEntry>) -> Vec<CheckRunEntry> {
    let mut conclusions: HashMap<u64, Option<CheckRunConclusion>> =
        HashMap::with_capacity(entries.len());
    let mut samples = Vec::with_capacity(entries.len());
    for entry in entries {
        conclusions.insert(entry.sample.run_id, entry.conclusion);
        samples.push(entry.sample);
    }
    rank_checks(samples)
        .into_iter()
        .map(|sample| {
            let conclusion = conclusions.get(&sample.run_id).copied().flatten();
            CheckRunEntry { sample, conclusion }
        })
        .collect()
}

/// Redacts secrets and truncates a check log excerpt to its trailing `<= cap` UTF-8 bytes.
#[must_use]
pub fn redact_and_bound_log_excerpt(raw: &str, cap: usize) -> FailedCheckLogExcerpt {
    let redactor = SecretRedactor::new();
    let line_redacted = raw
        .split('\n')
        .map(|line| redactor.redact_for_diagnostic(line))
        .collect::<Vec<_>>()
        .join("\n");
    // Fail-closed second pass catches multi-line secrets (e.g., PEM private keys).
    let redacted_full = if redactor.inspect(&line_redacted).is_ok() {
        line_redacted
    } else {
        redactor.redact_for_diagnostic(&line_redacted)
    };
    let sanitized: String = redacted_full
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let (bounded, truncated) = if sanitized.len() <= cap {
        (sanitized, raw.len() > cap)
    } else {
        let mut start = sanitized.len().saturating_sub(cap);
        while start < sanitized.len() && !sanitized.is_char_boundary(start) {
            start += 1;
        }
        (sanitized[start..].to_owned(), true)
    };
    let final_excerpt = if redactor.inspect(&bounded).is_ok() {
        bounded
    } else {
        "[REDACTED]".to_owned()
    };
    FailedCheckLogExcerpt {
        log_excerpt: final_excerpt,
        truncated,
        redacted: true,
    }
}

pub(crate) fn check_sample(row: &Value, started: u64) -> ApiResult<CheckRunSample> {
    let run_id = row["id"].as_u64().ok_or(ApiError::Malformed)?;
    let status = match (row["conclusion"].as_str(), row["status"].as_str()) {
        (Some("cancelled"), _) => CheckRunStatus::Cancelled,
        (_, Some("completed")) => CheckRunStatus::Completed,
        (_, Some("in_progress")) => CheckRunStatus::InProgress,
        (_, Some("queued" | "pending" | "requested" | "waiting")) => CheckRunStatus::Queued,
        _ => return Err(ApiError::Malformed),
    };
    // REST lacks workflow/event for some apps. Prefer under-deduplication
    // to erasing unrelated failures from identically named checks.
    let pipeline = row
        .get("workflow_id")
        .or_else(|| row.pointer("/check_suite/id"))
        .map(Value::to_string)
        .unwrap_or_else(|| run_id.to_string());
    let sample = CheckRunSample {
        run_id,
        pipeline_id: pipeline,
        trigger_event: row["event"].as_str().unwrap_or("unknown").into(),
        check_name: row["name"].as_str().ok_or(ApiError::Malformed)?.into(),
        attempt: row["run_attempt"]
            .as_u64()
            .unwrap_or(1)
            .try_into()
            .map_err(|_| ApiError::Malformed)?,
        started_at: LogicalTime::new(started),
        status,
    };

    Ok(sample)
}

/// REST and GraphQL return UTC seconds. Keep ordering and the wire epoch
/// consistent. A decimal YYYYMMDDhhmmss is not a Unix timestamp.
pub(crate) fn timestamp(input: &str) -> Option<u64> {
    if !input.is_ascii()
        || input.len() != 20
        || &input[4..5] != "-"
        || &input[7..8] != "-"
        || &input[10..11] != "T"
        || &input[13..14] != ":"
        || &input[16..17] != ":"
        || &input[19..] != "Z"
    {
        return None;
    }
    let field = |a, b| input.get(a..b)?.parse::<u64>().ok();
    let (y, m, d, h, min, s) = (
        field(0, 4)?,
        field(5, 7)?,
        field(8, 10)?,
        field(11, 13)?,
        field(14, 16)?,
        field(17, 19)?,
    );
    if y < 1970 || !(1..=12).contains(&m) || h > 23 || min > 59 || s > 59 {
        return None;
    }
    let leap = y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let months = [
        31,
        28 + u64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let index = m as usize - 1;
    if d == 0 || d > months[index] {
        return None;
    }
    let days = |x: u64| 365 * x + x / 4 - x / 100 + x / 400;
    let day = days(y - 1) - days(1969) + months[..index].iter().sum::<u64>() + d - 1;
    Some((((day * 24 + h) * 60 + min) * 60 + s) * 1000)
}
impl<T> GitHub<T> {
    pub(crate) fn background(&self, scope: &AccountScope) -> ApiResult<bool> {
        Ok(self.quota_gate.background_allowed(scope, "core", now()?))
    }
}

const MAX_SCOPED_ETAG_ENTRIES: usize = 256;
const DEFAULT_RATE_LIMIT_BACKOFF_SECS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct QuotaBucketKey {
    scope: AccountScope,
    resource: String,
}

/// Single-use in-flight quota hold returned by [`ScopedQuotaGate::try_reserve`].
#[derive(Debug, PartialEq, Eq)]
pub struct QuotaReservation {
    key: QuotaBucketKey,
}

/// Settlement outcome for an in-flight [`QuotaReservation`] (`INV-ADE-29`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaSettlement {
    NotModified304 {
        retry_after_secs: Option<u64>,
    },
    ServerQuota {
        limit: u32,
        remaining: u32,
        reset_at: LogicalTime,
    },
    Consumed {
        cost: u32,
    },
    RateLimited {
        retry_after_secs: Option<u64>,
        reset_at: Option<LogicalTime>,
    },
    Aborted,
}

#[derive(Clone, Debug, Default)]
struct BucketRuntime {
    in_flight: u32,
    retry_after_until: Option<LogicalTime>,
}

/// Account- and resource-isolated quota reserve gate enforcing concurrent atomic reservation,
/// 10% interactive reserve, 304 release without primary debit, and 403/429 `Retry-After` backoff
/// (`INV-ADE-29`).
#[derive(Clone, Debug)]
pub struct ScopedQuotaGate {
    reserve_ratio_bps: BasisPoints,
    gates: BTreeMap<String, QuotaReserveGate>,
    runtime: BTreeMap<QuotaBucketKey, BucketRuntime>,
}

impl Default for ScopedQuotaGate {
    fn default() -> Self {
        Self::new(DEFAULT_RESERVE_RATIO_BPS)
    }
}

impl ScopedQuotaGate {
    #[must_use]
    pub fn new(reserve_ratio_bps: BasisPoints) -> Self {
        Self {
            reserve_ratio_bps,
            gates: BTreeMap::new(),
            runtime: BTreeMap::new(),
        }
    }

    pub fn record_server_quota(
        &mut self,
        scope: AccountScope,
        resource: &str,
        limit: u32,
        remaining: u32,
        reset_at: LogicalTime,
        now: LogicalTime,
    ) {
        let gate = self
            .gates
            .entry(normalize_quota_resource(resource))
            .or_insert_with(|| QuotaReserveGate::new(self.reserve_ratio_bps));
        gate.record_server_quota(scope, limit, remaining, reset_at, now);
    }

    #[must_use]
    pub fn snapshot(&self, scope: &AccountScope, resource: &str) -> Option<AccountQuotaSnapshot> {
        self.gates
            .get(&normalize_quota_resource(resource))
            .and_then(|g| g.snapshot(scope))
    }

    #[must_use]
    pub fn in_flight(&self, scope: &AccountScope, resource: &str) -> u32 {
        let key = QuotaBucketKey {
            scope: scope.clone(),
            resource: normalize_quota_resource(resource),
        };
        self.runtime.get(&key).map_or(0, |r| r.in_flight)
    }

    fn background_budget_ok(&self, limit: u32, effective: u32) -> bool {
        if limit == 0 {
            return false;
        }
        let reserve_numer = u128::from(limit) * u128::from(self.reserve_ratio_bps.as_u16());
        let post = effective.saturating_sub(1);
        u128::from(effective) * 10_000 > reserve_numer && u128::from(post) * 10_000 >= reserve_numer
    }

    #[must_use]
    pub fn background_allowed(
        &self,
        scope: &AccountScope,
        resource: &str,
        now: LogicalTime,
    ) -> bool {
        let res = normalize_quota_resource(resource);
        let key = QuotaBucketKey {
            scope: scope.clone(),
            resource: res.clone(),
        };
        if let Some(rt) = self.runtime.get(&key)
            && let Some(until) = rt.retry_after_until
            && now < until
        {
            return false;
        }
        if let Some(bucket) = self.gates.get(&res).and_then(|g| g.snapshot(scope))
            && now < bucket.reset_at
        {
            let in_flight = self.runtime.get(&key).map_or(0, |r| r.in_flight);
            let effective = bucket.remaining.saturating_sub(in_flight);
            return effective > 0 && self.background_budget_ok(bucket.limit, effective);
        }
        true
    }

    pub fn try_reserve(
        &mut self,
        scope: &AccountScope,
        resource: &str,
        priority: RequestPriority,
        now: LogicalTime,
    ) -> std::result::Result<QuotaReservation, QuotaDenyReason> {
        let res = normalize_quota_resource(resource);
        let key = QuotaBucketKey {
            scope: scope.clone(),
            resource: res.clone(),
        };
        if let Some(rt) = self.runtime.get(&key)
            && let Some(until) = rt.retry_after_until
            && now < until
        {
            return Err(QuotaDenyReason::QuotaExhausted { reset_at: until });
        }
        if let Some(bucket) = self.gates.get(&res).and_then(|g| g.snapshot(scope))
            && now < bucket.reset_at
        {
            let in_flight = self.runtime.get(&key).map_or(0, |r| r.in_flight);
            let effective = bucket.remaining.saturating_sub(in_flight);
            if effective == 0 {
                return Err(QuotaDenyReason::QuotaExhausted {
                    reset_at: bucket.reset_at,
                });
            }
            if priority == RequestPriority::BackgroundPoll
                && !self.background_budget_ok(bucket.limit, effective)
            {
                return Err(QuotaDenyReason::ReserveThresholdReached {
                    remaining: effective,
                    limit: bucket.limit,
                    reserve_ratio_bps: self.reserve_ratio_bps,
                });
            }
        }
        let rt = self.runtime.entry(key.clone()).or_default();
        rt.in_flight = rt.in_flight.saturating_add(1);
        Ok(QuotaReservation { key })
    }

    pub fn settle(
        &mut self,
        reservation: QuotaReservation,
        outcome: QuotaSettlement,
        now: LogicalTime,
    ) {
        let key = reservation.key;
        let rt = self.runtime.entry(key.clone()).or_default();
        rt.in_flight = rt.in_flight.saturating_sub(1);
        match outcome {
            QuotaSettlement::NotModified304 { retry_after_secs } => {
                if let Some(secs) = retry_after_secs.filter(|&s| s > 0) {
                    let until = now.saturating_add(secs);
                    rt.retry_after_until =
                        Some(rt.retry_after_until.map_or(until, |c| c.max(until)));
                }
                if let Some(gate) = self.gates.get_mut(&key.resource) {
                    gate.record_response(&key.scope, ApiResponseDisposition::NotModified304);
                }
            }
            QuotaSettlement::ServerQuota {
                limit,
                remaining,
                reset_at,
            } => {
                let gate = self
                    .gates
                    .entry(key.resource)
                    .or_insert_with(|| QuotaReserveGate::new(self.reserve_ratio_bps));
                gate.record_server_quota(key.scope, limit, remaining, reset_at, now);
            }
            QuotaSettlement::Consumed { cost } => {
                if let Some(gate) = self.gates.get_mut(&key.resource) {
                    gate.record_response(&key.scope, ApiResponseDisposition::Consumed { cost });
                }
            }
            QuotaSettlement::RateLimited {
                retry_after_secs,
                reset_at,
            } => {
                let until = retry_after_secs
                    .filter(|&s| s > 0)
                    .map(|s| now.saturating_add(s))
                    .or_else(|| reset_at.filter(|&r| r > now))
                    .unwrap_or_else(|| now.saturating_add(DEFAULT_RATE_LIMIT_BACKOFF_SECS));
                rt.retry_after_until = Some(rt.retry_after_until.map_or(until, |c| c.max(until)));
            }
            QuotaSettlement::Aborted => {}
        }
    }
}

/// Account- and representation-isolated bounded ETag cache (`INV-ADE-29`).
#[derive(Clone, Debug, Default)]
pub struct ScopedEtagCache<V> {
    entries: BTreeMap<(AccountScope, String), (String, V)>,
}

impl<V: Clone> ScopedEtagCache<V> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn get(&self, scope: &AccountScope, representation_key: &str) -> Option<(&str, &V)> {
        self.entries
            .get(&(scope.clone(), representation_key.to_owned()))
            .map(|(etag, val)| (etag.as_str(), val))
    }

    pub fn put(&mut self, scope: AccountScope, representation_key: String, etag: String, value: V) {
        if etag.is_empty() || etag.len() > 512 || etag.chars().any(char::is_control) {
            return;
        }
        if self.entries.len() >= MAX_SCOPED_ETAG_ENTRIES {
            self.entries.pop_first();
        }
        self.entries
            .insert((scope, representation_key), (etag, value));
    }
}

fn normalize_quota_resource(resource: &str) -> String {
    let trimmed = resource.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        "core".to_owned()
    } else {
        trimmed
    }
}

pub(crate) fn hosts_compatible(a: &str, r: &str) -> bool {
    let (a, r) = (a.trim().to_ascii_lowercase(), r.trim().to_ascii_lowercase());
    a == r
        || matches!(
            (a.as_str(), r.as_str()),
            ("api.github.com", "github.com") | ("github.com", "api.github.com")
        )
}

pub(crate) fn uuid_v7_from_bytes(b: [u8; 16]) -> hex_core::UuidV7 {
    hex_core::UuidV7::from_parts(
        u64::from_be_bytes([0, 0, b[0], b[1], b[2], b[3], b[4], b[5]]),
        u16::from_be_bytes([b[6] & 0x0f, b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    )
}

pub(crate) fn core_session_id(sid: &hex_protocol::SessionId) -> hex_core::SessionId {
    if let Ok(u) = sid.as_str().parse::<hex_core::UuidV7>() {
        return hex_core::SessionId::from_uuid(u);
    }
    let d = hex_core::sha256(sid.as_str().as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d.as_bytes()[..16]);
    hex_core::SessionId::from_uuid(uuid_v7_from_bytes(b))
}
