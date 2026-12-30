//! Primitive 6: `UsageTelemetry` (`UsageRecord`, `UsageDelta`, `UsageLedger`, `SpeedMeter`,
//! `QuotaSnapshot`, `RateLimitWindow`, `QuotaTracker`, and `PoolBudget`).
//!
//! Enforces Z0-SPEC, Z0-INV INV-04, Z0-QA P05, and Z0-AGENT A04 / T01–T15:
//! - `UsageDedupeKey(attempt_id, request_id, accounting_domain, sample_id)` distinct from `ActionKey`.
//! - Missing stable identity marked `Uncertain` (never fabricates random keys).
//! - Cumulative high-water diffing, Delta one-time summation, Final replacement (preserving
//!   known partial counts and fidelity precedence so `ObservedLocal`/`Estimated` NEVER overwrites
//!   finalized `Exact` records), signed `InvoiceAdjustment` (`T01`), mutually exclusive token
//!   bucket normalization (`T02`), real account attribution vs isolated unattributed history (`T10`),
//!   native final replacing temporary observed (`T11`), Replay == 0 billable (`A04`), truncated
//!   partial preserving known input 21 and `Unknown` output (`P05`).
//! - `SpeedMeter` driven exclusively by monotonic [`LogicalTime`] (immune to wall-clock rollback),
//!   deduplicating blocking pause reasons while explicitly tracking non-blocking parallel tool overlap (`T12`).
//! - `QuotaTracker` requiring BOTH `authoritative == true` AND `MeasurementSource::Exact` for
//!   authoritative storage / `hard_skip`, hiding stale percentages (`None`) once post-reset `Unknown`
//!   (`T05`, `T06`, `T07`, `T13`), atomic pool reservations (`T08`), and probe side-effect rejection (`T15`).

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::id::{
    AttemptId, BackendId, BasisPoints, BotId, ExecutionEpoch, ExecutionHostId, PoolId, RequestId,
    Revision, SampleId, SessionId, TurnId, UsageRecordId, WorkspaceScopeId,
};
use crate::time::{LogicalTime, TimestampMs};

/// Low-quota warning entry threshold (`10% == 1000 bps`).
pub const LOW_QUOTA_ENTER_BPS: u16 = 1_000;
/// Low-quota hysteresis clear threshold (`> 15% == 1500 bps`).
pub const LOW_QUOTA_CLEAR_BPS: u16 = 1_500;

/// Origin of a usage event (`Replay` NEVER bills; `A04`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UsageEventOrigin {
    Live,
    Replay,
    Reconcile,
}

/// Fidelity of a usage or quota measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MeasurementSource {
    Exact,
    ObservedLocal,
    Estimated,
}

/// Counter accounting basis (`T01`, `T11`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CounterBasis {
    Delta,
    Cumulative,
    Final,
    InvoiceAdjustment,
}

/// Scope of the raw counter reported by the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CounterScope {
    Request,
    Session,
    Account,
}

/// Cost attribution mode (explicit currency & fixed-point micro-USD; never mixes subscription & API).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BillingMode {
    ApiMetered {
        currency: String,
        micro_usd: Option<i64>,
    },
    SubscriptionIncluded {
        estimated_micro_usd: Option<i64>,
    },
    UnknownPricing,
}

/// Whether the usage event carried a stable, deduplicatable provider/host identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IdentityConfidence {
    Stable,
    Uncertain,
}

/// Cross-bot collision-free usage deduplication key (distinct from cross-attempt `ActionKey`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UsageDedupeKey {
    pub attempt_id: AttemptId,
    pub request_id: RequestId,
    pub accounting_domain: String,
    pub sample_id: SampleId,
}

/// Raw token counts plus vendor inclusion flags (`T02`, `P05`).
///
/// Any unknown field MUST remain `None` (NEVER filled with `0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenCounts {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub reasoning: Option<u64>,
    pub cache_read_included_in_input: bool,
    pub reasoning_included_in_output: bool,
}

/// Mutually exclusive normalized token buckets produced by [`TokenCounts::normalize`] (`T02`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalizedTokenBuckets {
    pub uncached_input: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub output_total: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
}

impl TokenCounts {
    /// Normalizes vendor counts into mutually exclusive buckets without double-counting
    /// cache reads included in input or reasoning included in output (`T02`).
    #[must_use]
    pub fn normalize(self) -> NormalizedTokenBuckets {
        let uncached_input = match (
            self.input,
            self.cache_read,
            self.cache_read_included_in_input,
        ) {
            (Some(inp), Some(cr), true) => Some(inp.saturating_sub(cr)),
            (Some(inp), _, false) => Some(inp),
            (Some(inp), None, true) => Some(inp),
            (None, _, _) => None,
        };

        let output_total = match (
            self.output,
            self.reasoning,
            self.reasoning_included_in_output,
        ) {
            (Some(out), _, true) => Some(out),
            (Some(out), Some(r), false) => Some(out.saturating_add(r)),
            (Some(out), None, false) => Some(out),
            (None, _, _) => None,
        };

        let total = match (uncached_input, output_total) {
            (Some(ui), Some(ot)) => Some(
                ui.saturating_add(self.cache_read.unwrap_or(0))
                    .saturating_add(self.cache_write.unwrap_or(0))
                    .saturating_add(ot),
            ),
            _ => None,
        };

        NormalizedTokenBuckets {
            uncached_input,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            output_total,
            reasoning: self.reasoning,
            total,
        }
    }

    /// Computes `cache_read / max(uncached_input + cache_read, 1)`; returns `None` when incomplete.
    #[must_use]
    pub fn cache_hit_ratio(self) -> Option<f64> {
        let norm = self.normalize();
        let uncached = norm.uncached_input?;
        let cache_read = norm.cache_read?;
        let denom = uncached.saturating_add(cache_read).max(1);
        Some(cache_read as f64 / denom as f64)
    }

    /// Advance exact cumulative detail without changing the basis of a known bucket.
    /// The ledger separately computes billable input/output differences.
    #[must_use]
    pub fn cumulative_details(self, next: Self) -> Option<Self> {
        let monotone = |prev: Option<u64>, n: Option<u64>| n.zip(prev).is_none_or(|(v, p)| v >= p);
        if !monotone(self.input, next.input)
            || !monotone(self.output, next.output)
            || !monotone(self.cache_read, next.cache_read)
            || !monotone(self.cache_write, next.cache_write)
            || !monotone(self.reasoning, next.reasoning)
            || self.cache_read.is_some()
                && next.cache_read.is_some()
                && self.cache_read_included_in_input != next.cache_read_included_in_input
            || self.reasoning.is_some()
                && next.reasoning.is_some()
                && self.reasoning_included_in_output != next.reasoning_included_in_output
        {
            return None;
        }
        let mut merged = self;
        if next.cache_read.is_some() {
            merged.cache_read = next.cache_read;
            merged.cache_read_included_in_input = next.cache_read_included_in_input;
        }
        if next.reasoning.is_some() {
            merged.reasoning = next.reasoning;
            merged.reasoning_included_in_output = next.reasoning_included_in_output;
        }
        merged.cache_write = next.cache_write.or(self.cache_write);
        Some(merged)
    }

