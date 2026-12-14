//! Only correlated, structured control fields. No provider message reaches the FSM.
pub use hex_core::{
    FailureGate as Gate, FailureKind as Failure, FailureSignal as Fault,
    ProviderFamily as Provider, classify_failure,
};
use hex_core::{
    ProviderErrorCode as Code, RateLimitDimension as Dimension, SignalOrigin, SpendLimitScope,
};

pub(crate) fn signal(provider: Provider, code: Code) -> Fault {
    Fault {
        adapter_version: 1,
        origin: if provider == Provider::Platform {
            SignalOrigin::PlatformState
        } else {
            SignalOrigin::ControlChannel
        },
        provider,
        correlated_to_active_request: true,
        code,
        retry_after_ms: None,
        server_forbids_retry: false,
        has_conflicting_evidence: false,
        has_unknown_write_in_flight: false,
        display_locale_hint: None,
    }
}

pub fn control_signal(
    provider: Provider,
    status: u16,
    code: &str,
    detail: &str,
    retry_after_s: Option<u64>,
) -> Fault {
    use Code::*;
    let mapped = match (provider, status, code) {
        (_, _, "permission_denied") | (_, 403, _) => PermissionDenied403,
        (Provider::Platform, _, "expired") | (_, _, "token_expired" | "access_token_expired") => {
            AuthTokenExpired
        }
        (_, _, "invalid_api_key") => InvalidCredential,
        (_, 401, _) | (_, _, "authentication_error" | "not_logged_in") => AuthUnknown401,
        (_, _, "project_spend_limit_exceeded") => SpendLimitExceeded {
            scope: SpendLimitScope::Workspace,
        },
        (_, _, "organization_spend_limit_exceeded") => SpendLimitExceeded {
            scope: SpendLimitScope::Organization,
        },
        (_, _, "user_spend_limit_exceeded") => SpendLimitExceeded {
            scope: SpendLimitScope::User,
        },
        (_, _, "key_spend_limit_exceeded") => SpendLimitExceeded {
            scope: SpendLimitScope::ApiKey,
        },
        (_, _, "billing_hard_limit_reached") => SpendLimitExceeded {
            scope: SpendLimitScope::Account,
        },
        (
            Provider::OpenAi | Provider::Claude,
            0 | 200 | 402 | 429 | 529,
            "credit_balance_exhausted",
        ) => CreditBalanceExhausted,
        (
            Provider::OpenAi | Provider::Claude,
            0 | 200 | 402 | 429 | 529,
            "organization_usage_limit_exceeded",
        ) => OrganizationUsageLimitExceeded,
        (
            Provider::OpenAi | Provider::Claude,
            0 | 200 | 402 | 429 | 529,
            "insufficient_quota" | "quota_exhausted",
        ) => InsufficientQuota,
        (
            _,
            0 | 200 | 429 | 529,
            "rate_limit_exceeded" | "rate_limit_error" | "RESOURCE_EXHAUSTED",
        ) => RateLimit {
            dimension: match detail {
                "rpm" | "requests" => Some(Dimension::RequestsPerMinute),
                "tpm" | "tokens" => Some(Dimension::TokensPerMinute),
                "concurrency" => Some(Dimension::Concurrency),
                _ => None,
            },
        },
        (_, _, "context_length_exceeded") => ContextLengthExceeded,
        (_, 502, _) => BadGateway502,
        (_, 503, _) => ServiceUnavailable503,
        (_, 504, _) => GatewayTimeout504,
        (Provider::Claude | Provider::OpenAi, 0 | 200 | 529, "overloaded_error") => Overloaded529,
        (Provider::Platform, _, "timeout") => ConnectionTimeout,
        (Provider::Platform, _, "connection_reset") => StreamInterrupted,
        (_, 429, _) => Bare429,
        _ => Unmapped {
            http_status: (status != 0).then_some(status),
        },
    };
    let mut f = signal(provider, mapped);
    f.has_conflicting_evidence = matches!(
        f.code,
        CreditBalanceExhausted | OrganizationUsageLimitExceeded | InsufficientQuota
    ) && !detail.is_empty()
        && detail != code;
    f.retry_after_ms = retry_after_s.map(|n| n.saturating_mul(1000));
    f
}

pub(crate) fn structured(
    provider: Provider,
    status: u16,
    error: &serde_json::Value,
    retry: Option<u64>,
) -> Fault {
    let code = error["code"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| error["reason"].as_str())
        .or_else(|| error["type"].as_str())
        .unwrap_or_default();
    let detail = error["metric"]
        .as_str()
        .or_else(|| error["type"].as_str().filter(|s| *s != "error"))
        .unwrap_or_default();
    let mut fault = control_signal(provider, status, code, detail, retry);
    let body_ms = error["retry_after_ms"].as_u64().or_else(|| {
        error["retry_after"]
            .as_u64()
            .map(|s| s.saturating_mul(1000))
    });
    fault.retry_after_ms = fault.retry_after_ms.max(body_ms);
    fault
}
