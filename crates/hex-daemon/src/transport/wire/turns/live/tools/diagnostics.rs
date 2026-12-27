//! Lock-free debounced adaptive multi-language incremental diagnostics (`ADE-CORE-P1-2`).
//!
//! Coordinates per-workspace `300ms` single-flight debounce, per-turn immutable baselines,
//! Fast (`3s`) before Incremental (`18s` cold / `8s` warm) scheduling via `hex_core::diag_budget`,
//! line-shift-immune multiset delta reporting, and IDE `WorkspaceDiagnostics` snapshot & push.

use super::diag_exec::{
    DIAG_LRU_MAX_BYTES, DiagCancel, DiagCommandSpec, DiagPgidSlot, DiagRunOutcome, DiagRunner,
    ProcessDiagRunner, detect_cache_warmth, ensure_private_diag_dir, resolve_diag_target_dir,
};
use super::diag_parse::{
    DiagMultiset, detect_toolchains, deterministic_root_cause_summary, entries_to_multiset,
    format_diagnostic_delta, parse_diagnostic_entries, sanitize_workspace_entries,
};
use crate::{Result, transport::wire::Changes};
use hex_agent::live::TurnCancel;
use hex_core::{PrivacyShield, SecretRedactor, diag_budget::DiagBudgetPolicy};
use hex_protocol::{
    MAX_V38_RESPONSE_PAYLOAD_BYTES, SafeU64, SessionId, TurnId, WorkspaceDiagnosticEntry,
    WorkspaceDiagnosticsSnapshot, WorkspaceScopeId,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const DIAG_DEBOUNCE_MS: u64 = hex_core::diag_budget::DIAG_DEBOUNCE_MS;
const BUILD_CACHE_VOL: &str = "/Volumes/HexagonBuildCache";
const MAX_CACHED_DIAG_SCOPES: usize = 16;
const DIAG_FRAME_ENTRY_BUDGET: usize = MAX_V38_RESPONSE_PAYLOAD_BYTES - 1_536;

#[derive(Default)]
struct WorkspaceFlight {
    generation: u64,
    active_slot: Option<Arc<DiagPgidSlot>>,
}

struct TurnBaseline {
    turn_id: TurnId,
    baseline: Option<DiagMultiset>,
    patched_files: BTreeSet<String>,
}

type FlightsState = (Mutex<HashMap<WorkspaceScopeId, WorkspaceFlight>>, Condvar);
type BaselinesState = Mutex<HashMap<(SessionId, WorkspaceScopeId), TurnBaseline>>;

struct CachedDiagState {
    revision: u64,
    entries: Vec<WorkspaceDiagnosticEntry>,
    root_cause_summary: Option<String>,
    updated_at_ms: u64,
    last_access: Instant,
}

/// Process-wide IDE `WorkspaceDiagnostics` snapshot store & active-process cancel registry.
/// Scale-to-zero (`0 B` when idle / evicted); zero background polling threads.
#[derive(Default)]
pub struct WorkspaceDiagnosticsStore {
    states: Mutex<HashMap<WorkspaceScopeId, CachedDiagState>>,
    active_slots: Mutex<HashMap<WorkspaceScopeId, Vec<Arc<DiagPgidSlot>>>>,
    notifiers: Mutex<HashMap<WorkspaceScopeId, Changes>>,
    coordinators: Mutex<Vec<(Weak<FlightsState>, Weak<BaselinesState>)>>,
}

impl WorkspaceDiagnosticsStore {
    pub fn global() -> &'static Self {
        static STORE: OnceLock<WorkspaceDiagnosticsStore> = OnceLock::new();
        STORE.get_or_init(|| {
            crate::search::register_diag_hooks(crate::search::DiagHooks {
                evict: evict_workspace_diagnostics,
                publish: |scope, entries, shield, redactor| {
                    WorkspaceDiagnosticsStore::global()
                        .publish(scope, entries, shield, redactor, None)
                },
                cached_count: || WorkspaceDiagnosticsStore::global().cached_scope_count(),
                track_pgid: |scope, pgid| {
                    let slot = Arc::new(DiagPgidSlot::default());
                    if !slot.bind(pgid) {
                        return false;
                    }
                    WorkspaceDiagnosticsStore::global().track_active(scope, slot);
                    true
                },
            });
            Self::default()
        })
    }

    fn register_coordinator(&self, flights: &Arc<FlightsState>, baselines: &Arc<BaselinesState>) {
        if let Ok(mut list) = self.coordinators.lock() {
            list.retain(|(f, b)| f.strong_count() > 0 && b.strong_count() > 0);
            list.push((Arc::downgrade(flights), Arc::downgrade(baselines)));
        }
    }

    pub(in crate::transport::wire) fn register_changes(
        &self,
        scope_id: &WorkspaceScopeId,
        changes: Changes,
    ) {
        if let Ok(mut map) = self.notifiers.lock() {
            if map.len() >= MAX_CACHED_DIAG_SCOPES
                && !map.contains_key(scope_id)
                && let Some(first) = map.keys().next().cloned()
            {
                map.remove(&first);
            }
            map.insert(scope_id.clone(), changes);
        }
    }

    fn notify_subscribers(&self, scope_id: &WorkspaceScopeId) {
        if let Ok(map) = self.notifiers.lock()
            && let Some(ch) = map.get(scope_id)
        {
            ch.notify();
        }
    }

    fn track_active(&self, scope_id: &WorkspaceScopeId, slot: Arc<DiagPgidSlot>) {
        if let Ok(mut map) = self.active_slots.lock() {
            map.entry(scope_id.clone()).or_default().push(slot);
        }
    }

    fn untrack_active(&self, scope_id: &WorkspaceScopeId, slot: &Arc<DiagPgidSlot>) {
        if let Ok(mut map) = self.active_slots.lock()
            && let Some(list) = map.get_mut(scope_id)
        {
            list.retain(|p| !Arc::ptr_eq(p, slot));
            if list.is_empty() {
                map.remove(scope_id);
            }
        }
    }

    /// Publishes sanitized diagnostics for `scope_id`, bumps monotonic revision, and wakes streams.
    pub fn publish(
        &self,
        scope_id: &WorkspaceScopeId,
        raw_entries: Vec<WorkspaceDiagnosticEntry>,
        shield: &PrivacyShield,
        redactor: &SecretRedactor,
        ai_summary_override: Option<String>,
    ) -> WorkspaceDiagnosticsSnapshot {
        let (clean, error_count, warning_count, truncated) =
            sanitize_workspace_entries(&raw_entries, shield, redactor, DIAG_FRAME_ENTRY_BUDGET);
        let root_cause_summary = ai_summary_override
            .and_then(|s| {
                let t = s.trim();
                (!t.is_empty() && redactor.inspect(t).is_ok()).then(|| t.to_owned())
            })
            .or_else(|| deterministic_root_cause_summary(&clean, redactor));
        let now_ms = current_unix_ms();
        let revision = {
            let Ok(mut map) = self.states.lock() else {
                return empty_snapshot(scope_id.clone());
            };
            let next_rev = map
                .get(scope_id)
                .map_or(1, |s| s.revision.saturating_add(1));
            map.insert(
                scope_id.clone(),
                CachedDiagState {
                    revision: next_rev,
                    entries: clean.clone(),
                    root_cause_summary: root_cause_summary.clone(),
                    updated_at_ms: now_ms,
                    last_access: Instant::now(),
                },
            );
            while map.len() > MAX_CACHED_DIAG_SCOPES {
                let oldest = map
                    .iter()
                    .min_by_key(|(_, v)| v.last_access)
                    .map(|(k, _)| k.clone());
                let Some(k) = oldest else { break };
                map.remove(&k);
            }
            next_rev
        };
        self.notify_subscribers(scope_id);
        WorkspaceDiagnosticsSnapshot {
            workspace_scope_id: scope_id.clone(),
            revision: SafeU64::new(revision).unwrap_or(SafeU64::ZERO),
            diagnostics: clean,
            error_count,
            warning_count,
            truncated,
            root_cause_summary,
            updated_at_ms: SafeU64::new(now_ms).unwrap_or(SafeU64::ZERO),
        }
    }

    /// Reads the latest snapshot for `scope_id`, re-filtered against live `shield` & `redactor`.
    pub fn snapshot_for(
        &self,
        scope_id: &WorkspaceScopeId,
        shield: &PrivacyShield,
        redactor: &SecretRedactor,
    ) -> WorkspaceDiagnosticsSnapshot {
        let cached = {
            let Ok(mut map) = self.states.lock() else {
                return empty_snapshot(scope_id.clone());
            };
            map.get_mut(scope_id).map(|st| {
                st.last_access = Instant::now();
                (
                    st.revision,
                    st.entries.clone(),
                    st.root_cause_summary.clone(),
                    st.updated_at_ms,
                )
            })
        };
        let Some((rev, entries, summary, updated_at_ms)) = cached else {
            return empty_snapshot(scope_id.clone());
        };
        let (clean, error_count, warning_count, truncated) =
            sanitize_workspace_entries(&entries, shield, redactor, DIAG_FRAME_ENTRY_BUDGET);
        let safe_summary = summary
            .filter(|_| error_count as usize >= hex_core::diag_budget::AI_DIAG_CLUSTER_THRESHOLD)
            .and_then(|s| (redactor.inspect(&s).is_ok()).then_some(s))
            .or_else(|| deterministic_root_cause_summary(&clean, redactor));
        WorkspaceDiagnosticsSnapshot {
            workspace_scope_id: scope_id.clone(),
            revision: SafeU64::new(rev).unwrap_or(SafeU64::ZERO),
            diagnostics: clean,
            error_count,
            warning_count,
            truncated,
            root_cause_summary: safe_summary,
            updated_at_ms: SafeU64::new(updated_at_ms).unwrap_or(SafeU64::ZERO),
        }
    }

    /// Cancels + `killpg`-reaps in-flight diagnostic child processes and drops cached snapshots,
    /// coordinator `flights`, and `baselines` for `scope_id`.
    pub fn evict_workspace(&self, scope_id: &WorkspaceScopeId) {
        if let Ok(mut map) = self.states.lock() {
            map.remove(scope_id);
        }
        if let Ok(mut map) = self.notifiers.lock() {
            map.remove(scope_id);
        }
        let mut victims = self
            .active_slots
            .lock()
            .ok()
            .and_then(|mut map| map.remove(scope_id))
            .unwrap_or_default();
        let coords: Vec<(Arc<FlightsState>, Arc<BaselinesState>)> = self
            .coordinators
            .lock()
            .ok()
            .map(|mut list| {
                list.retain(|(f, b)| f.strong_count() > 0 && b.strong_count() > 0);
                list.iter()
                    .filter_map(|(f, b)| Some((f.upgrade()?, b.upgrade()?)))
                    .collect()
            })
            .unwrap_or_default();
        for (flights, baselines) in coords {
            let (lock, cv) = &*flights;
            if let Ok(mut fmap) = lock.lock()
                && let Some(mut fl) = fmap.remove(scope_id)
            {
                if let Some(slot) = fl.active_slot.take() {
                    victims.push(slot);
                }
                cv.notify_all();
            }
            if let Ok(mut bmap) = baselines.lock() {
                bmap.retain(|(_, sc), _| sc != scope_id);
            }
        }
        for slot in victims {
            slot.cancel_and_kill();
        }
    }

    #[must_use]
    pub fn cached_scope_count(&self) -> usize {
        self.states.lock().map_or(0, |m| m.len())
    }
}

