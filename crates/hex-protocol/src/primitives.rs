//! Core wire primitives, D15 safe integer bounds, nominal string IDs, and structured errors.

use core::fmt;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use specta::Type;

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Minimum wire protocol version accepted by the server.
pub const MIN_SUPPORTED_PROTOCOL_VERSION: u32 = 1;

/// Maximum unsigned integer exactly representable as an IEEE-754 double (`2^53 - 1`).
///
/// D15 contract: all bounded 64-bit counters, monotonic cursors (`since_seq`, `seq`,
/// `attempt_epoch`, `soul_rev`), millisecond timestamps, and token counts MUST be wrapped
/// in [`SafeU64`] and MUST NOT exceed this bound.
pub const MAX_SAFE_JS_INTEGER: u64 = (1_u64 << 53) - 1;

/// Maximum raw media payload bytes transferred in a single chunked media query response
/// (`ReadBrowserFrameChunk`, `ReadAttachmentPreview`, `ReadAvatar`: `32 KiB`).
///
/// Base64-encoded (`43,692` ASCII bytes) plus the JSON wire envelope stays strictly `<= 52 KiB`,
/// safely beneath the `65,536 B` UDS frame hard limit.
pub const MAX_MEDIA_CHUNK_BYTES: u64 = 32_768;
pub const MAX_ASSISTANT_FULL_TEXT_BYTES: u64 = 262_144;
pub const MAX_TIMELINE_TEXT_CHUNK_BYTES: u64 = 24_576;

/// Maximum raw avatar image payload size accepted by host staging and `UploadAvatar` (`2 MiB`).
pub const MAX_AVATAR_TOTAL_BYTES: u64 = 2 * 1024 * 1024;

/// Version handshake metadata returned by `QueryRequest::ProtocolInfo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct ProtocolVersionInfo {
    pub protocol_version: u32,
    pub min_supported_version: u32,
    pub max_safe_js_integer: SafeU64,
    /// Per-boot daemon instance epoch; changes whenever the daemon restarts so
    /// reconnecting clients invalidate stale stream cursors and rebuild snapshots.
    pub daemon_instance_epoch: SafeU64,
}

impl ProtocolVersionInfo {
    #[must_use]
    pub const fn current() -> Self {
        Self::for_instance(SafeU64::ZERO)
    }

    #[must_use]
    pub const fn for_instance(daemon_instance_epoch: SafeU64) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            min_supported_version: MIN_SUPPORTED_PROTOCOL_VERSION,
            max_safe_js_integer: SafeU64::MAX,
            daemon_instance_epoch,
        }
    }
}

/// Failure when constructing or deserializing a [`SafeU64`] above [`MAX_SAFE_JS_INTEGER`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SafeU64Error {
    pub value: u64,
}

impl fmt::Display for SafeU64Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "value {} exceeds MAX_SAFE_JS_INTEGER ({MAX_SAFE_JS_INTEGER})",
            self.value
        )
    }
}

impl std::error::Error for SafeU64Error {}

/// Bounded 64-bit unsigned integer guaranteed to fit losslessly in JS `number` (`<= 2^53 - 1`).
///
/// Exports to TypeScript as `number` via `specta_typescript::Number` (D15).
/// Both construction and serde serialization/deserialization fail closed if a value
/// exceeds [`MAX_SAFE_JS_INTEGER`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Type)]
#[specta(transparent)]
pub struct SafeU64(#[specta(type = specta_typescript::Number)] u64);

impl SafeU64 {
    pub const ZERO: Self = Self(0);
    pub const MAX: Self = Self(MAX_SAFE_JS_INTEGER);

    /// Constructs a validated [`SafeU64`], failing closed if `value > MAX_SAFE_JS_INTEGER`.
    pub const fn new(value: u64) -> Result<Self, SafeU64Error> {
        if value <= MAX_SAFE_JS_INTEGER {
            Ok(Self(value))
        } else {
            Err(SafeU64Error { value })
        }
    }

    /// Constructs a [`SafeU64`] from a `u32`, which is always within `MAX_SAFE_JS_INTEGER`.
    #[must_use]
    pub const fn from_u32(value: u32) -> Self {
        Self(value as u64)
    }

    /// Returns the underlying `u64` value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Checked addition that also enforces `<= MAX_SAFE_JS_INTEGER`.
    #[must_use]
    pub const fn checked_add(self, rhs: u64) -> Option<Self> {
        match self.0.checked_add(rhs) {
            Some(sum) if sum <= MAX_SAFE_JS_INTEGER => Some(Self(sum)),
            _ => None,
        }
    }
}

impl TryFrom<u64> for SafeU64 {
    type Error = SafeU64Error;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<u32> for SafeU64 {
    fn from(value: u32) -> Self {
        Self::from_u32(value)
    }
}

impl From<SafeU64> for u64 {
    fn from(value: SafeU64) -> Self {
        value.0
    }
}

impl fmt::Display for SafeU64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serialize for SafeU64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0 > MAX_SAFE_JS_INTEGER {
            return Err(serde::ser::Error::custom(SafeU64Error { value: self.0 }));
        }
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for SafeU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u64::deserialize(deserializer)?;
        Self::new(raw).map_err(de::Error::custom)
    }
}