    /// Merges a partial incoming final/adjustment onto an existing snapshot, NEVER erasing
    /// an already-known `Some(n)` count with `None` (P1-3).
    #[must_use]
    fn merge_preserving_known(existing: Self, incoming: Self) -> Self {
        Self {
            input: incoming.input.or(existing.input),
            output: incoming.output.or(existing.output),
            cache_read: incoming.cache_read.or(existing.cache_read),
            cache_write: incoming.cache_write.or(existing.cache_write),
            reasoning: incoming.reasoning.or(existing.reasoning),
            cache_read_included_in_input: incoming.cache_read_included_in_input
                || existing.cache_read_included_in_input,
            reasoning_included_in_output: incoming.reasoning_included_in_output
                || existing.reasoning_included_in_output,
        }
    }
}

/// Incoming usage observation delivered to [`UsageLedger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageDelta {
    pub record_id: UsageRecordId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub attempt_id: AttemptId,
    pub attempt_epoch: ExecutionEpoch,
    pub request_id: RequestId,
    pub sample_id: Option<SampleId>,
    pub bot_id: BotId,
    pub backend_id: BackendId,
    pub model_id: String,
    pub accounting_domain: String,
    /// Optional verified billing account identity (`None` isolates usage in unattributed bucket; `T10`).
    pub attributed_account: Option<String>,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub host_id: ExecutionHostId,
    pub origin: UsageEventOrigin,
    pub measurement_source: MeasurementSource,
    pub basis: CounterBasis,
    pub scope: CounterScope,
    pub billing_mode: BillingMode,
    pub counts: TokenCounts,
    pub incomplete: bool,
    pub observed_at: TimestampMs,
}

/// Consolidated usage record stored per `(attempt_id, request_id, accounting_domain)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageRecord {
    pub record_id: UsageRecordId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub attempt_id: AttemptId,
    pub attempt_epoch: ExecutionEpoch,
    pub request_id: RequestId,
    pub bot_id: BotId,
    pub backend_id: BackendId,
    pub model_id: String,
    pub accounting_domain: String,
    pub attributed_account: Option<String>,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub host_id: ExecutionHostId,
    pub measurement_source: MeasurementSource,
    pub billing_mode: BillingMode,
    pub counts: TokenCounts,
    pub incomplete: bool,
    pub identity_confidence: IdentityConfidence,
    pub last_adjustment_output: i64,
    pub observed_at: TimestampMs,
}

/// Outcome of ingesting a [`UsageDelta`] into [`UsageLedger`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageIngestOutcome {
    pub billable_output_delta: i64,
    pub billable_input_delta: i64,
    pub deduplicated: bool,
    pub marked_uncertain: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RequestLedgerKey {
    attempt_id: AttemptId,
    request_id: RequestId,
    accounting_domain: String,
}

#[derive(Clone, Debug)]
struct RequestLedgerSlot {
    record: UsageRecord,
    finalized: bool,
    temporary_observed_output: u64,
    delta_samples_seen: BTreeSet<SampleId>,
    highest_cumulative_output: Option<u64>,
    highest_cumulative_input: Option<u64>,
}

/// Deterministic idempotent usage accounting ledger (`A04`, `P05`, `T01`, `T02`, `T10`, `T11`).
#[derive(Clone, Debug, Default)]
pub struct UsageLedger {
    slots: BTreeMap<RequestLedgerKey, RequestLedgerSlot>,
    uncertain_records: Vec<UsageRecord>,
    unattributed_history_tokens: u64,
    account_attributed_tokens: BTreeMap<String, u64>,
}

