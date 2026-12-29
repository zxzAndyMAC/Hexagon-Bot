//! Authenticated P2 routes. State is shared by all sockets and turns for one Store.
use super::*;
use crate::p2::{self as engines, lsp_mux::LspMuxHost, repomap_service::RepoMapService};
use rusqlite::{OptionalExtension, params};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

pub(super) mod accounts_drafts;
pub(super) mod code_intel;
pub(super) mod visual_workspace;

type ImageProof = (std::sync::Weak<turns::providers::Route>, String, bool);
#[derive(Default)]
pub(crate) struct State {
    pub(super) acp_vision: Mutex<HashMap<BackendId, ImageProof>>,
    pub(super) terminals: OnceLock<terminal::Pool>,
    pub(super) host: OnceLock<Arc<context::TurnHost>>,
    pub(super) diagnostics: turns::live::tools::diagnostics::DiagnosticsCoordinator,
    pub(super) draft_saves: Mutex<()>,
    mux: Mutex<Option<Arc<LspMuxHost>>>,
    maps: Mutex<HashMap<PathBuf, RepoMapService>>,
    pub(super) secrets: OnceLock<accounts_drafts::Secrets>,
    pulses: Mutex<HashMap<WorkspaceScopeId, code_intel::Window>>,
    pub(super) dev: OnceLock<browser::DevSessions>,
    pub(super) shadows: Mutex<HashMap<String, context::speculative::Pending>>,
}
impl State {
    pub(super) fn evict_idle_maps(&self) {
        if let Ok(mut proofs) = self.acp_vision.try_lock() {
            proofs.retain(|_, (route, _, _)| route.strong_count() > 0);
            proofs.shrink_to_fit();
        }
        if let Ok(mut maps) = self.maps.try_lock() {
            *maps = HashMap::new();
        }
        // Pulse and shadow owners retire entries. Never drop an active verification or lease.
        if let Ok(mut pulses) = self.pulses.try_lock() {
            pulses.shrink_to_fit();
        }
        if let Ok(mut shadows) = self.shadows.try_lock() {
            shadows.shrink_to_fit();
        }
    }
    pub(in crate::transport) fn attach(&self, k: &Kernel, key: [u8; 32]) -> Result<()> {
        self.host
            .set(k.turn_host.clone())
            .map_err(|_| Error::Stale)?;
        self.terminals
            .set(k.resources.terminals.clone())
            .map_err(|_| Error::Stale)?;
        k.turns.wake_outbox();
        self.dev
            .set(k.resources.browser.dev_sessions.clone())
            .map_err(|_| Error::Stale)?;
        self.secrets
            .set(accounts_drafts::Secrets::new(k.gate.clone(), key)?)
            .map_err(|_| Error::Stale)
    }
    pub(in crate::transport) fn zeroize(&self, reason: SecretLeaseZeroizeReason) -> Result<()> {
        self.secrets.get().ok_or(Error::Stopped)?.clear(reason)
    }
}

