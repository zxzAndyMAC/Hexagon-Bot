//! B3 adapts scm::Http locally. Keep one shared pair of gates across bindings.
use super::{Denied, Unavailable, network};
use crate::{AgentError, Result};
use hex_core::{LogicalTime, scm_worktree::ApiResponseDisposition::Consumed, scm_worktree::*};
use reqwest::{Url, header::HeaderValue};
use std::time::{Duration, UNIX_EPOCH};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

mod avatar;
pub use avatar::{GitHubUser, fetch_authenticated_user, fetch_github_avatar, valid_avatar};

#[derive(Default)]
pub struct GitHubQuota {
    pub gate: QuotaReserveGate,
    blocked_until: u64,
}

/// Bind once per account and share across token refresh.
#[derive(Default)]
pub struct GitHubQuotas {
    scope: std::sync::OnceLock<AccountScope>,
    pub core: Mutex<GitHubQuota>,
    pub graphql: Mutex<GitHubQuota>,
}

/// Only return this token alongside the corresponding cached GET representation.
pub struct GitHubEtag(AccountScope, Url, String);

pub struct GitHubResponse {
    pub status: u16,
    pub etag: Option<GitHubEtag>,
    pub etag_header: Option<String>,
    pub link_header: Option<String>,
    pub retry_after_secs: Option<u64>,
    pub ratelimit_limit: Option<u32>,
    pub ratelimit_remaining: Option<u32>,
    pub ratelimit_reset: Option<u64>,
    pub ratelimit_resource: Option<String>,
    pub next_page: bool,
    pub body: Vec<u8>,
}

/// Validated optional conditional GET headers (`If-None-Match`, `If-Modified-Since`).
#[derive(Clone, Copy, Default)]
pub struct GitHubConditionalHeaders<'a> {
    pub if_none_match: Option<&'a str>,
    pub if_modified_since: Option<&'a str>,
}

/// Lowest-level raw HTTP response returned by a wire exchange hook.
pub struct GitHubRawExchangeResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Lowest-level raw HTTP send seam injected for offline verification.
/// Invoked strictly AFTER `GitHubHttpTransport` validates host/path/conditional headers,
/// enforces `403`/`429` backoff, and reserves `QuotaReserveGate` capacity.
pub type GitHubRawExchangeFn = std::sync::Arc<
    dyn Fn(&str, &str, &[(String, String)], Option<&str>) -> Result<GitHubRawExchangeResponse>
        + Send
        + Sync,
>;

