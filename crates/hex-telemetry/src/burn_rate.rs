//! Wave 3 rolling-window burn-rate forecaster (`BurnRateForecaster`).
//!
//! Driven strictly by monotonic [`LogicalTime`] (immune to wall-clock rollback) and exact
//! integer arithmetic (`u128`, zero float drift). Forecasts are strictly advisory (`advisory_only`
//! is ALWAYS `true`) and NEVER trigger `HardStop`.

use std::collections::VecDeque;

use hex_core::LogicalTime;

use crate::quota::QuotaTrustTier;

/// Default trailing observation window for burn-rate slope estimation (15 minutes).
pub const DEFAULT_BURN_WINDOW_MS: u64 = 15 * 60 * 1_000;

const MAX_BPS: u16 = 10_000;

/// Single monotonic remaining-quota observation fed to [`BurnRateForecaster`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurnRateSample {
    pub at: LogicalTime,
    pub remaining_bps: u16,
    pub trust_tier: QuotaTrustTier,
}

impl BurnRateSample {
    /// Constructs a validated sample (`remaining_bps <= 10_000`).
    #[must_use]
    pub const fn new(
        at: LogicalTime,
        remaining_bps: u16,
        trust_tier: QuotaTrustTier,
    ) -> Option<Self> {
        if remaining_bps > MAX_BPS {
            return None;
        }
        Some(Self {
            at,
            remaining_bps,
            trust_tier,
        })
    }
}

/// Advisory exhaustion forecast derived from the active trailing burn window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurnForecast {
    pub eta_exhaustion_secs: Option<u64>,
    pub burn_bps_per_minute_x100: Option<u64>,
    pub sample_count: usize,
    pub window_span_ms: u64,
    pub trust_tier: QuotaTrustTier,
    /// Always `true`: forecasts are strictly advisory and NEVER trigger `HardStop`.
    pub advisory_only: bool,
}

/// Rolling-window quota burn-rate slope forecaster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BurnRateForecaster {
    window_ms: u64,
    samples: VecDeque<BurnRateSample>,
}

impl Default for BurnRateForecaster {
    fn default() -> Self {
        Self::new()
    }
}

