//! Wave 3.5 additive contracts (`PROTOCOL_VERSION = 1`): AI virtual employee hiring,
//! speech synthesis enums/probes, and private UDS `VoiceSynthChunk` downlink.
//!
//! Zero plaintext credentials; D15 `SafeU64` on all 64-bit integers; `VoiceSynthChunk`
//! travels strictly over private authenticated UDS (`<= 24 KiB` PCM / `<= 32 KiB` Base64).

use crate::bot_group::PersonaOverlay;
use crate::primitives::{
    BackendId, BotId, CredentialReceiptId, GroupId, ProtocolError, SafeU64, TurnId,
    WorkspaceScopeId,
};
use core::fmt;
use serde::{Deserialize, Serialize};
use specta::Type;

pub const MAX_VOICE_SYNTH_PCM_BYTES: usize = 24 * 1024;
pub const MAX_VOICE_SYNTH_BASE64_BYTES: usize = 32 * 1024;
pub const VOICE_SYNTH_SAMPLE_RATE_HZ: u32 = 24_000;
pub const VOICE_SYNTH_CHANNELS: u16 = 1;
pub const VOICE_SYNTH_BITS_PER_SAMPLE: u16 = 16;
pub const MAX_VOICE_TTS_EVENT_BYTES: usize = 256;
pub const BARGE_IN_SHIELD_MS: u64 = 120;
pub const SPEECH_OUT_IDLE_STOP_SECS: u64 = 30;
pub const MAX_SPEAKER_ID_BYTES: usize = 128;
pub const MAX_HIRING_ROLE_INTENT_BYTES: usize = 2_048;
pub const MAX_HIRING_INTERVIEW_TURN_BYTES: usize = 16 * 1024;
pub const MAX_HIRING_SWAP_NOTE_BYTES: usize = 512;
pub const MAX_HIRING_SWAPS: u8 = 8;
pub const MAX_HIRING_INTERVIEW_TURNS: u16 = 24;
pub const MAX_HIRING_PEER_REVIEWERS: usize = 3;
pub const MAX_HIRING_FOCUS_QUESTION_BYTES: usize = 512;
pub const HIRING_PRESTUDY_TIMEOUT_SECS: u32 = 15;
pub const HIRING_PEER_REVIEW_TIMEOUT_SECS: u32 = 20;

macro_rules! define_w35_ids {
    ($($name:ident),* $(,)?) => {$(
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
        #[serde(transparent)]
        #[specta(transparent)]
        pub struct $name(String);
        impl $name {
            #[must_use]
            pub fn new(raw: impl Into<String>) -> Self { Self(raw.into()) }
            #[must_use]
            pub fn as_str(&self) -> &str { &self.0 }
        }
        impl From<String> for $name { fn from(v: String) -> Self { Self(v) } }
        impl From<&str> for $name { fn from(v: &str) -> Self { Self(v.to_owned()) } }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
        }
    )*};
}
define_w35_ids!(HiringId, HiringCandidateId, SpeechChallengeId);

