//! Multi-language adaptive incremental diagnostic budget policy (`ADE-CORE-P1-2`).

use std::collections::BTreeSet;

pub const FAST_TIER_BUDGET_MS: u64 = 3_000;
pub const INCREMENTAL_COLD_BUDGET_MS: u64 = 18_000;
pub const INCREMENTAL_WARM_BUDGET_MS: u64 = 8_000;
pub const MIN_DIAG_BUDGET_MS: u64 = 500;
pub const MAX_DIAG_BUDGET_MS: u64 = 30_000;
pub const DIAG_DEBOUNCE_MS: u64 = 300;
pub const DIAG_CACHE_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const AI_DIAG_CLUSTER_THRESHOLD: usize = 8;

/// Supported diagnostic toolchains in canonical intra-tier execution order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagToolchainKind {
    JsTsFast,
    PythonFast,
    Rust,
    TypeScript,
    PythonType,
    Go,
    Swift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagTier {
    Fast,
    Incremental,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagCacheWarmth {
    Cold,
    Warm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagBudgetPolicy {
    pub fast_tier_ms: u64,
    pub incremental_cold_ms: u64,
    pub incremental_warm_ms: u64,
    pub debounce_ms: u64,
    pub cache_max_bytes: u64,
    pub ai_cluster_threshold: usize,
}

impl Default for DiagBudgetPolicy {
    fn default() -> Self {
        Self {
            fast_tier_ms: FAST_TIER_BUDGET_MS,
            incremental_cold_ms: INCREMENTAL_COLD_BUDGET_MS,
            incremental_warm_ms: INCREMENTAL_WARM_BUDGET_MS,
            debounce_ms: DIAG_DEBOUNCE_MS,
            cache_max_bytes: DIAG_CACHE_MAX_BYTES,
            ai_cluster_threshold: AI_DIAG_CLUSTER_THRESHOLD,
        }
    }
}

impl DiagBudgetPolicy {
    #[must_use]
    pub const fn budget_ms_for(
        &self,
        kind: DiagToolchainKind,
        warmth: DiagCacheWarmth,
        override_ms: Option<u64>,
    ) -> u64 {
        let raw = match override_ms {
            Some(ms) => ms,
            None => match (tier_for(kind), warmth) {
                (DiagTier::Fast, _) => self.fast_tier_ms,
                (DiagTier::Incremental, DiagCacheWarmth::Cold) => self.incremental_cold_ms,
                (DiagTier::Incremental, DiagCacheWarmth::Warm) => self.incremental_warm_ms,
            },
        };
        clamp_budget_ms(raw)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagRunBudget {
    pub kind: DiagToolchainKind,
    pub tier: DiagTier,
    pub timeout_ms: u64,
}

#[must_use]
pub const fn tier_for(kind: DiagToolchainKind) -> DiagTier {
    match kind {
        DiagToolchainKind::JsTsFast | DiagToolchainKind::PythonFast => DiagTier::Fast,
        DiagToolchainKind::Rust
        | DiagToolchainKind::TypeScript
        | DiagToolchainKind::PythonType
        | DiagToolchainKind::Go
        | DiagToolchainKind::Swift => DiagTier::Incremental,
    }
}

#[must_use]
pub const fn budget_ms(
    kind: DiagToolchainKind,
    warmth: DiagCacheWarmth,
    override_ms: Option<u64>,
) -> u64 {
    let raw = match override_ms {
        Some(ms) => ms,
        None => match (tier_for(kind), warmth) {
            (DiagTier::Fast, _) => FAST_TIER_BUDGET_MS,
            (DiagTier::Incremental, DiagCacheWarmth::Cold) => INCREMENTAL_COLD_BUDGET_MS,
            (DiagTier::Incremental, DiagCacheWarmth::Warm) => INCREMENTAL_WARM_BUDGET_MS,
        },
    };
    clamp_budget_ms(raw)
}

/// Deduplicated deterministic schedule: `Fast` before `Incremental`, fixed enum order within tier.
#[must_use]
pub fn plan_toolchain_schedule(
    detected: &[DiagToolchainKind],
    warmth: DiagCacheWarmth,
) -> Vec<DiagRunBudget> {
    let unique: BTreeSet<(DiagTier, DiagToolchainKind)> =
        detected.iter().map(|&k| (tier_for(k), k)).collect();
    unique
        .into_iter()
        .map(|(tier, kind)| DiagRunBudget {
            kind,
            tier,
            timeout_ms: budget_ms(kind, warmth, None),
        })
        .collect()
}

#[must_use]
pub const fn should_cluster_with_ai(new_error_count: usize) -> bool {
    new_error_count >= AI_DIAG_CLUSTER_THRESHOLD
}

/// Deterministic LRU eviction for `(cache_key, size_bytes, last_access_ms)` entries to `<= max_bytes`.
#[must_use]
pub fn evict_cache_entries_lru(entries: &[(String, u64, u64)], max_bytes: u64) -> Vec<String> {
    let mut total: u128 = entries.iter().map(|(_, size, _)| u128::from(*size)).sum();
    let limit = u128::from(max_bytes);
    if total <= limit {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|&a, &b| {
        entries[a]
            .2
            .cmp(&entries[b].2)
            .then_with(|| entries[a].0.cmp(&entries[b].0))
    });
    let mut evicted = Vec::new();
    for idx in order {
        if total <= limit {
            break;
        }
        total = total.saturating_sub(u128::from(entries[idx].1));
        evicted.push(entries[idx].0.clone());
    }
    evicted
}

const fn clamp_budget_ms(ms: u64) -> u64 {
    if ms < MIN_DIAG_BUDGET_MS {
        MIN_DIAG_BUDGET_MS
    } else if ms > MAX_DIAG_BUDGET_MS {
        MAX_DIAG_BUDGET_MS
    } else {
        ms
    }
}