/// Immediately drops cached diagnostics and kills active diagnostic child processes for `scope_id`.
pub fn evict_workspace_diagnostics(scope_id: &WorkspaceScopeId) {
    WorkspaceDiagnosticsStore::global().evict_workspace(scope_id);
}

/// Deterministic empty snapshot (`updated_at_ms == 0`) so stream dedup never spams on idle notify.
pub(crate) fn empty_snapshot(scope_id: WorkspaceScopeId) -> WorkspaceDiagnosticsSnapshot {
    WorkspaceDiagnosticsSnapshot {
        workspace_scope_id: scope_id,
        revision: SafeU64::ZERO,
        diagnostics: Vec::new(),
        error_count: 0,
        warning_count: 0,
        truncated: false,
        root_cause_summary: None,
        updated_at_ms: SafeU64::ZERO,
    }
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Shared coordinator managing per-workspace `300ms` single-flight debounce and turn baselines.
#[derive(Clone)]
pub struct DiagnosticsCoordinator {
    runner: Arc<dyn DiagRunner>,
    debounce: Duration,
    timeout_override: Option<u64>,
    policy: DiagBudgetPolicy,
    lru_max_bytes: u64,
    target_root_override: Option<PathBuf>,
    flights: Arc<FlightsState>,
    baselines: Arc<BaselinesState>,
}

impl Default for DiagnosticsCoordinator {
    fn default() -> Self {
        Self::adaptive(
            Arc::new(ProcessDiagRunner),
            Duration::from_millis(DIAG_DEBOUNCE_MS),
            DIAG_LRU_MAX_BYTES,
        )
    }
}

/// Request context for warming or running post-edit diagnostics on a workspace turn.
pub struct DiagEditRequest<'a> {
    pub session_id: &'a SessionId,
    pub scope_id: &'a WorkspaceScopeId,
    pub turn_id: &'a TurnId,
    pub workspace_root: &'a Path,
    pub patched_rel_path: &'a str,
    pub turn_cancel: &'a TurnCancel,
}

