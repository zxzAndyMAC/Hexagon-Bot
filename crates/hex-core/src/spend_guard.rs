//! D41-P0 spend circuit breaker, per-turn tool-step guard, and multi-bot dead-loop detector.
//!
//! Cost model (fail-closed):
//! - False negative (halting a turn to `NeedsYou` when approaching a spend cap, step ceiling, or
//!   suspected ping-pong loop): costs one human review/confirmation click.
//! - False positive (continuing unattended API spend past a daily/monthly limit, executing runaway
//!   tool loops, or bouncing infinitely between bots): causes unbounded financial or workspace damage.
//!
//! All monetary calculations use integer micro-USD (`1 USD = 1_000_000 micro-USD`) with overflow-safe
//! `u128` addition and fail-closed `u64` overflow handling.

use core::fmt;

use crate::context_budget::{ratio_bps, saturate_u128_to_u64};
use crate::id::BotId;

/// Exact micro-USD units per 1.00 USD (`1_000_000`).
pub const MICRO_USD_PER_USD: u64 = 1_000_000;
/// Default maximum tool invocations allowed within a single agent turn.
pub const DEFAULT_MAX_TOOL_STEPS_PER_TURN: u32 = 32;
/// Default maximum inter-bot handoff hops allowed per user wave (single source of truth in `group`).
pub const DEFAULT_MAX_GROUP_HOPS: u8 = crate::group::DEFAULT_MAX_BOT_HOPS;
/// Default maximum completed consecutive back-and-forth ping-pong cycles (`A -> B -> A`) before halting.
pub const DEFAULT_MAX_PING_PONG_CYCLES: u8 = 1;

/// Configuration validation errors for D41-P0 circuit breakers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpendGuardError {
    ZeroHardStopLimit,
    SoftWarnExceedsHardStop { soft_warn_micro_usd: u64, hard_stop_micro_usd: u64 },
    ZeroMaxToolSteps,
    InvalidWarnStep { warn_at_step: u32, max_steps: u32 },
    ZeroMaxGroupHops,
    ZeroMaxPingPongCycles,
}

impl fmt::Display for SpendGuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroHardStopLimit => {
                f.write_str("spend hard_stop_micro_usd must be strictly greater than zero")
            }
            Self::SoftWarnExceedsHardStop {
                soft_warn_micro_usd,
                hard_stop_micro_usd,
            } => write!(
                f,
                "spend soft_warn ({soft_warn_micro_usd}) exceeds hard_stop ({hard_stop_micro_usd})"
            ),
            Self::ZeroMaxToolSteps => f.write_str("max_steps must be at least 1"),
            Self::InvalidWarnStep { warn_at_step, max_steps } => {
                write!(f, "warn_at_step ({warn_at_step}) must be within 1..={max_steps}")
            }
            Self::ZeroMaxGroupHops => f.write_str("max_hops must be at least 1"),
            Self::ZeroMaxPingPongCycles => f.write_str("max_ping_pong_cycles must be at least 1"),
        }
    }
}

impl std::error::Error for SpendGuardError {}

/// Rolling window scope evaluated by [`SpendPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpendGuardScope {
    Daily,
    Monthly,
}

/// Module-scoped alias preserving D41 naming without colliding with `fallback::SpendLimitScope`.
pub type SpendLimitScope = SpendGuardScope;

/// Validated `(soft_warn, hard_stop)` micro-USD spend band (`0 < hard_stop`, `soft_warn <= hard_stop`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpendLimitBand {
    soft_warn_micro_usd: u64,
    hard_stop_micro_usd: u64,
}

impl SpendLimitBand {
    pub const fn new(
        soft_warn_micro_usd: u64,
        hard_stop_micro_usd: u64,
    ) -> Result<Self, SpendGuardError> {
        if hard_stop_micro_usd == 0 {
            return Err(SpendGuardError::ZeroHardStopLimit);
        }
        if soft_warn_micro_usd > hard_stop_micro_usd {
            return Err(SpendGuardError::SoftWarnExceedsHardStop {
                soft_warn_micro_usd,
                hard_stop_micro_usd,
            });
        }
        Ok(Self { soft_warn_micro_usd, hard_stop_micro_usd })
    }

    #[must_use]
    pub const fn soft_warn_micro_usd(self) -> u64 { self.soft_warn_micro_usd }
    #[must_use]
    pub const fn hard_stop_micro_usd(self) -> u64 { self.hard_stop_micro_usd }
}

/// Point-in-time spend ledger snapshot plus estimated cost of the candidate step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SpendLedgerSnapshot {
    pub daily_spent_micro_usd: u64,
    pub monthly_spent_micro_usd: u64,
    pub pending_estimated_micro_usd: u64,
}

