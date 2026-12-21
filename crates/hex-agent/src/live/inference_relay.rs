//! One authenticated HTTP/1.1 endpoint per confined turn. No forward proxy semantics.
#![forbid(unsafe_code)]

use super::*;
use reqwest::Url;
use std::{collections::HashSet, io::Read, net::Ipv4Addr, thread, time::Instant};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

const HEAD: usize = 16 * 1024;
const BODY: usize = 8 * 1024 * 1024;
static WORKER_JOIN_PANICS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WORKER_RUN_ERRORS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) fn drop_panic_line(payload: &(dyn std::any::Any + Send)) -> &'static str {
    match (payload.is::<&'static str>(), payload.is::<String>()) {
        (true, _) => "hex-agent RELAY drop worker_panic payload_kind=str",
        (_, true) => "hex-agent RELAY drop worker_panic payload_kind=string",
        _ => "hex-agent RELAY drop worker_panic payload_kind=non_string",
    }
}

pub struct Scope {
    pub protocol: NativeProtocol,
    pub model: String,
    pub expires: Instant,
    pub revoked: TurnCancel,
    pub turn: TurnCancel,
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
    pub reached: Arc<AtomicBool>,
    pub active: Arc<AtomicBool>,
}

pub struct Relay {
    pub(super) scope: Arc<Scope>,
    pub(super) token: Arc<Zeroizing<String>>,
    pub(super) port: u16,
    pub(super) worker: Option<thread::JoinHandle<std::result::Result<(), &'static str>>>,
}

struct Server {
    upstream: HttpBinding,
    scope: Arc<Scope>,
    token: Arc<Zeroizing<String>>,
    authority: String,
    fixture: bool,
}

