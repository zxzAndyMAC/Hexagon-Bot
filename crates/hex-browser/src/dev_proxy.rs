//! Per-session `127.0.0.1:0` HTTP/1.1 + WS forward proxy (`INV-ADE-16, 17`).
//! Dev and public traffic use separate hop gates. Redirects require a new checked hop.

use crate::egress::{DevConnector, DevEgress, DevGrant, DevHop, DevSocket};
use crate::{BrowserError as Error, Result};
use hex_core::SessionId;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown::Both, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use url::{Position, Url};

const MAX_HDR: usize = 64 * 1024;
const MAX_BODY: usize = 16 * 1024 * 1024;
const IO_TO: Duration = Duration::from_secs(5);
const H200: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";
const H400: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
const H403: &[u8] = b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
const H502: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
type Slot = Arc<Mutex<Option<TcpStream>>>;
type GateState<C> = (SessionId, DevEgress<Conn<C>>, Slot, HashSet<String>);

struct Sock<S: DevSocket>(S, SocketAddr, Option<TcpStream>, Slot);
impl<S: DevSocket> DevSocket for Sock<S> {
    fn direct_peer(&self) -> Option<SocketAddr> {
        self.0.direct_peer().filter(|&p| p == self.1)
    }
    fn submit(&mut self, hop: DevHop, url: &str) -> Result<()> {
        self.0.submit(hop, url)?;
        let s = self.2.take().ok_or(Error::Denied)?;
        *self.3.lock().map_err(|_| Error::Disconnected)? = Some(s);
        Ok(())
    }
}

struct Conn<C>(C, Slot);
impl<C: DevConnector + Send + 'static> DevConnector for Conn<C> {
    type Socket = Sock<C::Socket>;
    fn grant(&self, s: SessionId, o: &str) -> Option<DevGrant> {
        self.0.grant(s, o)
    }
    fn resolve_all(&self, h: &str) -> Result<Vec<IpAddr>> {
        self.0.resolve_all(h)
    }
    fn connect_direct(&mut self, addr: SocketAddr) -> Result<Self::Socket> {
        let inner = self.0.connect_direct(addr)?;
        if inner.direct_peer() != Some(addr) {
            return Err(Error::Denied);
        }
        let s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
            .map_err(|_| Error::Disconnected)?;
        if s.peer_addr().ok() != Some(addr) {
            return Err(Error::Denied);
        }
        Ok(Sock(inner, addr, Some(s), Arc::clone(&self.1)))
    }
}

trait HopGate: Send + Sync {
    fn tunnel(&self, host: &str, port: u16) -> Result<TcpStream> {
        self.open_hop(DevHop::Navigation, &format!("https://{host}:{port}"))
    }
    fn register(&self, o: &str) -> Result<()>;
    fn allows(&self, o: &str) -> bool;
    fn open_hop(&self, hop: DevHop, raw: &str) -> Result<TcpStream>;
    fn revoke(&self);
}
impl<C: DevConnector + Send + 'static> HopGate for Mutex<GateState<C>>
where
    C::Socket: Send + 'static,
{
    fn tunnel(&self, host: &str, port: u16) -> Result<TcpStream> {
        let open = |sch| self.open_hop(DevHop::Navigation, &format!("{sch}://{host}:{port}"));
        open("http").or_else(|_| open("https"))
    }
    fn register(&self, o: &str) -> Result<()> {
        let mut g = self.lock().map_err(|_| Error::Denied)?;
        if !g.3.contains(o) {
            g.1.register(o)?;
            g.3.insert(o.to_owned());
        }
        Ok(())
    }
    fn allows(&self, o: &str) -> bool {
        self.lock().is_ok_and(|g| g.3.contains(o))
    }
    fn open_hop(&self, hop: DevHop, raw: &str) -> Result<TcpStream> {
        let mut g = self.lock().map_err(|_| Error::Denied)?;
        *g.2.lock().map_err(|_| Error::Disconnected)? = None;
        let sid = g.0;
        g.1.dispatch(sid, hop, raw)?;
        g.2.lock()
            .map_err(|_| Error::Disconnected)?
            .take()
            .ok_or(Error::Denied)
    }
    fn revoke(&self) {
        if let Ok(mut g) = self.lock() {
            g.1.revoke();
            g.3.clear();
            if let Ok(mut s) = g.2.lock() {
                drop(s.take().map(|st| st.shutdown(Both)));
            }
        }
    }
}

