//! Wave 3 honest versioned pricing catalog and unknown-cost accounting (`PricingCatalog` & `CostAggregator`).
//!
//! Enforces exact integer micro-USD arithmetic (`u128`, zero float drift), versioned
//! `effective_from <= observed_at` rate selection, and the Hard Honest Cost Invariant:
//! unpriced calls NEVER add `0` to `known_micro_usd_by_currency` (so unknown pricing is
//! NEVER misrepresented as `$0.00` free).

use core::fmt;
use std::collections::BTreeMap;

use hex_core::{BillingMode, TimestampMs, TokenCounts, UsageRecord};

const TOKENS_PER_MILLION: u128 = 1_000_000;

/// Validated uppercase currency identifier (e.g. `"USD"`, `"EUR"`, `"CNY"`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CurrencyCode(String);

impl CurrencyCode {
    /// Validates and normalizes an ASCII alphabetic currency code (`1..=8` chars).
    #[must_use]
    pub fn new(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > 8
            || !trimmed.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }
        Some(Self(trimmed.to_ascii_uppercase()))
    }

    #[must_use]
    pub fn usd() -> Self {
        Self("USD".to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Versioned per-million-token price schedule in exact integer micro-USD (`1 USD = 1_000_000 micro-USD`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelPriceEntry {
    pub provider_id: String,
    pub model_id: String,
    pub currency: CurrencyCode,
    pub effective_from: TimestampMs,
    pub input_micro_usd_per_1m: u64,
    pub output_micro_usd_per_1m: u64,
    pub cache_read_micro_usd_per_1m: u64,
    pub cache_write_micro_usd_per_1m: u64,
}

/// Versioned pricing catalog selecting the latest entry with `effective_from <= observed_at`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PricingCatalog {
    entries: BTreeMap<(String, String), BTreeMap<TimestampMs, ModelPriceEntry>>,
}

impl PricingCatalog {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces a price entry for `(provider_id, model_id, effective_from)`.
    pub fn insert(&mut self, entry: ModelPriceEntry) {
        let key = (entry.provider_id.clone(), entry.model_id.clone());
        let effective_from = entry.effective_from;
        self.entries
            .entry(key)
            .or_default()
            .insert(effective_from, entry);
    }

    /// Looks up the latest versioned entry matching `(provider_id, model_id)` with
    /// `effective_from <= observed_at`.
    #[must_use]
    pub fn lookup(
        &self,
        provider_id: &str,
        model_id: &str,
        observed_at: TimestampMs,
    ) -> Option<&ModelPriceEntry> {
        let versions = self
            .entries
            .get(&(provider_id.to_owned(), model_id.to_owned()))?;
        versions
            .range(..=observed_at)
            .next_back()
            .map(|(_, entry)| entry)
    }

    /// Prices normalized token counts using exact integer `u128` micro-USD arithmetic.
    ///
    /// Uses deterministic floor division (`total_scaled / 1_000_000`) to truncate sub-micro-USD
    /// fractions cleanly without float drift.
    ///
    /// Returns [`PricedUsageOutcome::UnknownPricing`] whenever no catalog entry is effective
    /// at `observed_at` or either `uncached_input` or `output_total` is missing (`None`).
    #[must_use]
    pub fn price_tokens(
        &self,
        provider_id: &str,
        model_id: &str,
        observed_at: TimestampMs,
        counts: TokenCounts,
    ) -> PricedUsageOutcome {
        let Some(entry) = self.lookup(provider_id, model_id, observed_at) else {
            return PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::MissingCatalogEntry,
            };
        };
        let norm = counts.normalize();
        let (Some(uncached_input), Some(output_total)) = (norm.uncached_input, norm.output_total)
        else {
            return PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::MissingTokenCounts,
            };
        };

        let total_scaled = u128::from(uncached_input)
            .saturating_mul(u128::from(entry.input_micro_usd_per_1m))
            .saturating_add(
                u128::from(output_total).saturating_mul(u128::from(entry.output_micro_usd_per_1m)),
            )
            .saturating_add(
                u128::from(norm.cache_read.unwrap_or(0))
                    .saturating_mul(u128::from(entry.cache_read_micro_usd_per_1m)),
            )
            .saturating_add(
                u128::from(norm.cache_write.unwrap_or(0))
                    .saturating_mul(u128::from(entry.cache_write_micro_usd_per_1m)),
            );

        let micro_usd = u64::try_from(total_scaled / TOKENS_PER_MILLION).unwrap_or(u64::MAX);
        PricedUsageOutcome::Priced {
            currency: entry.currency.clone(),
            micro_usd,
        }
    }

    /// Prices a [`UsageRecord`], preserving subscription separation and explicit metered amounts.
    ///
    /// Fail-closed: if `BillingMode::ApiMetered` supplies a negative `micro_usd` (refund/adjustment)
    /// or an invalid currency code, returns [`PricedUsageOutcome::UnknownPricing`] instead of
    /// falling back to positive catalog pricing.
    #[must_use]
    pub fn price_record(&self, provider_id: &str, record: &UsageRecord) -> PricedUsageOutcome {
        match &record.billing_mode {
            BillingMode::SubscriptionIncluded {
                estimated_micro_usd,
            } => PricedUsageOutcome::SubscriptionIncluded {
                estimated_micro_usd: estimated_micro_usd.and_then(|v| u64::try_from(v).ok()),
            },
            BillingMode::ApiMetered {
                currency,
                micro_usd: Some(raw),
            } => {
                if let (Some(code), Ok(amount)) =
                    (CurrencyCode::new(currency), u64::try_from(*raw))
                {
                    PricedUsageOutcome::Priced {
                        currency: code,
                        micro_usd: amount,
                    }
                } else {
                    PricedUsageOutcome::UnknownPricing {
                        reason: UnknownPricingReason::InvalidMeteredAmount,
                    }
                }
            }
            BillingMode::ApiMetered { micro_usd: None, .. } | BillingMode::UnknownPricing => {
                self.price_tokens(provider_id, &record.model_id, record.observed_at, record.counts)
            }
        }
    }
}

