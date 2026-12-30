//! Request plane. Only a host-resolved stable identity can update a request.
//! Session counters have to be differenced by their owner before attribution.
use hex_core::{CounterBasis, CounterScope, MeasurementSource, UsageEventOrigin};
pub use hex_core::{UsageDelta, UsageIngestOutcome, UsageLedger, UsageRecord};

#[derive(Debug, PartialEq, Eq)]
pub enum UsageError {
    Scope,
    IdentityConflict,
    InconsistentCounts,
    UnsupportedCorrection,
}

#[derive(Default)]
pub struct UsageProjector {
    ledger: UsageLedger,
}
impl UsageProjector {
    pub fn ledger(&self) -> &UsageLedger {
        &self.ledger
    }
    pub fn record(&self, d: &UsageDelta) -> Option<&UsageRecord> {
        self.ledger
            .record_for(d.attempt_id, d.request_id, &d.accounting_domain)
            .filter(|r| {
                r.host_id == d.host_id
                    && r.attributed_account == d.attributed_account
                    && r.session_id == d.session_id
                    && r.bot_id == d.bot_id
                    && r.turn_id == d.turn_id
                    && r.attempt_epoch == d.attempt_epoch
                    && r.backend_id == d.backend_id
                    && r.model_id == d.model_id
                    && r.workspace_scope_id == d.workspace_scope_id
            })
    }
    /// Feed DomainEffect::RecordUsage, including late fenced samples.
    /// A correction may replace a weaker source only with an absolute final.
    pub fn ingest(&mut self, d: UsageDelta) -> Result<UsageIngestOutcome, UsageError> {
        if d.origin == UsageEventOrigin::Replay {
            return Ok(self.ledger.ingest(d));
        }
        if d.scope != CounterScope::Request
            || d.accounting_domain.is_empty()
            || d.attributed_account.as_ref().is_some_and(String::is_empty)
            || d.sample_id.as_ref().is_some_and(|s| s.as_str().is_empty())
        {
            return Err(UsageError::Scope);
        }
        let c = d.counts;
        if c.cache_read_included_in_input && c.cache_read.zip(c.input).is_some_and(|(r, i)| r > i)
            || c.reasoning_included_in_output
                && c.reasoning.zip(c.output).is_some_and(|(r, o)| r > o)
            || [c.input, c.output]
                .into_iter()
                .flatten()
                .any(|n| i64::try_from(n).is_err())
        {
            return Err(UsageError::InconsistentCounts);
        }
        if d.basis == CounterBasis::InvoiceAdjustment
            && d.measurement_source != MeasurementSource::Exact
        {
            return Err(UsageError::UnsupportedCorrection);
        }
        if d.sample_id.is_some()
            && self
                .ledger
                .record_for(d.attempt_id, d.request_id, &d.accounting_domain)
                .is_some()
        {
            let r = self.record(&d).ok_or(UsageError::IdentityConflict)?;
            if d.basis == CounterBasis::Delta
                && [(r.counts.input, c.input), (r.counts.output, c.output)]
                    .into_iter()
                    .any(|(prev, add)| {
                        prev.unwrap_or_default()
                            .checked_add(add.unwrap_or_default())
                            .is_none_or(|sum| i64::try_from(sum).is_err())
                    })
            {
                return Err(UsageError::InconsistentCounts);
            }
            if d.measurement_source > r.measurement_source
                || (d.measurement_source != r.measurement_source
                    && !matches!(
                        d.basis,
                        CounterBasis::Final | CounterBasis::InvoiceAdjustment
                    ))
                || (d.basis != CounterBasis::Delta && d.observed_at < r.observed_at)
            {
                return Err(UsageError::UnsupportedCorrection);
            }
            // Incremental detail has no stable dedupe basis. Only same-source,
            // monotone request snapshots can advance these counters before Final.
            if matches!(d.basis, CounterBasis::Delta | CounterBasis::Cumulative)
                && (c.cache_read.is_some() || c.cache_write.is_some() || c.reasoning.is_some())
                && (d.basis != CounterBasis::Cumulative
                    || d.measurement_source != MeasurementSource::Exact
                    || r.counts.cumulative_details(c).is_none())
            {
                return Err(UsageError::UnsupportedCorrection);
            }
        }
        Ok(self.ledger.ingest(d))
    }
}
/// First sample of a session-wide cumulative counter establishes a baseline.
#[derive(Default)]
pub struct SessionCounter(Option<(u64, u64)>);
impl SessionCounter {
    pub fn delta(&mut self, seq: u64, value: u64) -> Option<u64> {
        if self.0.is_some_and(|(prev, _)| seq <= prev) {
            return None;
        }
        let (_, last) = self.0.replace((seq, value))?;
        value.checked_sub(last)
    }
}