macro_rules! define_string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
        #[serde(transparent)]
        #[specta(transparent)]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn new(raw: impl Into<String>) -> Self {
                Self(raw.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            #[must_use]
            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

define_string_id!(
    /// Device-independent UUIDv7 opaque string identifier.
    UuidV7
);
define_string_id!(
    /// Lowercase SHA-256 hex digest string.
    Sha256Hex
);
define_string_id!(
    /// Canonical session identifier (`UuidV7`).
    SessionId
);
define_string_id!(
    /// Turn identifier within a canonical session (`UuidV7`).
    TurnId
);
define_string_id!(
    /// Bot identifier (`UuidV7`).
    BotId
);
define_string_id!(
    /// Collaborative group identifier (`UuidV7`).
    GroupId
);
define_string_id!(
    /// Agent backend identifier (`UuidV7`).
    BackendId
);
define_string_id!(
    /// Ordered fallback chain identifier (`UuidV7`).
    FallbackChainId
);
define_string_id!(
    /// Memory entry identifier (`UuidV7`).
    MemoryId
);
define_string_id!(
    /// Usage record identifier (`UuidV7`).
    UsageRecordId
);
define_string_id!(
    /// AI compose assembly draft identifier (`UuidV7`).
    DraftId
);
define_string_id!(
    /// Computer-use background run identifier (`UuidV7`).
    CuaRunId
);
define_string_id!(
    /// Client-assigned correlation identifier for `Query` / `Command` frames.
    RequestId
);
define_string_id!(
    /// Client-assigned stream subscription identifier.
    SubscriptionId
);
define_string_id!(
    /// Deterministic workspace scope identifier derived from `sha256(kind || canonical_path)`.
    WorkspaceScopeId
);
define_string_id!(
    /// Opaque reference to a credential stored in OS Keychain; NEVER holds secret plaintext.
    CredentialHandleId
);
define_string_id!(
    /// Nominal identifier for a tracked Git checkout or managed worktree (`UuidV7`).
    WorktreeId
);
define_string_id!(
    /// Single-use identifier for a scanned Push/Setup hook approval plan (`UuidV7`).
    HookPlanId
);
define_string_id!(
    /// Opaque identifier for a centrally multiplexed MCP server slot.
    McpServerId
);
define_string_id!(
    /// Nominal identifier for a daemon-managed pure-Rust PTY session (`UuidV7`).
    PtySessionId
);
define_string_id!(
    /// Global idempotency command identifier for restart recovery checkpoints (`UuidV7`).
    CommandId
);
define_string_id!(
    /// Turn-scoped action identifier paired with [`CommandId`] in restart checkpoints (`UuidV7`).
    ActionId
);
define_string_id!(
    /// Host-generated identifier for a configured direct model service instance (`UuidV7`).
    ServiceId
);
define_string_id!(
    /// Ephemeral draft identifier returned by `PrepareService` before persistence (`UuidV7`).
    ServiceDraftId
);
define_string_id!(
    /// Single-use host-issued credential enrollment receipt identifier (`UuidV7`); NEVER holds secret plaintext.
    CredentialReceiptId
);
define_string_id!(
    /// Single-use identifier for a staged CLI/ACP backend update plan (`UuidV7`).
    BackendUpdatePlanId
);
define_string_id!(
    /// Single-use host-minted human approval receipt identifier (`UuidV7`); NEVER carries raw OS handles.
    ApprovalReceiptId
);
define_string_id!(
    /// Stable identifier for a registered workspace entry in `ListProjects` (`UuidV7`).
    ProjectId
);
define_string_id!(
    /// Stable identifier for a configured external service connector (`UuidV7`).
    ConnectorId
);
define_string_id!(
    /// Identifier for a read-only Look-Around suggestion (`UuidV7`).
    LookAroundSuggestionId
);
define_string_id!(
    /// Identifier for a unified Needs You inbox entry (`UuidV7`).
    NeedsYouEntryId
);
define_string_id!(
    /// Identifier for a structured `ProposedPlanCard` (`UuidV7`).
    ProposedPlanId
);
define_string_id!(
    /// Single-use opaque handle minted by the trusted host / daemon for staged media uploads.
    ///
    /// Security contract: bound server-side to `owner_app`, `daemon_epoch`, [`AttachmentPurpose`],
    /// `sha256`, `byte_len`, and TTL `<= 300s`. Cross-endpoint replay is strictly forbidden.
    AttachmentToken
);
define_string_id!(
    /// Identifier for an inline harness tool approval prompt (`UuidV7`).
    ToolApprovalId
);
define_string_id!(
    /// Identifier for a persistent collaborative group task (`UuidV7`).
    GroupTaskId
);
define_string_id!(
    /// Identifier for a comment attached to a collaborative group task (`UuidV7`).
    GroupTaskCommentId
);

/// Bound single-use purpose for a host-minted [`AttachmentToken`].
///
/// Security contract: minted exclusively by the trusted host / daemon with `owner_app`,
/// `daemon_epoch`, `purpose`, `sha256`, `byte_len`, and TTL `<= 300s`; tokens MUST NOT
/// be replayed across endpoints with a mismatched purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentPurpose {
    ComposerAttachment,
    AvatarUpload,
    VoiceAudio,
}

