//! D32 five-segment context budget calculator and auto-compaction threshold policy.
//!
//! Cost model (fail-closed):
//! - False negative (refusing to fabricate a `128_000` window when model metadata is absent, or
//!   recommending auto-compaction early): asks the caller for an explicit model window or runs
//!   one extra compaction pass.
//! - False positive (silently inventing a synthetic context window or allowing overflow past the
//!   real model limit): causes hard provider 400 failures or silent prompt truncation.
//!
//! All utilization, segment-share, and threshold comparisons use overflow-safe `u128` integer
//! arithmetic with zero floating-point drift and zero IO.

use core::fmt;

use crate::capability_resolver::McpTokenBudgetReport;
use crate::effort_policy::ModelDescriptor;

/// Lower inclusive bound for auto-compaction threshold percentage (`50%`).
pub const MIN_AUTO_COMPACT_THRESHOLD_PCT: u8 = 50;

/// Upper inclusive bound for auto-compaction threshold percentage (`90%`).
pub const MAX_AUTO_COMPACT_THRESHOLD_PCT: u8 = 90;

/// Default auto-compaction trigger threshold percentage (`80%`).
pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PCT: u8 = 80;

/// Full-scale basis points denominator (`100.00% = 10_000 bps`).
const FULL_SCALE_BPS: u128 = 10_000;

/// Validation errors returned by [`AutoCompactThresholdPct`], [`resolve_model_context_window`],
/// and [`ContextBudgetCalculator::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContextBudgetError {
    ThresholdOutOfRange {
        requested_pct: u8,
        min_pct: u8,
        max_pct: u8,
    },
    MissingContextWindow,
    InvalidContextWindow,
}

impl fmt::Display for ContextBudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThresholdOutOfRange {
                requested_pct,
                min_pct,
                max_pct,
            } => write!(
                f,
                "auto-compact threshold {requested_pct}% is outside allowed range {min_pct}%..={max_pct}%"
            ),
            Self::MissingContextWindow => {
                f.write_str("model context window is missing and no positive fallback was provided")
            }
            Self::InvalidContextWindow => {
                f.write_str("context window must be strictly greater than zero tokens")
            }
        }
    }
}

impl std::error::Error for ContextBudgetError {}

/// Validated auto-compaction trigger threshold percentage strictly bounded to `50..=90`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AutoCompactThresholdPct {
    pct: u8,
}

impl AutoCompactThresholdPct {
    /// Constructs a validated threshold, rejecting values below `50` or above `90`.
    pub const fn new(pct: u8) -> Result<Self, ContextBudgetError> {
        if pct < MIN_AUTO_COMPACT_THRESHOLD_PCT || pct > MAX_AUTO_COMPACT_THRESHOLD_PCT {
            return Err(ContextBudgetError::ThresholdOutOfRange {
                requested_pct: pct,
                min_pct: MIN_AUTO_COMPACT_THRESHOLD_PCT,
                max_pct: MAX_AUTO_COMPACT_THRESHOLD_PCT,
            });
        }
        Ok(Self { pct })
    }

    /// Explicitly clamps an arbitrary percentage into `[50, 90]`.
    #[must_use]
    pub const fn clamped(pct: u8) -> Self {
        let clamped = if pct < MIN_AUTO_COMPACT_THRESHOLD_PCT {
            MIN_AUTO_COMPACT_THRESHOLD_PCT
        } else if pct > MAX_AUTO_COMPACT_THRESHOLD_PCT {
            MAX_AUTO_COMPACT_THRESHOLD_PCT
        } else {
            pct
        };
        Self { pct: clamped }
    }

    /// Returns the validated integer percentage (`50..=90`).
    #[must_use]
    pub const fn get(self) -> u8 {
        self.pct
    }
}

impl Default for AutoCompactThresholdPct {
    fn default() -> Self {
        Self {
            pct: DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
        }
    }
}

impl fmt::Display for AutoCompactThresholdPct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.pct)
    }
}

/// Exact five-segment token occupancy breakdown for the D32 context meter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ContextSegments {
    pub system_rules: u64,
    pub mcp_schemas: u64,
    pub memory: u64,
    pub conversation: u64,
    pub output_reserve: u64,
}

