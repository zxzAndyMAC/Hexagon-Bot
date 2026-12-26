#![forbid(unsafe_code)]
//! OAuth decisions over decoded metadata. The host owns TLS, DNS policy, CSPRNG,
//! one-shot callback consumption and zeroizing credentials under the account lock.

use crate::sha256;
use std::collections::BTreeSet;

fn unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~".contains(&b)
}

/// RFC 7636 Appendix B, unpadded base64url of the 32-byte digest.
pub fn pkce_s256(verifier: &str) -> Option<String> {
    if !(43..=128).contains(&verifier.len()) || !verifier.bytes().all(unreserved) {
        return None;
    }
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(43);
    let mut bits = 0u16;
    let mut remaining = 0;
    for &byte in sha256(verifier.as_bytes()).as_bytes() {
        bits = (bits << 8) | u16::from(byte);
        remaining += 8;
        while remaining >= 6 {
            remaining -= 6;
            out.push(alphabet[usize::from((bits >> remaining) & 63)] as char);
        }
    }
    out.push(alphabet[usize::from((bits << 2) & 63)] as char);
    Some(out)
}

// Accept only unambiguous HTTPS identifiers. Never decode path separators,
// remove tenant suffixes, fold path case, or accept query credentials.
fn https_parts(url: &str) -> Option<(String, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || !path
            .bytes()
            .all(|b| unreserved(b) || b"/:@!$&'()*+,;=".contains(&b))
        || path.split('/').any(|s| matches!(s, "." | ".."))
    {
        return None;
    }
    let (mut host, suffix) = if let Some(v6) = authority.strip_prefix('[') {
        let (ip, suffix) = v6.split_once(']')?;
        (
            format!("[{}]", ip.parse::<std::net::Ipv6Addr>().ok()?),
            suffix,
        )
    } else {
        let (name, suffix) = authority.split_at(authority.find(':').unwrap_or(authority.len()));
        if name.len() > 253
            || name.split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || part.starts_with('-')
                    || part.ends_with('-')
                    || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        (name.to_ascii_lowercase(), suffix)
    };
    if !suffix.is_empty() {
        let raw = suffix.strip_prefix(':')?;
        if !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        match raw.parse::<u16>().ok()? {
            0 => return None,
            443 => {}
            p => host.push_str(&format!(":{p}")),
        }
    }
    Some((host, path))
}

pub fn canonical_resource(url: &str) -> Option<String> {
    let (host, path) = https_parts(url)?;
    Some(format!("https://{host}{path}"))
}

fn well_known(id: &str, kind: &str) -> Option<String> {
    let (host, path) = https_parts(id)?;
    Some(format!(
        "https://{host}/.well-known/{kind}{}",
        path.strip_suffix('/').unwrap_or(path)
    ))
}

pub fn protected_resource_metadata_url(resource: &str) -> Option<String> {
    well_known(resource, "oauth-protected-resource")
}

pub fn authorization_server_metadata_url(issuer: &str) -> Option<String> {
    well_known(issuer, "oauth-authorization-server")
}

/// A borrowed credential for the transport's sensitive header builder. No Debug or owned token.
pub struct BearerHeader<'a> {
    pub name: &'static str,
    pub scheme: &'static str,
    pub token: &'a str,
}

pub fn bearer_header<'a>(bound: &str, target: &str, token: &'a str) -> Option<BearerHeader<'a>> {
    let body = token.trim_end_matches('=');
    if body.is_empty()
        || !body
            .bytes()
            .all(|b| unreserved(b) || matches!(b, b'+' | b'/'))
        || canonical_resource(target)? != bound
    {
        return None;
    }
    Some(BearerHeader {
        name: "Authorization",
        scheme: "Bearer",
        token,
    })
}

pub struct AuthorizationServerMetadata<'a> {
    pub issuer: &'a str,
    pub authorization_endpoint: &'a str,
    pub token_endpoint: &'a str,
    pub registration_endpoint: Option<&'a str>,
    pub code_challenge_methods_supported: &'a [&'a str],
    pub client_id_metadata_document_supported: bool,
    pub authorization_response_iss_parameter_supported: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Registration<'a> {
    Cimd(&'a str),
    PreRegistered(&'a str),
    Dcr(&'a str),
}

impl<'a> AuthorizationServerMetadata<'a> {
    /// RFC 9728 and RFC 8414 require exact equality to the identifiers used for discovery.
    pub fn validate(
        &self,
        requested: &str,
        resource: &str,
        issuers: &[&str],
        selected: &str,
    ) -> bool {
        requested == resource
            && canonical_resource(requested).as_deref() == Some(requested)
            && issuers.contains(&selected)
            && self.issuer == selected
            && [
                self.issuer,
                self.authorization_endpoint,
                self.token_endpoint,
            ]
            .into_iter()
            .all(|u| https_parts(u).is_some())
            && self
                .registration_endpoint
                .is_none_or(|u| https_parts(u).is_some())
            && self.code_challenge_methods_supported.contains(&"S256")
            && self.authorization_response_iss_parameter_supported
    }

    /// Include an existing DCR client in the pre-registered slot to avoid duplicate registrations.
    pub fn registration(
        &self,
        cimd: Option<&'a str>,
        client_id: Option<&'a str>,
    ) -> Option<Registration<'a>> {
        if self.client_id_metadata_document_supported
            && let Some(url) = cimd
            && https_parts(url).is_some_and(|(_, path)| path.len() > 1)
        {
            return Some(Registration::Cimd(url));
        }
        if let Some(id) = client_id
            && !id.trim().is_empty()
            && !id.chars().any(char::is_control)
        {
            return Some(Registration::PreRegistered(id));
        }
        self.registration_endpoint
            .filter(|u| https_parts(u).is_some())
            .map(Registration::Dcr)
    }
}

pub fn valid_callback(issuer: &str, state: &str, received_iss: &str, received_state: &str) -> bool {
    https_parts(issuer).is_some()
        && issuer == received_iss
        && !state.is_empty()
        && state.bytes().all(|b| b.is_ascii_graphic())
        && state == received_state
}

pub struct BearerChallenge {
    pub resource_metadata: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
}

fn valid_scope(value: &str) -> bool {
    value.split(' ').all(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
    })
}