/// Logical execution host identity (Phase 2 seam; always `LocalHost` in Phase 1).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionHostId {
    LocalHost,
    RemoteHost { host_id: String },
}

impl ExecutionHostId {
    #[must_use]
    pub const fn local() -> Self {
        Self::LocalHost
    }

    #[must_use]
    pub const fn is_local(&self) -> bool {
        matches!(self, Self::LocalHost)
    }
}

/// Process group teardown confirmation status after `cancel` / `stop` (`Z0-ONBOARD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ProcessCleanupStatus {
    Confirmed,
    Partial,
    Unknown,
}

/// macOS OS-level permissions required for non-preemptive desktop automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OsPermissionKind {
    ScreenRecording,
    Accessibility,
}

/// Machine-readable protocol error codes covering transport, fallback, memory, and CUA invariants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ProtocolVersionMismatch,
    Unauthorized,
    InvalidFrame,
    Unsupported,
    Internal,
    NotFound,
    Conflict,
    ValidationFailed,
    SafeIntegerOverflow,
    QuotaExhausted,
    RateLimited,
    AuthExpired,
    BackendUnavailable,
    BackendBlocked,
    BackendAmbiguous,
    ContextOverflow,
    UnknownSideEffectInFlight,
    PolicyHardRefusal,
    PermissionDeniedByUser,
    UserCancelled,
    StaleAttemptEpoch,
    UnboundWorkspaceMemoryDenied,
    SecretRedactionBlocked,
    MaxBotHopsReached,
    CuaUnsupported,
    CuaPermissionMissing,
    CuaFocusLost,
    BrowserUnavailable,
}

/// Declarative, non-authoritative UI recovery hint attached to [`ProtocolError`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ErrorRecoveryAction {
    None,
    Retry,
    RetryAfterMs {
        delay_ms: SafeU64,
    },
    OpenEngineCenter {
        backend_id: Option<BackendId>,
    },
    SwitchBackend {
        session_id: SessionId,
    },
    InspectUnknownSideEffect {
        session_id: SessionId,
        turn_id: TurnId,
    },
    Reauthenticate {
        backend_id: BackendId,
    },
    RequestOsPermission {
        permission: OsPermissionKind,
    },
    OpenPermissionsSettings,
    BindWorkspace,
}

/// Structured protocol error payload carrying machine-readable code and recovery guidance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub recovery_action: ErrorRecoveryAction,
    pub details: Option<String>,
}

impl ProtocolError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            recovery_action: ErrorRecoveryAction::None,
            details: None,
        }
    }

    #[must_use]
    pub const fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    #[must_use]
    pub fn with_recovery_action(mut self, action: ErrorRecoveryAction) -> Self {
        self.recovery_action = action;
        self
    }

    #[must_use]
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }
}
