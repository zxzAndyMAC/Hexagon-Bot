//! P1-3 External MCP server configuration & workspace `.mcp.json` approval.
//!
//! Security boundary: `mcp_servers` stores ONLY `oauth_secret_ref` (an opaque Keychain handle
//! descriptor), NEVER plaintext OAuth access/refresh tokens or client secrets.

use super::*;
use crate::{
    Error, Result,
    mcp::registry::{self, Row},
    transport::{Kernel, Reply, Session},
};
use rusqlite::params;
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_OAUTH_FIELD_BYTES: usize = 2_048;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_servers(
            server_id TEXT PRIMARY KEY,
            display_name TEXT NOT NULL,
            transport_kind TEXT NOT NULL CHECK(transport_kind IN ('stdio','streamable_http')),
            endpoint_or_cmd TEXT NOT NULL,
            args_json TEXT NOT NULL DEFAULT '[]',
            env_keys_json TEXT NOT NULL DEFAULT '[]',
            oauth_secret_ref TEXT,
            protocol_era TEXT NOT NULL DEFAULT 'auto'
                CHECK(protocol_era IN ('auto','era20260728','era20251125')),
            oauth_status_json TEXT NOT NULL DEFAULT '{\"kind\":\"not_required\"}',
            revocation_epoch INTEGER NOT NULL DEFAULT 0,
            workspace_scope_id TEXT,
            enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
            updated_at_ms INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS mcp_workspace_approvals(
            workspace_scope_id TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            dev INTEGER NOT NULL,
            ino INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending_approval'
                CHECK(status IN ('pending_approval','approved','stale_digest','rejected')),
            approved_at_ms INTEGER,
            approval_receipt_id TEXT,
            server_names_json TEXT NOT NULL DEFAULT '[]',
            PRIMARY KEY(workspace_scope_id, rel_path)
        );
        CREATE TABLE IF NOT EXISTS mcp_retired(key TEXT PRIMARY KEY);
        CREATE TRIGGER IF NOT EXISTS mcp_forget AFTER UPDATE OF oauth_secret_ref ON mcp_servers
        WHEN NEW.oauth_secret_ref IS NULL AND json_extract(OLD.oauth_secret_ref,'$.key') IS NOT NULL BEGIN
            INSERT OR IGNORE INTO mcp_retired VALUES(json_extract(OLD.oauth_secret_ref,'$.key'));
        END;
        CREATE TRIGGER IF NOT EXISTS mcp_unbind AFTER DELETE ON workspace_bindings BEGIN
            DELETE FROM mcp_workspace_approvals WHERE workspace_scope_id=OLD.scope;
            UPDATE mcp_servers SET enabled=0,oauth_secret_ref=NULL,revocation_epoch=revocation_epoch+1
            WHERE workspace_scope_id=OLD.scope;
        END;",
    )?;
    Ok(())
}

fn valid_oauth_token_field(s: &str, max_len: usize) -> bool {
    !s.is_empty() && s.len() <= max_len && s.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn valid_loopback_redirect_uri(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    let Some(port_str) = rest.strip_suffix("/callback") else {
        return false;
    };
    !port_str.is_empty()
        && !port_str.starts_with('0')
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|port| port > 0)
}

/// Authenticated private UDS entry point for `Request::CompleteMcpOAuthCallback` (P1-3).
/// Zeroizes `code` and `state` in memory and validates all fields with 0 secret leakage.
pub(in crate::transport) fn complete_oauth_callback(
    k: &Kernel,
    s: &Session,
    server_id: McpServerId,
    state: String,
    code: String,
    issuer: Option<String>,
    redirect_uri: String,
) -> Result<Reply> {
    let state = Zeroizing::new(state);
    let code = Zeroizing::new(code);
    k.gate.application(s)?;
    let sid_ok = !server_id.as_str().trim().is_empty()
        && server_id.as_str().len() <= 128
        && !server_id.as_str().chars().any(char::is_control);
    let issuer_ok = issuer.as_deref().is_some_and(|iss| {
        iss.starts_with("https://") && valid_oauth_token_field(iss, MAX_OAUTH_FIELD_BYTES)
    });
    if !sid_ok
        || !valid_oauth_token_field(state.as_str(), MAX_OAUTH_FIELD_BYTES)
        || !valid_oauth_token_field(code.as_str(), MAX_OAUTH_FIELD_BYTES)
        || !issuer_ok
        || !valid_loopback_redirect_uri(&redirect_uri)
    {
        return Err(Error::Invalid);
    }
    let row = lookup(k, server_id)?;
    k.store.mcp.account(&row)?.complete(
        &k.store,
        &row,
        (
            &state,
            issuer.as_deref().ok_or(Error::Denied)?,
            &redirect_uri,
            &code,
        ),
    )?;
    Ok(Reply::Ok)
}

