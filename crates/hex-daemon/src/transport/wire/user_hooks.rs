//! P1-4 User-defined `PreToolUse` / `PostToolUse` hook tables + Stage 1 stubs.

use crate::transport::{Kernel, Session};
use crate::{Error, Result};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, ErrorCode, QueryRequest as Q, QueryResponse as R,
};
use rusqlite::Connection;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS user_hooks(
            hook_id TEXT PRIMARY KEY,
            scope TEXT NOT NULL,
            workspace_scope_id TEXT,
            event TEXT NOT NULL CHECK(event IN ('pre_tool_use','post_tool_use')),
            on_failure TEXT NOT NULL CHECK(on_failure IN ('fail_closed','fail_open')),
            timeout_ms INTEGER NOT NULL DEFAULT 5000 CHECK(timeout_ms BETWEEN 100 AND 30000),
            enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
            spec_json TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS hook_workspace_approvals(
            workspace_scope_id TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            dev INTEGER NOT NULL,
            ino INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending_approval'
                CHECK(status IN ('pending_approval','approved','stale_digest','rejected')),
            approved_at_ms INTEGER,
            approval_receipt_id TEXT,
            hook_ids_json TEXT NOT NULL DEFAULT '[]',
            PRIMARY KEY(workspace_scope_id, rel_path)
        );",
    )?;
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::ListUserHooks { .. } => Err(Error::Rpc(ErrorCode::Unsupported)),
        _ => Err(Error::Invalid),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::UpsertUserHook { .. }
        | C::DeleteUserHook { .. }
        | C::ApproveWorkspaceHookConfig { .. }
        | C::SynthesizeUserHookDraft { .. } => Err(Error::Rpc(ErrorCode::Unsupported)),
        _ => Err(Error::Invalid),
    }
}