/// Outcome of evaluating a [`SpendLedgerSnapshot`] against a [`SpendPolicy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpendGuardDecision {
    Allow,
    SoftWarn {
        scopes: Vec<SpendGuardScope>,
        daily_ratio_bps: Option<u16>,
        monthly_ratio_bps: Option<u16>,
    },
    HardStopNeedsHuman {
        scopes: Vec<SpendGuardScope>,
        next_daily_micro_usd: u64,
        next_monthly_micro_usd: u64,
    },
}

/// Encapsulated daily and monthly spend circuit-breaker policy (D41-P0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SpendPolicy {
    daily: Option<SpendLimitBand>,
    monthly: Option<SpendLimitBand>,
}

impl SpendPolicy {
    #[must_use]
    pub const fn unlimited() -> Self { Self { daily: None, monthly: None } }
    #[must_use]
    pub const fn new(daily: Option<SpendLimitBand>, monthly: Option<SpendLimitBand>) -> Self {
        Self { daily, monthly }
    }
    #[must_use]
    pub const fn with_daily(mut self, band: SpendLimitBand) -> Self {
        self.daily = Some(band);
        self
    }
    #[must_use]
    pub const fn with_monthly(mut self, band: SpendLimitBand) -> Self {
        self.monthly = Some(band);
        self
    }
    #[must_use]
    pub const fn daily(&self) -> Option<SpendLimitBand> { self.daily }
    #[must_use]
    pub const fn monthly(&self) -> Option<SpendLimitBand> { self.monthly }

    /// Evaluates `snapshot` with overflow-safe `u128` addition (fail-closed on `u64` overflow).
    #[must_use]
    pub fn evaluate(&self, snapshot: SpendLedgerSnapshot) -> SpendGuardDecision {
        let next_daily = u128::from(snapshot.daily_spent_micro_usd)
            + u128::from(snapshot.pending_estimated_micro_usd);
        let next_monthly = u128::from(snapshot.monthly_spent_micro_usd)
            + u128::from(snapshot.pending_estimated_micro_usd);

        let mut hard_scopes = Vec::new();
        if next_daily > u128::from(u64::MAX)
            || self.daily.is_some_and(|b| next_daily >= u128::from(b.hard_stop_micro_usd))
        {
            hard_scopes.push(SpendGuardScope::Daily);
        }
        if next_monthly > u128::from(u64::MAX)
            || self.monthly.is_some_and(|b| next_monthly >= u128::from(b.hard_stop_micro_usd))
        {
            hard_scopes.push(SpendGuardScope::Monthly);
        }
        if !hard_scopes.is_empty() {
            return SpendGuardDecision::HardStopNeedsHuman {
                scopes: hard_scopes,
                next_daily_micro_usd: saturate_u128_to_u64(next_daily),
                next_monthly_micro_usd: saturate_u128_to_u64(next_monthly),
            };
        }

        let daily_ratio_bps =
            self.daily.map(|b| ratio_bps(next_daily, u128::from(b.hard_stop_micro_usd)));
        let monthly_ratio_bps =
            self.monthly.map(|b| ratio_bps(next_monthly, u128::from(b.hard_stop_micro_usd)));

        let mut soft_scopes = Vec::new();
        if self.daily.is_some_and(|b| next_daily >= u128::from(b.soft_warn_micro_usd)) {
            soft_scopes.push(SpendGuardScope::Daily);
        }
        if self.monthly.is_some_and(|b| next_monthly >= u128::from(b.soft_warn_micro_usd)) {
            soft_scopes.push(SpendGuardScope::Monthly);
        }
        if !soft_scopes.is_empty() {
            return SpendGuardDecision::SoftWarn {
                scopes: soft_scopes,
                daily_ratio_bps,
                monthly_ratio_bps,
            };
        }
        SpendGuardDecision::Allow
    }
}

/// Outcome of advancing [`ToolStepGuard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolStepDecision {
    Allow { steps_executed: u32, remaining_steps: u32 },
    SoftWarnNearLimit { steps_executed: u32, max_steps: u32, remaining_steps: u32 },
    HardStopNeedsHuman { steps_executed: u32, max_steps: u32 },
}

/// Per-turn tool-step circuit breaker (default ceiling: `32` steps per turn).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ToolStepGuard {
    max_steps: u32,
    warn_at_step: u32,
    steps_executed: u32,
}

impl ToolStepGuard {
    pub const fn new(max_steps: u32) -> Result<Self, SpendGuardError> {
        if max_steps == 0 {
            return Err(SpendGuardError::ZeroMaxToolSteps);
        }
        let scaled = ((max_steps as u64) * 4) / 5;
        let warn_at_step = if scaled == 0 { 1 } else { scaled as u32 };
        Ok(Self { max_steps, warn_at_step, steps_executed: 0 })
    }