impl UsageLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingests a usage delta with strict deduplication, replay exclusion, cumulative high-water
    /// tracking, fidelity-preserving final replacement, signed invoice adjustment, and real
    /// account attribution vs unattributed isolation.
    pub fn ingest(&mut self, delta: UsageDelta) -> UsageIngestOutcome {
        // A04: Replay events NEVER contribute billable usage.
        if delta.origin == UsageEventOrigin::Replay {
            return UsageIngestOutcome {
                billable_output_delta: 0,
                billable_input_delta: 0,
                deduplicated: true,
                marked_uncertain: false,
            };
        }

        // Missing stable identity -> mark Uncertain; NEVER fabricate a random dedupe key (INV-04).
        let Some(sample_id) = delta.sample_id.clone() else {
            let record = UsageRecord {
                record_id: delta.record_id,
                session_id: delta.session_id,
                turn_id: delta.turn_id,
                attempt_id: delta.attempt_id,
                attempt_epoch: delta.attempt_epoch,
                request_id: delta.request_id,
                bot_id: delta.bot_id,
                backend_id: delta.backend_id,
                model_id: delta.model_id,
                accounting_domain: delta.accounting_domain,
                attributed_account: delta.attributed_account,
                workspace_scope_id: delta.workspace_scope_id,
                host_id: delta.host_id,
                measurement_source: delta.measurement_source,
                billing_mode: delta.billing_mode,
                counts: delta.counts,
                incomplete: delta.incomplete,
                identity_confidence: IdentityConfidence::Uncertain,
                last_adjustment_output: 0,
                observed_at: delta.observed_at,
            };
            self.uncertain_records.push(record);
            return UsageIngestOutcome {
                billable_output_delta: 0,
                billable_input_delta: 0,
                deduplicated: false,
                marked_uncertain: true,
            };
        };

        let key = RequestLedgerKey {
            attempt_id: delta.attempt_id,
            request_id: delta.request_id,
            accounting_domain: delta.accounting_domain.clone(),
        };

        if let Some(slot) = self.slots.get_mut(&key) {
            let outcome = apply_to_existing_slot(slot, delta, sample_id);
            let account = slot.record.attributed_account.clone();
            apply_account_delta(
                &mut self.account_attributed_tokens,
                &mut self.unattributed_history_tokens,
                account.as_deref(),
                outcome.billable_output_delta,
            );
            return outcome;
        }

        let initial_out = delta.counts.output.unwrap_or(0);
        let initial_in = delta.counts.input.unwrap_or(0);
        let is_temp_observed = delta.measurement_source == MeasurementSource::ObservedLocal
            && delta.basis != CounterBasis::Final;
        let mut delta_samples_seen = BTreeSet::new();
        if delta.basis == CounterBasis::Delta {
            delta_samples_seen.insert(sample_id);
        }
        let highest_cumulative_output = match delta.basis {
            CounterBasis::Cumulative | CounterBasis::Final | CounterBasis::InvoiceAdjustment => {
                delta.counts.output
            }
            CounterBasis::Delta => None,
        };
        let highest_cumulative_input = match delta.basis {
            CounterBasis::Cumulative | CounterBasis::Final | CounterBasis::InvoiceAdjustment => {
                delta.counts.input
            }
            CounterBasis::Delta => None,
        };

        let account_opt = delta.attributed_account.clone();
        let record = UsageRecord {
            record_id: delta.record_id,
            session_id: delta.session_id,
            turn_id: delta.turn_id,
            attempt_id: delta.attempt_id,
            attempt_epoch: delta.attempt_epoch,
            request_id: delta.request_id,
            bot_id: delta.bot_id,
            backend_id: delta.backend_id,
            model_id: delta.model_id,
            accounting_domain: delta.accounting_domain,
            attributed_account: delta.attributed_account,
            workspace_scope_id: delta.workspace_scope_id,
            host_id: delta.host_id,
            measurement_source: delta.measurement_source,
            billing_mode: delta.billing_mode,
            counts: delta.counts,
            incomplete: delta.incomplete,
            identity_confidence: IdentityConfidence::Stable,
            last_adjustment_output: 0,
            observed_at: delta.observed_at,
        };

        self.slots.insert(
            key,
            RequestLedgerSlot {
                record,
                finalized: matches!(
                    delta.basis,
                    CounterBasis::Final | CounterBasis::InvoiceAdjustment
                ),
                temporary_observed_output: if is_temp_observed { initial_out } else { 0 },
                delta_samples_seen,
                highest_cumulative_output,
                highest_cumulative_input,
            },
        );

        let out_delta = i64::try_from(initial_out).unwrap_or(i64::MAX);
        apply_account_delta(
            &mut self.account_attributed_tokens,
            &mut self.unattributed_history_tokens,
            account_opt.as_deref(),
            out_delta,
        );

        UsageIngestOutcome {
            billable_output_delta: out_delta,
            billable_input_delta: i64::try_from(initial_in).unwrap_or(i64::MAX),
            deduplicated: false,
            marked_uncertain: false,
        }
    }

    /// Imports prior offline local history that cannot be bound to a specific account (`T10`).
    ///
    /// Isolated strictly in `unattributed_history_tokens`; NEVER assigned to whichever account
    /// happens to be signed in now or later.
    pub fn import_unattributed_history(&mut self, tokens: u64) {
        self.unattributed_history_tokens = self.unattributed_history_tokens.saturating_add(tokens);
    }

    #[must_use]
    pub const fn unattributed_history_tokens(&self) -> u64 {
        self.unattributed_history_tokens
    }

    #[must_use]
    pub fn attributed_tokens_for_account(&self, account_key: &str) -> u64 {
        self.account_attributed_tokens
            .get(account_key)
            .copied()
            .unwrap_or(0)
    }

    /// Total consolidated output tokens across all stable request records.
    #[must_use]
    pub fn total_output_tokens(&self) -> u64 {
        self.slots
            .values()
            .filter_map(|s| s.record.counts.output)
            .fold(0u64, u64::saturating_add)
    }

    /// Total consolidated input tokens across all stable request records.
    #[must_use]
    pub fn total_input_tokens(&self) -> u64 {
        self.slots
            .values()
            .filter_map(|s| s.record.counts.input)
            .fold(0u64, u64::saturating_add)
    }

    /// Total remaining provisional `ObservedLocal` output tokens not yet superseded by a native Final (`T11`).
    #[must_use]
    pub fn total_temporary_observed_output(&self) -> u64 {
        self.slots
            .values()
            .map(|s| s.temporary_observed_output)
            .fold(0u64, u64::saturating_add)
    }

    #[must_use]
    pub fn record_for(
        &self,
        attempt_id: AttemptId,
        request_id: RequestId,
        accounting_domain: &str,
    ) -> Option<&UsageRecord> {
        let key = RequestLedgerKey {
            attempt_id,
            request_id,
            accounting_domain: accounting_domain.to_owned(),
        };
        self.slots.get(&key).map(|s| &s.record)
    }

    #[must_use]
    pub fn uncertain_records(&self) -> &[UsageRecord] {
        &self.uncertain_records
    }
}

fn apply_account_delta(
    attributed: &mut BTreeMap<String, u64>,
    unattributed: &mut u64,
    account: Option<&str>,
    delta: i64,
) {
    if delta == 0 {
        return;
    }
    match account {
        Some(acct) => {
            let entry = attributed.entry(acct.to_owned()).or_insert(0);
            if delta > 0 {
                *entry = entry.saturating_add(delta.unsigned_abs());
            } else {
                *entry = entry.saturating_sub(delta.unsigned_abs());
            }
        }
        None => {
            if delta > 0 {
                *unattributed = unattributed.saturating_add(delta.unsigned_abs());
            } else {
                *unattributed = unattributed.saturating_sub(delta.unsigned_abs());
            }
        }
    }
}

