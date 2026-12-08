//! A-batch budgets. Sizes are bytes of the actual UTF-8 wire values. This
//! module performs checks only; it neither starts a process nor reads a Skill.
use super::{ContractError, Outcome};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const MATCHES: usize = 16;
pub const STDIN_BYTES: usize = 256 * 1024;
pub const OUTPUT_BYTES: usize = 64 * 1024;
pub const TEXT_BYTES: usize = 8 * 1024;
pub const CANDIDATES: usize = 12;
pub const EVENT_WAIT: Duration = Duration::from_secs(30);
pub const MAX_DEPTH: usize = 1;

pub(super) fn default_timeout() -> u8 {
    10
}

pub fn timeout(seconds: u8) -> Result<Duration, ContractError> {
    if !(1..=30).contains(&seconds) {
        return Err(ContractError::Budget);
    }
    Ok(Duration::from_secs(seconds.into()))
}

/// H3: cancellation or an expired parent/event leaves no launch interval.
pub fn remaining(
    seconds: u8,
    elapsed: Duration,
    parent_remaining: Duration,
    cancelled: bool,
) -> Result<Duration, ContractError> {
    let limit = timeout(seconds)?
        .min(EVENT_WAIT.saturating_sub(elapsed))
        .min(parent_remaining);
    if cancelled || limit.is_zero() {
        Err(ContractError::Budget)
    } else {
        Ok(limit)
    }
}

pub fn check_io(
    stdin: usize,
    stdout: usize,
    stderr: usize,
    depth: usize,
) -> Result<(), ContractError> {
    if stdin > STDIN_BYTES
        || stdout > OUTPUT_BYTES.saturating_sub(stderr)
        || stderr > OUTPUT_BYTES
        || depth > MAX_DEPTH
    {
        Err(ContractError::Budget)
    } else {
        Ok(())
    }
}

pub fn activation(required_tokens: usize, available_tokens: usize) -> Result<(), ContractError> {
    if required_tokens > available_tokens {
        Err(ContractError::Budget)
    } else {
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundedOutput {
    pub results: Vec<Outcome>,
    pub original_candidates: usize,
    pub truncation: Option<Truncation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Truncation {
    CandidateCount,
    TextBytes,
}

/// The same UTF-8 ledger bounds registration results and runtime suggestions.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct CandidateBudget {
    pub original: usize,
    pub retained: usize,
    pub truncation: Option<Truncation>,
    #[serde(skip)]
    bytes: usize,
}
impl CandidateBudget {
    pub fn admit(&mut self, text: &str) -> bool {
        self.original += 1;
        if self.retained == CANDIDATES {
            self.truncation.get_or_insert(Truncation::CandidateCount);
        }
        if text.len() > TEXT_BYTES - self.bytes {
            self.truncation.get_or_insert(Truncation::TextBytes);
        }
        if self.truncation.is_some() {
            return false;
        }
        self.retained += 1;
        self.bytes += text.len();
        true
    }
}
/// Keep whole candidates in matched order. Reserve space for non-truncatable
/// messages first. Even on overflow, never convert a partial action to success.
pub fn bound(results: Vec<Outcome>) -> Result<BoundedOutput, ContractError> {
    let mut bytes = 0usize;
    for result in &results {
        if let Outcome::SystemMessage { text } | Outcome::AdditionalContext { text } = result {
            bytes = bytes.saturating_add(text.len());
        }
    }
    if bytes > TEXT_BYTES {
        return Err(ContractError::Budget);
    }
    let mut budget = CandidateBudget {
        bytes,
        ..Default::default()
    };
    let results = results
        .into_iter()
        .filter(|result| match result {
            Outcome::Suggest { reason, .. } => budget.admit(reason),
            _ => true,
        })
        .collect();
    Ok(BoundedOutput {
        results,
        original_candidates: budget.original,
        truncation: budget.truncation,
    })
}
