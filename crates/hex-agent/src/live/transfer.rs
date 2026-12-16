//! Bounded, cancel-aware HTTPS transfer primitives reusing `live/network.rs` proxy/SSRF guards.

use std::{fmt, io, net::IpAddr, sync::Arc, time::Duration};

use reqwest::Url;

use super::{TurnCancel, network, on_worker};

pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_REDIRECT_HOPS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferPolicy {
    pub max_redirects: usize,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub allow_loopback_http: bool,
    pub allow_redirect_to_loopback: bool,
}

impl Default for TransferPolicy {
    fn default() -> Self {
        Self::production()
    }
}

impl TransferPolicy {
    #[must_use]
    pub const fn production() -> Self {
        Self {
            max_redirects: MAX_REDIRECT_HOPS,
            connect_timeout: Duration::from_secs(15),
            request_timeout: Duration::from_secs(300),
            allow_loopback_http: false,
            allow_redirect_to_loopback: false,
        }
    }

    #[must_use]
    pub const fn loopback_for_test() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(30),
            allow_loopback_http: true,
            ..Self::production()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadSummary {
    pub status: u16,
    pub bytes_downloaded: u64,
    pub content_length: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferError {
    InvalidUrl,
    InsecureScheme,
    BlockedTarget,
    TooManyRedirects,
    HttpStatus(u16),
    SizeLimitExceeded { limit_bytes: u64 },
    Cancelled,
    Timeout,
    Network,
    CallbackFailed(String),
}
impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TransferError {}

/// Rejects non-public IPs; permits loopback (`127.0.0.0/8`, `::1`) only when `allow_loopback`.
#[must_use]
pub fn is_dns_ip_allowed(ip: IpAddr, allow_loopback: bool) -> bool {
    network::public_ip(ip) || (allow_loopback && ip.is_loopback())
}

struct PublicDnsResolver {
    allow_loopback: bool,
}
impl reqwest::dns::Resolve for PublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let allowed: Vec<_> = addrs
                .filter(|a| is_dns_ip_allowed(a.ip(), allow_loopback))
                .collect();
            if allowed.is_empty() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "blocked").into());
            }
            Ok(Box::new(allowed.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

type TransferResult<T> = std::result::Result<T, TransferError>;

fn validate_url(policy: TransferPolicy, url: &Url, prev: Option<&Url>) -> TransferResult<()> {
    if !matches!(url.scheme(), "http" | "https") || url.port() == Some(0) {
        return Err(TransferError::InsecureScheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(TransferError::BlockedTarget);
    }
    if prev.is_some_and(|p| p.scheme() == "https") && url.scheme() != "https" {
        return Err(TransferError::InsecureScheme);
    }
    let host = url.host_str().ok_or(TransferError::InvalidUrl)?;
    let allow_lo = if prev.is_some() {
        policy.allow_redirect_to_loopback
    } else {
        policy.allow_loopback_http
    };
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return match ip {
            _ if ip.is_loopback() && allow_lo => Ok(()),
            _ if !ip.is_loopback() && network::public_ip(ip) && url.scheme() == "https" => Ok(()),
            _ if !ip.is_loopback() && network::public_ip(ip) => Err(TransferError::InsecureScheme),
            _ => Err(TransferError::BlockedTarget),
        };
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" {
        return allow_lo.then_some(()).ok_or(TransferError::BlockedTarget);
    }
    if lower.ends_with('.')
        || lower.starts_with("localhost.")
        || lower.starts_with("127.")
        || [".localhost", ".local", ".internal"]
            .iter()
            .any(|s| lower.ends_with(s))
    {
        return Err(TransferError::BlockedTarget);
    }
    (url.scheme() == "https")
        .then_some(())
        .ok_or(TransferError::InsecureScheme)
}

fn classify_err(err: reqwest::Error) -> TransferError {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(&err);
    while let Some(e) = cur {
        if let Some(te) = e.downcast_ref::<TransferError>() {
            return te.clone();
        }
        cur = e.source();
    }
    if err.is_timeout() {
        TransferError::Timeout
    } else {
        TransferError::Network
    }
}

/// Fetches a release manifest strictly capped at [`MAX_MANIFEST_BYTES`] (`64 KiB`).
pub async fn fetch_manifest_bytes(
    policy: &TransferPolicy,
    url: &str,
    cancel: &TurnCancel,
) -> TransferResult<Vec<u8>> {
    let mut out = Vec::new();
    let _ = download_stream_bounded(policy, url, MAX_MANIFEST_BYTES, cancel, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })
    .await?;
    Ok(out)
}

/// Streams an HTTP/HTTPS response body into `on_chunk`, enforcing `max_bytes` and cancellation.
pub async fn download_stream_bounded<F: FnMut(&[u8]) -> TransferResult<()>>(
    policy: &TransferPolicy,
    url: &str,
    max_bytes: u64,
    cancel: &TurnCancel,
    mut on_chunk: F,
) -> TransferResult<DownloadSummary> {
    if cancel.is_cancelled() {
        return Err(TransferError::Cancelled);
    }
    let parsed = Url::parse(url).map_err(|_| TransferError::InvalidUrl)?;
    validate_url(*policy, &parsed, None)?;
    let (eff, max_hops) = (*policy, policy.max_redirects.min(MAX_REDIRECT_HOPS));
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > max_hops {
            return attempt.error(TransferError::TooManyRedirects);
        }
        match validate_url(eff, attempt.url(), attempt.previous().last()) {
            Ok(()) => attempt.follow(),
            Err(err) => attempt.error(err),
        }
    });
    let mut origin = parsed.clone();
    origin.set_path("/");
    origin.set_query(None);
    origin.set_fragment(None);
    let client = network::configured(&origin)
        .await
        .map_err(|_| TransferError::Network)?
        .connect_timeout(eff.connect_timeout)
        .timeout(eff.request_timeout)
        .redirect(redirect)
        .dns_resolver(Arc::new(PublicDnsResolver {
            allow_loopback: eff.allow_loopback_http,
        }))
        .build()
        .map_err(|_| TransferError::Network)?;
    let mut response = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(TransferError::Cancelled),
        res = client.get(parsed).send() => res.map_err(classify_err)?,
    };
    let status = response.status();
    if !status.is_success() {
        return Err(TransferError::HttpStatus(status.as_u16()));
    }
    let limit_err = TransferError::SizeLimitExceeded {
        limit_bytes: max_bytes,
    };
    let content_length = response.content_length();
    if content_length.is_some_and(|len| len > max_bytes) {
        return Err(limit_err);
    }
    let mut bytes_downloaded = 0u64;
    while !cancel.is_cancelled() {
        let next = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(TransferError::Cancelled),
            chunk = response.chunk() => chunk.map_err(classify_err)?,
        };
        let Some(chunk) = next else {
            return Ok(DownloadSummary {
                status: status.as_u16(),
                bytes_downloaded,
                content_length,
            });
        };
        if bytes_downloaded.saturating_add(chunk.len() as u64) > max_bytes {
            return Err(limit_err);
        }
        on_chunk(&chunk)?;
        bytes_downloaded = bytes_downloaded.saturating_add(chunk.len() as u64);
    }
    Err(TransferError::Cancelled)
}

pub fn fetch_manifest_bytes_blocking(
    policy: &TransferPolicy,
    url: &str,
    cancel: &TurnCancel,
) -> TransferResult<Vec<u8>> {
    let f = fetch_manifest_bytes(policy, url, cancel);
    on_worker(f, TransferError::Network, TransferError::Network)
}

pub fn download_stream_bounded_blocking<F: FnMut(&[u8]) -> TransferResult<()>>(
    policy: &TransferPolicy,
    url: &str,
    max_bytes: u64,
    cancel: &TurnCancel,
    on_chunk: F,
) -> TransferResult<DownloadSummary> {
    let f = download_stream_bounded(policy, url, max_bytes, cancel, on_chunk);
    on_worker(f, TransferError::Network, TransferError::Network)
}