fn lookup(k: &Kernel, id: McpServerId) -> Result<Row> {
    k.store.db.call(move |db| registry::find(db, id.as_str()))
}
fn discover(k: &Kernel, scope: WorkspaceScopeId) -> Result<Option<McpWorkspaceApproval>> {
    let root = k.directory(&scope)?;
    let _lock = k.store.mcp.boundary.write().map_err(|_| Error::Stopped)?;
    let pin = k
        .store
        .db
        .write(move |db| registry::discover(db, &scope, &root, None))?;
    k.store.drain_mcp_keys()?;
    Ok(pin)
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.principal(s)?;
    let Q::ListExternalMcpServers { workspace_scope_id } = q else {
        return Err(Error::Invalid);
    };
    let workspace_approvals: Vec<_> = workspace_scope_id
        .clone()
        .map(|scope| discover(k, scope))
        .transpose()?
        .flatten()
        .into_iter()
        .collect();
    let servers = k.store.db.call(move |db| {
        Ok(
            registry::rows(db, workspace_scope_id.as_ref().map(|s| s.as_str()))?
                .into_iter()
                .map(|row| row.config)
                .collect(),
        )
    })?;
    fit_frame_vec(servers, |servers| R::ExternalMcpServerList {
        servers,
        workspace_approvals: workspace_approvals.clone(),
    })
}

fn change(
    k: &Kernel,
    id: McpServerId,
    input: Option<McpServerDraftInput>,
    delete: bool,
    check: impl FnOnce(&Connection) -> Result<()> + Send + 'static,
) -> Result<A> {
    let row = lookup(k, id.clone())?;
    if input.is_some() || delete {
        valid(!id.as_str().starts_with("ws-"))?;
    } else {
        row.remote_only()?;
    }
    let account = k.store.mcp.account(&row)?;
    let mut epoch_guard = account
        .refresh_lock
        .current(row.config.revocation_epoch.get())
        .map_err(|_| Error::Stale)?;
    let mut flow = account.publication.lock().map_err(|_| Error::Stopped)?;
    let lock = k.store.mcp.boundary.write().map_err(|_| Error::Stopped)?;
    let server = id.clone();
    let (ack, key) = k.store.db.write(move |db| {
        check(db)?;
        let mut current = registry::find(db, id.as_str())?;
        require(current.config.revocation_epoch == row.config.revocation_epoch)?;
        let epoch = safe(current.config.revocation_epoch.get() + 1)?;
        let key = current.handles.key.take();
        current.handles.pending_scopes.clear();
        let result = if let Some(input) = input {
            valid(input.workspace_scope_id == current.config.workspace_scope_id)?;
            let saved = registry::save(db, id.as_str(), &input, now()?.get(), epoch.get())?;
            A::ExternalMcpServerSaved {
                server: saved.config,
            }
        } else if delete {
            db.execute("DELETE FROM mcp_servers WHERE server_id=?", [id.as_str()])?;
            A::ExternalMcpServerDeleted { server_id: id }
        } else {
            let status = McpOAuthStatus::Revoked {
                revocation_epoch: epoch,
            };
            db.execute(
                "UPDATE mcp_servers SET revocation_epoch=?,oauth_status_json=?,
                oauth_secret_ref=? WHERE server_id=?",
                params![
                    epoch.get() as i64,
                    json(&status)?,
                    json(&current.handles)?,
                    id.as_str()
                ],
            )?;
            A::McpOAuthRevoked {
                server_id: id,
                revocation_epoch: epoch,
            }
        };
        Ok((result, key))
    })?;
    *epoch_guard += 1;
    *flow = None;
    drop(lock);
    drop(flow);
    drop(epoch_guard);
    k.store.mcp.invalidate_external(server.as_str())?;
    if let Some(key) = key {
        k.store.mcp.secrets.remove(key)?;
    }
    Ok(ack)
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.principal(s)?;
    match c {
        C::UpsertExternalMcpServer {
            ref input,
            ref host_approval_receipt_id,
        } => {
            registry::validate(input)?;
            let grant = if input.enabled && input.transport_kind == McpTransportKind::Stdio {
                Some(k.take_grant(s, host_approval_receipt_id.as_ref().ok_or(Error::Denied)?)?)
            } else {
                valid(host_approval_receipt_id.is_none())?;
                None
            };
            let input = input.clone();
            let check = move |db: &Connection| grant.map_or(Ok(()), |g| g.consume(db, &c));
            if let Some(id) = input.server_id.clone() {
                return change(k, id, Some(input), false, check);
            }
            let server = k.store.db.write(move |db| {
                check(db)?;
                Ok(registry::save(
                    db,
                    &format!("ext-{}", Uuid::now_v7().simple()),
                    &input,
                    now()?.get(),
                    0,
                )?
                .config)
            })?;
            Ok(A::ExternalMcpServerSaved { server })
        }
        C::DeleteExternalMcpServer { server_id } => change(k, server_id, None, true, |_| Ok(())),
        C::StartMcpOAuth {
            server_id,
            redirect_uri,
            extra_scopes,
        } => {
            valid(
                valid_loopback_redirect_uri(&redirect_uri)
                    && extra_scopes.len() <= MAX_OAUTH_SCOPES,
            )?;
            let row = lookup(k, server_id)?;
            let result =
                k.store
                    .mcp
                    .account(&row)?
                    .begin(&k.store, &row, &redirect_uri, extra_scopes)?;
            Ok(A::McpOAuthStarted { result })
        }
        C::RevokeMcpOAuth { server_id } => change(k, server_id, None, false, |_| Ok(())),
        C::ApproveWorkspaceMcpConfig {
            ref workspace_scope_id,
            host_approval_receipt_id: Some(ref receipt),
            ..
        } => {
            let grant = k.take_grant(s, receipt)?;
            let root = k.directory(workspace_scope_id)?;
            let _guard = k.store.mcp.boundary.write().map_err(|_| Error::Stopped)?;
            k.store.drain_mcp_keys()?;
            let approval = k
                .store
                .db
                .write(move |db| {
                    grant.consume(db, &c)?;
                    let C::ApproveWorkspaceMcpConfig {
                        workspace_scope_id,
                        expected_sha256,
                        host_approval_receipt_id: Some(receipt),
                        ..
                    } = c
                    else {
                        return Err(Error::Denied);
                    };
                    registry::discover(
                        db,
                        &workspace_scope_id,
                        &root,
                        Some((expected_sha256.as_str(), now()?.get(), receipt)),
                    )
                })?
                .filter(|p| p.status == WorkspaceConfigApprovalStatus::Approved)
                .ok_or(Error::Stale)?;
            Ok(A::WorkspaceMcpConfigApproved { approval })
        }
        _ => Err(Error::Denied),
    }
}