impl ContextSegments {
    /// Populates `mcp_schemas` directly from a pure [`McpTokenBudgetReport`].
    #[must_use]
    pub const fn with_mcp_budget(mut self, report: &McpTokenBudgetReport) -> Self {
        self.mcp_schemas = report.total_estimated_tokens;
        self
    }

    #[must_use]
    const fn input_tokens_u128(self) -> u128 {
        (self.system_rules as u128)
            + (self.mcp_schemas as u128)
            + (self.memory as u128)
            + (self.conversation as u128)
    }

    #[must_use]
    const fn total_tokens_u128(self) -> u128 {
        self.input_tokens_u128() + (self.output_reserve as u128)
    }

    /// Saturating `u64` sum of the four prompt-input segments (excluding `output_reserve`).
    #[must_use]
    pub const fn input_tokens(self) -> u64 {
        saturate_u128_to_u64(self.input_tokens_u128())
    }

    /// Saturating `u64` sum of all five segments.
    #[must_use]
    pub const fn total_tokens(self) -> u64 {
        saturate_u128_to_u64(self.total_tokens_u128())
    }
}

/// Per-segment occupancy shares in basis points (`0..=10_000`) for stacked bar rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ContextSegmentSharesBps {
    pub system_rules: u16,
    pub mcp_schemas: u16,
    pub memory: u16,
    pub conversation: u16,
    pub output_reserve: u16,
}

/// Compaction recommendation or hard-overflow verdict produced by [`ContextBudgetCalculator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompactionStatus {
    /// Total occupancy is strictly below `threshold` and `output_reserve < window_tokens`.
    Healthy,
    /// Occupancy reached or exceeded `threshold` while staying within `window_tokens`.
    AutoCompactRecommended {
        threshold_pct: u8,
        utilization_bps: u16,
        target_reclaim_tokens: u64,
    },
    /// Total occupancy exceeds `window_tokens`, or `output_reserve >= window_tokens`.
    HardOverflow { overflow_tokens: u64 },
}

/// Validated five-segment context budget evaluation report (D32).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContextBudgetReport {
    window_tokens: u64,
    segments: ContextSegments,
    threshold: AutoCompactThresholdPct,
    working_budget_tokens: u64,
    total_used_tokens: u64,
    input_used_tokens: u64,
    available_input_budget: u64,
    remaining_tokens: u64,
    overflow_tokens: u64,
    utilization_bps: u16,
    segment_shares_bps: ContextSegmentSharesBps,
    compaction_status: CompactionStatus,
}

impl ContextBudgetReport {
    #[must_use]
    pub const fn window_tokens(&self) -> u64 {
        self.window_tokens
    }

    #[must_use]
    pub const fn segments(&self) -> ContextSegments {
        self.segments
    }

    #[must_use]
    pub const fn threshold(&self) -> AutoCompactThresholdPct {
        self.threshold
    }

    #[must_use]
    pub const fn working_budget_tokens(&self) -> u64 {
        self.working_budget_tokens
    }

    #[must_use]
    pub const fn total_used_tokens(&self) -> u64 {
        self.total_used_tokens
    }

    #[must_use]
    pub const fn input_used_tokens(&self) -> u64 {
        self.input_used_tokens
    }

    #[must_use]
    pub const fn available_input_budget(&self) -> u64 {
        self.available_input_budget
    }

    #[must_use]
    pub const fn remaining_tokens(&self) -> u64 {
        self.remaining_tokens
    }

    #[must_use]
    pub const fn overflow_tokens(&self) -> u64 {
        self.overflow_tokens
    }

    #[must_use]
    pub const fn utilization_bps(&self) -> u16 {
        self.utilization_bps
    }

    #[must_use]
    pub const fn segment_shares_bps(&self) -> ContextSegmentSharesBps {
        self.segment_shares_bps
    }

    #[must_use]
    pub const fn compaction_status(&self) -> CompactionStatus {
        self.compaction_status
    }
}

