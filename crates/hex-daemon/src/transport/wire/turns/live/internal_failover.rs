//! Shared bounded failover classifier and executor for internal AI routes.
use crate::{Error, Result, transport::wire::turns::providers::Route};
use hex_agent::live::TurnCancel;
use hex_protocol::ErrorCode;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(in crate::transport::wire) const MAX_FAILOVER_CANDIDATES: usize = 4;

/// Returns `true` when an inference failure is an availability/transient route error
/// eligible for deterministic failover to the next auto-pool candidate.
/// Cancellation, redaction, validation, auth, and context errors strictly fail fast.
pub(in crate::transport::wire) fn is_failover_eligible(
    err: &Error,
    cancel: &TurnCancel,
    allow_invalid_output: bool,
) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    match err {
        Error::Rpc(
            ErrorCode::BackendUnavailable | ErrorCode::QuotaExhausted | ErrorCode::RateLimited,
        )
        | Error::Timeout
        | Error::Exhausted
        | Error::Denied => true,
        Error::Public(code, _) => matches!(
            code,
            ErrorCode::BackendUnavailable | ErrorCode::QuotaExhausted | ErrorCode::RateLimited
        ),
        Error::Protocol(p) => matches!(
            p.code,
            ErrorCode::BackendUnavailable | ErrorCode::QuotaExhausted | ErrorCode::RateLimited
        ),
        Error::Invalid => allow_invalid_output,
        _ => false,
    }
}

/// Runs an internal AI attempt across at most `MAX_FAILOVER_CANDIDATES` routes within
/// `total_budget`, returning the winning route together with its output.
pub(in crate::transport::wire) fn infer_with_failover<T, F>(
    candidates: &[Arc<Route>],
    cancel: &TurnCancel,
    total_budget: Duration,
    allow_invalid_output: bool,
    mut attempt: F,
) -> Result<(Arc<Route>, T)>
where
    F: FnMut(&Arc<Route>, Duration) -> Result<Option<T>>,
{
    if cancel.is_cancelled() {
        return Err(Error::Stopped);
    }
    let deadline = Instant::now() + total_budget;
    let slice = &candidates[..candidates.len().min(MAX_FAILOVER_CANDIDATES)];
    let mut last_err: Option<Error> = None;
    for route in slice {
        if route.native().is_some() {
            return Err(Error::Rpc(ErrorCode::BackendUnavailable));
        }
        if cancel.is_cancelled() {
            return Err(Error::Stopped);
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(last_err.unwrap_or(Error::Timeout));
        };
        if remaining.is_zero() {
            return Err(last_err.unwrap_or(Error::Timeout));
        }
        match attempt(route, remaining) {
            Ok(Some(value)) => return Ok((route.clone(), value)),
            Ok(None) => {
                if cancel.is_cancelled() {
                    return Err(Error::Stopped);
                }
                last_err = Some(Error::Rpc(ErrorCode::BackendUnavailable));
            }
            Err(err) => {
                if !is_failover_eligible(&err, cancel, allow_invalid_output) {
                    return Err(err);
                }
                last_err = Some(err);
            }
        }
    }
    Err(last_err.unwrap_or(Error::Rpc(ErrorCode::BackendUnavailable)))
}