impl BurnRateForecaster {
    /// Creates a forecaster using [`DEFAULT_BURN_WINDOW_MS`] (15 minutes).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            window_ms: DEFAULT_BURN_WINDOW_MS,
            samples: VecDeque::new(),
        }
    }

    /// Creates a forecaster with a custom trailing window in milliseconds (clamped to `>= 1`).
    #[must_use]
    pub const fn with_window_ms(window_ms: u64) -> Self {
        let bounded = if window_ms == 0 { 1 } else { window_ms };
        Self {
            window_ms: bounded,
            samples: VecDeque::new(),
        }
    }

    #[must_use]
    pub const fn window_ms(&self) -> u64 {
        self.window_ms
    }

    #[must_use]
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Records a monotonic sample.
    ///
    /// - Rejects invalid `remaining_bps > 10_000` (`false`).
    /// - Ignores out-of-order timestamps (`sample.at < last.at`, returns `false`).
    /// - Resets the baseline window whenever `remaining_bps` increases (window reset / refill)
    ///   so post-reset jumps never yield corrupt negative slopes.
    pub fn record(&mut self, sample: BurnRateSample) -> bool {
        if sample.remaining_bps > MAX_BPS {
            return false;
        }
        if let Some(last) = self.samples.back().copied() {
            if sample.at < last.at {
                return false;
            }
            if sample.remaining_bps > last.remaining_bps {
                self.samples.clear();
            } else if sample.at == last.at {
                self.samples.pop_back();
            }
        }
        self.samples.push_back(sample);
        while self
            .samples
            .front()
            .is_some_and(|front| sample.at.saturating_sub(front.at) > self.window_ms)
        {
            self.samples.pop_front();
        }
        true
    }

    /// Computes an honest advisory forecast over active samples within trailing `window_ms` of `now`.
    ///
    /// Returns `eta_exhaustion_secs: None` whenever fewer than 2 active samples exist, `dt_ms == 0`,
    /// consumption is idle (`consumed_bps == 0`), or the window just reset.
    #[must_use]
    pub fn forecast(&self, now: LogicalTime) -> BurnForecast {
        let mut oldest: Option<BurnRateSample> = None;
        let mut latest: Option<BurnRateSample> = None;
        let mut sample_count: usize = 0;
        let mut weakest_tier: Option<QuotaTrustTier> = None;

        for &sample in &self.samples {
            if sample.at > now || now.saturating_sub(sample.at) > self.window_ms {
                continue;
            }
            if oldest.is_none() {
                oldest = Some(sample);
            }
            latest = Some(sample);
            sample_count = sample_count.saturating_add(1);
            weakest_tier = Some(match weakest_tier {
                Some(cur) => cur.max(sample.trust_tier),
                None => sample.trust_tier,
            });
        }

        let trust_tier = weakest_tier.unwrap_or(QuotaTrustTier::Estimated);
        let (Some(first), Some(last)) = (oldest, latest) else {
            return BurnForecast {
                eta_exhaustion_secs: None,
                burn_bps_per_minute_x100: None,
                sample_count: 0,
                window_span_ms: 0,
                trust_tier,
                advisory_only: true,
            };
        };

        if sample_count < 2 {
            return BurnForecast {
                eta_exhaustion_secs: None,
                burn_bps_per_minute_x100: None,
                sample_count,
                window_span_ms: 0,
                trust_tier,
                advisory_only: true,
            };
        }

        let dt_ms = last.at.saturating_sub(first.at);
        let consumed_bps = first.remaining_bps.saturating_sub(last.remaining_bps);
        if dt_ms == 0 {
            return BurnForecast {
                eta_exhaustion_secs: None,
                burn_bps_per_minute_x100: None,
                sample_count,
                window_span_ms: 0,
                trust_tier,
                advisory_only: true,
            };
        }
        if consumed_bps == 0 {
            let eta_exhaustion_secs = if last.remaining_bps == 0 {
                Some(0)
            } else {
                None
            };
            return BurnForecast {
                eta_exhaustion_secs,
                burn_bps_per_minute_x100: None,
                sample_count,
                window_span_ms: dt_ms,
                trust_tier,
                advisory_only: true,
            };
        }

        let burn_num = u128::from(consumed_bps)
            .saturating_mul(60_000u128)
            .saturating_mul(100u128);
        let burn_bps_per_minute_x100 = u64::try_from(burn_num / u128::from(dt_ms)).unwrap_or(u64::MAX);

        let eta_secs = if last.remaining_bps == 0 {
            0
        } else {
            let numerator = u128::from(last.remaining_bps).saturating_mul(u128::from(dt_ms));
            let denominator = u128::from(consumed_bps).saturating_mul(1_000u128);
            u64::try_from(numerator.div_ceil(denominator)).unwrap_or(u64::MAX)
        };

        BurnForecast {
            eta_exhaustion_secs: Some(eta_secs),
            burn_bps_per_minute_x100: Some(burn_bps_per_minute_x100),
            sample_count,
            window_span_ms: dt_ms,
            trust_tier,
            advisory_only: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_exact_15_min_slope_and_handles_reset() {
        let mut f = BurnRateForecaster::new();
        assert!(f.record(BurnRateSample {
            at: LogicalTime::new(0),
            remaining_bps: 5_000,
            trust_tier: QuotaTrustTier::Authoritative,
        }));
        let single = f.forecast(LogicalTime::new(60_000));
        assert_eq!(single.eta_exhaustion_secs, None);
        assert!(single.advisory_only);

        // Burn 1500 bps over 15 minutes (900_000 ms) => 100 bps/min => 3500 bps left => 2100s ETA.
        assert!(f.record(BurnRateSample {
            at: LogicalTime::new(900_000),
            remaining_bps: 3_500,
            trust_tier: QuotaTrustTier::Authoritative,
        }));
        let out = f.forecast(LogicalTime::new(900_000));
        assert_eq!(out.eta_exhaustion_secs, Some(2_100));
        assert_eq!(out.burn_bps_per_minute_x100, Some(10_000));
        assert_eq!(out.trust_tier, QuotaTrustTier::Authoritative);
        assert!(out.advisory_only);

        // Window reset / refill clears baseline and honestly reports None.
        assert!(f.record(BurnRateSample {
            at: LogicalTime::new(960_000),
            remaining_bps: 10_000,
            trust_tier: QuotaTrustTier::Authoritative,
        }));
        let reset = f.forecast(LogicalTime::new(960_000));
        assert_eq!(reset.eta_exhaustion_secs, None);
        assert_eq!(reset.sample_count, 1);
        assert!(reset.advisory_only);
    }
}