impl Relay {
    pub(super) fn bind(upstream: HttpBinding, scope: Scope, fixture: bool) -> Result<Self> {
        if !scope.valid() || upstream.key.is_empty() || upstream.key.len() > 4096 {
            return Err(Denied);
        }
        let mut entropy = Zeroizing::new([0u8; 32]);
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut *entropy))
            .map_err(|_| Unavailable)?;
        let id = hex_core::sha256(&*entropy).to_hex();
        let token = Arc::new(Zeroizing::new(format!("hex-relay-{id}")));
        let listener =
            std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Unavailable)?;
        listener.set_nonblocking(true).map_err(|_| Unavailable)?;
        let addr = listener.local_addr().map_err(|_| Unavailable)?;
        if addr.port() < 1024 {
            return Err(Denied);
        }
        let scope = Arc::new(scope);
        let server = Arc::new(Server {
            scope: scope.clone(),
            upstream,
            token: token.clone(),
            authority: addr.to_string(),
            fixture,
        });
        let worker = thread::Builder::new()
            .name("native-relay".into())
            .spawn(move || {
                if on_worker(server.run(listener), Unavailable, Unavailable).is_err() {
                    server.scope.turn.cancel();
                    return Err("hex-agent RELAY drop worker_error reason=worker_runtime_error");
                }
                Ok(())
            })
            .map_err(|_| Unavailable)?;
        Ok(Self {
            scope,
            token,
            port: addr.port(),
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn active_port(&self) -> Result<u16> {
        (self.scope.valid() && self.worker.as_ref().is_some_and(|w| !w.is_finished()))
            .then_some(self.port)
            .ok_or(Denied)
    }
    pub fn cancel(&self) {
        self.scope.turn.cancel();
    }
    pub fn worker_join_panics() -> u64 {
        WORKER_JOIN_PANICS.load(Ordering::Acquire)
    }
    pub fn worker_run_errors() -> u64 {
        WORKER_RUN_ERRORS.load(Ordering::Acquire)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.cancel();
        let Some(worker) = self.worker.take() else {
            return;
        };
        use std::io::Write;
        match worker.join() {
            Ok(Ok(())) => {}
            Ok(Err(line)) => {
                WORKER_RUN_ERRORS.fetch_add(1, Ordering::AcqRel);
                let _ = writeln!(std::io::stderr().lock(), "{line}");
            }
            Err(p) => {
                WORKER_JOIN_PANICS.fetch_add(1, Ordering::AcqRel);
                let _ = writeln!(std::io::stderr().lock(), "{}", drop_panic_line(p.as_ref()));
            }
        }
    }
}

impl Server {
    async fn run(self: &Arc<Self>, socket: std::net::TcpListener) -> Result<()> {
        let listener = TcpListener::from_std(socket).map_err(|_| Unavailable)?;
        let mut requests = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                () = self.scope.turn.cancelled() => break,
                () = self.scope.revoked.cancelled() => break,
                () = tokio::time::sleep_until(self.scope.expires.into()) => break,
                joined = requests.join_next(), if !requests.is_empty() => {
                    if !matches!(joined, Some(Ok(()))) {
                        return Err(Unavailable);
                    }
                }
                accepted = listener.accept(), if requests.len() < 8 => {
                    let (mut peer, _) = accepted.map_err(|_| Unavailable)?;
                    let server = self.clone();
                    let _handle = requests.spawn(async move {
                        if let Err(code) = server.exchange(&mut peer).await {
                            if code != 0 {
                                let error = format!("HTTP/1.1 {code} Rejected\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                                let _ = peer.write_all(error.as_bytes()).await;
                            }
                            if matches!(code, 0 | 502) {
                                server.scope.turn.cancel();
                            }
                        }
                    });
                }
            }
        }
        drop(listener);
        requests.shutdown().await;
        Ok(())
    }

    fn parse(&self, bytes: &[u8]) -> std::result::Result<(Url, usize), u16> {
        let mut lines = std::str::from_utf8(bytes)
            .map_err(|_| 400u16)?
            .split("\r\n");
        let path = lines
            .next()
            .and_then(|l| l.strip_prefix("POST "))
            .and_then(|s| s.strip_suffix(" HTTP/1.1"))
            .ok_or(403u16)?;
        let mut seen = HashSet::new();
        let (mut host, mut length, mut token) = (None, None, None);
        for line in lines {
            let (name, value) = line.split_once(':').ok_or(400u16)?;
            let name = name.to_ascii_lowercase();
            if name.is_empty()
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || !value.bytes().all(|b| (32..=126).contains(&b))
                || !seen.insert(name.clone())
            {
                return Err(400);
            }
            let value = value.trim();
            match name.as_str() {
                "host" => host = Some(value),
                "content-length" => length = Some(value),
                "transfer-encoding" | "expect" | "trailer" | "upgrade" | "content-encoding" => {
                    return Err(400);
                }
                "connection"
                    if !matches!(value.to_ascii_lowercase().as_str(), "close" | "keep-alive") =>
                {
                    return Err(400);
                }
                "authorization" | "x-api-key" | "x-goog-api-key" => {
                    if token.is_some() {
                        return Err(400);
                    }
                    token = Some(self.scope.credential(&name, value).ok_or(401u16)?);
                }
                _ => {}
            }
        }
        let given = token.ok_or(401u16)?;
        if given.len() != self.token.len()
            || given
                .bytes()
                .zip(self.token.bytes())
                .fold(0u8, |diff, (a, b)| diff | std::hint::black_box(a ^ b))
                != 0
        {
            return Err(401);
        }
        if host != Some(self.authority.as_str()) {
            return Err(403);
        }
        let url = self
            .scope
            .destination(self.upstream.url.clone(), path)
            .ok_or(403u16)?;
        let raw = length.ok_or(400u16)?;
        let size = raw.parse::<usize>().map_err(|_| 400u16)?;
        if raw != size.to_string() || size > BODY {
            return Err(413);
        }
        Ok((url, size))
    }

    async fn exchange(&self, peer: &mut TcpStream) -> std::result::Result<(), u16> {
        let mut bytes = Zeroizing::new(vec![0u8; HEAD]);
        let mut used = 0;
        let end = loop {
            if used == HEAD {
                return Err(431);
            }
            let n = peer.read(&mut bytes[used..]).await.map_err(|_| 400u16)?;
            if n == 0 {
                return Err(400);
            }
            let start = used.saturating_sub(3);
            used += n;
            if let Some(i) = bytes[start..used].windows(4).position(|w| w == b"\r\n\r\n") {
                break start + i;
            }
        };
        let (url, size) = self.parse(&bytes[..end])?;
        let initial = &bytes[end + 4..used];
        if initial.len() > size {
            return Err(400);
        }
        let mut body = Zeroizing::new(vec![0; size]);
        body[..initial.len()].copy_from_slice(initial);
        peer.read_exact(&mut body[initial.len()..])
            .await
            .map_err(|_| 400u16)?;
        let data: Value = serde_json::from_slice(&body).map_err(|_| 400u16)?;
        let model = match data.get("model") {
            Some(id) => id.as_str() == Some(self.scope.model.as_str()),
            None => self.scope.protocol == NativeProtocol::GeminiAcp,
        };
        if !data.is_object() || !model || !self.scope.forwarding() {
            return Err(403);
        }
        // Public-only, pinned DNS and no proxy. Only the fixed synthetic key can use loopback.
        let client = if self.fixture {
            http_client(&self.upstream.url).await
        } else if Scope::secure_origin(&url) {
            network::download_client(&url).await
        } else {
            return Err(403);
        }
        .map_err(|_| 502u16)?;
        let key = self.upstream.key.as_str();
        let request = self.scope.authorize(client.post(url), key).ok_or(502u16)?;
        let body = serde_json::to_vec(&data).map_err(|_| 400u16)?;
        if !self.scope.forwarding() || body.len() > BODY {
            return Err(403);
        }
        let mut response = request.body(body).send().await.map_err(|_| 502u16)?;
        if response.status() != 200 || response.headers().contains_key("content-encoding") {
            return Err(502);
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .ok_or(502u16)?;
        let sse = mime == "text/event-stream";
        if !sse && mime != "application/json" {
            return Err(502);
        }
        let mut header =
            format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nConnection: close\r\n\r\n");
        let mut echo = Echo::new(key);
        let mut buf = Zeroizing::new(Vec::new());
        let mut error = 502u16;
        let mut start = 0;
        while let Some(chunk) = response.chunk().await.map_err(|_| error)? {
            for part in chunk.split_inclusive(|b| sse && *b == b'\n') {
                if buf.len() + part.len() > BODY {
                    return Err(error);
                }
                buf.extend_from_slice(part);
                if !sse || !part.ends_with(b"\n") {
                    continue;
                }
                if !echo.safe(&buf[start..], true) || !self.scope.forwarding() {
                    return Err(error);
                }
                if echo.hold {
                    start = buf.len();
                    continue;
                }
                start = 0;
                error = 0;
                peer.write_all(header.as_bytes()).await.map_err(|_| error)?;
                header.clear();
                peer.write_all(&buf).await.map_err(|_| error)?;
                buf.clear();
            }
        }
        if !self.scope.forwarding()
            || (sse && start != buf.len())
            || (!sse && !echo.safe(&buf, false))
            || !echo.data
        {
            return Err(error);
        }
        if !buf.is_empty() {
            peer.write_all(header.as_bytes()).await.map_err(|_| 0u16)?;
            peer.write_all(&buf).await.map_err(|_| 0u16)?;
        }
        self.scope.reached.store(true, Ordering::Release);
        Ok(())
    }
}

// Inspect complete lines, including escaped JSON strings and deltas separated by SSE framing.
struct Echo<'a> {
    key: &'a str,
    guard: SecretRedactor,
    prefixes: HashSet<usize>,
    data: bool,
    hold: bool,
}

