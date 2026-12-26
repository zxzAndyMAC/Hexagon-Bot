use super::{Denied, TurnCancel, Unavailable, network};
use super::{
    Stale,
    mcp_oauth::{Tokens, challenge},
};
use crate::{AgentError::InvalidFrame, Result};
use hex_core::mcp_oauth_policy as policy;
use reqwest::{Method, RequestBuilder, Response, Url, header::HeaderValue};
use serde_json::{Value, json};
use std::{sync::mpsc, thread, time::Duration};
use zeroize::Zeroizing;

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const SESSION: &str = "Mcp-Session-Id";
const MAX: usize = 1024 * 1024;

#[derive(Default, Clone)]
pub struct Http {
    #[cfg(test)]
    pub(super) fixture: Option<std::net::SocketAddr>,
}

pub fn endpoint(raw: &str) -> Result<Url> {
    let canonical = policy::canonical_resource(raw).ok_or(Denied)?;
    let (url, local) = crate::provider_loopback::parse(&canonical)?;
    let host = url.host_str().ok_or(Denied)?;
    if local
        || host
            .trim_matches(['[', ']'])
            .parse()
            .is_ok_and(|ip| !network::public_ip(ip))
    {
        return Err(Denied);
    }
    Ok(url)
}

impl Http {
    pub(super) async fn request(&self, method: Method, raw: &str) -> Result<RequestBuilder> {
        let url = endpoint(raw)?;
        #[cfg(test)]
        if let Some(addr) = self.fixture {
            if !addr.ip().is_loopback() || url.domain() != Some("example.test") {
                return Err(Denied);
            }
            let target = Url::parse(&format!("http://{addr}{}", url.path())).map_err(|_| Denied)?;
            return Ok(network::http_client(&target).await?.request(method, target));
        }
        let mut builder = network::configured(&url).await?.https_only(true);
        if let Some(domain) = url.domain() {
            let addresses: Vec<_> = tokio::net::lookup_host((domain, url.port().unwrap_or(443)))
                .await
                .map_err(|_| Unavailable)?
                .collect();
            if addresses.is_empty() || addresses.iter().any(|a| !network::public_ip(a.ip())) {
                return Err(Denied);
            }
            builder = builder.resolve_to_addrs(domain, &addresses);
        }
        Ok(builder
            .build()
            .map_err(|_| Unavailable)?
            .request(method, url))
    }
    pub(super) async fn probe(&self, resource: &str) -> Result<Response> {
        Session::new(self, resource, TurnCancel::default())
            .send("server/discover", 1, json!({}))
            .await
    }

    pub fn connect(&self, resource: &str) -> Result<Connection> {
        endpoint(resource)?;
        let (http, url) = (self.clone(), resource.to_owned());
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Job>(1);
        let stop = TurnCancel::default();
        let cancel = stop.clone();
        let run = move || {
            let mut s = Session::new(&http, &url, cancel.clone());
            let serve = async {
                while let Ok(Some((token, verify, call, tx))) =
                    tokio::time::timeout(Duration::from_secs(300), rx.recv()).await
                {
                    s.token = token;
                    s.verify = verify;
                    let result = tokio::time::timeout(Duration::from_secs(30), s.run(call))
                        .await
                        .unwrap_or(Err(Unavailable));
                    s.token = None;
                    s.verify = Box::new(|| false);
                    let ok = matches!(&result, Ok(Outcome::Result(_)));
                    if tx.send(result).is_err() || !ok {
                        break;
                    }
                }
                Ok(())
            };
            let run = async {
                tokio::select! {biased; ()=cancel.cancelled()=>Err(Stale), r=serve=>r}
            };
            let _ = super::on_worker(run, Unavailable, Unavailable);
            cancel.cancel();
        };
        let thread = thread::Builder::new().name("mcp-http".into());
        let worker = thread.spawn(run).map_err(|_| Unavailable)?;
        Ok(Connection {
            tx,
            stop,
            worker: Some(worker),
        })
    }
}
type Check = Box<dyn Fn() -> bool + Send>;
type Call = Option<(String, Value)>;
type Job = (Option<Tokens>, Check, Call, mpsc::Sender<Result<Outcome>>);
pub struct Connection {
    tx: tokio::sync::mpsc::Sender<Job>,
    stop: TurnCancel,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl Connection {
    pub fn current(&self) -> bool {
        !self.stop.is_cancelled() && !self.tx.is_closed()
    }
    pub fn execute(&self, token: Option<Tokens>, call: Call, verify: Check) -> Result<Outcome> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .try_send((token, verify, call, tx))
            .map_err(|_| Stale)?;
        rx.recv().map_err(|_| Stale)?
    }
}