impl DiagnosticsCoordinator {
    /// Creates a coordinator with an explicit per-run timeout override (clamped `[500, 30_000]` ms).
    #[cfg(test)]
    pub fn new(
        runner: Arc<dyn DiagRunner>,
        debounce: Duration,
        timeout: Duration,
        lru_max_bytes: u64,
    ) -> Self {
        let flights = Arc::new((Mutex::new(HashMap::new()), Condvar::new()));
        let baselines = Arc::new(Mutex::new(HashMap::new()));
        WorkspaceDiagnosticsStore::global().register_coordinator(&flights, &baselines);
        Self {
            runner,
            debounce,
            timeout_override: Some(timeout.as_millis() as u64),
            policy: DiagBudgetPolicy::default(),
            lru_max_bytes,
            target_root_override: None,
            flights,
            baselines,
        }
    }

    /// Creates a coordinator using adaptive Fast (`3s`) / Incremental (`18s` cold / `8s` warm) budgets.
    pub fn adaptive(runner: Arc<dyn DiagRunner>, debounce: Duration, lru_max_bytes: u64) -> Self {
        let flights = Arc::new((Mutex::new(HashMap::new()), Condvar::new()));
        let baselines = Arc::new(Mutex::new(HashMap::new()));
        WorkspaceDiagnosticsStore::global().register_coordinator(&flights, &baselines);
        Self {
            runner,
            debounce,
            timeout_override: None,
            policy: DiagBudgetPolicy::default(),
            lru_max_bytes,
            target_root_override: None,
            flights,
            baselines,
        }
    }

