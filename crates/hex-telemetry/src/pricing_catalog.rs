//! Official versioned model pricing catalog (`PricingCatalog::builtin_official`) and
//! strict canonical official domain matching (fail-closed `UnknownPricing`, never `$0.00`).

use hex_core::{TimestampMs, TokenCounts};

use crate::pricing::{
    CurrencyCode, ModelPriceEntry, PricedUsageOutcome, PricingCatalog, UnknownPricingReason,
};

/// Effective timestamp for the built-in official rate schedule (`2025-01-01T00:00:00Z`).
pub const OFFICIAL_CATALOG_EFFECTIVE_MS: u64 = 1_735_689_600_000;

/// Official first-party API providers eligible for built-in catalog pricing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OfficialProvider {
    OpenAi,
    Anthropic,
    Gemini,
    DeepSeek,
    Qwen,
}

impl OfficialProvider {
    #[must_use]
    pub const fn provider_id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::DeepSeek => "deepseek",
            Self::Qwen => "qwen",
        }
    }
}

/// Strictly matches an HTTPS endpoint against canonical official first-party API hosts.
///
/// Rejects `http://`, userinfo (`@`), non-443 ports, lookalike suffixes (`.evil.com`),
/// trailing dots, IP literals, loopback, and third-party proxy endpoints.
#[must_use]
pub fn match_official_provider(endpoint: &str) -> Option<OfficialProvider> {
    let trimmed = endpoint.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return None;
    }
    let after_scheme = trimmed.strip_prefix("https://")?;
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('[')
        || authority.contains(']')
    {
        return None;
    }
    let host = match authority.split_once(':') {
        Some((h, "443")) => h,
        Some(_) => return None,
        None => authority,
    };
    if host.is_empty() || host.ends_with('.') {
        return None;
    }
    match host.to_ascii_lowercase().as_str() {
        "api.openai.com" => Some(OfficialProvider::OpenAi),
        "api.anthropic.com" => Some(OfficialProvider::Anthropic),
        "generativelanguage.googleapis.com" => Some(OfficialProvider::Gemini),
        "api.deepseek.com" => Some(OfficialProvider::DeepSeek),
        "dashscope.aliyuncs.com" | "dashscope-intl.aliyuncs.com" => Some(OfficialProvider::Qwen),
        _ => None,
    }
}