/// Specific reason a usage call could not be priced honestly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnknownPricingReason {
    MissingCatalogEntry,
    MissingTokenCounts,
    UnpricedCustomModel,
    InvalidMeteredAmount,
}

/// Outcome of pricing one model invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PricedUsageOutcome {
    Priced {
        currency: CurrencyCode,
        micro_usd: u64,
    },
    SubscriptionIncluded {
        estimated_micro_usd: Option<u64>,
    },
    UnknownPricing {
        reason: UnknownPricingReason,
    },
}

/// Immutable honest cost summary separating known metered totals, subscription calls, and unknown calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HonestCostSummary {
    pub known_micro_usd_by_currency: BTreeMap<CurrencyCode, u64>,
    pub priced_count: u64,
    pub subscription_count: u64,
    pub unknown_pricing_count: u64,
}

impl HonestCostSummary {
    #[must_use]
    pub const fn has_unknown_pricing(&self) -> bool {
        self.unknown_pricing_count > 0
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.unknown_pricing_count == 0
    }

    #[must_use]
    pub fn known_micro_usd(&self, currency: &CurrencyCode) -> Option<u64> {
        self.known_micro_usd_by_currency.get(currency).copied()
    }

    #[must_use]
    pub const fn total_observed_calls(&self) -> u64 {
        self.priced_count
            .saturating_add(self.subscription_count)
            .saturating_add(self.unknown_pricing_count)
    }
}

/// Aggregator preserving partial known totals while NEVER reporting unknown pricing as `$0.00`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostAggregator {
    summary: HonestCostSummary,
}