pub(super) fn connect(store: &Store) -> Result<Connection> {
    let db = Connection::open_with_flags(
        store.db.db_path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA cache_size=-512;")?;
    Ok(db)
}
pub(super) fn emit(
    db: &Connection,
    sid: &SessionId,
    event: impl FnOnce(SafeU64) -> StreamDeltaEvent,
) -> Result<()> {
    streams::emit(
        db,
        &StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        },
        |seq| StreamPayload::SessionDelta { delta: event(seq) },
    )?;
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.principal(s)?;
    match q {
        Q::ListUnifiedThreads {
            status_facet,
            workspace_scope_id,
            backend_id,
            cursor,
            limit,
        } => {
            let start = cursor
                .as_deref()
                .unwrap_or("0")
                .parse::<u32>()
                .map_err(|_| Error::Invalid)?;
            let count = limit.unwrap_or(100).clamp(1, 100);
            const THREADS: &str = "WITH executed AS (
                    SELECT json_extract(origin,'$.session') sid,json_extract(origin,'$.backend') backend,
                           max(rowid) FROM live_grants WHERE draft=0
                           AND phase IN ('dispatched','draining','completed') GROUP BY sid
                ), last_route AS (
                    SELECT json_extract(origin,'$.session') sid,json_extract(origin,'$.backend') backend,
                           max(rowid) FROM live_grants WHERE draft=0 GROUP BY sid
                ), summary AS (
                    SELECT s.id,json_extract(body,'$.title') title,json_extract(body,'$.workspace.scope_id') scope,
                           coalesce(json_extract(body,'$.workspace.display_name'),'') label,
                           json_extract(body,'$.workspace.branch') branch,
                           json_extract(body,'$.is_running') running,coalesce(json_extract(body,'$.has_needs_you'),0) needs,
                           json_extract(body,'$.updated_at_ms') updated,
                           (SELECT max(epoch_no) FROM bot_context_epochs WHERE session_id=s.id AND status='active') epoch,
                           coalesce((SELECT json_extract(t.body,'$.summary.backend_id') FROM wire_records t
                                     WHERE t.kind='Active' AND json_extract(t.body,'$.session_id')=s.id LIMIT 1),
                                    executed.backend,
                                    (SELECT lower(substr(hex(backend_id),1,8)||'-'||substr(hex(backend_id),9,4)||'-'||
                                        substr(hex(backend_id),13,4)||'-'||substr(hex(backend_id),17,4)||'-'||
                                        substr(hex(backend_id),21,12)) FROM backend_bindings
                                     WHERE session_id=unhex(replace(s.id,'-','')) AND length(backend_id)=16
                                     ORDER BY synced_through_seq DESC,rowid DESC LIMIT 1),
                                    last_route.backend) backend,
                           EXISTS(SELECT 1 FROM wire_records p WHERE p.kind='VerifyAlert' AND p.id=s.id) alert,
                           (SELECT status FROM turns WHERE session_id=unhex(replace(s.id,'-',''))
                            ORDER BY rowid DESC LIMIT 1) last_state
                    FROM wire_records s LEFT JOIN executed ON executed.sid=s.id
                    LEFT JOIN last_route ON last_route.sid=s.id
                    WHERE kind='SessionSummary' AND NOT coalesce(json_extract(body,'$.archived'),0)
                ), facets AS (
                    SELECT *,CASE WHEN needs THEN 'needs_you' WHEN running THEN 'running' WHEN alert THEN 'verify_alert'
                                  WHEN last_state='failed' THEN 'failed' ELSE 'idle' END facet FROM summary
                )
                SELECT id,substr(title,1,160),scope,substr(label,1,80),substr(branch,1,255),backend,needs,
                       alert,coalesce(epoch,1),updated,facet FROM facets
                WHERE (?1 IS NULL OR scope=?1) AND (?2 IS NULL OR backend=?2) AND (?3 IS NULL OR facet=json_extract(?3,'$'))
                ORDER BY updated DESC,id LIMIT ?4 OFFSET ?5";
            k.store.db.call(move |db| {
                let mut stmt = db.prepare(THREADS)?;
                let mut rows = stmt.query(params![
                    workspace_scope_id.as_ref().map(|v| v.as_str()),
                    backend_id.as_ref().map(|v| v.as_str()),
                    status_facet.as_ref().map(json).transpose()?,
                    count + 1,
                    start
                ])?;
                let mut out = vec![];
                let mut bytes = 0;
                let mut has_more = false;
                while let Some(r) = rows.next()? {
                    let row = UnifiedThreadRow {
                        session_id: SessionId::new(r.get::<_, String>(0)?),
                        title: r.get(1)?,
                        workspace_scope_id: r
                            .get::<_, Option<String>>(2)?
                            .map(WorkspaceScopeId::new),
                        workspace_label: r.get(3)?,
                        worktree_branch: r.get(4)?,
                        backend_id: r.get::<_, Option<String>>(5)?.map(BackendId::new),
                        has_needs_you: r.get(6)?,
                        has_verify_alert: r.get(7)?,
                        active_epoch_no: r.get(8)?,
                        updated_at_ms: safe(r.get::<_, i64>(9)? as u64)?,
                        status_facet: decode(json(&r.get::<_, String>(10)?)?)?,
                    };
                    bytes += json(&row)?.len() + 1;
                    if bytes > 60 * 1024 || out.len() >= count as usize {
                        has_more = true;
                        break;
                    }
                    out.push(row);
                }
                let next_cursor =
                    has_more.then(|| start.saturating_add(out.len() as u32).to_string());
                Ok(R::UnifiedThreadList {
                    rows: out,
                    has_more,
                    next_cursor,
                })
            })
        }
        Q::RunDoctorChecks { .. } => Ok(R::DoctorReport { report: doctor(k)? }),
        Q::ListAccountProfiles { .. }
        | Q::PreviewAccountSwitch { .. }
        | Q::GetSecretProviderStatus => accounts_drafts::query(k, q),
        Q::GetWorktreePoolStatus { workspace_scope_id } => k.pool_status(s, workspace_scope_id),
        Q::ListWorkspaceSets => visual_workspace::sets(k),
        _ => code_intel::query(k, s, q),
    }
}
pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.principal(s)?;
    match c {
        C::WarmWorktreePool { .. }
        | C::ReleaseWorktreePoolSlot { .. }
        | C::CloneRepository { .. } => k.pool_command(s, c),
        C::UpsertWorkspaceSet { .. } | C::DeleteWorkspaceSet { .. } => {
            visual_workspace::update_set(k, c)
        }
        C::ApplyDoctorFix { fix_id, .. } => {
            let report = doctor(k)?;
            require(
                report
                    .checks
                    .iter()
                    .any(|item| item.suggested_fix_id == Some(fix_id)),
            )?;
            let applied = match fix_id {
                AllowlistedFixId::RefreshProbeCache => {
                    k.scan_bounded(Some(false), true)?;
                    true
                }
                _ => false,
            };
            Ok(A::DoctorFixApplied {
                fix_id,
                applied,
                summary: doctor_fix_summary(applied, crate::platform::probe::cached().is_some())
                    .into(),
            })
        }
        _ => accounts_drafts::command(k, s, c),
    }
}