fn apply_to_existing_slot(
    slot: &mut RequestLedgerSlot,
    delta: UsageDelta,
    sample_id: SampleId,
) -> UsageIngestOutcome {
    // P1-3: Lower-fidelity source (ObservedLocal/Estimated) NEVER overwrites an already-finalized Exact record.
    if slot.finalized
        && slot.record.measurement_source == MeasurementSource::Exact
        && delta.measurement_source != MeasurementSource::Exact
    {
        return UsageIngestOutcome {
            billable_output_delta: 0,
            billable_input_delta: 0,
            deduplicated: true,
            marked_uncertain: false,
        };
    }

    match delta.basis {
        CounterBasis::Delta => {
            if slot.finalized || !slot.delta_samples_seen.insert(sample_id) {
                return UsageIngestOutcome {
                    billable_output_delta: 0,
                    billable_input_delta: 0,
                    deduplicated: true,
                    marked_uncertain: false,
                };
            }
            let add_out = delta.counts.output.unwrap_or(0);
            let add_in = delta.counts.input.unwrap_or(0);
            if let Some(o) = delta.counts.output {
                slot.record.counts.output =
                    Some(slot.record.counts.output.unwrap_or(0).saturating_add(o));
            }
            if let Some(i) = delta.counts.input {
                slot.record.counts.input =
                    Some(slot.record.counts.input.unwrap_or(0).saturating_add(i));
            }
            if delta.measurement_source == MeasurementSource::ObservedLocal {
                slot.temporary_observed_output =
                    slot.temporary_observed_output.saturating_add(add_out);
            }
            slot.record.observed_at = delta.observed_at;
            UsageIngestOutcome {
                billable_output_delta: i64::try_from(add_out).unwrap_or(i64::MAX),
                billable_input_delta: i64::try_from(add_in).unwrap_or(i64::MAX),
                deduplicated: false,
                marked_uncertain: false,
            }
        }

        CounterBasis::Cumulative => {
            if slot.finalized {
                return UsageIngestOutcome {
                    billable_output_delta: 0,
                    billable_input_delta: 0,
                    deduplicated: true,
                    marked_uncertain: false,
                };
            }
            let mut out_diff = 0i64;
            let mut in_diff = 0i64;
            let mut changed = false;
            if delta.measurement_source == MeasurementSource::Exact
                && slot.record.measurement_source == MeasurementSource::Exact
                && let Some(merged) = slot.record.counts.cumulative_details(delta.counts)
            {
                changed = merged != slot.record.counts;
                slot.record.counts = merged;
            }

            if let Some(new_out) = delta.counts.output {
                let prev = slot
                    .highest_cumulative_output
                    .or(slot.record.counts.output)
                    .unwrap_or(0);
                if new_out > prev {
                    out_diff = i64::try_from(new_out - prev).unwrap_or(i64::MAX);
                    slot.highest_cumulative_output = Some(new_out);
                    slot.record.counts.output = Some(new_out);
                    if delta.measurement_source == MeasurementSource::ObservedLocal {
                        slot.temporary_observed_output = new_out;
                    }
                    changed = true;
                }
            }
            if let Some(new_in) = delta.counts.input {
                let prev = slot
                    .highest_cumulative_input
                    .or(slot.record.counts.input)
                    .unwrap_or(0);
                if new_in > prev {
                    in_diff = i64::try_from(new_in - prev).unwrap_or(i64::MAX);
                    slot.highest_cumulative_input = Some(new_in);
                    slot.record.counts.input = Some(new_in);
                    changed = true;
                }
            }
            if changed {
                slot.record.observed_at = delta.observed_at;
                slot.record.incomplete = delta.incomplete;
            }
            UsageIngestOutcome {
                billable_output_delta: out_diff,
                billable_input_delta: in_diff,
                deduplicated: !changed,
                marked_uncertain: false,
            }
        }

        CounterBasis::Final => {
            // P1-3: Preserve any existing `Some(n)` count if the incoming partial final omits it (`None`).
            let merged_counts =
                TokenCounts::merge_preserving_known(slot.record.counts, delta.counts);
            if slot.finalized && slot.record.counts == merged_counts {
                return UsageIngestOutcome {
                    billable_output_delta: 0,
                    billable_input_delta: 0,
                    deduplicated: true,
                    marked_uncertain: false,
                };
            }
            let prev_out = slot.record.counts.output.unwrap_or(0);
            let prev_in = slot.record.counts.input.unwrap_or(0);
            let new_out = merged_counts.output.unwrap_or(0);
            let new_in = merged_counts.input.unwrap_or(0);

            let out_diff = i64::try_from(new_out)
                .unwrap_or(i64::MAX)
                .saturating_sub(i64::try_from(prev_out).unwrap_or(i64::MAX));
            let in_diff = i64::try_from(new_in)
                .unwrap_or(i64::MAX)
                .saturating_sub(i64::try_from(prev_in).unwrap_or(i64::MAX));

            slot.record.counts = merged_counts;
            slot.record.measurement_source = delta.measurement_source;
            slot.record.billing_mode = delta.billing_mode;
            slot.record.incomplete = delta.incomplete;
            slot.record.observed_at = delta.observed_at;
            slot.finalized = true;
            // T11: Native final replaces temporary observed contribution cleanly.
            slot.temporary_observed_output = 0;

            UsageIngestOutcome {
                billable_output_delta: out_diff,
                billable_input_delta: in_diff,
                deduplicated: false,
                marked_uncertain: false,
            }
        }

        CounterBasis::InvoiceAdjustment => {
            // T01 + P1-3: Merge preserving known fields and compute exact signed adjustment.
            let merged_counts =
                TokenCounts::merge_preserving_known(slot.record.counts, delta.counts);
            let prev_out = slot.record.counts.output.unwrap_or(0);
            let prev_in = slot.record.counts.input.unwrap_or(0);
            let new_out = merged_counts.output.unwrap_or(0);
            let new_in = merged_counts.input.unwrap_or(0);

            let out_diff = i64::try_from(new_out)
                .unwrap_or(i64::MAX)
                .saturating_sub(i64::try_from(prev_out).unwrap_or(i64::MAX));
            let in_diff = i64::try_from(new_in)
                .unwrap_or(i64::MAX)
                .saturating_sub(i64::try_from(prev_in).unwrap_or(i64::MAX));

            if out_diff == 0 && in_diff == 0 {
                return UsageIngestOutcome {
                    billable_output_delta: 0,
                    billable_input_delta: 0,
                    deduplicated: true,
                    marked_uncertain: false,
                };
            }

            slot.record.counts = merged_counts;
            slot.record.measurement_source = MeasurementSource::Exact;
            slot.record.incomplete = false;
            slot.record.last_adjustment_output = out_diff;
            slot.record.observed_at = delta.observed_at;
            slot.finalized = true;
            slot.temporary_observed_output = 0;

            UsageIngestOutcome {
                billable_output_delta: out_diff,
                billable_input_delta: in_diff,
                deduplicated: false,
                marked_uncertain: false,
            }
        }
    }
}

/// Blocking pause reasons subtracted from `active_generation_ms` in [`SpeedMeter`].
///
/// Deduplicated as a set so nested or repeated pauses compute the exact interval union.
/// Parallel non-blocking tools (`T12`) are tracked separately via [`SpeedMeter::parallel_tool_started`]
/// / [`SpeedMeter::parallel_tool_ended`] and NEVER enter this set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PauseReason {
    PermissionPending,
    BlockingToolWait,
    Paused,
    Cooling,
    Switching,
}

/// Monotonic generation-speed and TTFT meter (`T03`, `T04`, `T09`, `T12`).
///
/// Driven exclusively by [`LogicalTime`] so wall-clock rollbacks never distort speed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeedMeter {
    dispatch_at: LogicalTime,
    generation_started: bool,
    first_visible_at: Option<LogicalTime>,
    first_visible_tokens: Option<u64>,
    first_visible_active_ms: Option<u64>,
    active_pause_reasons: BTreeSet<PauseReason>,
    active_parallel_tools: u32,
    parallel_tools_observed: u32,
    active_segment_start: Option<LogicalTime>,
    accumulated_active_ms: u64,
    last_active_timestamp: LogicalTime,
    visible_output_tokens: u64,
    total_output_tokens: u64,
    stopped_at: Option<LogicalTime>,
}

impl SpeedMeter {
    #[must_use]
    pub fn new(dispatch_at: LogicalTime) -> Self {
        Self {
            dispatch_at,
            generation_started: false,
            first_visible_at: None,
            first_visible_tokens: None,
            first_visible_active_ms: None,
            active_pause_reasons: BTreeSet::new(),
            active_parallel_tools: 0,
            parallel_tools_observed: 0,
            active_segment_start: None,
            accumulated_active_ms: 0,
            last_active_timestamp: dispatch_at,
            visible_output_tokens: 0,
            total_output_tokens: 0,
            stopped_at: None,
        }
    }

