//! Lock-free debounced incremental compiler diagnostics (`<= 350L`).
//!
//! Coordinates per-workspace `300ms` single-flight debounce, per-turn immutable
//! baseline caching, and line-shift-immune multiset delta reporting.

use super::diag_exec::{
    DIAG_LRU_MAX_BYTES, DiagCancel, DiagCommandSpec, DiagRunOutcome, DiagRunner, ProcessDiagRunner,
    ensure_private_diag_dir, resolve_diag_target_dir,
};
use super::diag_parse::{
    DiagMultiset, detect_toolchain, format_diagnostic_delta, parse_diagnostics,
};
use crate::Result;
use hex_agent::live::TurnCancel;
use hex_core::SecretRedactor;
use hex_protocol::{SessionId, TurnId, WorkspaceScopeId};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const DIAG_DEBOUNCE_MS: u64 = 300;
pub const DIAG_TIMEOUT_MS: u64 = 4_000;
const BUILD_CACHE_VOL: &str = "/Volumes/HexagonBuildCache";

#[derive(Default)]
struct WorkspaceFlight {
    generation: u64,
    active_cancel: Option<Arc<AtomicBool>>,
}

struct TurnBaseline {
    turn_id: TurnId,
    baseline: Option<DiagMultiset>,
    patched_files: BTreeSet<String>,
}

/// Shared coordinator managing per-workspace `300ms` single-flight debounce and turn baselines.
#[derive(Clone)]
pub struct DiagnosticsCoordinator {
    runner: Arc<dyn DiagRunner>,
    debounce: Duration,
    timeout: Duration,
    lru_max_bytes: u64,
    target_root_override: Option<PathBuf>,
    flights: Arc<(Mutex<HashMap<WorkspaceScopeId, WorkspaceFlight>>, Condvar)>,
    baselines: Arc<Mutex<HashMap<(SessionId, WorkspaceScopeId), TurnBaseline>>>,
}

impl Default for DiagnosticsCoordinator {
    fn default() -> Self {
        Self::new(
            Arc::new(ProcessDiagRunner),
            Duration::from_millis(DIAG_DEBOUNCE_MS),
            Duration::from_millis(DIAG_TIMEOUT_MS),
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
    pub fn new(
        runner: Arc<dyn DiagRunner>,
        debounce: Duration,
        timeout: Duration,
        lru_max_bytes: u64,
    ) -> Self {
        Self {
            runner,
            debounce,
            timeout,
            lru_max_bytes,
            target_root_override: None,
            flights: Arc::new((Mutex::new(HashMap::new()), Condvar::new())),
            baselines: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    #[cfg(test)]
    pub fn with_target_root(mut self, root: PathBuf) -> Self {
        self.target_root_override = Some(root);
        self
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
        let Some(toolchain) = detect_toolchain(req.workspace_root, req.patched_rel_path) else {
            return;
        };
        let Ok(target_dir) = self.target_dir(req.scope_id) else {
            return;
        };
        let spec = DiagCommandSpec {
            toolchain: toolchain.clone(),
            workspace_root: req.workspace_root.to_path_buf(),
            target_dir,
            timeout: self.timeout,
        };
        let never_superseded = AtomicBool::new(false);
        let cancel = DiagCancel {
            turn: req.turn_cancel,
            superseded: &never_superseded,
        };
        if let DiagRunOutcome::Output(raw) = self.runner.run(&spec, cancel)
            && !req.turn_cancel.is_cancelled()
        {
            let parsed = parse_diagnostics(&toolchain, req.workspace_root, &raw);
            if let Ok(mut map) = self.baselines.lock()
                && let Some(entry) = map.get_mut(&key)
                && entry.turn_id == *req.turn_id
            {
                entry.baseline = Some(parsed);
            }
        }
    }

    /// Runs `300ms` debounced single-flight diagnostics after an `apply_patch` write.
    pub fn run_post_edit(
        &self,
        req: &DiagEditRequest<'_>,
        redactor: &SecretRedactor,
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
        let toolchain = detect_toolchain(req.workspace_root, req.patched_rel_path)?;
        let target_dir = self.target_dir(req.scope_id).ok()?;

        // Single-flight debounce: bump generation and cancel any superseded in-flight run.
        let (my_gen, my_cancel) = {
            let (lock, cv) = &*self.flights;
            let Ok(mut map) = lock.lock() else {
                return None;
            };
            let flight = map.entry(req.scope_id.clone()).or_default();
            flight.generation = flight.generation.wrapping_add(1);
            if let Some(prev) = flight.active_cancel.take() {
                prev.store(true, Ordering::Release);
            }
            let c = Arc::new(AtomicBool::new(false));
            flight.active_cancel = Some(c.clone());
            cv.notify_all();
            (flight.generation, c)
        };

        let cancel = DiagCancel {
            turn: req.turn_cancel,
            superseded: &my_cancel,
        };
        if !self.wait_debounce(req.scope_id, my_gen, cancel) || cancel.is_cancelled() {
            return None;
        }
        let spec = DiagCommandSpec {
            toolchain: toolchain.clone(),
            workspace_root: req.workspace_root.to_path_buf(),
            target_dir,
            timeout: self.timeout,
        };
        let outcome = self.runner.run(&spec, cancel);
        if cancel.is_cancelled() {
            return None;
        }
        let DiagRunOutcome::Output(raw) = outcome else {
            return None;
        };
        let post = parse_diagnostics(&toolchain, req.workspace_root, &raw);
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
