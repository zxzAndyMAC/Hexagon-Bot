//! P1-6B (D61) Single-writer Chat <-> Native CLI lease & Tier 0 declarative adapter manifests.

use super::*;
use crate::pty::cli_lease::{
    build_native_cli_spec, build_tier0_cli_spec, capture_watermark, evaluate_exit_reconciliation,
    resolve_agent, validate_protocol_manifest, verify_executable_sha256,
};
use hex_core::cli_interop::{CliLease, ExitRoute, HandoffProof};
use rusqlite::{OptionalExtension, params};
use std::path::Path;

const PROOF: HandoffProof = HandoffProof {
    turn_idle: true,
    bindings_flushed: true,
    watermark_saved: true,
    structured_writer_stopped: true,
    shell_env_approved: true,
    binding_root_verified: true,
};
const SEL: &str = "SELECT lease_id,session_id,bot_id,backend_id,native_session_id,state,\
    handoff_mode,pty_session_id,pre_switch_watermark_json,reconcile_summary_json,started_at_ms,\
    reconciled_at_ms FROM cli_interop_leases";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS cli_interop_leases(
            lease_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, bot_id TEXT NOT NULL,
            backend_id TEXT NOT NULL, native_session_id TEXT,
            state TEXT NOT NULL DEFAULT 'structured_active' CHECK(state IN ('structured_active','quiescing_for_cli','cli_pty_owner','reconciling_on_exit')),
            handoff_mode TEXT NOT NULL DEFAULT 'exclusive_lease_handoff' CHECK(handoff_mode IN ('shared_service_attach','exclusive_lease_handoff')),
            pty_session_id TEXT, pre_switch_watermark_json TEXT, reconcile_summary_json TEXT,
            started_at_ms INTEGER NOT NULL, reconciled_at_ms INTEGER);
        CREATE INDEX IF NOT EXISTS cli_interop_leases_session_idx ON cli_interop_leases(session_id, started_at_ms DESC);
        CREATE TABLE IF NOT EXISTS cli_adapter_manifests(
            manifest_id TEXT PRIMARY KEY, display_name TEXT NOT NULL, bin_path TEXT NOT NULL,
            bin_sha256 TEXT, manifest_json TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)), updated_at_ms INTEGER NOT NULL DEFAULT 0);",
    )?;
    Ok(())
}

/// Returns `true` when `(session_id, bot_id)` holds a non-idle D61 CLI lease.
pub(super) fn has_active_cli_lease(db: &Connection, sid: &SessionId, bid: &BotId) -> Result<bool> {
    let q = "SELECT EXISTS(SELECT 1 FROM cli_interop_leases WHERE session_id=?1 AND bot_id=?2 AND state!='structured_active')";
    Ok(db.query_row(q, params![sid.as_str(), bid.as_str()], |r| r.get(0))?)
}

fn set_state(k: &Kernel, lid: &UuidV7, state: &'static str) -> Result<()> {
    let id = lid.as_str().to_owned();
    k.store.db.write(move |db| {
        let q = "UPDATE cli_interop_leases SET state=?2 WHERE lease_id=?1";
        db.execute(q, params![id, state])?;
        Ok(())
    })
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::GetCliInteropLease { session_id } => {
            let sid = session_id.clone();
            let lease = k.store.db.call(move |db| {
                let _ = SessionSummary::get(db, &sid)?;
                let sql = format!("{SEL} WHERE session_id=?1 ORDER BY started_at_ms DESC LIMIT 1");
                let row = db
                    .query_row(&sql, [sid.as_str()], Kernel::decode_cli_lease_row)
                    .optional()?;
                Ok(row.map(|(v, _)| v))
            })?;
            Ok(R::CliInteropLeaseDetail {
                session_id,
                lease: lease.map(Box::new),
            })
        }
        Q::ListCliAdapterManifests => {
            let manifests = k.store.db.call(|db| {
                let q = "SELECT manifest_json FROM cli_adapter_manifests ORDER BY manifest_id ASC";
                let mut st = db.prepare(q)?;
                st.query_map([], |r| r.get::<_, String>(0))?
                    .map(|r| decode(r?))
                    .collect::<Result<Vec<_>>>()
            })?;
            Ok(R::CliAdapterManifestList { manifests })
        }
        _ => Err(Error::Invalid),
    }
}

