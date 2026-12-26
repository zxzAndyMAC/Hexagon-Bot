//! P1-3 External MCP server configuration & workspace `.mcp.json` approval tables + Stage 1 stubs.
//!
//! Security boundary: `mcp_servers` stores ONLY `oauth_secret_ref` (an opaque Keychain handle
//! descriptor), NEVER plaintext OAuth access/refresh tokens or client secrets.

use crate::transport::{Kernel, Reply, Session};
use crate::{Error, Result};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, ErrorCode, McpServerId, QueryRequest as Q,
    QueryResponse as R,
};
use rusqlite::Connection;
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
        );",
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
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|port| port > 0)
}

/// Authenticated private UDS entry point for `Request::CompleteMcpOAuthCallback` (P1-4).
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
    let issuer_ok = issuer
        .as_deref()
        .is_none_or(|iss| iss.starts_with("https://") && valid_oauth_token_field(iss, MAX_OAUTH_FIELD_BYTES));
    if !sid_ok
        || !valid_oauth_token_field(state.as_str(), MAX_OAUTH_FIELD_BYTES)
        || !valid_oauth_token_field(code.as_str(), MAX_OAUTH_FIELD_BYTES)
        || !issuer_ok
        || !valid_loopback_redirect_uri(&redirect_uri)
    {
        return Err(Error::Invalid);
    }
    Ok(Reply::Unsupported)
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::ListExternalMcpServers { .. } => Err(Error::Rpc(ErrorCode::Unsupported)),
        _ => Err(Error::Invalid),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::UpsertExternalMcpServer { .. }
        | C::DeleteExternalMcpServer { .. }
        | C::StartMcpOAuth { .. }
        | C::RevokeMcpOAuth { .. }
        | C::ApproveWorkspaceMcpConfig { .. } => Err(Error::Rpc(ErrorCode::Unsupported)),
        _ => Err(Error::Invalid),
    }
}