// (provider, model_id, input, output, cache_read, cache_write) in micro-USD / 1M tokens.
use OfficialProvider as P;
type OfficialRateRow = (OfficialProvider, &'static str, u64, u64, u64, u64);

const OFFICIAL_RATES: &[OfficialRateRow] = &[
    // OpenAI (`api.openai.com`)
    (P::OpenAi, "gpt-4o", 2_500_000, 10_000_000, 1_250_000, 0),
    (P::OpenAi, "gpt-4o-mini", 150_000, 600_000, 75_000, 0),
    (P::OpenAi, "gpt-4.1", 2_000_000, 8_000_000, 500_000, 0),
    (P::OpenAi, "gpt-4.1-mini", 400_000, 1_600_000, 100_000, 0),
    (P::OpenAi, "gpt-4.1-nano", 100_000, 400_000, 25_000, 0),
    (P::OpenAi, "o3", 2_000_000, 8_000_000, 500_000, 0),
    (P::OpenAi, "o4-mini", 1_100_000, 4_400_000, 275_000, 0),
    (P::OpenAi, "gpt-5", 1_250_000, 10_000_000, 125_000, 0),
    (P::OpenAi, "gpt-5-mini", 250_000, 2_000_000, 25_000, 0),
    // Anthropic (`api.anthropic.com`)
    (
        P::Anthropic,
        "claude-opus-4-1-20250805",
        15_000_000,
        75_000_000,
        1_500_000,
        18_750_000,
    ),
    (
        P::Anthropic,
        "claude-opus-4-20250514",
        15_000_000,
        75_000_000,
        1_500_000,
        18_750_000,
    ),
    (
        P::Anthropic,
        "claude-sonnet-4-5-20250929",
        3_000_000,
        15_000_000,
        300_000,
        3_750_000,
    ),
    (
        P::Anthropic,
        "claude-sonnet-4-20250514",
        3_000_000,
        15_000_000,
        300_000,
        3_750_000,
    ),
    (
        P::Anthropic,
        "claude-3-7-sonnet-20250219",
        3_000_000,
        15_000_000,
        300_000,
        3_750_000,
    ),
    (
        P::Anthropic,
        "claude-3-5-sonnet-20241022",
        3_000_000,
        15_000_000,
        300_000,
        3_750_000,
    ),
    (
        P::Anthropic,
        "claude-haiku-4-5-20251001",
        1_000_000,
        5_000_000,
        100_000,
        1_250_000,
    ),
    (
        P::Anthropic,
        "claude-3-5-haiku-20241022",
        800_000,
        4_000_000,
        80_000,
        1_000_000,
    ),
    // Gemini (`generativelanguage.googleapis.com`)
    (
        P::Gemini,
        "gemini-2.5-pro",
        1_250_000,
        10_000_000,
        312_500,
        0,
    ),
    (P::Gemini, "gemini-2.5-flash", 300_000, 2_500_000, 75_000, 0),
    (P::Gemini, "gemini-2.0-flash", 100_000, 400_000, 25_000, 0),
    // DeepSeek (`api.deepseek.com`)
    (P::DeepSeek, "deepseek-chat", 270_000, 1_100_000, 70_000, 0),
    (
        P::DeepSeek,
        "deepseek-reasoner",
        550_000,
        2_190_000,
        140_000,
        0,
    ),
    // Qwen / DashScope (`dashscope.aliyuncs.com`, `dashscope-intl.aliyuncs.com`)
    (P::Qwen, "qwen-max", 1_600_000, 6_400_000, 400_000, 0),
    (P::Qwen, "qwen-plus", 400_000, 1_200_000, 100_000, 0),
    (P::Qwen, "qwen-turbo", 50_000, 200_000, 12_500, 0),
    (
        P::Qwen,
        "qwen3-coder-plus",
        1_000_000,
        5_000_000,
        250_000,
        0,
    ),
];

impl PricingCatalog {
    /// Builds the built-in official first-party pricing catalog in exact integer micro-USD / 1M tokens.
    #[must_use]
    pub fn builtin_official() -> Self {
        let mut catalog = Self::new();
        for &(provider, model_id, input, output, cache_read, cache_write) in OFFICIAL_RATES {
            catalog.insert(ModelPriceEntry {
                provider_id: provider.provider_id().to_owned(),
                model_id: model_id.to_owned(),
                currency: CurrencyCode::usd(),
                effective_from: TimestampMs::new(OFFICIAL_CATALOG_EFFECTIVE_MS),
                input_micro_usd_per_1m: input,
                output_micro_usd_per_1m: output,
                cache_read_micro_usd_per_1m: cache_read,
                cache_write_micro_usd_per_1m: cache_write,
            });
        }
        catalog
    }

    /// Looks up official model pricing ONLY when `endpoint_display` matches a canonical
    /// first-party HTTPS host and `model_id` is in the catalog at `observed_at`.
    #[must_use]
    pub fn lookup_official(
        &self,
        endpoint_display: &str,
        model_id: &str,
        observed_at: TimestampMs,
    ) -> Option<&ModelPriceEntry> {
        let provider = match_official_provider(endpoint_display)?;
        self.lookup(provider.provider_id(), model_id.trim(), observed_at)
    }

    /// Prices token counts strictly for verified official first-party endpoints.
    #[must_use]
    pub fn price_official_tokens(
        &self,
        endpoint_display: &str,
        model_id: &str,
        observed_at: TimestampMs,
        counts: TokenCounts,
    ) -> PricedUsageOutcome {
        let Some(provider) = match_official_provider(endpoint_display) else {
            return PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::UnpricedCustomModel,
            };
        };
        self.price_tokens(provider.provider_id(), model_id.trim(), observed_at, counts)
    }
}