impl CostAggregator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a [`PricedUsageOutcome`].
    ///
    /// Hard Honest Invariant:
    /// - `UnknownPricing` increments `unknown_pricing_count` ONLY and NEVER inserts `0` into
    ///   `known_micro_usd_by_currency`.
    /// - `SubscriptionIncluded` increments `subscription_count` ONLY and NEVER mixes into metered
    ///   `known_micro_usd_by_currency`.
    pub fn record(&mut self, outcome: PricedUsageOutcome) {
        match outcome {
            PricedUsageOutcome::Priced {
                currency,
                micro_usd,
            } => {
                self.summary.priced_count = self.summary.priced_count.saturating_add(1);
                let slot = self
                    .summary
                    .known_micro_usd_by_currency
                    .entry(currency)
                    .or_insert(0);
                *slot = slot.saturating_add(micro_usd);
            }
            PricedUsageOutcome::SubscriptionIncluded { .. } => {
                self.summary.subscription_count = self.summary.subscription_count.saturating_add(1);
            }
            PricedUsageOutcome::UnknownPricing { .. } => {
                self.summary.unknown_pricing_count =
                    self.summary.unknown_pricing_count.saturating_add(1);
            }
        }
    }

    #[must_use]
    pub fn summary(&self) -> HonestCostSummary {
        self.summary.clone()
    }

    #[must_use]
    pub fn known_micro_usd_by_currency(&self) -> &BTreeMap<CurrencyCode, u64> {
        &self.summary.known_micro_usd_by_currency
    }

    #[must_use]
    pub const fn priced_count(&self) -> u64 {
        self.summary.priced_count
    }

    #[must_use]
    pub const fn subscription_count(&self) -> u64 {
        self.summary.subscription_count
    }

    #[must_use]
    pub const fn unknown_pricing_count(&self) -> u64 {
        self.summary.unknown_pricing_count
    }

    #[must_use]
    pub const fn has_unknown_pricing(&self) -> bool {
        self.summary.has_unknown_pricing()
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.summary.is_complete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpriced_calls_never_fabricate_zero_currency_total() {
        let mut agg = CostAggregator::new();
        for _ in 0..5 {
            agg.record(PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::UnpricedCustomModel,
            });
        }
        assert!(agg.known_micro_usd_by_currency().is_empty());
        assert_eq!(agg.priced_count(), 0);
        assert_eq!(agg.unknown_pricing_count(), 5);
        assert!(agg.has_unknown_pricing());
        assert!(!agg.is_complete());
    }

    #[test]
    fn versioned_catalog_lookup_uses_latest_effective_entry() {
        let mut catalog = PricingCatalog::new();
        catalog.insert(ModelPriceEntry {
            provider_id: "anthropic".to_owned(),
            model_id: "claude-sonnet".to_owned(),
            currency: CurrencyCode::usd(),
            effective_from: TimestampMs::new(1_000),
            input_micro_usd_per_1m: 3_000_000,
            output_micro_usd_per_1m: 15_000_000,
            cache_read_micro_usd_per_1m: 300_000,
            cache_write_micro_usd_per_1m: 3_750_000,
        });
        catalog.insert(ModelPriceEntry {
            provider_id: "anthropic".to_owned(),
            model_id: "claude-sonnet".to_owned(),
            currency: CurrencyCode::usd(),
            effective_from: TimestampMs::new(2_000),
            input_micro_usd_per_1m: 2_000_000,
            output_micro_usd_per_1m: 10_000_000,
            cache_read_micro_usd_per_1m: 200_000,
            cache_write_micro_usd_per_1m: 2_500_000,
        });

        let counts = TokenCounts {
            input: Some(1_000_000),
            output: Some(1_000_000),
            ..Default::default()
        };
        assert_eq!(
            catalog.price_tokens("anthropic", "claude-sonnet", TimestampMs::new(999), counts),
            PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::MissingCatalogEntry
            }
        );
        assert_eq!(
            catalog.price_tokens("anthropic", "claude-sonnet", TimestampMs::new(1_500), counts),
            PricedUsageOutcome::Priced {
                currency: CurrencyCode::usd(),
                micro_usd: 18_000_000,
            }
        );
        assert_eq!(
            catalog.price_tokens("anthropic", "claude-sonnet", TimestampMs::new(2_000), counts),
            PricedUsageOutcome::Priced {
                currency: CurrencyCode::usd(),
                micro_usd: 12_000_000,
            }
        );
    }
}