/// Resolves a model's real context window without ever fabricating a synthetic `128_000` default.
pub const fn resolve_model_context_window(
    descriptor: Option<&ModelDescriptor>,
    explicit_fallback: Option<u64>,
) -> Result<u64, ContextBudgetError> {
    if let Some(desc) = descriptor
        && let Some(window) = desc.context_window
        && window > 0
    {
        return Ok(window);
    }
    if let Some(fallback) = explicit_fallback
        && fallback > 0
    {
        return Ok(fallback);
    }
    Err(ContextBudgetError::MissingContextWindow)
}

/// Pure five-segment context budget calculator (D32).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextBudgetCalculator;

impl ContextBudgetCalculator {
    /// Associated convenience alias for [`resolve_model_context_window`].
    pub const fn resolve_model_context_window(
        descriptor: Option<&ModelDescriptor>,
        explicit_fallback: Option<u64>,
    ) -> Result<u64, ContextBudgetError> {
        resolve_model_context_window(descriptor, explicit_fallback)
    }

    /// Evaluates five-segment occupancy against `window_tokens` and `threshold` using exact `u128` math.
    pub const fn evaluate(
        window_tokens: u64,
        segments: ContextSegments,
        threshold: AutoCompactThresholdPct,
    ) -> Result<ContextBudgetReport, ContextBudgetError> {
        if window_tokens == 0 {
            return Err(ContextBudgetError::InvalidContextWindow);
        }

        let window_u128 = window_tokens as u128;
        let input_u128 = segments.input_tokens_u128();
        let total_u128 = segments.total_tokens_u128();

        let total_used_tokens = saturate_u128_to_u64(total_u128);
        let input_used_tokens = saturate_u128_to_u64(input_u128);
        let available_input_budget = window_tokens.saturating_sub(segments.output_reserve);
        let remaining_tokens = if total_u128 <= window_u128 {
            saturate_u128_to_u64(window_u128 - total_u128)
        } else {
            0
        };
        let overflow_tokens = if total_u128 > window_u128 {
            saturate_u128_to_u64(total_u128 - window_u128)
        } else {
            0
        };

        let utilization_bps = ratio_bps(total_u128, window_u128);
        let segment_shares_bps = ContextSegmentSharesBps {
            system_rules: ratio_bps(segments.system_rules as u128, window_u128),
            mcp_schemas: ratio_bps(segments.mcp_schemas as u128, window_u128),
            memory: ratio_bps(segments.memory as u128, window_u128),
            conversation: ratio_bps(segments.conversation as u128, window_u128),
            output_reserve: ratio_bps(segments.output_reserve as u128, window_u128),
        };

        let threshold_numerator = window_u128 * (threshold.get() as u128);
        let working_budget_tokens = saturate_u128_to_u64(threshold_numerator / 100);

        let compaction_status =
            if total_u128 > window_u128 || segments.output_reserve >= window_tokens {
                CompactionStatus::HardOverflow { overflow_tokens }
            } else if total_u128 * 100 >= threshold_numerator {
                // Largest integer `m` with `m * 100 < window * threshold` so reclaiming
                // `total_u128 - m` brings occupancy strictly below the compaction threshold.
                let strictly_below_limit = (threshold_numerator - 1) / 100;
                let target_reclaim_tokens = saturate_u128_to_u64(total_u128 - strictly_below_limit);
                CompactionStatus::AutoCompactRecommended {
                    threshold_pct: threshold.get(),
                    utilization_bps,
                    target_reclaim_tokens,
                }
            } else {
                CompactionStatus::Healthy
            };

        Ok(ContextBudgetReport {
            window_tokens,
            segments,
            threshold,
            working_budget_tokens,
            total_used_tokens,
            input_used_tokens,
            available_input_budget,
            remaining_tokens,
            overflow_tokens,
            utilization_bps,
            segment_shares_bps,
            compaction_status,
        })
    }
}

pub(crate) const fn saturate_u128_to_u64(value: u128) -> u64 {
    if value > u64::MAX as u128 {
        u64::MAX
    } else {
        value as u64
    }
}

pub(crate) const fn ratio_bps(numerator: u128, denominator: u128) -> u16 {
    let scaled = match numerator.checked_mul(FULL_SCALE_BPS) {
        Some(product) => product / denominator,
        None => FULL_SCALE_BPS,
    };
    if scaled >= FULL_SCALE_BPS {
        FULL_SCALE_BPS as u16
    } else {
        scaled as u16
    }
}
