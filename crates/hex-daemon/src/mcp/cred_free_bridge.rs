//! OAuth account state stays on the daemon side of the stdio bridge.
//! Network I/O never holds the publication lock, so logout can always win.
use super::{
    Hub,
    registry::{self, Row, encode, safe},
};
use crate::{Error, Result, store::Store};
use hex_agent::live::{
    mcp_http::{Http, Outcome},
    mcp_oauth::{self, Pending, Tokens},
};
use hex_protocol::{McpOAuthStartResult, McpOAuthStatus as Status, McpTransportKind, SafeU64};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, UNIX_EPOCH},
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Default)]
pub(crate) struct Accounts(Mutex<HashMap<(String, String), Arc<Account>>>);
pub(crate) struct Account {
    pub refresh_lock: mcp_oauth::RefreshLock,
    pub publication: Mutex<Option<Flow>>,
}
pub(crate) struct Flow {
    pending: Pending,
    epoch: SafeU64,
    until: Instant,
}

fn now() -> Result<u64> {
    Ok(UNIX_EPOCH
        .elapsed()
        .map_err(|_| Error::Stopped)?
        .as_millis() as u64)
}
fn nonce() -> Result<Zeroizing<String>> {
    let mut b = Zeroizing::new([0u8; 32]);
    SystemRandom::new()
        .fill(b.as_mut())
        .map_err(|_| Error::Stopped)?;
    Ok(Zeroizing::new(
        b.iter().map(|n| format!("{n:02x}")).collect(),
    ))
}