fn valid_http_header_value(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 512 && raw.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn raw_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Host binds a verified account to its registered origin, never a request-supplied host.
/// ```compile_fail,E0277
/// fn log<T: std::fmt::Debug>() {}
/// log::<hex_agent::live::github_http::GitHubHttpTransport>();
/// ```
/// ```compile_fail,E0277
/// fn display<T: std::fmt::Display>() {}
/// display::<hex_agent::live::github_http::GitHubHttpTransport>();
/// ```
/// ```compile_fail,E0277
/// fn persist<T: serde::Serialize>() {}
/// persist::<hex_agent::live::github_http::GitHubHttpTransport>();
/// ```
pub struct GitHubHttpTransport {
    scope: AccountScope,
    origin: Url,
    key: Zeroizing<String>,
    quotas: std::sync::Arc<GitHubQuotas>,
    raw_exchange: Option<GitHubRawExchangeFn>,
}

fn now() -> Result<u64> {
    UNIX_EPOCH
        .elapsed()
        .map(|d| d.as_secs())
        .map_err(|_| Denied)
}

impl GitHubHttpTransport {
    pub fn bind(
        scope: AccountScope,
        registered_ghe: Option<&str>,
        key: Zeroizing<String>,
        quotas: std::sync::Arc<GitHubQuotas>,
    ) -> Result<Self> {
        let host = match scope.host() {
            "github.com" | "api.github.com" => "api.github.com",
            domain if registered_ghe == Some(domain) && domain.contains('.') => domain,
            _ => return Err(Denied),
        };
        let (origin, local) = crate::provider_loopback::parse(&format!("https://{host}/"))?;
        if local
            || origin.domain() != Some(host)
            || key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_graphic())
            || quotas.scope.get_or_init(|| scope.clone()) != &scope
        {
            return Err(Denied);
        }
        Ok(Self {
            scope,
            origin,
            key,
            quotas,
            raw_exchange: None,
        })
    }

    /// Attaches a raw HTTP exchange hook on an already-bound transport so offline verification
    /// executes 100% of `GitHubHttpTransport`'s host/path validation, conditional header
    /// construction, `QuotaReserveGate`, `304` refund, and `403`/`429` backoff pipeline.
    pub fn with_raw_exchange(mut self, exchange: GitHubRawExchangeFn) -> Self {
        self.raw_exchange = Some(exchange);
        self
    }

    #[cfg(test)]
    pub(super) fn loopback(&mut self, addr: std::net::SocketAddr) -> Result<()> {
        if !addr.ip().is_loopback() || addr.port() == 0 || *self.key != "synthetic-only" {
            return Err(Denied);
        }
        self.origin = Url::parse(&format!("http://{addr}/")).map_err(|_| Denied)?;
        Ok(())
    }

    pub fn send_blocking(
        &self,
        path: &str,
        body: Option<String>,
        tag: Option<&GitHubEtag>,
        priority: RequestPriority,
    ) -> Result<GitHubResponse> {
        self.send_blocking_with_headers(
            path,
            body,
            tag,
            GitHubConditionalHeaders::default(),
            priority,
        )
    }

    pub fn send_blocking_with_headers(
        &self,
        path: &str,
        body: Option<String>,
        tag: Option<&GitHubEtag>,
        conditional: GitHubConditionalHeaders<'_>,
        priority: RequestPriority,
    ) -> Result<GitHubResponse> {
        super::on_worker(
            self.send_with_headers(path, body, tag, conditional, priority),
            Denied,
            Unavailable,
        )
    }

    /// Body is present for host-approved POST only. No redirect, retry or proxy.
    pub async fn send(
        &self,
        path: &str,
        body: Option<String>,
        tag: Option<&GitHubEtag>,
        priority: RequestPriority,
    ) -> Result<GitHubResponse> {
        self.send_with_headers(
            path,
            body,
            tag,
            GitHubConditionalHeaders::default(),
            priority,
        )
        .await
    }

    /// Like [`Self::send`], forwarding validated GET-only conditional headers
    /// (`If-None-Match`, `If-Modified-Since`) and exposing verbatim upstream response headers.
    pub async fn send_with_headers(
        &self,
        path: &str,
        body: Option<String>,
        tag: Option<&GitHubEtag>,
        conditional: GitHubConditionalHeaders<'_>,
        priority: RequestPriority,
    ) -> Result<GitHubResponse> {
        let graphql = matches!(path, "/graphql" | "/api/graphql");
        if path.len() > 8192
            || path.contains("//")
            || path.contains("..")
            || path.contains(['\\', '#', '%'])
            || !path.bytes().all(|b| b.is_ascii_graphic())
            || !(graphql || path.starts_with("/repos/") || path.starts_with("/api/v3/repos/"))
            || graphql && body.is_none()
            || body.as_ref().is_some_and(|b| b.len() > 1_048_576)
        {
            return Err(Denied);
        }
        let url = self.origin.join(path).map_err(|_| Denied)?;
        let scope = &self.scope;
        let get = body.is_none();
        let valid_cond =
            |val: &str| valid_http_header_value(val) && !val.contains(self.key.as_str());
        if url.origin() != self.origin.origin()
            || url.as_str().strip_prefix(self.origin.as_str()) != path.strip_prefix('/')
            || tag.is_some_and(|GitHubEtag(a, u, _)| !get || a != scope || *u != url)
            || (!get
                && (conditional.if_none_match.is_some() || conditional.if_modified_since.is_some()))
            || conditional.if_none_match.is_some_and(|v| !valid_cond(v))
            || conditional
                .if_modified_since
                .is_some_and(|v| !valid_cond(v))
        {
            return Err(Denied);
        }
        let method = if get { "GET" } else { "POST" };
        let validator = tag
            .map(|GitHubEtag(_, _, value)| value.as_str())
            .or(conditional.if_none_match);
        let bearer = Zeroizing::new(format!("Bearer {}", self.key.as_str()));
        let mut auth_val = HeaderValue::from_str(&bearer).map_err(|_| Denied)?;
        auth_val.set_sensitive(true);
        let mut wire_headers = Vec::with_capacity(5);
        wire_headers.push((
            "Accept".to_owned(),
            "application/vnd.github+json".to_owned(),
        ));
        wire_headers.push(("User-Agent".to_owned(), "hex-agent".to_owned()));
        if !get {
            wire_headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        }
        if let Some(value) = validator {
            wire_headers.push(("If-None-Match".to_owned(), value.to_owned()));
        }
        if let Some(since) = conditional.if_modified_since {
            wire_headers.push(("If-Modified-Since".to_owned(), since.to_owned()));
        }

        let q = &self.quotas;
        let bucket = if graphql { &q.graphql } else { &q.core };
        // Single flight through response headers. A cancelled send keeps its debit.
        let mut quota = bucket.try_lock().map_err(|_| AgentError::Conflict)?;
        let clock = now()?;
        let at = LogicalTime::new(clock);
        let prior = quota.gate.snapshot(scope);
        if quota.blocked_until > clock
            || quota.gate.evaluate_request(scope, priority, at) != QuotaGateDecision::Allowed
            || priority == RequestPriority::BackgroundPoll
                && prior.is_some_and(|s| s.reset_at > at && s.remaining <= s.limit.div_ceil(10))
        {
            return Err(AgentError::Budget);
        }
        let has_conditional = validator.is_some() || conditional.if_modified_since.is_some();
        let refund = has_conditional.then(|| quota.gate.clone());
        quota.gate.record_response(scope, Consumed { cost: 1 });

        let raw = if let Some(exchange) = &self.raw_exchange {
            let mut ex_headers = Vec::with_capacity(wire_headers.len() + 1);
            ex_headers.push(("Authorization".to_owned(), bearer.as_str().to_owned()));
            ex_headers.extend(wire_headers.iter().cloned());
            (exchange)(method, url.as_str(), &ex_headers, body.as_deref())?
        } else {
            let client = network::configured(&self.origin)
                .await?
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| Unavailable)?;
            let mut request = if let Some(b) = body {
                client.post(url.clone()).body(b)
            } else {
                client.get(url.clone())
            };
            request = request.header("Authorization", auth_val);
            for (k, v) in &wire_headers {
                request = request.header(k.as_str(), v.as_str());
            }
            let mut response = request.send().await.map_err(|_| Unavailable)?;
            let status = response.status().as_u16();
            let mut resp_headers = Vec::new();
            for (k, v) in response.headers() {
                if let Ok(val) = v.to_str() {
                    resp_headers.push((k.as_str().to_owned(), val.to_owned()));
                }
            }
            let mut resp_body = Vec::new();
            if (200..300).contains(&status) {
                while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
                    if resp_body.len() + chunk.len() > 4 * 1024 * 1024 {
                        return Err(AgentError::TooLarge);
                    }
                    resp_body.extend_from_slice(&chunk);
                }
            }
            GitHubRawExchangeResponse {
                status,
                headers: resp_headers,
                body: resp_body,
            }
        };

        let status = raw.status;
        let header = |k: &str| raw_header(&raw.headers, k);
        let safe_header = |k: &str| {
            header(k)
                .filter(|s| valid_http_header_value(s) && !s.contains(self.key.as_str()))
                .map(str::to_owned)
        };
        let number = |k: &str| header(k)?.trim().parse::<u64>().ok();
        let count = |k: &str| header(k)?.trim().parse::<u32>().ok();
        let limit = count("x-ratelimit-limit");
        let left = count("x-ratelimit-remaining");
        let reset = number("x-ratelimit-reset");
        let retry_after_secs = number("retry-after");
        let received = now()?;
        if matches!(status, 403 | 429) || header("retry-after").is_some() {
            let until = retry_after_secs
                .map(|s| received.saturating_add(s))
                .or(reset)
                .unwrap_or_else(|| received.saturating_add(60));
            quota.blocked_until = until.max(received.saturating_add(1));
        }
        let has_etag_hdr = raw
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("etag"));
        let etag =
            header("etag").filter(|s| valid_http_header_value(s) && !s.contains(self.key.as_str()));
        if status == 304 {
            if has_etag_hdr && validator.is_some() && etag != validator {
                return Err(Denied);
            }
            quota.gate = refund.ok_or(Denied)?;
        } else if let (Some(limit), Some(left), Some(reset)) = (limit, left, reset) {
            let reset = LogicalTime::new(reset);
            let updated = LogicalTime::new(received);
            let remaining = left.min(limit);
            quota
                .gate
                .record_server_quota(scope.clone(), limit, remaining, reset, updated);
        }
        drop(quota);
        if (300..400).contains(&status) && status != 304 {
            return Err(Denied);
        }
        if raw.body.len() > 4 * 1024 * 1024 {
            return Err(AgentError::TooLarge);
        }
        let key = self.key.as_bytes();
        if !key.is_empty() && raw.body.windows(key.len()).any(|w| w == key) {
            return Err(Denied);
        }
        let etag_header = etag.map(str::to_owned);
        let link_header = safe_header("link");
        let ratelimit_resource = safe_header("x-ratelimit-resource");
        let next_page = status == 200 && header("link").is_some_and(|v| v.contains("rel=\"next\""));
        let etag = etag
            .filter(|_| get && status == 200)
            .map(|v| GitHubEtag(scope.clone(), url, v.into()));
        let body = if (200..300).contains(&status) {
            raw.body
        } else {
            Vec::new()
        };
        Ok(GitHubResponse {
            status,
            etag,
            etag_header,
            link_header,
            retry_after_secs,
            ratelimit_limit: limit,
            ratelimit_remaining: left,
            ratelimit_reset: reset,
            ratelimit_resource,
            next_page,
            body,
        })
    }
}
