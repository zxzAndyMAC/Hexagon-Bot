//! Wave 3.4B additive operational contracts (`PROTOCOL_VERSION = 1`).
//!
//! Covers dual-track native macOS voice STT (model catalog, download lifecycle,
//! volatile `VoiceAudio` transcription without passing raw audio through WebView JS)
//! and unified in-memory Active Runs projection (`ActiveRunPhase`, `ActiveRunEntry`).
//!
//! Security & privacy invariants:
//! - Non-authoritative DTOs only: zero plaintext credentials, raw audio blobs, or filesystem paths.
//! - D15 safe integer strategy: all 64-bit counters/timestamps/durations/sizes wrap [`SafeU64`].
//! - D41 hard rule: zero in-app network settings or redirect knobs.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{BotId, GroupId, GroupTaskId, SafeU64, SessionId, TurnId};

/// Maximum WAV payload bytes accepted on the private UDS `VoiceAudio` staging lane (`10 MiB`).
pub const MAX_VOICE_AUDIO_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum single voice capture duration in milliseconds (`5 minutes = 300_000 ms`).
pub const MAX_VOICE_DURATION_MS: u64 = 5 * 60 * 1_000;

/// Maximum custom hotwords permitted in [`VoiceSettings::custom_hotwords`] (`50`).
pub const MAX_VOICE_CUSTOM_HOTWORDS: usize = 50;

/// Maximum UTF-8 byte length permitted for a single custom hotword (`64 B`).
pub const MAX_VOICE_HOTWORD_BYTES: usize = 64;

/// Maximum UTF-8 byte length permitted for [`VoiceTranscriptionResult::raw_text`]
/// and [`VoiceTranscriptionResult::polished_text`] (`16 KiB` each).
pub const MAX_VOICE_TRANSCRIPT_BYTES: usize = 16 * 1024;

/// Maximum UTF-8 byte length permitted for [`VoiceSettings::language_hint`] (`16 B`).
pub const MAX_VOICE_LANGUAGE_HINT_BYTES: usize = 16;

/// Maximum active run entries returned in a single [`ActiveRunEntry`] snapshot (`64`).
pub const MAX_ACTIVE_RUNS: usize = 64;

/// Maximum serialized UTF-8 JSON byte budget for an active runs snapshot (`16 KiB`).
pub const MAX_ACTIVE_RUNS_FRAME_BYTES: usize = 16 * 1024;

/// Whitelisted language hints accepted for voice STT requests and [`VoiceSettings::language_hint`].
pub const VOICE_LANGUAGE_HINTS: &[&str] = &[
    "auto", "zh", "zh-CN", "zh-TW", "en", "ja", "es", "pt", "fr", "ko", "de",
];

/// Returns `true` iff `hint` belongs to the [`VOICE_LANGUAGE_HINTS`] whitelist.
#[must_use]
pub fn is_valid_voice_language_hint(hint: &str) -> bool {
    hint.len() <= MAX_VOICE_LANGUAGE_HINT_BYTES && VOICE_LANGUAGE_HINTS.contains(&hint)
}

/// Default language hint for [`VoiceSettings`].
fn default_voice_language_hint() -> String {
    "auto".to_owned()
}

/// Voice input execution track selector (strictly no silent Local -> Cloud fallback).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTrack {
    Local,
    Cloud,
}

/// Supported Speech-to-Text engine identifiers across local and cloud tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SttEngineId {
    SenseVoiceSmallLocal,
    WhisperLargeV3TurboLocal,
    AppleSpeechAnalyzer,
    GroqWhisperTurbo,
    BailianAsr,
    OpenAiTranscribe,
    DoubaoAsr,
}

impl SttEngineId {
    /// Returns the execution track that owns this engine.
    #[must_use]
    pub const fn track(self) -> VoiceTrack {
        match self {
            Self::SenseVoiceSmallLocal
            | Self::WhisperLargeV3TurboLocal
            | Self::AppleSpeechAnalyzer => VoiceTrack::Local,
            Self::GroqWhisperTurbo
            | Self::BailianAsr
            | Self::OpenAiTranscribe
            | Self::DoubaoAsr => VoiceTrack::Cloud,
        }
    }
}

/// Lifecycle phase of an on-demand local STT model download/verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SttModelDownloadPhase {
    NotInstalled,
    Downloading {
        downloaded_bytes: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_bytes: Option<SafeU64>,
    },
    Verifying,
    Ready {
        installed_bytes: SafeU64,
    },
    Failed {
        reason: String,
    },
}

/// Read-only status entry for an STT engine returned by `ListSttModels` and `SttModelProgress`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SttModelStatus {
    pub engine_id: SttEngineId,
    pub display_name: String,
    pub approx_bytes: SafeU64,
    pub phase: SttModelDownloadPhase,
    pub worker_warm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_unload_in_secs: Option<u32>,
    pub available_on_host: bool,
}

/// Persisted global voice input preferences embedded additively in [`crate::AppSettings`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VoiceSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_track: Option<VoiceTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_engine: Option<SttEngineId>,
    #[serde(default = "default_voice_language_hint")]
    pub language_hint: String,
    #[serde(default)]
    pub custom_hotwords: Vec<String>,
    #[serde(default)]
    pub ai_polish_enabled: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enabled_track: None,
            active_engine: None,
            language_hint: default_voice_language_hint(),
            custom_hotwords: Vec::new(),
            ai_polish_enabled: false,
        }
    }
}

/// Result returned by `CommandRequest::TranscribeVoice` (`raw_text` & `polished_text` each `<= 16 KiB`).
/// Reversible AI polish invariant: `raw_text` is always preserved so callers can toggle
/// `[Original / Polished]` or undo even after optional background-utility polish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VoiceTranscriptionResult {
    pub raw_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polished_text: Option<String>,
    #[serde(default)]
    pub used_polish: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    pub engine_id: SttEngineId,
    pub duration_ms: SafeU64,
    pub latency_ms: SafeU64,
}

/// Execution phase of an in-flight turn in the unified Active Runs projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ActiveRunPhase {
    Thinking,
    Streaming,
    ToolExecuting,
    WaitingApproval,
    Compacting,
}

/// Single in-memory active run snapshot entry (zero SQLite tables, zero idle timers).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ActiveRunEntry {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub bot_id: BotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<GroupId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_task_id: Option<GroupTaskId>,
    pub session_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tool_name: Option<String>,
    pub phase: ActiveRunPhase,
    pub started_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<SafeU64>,
}
