//! Public-client OAuth. Only the host owns the nonce source and Keychain.
use super::mcp_http::{Http, Outcome, body, endpoint};
use super::{Denied, TurnCancel, Unavailable};
use crate::Result;
use hex_core::mcp_oauth_policy as policy;
use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use zeroize::{Zeroize, Zeroizing};

#[derive(Deserialize)]
struct Resource {
    resource: String,
    authorization_servers: Vec<String>,
}
#[derive(Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    code_challenge_methods_supported: Vec<String>,
    #[serde(default)]
    client_id_metadata_document_supported: bool,
    authorization_response_iss_parameter_supported: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Client {
    pub issuer: String,
    pub id: String,
}
pub(super) fn challenge(r: &reqwest::Response) -> Result<Option<Outcome>> {
    let status = r.status().as_u16();
    if !matches!(status, 401 | 403) {
        return Ok(None);
    }
    let mut headers = r.headers().get_all("www-authenticate").iter();
    let bearer = headers
        .next()
        .and_then(|h| h.to_str().ok())
        .and_then(policy::parse_bearer_challenge)
        .ok_or(Denied)?;
    if headers.next().is_some() {
        return Err(Denied);
    }
    Ok(Some(Outcome::Challenge { status, bearer }))
}

pub struct Start<'a> {
    pub resource: &'a str,
    pub redirect: &'a str,
    pub scopes: &'a [String],
    pub cimd: Option<&'a str>,
    pub registered: Option<&'a Client>,
    pub persisted: Option<&'a Client>,
    pub state: Zeroizing<String>,
    pub verifier: Zeroizing<String>,
}
pub struct Pending {
    pub client: Client,
    pub scopes: Vec<String>,
    resource: String,
    token_endpoint: String,
    redirect: String,
    state: Zeroizing<String>,
    verifier: Zeroizing<String>,
}

pub fn scopes<'a>(values: impl IntoIterator<Item = &'a str>) -> Result<Vec<String>> {
    let set: BTreeSet<_> = values.into_iter().collect();
    if set.len() > 32
        || set.iter().any(|s| {
            s.is_empty()
                || s.len() > 256
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
        })
    {
        return Err(Denied);
    }
    Ok(set.into_iter().map(String::from).collect())
}

async fn decode<T: DeserializeOwned>(r: reqwest::Response) -> Result<T> {
    if !r.status().is_success() {
        return Err(Unavailable);
    }
    serde_json::from_slice(&body(r).await?).map_err(|_| Denied)
}

impl Http {
    async fn get<T: DeserializeOwned>(&self, uri: &str) -> Result<T> {
        decode(
            self.request(Method::GET, uri)
                .await?
                .send()
                .await
                .map_err(|_| Unavailable)?,
        )
        .await
    }
    pub fn start(&self, input: Start<'_>) -> Result<(Pending, String)> {
        TurnCancel::default().run_once(Duration::from_secs(25), self.discover(input))
    }