    #[cfg(test)]
    pub fn with_target_root(mut self, root: PathBuf) -> Self {
        self.target_root_override = Some(root);
        self
    }

    #[cfg(test)]
    pub(crate) fn baseline_count(&self) -> usize {
        self.baselines.lock().map_or(0, |m| m.len())
    }

    #[cfg(test)]
    pub(crate) fn flight_count(&self) -> usize {
        self.flights.0.lock().map_or(0, |m| m.len())
    }

    fn target_dir(&self, scope_id: &WorkspaceScopeId) -> Result<PathBuf> {
        let env_root = self
            .target_root_override
            .clone()
            .or_else(|| std::env::var_os("HEXAGON_DIAG_TARGET_ROOT").map(PathBuf::from));
        let tmp = std::env::var_os("TMPDIR").map(PathBuf::from);
        let dir = resolve_diag_target_dir(
            scope_id,
            env_root.as_deref(),
            Some(Path::new(BUILD_CACHE_VOL)),
            tmp.as_deref(),
        );
        ensure_private_diag_dir(&dir, self.lru_max_bytes)?;
        Ok(dir)
    }

    fn budget_for(&self, target_dir: &Path, kind: &super::diag_parse::ToolchainKind) -> Duration {
        let warmth = detect_cache_warmth(target_dir, kind.budget_kind());
        let ms = self
            .policy
            .budget_ms_for(kind.budget_kind(), warmth, self.timeout_override);
        Duration::from_millis(ms)
    }