const fn default_max_swaps() -> u8 {
    MAX_HIRING_SWAPS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TtsEngineId {
    DoubaoTts3,
    OpenAiTts,
    ElevenLabs,
    AppleSpeechSynthesizer,
}
impl TtsEngineId {
    #[must_use]
    pub const fn is_local(self) -> bool {
        matches!(self, Self::AppleSpeechSynthesizer)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DoubaoTtsResourceId {
    #[default]
    SeedTts30,
    SeedTts20,
    SeedTts10,
    SeedIcl20,
}
impl DoubaoTtsResourceId {
    #[must_use]
    pub const fn wire_resource_id(self) -> &'static str {
        match self {
            Self::SeedTts30 => "seed-tts-3.0",
            Self::SeedTts20 => "seed-tts-2.0",
            Self::SeedTts10 => "seed-tts-1.0",
            Self::SeedIcl20 => "seed-icl-2.0",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SpeechDiagnosticCode {
    Ok,
    MissingCredential,
    AuthRejected,
    IamKeyMisuse,
    ResourceSpeakerMismatch,
    RateLimited,
    NetworkTimeout,
    UpstreamError,
    LocalFallbackActive,
    AudioDeviceUnavailable,
    UnsupportedPlatform,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SpeechCredentialProvider {
    DoubaoSpeech,
    GroqStt,
    BailianAsr,
    OpenAiSpeech,
    ElevenLabs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SpeechRouteTestKind {
    Stt,
    Tts,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SpeechCredentialChallenge {
    pub challenge_id: SpeechChallengeId,
    pub credential_receipt_id: CredentialReceiptId,
    pub provider: SpeechCredentialProvider,
    pub keychain_service: String,
    pub expires_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SpeechRouteProbeResult {
    pub kind: SpeechRouteTestKind,
    pub ok: bool,
    pub diagnostic_code: SpeechDiagnosticCode,
    pub latency_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Private UDS downlink TTS PCM chunk (`<= 24 KiB` PCM / `<= 32 KiB` Base64); NEVER sent to WebView JS.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct VoiceSynthChunk {
    pub session_id: String,
    pub utterance_seq: SafeU64,
    pub chunk_index: u32,
    pub is_final: bool,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub pcm_byte_len: u32,
    pub pcm_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_code: Option<SpeechDiagnosticCode>,
}
impl VoiceSynthChunk {
    #[must_use]
    pub fn validate_bounds(&self) -> bool {
        let len = self.pcm_byte_len as usize;
        !self.session_id.trim().is_empty()
            && self.session_id.len() <= MAX_SPEAKER_ID_BYTES
            && !self.session_id.chars().any(char::is_control)
            && (8_000..=48_000).contains(&self.sample_rate_hz)
            && self.channels == VOICE_SYNTH_CHANNELS
            && self.bits_per_sample == VOICE_SYNTH_BITS_PER_SAMPLE
            && len <= MAX_VOICE_SYNTH_PCM_BYTES
            && len.is_multiple_of(2)
            && self.pcm_base64.len() <= MAX_VOICE_SYNTH_BASE64_BYTES
            && (len > 0 || (self.is_final && self.pcm_base64.is_empty()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HiringState {
    Drafting,
    PreStudying,
    Interviewing,
    PeerReviewing,
    Offered,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreStudyStatus {
    NotStarted,
    Running {
        scanned_files: u32,
        elapsed_ms: SafeU64,
    },
    Completed {
        scanned_files: u32,
        estimated_tokens: u32,
    },
    Truncated {
        scanned: u32,
        total_seen: u32,
    },
    EmptyWorkspace,
    SkippedNoWorkspace,
    SkippedNotSelected,
    SkippedByUser,
    Unauthorized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRejectTag {
    TooVerbose,
    NeedsMoreEngineeringDepth,
    PreferCalmerPersona,
    StyleMismatch,
    WrongDomainFocus,
    TooCautious,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HiringCancelReason {
    UserCancelled,
    CandidateRejected,
    WindowClosed,
    SessionExpired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HiringPeerVerdictKind {
    RecommendHire,
    ObserveWithCaution,
    RecommendReject,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HiringCandidateProfile {
    pub candidate_id: HiringCandidateId,
    pub ordinal: u8,
    pub display_name: String,
    pub color_token: String,
    pub work_soul_summary: String,
    pub work_soul_markdown: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<PersonaOverlay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_backend_id: Option<BackendId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_model_id: Option<String>,
    #[serde(default)]
    pub recommended_skills: Vec<String>,
    #[serde(default)]
    pub recommended_mcp_servers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HiringInterviewMessage {
    pub turn_id: TurnId,
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub interrupted: bool,
    pub created_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HiringPeerReviewEntry {
    pub reviewer_bot_id: BotId,
    pub reviewer_name: String,
    pub verdict: HiringPeerVerdictKind,
    pub summary: String,
    #[serde(default)]
    pub risk_points: Vec<String>,
    #[serde(default)]
    pub follow_up_questions: Vec<String>,
    pub created_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HiringSessionView {
    pub hiring_id: HiringId,
    pub state: HiringState,
    pub role_intent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_group_id: Option<GroupId>,
    pub prestudy_status: PreStudyStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prestudy_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_candidate: Option<HiringCandidateProfile>,
    #[serde(default)]
    pub interview_turns: Vec<HiringInterviewMessage>,
    #[serde(default)]
    pub peer_reviews: Vec<HiringPeerReviewEntry>,
    pub swap_count: u8,
    #[serde(default = "default_max_swaps")]
    pub max_swaps: u8,
    #[serde(default)]
    pub negative_tags: Vec<CandidateRejectTag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer_bot_id: Option<BotId>,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    pub expires_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TtsStreamState {
    Started {
        utterance_seq: SafeU64,
        engine: TtsEngineId,
    },
    Completed {
        utterance_seq: SafeU64,
    },
    Interrupted {
        utterance_seq: SafeU64,
    },
    FallbackLocal {
        utterance_seq: SafeU64,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback_text: Option<String>,
    },
    Error {
        utterance_seq: SafeU64,
        code: SpeechDiagnosticCode,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HiringStreamEvent {
    PreStudyProgress {
        hiring_id: HiringId,
        seq: SafeU64,
        status: PreStudyStatus,
        step_label: String,
    },
    PreStudyFinished {
        hiring_id: HiringId,
        seq: SafeU64,
        status: PreStudyStatus,
        summary: Option<String>,
    },
    CandidateReady {
        hiring_id: HiringId,
        seq: SafeU64,
        candidate: Box<HiringCandidateProfile>,
    },
    InterviewDelta {
        hiring_id: HiringId,
        seq: SafeU64,
        turn_id: TurnId,
        delta: String,
    },
    InterviewDone {
        hiring_id: HiringId,
        seq: SafeU64,
        turn_id: TurnId,
        text: String,
        interrupted: bool,
    },
    PeerReviewVerdict {
        hiring_id: HiringId,
        seq: SafeU64,
        review: HiringPeerReviewEntry,
    },
    TtsStateChanged {
        hiring_id: HiringId,
        seq: SafeU64,
        state: TtsStreamState,
    },
    SessionError {
        hiring_id: HiringId,
        seq: SafeU64,
        error: ProtocolError,
    },
}