    pub fn generation_started(&mut self, at: LogicalTime) {
        if self.stopped_at.is_some() {
            return;
        }
        self.generation_started = true;
        self.last_active_timestamp = self.last_active_timestamp.max(at);
        if self.active_pause_reasons.is_empty() && self.active_segment_start.is_none() {
            self.active_segment_start = Some(at);
        }
    }

    /// Enters a blocking pause reason (idempotent/deduplicated by `PauseReason`).
    pub fn enter_pause(&mut self, reason: PauseReason, at: LogicalTime) {
        if self.stopped_at.is_some() {
            return;
        }
        let was_empty = self.active_pause_reasons.is_empty();
        self.active_pause_reasons.insert(reason);
        if was_empty && let Some(start) = self.active_segment_start.take() {
            self.accumulated_active_ms = self
                .accumulated_active_ms
                .saturating_add(at.saturating_sub(start));
        }
        self.last_active_timestamp = self.last_active_timestamp.max(at);
    }

    /// Exits a blocking pause reason; resumes active timing only when all pause reasons clear.
    pub fn exit_pause(&mut self, reason: PauseReason, at: LogicalTime) {
        if self.stopped_at.is_some() {
            return;
        }
        self.active_pause_reasons.remove(&reason);
        self.last_active_timestamp = self.last_active_timestamp.max(at);
        if self.generation_started
            && self.active_pause_reasons.is_empty()
            && self.active_segment_start.is_none()
        {
            self.active_segment_start = Some(at);
        }
    }

    /// Records the start of a non-blocking parallel tool overlapping with generation (`T12`).
    /// Does NOT close or subtract from the active generation interval.
    pub fn parallel_tool_started(&mut self, at: LogicalTime) {
        if self.stopped_at.is_some() {
            return;
        }
        self.active_parallel_tools = self.active_parallel_tools.saturating_add(1);
        self.parallel_tools_observed = self.parallel_tools_observed.saturating_add(1);
        self.last_active_timestamp = self.last_active_timestamp.max(at);
    }

    /// Records the end of a non-blocking parallel tool overlapping with generation (`T12`).
    /// Does NOT subtract tool wall duration from `active_generation_ms`.
    pub fn parallel_tool_ended(&mut self, at: LogicalTime) {
        if self.stopped_at.is_some() {
            return;
        }
        self.active_parallel_tools = self.active_parallel_tools.saturating_sub(1);
        self.last_active_timestamp = self.last_active_timestamp.max(at);
    }

    #[must_use]
    pub const fn parallel_tools_observed(&self) -> u32 {
        self.parallel_tools_observed
    }

    #[must_use]
    pub const fn active_parallel_tools(&self) -> u32 {
        self.active_parallel_tools
    }

    /// Records a cumulative visible output token count at monotonic time `at` (`T03`, `T09`, `T12`).
    pub fn record_visible_output(&mut self, cumulative_tokens: u64, at: LogicalTime) {
        if self.stopped_at.is_some() || cumulative_tokens == 0 {
            return;
        }
        if !self.generation_started {
            self.generation_started(at);
        }
        let current_active = self.active_generation_ms_at(at);
        if self.first_visible_at.is_none() {
            self.first_visible_at = Some(at);
            self.first_visible_tokens = Some(cumulative_tokens);
            self.first_visible_active_ms = Some(current_active);
        }
        self.visible_output_tokens = self.visible_output_tokens.max(cumulative_tokens);
        self.total_output_tokens = self.total_output_tokens.max(cumulative_tokens);
        self.last_active_timestamp = self.last_active_timestamp.max(at);
    }

    /// Seals the meter at monotonic time `at`.
    pub fn stop(&mut self, at: LogicalTime) {
        if self.stopped_at.is_some() {
            return;
        }
        if let Some(start) = self.active_segment_start.take() {
            self.accumulated_active_ms = self
                .accumulated_active_ms
                .saturating_add(at.saturating_sub(start));
        }
        self.stopped_at = Some(at);
        self.last_active_timestamp = self.last_active_timestamp.max(at);
    }

    #[must_use]
    pub fn ttft_ms(&self) -> Option<u64> {
        self.first_visible_at
            .map(|t| t.saturating_sub(self.dispatch_at))
    }

    #[must_use]
    pub fn active_generation_ms_at(&self, now: LogicalTime) -> u64 {
        let effective_now = self.stopped_at.unwrap_or(now);
        let running_delta = self
            .active_segment_start
            .map_or(0, |start| effective_now.saturating_sub(start));
        self.accumulated_active_ms.saturating_add(running_delta)
    }

    #[must_use]
    pub fn wall_ms_at(&self, now: LogicalTime) -> u64 {
        self.stopped_at
            .unwrap_or(now)
            .saturating_sub(self.dispatch_at)
    }

    /// Primary throughput `output_tokens / (active_generation_ms / 1000.0)`.
    ///
    /// Returns `None` when `active_generation_ms == 0` or no visible output tokens exist (`T04`, `P05`).
    #[must_use]
    pub fn live_tok_per_sec(&self, now: LogicalTime) -> Option<f64> {
        if self.visible_output_tokens == 0 {
            return None;
        }
        let active_ms = self.active_generation_ms_at(now);
        if active_ms == 0 {
            return None;
        }
        Some(self.visible_output_tokens as f64 / (active_ms as f64 / 1_000.0))
    }

    /// Windowed visible throughput measured from first visible output sample to `now`
    /// over active (non-paused) generation time (`T03`).
    #[must_use]
    pub fn visible_tok_per_sec(&self, now: LogicalTime) -> Option<f64> {
        let first_tokens = self.first_visible_tokens?;
        let first_active = self.first_visible_active_ms?;
        let current_active = self.active_generation_ms_at(now);
        let delta_tokens = self.visible_output_tokens.saturating_sub(first_tokens);
        let delta_active_ms = current_active.saturating_sub(first_active);
        if delta_tokens == 0 || delta_active_ms == 0 {
            return self.live_tok_per_sec(now);
        }
        Some(delta_tokens as f64 / (delta_active_ms as f64 / 1_000.0))
    }
}

/// Local timed-counter throughput estimator (`T14`): computes `Δtokens * 1000 / Δduration_ms`
/// and rebuilds baseline whenever either counter regresses (returning `None`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimedOutputRateEstimator {
    baseline: Option<(u64, u64)>,
}

impl TimedOutputRateEstimator {
    #[must_use]
    pub const fn new() -> Self {
        Self { baseline: None }
    }

