//! HTTP transport owns TLS, origin allowlisting and credential resolution.
//! The account travels with every request, including conditional requests.
use hex_core::{LogicalTime, scm_worktree::*};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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
type CacheKey = (AccountScope, String, String);
pub struct GitHub<T> {
    http: T,
    gate: QuotaReserveGate,
    cache: BTreeMap<CacheKey, (String, Value, bool)>,
    pub(crate) page: (bool, bool),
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
        if let QuotaGateDecision::Denied(reason) =
            self.gate.evaluate_request(scope, priority, now()?)
        {
            return Err(ApiError::Quota(reason));
        }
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
        let key = (scope.clone(), path.clone(), body.clone());
        let mut headers = vec![
            ("Accept".into(), "application/vnd.github+json".into()),
            ("User-Agent".into(), "hex-daemon".into()),
        ];
        if method == "POST" {
            headers.push(("Content-Type".into(), "application/json".into()))
        }
        if let Some((etag, _, _)) = self.cache.get(&key) {
            headers.push(("If-None-Match".into(), etag.clone()))
        }
        let r = self
            .http
            .send(HttpRequest {
                scope: scope.clone(),
                method,
                path,
                headers,
                body,
            })
            .await?;
        if r.status == 304 {
            self.gate
                .record_response(scope, ApiResponseDisposition::NotModified304);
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
        if let (Some(limit), Some(left), Some(reset)) = (
            r.header("X-RateLimit-Limit").and_then(|n| n.parse().ok()),
            r.header("X-RateLimit-Remaining")
                .and_then(|n| n.parse().ok()),
            r.header("X-RateLimit-Reset").and_then(|n| n.parse().ok()),
        ) {
            self.gate.record_server_quota(
                scope.clone(),
                limit,
                left,
                LogicalTime::new(reset),
                now()?,
            );
        } else {
            self.gate
                .record_response(scope, ApiResponseDisposition::Consumed { cost: 1 })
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
            gate: Default::default(),
            cache: Default::default(),
            page: (false, false),
        }
    }
    pub fn quota(&self, s: &AccountScope) -> Option<AccountQuotaSnapshot> {
        self.gate.snapshot(s)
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
        Ok(matches!(
            self.gate
                .evaluate_request(scope, RequestPriority::BackgroundPoll, now()?),
            QuotaGateDecision::Allowed
        ))
    }
}
