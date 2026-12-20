//! Development traffic is opt-in. The embedding host must isolate the renderer
//! from direct egress (including service workers, DNS, QUIC and proxy fallback)
//! and route every hop through this owner. CDP observations alone cannot do that.
use crate::{BrowserError::Denied, Result};
use hex_core::SessionId;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DevHop {
    Navigation,
    Redirect,
    Subresource,
    WebSocket,
    Retry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DevGrant {
    Owned(SessionId, u64),
    Human(SessionId, u64),
    Control,
}

/// A zero-application-byte connection. Dropping it must close the stream.
/// No proxy, automatic redirect, retry, or alternate resolution inside submit.
pub trait DevSocket {
    fn direct_peer(&self) -> Option<SocketAddr>;
    fn submit(&mut self, hop: DevHop, url: &str) -> Result<()>;
}

/// Trusted service registry. Generation must change on any listener/owner
/// change. Control services take precedence over human and ownership records.
/// Serialize revocation with submit, then call revoke even for idle streams.
pub trait DevConnector {
    type Socket: DevSocket;
    fn grant(&self, session: SessionId, origin: &str) -> Option<DevGrant>;
    fn resolve_all(&self, host: &str) -> Result<Vec<IpAddr>>;
    fn connect_direct(&mut self, address: SocketAddr) -> Result<Self::Socket>;
}

pub struct DevEgress<C: DevConnector> {
    session: SessionId,
    connector: C,
    registrations: Vec<(String, DevGrant)>,
    streams: Vec<C::Socket>,
    revoked: bool,
}

fn endpoint(raw: &str) -> Result<(Url, String, u16)> {
    if raw.len() > 4096
        || raw.contains(['@', '\\', '#'])
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Denied);
    }
    let url = Url::parse(raw).map_err(|_| Denied)?;
    let host = url.host_str().ok_or(Denied)?;
    let port = url
        .port_or_known_default()
        .filter(|p| *p > 0)
        .ok_or(Denied)?;
    let origin = format!("{}://{host}:{port}", url.scheme());
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss")
        || !matches!(host, "localhost" | "127.0.0.1" | "[::1]")
        || !raw
            .strip_prefix(&origin)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(['/', '?']))
    {
        return Err(Denied);
    }
    Ok((url, origin, port))
}

impl<C: DevConnector> DevEgress<C> {
    pub fn new(session: SessionId, connector: C) -> Self {
        Self {
            session,
            connector,
            registrations: Vec::new(),
            streams: Vec::new(),
            revoked: false,
        }
    }

    fn evidence(&self, origin: &str) -> Result<DevGrant> {
        match self.connector.grant(self.session, origin) {
            Some(grant @ (DevGrant::Owned(id, generation) | DevGrant::Human(id, generation)))
                if !self.revoked && id == self.session && generation != 0 =>
            {
                Ok(grant)
            }
            _ => Err(Denied),
        }
    }

    pub fn register(&mut self, origin: &str) -> Result<()> {
        let (_, exact, _) = endpoint(origin)?;
        if origin != exact || self.registrations.len() >= 32 {
            return Err(Denied);
        }
        let grant = self.evidence(origin)?;
        if self.registrations.iter().any(|(old, _)| old == origin) {
            return Err(Denied);
        }
        self.registrations.push((exact, grant));
        Ok(())
    }

    fn recheck(&mut self, origin: &str) -> Result<()> {
        let (_, grant) = self
            .registrations
            .iter()
            .find(|(s, _)| s == origin)
            .ok_or(Denied)?;
        if self.evidence(origin).ok() != Some(*grant) {
            self.revoke();
            return Err(Denied);
        }
        Ok(())
    }

    pub fn dispatch(&mut self, session: SessionId, hop: DevHop, raw: &str) -> Result<()> {
        let (url, origin, port) = endpoint(raw)?;
        if session != self.session
            || self.revoked
            || hop == DevHop::WebSocket && !matches!(url.scheme(), "ws" | "wss")
            || matches!(hop, DevHop::Navigation | DevHop::Subresource)
                && !matches!(url.scheme(), "http" | "https")
        {
            return Err(Denied);
        }
        self.recheck(&origin)?;
        let host = url.host_str().ok_or(Denied)?;
        let answers = self.connector.resolve_all(host)?;
        let mut addresses = answers.iter().map(IpAddr::to_canonical);
        let chosen = addresses.next().ok_or(Denied)?;
        let valid = |ip: IpAddr| match ip {
            IpAddr::V4(v) => v == Ipv4Addr::LOCALHOST && host != "[::1]",
            IpAddr::V6(v) => v == Ipv6Addr::LOCALHOST && host != "127.0.0.1",
        };
        if !valid(chosen) || !addresses.all(valid) {
            return Err(Denied);
        }
        let address = SocketAddr::new(chosen, port);
        self.recheck(&origin)?;
        let mut stream = self.connector.connect_direct(address)?;
        if stream.direct_peer() != Some(address) {
            return Err(Denied);
        }
        self.recheck(&origin)?;
        let persistent = matches!(url.scheme(), "ws" | "wss");
        if persistent && self.streams.len() >= 32 {
            return Err(Denied);
        }
        stream.submit(hop, url.as_str())?;
        if persistent {
            self.streams.push(stream);
        }
        Ok(())
    }

    pub fn revoke(&mut self) {
        self.revoked = true;
        self.registrations.clear();
        self.streams.clear();
    }
}
