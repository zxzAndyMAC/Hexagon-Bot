//! Ephemeral one-shot `127.0.0.1:0` OAuth 2.1 callback listener for P1-3 external MCP.
//! Bounded to `<= 4` concurrent listeners globally, 180s overall timeout, 5s per-connection
//! read timeout, `<= 16` attempts, RFC 9207 `iss` + constant-time `state` verification, and
//! authenticated UDS forwarding (`CompleteMcpOAuthCallback`) with zeroized codes.

use crate::{Desktop, Result, busy, denied, invalid, unavailable, wire::Peer, workspace};
use hex_protocol::{
    ClientFrame, CommandRequest, CommandResponse, ErrorCode, McpServerId, ProtocolError, SafeU64,
    ServerFrame,
};
use std::{
    collections::HashMap,
    fmt,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{Manager, WebviewWindow};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
    time::{Instant, sleep_until},
};
use zeroize::Zeroizing;

pub const OAUTH_CALLBACK_TIMEOUT: Duration = Duration::from_secs(180);
pub const OAUTH_CONN_READ_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_CALLBACK_HTTP_BYTES: usize = 8 * 1024;
pub const MAX_OAUTH_PARAM_BYTES: usize = 2_048;
pub const MAX_ACTIVE_OAUTH_LISTENERS: usize = 4;
pub const MAX_CALLBACK_ATTEMPTS: usize = 16;
pub const CALLBACK_PATH: &str = "/callback";

const HTML_OK: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; sandbox\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n<!doctype html><html><body><h2>Authorization complete</h2><p>You may close this tab and return to Hexagon.</p></body></html>";
const HTML_BAD: &str = "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; sandbox\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n<!doctype html><html><body><h2>Authorization could not be completed</h2><p>Please return to Hexagon and retry.</p></body></html>";
const HTTP_404: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
const HTTP_405: &str = "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OAuthStartArgs {
    #[serde(alias = "server_id")]
    pub server_id: McpServerId,
    #[serde(default, alias = "extra_scopes")]
    pub extra_scopes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct OAuthStartOutcome {
    pub server_id: McpServerId,
    pub authorize_url: String,
    pub redirect_uri: String,
    pub expires_at_ms: SafeU64,
}

#[derive(PartialEq, Eq)]
pub struct OAuthCallbackPayload {
    pub code: Zeroizing<String>,
    pub state: String,
    pub issuer: Option<String>,
}

impl fmt::Debug for OAuthCallbackPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthCallbackPayload")
            .field("code", &"[REDACTED]")
            .field("state_len", &self.state.len())
            .field("has_issuer", &self.issuer.is_some())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OAuthCallbackError {
    InvalidRequest,
    StateMismatch,
    IssuerMismatch,
    UpstreamError(String),
    Timeout,
    Cancelled,
    TooLarge,
}

/// Bounded active OAuth listener table (`<= 4` global cap; same `server_id` cancels & replaces).
#[derive(Default)]
pub struct OAuthListenerRegistry {
    next_token: AtomicU64,
    active: Mutex<HashMap<McpServerId, (u64, watch::Sender<bool>)>>,
}

impl OAuthListenerRegistry {
    fn lock_active(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<McpServerId, (u64, watch::Sender<bool>)>> {
        self.active.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn register(&self, server_id: McpServerId) -> Result<(u64, watch::Receiver<bool>)> {
        let mut map = self.lock_active();
        if let Some((_, prev_tx)) = map.remove(&server_id) {
            let _ = prev_tx.send(true);
        } else if map.len() >= MAX_ACTIVE_OAUTH_LISTENERS {
            return Err(busy());
        }
        let token = self.next_token.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = watch::channel(false);
        map.insert(server_id, (token, tx));
        Ok((token, rx))
    }

    pub fn finish(&self, server_id: &McpServerId, token: u64) {
        let mut map = self.lock_active();
        if map.get(server_id).is_some_and(|(t, _)| *t == token) {
            map.remove(server_id);
        }
    }

    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.lock_active().len()
    }
}

fn global_registry() -> &'static OAuthListenerRegistry {
    static REGISTRY: OnceLock<OAuthListenerRegistry> = OnceLock::new();
    REGISTRY.get_or_init(OAuthListenerRegistry::default)
}