    pub fn observe(&mut self, timed_output_tokens: u64, timed_duration_ms: u64) -> Option<f64> {
        let Some((prev_tok, prev_ms)) = self.baseline else {
            self.baseline = Some((timed_output_tokens, timed_duration_ms));
            return None;
        };

        if timed_output_tokens < prev_tok || timed_duration_ms <= prev_ms {
            self.baseline = Some((timed_output_tokens, timed_duration_ms));
            return None;
        }

        let delta_tok = timed_output_tokens - prev_tok;
        let delta_ms = timed_duration_ms - prev_ms;
        self.baseline = Some((timed_output_tokens, timed_duration_ms));
        Some((delta_tok as f64 * 1_000.0) / delta_ms as f64)
    }
}

/// Freshness state of a [`RateLimitWindow`] (`T05`, `T07`, `T13`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaFreshness {
    Fresh,
    Stale,
    Unknown,
}

/// Enforcement level of a rate-limit window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitEnforcement {
    HardStop,
    SoftWarn,
}

/// Billing & quota identity scope (`T05`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BillingScope {
    pub host_id: ExecutionHostId,
    pub provider: String,
    pub account_key: String,
    pub pool_id: PoolId,
}

/// Individual rate-limit or subscription quota window (`T05`, `T06`, `T07`, `T13`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateLimitWindow {
    pub window_id: String,
    pub duration_secs: Option<u64>,
    pub used_bps: Option<BasisPoints>,
    pub remaining_units: Option<u64>,
    pub reset_at: Option<LogicalTime>,
    pub observed_at: LogicalTime,
    pub valid_until: LogicalTime,
    pub enforcement: RateLimitEnforcement,
}

impl RateLimitWindow {
    /// Computes effective freshness at `now`.
    ///
    /// Rationale (`T07`): once `reset_at` has passed (`now > reset_at`), the window MUST
    /// transition to `QuotaFreshness::Unknown` (NEVER self-refilling to 100% or auto-resuming).
    #[must_use]
    pub fn effective_freshness(&self, now: LogicalTime) -> QuotaFreshness {
        if let Some(reset) = self.reset_at
            && now > reset
        {
            return QuotaFreshness::Unknown;
        }
        if now > self.valid_until {
            return QuotaFreshness::Stale;
        }
        QuotaFreshness::Fresh
    }

    #[must_use]
    pub fn remaining_bps(&self) -> Option<BasisPoints> {
        self.used_bps.map(BasisPoints::remaining_from_full)
    }

    #[must_use]
    pub fn is_hard_exhausted(&self, now: LogicalTime) -> bool {
        if self.effective_freshness(now) != QuotaFreshness::Fresh {
            return false;
        }
        if self.enforcement != RateLimitEnforcement::HardStop {
            return false;
        }
        let units_zero = self.remaining_units == Some(0);
        let pct_full = self.used_bps == Some(BasisPoints::FULL);
        units_zero || pct_full
    }
}

/// Point-in-time quota snapshot for a [`BillingScope`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaSnapshot {
    pub scope: BillingScope,
    pub revision: Revision,
    pub measurement_source: MeasurementSource,
    pub authoritative: bool,
    pub windows: Vec<RateLimitWindow>,
    pub observed_at: LogicalTime,
}

/// Aggregated quota evaluation for routing and UI telemetry (`T05`, `T06`, `T07`, `T13`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaEvaluation {
    pub hard_skip: bool,
    pub low_quota_warning: bool,
    pub interrupt_active_run: bool,
    pub auto_resume: bool,
    pub remaining_percents: Vec<Option<u8>>,
    pub window_freshness: Vec<QuotaFreshness>,
}

/// Stateful quota tracker separating authoritative from estimated snapshots and enforcing
/// low-quota hysteresis (`<= 1000 bps` low, `> 1500 bps` clear) (`T05`, `T06`, `T07`, `T13`).
#[derive(Clone, Debug, Default)]
pub struct QuotaTracker {
    authoritative: BTreeMap<BillingScope, QuotaSnapshot>,
    estimated: BTreeMap<BillingScope, QuotaSnapshot>,
    low_warning_state: BTreeMap<BillingScope, bool>,
}

impl QuotaTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingests a [`QuotaSnapshot`].
    ///
    /// P1-5: A snapshot is stored in authoritative state ONLY when BOTH `snapshot.authoritative == true`
    /// AND `snapshot.measurement_source == MeasurementSource::Exact`. Non-exact or non-authoritative
    /// snapshots are isolated in `estimated` and NEVER overwrite authoritative data or trigger `hard_skip`.
    pub fn ingest_snapshot(&mut self, snapshot: QuotaSnapshot) -> bool {
        let truly_authoritative =
            snapshot.authoritative && snapshot.measurement_source == MeasurementSource::Exact;
        let store = if truly_authoritative {
            &mut self.authoritative
        } else {
            &mut self.estimated
        };
        if let Some(existing) = store.get(&snapshot.scope)
            && snapshot.revision < existing.revision
        {
            return false;
        }
        store.insert(snapshot.scope.clone(), snapshot);
        true
    }

    #[must_use]
    pub fn authoritative_snapshot(&self, scope: &BillingScope) -> Option<&QuotaSnapshot> {
        self.authoritative.get(scope)
    }

    /// Evaluates routing skip, low-quota hysteresis, and post-reset status for `scope` at `now`.
    ///
    /// P1-5: When a window transitions to `QuotaFreshness::Unknown` (past `reset_at`), reports
    /// `None` in `remaining_percents` instead of leaking stale pre-reset percentages.
    pub fn evaluate(&mut self, scope: &BillingScope, now: LogicalTime) -> QuotaEvaluation {
        let Some(auth) = self.authoritative.get(scope) else {
            return QuotaEvaluation {
                hard_skip: false,
                low_quota_warning: false,
                interrupt_active_run: false,
                auto_resume: false,
                remaining_percents: Vec::new(),
                window_freshness: Vec::new(),
            };
        };

        let mut hard_skip = false;
        let mut min_remaining_bps: Option<u16> = None;
        let mut remaining_percents = Vec::with_capacity(auth.windows.len());
        let mut window_freshness = Vec::with_capacity(auth.windows.len());

        for w in &auth.windows {
            let freshness = w.effective_freshness(now);
            window_freshness.push(freshness);

            if freshness == QuotaFreshness::Unknown {
                // P1-5: Post-reset Unknown window MUST NOT leak stale pre-reset percentage.
                remaining_percents.push(None);
                continue;
            }

            let rem_bps = w.remaining_bps();
            remaining_percents.push(rem_bps.map(BasisPoints::whole_percent_floor));

            if freshness == QuotaFreshness::Fresh {
                if w.is_hard_exhausted(now) {
                    hard_skip = true;
                }
                if let Some(bps) = rem_bps {
                    min_remaining_bps = Some(match min_remaining_bps {
                        Some(cur) => cur.min(bps.as_u16()),
                        None => bps.as_u16(),
                    });
                }
            }
        }

        // Hysteresis: enter low when <= 1000 bps (10%), clear only when > 1500 bps (15%) (T06).
        let prev_low = self.low_warning_state.get(scope).copied().unwrap_or(false);
        let next_low = match min_remaining_bps {
            Some(rem) if rem <= LOW_QUOTA_ENTER_BPS => true,
            Some(rem) if rem > LOW_QUOTA_CLEAR_BPS => false,
            Some(_) => prev_low,
            None => false,
        };
        self.low_warning_state.insert(scope.clone(), next_low);

        QuotaEvaluation {
            hard_skip,
            low_quota_warning: next_low,
            interrupt_active_run: false,
            auto_resume: false,
            remaining_percents,
            window_freshness,
        }
    }
}

