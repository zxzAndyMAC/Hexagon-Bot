#![forbid(unsafe_code)]
//! Host-fed measurement views. Historical imports and online limits
//! have separate stores, inputs, keys and capabilities.
pub mod burn_rate;
pub mod local;
pub mod pricing;
pub mod pricing_catalog;
pub mod quota;
pub mod quota_headers;
mod time_parse;
pub mod timing;
pub mod usage;
pub mod zstd_stream;
pub use burn_rate::{BurnForecast, BurnRateForecaster, BurnRateSample, DEFAULT_BURN_WINDOW_MS};
pub use pricing::{
    CostAggregator, CurrencyCode, HonestCostSummary, ModelPriceEntry, PricedUsageOutcome,
    PricingCatalog, UnknownPricingReason,
};
pub use pricing_catalog::{
    OFFICIAL_CATALOG_EFFECTIVE_MS, OfficialProvider, match_official_provider,
};
pub use quota::{
    FIVE_HOUR_SECS, LimitMetric, MultiWindowQuotaView, QuotaBook, QuotaSnapshot, QuotaTrustTier,
    QuotaWindowEntry, QuotaWindowKey, SEVEN_DAY_SECS, WINDOW_ID_FIVE_HOUR, WINDOW_ID_SEVEN_DAY,
};
pub use quota_headers::{
    DEFAULT_HEADER_TTL_MS, parse_rate_limit_headers, parse_rate_limit_headers_for_scope,
    parse_reset_ms,
};
pub use usage::UsageRecord;
pub use zstd_stream::{
    BoundedZstdDecoder, DEFAULT_ZSTD_WINDOW_LOG_MAX, MAX_UPGRADE_ARCHIVE_BYTES,
    ZstdOutputLimitExceeded, decompress_zstd_bounded,
};