    async fn discover(&self, input: Start<'_>) -> Result<(Pending, String)> {
        let resource = policy::canonical_resource(input.resource).ok_or(Denied)?;
        let pkce = policy::pkce_s256(&input.verifier).ok_or(Denied)?;
        let probe = self.probe(&resource).await?;
        let mut requested = input.scopes.to_vec();
        let mut url = policy::protected_resource_metadata_url(&resource).ok_or(Denied)?;
        if probe.headers().contains_key("www-authenticate")
            && let Some(Outcome::Challenge { bearer, .. }) = challenge(&probe)?
        {
            if let Some(metadata) = bearer.resource_metadata {
                url = metadata;
            }
            if let Some(scope) = bearer.scope {
                requested.extend(scope.split(' ').map(String::from));
            }
        } else if !probe.status().is_success()
            && !matches!(probe.status().as_u16(), 400 | 401 | 403 | 404)
        {
            return Err(Denied);
        }
        let scopes = scopes(requested.iter().map(String::as_str))?;
        let prm: Resource = self.get(&url).await?;
        if prm.resource != resource {
            return Err(Denied);
        }
        let issuer = prm.authorization_servers.first().ok_or(Denied)?;
        let metadata: Metadata = self
            .get(&policy::authorization_server_metadata_url(issuer).ok_or(Denied)?)
            .await?;
        let m = policy::AuthorizationServerMetadata {
            issuer: &metadata.issuer,
            authorization_endpoint: &metadata.authorization_endpoint,
            token_endpoint: &metadata.token_endpoint,
            registration_endpoint: metadata.registration_endpoint.as_deref(),
            code_challenge_methods_supported: &metadata
                .code_challenge_methods_supported
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            client_id_metadata_document_supported: metadata.client_id_metadata_document_supported,
            authorization_response_iss_parameter_supported: metadata
                .authorization_response_iss_parameter_supported,
        };
        if !m.validate(&resource, &prm.resource, &[issuer], issuer) {
            return Err(Denied);
        }
        endpoint(m.token_endpoint)?;
        let mut authorize = endpoint(m.authorization_endpoint)?;
        let prior = input
            .registered
            .into_iter()
            .chain(input.persisted)
            .find(|c| c.issuer == *issuer)
            .map(|c| c.id.as_str());
        let id = match m.registration(input.cimd, prior).ok_or(Denied)? {
            policy::Registration::Cimd(id) | policy::Registration::PreRegistered(id) => {
                id.to_owned()
            }
            policy::Registration::Dcr(uri) => {
                #[derive(Deserialize)]
                struct Registered {
                    client_id: String,
                }
                let response = self
                    .request(Method::POST, uri)
                    .await?
                    .header("Content-Type", "application/json")
                    .body(
                        json!({
                            "redirect_uris":[input.redirect],"client_name":"Hexagon",
                            "grant_types":["authorization_code","refresh_token"],
                            "response_types":["code"],"token_endpoint_auth_method":"none"
                        })
                        .to_string(),
                    )
                    .send()
                    .await
                    .map_err(|_| Unavailable)?;
                decode::<Registered>(response).await?.client_id
            }
        };
        if id.is_empty() || id.len() > 2048 || id.chars().any(char::is_control) {
            return Err(Denied);
        }
        authorize.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &id),
            ("redirect_uri", input.redirect),
            ("resource", &resource),
            ("state", &input.state),
            ("code_challenge", &pkce),
            ("code_challenge_method", "S256"),
        ]);
        if !scopes.is_empty() {
            authorize
                .query_pairs_mut()
                .append_pair("scope", &scopes.join(" "));
        }
        Ok((
            Pending {
                resource,
                client: Client {
                    issuer: issuer.clone(),
                    id,
                },
                scopes,
                token_endpoint: metadata.token_endpoint,
                redirect: input.redirect.into(),
                state: input.state,
                verifier: input.verifier,
            },
            authorize.into(),
        ))
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Secret {
    access_token: String,
    refresh_token: Option<String>,
}
impl Drop for Secret {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Tokens {
    secret: Secret,
    resource: String,
    endpoint: String,
    client: Client,
    pub scopes: Vec<String>,
    pub expires_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Reply {
    #[serde(flatten)]
    secret: Secret,
    token_type: String,
    expires_in: Option<u64>,
    scope: Option<String>,
    resource: Option<String>,
}
impl Pending {
    pub fn exchange(
        self,
        http: &Http,
        state: &str,
        issuer: &str,
        redirect: &str,
        code: &str,
        now: u64,
    ) -> Result<Tokens> {
        if self.redirect != redirect
            || !policy::valid_callback(&self.client.issuer, &self.state, issuer, state)
        {
            return Err(Denied);
        }
        let mut tokens = Tokens {
            secret: Secret {
                access_token: String::new(),
                refresh_token: None,
            },
            resource: self.resource,
            endpoint: self.token_endpoint,
            client: self.client,
            scopes: self.scopes,
            expires_ms: None,
        };
        tokens.grant(
            http,
            now,
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect),
                ("code_verifier", &self.verifier),
            ],
        )?;
        Ok(tokens)
    }
}
impl Tokens {
    pub(super) fn bearer(&self, target: &str) -> Result<&str> {
        policy::bearer_header(&self.resource, target, &self.secret.access_token)
            .map(|h| h.token)
            .ok_or(Denied)
    }
    pub fn check_echo(&self, msg: &Value) -> Result<()> {
        let raw = Zeroizing::new(msg.to_string());
        if raw.contains(&self.secret.access_token)
            || self
                .secret
                .refresh_token
                .as_ref()
                .is_some_and(|t| raw.contains(t))
        {
            return Err(Denied);
        }
        Ok(())
    }
    pub fn refresh(&mut self, http: &Http, resource: &str, now: u64) -> Result<()> {
        self.bearer(resource)?;
        let refresh = Zeroizing::new(self.secret.refresh_token.clone().ok_or(Denied)?);
        self.grant(
            http,
            now,
            &[("grant_type", "refresh_token"), ("refresh_token", &refresh)],
        )
    }
    fn grant(&mut self, http: &Http, now: u64, fields: &[(&str, &str)]) -> Result<()> {
        use std::fmt::Write;
        let mut data = String::new();
        for (name, value) in [
            ("resource", self.resource.as_str()),
            ("client_id", &self.client.id),
        ]
        .into_iter()
        .chain(fields.iter().copied())
        {
            if !data.is_empty() {
                data.push('&');
            }
            data.push_str(name);
            data.push('=');
            for byte in value.bytes() {
                if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                    data.push(char::from(byte));
                } else {
                    write!(data, "%{byte:02X}").map_err(|_| Denied)?;
                }
            }
        }
        let exchange = || {
            TurnCancel::default().run_once(Duration::from_secs(20), async {
                let r = http
                    .request(Method::POST, &self.endpoint)
                    .await?
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(data)
                    .send()
                    .await
                    .map_err(|_| Unavailable)?;
                decode(r).await
            })
        };
        let reply: Reply = std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().name("mcp-grant".into());
            let job = thread
                .spawn_scoped(scope, exchange)
                .map_err(|_| Unavailable)?;
            job.join().map_err(|_| Unavailable)?
        })?;
        if !reply.token_type.eq_ignore_ascii_case("bearer")
            || reply.resource.is_some_and(|s| s != self.resource)
            || reply
                .secret
                .refresh_token
                .as_ref()
                .is_some_and(|s| s.is_empty())
            || policy::bearer_header(&self.resource, &self.resource, &reply.secret.access_token)
                .is_none()
        {
            return Err(Denied);
        }
        if let Some(scope) = &reply.scope {
            let granted = scopes(scope.split(' '))?;
            if !self.scopes.is_empty() && granted.iter().any(|s| !self.scopes.contains(s)) {
                return Err(Denied);
            }
            self.scopes = granted;
        }
        self.expires_ms = reply
            .expires_in
            .map(|s| now.checked_add(s.checked_mul(1000)?))
            .map(|v| v.ok_or(Denied))
            .transpose()?;
        let mut secret = reply.secret;
        if secret.refresh_token.is_none() {
            secret.refresh_token = self.secret.refresh_token.take();
        }
        self.secret = secret;
        Ok(())
    }
}

// Lock order is flight then publication. Revocation never waits on network I/O.
pub struct RefreshLock {
    flight: std::sync::Mutex<()>,
    revocation_epoch: std::sync::Mutex<u64>,
}
impl RefreshLock {
    pub fn new(epoch: u64) -> Self {
        Self {
            flight: Default::default(),
            revocation_epoch: std::sync::Mutex::new(epoch),
        }
    }
    pub fn single_flight(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.flight.lock().map_err(|_| Denied)
    }
    pub fn current(&self, issued: u64) -> Result<std::sync::MutexGuard<'_, u64>> {
        let epoch = self.revocation_epoch.lock().map_err(|_| Denied)?;
        if *epoch != issued {
            return Err(super::Stale);
        }
        Ok(epoch)
    }
}