/// Errors returned by [`PoolBudget::reserve`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaBudgetError {
    InsufficientUnits { requested: u64, available: u64 },
    UnknownReservation(u64),
}

impl fmt::Display for QuotaBudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsufficientUnits {
                requested,
                available,
            } => write!(
                f,
                "insufficient pool units: requested {requested}, available {available}"
            ),
            Self::UnknownReservation(id) => write!(f, "unknown reservation id {id}"),
        }
    }
}

impl std::error::Error for QuotaBudgetError {}

/// Atomic quantifiable pool reservation tracker preventing concurrent multi-Bot oversubscription (`T08`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolBudget {
    pub scope: BillingScope,
    total_units: u64,
    consumed_units: u64,
    reservations: BTreeMap<u64, (BotId, u64)>,
    next_reservation_id: u64,
    admitted_count: usize,
}

impl PoolBudget {
    #[must_use]
    pub const fn new(scope: BillingScope, total_units: u64) -> Self {
        Self {
            scope,
            total_units,
            consumed_units: 0,
            reservations: BTreeMap::new(),
            next_reservation_id: 1,
            admitted_count: 0,
        }
    }

    #[must_use]
    pub fn reserved_units(&self) -> u64 {
        self.reservations
            .values()
            .map(|(_, u)| *u)
            .fold(0u64, u64::saturating_add)
    }

    #[must_use]
    pub fn available_units(&self) -> u64 {
        self.total_units
            .saturating_sub(self.consumed_units.saturating_add(self.reserved_units()))
    }

    #[must_use]
    pub const fn admitted_count(&self) -> usize {
        self.admitted_count
    }

    /// Atomically reserves `units` for `bot_id`; rejects if insufficient units remain (`T08`).
    pub fn reserve(&mut self, bot_id: BotId, units: u64) -> Result<u64, QuotaBudgetError> {
        let available = self.available_units();
        if units > available {
            return Err(QuotaBudgetError::InsufficientUnits {
                requested: units,
                available,
            });
        }
        let id = self.next_reservation_id;
        self.next_reservation_id = self.next_reservation_id.saturating_add(1);
        self.reservations.insert(id, (bot_id, units));
        self.admitted_count += 1;
        Ok(id)
    }

    /// Settles a reservation upon completion, releasing reserved units and recording actual consumption.
    pub fn settle(
        &mut self,
        reservation_id: u64,
        actual_units: u64,
    ) -> Result<(), QuotaBudgetError> {
        if self.reservations.remove(&reservation_id).is_none() {
            return Err(QuotaBudgetError::UnknownReservation(reservation_id));
        }
        self.consumed_units = self.consumed_units.saturating_add(actual_units);
        Ok(())
    }

    /// Releases a reservation without consuming units (e.g., cancelled before dispatch).
    pub fn release(&mut self, reservation_id: u64) -> Result<(), QuotaBudgetError> {
        if self.reservations.remove(&reservation_id).is_none() {
            return Err(QuotaBudgetError::UnknownReservation(reservation_id));
        }
        Ok(())
    }
}

/// Reason a quota probe is rejected without making any backend call (`T15`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeRejectReason {
    CapabilityMissing,
    SideEffectRisk,
    ScopeUnknown,
    ProbeBusy,
}

/// Evaluation outcome of [`evaluate_probe_request`] (`T15`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeGateDecision {
    pub allowed: bool,
    pub reject_reason: Option<ProbeRejectReason>,
    pub inference_failure: bool,
}