// Use the authenticated session's current Bot. Ambiguous group turns cannot
// borrow another Bot's anchors.
impl registry::Route {
    pub(crate) fn policy(&self, db: &Connection) -> Result<Bot> {
        let summary = SessionSummary::get(db, &self.session)?;
        require(!summary.archived && summary.workspace.scope_id() == Some(&self.scope))?;
        match summary.target {
            SessionTarget::DirectBot { bot_id } => require(bot_id == self.principal)?,
            SessionTarget::GroupChat { group_id } => require(
                Group::get(db, &group_id)?
                    .member_bot_ids
                    .contains(&self.principal)
                    && turns::active(db, &self.session)?
                        .iter()
                        .any(|t| t.bot_id == self.principal),
            )?,
        }
        let bot = Bot::get(db, &self.principal)?;
        require(
            !matches!(
                bot.tool_permissions,
                ToolPermissionProfile::ReadOnly
                    | ToolPermissionProfile::Custom {
                        allow_write: false,
                        ..
                    }
            ) && effective_session_permission(db, &self.session)?
                != hex_core::SessionPermissionMode::ReadOnlyPlan,
        )?;
        Ok(bot)
    }
}
impl Store {
    pub(crate) fn external_route(&self, sid: &str, bot: Option<BotId>) -> Result<registry::Route> {
        let session = SessionId::new(sid);
        self.db.call(move |db| {
            let summary = SessionSummary::get(db, &session)?;
            let scope = summary.workspace.scope_id().cloned().ok_or(Error::Denied)?;
            let principal = match (bot, summary.target) {
                (Some(b), _) | (_, SessionTarget::DirectBot { bot_id: b }) => b,
                _ => {
                    let active = turns::active(db, &session)?;
                    let [one] = active.as_slice() else {
                        return Err(Error::Denied);
                    };
                    one.bot_id.clone()
                }
            };
            let root = workspace::persisted_roots(db, &scope)?
                .into_iter()
                .next()
                .ok_or(Error::Denied)?;
            require(workspace::fingerprint(&root.canonical_path)? == root.directory)?;
            let route = registry::Route {
                scope,
                session,
                principal,
                generation: root.generation,
                path: root.canonical_path,
            };
            route.check(db)?;
            Ok(route)
        })
    }
}

#[cfg(test)]
impl Store {
    pub(crate) fn offline_mcp_session(&self, workspace: WorkspaceScope) -> Result<SessionId> {
        self.db.write(move |db| {
            let bot_id = Bot::all(db)?
                .into_iter()
                .find(|b| b.tool_permissions == ToolPermissionProfile::StandardWorkspace)
                .ok_or(Error::Invalid)?
                .bot_id;
            Ok(
                sessions::create(db, SessionTarget::DirectBot { bot_id }, workspace, None)?
                    .session_id,
            )
        })
    }
}
