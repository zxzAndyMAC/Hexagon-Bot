//! P1-6B (D61) Single-writer CLI interop lease & Tier 0 declarative adapter manifest tables + Stage 1 stubs.

use crate::transport::{Kernel, Session};
use crate::{Error, Result};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, ErrorCode, QueryRequest as Q, QueryResponse as R,
};
use rusqlite::Connection;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cli_interop_leases(
            lease_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            bot_id TEXT NOT NULL,
            backend_id TEXT NOT NULL,
            native_session_id TEXT,
            state TEXT NOT NULL DEFAULT 'structured_active'
                CHECK(state IN ('structured_active','quiescing_for_cli','cli_pty_owner','reconciling_on_exit')),
            handoff_mode TEXT NOT NULL DEFAULT 'exclusive_lease_handoff'
                CHECK(handoff_mode IN ('shared_service_attach','exclusive_lease_handoff')),
            pty_session_id TEXT,
            pre_switch_watermark_json TEXT,
            reconcile_summary_json TEXT,
            started_at_ms INTEGER NOT NULL,
            reconciled_at_ms INTEGER
        );
        CREATE INDEX IF NOT EXISTS cli_interop_leases_session_idx
            ON cli_interop_leases(session_id, started_at_ms DESC);
        CREATE TABLE IF NOT EXISTS cli_adapter_manifests(
            manifest_id TEXT PRIMARY KEY,
            display_name TEXT NOT NULL,
            bin_path TEXT NOT NULL,
            bin_sha256 TEXT,
            manifest_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
            updated_at_ms INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::GetCliInteropLease { .. } | Q::ListCliAdapterManifests => {
            Err(Error::Rpc(ErrorCode::Unsupported))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::SwitchToCliPty { .. }
        | C::ReconcileCliPtyExit { .. }
        | C::UpsertCliAdapterManifest { .. }
        | C::DeleteCliAdapterManifest { .. } => Err(Error::Rpc(ErrorCode::Unsupported)),
        _ => Err(Error::Invalid),
    }
}