    pub const fn with_warn_at(max_steps: u32, warn_at_step: u32) -> Result<Self, SpendGuardError> {
        if max_steps == 0 {
            return Err(SpendGuardError::ZeroMaxToolSteps);
        }
        if warn_at_step == 0 || warn_at_step > max_steps {
            return Err(SpendGuardError::InvalidWarnStep { warn_at_step, max_steps });
        }
        Ok(Self { max_steps, warn_at_step, steps_executed: 0 })
    }

    #[must_use]
    pub const fn max_steps(&self) -> u32 { self.max_steps }
    #[must_use]
    pub const fn warn_at_step(&self) -> u32 { self.warn_at_step }
    #[must_use]
    pub const fn steps_executed(&self) -> u32 { self.steps_executed }
    #[must_use]
    pub const fn remaining_steps(&self) -> u32 { self.max_steps.saturating_sub(self.steps_executed) }
    #[must_use]
    pub const fn would_exceed(&self) -> bool { self.steps_executed >= self.max_steps }

    /// Consumes one step or halts without incrementing past `max_steps`.
    pub fn try_advance_step(&mut self) -> ToolStepDecision {
        if self.steps_executed >= self.max_steps {
            return ToolStepDecision::HardStopNeedsHuman {
                steps_executed: self.steps_executed,
                max_steps: self.max_steps,
            };
        }
        self.steps_executed += 1;
        let remaining_steps = self.max_steps - self.steps_executed;
        if self.steps_executed >= self.warn_at_step {
            ToolStepDecision::SoftWarnNearLimit {
                steps_executed: self.steps_executed,
                max_steps: self.max_steps,
                remaining_steps,
            }
        } else {
            ToolStepDecision::Allow { steps_executed: self.steps_executed, remaining_steps }
        }
    }
}

impl Default for ToolStepGuard {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_MAX_TOOL_STEPS_PER_TURN,
            warn_at_step: ((DEFAULT_MAX_TOOL_STEPS_PER_TURN as u64 * 4) / 5) as u32,
            steps_executed: 0,
        }
    }
}

/// Fail-closed reason a multi-bot handoff chain was halted to `NeedsYou`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopBreakReason {
    SelfTrigger { bot_id: BotId },
    HopLimitExceeded { hops_used: u8, max_hops: u8 },
    PingPongDetected { bot_a: BotId, bot_b: BotId, cycles: u8 },
}

/// Outcome of [`GroupLoopGuard::record_handoff`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopGuardDecision {
    Allow { hops_used: u8, hops_remaining: u8 },
    BreakToNeedsYou(LoopBreakReason),
}

/// Multi-bot dead-loop and ping-pong detector FSM (D41-P0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupLoopGuard {
    max_hops: u8,
    max_ping_pong_cycles: u8,
    hops_used: u8,
    recent_edges: Vec<(BotId, BotId)>,
}

impl GroupLoopGuard {
    pub const fn new(max_hops: u8, max_ping_pong_cycles: u8) -> Result<Self, SpendGuardError> {
        if max_hops == 0 {
            return Err(SpendGuardError::ZeroMaxGroupHops);
        }
        if max_ping_pong_cycles == 0 {
            return Err(SpendGuardError::ZeroMaxPingPongCycles);
        }
        Ok(Self {
            max_hops,
            max_ping_pong_cycles,
            hops_used: 0,
            recent_edges: Vec::new(),
        })
    }

    #[must_use]
    pub const fn max_hops(&self) -> u8 { self.max_hops }
    #[must_use]
    pub const fn max_ping_pong_cycles(&self) -> u8 { self.max_ping_pong_cycles }
    #[must_use]
    pub const fn hops_used(&self) -> u8 { self.hops_used }
    #[must_use]
    pub const fn hops_remaining(&self) -> u8 { self.max_hops.saturating_sub(self.hops_used) }
    #[must_use]
    pub fn recent_edges(&self) -> &[(BotId, BotId)] { &self.recent_edges }

    /// Evaluates and records a `(from_bot -> to_bot)` handoff; leaves state untouched on break.
    pub fn record_handoff(&mut self, from_bot: BotId, to_bot: BotId) -> LoopGuardDecision {
        if from_bot == to_bot {
            return LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::SelfTrigger {
                bot_id: from_bot,
            });
        }
        if self.hops_used >= self.max_hops {
            return LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::HopLimitExceeded {
                hops_used: self.hops_used,
                max_hops: self.max_hops,
            });
        }

        let mut matched_tail: usize = 0;
        for (step, &(src, dst)) in self.recent_edges.iter().rev().enumerate() {
            let expected = if step % 2 == 0 {
                (to_bot, from_bot)
            } else {
                (from_bot, to_bot)
            };
            if (src, dst) == expected {
                matched_tail += 1;
            } else {
                break;
            }
        }
        let consecutive_edges = matched_tail + 1;
        let cycles = u8::try_from(consecutive_edges / 2).unwrap_or(u8::MAX);
        if cycles >= self.max_ping_pong_cycles {
            return LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::PingPongDetected {
                bot_a: from_bot,
                bot_b: to_bot,
                cycles,
            });
        }

        self.recent_edges.push((from_bot, to_bot));
        self.hops_used += 1;
        LoopGuardDecision::Allow {
            hops_used: self.hops_used,
            hops_remaining: self.max_hops - self.hops_used,
        }
    }
}