impl BearerChallenge {
    pub fn step_up(&self, status: u16, granted: &str) -> Option<String> {
        let extra = self.scope.as_deref()?;
        if !matches!(
            (status, self.error.as_deref()),
            (403, None) | (401 | 403, Some("insufficient_scope"))
        ) || !valid_scope(extra)
            || (!granted.is_empty() && !valid_scope(granted))
        {
            return None;
        }
        let scopes: BTreeSet<_> = granted
            .split_ascii_whitespace()
            .chain(extra.split_ascii_whitespace())
            .collect();
        Some(scopes.into_iter().collect::<Vec<_>>().join(" "))
    }
}

fn http_token(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_|~".contains(c) || c == '`'
}

fn parameter(raw: &str) -> Option<(String, &str)> {
    if let Some(quoted) = raw.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some((value, chars.as_str())),
                '\\' => value.push(chars.next()?),
                _ => value.push(c),
            }
        }
        return None;
    }
    let end = raw.find(|c| !http_token(c)).unwrap_or(raw.len());
    (end > 0).then(|| (raw[..end].to_owned(), &raw[end..]))
}

/// Parse one Bearer challenge, rejecting duplicate parameters and ambiguous boundaries.
pub fn parse_bearer_challenge(header: &str) -> Option<BearerChallenge> {
    if header.len() > 8192
        || !header
            .bytes()
            .all(|b| b.is_ascii_graphic() || b == b' ' || b == b'\t')
    {
        return None;
    }
    let (scheme, mut rest) = header.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut result = BearerChallenge {
        resource_metadata: None,
        scope: None,
        error: None,
    };
    loop {
        let (name, value) = rest.split_once('=')?;
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || !name.chars().all(http_token) || !seen.insert(name.clone()) {
            return None;
        }
        let (value, tail) = parameter(value.trim_start())?;
        match name.as_str() {
            "resource_metadata" => {
                https_parts(&value)?;
                result.resource_metadata = Some(value);
            }
            "scope" if valid_scope(&value) => result.scope = Some(value),
            "scope" => return None,
            "error" => result.error = Some(value),
            _ => {}
        }
        if tail.trim().is_empty() {
            return Some(result);
        }
        rest = tail.trim_start().strip_prefix(',')?;
    }
}

/// Keep one gate per (server, account). Check finish and store the result under
/// the same lock; on rejection the host must drop the zeroizing response.
pub struct RefreshGate<'a> {
    key: (&'a str, &'a str),
    epoch: Option<u64>,
    sequence: u64,
    active: bool,
}

pub struct RefreshTicket<'a> {
    key: (&'a str, &'a str),
    epoch: u64,
    sequence: u64,
}

impl<'a> RefreshGate<'a> {
    pub fn new(server_id: &'a str, account_scope: &'a str, epoch: u64) -> Self {
        Self {
            key: (server_id, account_scope),
            epoch: Some(epoch),
            sequence: 0,
            active: false,
        }
    }
    pub fn epoch(&self) -> Option<u64> {
        self.epoch
    }
    pub fn begin(&mut self) -> Option<RefreshTicket<'a>> {
        if self.active || self.key.0.trim().is_empty() || self.key.1.trim().is_empty() {
            return None;
        }
        let epoch = self.epoch?;
        self.sequence = self.sequence.checked_add(1)?;
        self.active = true;
        Some(RefreshTicket {
            key: self.key,
            epoch,
            sequence: self.sequence,
        })
    }
    pub fn revoke(&mut self) {
        self.active = false;
        self.epoch = self.epoch.and_then(|n| n.checked_add(1));
    }
    pub fn finish(&mut self, ticket: RefreshTicket<'_>) -> bool {
        if !self.active
            || ticket.key != self.key
            || Some(ticket.epoch) != self.epoch
            || ticket.sequence != self.sequence
        {
            return false;
        }
        self.active = false;
        true
    }
}