struct RegistryGuard(McpServerId, u64);
impl Drop for RegistryGuard {
    fn drop(&mut self) {
        global_registry().finish(&self.0, self.1);
    }
}

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|c| *c).await;
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .fold(0u8, |acc, (&x, &y)| acc | (x ^ y))
            == 0
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let (bytes, mut out, mut i) = (input.as_bytes(), Vec::with_capacity(input.len()), 0);
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                out.push((hex_nibble(bytes[i + 1])? << 4) | hex_nibble(bytes[i + 2])?);
                i += 3;
            }
            b'%' => return None,
            b => {
                out.push(b);
                i += 1;
            }
        }
        if out.len() > MAX_OAUTH_PARAM_BYTES {
            return None;
        }
    }
    String::from_utf8(out).ok()
}

fn safe_oauth_param(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_OAUTH_PARAM_BYTES
        && s.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn parse_request_line(raw: &[u8]) -> Option<(&str, &str)> {
    let line = std::str::from_utf8(raw)
        .ok()?
        .lines()
        .next()?
        .trim_end_matches('\r');
    let mut parts = line.split_whitespace();
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(method), Some(target), Some(ver), None) if ver.starts_with("HTTP/1.") => {
            Some((method, target))
        }
        _ => None,
    }
}

pub fn parse_callback_request(
    raw: &[u8],
    expected_state: &str,
    expected_issuer: Option<&str>,
) -> std::result::Result<OAuthCallbackPayload, OAuthCallbackError> {
    if raw.len() > MAX_CALLBACK_HTTP_BYTES {
        return Err(OAuthCallbackError::TooLarge);
    }
    let Some(("GET", target)) = parse_request_line(raw) else {
        return Err(OAuthCallbackError::InvalidRequest);
    };
    let (path, query) = target
        .split_once('?')
        .ok_or(OAuthCallbackError::InvalidRequest)?;
    if path != CALLBACK_PATH {
        return Err(OAuthCallbackError::InvalidRequest);
    }
    let (mut code, mut state, mut issuer, mut err_code) = (None, None, None, None);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair
            .split_once('=')
            .ok_or(OAuthCallbackError::InvalidRequest)?;
        let decoded = percent_decode(v).ok_or(OAuthCallbackError::InvalidRequest)?;
        match k {
            "code" if code.is_none() && safe_oauth_param(&decoded) => {
                code = Some(Zeroizing::new(decoded))
            }
            "state" if state.is_none() && safe_oauth_param(&decoded) => state = Some(decoded),
            "iss" if issuer.is_none() && safe_oauth_param(&decoded) => issuer = Some(decoded),
            "error" if err_code.is_none() && safe_oauth_param(&decoded) => err_code = Some(decoded),
            "code" | "state" | "iss" => return Err(OAuthCallbackError::InvalidRequest),
            _ => {}
        }
    }
    let supplied_state = state.ok_or(OAuthCallbackError::StateMismatch)?;
    if !safe_oauth_param(expected_state)
        || !ct_eq(supplied_state.as_bytes(), expected_state.as_bytes())
    {
        return Err(OAuthCallbackError::StateMismatch);
    }
    if let Some(expected_iss) = expected_issuer {
        let supplied_iss = issuer
            .as_deref()
            .ok_or(OAuthCallbackError::IssuerMismatch)?;
        if !ct_eq(supplied_iss.as_bytes(), expected_iss.as_bytes()) {
            return Err(OAuthCallbackError::IssuerMismatch);
        }
    }
    if let Some(err) = err_code {
        return Err(OAuthCallbackError::UpstreamError(
            err.chars().take(64).collect(),
        ));
    }
    Ok(OAuthCallbackPayload {
        code: code.ok_or(OAuthCallbackError::InvalidRequest)?,
        state: supplied_state,
        issuer,
    })
}

pub struct OAuthCallbackListener {
    listener: TcpListener,
    port: u16,
}

