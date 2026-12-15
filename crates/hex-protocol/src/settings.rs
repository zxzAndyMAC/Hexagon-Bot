//! Global daemon-persisted application settings contracts.
//!
//! Security boundary:
//! - `AppSettings::image_generation_route` is a read-only projection; mutating the dedicated AI
//!   image generation slot MUST go exclusively through `CommandRequest::SetImageGenerationRoute`.
//! - Security-sensitive mutations in `CommandRequest::UpdateAppSettings` (raising
//!   `default_autonomy_tier >= L2` or disabling `require_hook_sha256_verification` /
//!   `anti_poisoning_guard_enabled`) require a host-minted `host_approval_receipt_id`.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::harness_mcp::AutonomyTier;
use crate::model_services::ModelRoute;

/// Update check frequency policy stored in global [`AppSettings`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UpdateCheckCadence {
    Manual,
    #[default]
    Daily,
    Weekly,
}

/// Default auto-compaction threshold percentage for global [`AppSettings`] (contract `50..=90`).
pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PCT: u8 = 80;

/// Global daemon-persisted application settings snapshot.
///
/// Security boundary: `image_generation_route` is a read-only projection here and MUST be
/// mutated exclusively via `CommandRequest::SetImageGenerationRoute` (fail-closed; never falls
/// back to chat models).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppSettings {
    #[serde(default)]
    pub default_autonomy_tier: AutonomyTier,
    #[serde(default)]
    pub apfs_external_cache_enabled: bool,
    #[serde(default = "default_true")]
    pub require_hook_sha256_verification: bool,
    #[serde(default = "default_true")]
    pub anti_poisoning_guard_enabled: bool,
    #[serde(default)]
    pub update_check_cadence: UpdateCheckCadence,
    #[serde(default = "default_true")]
    pub low_battery_guard_enabled: bool,
    #[serde(default = "default_true")]
    pub completion_sound_enabled: bool,
    /// Default auto-compaction trigger threshold percentage (contract range: `50..=90`).
    #[serde(default = "default_auto_compact_threshold_pct")]
    pub default_auto_compact_threshold_pct: u8,
    /// Read-only projection of the dedicated AI image generation slot.
    /// Updated exclusively via `CommandRequest::SetImageGenerationRoute`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_generation_route: Option<ModelRoute>,
}

const fn default_true() -> bool {
    true
}

const fn default_auto_compact_threshold_pct() -> u8 {
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_autonomy_tier: AutonomyTier::L1,
            apfs_external_cache_enabled: false,
            require_hook_sha256_verification: true,
            anti_poisoning_guard_enabled: true,
            update_check_cadence: UpdateCheckCadence::Daily,
            low_battery_guard_enabled: true,
            completion_sound_enabled: true,
            default_auto_compact_threshold_pct: DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            image_generation_route: None,
        }
    }
}

/// Incremental patch submitted to `CommandRequest::UpdateAppSettings`.
///
/// Omits `image_generation_route`, which is updated solely via `SetImageGenerationRoute`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_autonomy_tier: Option<AutonomyTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apfs_external_cache_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_hook_sha256_verification: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anti_poisoning_guard_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_check_cadence: Option<UpdateCheckCadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_battery_guard_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_sound_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_auto_compact_threshold_pct: Option<u8>,
}