fn executable_error(err: crate::pty::ExecVerifyError) -> Error {
    use crate::pty::ExecVerifyError::*;
    Error::Public(
        ErrorCode::ValidationFailed,
        match err {
            Missing => "Executable file does not exist at the specified path.",
            NonCanonicalOrSymlink => {
                "Use a canonical absolute executable path without symbolic links."
            }
            Permissions => {
                "Check executable file permissions and ensure it is not group or world writable."
            }
            DigestMismatch => "Executable SHA-256 digest does not match.",
        },
    )
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::UpsertCliAdapterManifest { mut manifest, .. } => {
            let invalid = |reason| Error::Public(ErrorCode::ValidationFailed, reason);
            clean_display_label(&manifest.display_name, 128)
                .map_err(|_| invalid("Enter a valid CLI display name."))?;
            let (_, sha) =
                verify_executable_sha256(&manifest.bin_path, manifest.bin_sha256.as_ref())
                    .map_err(executable_error)?;
            manifest.bin_sha256 = Some(sha.to_hex().into());
            validate_protocol_manifest(&manifest, sha)?;
            manifest.updated_at_ms = now()?;
            let (raw, m) = (json(&manifest)?, manifest.clone());
            k.store.db.write(move |db| {
                let q = "INSERT INTO cli_adapter_manifests VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(manifest_id) DO UPDATE SET display_name=excluded.display_name,bin_path=excluded.bin_path,bin_sha256=excluded.bin_sha256,manifest_json=excluded.manifest_json,enabled=excluded.enabled,updated_at_ms=excluded.updated_at_ms";
                let s_hex = m.bin_sha256.as_ref().map(Sha256Hex::as_str);
                let args = params![m.manifest_id, m.display_name, m.bin_path, s_hex, raw, i64::from(m.enabled), m.updated_at_ms.get() as i64];
                db.execute(q, args)?;
                Ok(())
            })?;
            Ok(A::CliAdapterManifestSaved { manifest })
        }
        C::DeleteCliAdapterManifest { manifest_id } => {
            let mid = manifest_id.clone();
            k.store.db.write(move |db| {
                let n = db.execute(
                    "DELETE FROM cli_adapter_manifests WHERE manifest_id=?1",
                    [mid],
                )?;
                require(n > 0).map_err(|_| Error::Rpc(ErrorCode::NotFound))
            })?;
            Ok(A::CliAdapterManifestDeleted { manifest_id })
        }
        C::SwitchToCliPty {
            session_id,
            bot_id,
            manifest_id,
            cols,
            rows,
        } => switch_to_cli(k, s, session_id, bot_id, manifest_id, cols, rows),
        C::ReconcileCliPtyExit {
            session_id,
            lease_id,
            exit_code,
        } => reconcile_exit_cmd(k, s, session_id, lease_id, exit_code.is_some()),
        _ => Err(Error::Invalid),
    }
}