impl Default for GroupLoopGuard {
    fn default() -> Self {
        Self {
            max_hops: DEFAULT_MAX_GROUP_HOPS,
            max_ping_pong_cycles: DEFAULT_MAX_PING_PONG_CYCLES,
            hops_used: 0,
            recent_edges: Vec::new(),
        }
    }
}

/// Non-fatal advisory warnings surfaced by [`ExecutionCircuitBreaker::evaluate_turn_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CircuitWarnReason {
    SpendNearLimit {
        scopes: Vec<SpendGuardScope>,
        daily_ratio_bps: Option<u16>,
        monthly_ratio_bps: Option<u16>,
    },
    ToolStepNearLimit { steps_executed: u32, max_steps: u32, remaining_steps: u32 },
}

/// Fail-closed halt cause returned by [`ExecutionCircuitBreaker::evaluate_turn_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CircuitHaltReason {
    SpendLimitReached {
        scopes: Vec<SpendGuardScope>,
        next_daily_micro_usd: u64,
        next_monthly_micro_usd: u64,
    },
    ToolStepLimitReached { steps_executed: u32, max_steps: u32 },
    GroupLoopDetected(LoopBreakReason),
}

/// Unified verdict returned by [`ExecutionCircuitBreaker::evaluate_turn_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CircuitBreakerVerdict {
    Allow,
    SoftWarn(Vec<CircuitWarnReason>),
    HaltNeedsYou(CircuitHaltReason),
}

/// Unified pure facade composing [`SpendPolicy`], [`ToolStepGuard`], and optional [`GroupLoopGuard`].
///
/// Atomic on halt: if any breaker halts, neither `tool_guard` nor `group_handoff` is mutated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionCircuitBreaker;

impl ExecutionCircuitBreaker {
    #[must_use]
    pub fn evaluate_turn_step(
        spend_policy: &SpendPolicy,
        spend_snapshot: SpendLedgerSnapshot,
        tool_guard: &mut ToolStepGuard,
        group_handoff: Option<(&mut GroupLoopGuard, BotId, BotId)>,
    ) -> CircuitBreakerVerdict {
        let spend_decision = spend_policy.evaluate(spend_snapshot);
        if let SpendGuardDecision::HardStopNeedsHuman {
            scopes,
            next_daily_micro_usd,
            next_monthly_micro_usd,
        } = spend_decision
        {
            return CircuitBreakerVerdict::HaltNeedsYou(CircuitHaltReason::SpendLimitReached {
                scopes,
                next_daily_micro_usd,
                next_monthly_micro_usd,
            });
        }
        if tool_guard.would_exceed() {
            return CircuitBreakerVerdict::HaltNeedsYou(CircuitHaltReason::ToolStepLimitReached {
                steps_executed: tool_guard.steps_executed(),
                max_steps: tool_guard.max_steps(),
            });
        }
        if let Some((loop_guard, from_bot, to_bot)) = group_handoff
            && let LoopGuardDecision::BreakToNeedsYou(reason) =
                loop_guard.record_handoff(from_bot, to_bot)
        {
            return CircuitBreakerVerdict::HaltNeedsYou(CircuitHaltReason::GroupLoopDetected(
                reason,
            ));
        }

        let mut warnings = Vec::new();
        if let SpendGuardDecision::SoftWarn {
            scopes,
            daily_ratio_bps,
            monthly_ratio_bps,
        } = spend_decision
        {
            warnings.push(CircuitWarnReason::SpendNearLimit {
                scopes,
                daily_ratio_bps,
                monthly_ratio_bps,
            });
        }
        if let ToolStepDecision::SoftWarnNearLimit {
            steps_executed,
            max_steps,
            remaining_steps,
        } = tool_guard.try_advance_step()
        {
            warnings.push(CircuitWarnReason::ToolStepNearLimit {
                steps_executed,
                max_steps,
                remaining_steps,
            });
        }

        if warnings.is_empty() {
            CircuitBreakerVerdict::Allow
        } else {
            CircuitBreakerVerdict::SoftWarn(warnings)
        }
    }
}