impl OAuthCallbackListener {
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| unavailable())?;
        let port = listener.local_addr().map_err(|_| unavailable())?.port();
        Ok(Self { listener, port })
    }

    #[cfg(test)]
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{}", self.port, CALLBACK_PATH)
    }

    #[cfg(test)]
    pub async fn wait_once(
        self,
        expected_state: String,
        expected_issuer: Option<String>,
        timeout_dur: Duration,
        cancel: watch::Receiver<bool>,
    ) -> std::result::Result<OAuthCallbackPayload, OAuthCallbackError> {
        let (_tx, never_close) = watch::channel(false);
        self.wait_once_with_shutdown(
            expected_state,
            expected_issuer,
            timeout_dur,
            OAUTH_CONN_READ_TIMEOUT,
            cancel,
            never_close,
        )
        .await
    }

    pub async fn wait_once_with_shutdown(
        self,
        expected_state: String,
        expected_issuer: Option<String>,
        timeout_dur: Duration,
        conn_read_timeout: Duration,
        mut cancel: watch::Receiver<bool>,
        mut closing: watch::Receiver<bool>,
    ) -> std::result::Result<OAuthCallbackPayload, OAuthCallbackError> {
        let (deadline, mut attempts) = (Instant::now() + timeout_dur, 0usize);
        loop {
            if *cancel.borrow() || *closing.borrow() {
                return Err(OAuthCallbackError::Cancelled);
            }
            if attempts >= MAX_CALLBACK_ATTEMPTS {
                return Err(OAuthCallbackError::InvalidRequest);
            }
            let (mut stream, _) = tokio::select! {
                biased;
                () = wait_true(&mut cancel) => return Err(OAuthCallbackError::Cancelled),
                () = wait_true(&mut closing) => return Err(OAuthCallbackError::Cancelled),
                () = sleep_until(deadline) => return Err(OAuthCallbackError::Timeout),
                res = self.listener.accept() => res.map_err(|_| OAuthCallbackError::InvalidRequest)?,
            };
            attempts += 1;
            let read_deadline = deadline.min(Instant::now() + conn_read_timeout);
            let mut buf = Zeroizing::new(vec![0u8; MAX_CALLBACK_HTTP_BYTES + 1]);
            let read_len = tokio::select! {
                biased;
                () = wait_true(&mut cancel) => { let _ = stream.shutdown().await; return Err(OAuthCallbackError::Cancelled); }
                () = wait_true(&mut closing) => { let _ = stream.shutdown().await; return Err(OAuthCallbackError::Cancelled); }
                () = sleep_until(read_deadline) => {
                    let _ = stream.shutdown().await;
                    if Instant::now() >= deadline { return Err(OAuthCallbackError::Timeout); }
                    continue;
                }
                res = stream.read(&mut buf) => match res { Ok(n) if n > 0 => n, _ => continue },
            };
            if read_len > MAX_CALLBACK_HTTP_BYTES {
                let _ = stream.write_all(HTML_BAD.as_bytes()).await;
                let _ = stream.shutdown().await;
                return Err(OAuthCallbackError::TooLarge);
            }
            let slice = &buf[..read_len];
            if let Some((method, target)) = parse_request_line(slice) {
                let path = target.split_once('?').map_or(target, |(p, _)| p);
                if method != "GET" {
                    let _ = stream.write_all(HTTP_405.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    continue;
                }
                if path != CALLBACK_PATH {
                    let _ = stream.write_all(HTTP_404.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    continue;
                }
            }
            let res = parse_callback_request(slice, &expected_state, expected_issuer.as_deref());
            let _ = stream
                .write_all(if res.is_ok() { HTML_OK } else { HTML_BAD }.as_bytes())
                .await;
            let _ = stream.shutdown().await;
            return res;
        }
    }
}

#[derive(serde::Serialize)]
enum PrivateOAuthRequest<'a> {
    CompleteMcpOAuthCallback {
        server_id: &'a McpServerId,
        state: &'a str,
        code: &'a str,
        issuer: Option<&'a str>,
        redirect_uri: &'a str,
    },
}

