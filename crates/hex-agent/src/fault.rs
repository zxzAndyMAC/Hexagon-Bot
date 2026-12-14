//! Only feed associated, structured control frames here. Never stderr or display text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    OpenAi,
    Anthropic,
    Gemini,
    Platform,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    QuotaExhausted,
    RateLimited,
    AuthExpired,
    TransientError,
    Denied,
    AuthRequired,
    InvalidCredential,
    Ambiguous,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    NextAuthorizedPool,
    BudgetBlocked,
    Cooldown(u64),
    NoAutoLogin,
    Stop,
    ProbeOnly,
    BoundedRetry,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    pub failure: Failure,
    pub gate: Gate,
}

pub fn classify(
    provider: Provider,
    status: u16,
    code: &str,
    detail: &str,
    retry_after_s: Option<u64>,
) -> Fault {
    use Failure::*;
    use Gate::*;
    let (failure, gate) = match (provider, status, code) {
        (_, _, "permission_denied") => (Denied, Stop),
        (Provider::Platform, _, "expired") | (_, _, "token_expired" | "access_token_expired") => {
            (AuthExpired, NoAutoLogin)
        }
        (_, 403, _) => (Denied, Stop),
        (_, _, "invalid_api_key") => (InvalidCredential, NoAutoLogin),
        (_, 401, _) | (_, _, "authentication_error" | "not_logged_in") => {
            (AuthRequired, NoAutoLogin)
        }
        (
            _,
            _,
            "project_spend_limit_exceeded"
            | "organization_spend_limit_exceeded"
            | "user_spend_limit_exceeded"
            | "key_spend_limit_exceeded"
            | "billing_hard_limit_reached",
        ) => (QuotaExhausted, BudgetBlocked),
        (
            Provider::OpenAi,
            0 | 200 | 429,
            "credit_balance_exhausted" | "organization_usage_limit_exceeded" | "insufficient_quota",
        ) if detail.is_empty() || detail == code => (QuotaExhausted, NextAuthorizedPool),
        (_, 0 | 200 | 429, "rate_limit_exceeded" | "rate_limit_error" | "RESOURCE_EXHAUSTED")
            if matches!(
                detail,
                "rpm" | "tpm" | "concurrency" | "requests" | "tokens"
            ) =>
        {
            (RateLimited, Cooldown(retry_after_s.unwrap_or_default()))
        }
        (_, 502..=504, _)
        | (Provider::Anthropic, 0 | 200 | 529, "overloaded_error")
        | (Provider::Platform, _, "timeout" | "connection_reset") => (TransientError, BoundedRetry),
        _ => (Ambiguous, ProbeOnly),
    };
    Fault { failure, gate }
}

pub(crate) fn structured(
    provider: Provider,
    status: u16,
    error: &serde_json::Value,
    retry: Option<u64>,
) -> Fault {
    let code = error["code"]
        .as_str()
        .or_else(|| error["type"].as_str())
        .unwrap_or_default();
    let detail = error["metric"]
        .as_str()
        .or_else(|| error["type"].as_str().filter(|s| *s != "error"))
        .unwrap_or_default();
    classify(provider, status, code, detail, retry)
}