pub(super) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && !matches!(
                    (a, b, c),
                    (0 | 224..=255, _, _)
                        | (100, 64..=127, _)
                        | (192, 0, 0)
                        | (192, 88, 99)
                        | (198, 18..=19, _)
                        | (168, 63, 129)
                )
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

pub(super) fn public_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name.contains('.')
                && ![".localhost", ".local", ".internal", ".home.arpa"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
        }
        Some(url::Host::Ipv4(ip)) => public_ip(ip.into()),
        Some(url::Host::Ipv6(ip)) => public_ip(ip.into()),
        None => false,
    }
}

pub(super) fn checked_peer(answers: &[SocketAddr]) -> Result<SocketAddr> {
    answers
        .first()
        .copied()
        .filter(|_| answers.iter().all(|a| public_ip(a.ip())))
        .ok_or(Error::Denied)
}

struct PublicGate {
    controls: HashSet<u16>,
    revoked: AtomicBool,
}
impl HopGate for PublicGate {
    fn register(&self, _: &str) -> Result<()> {
        Err(Error::Denied)
    }
    fn allows(&self, _: &str) -> bool {
        false
    }
    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }
    fn open_hop(&self, _: DevHop, raw: &str) -> Result<TcpStream> {
        let u = Url::parse(raw).map_err(|_| Error::Denied)?;
        let port = u.port_or_known_default().ok_or(Error::Denied)?;
        if !matches!(u.scheme(), "http" | "https" | "ws" | "wss")
            || !public_host(&u)
            || !u.username().is_empty()
            || u.password().is_some()
            || port == 0
            || self.controls.contains(&port)
            || self.revoked.load(Ordering::Acquire)
        {
            return Err(Error::Denied);
        }
        let host = u.host_str().ok_or(Error::Denied)?.trim_matches(['[', ']']);
        let peers: Vec<_> = (host, port)
            .to_socket_addrs()
            .map_err(|_| Error::Denied)?
            .collect();
        let address = checked_peer(&peers)?;
        if self.revoked.load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
            .map_err(|_| Error::Disconnected)?;
        if stream.peer_addr().ok() != Some(address) || self.revoked.load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        Ok(stream)
    }
}

struct Shared(AtomicBool, Box<dyn HopGate>, Mutex<Vec<TcpStream>>);
fn track(st: &Shared, s: &TcpStream) -> bool {
    if let Ok(mut v) = st.2.lock()
        && !st.0.load(Ordering::Acquire)
    {
        v.retain(|x| x.peer_addr().is_ok());
        v.extend(s.try_clone().ok());
        return true;
    }
    let _ = s.shutdown(Both);
    false
}