#[derive(serde::Deserialize)]
enum PrivateOAuthReply {
    Ok,
    Unsupported,
    Rejected,
}

pub async fn forward_callback_to_daemon(
    peer: &Peer,
    server_id: &McpServerId,
    redirect_uri: &str,
    payload: OAuthCallbackPayload,
) -> Result<()> {
    let _socket = peer.links.reserve_socket()?;
    let mut io = peer.connect().await?;
    let frame = PrivateOAuthRequest::CompleteMcpOAuthCallback {
        server_id,
        state: &payload.state,
        code: payload.code.as_str(),
        issuer: payload.issuer.as_deref(),
        redirect_uri,
    };
    let mut encoded = Zeroizing::new(crate::wire::encode(&frame)?);
    let send_res = peer.send_bytes(&io, &encoded).await;
    encoded.fill(0);
    drop(payload);
    send_res?;
    let raw = tokio::time::timeout(crate::wire::LIMIT, crate::wire::read(&mut io))
        .await
        .map_err(|_| unavailable())??;
    match serde_json::from_slice::<PrivateOAuthReply>(&raw).map_err(|_| invalid())? {
        PrivateOAuthReply::Ok => Ok(()),
        PrivateOAuthReply::Unsupported => Err(ProtocolError::new(
            ErrorCode::Unsupported,
            "MCP OAuth callback completion is not enabled in Stage 1",
        )),
        PrivateOAuthReply::Rejected => Err(denied()),
    }
}

pub(crate) async fn start_mcp_oauth(
    view: WebviewWindow,
    page: u64,
    args: OAuthStartArgs,
) -> Result<OAuthStartOutcome> {
    if !crate::v3::id(args.server_id.as_str())
        || args.server_id.as_str().len() > 128
        || args.extra_scopes.len() > hex_protocol::MAX_OAUTH_SCOPES
        || args.extra_scopes.iter().any(|s| !safe_oauth_param(s))
    {
        return Err(invalid());
    }
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let (token, cancel_rx) = global_registry().register(args.server_id.clone())?;
    let guard = RegistryGuard(args.server_id.clone(), token);
    let listener = OAuthCallbackListener::bind().await?;
    let redirect_uri = listener.redirect_uri();
    let peer = state.host.bound().await?;
    let frame = ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command: CommandRequest::StartMcpOAuth {
            server_id: args.server_id.clone(),
            redirect_uri: redirect_uri.clone(),
            extra_scopes: args.extra_scopes,
        },
    };
    let start = match crate::bridge::Lane::Command.call(&peer, &frame).await? {
        ServerFrame::CommandAck {
            result: CommandResponse::McpOAuthStarted { result },
            ..
        } => result,
        ServerFrame::Error { error, .. } => return Err(error),
        _ => return Err(invalid()),
    };
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let url = crate::invoke::validate_external_https_url(&start.authorize_url)?;
    let closing_rx = state.host.closing_receiver();
    let (peer_bg, sid_bg, state_bg, iss_bg, redir_bg) = (
        peer.clone(),
        start.server_id.clone(),
        start.state.clone(),
        start.expected_issuer.clone(),
        redirect_uri.clone(),
    );
    drop(tokio::spawn(async move {
        let _guard = guard;
        if let Ok(payload) = listener
            .wait_once_with_shutdown(
                state_bg,
                iss_bg,
                OAUTH_CALLBACK_TIMEOUT,
                OAUTH_CONN_READ_TIMEOUT,
                cancel_rx,
                closing_rx,
            )
            .await
        {
            let _ = forward_callback_to_daemon(&peer_bg, &sid_bg, &redir_bg, payload).await;
        }
    }));
    #[cfg(target_os = "macos")]
    {
        let target = url.to_string();
        let _ = crate::files::blocking(move || {
            let _ = std::process::Command::new("/usr/bin/open")
                .args(["--", &target])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        })
        .await;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = url;
    Ok(OAuthStartOutcome {
        server_id: start.server_id,
        authorize_url: start.authorize_url,
        redirect_uri,
        expires_at_ms: start.expires_at_ms,
    })
}
