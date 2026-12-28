//! ADE-CORE-P2 Wave P2-C wire DTOs: zero-plaintext secret provider views, cache-aware
//! multi-account profiles & hot-switch previews, lock-screen/sleep zeroize reasons, and
//! multi-window draft optimistic CAS conflict payloads.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{BotId, SafeU64, SessionId, Sha256Hex};

pub const MAX_ACCOUNT_PROFILES: usize = 64;
pub const MAX_SECRET_REF_URI_BYTES: usize = 256;
pub const MAX_ACCOUNT_LABEL_BYTES: usize = 128;
pub const MAX_WINDOW_ID_BYTES: usize = 128;
pub const SECRET_LEASE_TTL_MS: u64 = 300_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SecretProviderKind {
    #[default]
    Keychain,
    OnePasswordCli,
    EnvAllowlist,
}

/// Non-authoritative secret reference URI view (zero plaintext credential bytes).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct SecretRefView {
    #[serde(default)]
    pub provider: SecretProviderKind,
    pub uri: String,
    #[serde(default)]
    pub redacted_label: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountHealth {
    #[default]
    Healthy,
    SoftWarn {
        remaining_bps: u16,
    },
    CooldownUntil {
        until_ms: SafeU64,
    },
    Exhausted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AccountProfileView {
    pub account_id: String,
    pub provider: String,
    pub display_label: String,
    pub secret_ref: SecretRefView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_home_rel: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub health: AccountHealth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_ms: Option<SafeU64>,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AccountProfileInput {
    pub account_id: String,
    pub provider: String,
    pub display_label: String,
    pub secret_ref: SecretRefView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_home_rel: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AccountSwitchPreview {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub from_account_id: String,
    pub to_account_id: String,
    #[serde(default)]
    pub requires_user_confirm: bool,
    #[serde(default)]
    pub est_cache_rebuild_tokens: SafeU64,
    #[serde(default)]
    pub est_cost_microusd: SafeU64,
    #[serde(default)]
    pub has_shadow_draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_digest: Option<Sha256Hex>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SecretLeaseZeroizeReason {
    Sleep,
    ScreenLocked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SecretProviderStatusEntry {
    pub provider: SecretProviderKind,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub active_lease_count: u32,
    #[serde(default)]
    pub lease_epoch: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_zeroize_reason: Option<SecretLeaseZeroizeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_zeroized_at_ms: Option<SafeU64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DraftConflict {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_queued_messages: Vec<crate::PersistedQueuedMessage>,
    pub session_id: SessionId,
    #[serde(default)]
    pub server_revision: SafeU64,
    #[serde(default)]
    pub server_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_stashed_text: Option<String>,
    #[serde(default)]
    pub server_writer_window_id: String,
    #[serde(default)]
    pub server_updated_at_ms: SafeU64,
}