pub fn valid_arguments(schema: &Value, args: &Value) -> bool {
    args.is_object() && crate::schema::valid(schema, args)
}

pub enum Outcome {
    Result(Value),
    Challenge {
        status: u16,
        bearer: policy::BearerChallenge,
    },
}

pub(super) async fn body(mut r: Response) -> Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::new());
    while let Some(bytes) = r.chunk().await.map_err(|_| Unavailable)? {
        if out.len() + bytes.len() > MAX {
            return Err(InvalidFrame);
        }
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

fn success(r: &Response) -> Result<()> {
    r.status().is_success().then_some(()).ok_or(Unavailable)
}
fn sse(r: &Response) -> bool {
    r.headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|s| s.split(';').next() == Some("text/event-stream"))
}

async fn events(mut response: Response, id: Option<u64>) -> Result<Value> {
    let mut buf = Vec::new();
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| Unavailable)? {
        if buf.len() + data.len() + bytes.len() > MAX {
            return Err(InvalidFrame);
        }
        buf.extend_from_slice(&bytes);
        let mut start = 0;
        while let Some(len) = buf[start..].iter().position(|b| *b == b'\n') {
            let line = &buf[start..start + len];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            start += len + 1;
            if let Some(value) = line.strip_prefix(b"data:") {
                data.extend_from_slice(value);
                data.push(b'\n');
            } else if line.is_empty() && !data.is_empty() {
                let event: Value = serde_json::from_slice(&data).map_err(|_| InvalidFrame)?;
                data.clear();
                if id.is_some() && event["id"].as_u64() == id {
                    return Ok(event);
                }
                if event["method"] == "notifications/tools/list_changed" {
                    return Err(super::Stale);
                }
            }
        }
        buf.drain(..start);
    }
    Err(Unavailable)
}

async fn rpc(r: Response, id: u64) -> Result<Value> {
    let msg: Value = if sse(&r) {
        events(r, Some(id)).await?
    } else {
        serde_json::from_slice(&body(r).await?).map_err(|_| InvalidFrame)?
    };
    if msg["jsonrpc"] != "2.0"
        || msg["id"] != id
        || msg.get("result").is_some() == msg.get("error").is_some()
    {
        return Err(InvalidFrame);
    }
    Ok(msg)
}

struct Session<'a> {
    http: &'a Http,
    resource: &'a str,
    token: Option<Tokens>,
    verify: Check,
    stop: TurnCancel,
    id: u64,
    version: &'static str,
    session: Option<HeaderValue>,
}