    /// Captures the turn baseline once before the first edit; never overwrites within the same turn.
    pub fn warm_baseline(&self, req: &DiagEditRequest<'_>) {
        if req.turn_cancel.is_cancelled() {
            return;
        }
        let key = (req.session_id.clone(), req.scope_id.clone());
        {
            let Ok(mut map) = self.baselines.lock() else {
                return;
            };
            if map.get(&key).is_some_and(|b| b.turn_id == *req.turn_id) {
                return;
            }
            map.insert(
                key.clone(),
                TurnBaseline {
                    turn_id: req.turn_id.clone(),
                    baseline: None,
                    patched_files: BTreeSet::new(),
                },
            );
        }
        let toolchains = detect_toolchains(req.workspace_root, req.patched_rel_path);
        if toolchains.is_empty() {
            return;
        }
        let Ok(target_dir) = self.target_dir(req.scope_id) else {
            return;
        };
        let slot = Arc::new(DiagPgidSlot::default());
        let store = WorkspaceDiagnosticsStore::global();
        store.track_active(req.scope_id, Arc::clone(&slot));
        let cancel = DiagCancel {
            turn: req.turn_cancel,
            slot: &slot,
        };
        let mut all_entries = Vec::new();
        let mut any_ran = false;
        for tc in &toolchains {
            if cancel.is_cancelled() {
                break;
            }
            let spec = DiagCommandSpec {
                toolchain: tc.clone(),
                workspace_root: req.workspace_root.to_path_buf(),
                target_dir: target_dir.clone(),
                timeout: self.budget_for(&target_dir, tc),
                pgid_slot: Some(Arc::clone(&slot)),
            };
            if let DiagRunOutcome::Output(raw) = self.runner.run(&spec, cancel)
                && !cancel.is_cancelled()
            {
                any_ran = true;
                all_entries.extend(parse_diagnostic_entries(tc, req.workspace_root, &raw));
            }
        }
        store.untrack_active(req.scope_id, &slot);
        if any_ran && !cancel.is_cancelled() {
            let shield = load_workspace_shield(req.workspace_root);
            let allowed: Vec<WorkspaceDiagnosticEntry> = all_entries
                .into_iter()
                .filter(|e| crate::search::check_path_allowed(&shield, &e.rel_path, false))
                .collect();
            if let Ok(mut map) = self.baselines.lock()
                && let Some(entry) = map.get_mut(&key)
                && entry.turn_id == *req.turn_id
            {
                entry.baseline = Some(entries_to_multiset(&allowed));
            }
        }
    }