impl Hub {
    pub(crate) fn account(&self, row: &Row) -> Result<Arc<Account>> {
        let scope = row
            .config
            .workspace_scope_id
            .as_ref()
            .map_or("global", |s| s.as_str());
        let key = (row.config.server_id.to_string(), scope.to_owned());
        let mut map = self.accounts.0.lock().map_err(|_| Error::Stopped)?;
        map.retain(|_, a| {
            Arc::strong_count(a) > 1
                || a.publication.try_lock().map_or(true, |p| {
                    p.as_ref().is_some_and(|f| f.until > Instant::now())
                })
        });
        Ok(map
            .entry(key)
            .or_insert_with(|| {
                Arc::new(Account {
                    refresh_lock: mcp_oauth::RefreshLock::new(row.config.revocation_epoch.get()),
                    publication: Mutex::new(None),
                })
            })
            .clone())
    }
}
impl Row {
    pub(super) fn requested(&self, mut extra: Vec<String>) -> Result<Vec<String>> {
        extra.extend_from_slice(&self.handles.pending_scopes);
        match &self.config.oauth_status {
            Status::Authorized {
                granted_scopes: s, ..
            }
            | Status::StepUpRequired {
                required_scopes: s, ..
            } => extra.extend_from_slice(s),
            _ => {}
        }

        mcp_oauth::scopes(extra.iter().map(String::as_str)).map_err(|_| Error::Denied)
    }
    pub(super) fn pending_browser(&mut self, store: &Store, scopes: Vec<String>) -> Result<()> {
        self.handles.pending_scopes = scopes;
        self.status(store, Status::PendingBrowser)
    }
    fn reload(&self, store: &Store) -> Result<Self> {
        let row = self.clone();
        store.db.call(move |db| row.revalidate(db))
    }
    fn revalidate(&self, db: &rusqlite::Connection) -> Result<Self> {
        let next = registry::find(db, self.config.server_id.as_str())?;
        registry::check_pin(db, &next.config)?;
        if !next.config.enabled
            || next.config.revocation_epoch != self.config.revocation_epoch
            || next.config.endpoint_or_cmd != self.config.endpoint_or_cmd
        {
            return Err(Error::Stale);
        }
        Ok(next)
    }
    fn status(&self, store: &Store, status: Status) -> Result<()> {
        let row = self.clone();
        store.db.call(move |db| {
            row.revalidate(db)?;
            row.write_status(db, status)
        })
    }
    fn write_status(&self, db: &rusqlite::Connection, status: Status) -> Result<()> {
        let c = &self.config;
        let args = (
            encode(&status)?,
            encode(&self.handles)?,
            c.server_id.to_string(),
            c.revocation_epoch.get() as i64,
        );
        if db.execute(
            "UPDATE mcp_servers SET oauth_status_json=?,oauth_secret_ref=? WHERE
                server_id=? AND revocation_epoch=? AND enabled=1",
            args,
        )? != 1
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
    pub(crate) fn remote_only(&self) -> Result<()> {
        if self.config.transport_kind != McpTransportKind::StreamableHttp {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

impl Account {
    pub(crate) fn begin(
        &self,
        store: &Store,
        row: &Row,
        redirect: &str,
        extra: Vec<String>,
    ) -> Result<McpOAuthStartResult> {
        row.remote_only()?;
        let _lock = self
            .refresh_lock
            .single_flight()
            .map_err(|_| Error::Stopped)?;
        let mut row = row.reload(store)?;
        let extra = row.requested(extra)?;
        let state = nonce()?;
        let cimd = std::env::var("HEX_MCP_CIMD_URL").ok();
        let client = std::env::var("HEX_MCP_CLIENT_ID")
            .ok()
            .zip(std::env::var("HEX_MCP_ISSUER").ok())
            .map(|(id, issuer)| mcp_oauth::Client { id, issuer });
        let (pending, authorize_url) = Http::default()
            .start(mcp_oauth::Start {
                resource: &row.config.endpoint_or_cmd,
                redirect,
                scopes: &extra,
                cimd: cimd.as_deref(),
                registered: client.as_ref(),
                persisted: row.handles.registration.as_ref(),
                state: state.clone(),
                verifier: nonce()?,
            })
            .map_err(|_| Error::Denied)?;
        let mut guard = self.publication.lock().map_err(|_| Error::Stopped)?;
        row.reload(store)?;
        row.handles.registration = Some(pending.client.clone());
        row.pending_browser(store, pending.scopes.clone())?;
        let result = McpOAuthStartResult {
            server_id: row.config.server_id,
            authorize_url,
            state: state.to_string(),
            expected_issuer: Some(pending.client.issuer.clone()),
            requested_scopes: pending.scopes.clone(),
            expires_at_ms: safe(now()? + 180000)?,
        };
        *guard = Some(Flow {
            pending,
            epoch: row.config.revocation_epoch,
            until: Instant::now() + Duration::from_secs(180),
        });
        Ok(result)
    }
    pub(crate) fn complete(
        &self,
        store: &Store,
        row: &Row,
        callback: (&str, &str, &str, &str),
    ) -> Result<()> {
        row.remote_only()?;
        let _lock = self
            .refresh_lock
            .single_flight()
            .map_err(|_| Error::Stopped)?;
        let flow = self
            .publication
            .lock()
            .map_err(|_| Error::Stopped)?
            .take()
            .ok_or(Error::Denied)?;
        let row = row.reload(store)?;
        if Instant::now() >= flow.until || flow.epoch != row.config.revocation_epoch {
            return Err(Error::Denied);
        }
        let (state, iss, redirect, code) = callback;
        let tokens = flow
            .pending
            .exchange(&Http::default(), state, iss, redirect, code, now()?)
            .map_err(|_| Error::Denied)?;
        self.publish(store, &row, &tokens)
    }

    fn publish(&self, store: &Store, row: &Row, tokens: &Tokens) -> Result<()> {
        let _epoch = self
            .refresh_lock
            .current(row.config.revocation_epoch.get())
            .map_err(|_| Error::Stale)?;
        let status = Status::Authorized {
            granted_scopes: tokens.scopes.clone(),
            expires_at_ms: tokens.expires_ms.map(safe).transpose()?,
            revocation_epoch: row.config.revocation_epoch,
        };
        let bytes = Zeroizing::new(serde_json::to_vec(tokens).map_err(|_| Error::Invalid)?);
        store.publish_mcp(row, status, bytes)
    }

    fn access(
        &self,
        store: &Store,
        row: &Row,
        invalid: Option<Uuid>,
    ) -> Result<Option<(Uuid, Tokens)>> {
        let _flight = self
            .refresh_lock
            .single_flight()
            .map_err(|_| Error::Stopped)?;
        let row = row.reload(store)?;
        let key = match row.config.oauth_status {
            Status::NotRequired if row.handles.key.is_none() => return Ok(None),
            Status::Authorized { .. } => row.handles.key.ok_or(Error::Denied)?,
            _ => return Err(Error::Denied),
        };
        let mut tokens: Tokens =
            serde_json::from_slice(&store.mcp.secrets.read(key)?).map_err(|_| Error::Denied)?;
        let now = now()?;
        if invalid == Some(key) || tokens.expires_ms.is_some_and(|e| e <= now + 5000) {
            tokens
                .refresh(&Http::default(), &row.config.endpoint_or_cmd, now)
                .map_err(|_| Error::Denied)?;
            self.publish(store, &row, &tokens)?;
            return Ok(Some((
                row.reload(store)?.handles.key.ok_or(Error::Stale)?,
                tokens,
            )));
        }
        Ok(Some((key, tokens)))
    }

    pub(super) fn remote(
        &self,
        store: &Store,
        row: &Row,
        call: Option<(&str, Value)>,
        verify: impl Fn() -> bool + Send + 'static,
    ) -> Result<Value> {
        row.remote_only()?;
        let access = self.access(store, row, None)?;
        let token = access.as_ref().map(|(_, t)| t);
        row.reload(store)?;
        let link = row.link.as_ref().ok_or(Error::Stale)?;
        let response = link
            .execute(
                token.cloned(),
                call.map(|(n, v)| (n.into(), v)),
                Box::new(verify),
            )
            .map_err(|e| {
                if e == hex_agent::AgentError::Stale {
                    Error::Stale
                } else {
                    Error::Denied
                }
            })?;
        let mut current = row.reload(store)?;
        match response {
            Outcome::Result(value) => Ok(value),
            Outcome::Challenge { status, bearer } => {
                if let Some(token) = token {
                    token
                        .check_echo(&serde_json::json!(&bearer.scope))
                        .map_err(|_| Error::Denied)?;
                }
                let granted = token.map(|t| t.scopes.join(" ")).unwrap_or_default();
                if let Some(next) = bearer.step_up(status, &granted) {
                    let _guard = self.publication.lock().map_err(|_| Error::Stopped)?;
                    current = current.reload(store)?;
                    if current.handles.key == access.as_ref().map(|a| a.0) {
                        current.status(
                            store,
                            Status::StepUpRequired {
                                required_scopes: mcp_oauth::scopes(next.split(' '))
                                    .map_err(|_| Error::Denied)?,
                                revocation_epoch: current.config.revocation_epoch,
                            },
                        )?;
                    }
                } else if status == 401
                    && bearer.error.as_deref() == Some("invalid_token")
                    && let Some((key, _)) = access
                {
                    self.access(store, row, Some(key))?;
                }
                Err(Error::Denied)
            }
        }
    }
}

impl Store {
    pub(super) fn publish_mcp(
        &self,
        row: &Row,
        status: Status,
        bytes: Zeroizing<Vec<u8>>,
    ) -> Result<()> {
        let row = row.clone();
        self.mcp.mcp_db.get_or_init(|| self.db.clone());
        let vault = self.mcp.secrets.clone();
        // One actor job serializes the final pin check, key write and publication with unbind/discovery.
        self.db.call(move |db| {
            let mut row = row.revalidate(db)?;
            let key = Uuid::now_v7();
            let old = row.handles.key.replace(key);
            row.handles.pending_scopes.clear();
            vault.put(key, &bytes)?;
            if let Err(e) = row.write_status(db, status) {
                vault.remove(key)?;
                return Err(e);
            }
            if let Some(k) = old {
                vault.remove(k)?;
            }
            Ok(())
        })
    }
}

use ring::hmac;
pub(super) fn mint_session_token() -> Result<(Zeroizing<String>, hmac::Key, hmac::Tag)> {
    let token = nonce()?;
    let key =
        hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).map_err(|_| Error::Stopped)?;
    let tag = hmac::sign(&key, token.as_bytes());
    Ok((token, key, tag))
}