/// Guards quota probes so side-effectful probes (such as session resume) are disabled
/// and NEVER misclassified as inference failures (`T15`).
#[must_use]
pub const fn evaluate_probe_request(
    requires_session_resume: bool,
    declared_read_only: bool,
    capability_present: bool,
    scope_known: bool,
) -> ProbeGateDecision {
    if requires_session_resume || !declared_read_only {
        return ProbeGateDecision {
            allowed: false,
            reject_reason: Some(ProbeRejectReason::SideEffectRisk),
            inference_failure: false,
        };
    }
    if !capability_present {
        return ProbeGateDecision {
            allowed: false,
            reject_reason: Some(ProbeRejectReason::CapabilityMissing),
            inference_failure: false,
        };
    }
    if !scope_known {
        return ProbeGateDecision {
            allowed: false,
            reject_reason: Some(ProbeRejectReason::ScopeUnknown),
            inference_failure: false,
        };
    }
    ProbeGateDecision {
        allowed: true,
        reject_reason: None,
        inference_failure: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    #[test]
    fn token_counts_normalize_t02_and_cache_hit_ratio() {
        let counts = TokenCounts {
            input: Some(100),
            output: Some(17),
            cache_read: Some(40),
            cache_write: None,
            reasoning: Some(5),
            cache_read_included_in_input: true,
            reasoning_included_in_output: true,
        };
        let norm = counts.normalize();
        assert_eq!(norm.uncached_input, Some(60));
        assert_eq!(norm.total, Some(117));
        assert_eq!(counts.cache_hit_ratio(), Some(0.4));
    }

    #[test]
    fn speed_meter_excludes_blocking_pauses_and_tracks_parallel_tools() {
        let mut meter = SpeedMeter::new(LogicalTime::new(0));
        meter.generation_started(LogicalTime::new(250));
        meter.record_visible_output(1, LogicalTime::new(300));
        meter.record_visible_output(11, LogicalTime::new(800));
        meter.enter_pause(PauseReason::BlockingToolWait, LogicalTime::new(800));
        meter.exit_pause(PauseReason::BlockingToolWait, LogicalTime::new(1_800));
        meter.parallel_tool_started(LogicalTime::new(1_900));
        meter.parallel_tool_ended(LogicalTime::new(2_100));
        meter.record_visible_output(21, LogicalTime::new(2_300));

        assert_eq!(meter.ttft_ms(), Some(300));
        assert_eq!(
            meter.active_generation_ms_at(LogicalTime::new(2_300)),
            1_050
        );
        assert_eq!(meter.parallel_tools_observed(), 1);
        assert_eq!(meter.live_tok_per_sec(LogicalTime::new(2_300)), Some(20.0));
        assert_eq!(
            meter.visible_tok_per_sec(LogicalTime::new(2_300)),
            Some(20.0)
        );
    }

    #[test]
    fn usage_ledger_preserves_partial_final_fidelity_and_real_account_attribution() {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 77);
        let session = SessionId::generate(&mut id_gen);
        let turn = TurnId::generate(&mut id_gen);
        let attempt = AttemptId::generate(&mut id_gen);
        let req = RequestId::generate(&mut id_gen);
        let bot = BotId::generate(&mut id_gen);
        let backend = BackendId::generate(&mut id_gen);

        let mut ledger = UsageLedger::new();
        // Initial cumulative with known input 50 and output 10 for account "acct-1"
        let _ = ledger.ingest(UsageDelta {
            record_id: UsageRecordId::generate(&mut id_gen),
            session_id: session,
            turn_id: turn,
            attempt_id: attempt,
            attempt_epoch: ExecutionEpoch::new(1),
            request_id: req,
            sample_id: Some(SampleId::new("c1")),
            bot_id: bot,
            backend_id: backend,
            model_id: "m".to_owned(),
            accounting_domain: "dom".to_owned(),
            attributed_account: Some("acct-1".to_owned()),
            workspace_scope_id: None,
            host_id: ExecutionHostId::local_host(),
            origin: UsageEventOrigin::Live,
            measurement_source: MeasurementSource::Exact,
            basis: CounterBasis::Cumulative,
            scope: CounterScope::Request,
            billing_mode: BillingMode::UnknownPricing,
            counts: TokenCounts {
                input: Some(50),
                output: Some(10),
                ..TokenCounts::default()
            },
            incomplete: false,
            observed_at: TimestampMs::new(1),
        });

        // Partial Exact Final with output=15 and input=None MUST keep input=Some(50) (P1-3)
        let fin = ledger.ingest(UsageDelta {
            record_id: UsageRecordId::generate(&mut id_gen),
            session_id: session,
            turn_id: turn,
            attempt_id: attempt,
            attempt_epoch: ExecutionEpoch::new(1),
            request_id: req,
            sample_id: Some(SampleId::new("f1")),
            bot_id: bot,
            backend_id: backend,
            model_id: "m".to_owned(),
            accounting_domain: "dom".to_owned(),
            attributed_account: Some("acct-1".to_owned()),
            workspace_scope_id: None,
            host_id: ExecutionHostId::local_host(),
            origin: UsageEventOrigin::Live,
            measurement_source: MeasurementSource::Exact,
            basis: CounterBasis::Final,
            scope: CounterScope::Request,
            billing_mode: BillingMode::UnknownPricing,
            counts: TokenCounts {
                input: None,
                output: Some(15),
                ..TokenCounts::default()
            },
            incomplete: false,
            observed_at: TimestampMs::new(2),
        });
        assert_eq!(fin.billable_output_delta, 5);
        assert_eq!(ledger.total_input_tokens(), 50);
        assert_eq!(ledger.total_output_tokens(), 15);
        assert_eq!(ledger.attributed_tokens_for_account("acct-1"), 15);

        // Lower-fidelity Estimated Final MUST NOT overwrite finalized Exact record (P1-3)
        let downgraded = ledger.ingest(UsageDelta {
            record_id: UsageRecordId::generate(&mut id_gen),
            session_id: session,
            turn_id: turn,
            attempt_id: attempt,
            attempt_epoch: ExecutionEpoch::new(1),
            request_id: req,
            sample_id: Some(SampleId::new("est")),
            bot_id: bot,
            backend_id: backend,
            model_id: "m".to_owned(),
            accounting_domain: "dom".to_owned(),
            attributed_account: Some("acct-1".to_owned()),
            workspace_scope_id: None,
            host_id: ExecutionHostId::local_host(),
            origin: UsageEventOrigin::Reconcile,
            measurement_source: MeasurementSource::Estimated,
            basis: CounterBasis::Final,
            scope: CounterScope::Request,
            billing_mode: BillingMode::UnknownPricing,
            counts: TokenCounts {
                input: Some(999),
                output: Some(999),
                ..TokenCounts::default()
            },
            incomplete: false,
            observed_at: TimestampMs::new(3),
        });
        assert!(downgraded.deduplicated);
        assert_eq!(ledger.total_output_tokens(), 15);
        assert_eq!(ledger.attributed_tokens_for_account("acct-1"), 15);
    }

    #[test]
    fn quota_tracker_requires_exact_for_authoritative_and_hides_post_reset_pct() {
        let scope = BillingScope {
            host_id: ExecutionHostId::local_host(),
            provider: "openai".to_owned(),
            account_key: "acct".to_owned(),
            pool_id: PoolId::new("p1"),
        };
        let mut tracker = QuotaTracker::new();
        // authoritative=true but Estimated -> NOT treated as authoritative, hard_skip stays false (P1-5)
        tracker.ingest_snapshot(QuotaSnapshot {
            scope: scope.clone(),
            revision: Revision::new(1),
            measurement_source: MeasurementSource::Estimated,
            authoritative: true,
            windows: vec![RateLimitWindow {
                window_id: "5h".to_owned(),
                duration_secs: Some(18_000),
                used_bps: Some(BasisPoints::FULL),
                remaining_units: Some(0),
                reset_at: Some(LogicalTime::new(200)),
                observed_at: LogicalTime::new(100),
                valid_until: LogicalTime::new(150),
                enforcement: RateLimitEnforcement::HardStop,
            }],
            observed_at: LogicalTime::new(100),
        });
        assert!(tracker.authoritative_snapshot(&scope).is_none());
        assert!(!tracker.evaluate(&scope, LogicalTime::new(100)).hard_skip);

        // Exact + authoritative past reset_at -> Unknown with remaining_percents == [None] (P1-5)
        tracker.ingest_snapshot(QuotaSnapshot {
            scope: scope.clone(),
            revision: Revision::new(2),
            measurement_source: MeasurementSource::Exact,
            authoritative: true,
            windows: vec![RateLimitWindow {
                window_id: "5h".to_owned(),
                duration_secs: Some(18_000),
                used_bps: BasisPoints::from_percent(95),
                remaining_units: Some(0),
                reset_at: Some(LogicalTime::new(110)),
                observed_at: LogicalTime::new(100),
                valid_until: LogicalTime::new(150),
                enforcement: RateLimitEnforcement::HardStop,
            }],
            observed_at: LogicalTime::new(100),
        });
        let eval = tracker.evaluate(&scope, LogicalTime::new(111));
        assert_eq!(eval.window_freshness, vec![QuotaFreshness::Unknown]);
        assert_eq!(eval.remaining_percents, vec![None]);
    }
}