impl<'a> Session<'a> {
    fn new(http: &'a Http, resource: &'a str, stop: TurnCancel) -> Self {
        Self {
            http,
            resource,
            token: None,
            verify: Box::new(|| true),
            stop,
            id: 3,
            version: MODERN,
            session: None,
        }
    }
    async fn send(&self, method: &str, id: u64, mut params: Value) -> Result<Response> {
        let get = method == "subscriptions/listen" && self.version == LEGACY;
        let mut req = self
            .http
            .request(if get { Method::GET } else { Method::POST }, self.resource)
            .await?
            .header("MCP-Protocol-Version", self.version);
        if let Some(session) = &self.session {
            req = req.header(SESSION, session);
        }
        if let Some(token) = &self.token {
            req = req.bearer_auth(token.bearer(self.resource)?);
        }
        if get {
            req = req.header("Accept", "text/event-stream");
        } else {
            if self.version == MODERN {
                params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":MODERN,
                    "io.modelcontextprotocol/clientCapabilities":{},
                    "io.modelcontextprotocol/clientInfo":{"name":"hexagon","version":env!("CARGO_PKG_VERSION")}});
                req = req.header("Mcp-Method", method);
                if let Some(name) = params["name"].as_str() {
                    req = req.header("Mcp-Name", name);
                }
            }
            let mut msg = json!({"jsonrpc":"2.0","method":method,"params":params});
            if id != 0 {
                msg["id"] = id.into();
            }
            req = req
                .header("Accept", "application/json, text/event-stream")
                .header("Content-Type", "application/json")
                .body(msg.to_string());
        }
        if self.stop.is_cancelled() || !(self.verify)() {
            return Err(Stale);
        }
        req.send().await.map_err(|_| Unavailable)
    }

    async fn run(&mut self, call: Call) -> Result<Outcome> {
        if self.id == 3 {
            let r = self.send("server/discover", 1, json!({})).await?;
            if let Some(c) = challenge(&r)? {
                return Ok(c);
            }
            let status = r.status();
            let msg = rpc(r, 1).await?;
            let error = &msg["error"];
            let legacy = error["code"] == -32601
                || error["code"] == -32022
                || error["message"] == "UnsupportedProtocolVersion";
            let capabilities =
                if legacy && (status.is_success() || matches!(status.as_u16(), 400 | 404)) {
                    self.version = LEGACY;
                    let r = self
                        .send(
                            "initialize",
                            2,
                            json!({"protocolVersion":LEGACY,"capabilities":{},
                "clientInfo":{"name":"hexagon","version":env!("CARGO_PKG_VERSION")}}),
                        )
                        .await?;
                    if let Some(c) = challenge(&r)? {
                        return Ok(c);
                    }
                    success(&r)?;
                    if let Some(h) = r.headers().get(SESSION) {
                        if h.is_empty()
                            || h.len() > 1024
                            || !h.as_bytes().iter().all(u8::is_ascii_graphic)
                        {
                            return Err(InvalidFrame);
                        }
                        let mut h = h.clone();
                        h.set_sensitive(true);
                        self.session = Some(h);
                    }
                    let init = rpc(r, 2).await?;
                    if init["result"]["protocolVersion"] != LEGACY {
                        return Err(InvalidFrame);
                    }
                    let r = self.send("notifications/initialized", 0, json!({})).await?;
                    if let Some(c) = challenge(&r)? {
                        return Ok(c);
                    }
                    success(&r)?;
                    init["result"]["capabilities"].clone()
                } else if status.is_success() && msg["result"].is_object() {
                    msg["result"]["capabilities"].clone()
                } else {
                    return Err(Unavailable);
                };
            let listen = capabilities["tools"]["listChanged"] == true
                || capabilities["subscriptions"].is_object();
            if listen {
                let r = self
                    .send("subscriptions/listen", 3, json!({"toolsListChanged":true}))
                    .await?;
                if let Some(c) = challenge(&r)? {
                    return Ok(c);
                }
                if !r.status().is_success() || !sse(&r) {
                    return Err(Unavailable);
                }
                let stop = self.stop.clone();
                tokio::spawn(async move {
                    let _ = events(r, None).await;
                    stop.cancel();
                });
            }
        }
        self.id += 1;
        let id = self.id;
        let r = match call {
            None => self.send("tools/list", id, json!({})).await?,
            Some((name, args)) => {
                self.send("tools/call", id, json!({"name":name,"arguments":args}))
                    .await?
            }
        };
        if let Some(c) = challenge(&r)? {
            return Ok(c);
        }
        success(&r)?;
        let mut msg = rpc(r, id).await?;
        if !msg["result"].is_object() {
            return Err(InvalidFrame);
        }
        if let Some(token) = &self.token {
            token.check_echo(&msg)?;
        }
        Ok(Outcome::Result(msg["result"].take()))
    }
}
