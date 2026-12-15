//! Wave 3 Group 1: Direct Model Services catalog, host-managed credential enrollment,
//! read-only probing/model discovery, and background utility routing contracts.
//!
//! Security boundary:
//! - Zero plaintext API keys, bearer strings, or raw secrets EVER cross the wire.
//! - Credentials are enrolled exclusively by the trusted desktop host via
//!   `BeginCredentialEnrollment`, which returns a single-use [`CredentialReceiptId`]
//!   bound to draft, endpoint, protocol, and revision.
//! - `ServiceView` surfaces only [`ServiceKeyState`] (`Missing`, `Stored { fingerprint_redacted }`,
//!   or `LocalNoKey`).

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::backend_telemetry::ModelDescriptor;
use crate::primitives::{CredentialReceiptId, ErrorCode, SafeU64, ServiceDraftId, ServiceId};

/// Wire HTTP protocol family supported by a direct model service instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelServiceProtocol {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
    GeminiNative,
}

/// Classification bucket for built-in provider preset templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ProviderPresetCategory {
    Cloud,
    Aggregator,
    Local,
    Specialized,
}

/// Static built-in direct model provider template (never contains credentials).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ProviderPresetView {
    pub id: String,
    pub name: String,
    pub protocol: ModelServiceProtocol,
    pub default_base_url: String,
    pub brand_key: String,
    pub category: ProviderPresetCategory,
    pub docs_url: Option<String>,
    pub example_models: Vec<String>,
}

/// Non-authoritative credential enrollment state for a configured model service.
///
/// Never exposes plaintext secret material; only a host-redacted fingerprint when stored.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceKeyState {
    Missing,
    Stored { fingerprint_redacted: String },
    LocalNoKey,
}

/// Last observed read-only or minimal-generation probe outcome for a model service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceTestState {
    Untested,
    Reachable {
        checked_at_ms: SafeU64,
        latency_ms: SafeU64,
        model_count: u32,
    },
    /// Confirmed via `ServiceTestMode::MinimalGeneration` (`W3-REMOTE-MINIMAL-VERIFY`).
    Verified {
        checked_at_ms: SafeU64,
        latency_ms: SafeU64,
        model_id: String,
        verified_until_ms: SafeU64,
    },
    Failed {
        checked_at_ms: SafeU64,
        code: ErrorCode,
        summary: String,
    },
}

/// Explicit `(service_id, model_id)` binding for a dedicated model slot (e.g. AI image generation).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct ModelRoute {
    pub service_id: ServiceId,
    pub model_id: String,
}

/// Non-authoritative read model for a configured direct model service instance.
///
/// Strictly forbids plaintext API keys or raw secret fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ServiceView {
    pub id: ServiceId,
    pub rev: SafeU64,
    pub preset_id: Option<String>,
    pub brand_key: Option<String>,
    pub name: String,
    pub protocol: ModelServiceProtocol,
    pub endpoint_display: String,
    pub enabled: bool,
    pub key_state: ServiceKeyState,
    pub test_state: ServiceTestState,
    pub model_count: u32,
    pub is_background_utility: bool,
    #[serde(default)]
    pub is_image_generation: bool,
}

/// Non-secret draft parameters submitted to `PrepareService` for endpoint normalization and preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ServiceDraftInput {
    pub preset_id: Option<String>,
    pub brand_key: Option<String>,
    pub name: String,
    pub protocol: ModelServiceProtocol,
    pub base_url: String,
    pub local_no_key: bool,
}

/// Ephemeral host-validated draft returned by `PrepareService`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PreparedServiceDraft {
    pub draft_id: ServiceDraftId,
    pub endpoint_preview: String,
    pub protocol: ModelServiceProtocol,
    pub requires_credential_enrollment: bool,
    pub expires_at_ms: SafeU64,
}

/// Host-issued single-use credential enrollment binding metadata returned by
/// `BeginCredentialEnrollment` (carries no secret plaintext).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CredentialEnrollmentChallenge {
    pub credential_receipt_id: CredentialReceiptId,
    pub draft_id: ServiceDraftId,
    pub keychain_service: String,
    pub endpoint_preview: String,
    pub protocol: ModelServiceProtocol,
    pub rev_binding: SafeU64,
    pub expires_at_ms: SafeU64,
}

/// Explicit probe mode for `TestService` (`Catalog` is read-only; `MinimalGeneration` is opt-in).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTestMode {
    Catalog,
    MinimalGeneration,
}

/// Structured outcome of a read-only or opt-in probe executed by `TestService`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ServiceProbeResult {
    pub service_or_draft_id: String,
    pub reachable: bool,
    pub auth_ok: bool,
    pub model_listed: Option<bool>,
    pub http_status: Option<u16>,
    pub elapsed_ms: SafeU64,
    pub reason: Option<String>,
    /// Verification freshness deadline populated when `ServiceTestMode::MinimalGeneration` succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_until_ms: Option<SafeU64>,
}

/// Paginated model catalog page returned by `FetchServiceModels`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ServiceModelPage {
    pub revision: SafeU64,
    pub models: Vec<ModelDescriptor>,
    pub next_cursor: Option<String>,
}

/// Kind of state transition emitted on [`ServiceChangedEvent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ServiceChangeKind {
    Created,
    Updated,
    EnabledChanged,
    Deleted,
    Tested,
    BackgroundUtilityChanged,
    ImageGenerationChanged,
}

/// Stream notification emitted whenever a configured model service mutates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ServiceChangedEvent {
    pub kind: ServiceChangeKind,
    pub service_id: ServiceId,
    pub rev: SafeU64,
    pub service: Option<ServiceView>,
    pub timestamp_ms: SafeU64,
}