fn doctor(k: &Kernel) -> Result<DoctorReport> {
    let ready = k.backends(false)?.iter().any(|b| {
        matches!(b.kind, BackendKind::Cli | BackendKind::Acp)
            && matches!(
                b.orthogonal.installation,
                InstallationState::Available { .. }
            )
            && matches!(
                b.orthogonal.protocol,
                ProtocolState::Cli | ProtocolState::Acp
            )
            && matches!(
                b.orthogonal.auth,
                AuthState::Authenticated | AuthState::Configured
            )
    }) || k.providers.all().iter().any(|r| {
        r.native().is_some()
            && (r.is_tier2_direct_native_ready() || r.status().0 == AuthState::Authenticated)
    });
    let free_bytes = free(&k.store.root)?;
    let obs = engines::doctor::Observations {
        runtime_ready: k.turn_host.running().is_ok(),
        git_signed_in: !k.accounts.lock().map_err(|_| Error::Stopped)?.is_empty(),
        secrets_unlocked: matches!(accounts_drafts::query(k,Q::GetSecretProviderStatus)?,
            R::SecretProviderStatus{providers} if providers.iter().any(|p| p.provider==SecretProviderKind::Keychain && p.available)),
        free_bytes,
        reachable: k
            .providers
            .all()
            .iter()
            .any(|r| r.status().0 == AuthState::Authenticated),
    };
    let checks = engines::doctor::aggregate(ready, &obs, &hex_core::SecretRedactor::new())
        .into_iter()
        .map(|v| {
            use hex_core::{AllowlistedFixId as F, DoctorDomain as D, DoctorSeverity as S};
            DoctorCheckItem {
                check_id: v.check_id.into(),
                domain: match v.domain {
                    D::RuntimeAndSandbox => DoctorDomain::RuntimeAndSandbox,
                    D::GitSshAuth => DoctorDomain::GitSshAuth,
                    D::CliAcpEngines => DoctorDomain::CliAcpEngines,
                    D::KeychainAndSecrets => DoctorDomain::KeychainAndSecrets,
                    D::DiskAndBuildCache => DoctorDomain::DiskAndBuildCache,
                    D::NetworkAndProxy => DoctorDomain::NetworkConnectivity,
                },
                severity: match v.severity {
                    S::Ok => DoctorSeverity::Ok,
                    S::Warning => DoctorSeverity::Warning,
                    S::Error => DoctorSeverity::Error,
                },
                plain_cause_i18n_key: v.plain_cause_i18n_key.into(),
                impact_i18n_key: v.impact_i18n_key.into(),
                suggested_fix_id: v
                    .suggested_fix_id
                    .or_else(|| (v.domain == D::CliAcpEngines).then_some(F::RefreshProbeCache))
                    .map(|f| match f {
                        F::RefreshProbeCache => AllowlistedFixId::RefreshProbeCache,
                        F::PruneDiagCache => AllowlistedFixId::PruneDiagCache,
                        F::OpenKeychainAccessGuide => AllowlistedFixId::OpenKeychainAccessGuide,
                        F::ReinitWorktreePoolSlot => AllowlistedFixId::ReinitWorktreePoolSlot,
                        F::ResetStaleSocket => AllowlistedFixId::ResetStaleSocket,
                        F::OpenCliLoginEscapeHatch => AllowlistedFixId::OpenCliLoginEscapeHatch,
                    }),
                detail_redacted: v.detail_redacted,
            }
        })
        .collect();
    Ok(DoctorReport {
        checks,
        ai_guidance_markdown: None,
        generated_at_ms: now()?,
    })
}
pub(super) fn free(root: &Path) -> Result<u64> {
    let v = nix::sys::statfs::statfs(root).map_err(|_| Error::Denied)?;
    Ok(v.blocks_available()
        .saturating_mul(u64::from(v.block_size())))
}
pub(in crate::transport::wire) fn native_roots(
    db: &Connection,
    s: &SessionSummary,
    path: Option<&Path>,
) -> Result<Vec<hex_agent::live::LinkedNativeRoot>> {
    let (Some(primary), Some(root)) = (s.workspace.scope_id(), path) else {
        return Ok(vec![]);
    };
    let mut q = db.prepare("SELECT set_id FROM workspace_sets WHERE primary_scope_id=? LIMIT 2")?;
    let ids = q
        .query_map([primary.as_str()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match ids.as_slice() {
        [] => Ok(vec![]),
        [id] => engines::workspace_set::WorkspaceSet::load(db, id)?.bindings(db, root),
        _ => Err(Error::Denied),
    }
}

use hex_agent::live::TurnCancel;

#[derive(Default)]
pub(super) struct Workers(Mutex<Vec<(TurnCancel, std::thread::JoinHandle<()>)>>);
impl Workers {
    pub(super) fn start(
        &self,
        name: &str,
        job: impl FnOnce(TurnCancel) + Send + 'static,
    ) -> Result<()> {
        let mut jobs = self.0.lock().map_err(|_| Error::Stopped)?;
        for (_, handle) in jobs.extract_if(.., |(_, handle)| handle.is_finished()) {
            let _ = handle.join();
        }
        if jobs.len() >= 16 {
            return Err(Error::Exhausted);
        }
        let cancel = TurnCancel::default();
        let token = cancel.clone();
        let handle = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || job(token))?;
        jobs.push((cancel, handle));
        Ok(())
    }
    pub(super) fn stop(&mut self) {
        let jobs = self.0.get_mut().unwrap_or_else(|e| e.into_inner());
        for (cancel, _) in jobs.iter() {
            cancel.cancel();
        }
        for (_, handle) in jobs.drain(..) {
            let _ = handle.join();
        }
    }
}

// A committed IDE edit must remain successful even if verification is offline.
pub(super) fn verify_write(k: &Kernel, root: w3_work::files::Root, path: &str) {
    use turns::live::tools::diagnostics::DiagEditRequest;
    let store = k.store.clone();
    let changes = k.changes.clone();
    let turn_id = TurnId::new(fresh());
    let Ok(edit) = code_intel::Edit::begin(&store, &root.scope, &root.session, &turn_id, path)
    else {
        return;
    };
    let path = path.to_owned();
    let _ = k.resources.tasks.start("ide-verify", move |cancel| {
        let check = root.clone();
        if store.db.call(move |db| check.check(db)).is_err() {
            return;
        }
        let Ok(red) = store.p2.redactor() else { return };
        let req = DiagEditRequest {
            session_id: &root.session,
            scope_id: &root.scope,
            turn_id: &turn_id,
            workspace_root: root.path(),
            patched_rel_path: &path,
            turn_cancel: &cancel,
        };
        let mut delta = vec![];
        store.p2.diagnostics.run_delta(&req, &red, &mut delta);
        if !cancel.is_cancelled() && edit.finish(&store, delta, &red).is_ok() {
            changes.notify();
        }
    });
}
fn mux(store: &Store) -> Result<Arc<LspMuxHost>> {
    let mut m = store.p2.mux.lock().map_err(|_| Error::Stopped)?;
    if let Some(m) = m.as_ref() {
        return Ok(m.clone());
    }
    let host = Arc::new(LspMuxHost::open(connect(store)?)?);
    *m = Some(host.clone());
    Ok(host)
}

fn repair_round(store: &Store, turn: &TurnId) -> Result<u64> {
    let id = turn.to_string();
    store.db.call(move |db| {
        Ok(db
            .query_row(
                "SELECT count(*) FROM live_grants WHERE turn=? AND draft=0",
                [id],
                |r| r.get::<_, u32>(0),
            )?
            .into())
    })
}

#[test]
fn v44_doctor_summaries_describe_the_result_in_plain_language() {
    let mut distinct = std::collections::HashSet::new();
    for (applied, cached) in [(false, false), (true, false), (true, true)] {
        let summary = doctor_fix_summary(applied, cached);
        assert_eq!(
            summary,
            match (applied, cached) {
                (false, _) => "doctor.fix.manualStep",
                (true, true) => "doctor.fix.enginesUpdated",
                _ => "doctor.fix.scanNotSaved",
            }
        );
        assert!(distinct.insert(summary) && !summary.is_empty());
        for word in ["cli", "acp", "probe", "cache", "allowlist"] {
            assert!(!summary.to_ascii_lowercase().contains(word));
        }
    }
}

fn doctor_fix_summary(applied: bool, ready: bool) -> &'static str {
    if !applied {
        "doctor.fix.manualStep"
    } else if ready {
        "doctor.fix.enginesUpdated"
    } else {
        "doctor.fix.scanNotSaved"
    }
}