fn switch_to_cli(
    k: &Kernel,
    s: &Session,
    sid: SessionId,
    bid: BotId,
    mid: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<A> {
    let (sid_q, bid_q) = (sid.clone(), bid.clone());
    let (sum, back_id, nid, perm, manifest) = k.store.db.call(move |db| {
        let sum = SessionSummary::get(db, &sid_q)?;
        let ch = FallbackChain::get(db, &Bot::get(db, &bid_q)?.fallback_chain_id)?;
        let back_id = ch.slots.first().map(|x| x.backend_id.clone()).ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let qn = "SELECT native_id FROM native_turns WHERE session=?1 AND subject=?2 AND native_id IS NOT NULL LIMIT 1";
        let nid: Option<String> = db.query_row(qn, params![sid_q.as_str(), bid_q.as_str()], |r| r.get(0)).optional()?;
        if Kernel::cli_writer_busy(db, &sid_q, &bid_q, nid.as_deref())? {
            return Err(Error::Rpc(ErrorCode::Conflict));
        }
        let m = match mid {
            Some(id) => {
                let qm = "SELECT manifest_json FROM cli_adapter_manifests WHERE manifest_id=?1 AND enabled=1";
                let raw: String = db.query_row(qm, [id], |r| r.get(0)).optional()?.ok_or(Error::Rpc(ErrorCode::NotFound))?;
                Some(decode::<CliAdapterManifest>(raw)?)
            }
            None => None,
        };
        let perm = turns::approval::effective_session_permission(db, &sid_q)?;
        Ok((sum, back_id, nid, perm, m))
    })?;
    let scope = sum.workspace.scope_id().cloned().ok_or(Error::Denied)?;
    let (root, home) = (k.directory(&scope)?, k.home()?);
    let mut fsm = CliLease::new(nid.as_deref().unwrap_or(sid.as_str())).ok_or(Error::Invalid)?;
    let ticket = fsm.request().ok_or(Error::Rpc(ErrorCode::Conflict))?;
    let (lid, started) = (UuidV7::new(fresh()), now()?);
    let (spec, agent, tier0) = if let Some(m) = manifest {
        let expected = m.bin_sha256.as_ref().ok_or(Error::Public(
            ErrorCode::ValidationFailed,
            "Save the CLI manifest to pin its executable first.",
        ))?;
        let (_, sha) =
            verify_executable_sha256(&m.bin_path, Some(expected)).map_err(executable_error)?;
        (
            build_tier0_cli_spec(&m, sha, nid.as_deref(), &root)?,
            None,
            true,
        )
    } else {
        let (name, bin) = k.resolve_cli_backend_bin(&back_id)?;
        let a = resolve_agent(&name).ok_or(Error::Rpc(ErrorCode::Unsupported))?;
        (
            build_native_cli_spec(a, Path::new(&bin), nid.as_deref(), &root, &home)?,
            Some(a),
            false,
        )
    };
    let cache = k.store.root.join("telemetry-cache");
    let wm = json(&capture_watermark(
        &root, &home, agent, tier0, perm, &cache,
    )?)?;
    let (lw, sw, bw, bkw, nw) = (
        lid.clone(),
        sid.clone(),
        bid.clone(),
        back_id.clone(),
        nid.clone(),
    );
    k.store.db.write(move |db| {
        if Kernel::cli_writer_busy(db, &sw, &bw, nw.as_deref())? {
            return Err(Error::Rpc(ErrorCode::Conflict));
        }
        let q = "INSERT INTO cli_interop_leases(lease_id,session_id,bot_id,backend_id,native_session_id,state,handoff_mode,pre_switch_watermark_json,started_at_ms) VALUES(?1,?2,?3,?4,?5,'quiescing_for_cli','exclusive_lease_handoff',?6,?7)";
        let args = params![lw.as_str(), sw.as_str(), bw.as_str(), bkw.as_str(), nw, wm, started.get() as i64];
        db.execute(q, args)?;
        Ok(())
    })?;
    if !fsm.handoff(&ticket, PROOF) {
        return Err(Error::Rpc(ErrorCode::Conflict));
    }
    let dims = PtyDimensions {
        cols: cols.unwrap_or(120).clamp(20, 4096),
        rows: rows.unwrap_or(36).clamp(5, 4096),
    };
    let pty = match k.start_cli_pty(s, sid.clone(), Some(scope), spec, dims) {
        Ok(p) => p,
        Err(e) => {
            let _ = set_state(k, &lid, "structured_active");
            return Err(e);
        }
    };
    let (lu, pu) = (lid.clone(), pty.pty_session_id.clone());
    k.store.db.write(move |db| {
        let q = "UPDATE cli_interop_leases SET state='cli_pty_owner',pty_session_id=?2 WHERE lease_id=?1";
        db.execute(q, params![lu.as_str(), pu.as_str()])?;
        Ok(())
    })?;
    k.changes.notify();
    let lease = CliInteropLeaseView {
        lease_id: lid,
        session_id: sid,
        bot_id: bid,
        backend_id: back_id,
        native_session_id: nid,
        state: CliInteropLeaseState::CliPtyOwner,
        handoff_mode: CliInteropHandoffMode::ExclusiveLeaseHandoff,
        pty_session_id: Some(pty.pty_session_id),
        started_at_ms: started,
        reconciled_at_ms: None,
        last_reconcile: None,
    };
    Ok(A::CliPtySwitched {
        lease: Box::new(lease),
    })
}

fn reconcile_exit_cmd(
    k: &Kernel,
    s: &Session,
    sid: SessionId,
    lid: UuidV7,
    natural_exit: bool,
) -> Result<A> {
    let (sl, ll) = (sid.clone(), lid.clone());
    let (mut lease, wm_json, scope, perm) = k.store.db.call(move |db| {
        let sql = format!("{SEL} WHERE lease_id=?1 AND session_id=?2");
        let (l, wm) = db
            .query_row(
                &sql,
                params![ll.as_str(), sl.as_str()],
                Kernel::decode_cli_lease_row,
            )
            .optional()?
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        if l.state == CliInteropLeaseState::QuiescingForCli {
            return Err(Error::Rpc(ErrorCode::Conflict));
        }
        let sc = SessionSummary::get(db, &sl)?
            .workspace
            .scope_id()
            .cloned()
            .ok_or(Error::Denied)?;
        Ok((
            l,
            wm,
            sc,
            turns::approval::effective_session_permission(db, &sl)?,
        ))
    })?;
    if lease.state == CliInteropLeaseState::StructuredActive {
        let summary = lease
            .last_reconcile
            .clone()
            .ok_or(Error::Rpc(ErrorCode::Conflict))?;
        return Ok(A::CliPtyExitReconciled {
            lease: Box::new(lease),
            summary,
        });
    }
    let pty_id = lease.pty_session_id.as_ref().ok_or(Error::Invalid)?;
    let grace = if natural_exit { 1_500 } else { 150 };
    let (cleanup, raw_tail) = match k.wait_and_take_cli_pty_tail(s, pty_id, grace) {
        Ok((ProcessCleanupStatus::Confirmed, tail)) if (k.cleanup_check)() => {
            (ProcessCleanupStatus::Confirmed, tail)
        }
        Ok((ProcessCleanupStatus::Confirmed, _)) => (ProcessCleanupStatus::Unknown, String::new()),
        Ok(pair) => pair,
        Err(Error::Rpc(ErrorCode::NotFound)) => {
            // D61 fail-closed: `NotFound` alone NEVER proves process-group exit.
            // Require explicit exit proof (either confirmed in-memory revoke/reap or durable
            // `ReconcilingOnExit` persisted only after `Cleanup::Confirmed` + `cleanup_check`).
            let proven = k.resources.terminals.cli_exit_confirmed(pty_id)
                || lease.state == CliInteropLeaseState::ReconcilingOnExit;
            if proven {
                (ProcessCleanupStatus::Confirmed, String::new())
            } else {
                (ProcessCleanupStatus::Unknown, String::new())
            }
        }
        Err(err) => return Err(err),
    };
    let mut fsm = CliLease::new(lease.native_session_id.as_deref().unwrap_or(sid.as_str()))
        .ok_or(Error::Invalid)?;
    let ticket = fsm.request().ok_or(Error::Rpc(ErrorCode::Conflict))?;
    let _ = fsm.handoff(&ticket, PROOF);
    if !fsm.exited(&ticket, cleanup == ProcessCleanupStatus::Confirmed) {
        return Err(Error::OutcomeUnknown);
    }
    if lease.state == CliInteropLeaseState::CliPtyOwner {
        let id = lid.to_string();
        k.store.db.write(move |db|require(db.execute("UPDATE cli_interop_leases SET state='reconciling_on_exit' WHERE lease_id=? AND state='cli_pty_owner'",[id])?==1))?;
    }
    let (root, home, cache) = (
        k.directory(&scope)?,
        k.home()?,
        k.store.root.join("telemetry-cache"),
    );
    let out =
        evaluate_exit_reconciliation(wm_json.as_deref(), &root, &home, &cache, &raw_tail, perm)?;
    let rec_at = now()?;
    let mut sum = CliInteropReconcileSummary {
        lease_id: lid,
        auth_or_config_only: false,
        new_turns_detected: out.detected_turns,
        goal: None,
        edits: Vec::new(),
        pending: Vec::new(),
        auth_changed: out.config_changed,
        claude_context_epoch_recommended: out.plan.suggest_context_epoch,
        synced_through_seq: None,
        timeline_entry_seq: None,
        reconciled_at_ms: rec_at,
    };
    if out.config_changed {
        crate::platform::probe::invalidate_cache();
    }
    match out.plan.route {
        ExitRoute::InvalidateProbe => sum.auth_or_config_only = out.config_changed,
        ExitRoute::NativeCursor => {
            sum.goal = Some(format!(
                "Native {} CLI delta ({} turns)",
                out.backend_kind, out.detected_turns
            ));
            sum.edits = out.telemetry_notes;
        }
        ExitRoute::DistillSummary => {
            (sum.goal, sum.edits, sum.pending, _) =
                k.distill_cli_tail_via_utility(&out.distillation, out.detected_turns);
        }
    }
    let write_delta = !natural_exit
        || out.plan.route != ExitRoute::InvalidateProbe
        || !out.distillation.diff_stat.trim().is_empty()
        || !out.distillation.pty_tail.trim().is_empty();
    sum.goal = reconciled_goal(
        sum.goal,
        out.detected_turns,
        &out.distillation.diff_stat,
        &out.backend_kind,
        write_delta,
    );
    let snap = lease.clone();
    let committed = k.store.db.write(move |db| {
        if write_delta {
            Kernel::commit_cli_interop_delta(db, &snap, &mut sum)?;
        }
        let q = "UPDATE cli_interop_leases SET state='structured_active',reconcile_summary_json=?2,reconciled_at_ms=?3 WHERE lease_id=?1 AND state='reconciling_on_exit'";
        require(db.execute(q, params![snap.lease_id.as_str(), json(&sum)?, rec_at.get() as i64])?==1)?;
        Ok(sum)
    })?;
    if !fsm.settle(&ticket, out.facts, true) {
        return Err(Error::Denied);
    }
    k.resources.terminals.release_cli(pty_id);
    lease.state = CliInteropLeaseState::StructuredActive;
    lease.reconciled_at_ms = Some(rec_at);
    lease.last_reconcile = Some(committed.clone());
    k.changes.notify();
    Ok(A::CliPtyExitReconciled {
        lease: Box::new(lease),
        summary: committed,
    })
}

#[test]
fn v44_no_goal_for_empty_reconciliation() {
    assert_eq!(reconciled_goal(None, 0, "  ", "local", true), None);
    assert_eq!(
        reconciled_goal(Some("0 turns".into()), 0, "", "local", true),
        None
    );
    assert!(reconciled_goal(None, 1, "", "local", true).is_some());
    assert_eq!(
        reconciled_goal(Some("edits".into()), 0, "one file", "local", true).as_deref(),
        Some("edits")
    );
}

fn reconciled_goal(
    goal: Option<String>,
    turns: u32,
    diff: &str,
    backend: &str,
    write_delta: bool,
) -> Option<String> {
    if turns == 0 && diff.trim().is_empty() {
        return None;
    }
    goal.or_else(|| {
        write_delta.then(|| format!("Returned from {backend} CLI. {turns} new turns detected."))
    })
}
