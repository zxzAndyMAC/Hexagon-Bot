//! B3 adapts scm::Http locally. Keep one shared pair of gates across bindings.
use super::{Denied, Unavailable, network};
use crate::{AgentError, Result};
use hex_core::{LogicalTime, scm_worktree::ApiResponseDisposition::Consumed, scm_worktree::*};
use reqwest::{Url, header::HeaderValue};
use std::time::{Duration, UNIX_EPOCH};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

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
    pub next_page: bool,
    pub body: Vec<u8>,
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
        })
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
        super::on_worker(self.send(path, body, tag, priority), Denied, Unavailable)
    }

    /// Body is present for host-approved POST only. No redirect, retry or proxy.
    pub async fn send(
        &self,
        path: &str,
        body: Option<String>,
        tag: Option<&GitHubEtag>,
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
        if url.origin() != self.origin.origin()
            || url.as_str().strip_prefix(self.origin.as_str()) != path.strip_prefix('/')
            || tag.is_some_and(|GitHubEtag(a, u, _)| !get || a != scope || *u != url)
        {
            return Err(Denied);
        }
        let client = network::configured(&self.origin)
            .await?
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| Unavailable)?;
        let mut request = if let Some(b) = body {
            let post = client.post(url.clone()).body(b);
            post.header("Content-Type", "application/json")
        } else {
            client.get(url.clone())
        };
        let validator = tag.map(|GitHubEtag(_, _, value)| value.as_str());
        if let Some(value) = validator {
            request = request.header("If-None-Match", value);
        }
        let bearer = Zeroizing::new(format!("Bearer {}", self.key.as_str()));
        let mut value = HeaderValue::from_str(&bearer).map_err(|_| Denied)?;
        value.set_sensitive(true);
        let request = request
            .header("Authorization", value)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "hex-agent");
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
        let refund = tag.map(|_| quota.gate.clone());
        quota.gate.record_response(scope, Consumed { cost: 1 });
        let mut response = request.send().await.map_err(|_| Unavailable)?;
        let status = response.status().as_u16();
        let header = |k: &str| response.headers().get(k)?.to_str().ok();
        let number = |k: &str| header(k)?.parse::<u64>().ok();
        let count = |k: &str| header(k)?.parse::<u32>().ok();
        let limit = count("x-ratelimit-limit");
        let left = count("x-ratelimit-remaining");
        let reset = number("x-ratelimit-reset");
        let received = now()?;
        if matches!(status, 403 | 429) || header("retry-after").is_some() {
            let until = number("retry-after")
                .map(|s| received.saturating_add(s))
                .or(reset)
                .unwrap_or_else(|| received.saturating_add(60));
            quota.blocked_until = until.max(received.saturating_add(1));
        }
        let etag = header("etag").filter(|s| {
            (1..=512).contains(&s.len())
                && !s.contains(self.key.as_str())
                && !s.contains(char::is_control)
        });
        if status == 304 {
            if response.headers().contains_key("etag") && etag != validator {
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
        let next_page = status == 200 && header("link").is_some_and(|v| v.contains("rel=\"next\""));
        let etag = etag
            .filter(|_| get && status == 200)
            .map(|v| GitHubEtag(scope.clone(), url, v.into()));
        let key = self.key.as_bytes();
        let mut body = Vec::new();
        if (200..300).contains(&status) {
            while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
                if body.len() + chunk.len() > 4 * 1024 * 1024 {
                    return Err(AgentError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            if body.windows(key.len()).any(|w| w == key) {
                return Err(Denied);
            }
        }
        Ok(GitHubResponse {
            status,
            etag,
            next_page,
            body,
        })
    }
}