    /// Runs `300ms` debounced single-flight Fast-before-Incremental diagnostics and publishes to IDE.
    #[cfg(test)]
    pub fn run_post_edit(
        &self,
        req: &DiagEditRequest<'_>,
        redactor: &SecretRedactor,
    ) -> Option<String> {
        self.run_delta(req, redactor, &mut Vec::new())
    }
    pub(in crate::transport::wire) fn run_delta(
        &self,
        req: &DiagEditRequest<'_>,
        redactor: &SecretRedactor,
        delta: &mut Vec<WorkspaceDiagnosticEntry>,
    ) -> Option<String> {
        if req.turn_cancel.is_cancelled() {
            return None;
        }
        let key = (req.session_id.clone(), req.scope_id.clone());
        let (baseline, patched_files) = {
            let Ok(mut map) = self.baselines.lock() else {
                return None;
            };
            let entry = map.entry(key).or_insert_with(|| TurnBaseline {
                turn_id: req.turn_id.clone(),
                baseline: None,
                patched_files: BTreeSet::new(),
            });
            if entry.turn_id != *req.turn_id {
                entry.turn_id = req.turn_id.clone();
                entry.baseline = None;
                entry.patched_files.clear();
            }
            entry.patched_files.insert(req.patched_rel_path.to_owned());
            (entry.baseline.clone(), entry.patched_files.clone())
        };
        let toolchains = detect_toolchains(req.workspace_root, req.patched_rel_path);
        if toolchains.is_empty() {
            return None;
        }
        let target_dir = self.target_dir(req.scope_id).ok()?;

        // Single-flight debounce: bump generation and cancel + killpg any superseded in-flight run.
        let (my_gen, my_slot) = {
            let (lock, cv) = &*self.flights;
            let Ok(mut map) = lock.lock() else {
                return None;
            };
            let flight = map.entry(req.scope_id.clone()).or_default();
            flight.generation = flight.generation.wrapping_add(1);
            let prev = flight.active_slot.take();
            let slot = Arc::new(DiagPgidSlot::default());
            flight.active_slot = Some(Arc::clone(&slot));
            let gen_id = flight.generation;
            cv.notify_all();
            drop(map);
            if let Some(old) = prev {
                old.cancel_and_kill();
            }
            (gen_id, slot)
        };

        let store = WorkspaceDiagnosticsStore::global();
        store.track_active(req.scope_id, Arc::clone(&my_slot));
        let cancel = DiagCancel {
            turn: req.turn_cancel,
            slot: &my_slot,
        };
        if !self.wait_debounce(req.scope_id, my_gen, cancel) || cancel.is_cancelled() {
            store.untrack_active(req.scope_id, &my_slot);
            return None;
        }
        let mut all_entries = Vec::new();
        let mut any_output = false;
        for tc in &toolchains {
            if cancel.is_cancelled() {
                store.untrack_active(req.scope_id, &my_slot);
                return None;
            }
            let spec = DiagCommandSpec {
                toolchain: tc.clone(),
                workspace_root: req.workspace_root.to_path_buf(),
                target_dir: target_dir.clone(),
                timeout: self.budget_for(&target_dir, tc),
                pgid_slot: Some(Arc::clone(&my_slot)),
            };
            if let DiagRunOutcome::Output(raw) = self.runner.run(&spec, cancel) {
                if cancel.is_cancelled() {
                    store.untrack_active(req.scope_id, &my_slot);
                    return None;
                }
                any_output = true;
                all_entries.extend(parse_diagnostic_entries(tc, req.workspace_root, &raw));
            }
        }
        store.untrack_active(req.scope_id, &my_slot);
        if !any_output || cancel.is_cancelled() {
            return None;
        }
        let shield = load_workspace_shield(req.workspace_root);
        let allowed_entries: Vec<WorkspaceDiagnosticEntry> = all_entries
            .into_iter()
            .filter(|e| crate::search::check_path_allowed(&shield, &e.rel_path, false))
            .collect();
        let _ = store.publish(
            req.scope_id,
            allowed_entries.clone(),
            &shield,
            redactor,
            None,
        );
        let post = entries_to_multiset(&allowed_entries);
        let mut remaining = baseline.clone().unwrap_or_default();
        for e in allowed_entries {
            let Some((key, _)) = entries_to_multiset(std::slice::from_ref(&e))
                .into_iter()
                .next()
            else {
                continue;
            };
            let count = remaining.entry(key).or_default();
            if *count > 0 {
                *count -= 1;
            } else if baseline.is_some() || patched_files.contains(&e.rel_path) {
                delta.push(e);
            }
        }
        format_diagnostic_delta(baseline.as_ref(), &post, &patched_files, redactor)
    }

    fn wait_debounce(
        &self,
        scope_id: &WorkspaceScopeId,
        my_gen: u64,
        cancel: DiagCancel<'_>,
    ) -> bool {
        if self.debounce.is_zero() {
            return !cancel.is_cancelled();
        }
        let (lock, cv) = &*self.flights;
        let Ok(mut map) = lock.lock() else {
            return false;
        };
        let deadline = Instant::now() + self.debounce;
        while Instant::now() < deadline {
            if cancel.is_cancelled() || map.get(scope_id).is_none_or(|f| f.generation != my_gen) {
                return false;
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(20));
            let Ok((guard, _)) = cv.wait_timeout(map, wait) else {
                return false;
            };
            map = guard;
        }
        !cancel.is_cancelled() && map.get(scope_id).is_some_and(|f| f.generation == my_gen)
    }
}

fn load_workspace_shield(root: &Path) -> PrivacyShield {
    match crate::scm::open_dir_nofollow(root) {
        Ok(fd) => crate::transport::wire::workspace_policy::load_shield_at_dir(&fd),
        Err(_) => PrivacyShield::fail_closed("workspace root unavailable"),
    }
}