pub struct DevProxy {
    port: u16,
    shared: Arc<Shared>,
    accept: Mutex<Option<(TcpListener, JoinHandle<()>)>>,
}
impl DevProxy {
    pub fn start<C: DevConnector + Send + 'static>(sid: SessionId, connector: C) -> Result<Self>
    where
        C::Socket: Send + 'static,
    {
        let slot: Slot = Arc::new(Mutex::new(None));
        let eg = DevEgress::new(sid, Conn(connector, Arc::clone(&slot)));
        let gate = Box::new(Mutex::new((sid, eg, slot, HashSet::new())));
        Self::listen(gate)
    }
    pub(super) fn public(controls: &[u16]) -> Result<Self> {
        Self::listen(Box::new(PublicGate {
            controls: controls.iter().copied().collect(),
            revoked: AtomicBool::new(false),
        }))
    }
    fn listen(gate: Box<dyn HopGate>) -> Result<Self> {
        let ln = TcpListener::bind("127.0.0.1:0").map_err(|_| Error::Disconnected)?;
        let port = ln.local_addr().map_err(|_| Error::Disconnected)?.port();
        let pin = ln.try_clone().map_err(|_| Error::Disconnected)?;
        let shared = Arc::new(Shared(AtomicBool::new(false), gate, Mutex::new(Vec::new())));
        let st = Arc::clone(&shared);
        let accept = Mutex::new(Some((pin, thread::spawn(move || accept_loop(ln, st)))));
        Ok(Self {
            port,
            shared,
            accept,
        })
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn is_revoked(&self) -> bool {
        self.shared.0.load(Ordering::Acquire)
    }
    pub fn allows_origin(&self, o: &str) -> bool {
        !self.is_revoked() && self.shared.1.allows(o)
    }
    pub fn register_origin(&self, o: &str) -> Result<()> {
        if self.is_revoked() {
            return Err(Error::Denied);
        }
        self.shared.1.register(o)
    }
    pub fn revoke(&self) {
        self.shared.0.store(true, Ordering::Release);
        self.shared.1.revoke();
        for i in 0..2 {
            if let Ok(mut v) = self.shared.2.lock() {
                v.drain(..).for_each(|s| drop(s.shutdown(Both)));
            }
            if i == 0
                && let Some((pin, h)) = self.accept.lock().ok().and_then(|mut a| a.take())
                && let Ok(addr) = pin.local_addr()
                && (TcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_ok()
                    || h.is_finished())
            {
                let _ = h.join();
            }
        }
    }
}
impl Drop for DevProxy {
    fn drop(&mut self) {
        self.revoke();
    }
}

fn accept_loop(ln: TcpListener, st: Arc<Shared>) {
    while !st.0.load(Ordering::Acquire) {
        match ln.accept() {
            Ok((mut c, _)) if !st.0.load(Ordering::Acquire) => {
                let s = Arc::clone(&st);
                thread::spawn(move || {
                    let _ = (c.set_nonblocking(false), c.set_read_timeout(Some(IO_TO)));
                    if track(&s, &c)
                        && let Err(code) = serve(&mut c, &s)
                    {
                        let _ = c.write_all(code);
                    }
                    let _ = c.shutdown(Both);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            _ => break,
        }
    }
}

fn read_head(s: &mut TcpStream) -> Option<(Vec<u8>, usize)> {
    let (mut buf, mut tmp) = (Vec::with_capacity(1024), [0u8; 4096]);
    while buf.len() < MAX_HDR {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return (p + 4 <= MAX_HDR).then_some((buf, p + 4));
        }
        let n = s.read(&mut tmp).ok().filter(|&n| n > 0)?;
        buf.extend_from_slice(&tmp[..n]);
    }
    None
}

fn serve(cli: &mut TcpStream, st: &Shared) -> std::result::Result<(), &'static [u8]> {
    let (buf, end) = read_head(cli).ok_or(H400)?;
    let head = std::str::from_utf8(&buf[..end - 4]).map_err(|_| H400)?;
    let mut lines = head.split("\r\n");
    let parts: Vec<&str> = lines.next().unwrap_or("").split(' ').collect();
    let [m, tgt, ver] = *parts.as_slice() else {
        return Err(H400);
    };
    let bad_m = m.is_empty() || m.len() > 16 || !m.bytes().all(|b| b.is_ascii_uppercase());
    if bad_m || !matches!(ver, "HTTP/1.1" | "HTTP/1.0") {
        return Err(H400);
    }
    let (mut fwd, mut host, mut cl, mut te, mut ws) =
        (String::new(), None, None, false, (false, false));
    for line in lines {
        let (k, v) = line.split_once(':').ok_or(H400)?;
        if line.contains(['\r', '\n']) || k.is_empty() || k.bytes().any(|b| b <= 0x20 || b >= 0x7f)
        {
            return Err(H400);
        }
        let (v, lo) = (v.trim(), k.to_ascii_lowercase());
        match lo.as_str() {
            "content-length" => {
                let n: usize = v.parse().map_err(|_| H400)?;
                if n > MAX_BODY || !v.bytes().all(|b| b.is_ascii_digit()) || cl.replace(n).is_some()
                {
                    return Err(H400);
                }
            }
            "transfer-encoding" if v.eq_ignore_ascii_case("chunked") => te = true,
            "transfer-encoding" => return Err(H400),
            "upgrade" => ws.0 |= v.eq_ignore_ascii_case("websocket"),
            "host" => host = Some(v),
            "proxy-connection" | "proxy-authorization" | "keep-alive" => continue,
            "connection" => {
                ws.1 |= v
                    .to_ascii_lowercase()
                    .split(',')
                    .any(|p| p.trim() == "upgrade");
                continue;
            }
            _ => {}
        }
        let _ = write!(fwd, "{k}: {v}\r\n");
    }
    if cl.is_some() && te {
        return Err(H400);
    }
    if m == "CONNECT" {
        let (h, p) = tgt.rsplit_once(':').ok_or(H400)?;
        let port: u16 = p.parse().ok().filter(|&p| p > 0).ok_or(H400)?;
        if h.is_empty() || tgt.contains(['/', '?', '#', '@', '\\']) {
            return Err(H400);
        }
        let up = st.1.tunnel(h, port).map_err(|_| H403)?;
        if track(st, &up) && cli.write_all(H200).is_ok() {
            relay(cli, up);
        }
        return Ok(());
    }
    let is_ws = ws.0 && ws.1;
    let raw = if tgt.starts_with('/') {
        format!("http://{}{tgt}", host.ok_or(H400)?)
    } else {
        tgt.to_owned()
    };
    let u = Url::parse(&raw).map_err(|_| H400)?;
    let h = u.host_str().ok_or(H400)?;
    let p = u.port_or_known_default().filter(|&p| p > 0).ok_or(H400)?;
    let mut up = if is_ws {
        st.1.open_hop(DevHop::WebSocket, &raw.replacen("http", "ws", 1))
    } else {
        st.1.open_hop(DevHop::Navigation, &raw)
    }
    .map_err(|_| H403)?;
    if !track(st, &up) {
        return Ok(());
    }
    let _ = up.set_read_timeout(Some(IO_TO));
    let conn = if is_ws { "Upgrade" } else { "close" };
    let mut out = format!("{m} {} HTTP/1.1\r\n{fwd}", &u[Position::BeforePath..]);
    if host.is_none() {
        let _ = write!(out, "Host: {h}:{p}\r\n");
    }
    let _ = write!(out, "Connection: {conn}\r\n\r\n");
    let bn = if te { -1 } else { cl.unwrap_or(0) as isize };
    if up.write_all(out.as_bytes()).is_err() || send_body(cli, &mut up, &buf[end..], bn).is_err() {
        return Err(H502);
    }
    if is_ws {
        relay(cli, up);
    } else {
        let _ = (send_resp(&mut up, cli), up.shutdown(Both));
    }
    Ok(())
}

fn send_body(c: &mut TcpStream, u: &mut TcpStream, p: &[u8], n: isize) -> io::Result<()> {
    if n > 0 {
        let k = p.len().min(n as usize);
        u.write_all(&p[..k])?;
        let left = (n as usize - k) as u64;
        if left > 0 && io::copy(&mut c.take(left), u)? != left {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    } else if n < 0 {
        u.write_all(p)?;
        let (mut acc, mut buf) = (p.to_vec(), [0u8; 4096]);
        while !acc.ends_with(b"0\r\n\r\n") && acc.len() <= MAX_BODY {
            let r = c.read(&mut buf)?;
            if r == 0 {
                break;
            }
            u.write_all(&buf[..r])?;
            acc.extend_from_slice(&buf[..r]);
        }
    }
    Ok(())
}

fn send_resp(up: &mut TcpStream, cli: &mut TcpStream) -> io::Result<()> {
    if let Some((buf, end)) = read_head(up) {
        let head = std::str::from_utf8(&buf[..end - 4]).map_err(|_| io::ErrorKind::InvalidData)?;
        let mut ls = head.split("\r\n");
        let mut out = format!("{}\r\n", ls.next().ok_or(io::ErrorKind::InvalidData)?);
        for l in ls.filter(|l| !l.to_ascii_lowercase().starts_with("connection:")) {
            let _ = write!(out, "{l}\r\n");
        }
        cli.write_all(format!("{out}Connection: close\r\n\r\n").as_bytes())?;
        cli.write_all(&buf[end..])?;
        let _ = io::copy(up, cli);
    }
    Ok(())
}

fn relay(cli: &mut TcpStream, mut up: TcpStream) {
    let _ = (cli.set_read_timeout(None), up.set_read_timeout(None));
    if let (Ok(mut cr), Ok(mut uw)) = (cli.try_clone(), up.try_clone()) {
        let t = thread::spawn(move || drop((io::copy(&mut cr, &mut uw), uw.shutdown(Both))));
        let _ = io::copy(&mut up, cli);
        let _ = (cli.shutdown(Both), up.shutdown(Both), t.join());
    }
}
