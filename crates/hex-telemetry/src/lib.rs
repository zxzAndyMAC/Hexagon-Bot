#![forbid(unsafe_code)]

//! Usage accounting and quota snapshot primitives.

use hex_core::{BotId, SessionId, TurnId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageRecord {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaSnapshot {
    pub provider_id: String,
    pub remaining_units: Option<u64>,
    pub authoritative: bool,
}