impl<'a> Echo<'a> {
    fn new(key: &'a str) -> Self {
        let mut guard = SecretRedactor::new();
        guard.register_canary(key);
        Self {
            key,
            guard,
            prefixes: HashSet::new(),
            data: false,
            hold: false,
        }
    }

    fn safe(&mut self, bytes: &[u8], sse: bool) -> bool {
        let Ok(line) = std::str::from_utf8(bytes) else {
            return false;
        };
        // Provider item IDs can be high entropy. Exact canaries are checked first.
        if line.contains('\x1b')
            || !matches!(
                self.guard.inspect(line),
                Ok(()) | Err(hex_core::SecretFinding::HighEntropyToken)
            )
        {
            return false;
        }
        let text = if sse {
            let Some(data) = line.strip_prefix("data:") else {
                return line.trim().is_empty()
                    || ["event:", "id:", ":"].iter().any(|s| {
                        line.strip_prefix(*s)
                            .is_some_and(|v| self.fragment(v.trim()))
                    });
            };
            data.trim()
        } else {
            line
        };
        if sse && text == "[DONE]" {
            return true;
        }
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        self.hold = false;
        let fields = "output content candidates response delta text";
        self.data |= fields
            .split_ascii_whitespace()
            .any(|k| value.get(k).is_some());
        value.is_object() && value["error"].is_null() && self.inspect(&value)
    }

    fn inspect(&mut self, value: &Value) -> bool {
        match value {
            Value::String(s) => self.fragment(s),
            Value::Object(m) => m.values().all(|v| self.inspect(v)),
            Value::Array(a) => a.iter().all(|v| self.inspect(v)),
            _ => true,
        }
    }

    fn fragment(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return true;
        }
        if text.contains(self.key) || text.contains('\x1b') {
            return false;
        }
        for n in self.prefixes.clone() {
            let tail = &self.key[n..];
            if text.starts_with(tail) {
                return false;
            }
            if tail.starts_with(text) {
                self.hold = true;
                self.prefixes.insert(n + text.len());
            }
        }
        for n in 1..=text.len().min(self.key.len() - 1) {
            if self.key.is_char_boundary(n) && text.ends_with(&self.key[..n]) {
                self.hold = true;
                self.prefixes.insert(n);
            }
        }
        true
    }
}
