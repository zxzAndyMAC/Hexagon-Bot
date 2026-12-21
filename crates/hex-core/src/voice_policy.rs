//! Pure zero-I/O policy for Wave 3.4B dual-track Voice STT and reversible AI Polish.

use core::fmt;
use std::collections::HashSet;

use crate::markdown_export::strip_host_home_prefixes;
use crate::memory::SecretRedactor;
use crate::privacy_shield::{
    PrivacyBlockReason as Pbr, PrivacyDecision as Pd, PrivacyShield,
    is_builtin_high_risk_segment as is_high_risk, is_zero_width_or_bidi,
};

pub const VOICE_SAMPLE_RATE_HZ: u32 = 16_000;
pub const VOICE_CHANNELS: u16 = 1;
pub const VOICE_BITS_PER_SAMPLE: u16 = 16;
pub const VOICE_BYTES_PER_SECOND: u32 = 32_000;
pub const VOICE_MAX_DURATION_MS: u64 = 300_000;
pub const VOICE_MAX_PAYLOAD_BYTES: usize = 10 * 1024 * 1024;
pub const VOICE_MAX_PCM_DATA_BYTES: usize = 9_600_000;
pub const VOICE_MAX_HOTWORDS: usize = 50;
pub const VOICE_MAX_HOTWORD_BYTES: usize = 64;
pub const VOICE_STT_IDLE_TTL_SECS: u32 = 60;
pub const VOICE_POLISH_TIMEOUT_MS: u64 = 3_000;
pub const VOICE_MAX_TRANSCRIPT_BYTES: usize = 16 * 1024;
const WAV_MID: &[u8; 32] = b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoicePolicyError {
    InvalidWav(&'static str),
    CloudFallbackForbidden,
    TrackMismatch,
    InvalidLanguageHint,
    InvalidSha256,
    Sha256Mismatch,
}
impl fmt::Display for VoicePolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "voice policy error: {self:?}")
    }
}
impl std::error::Error for VoicePolicyError {}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidatedWav {
    pub data_offset: usize,
    pub data_len: usize,
    pub duration_ms: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoiceTrackKind {
    Local,
    Cloud,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SttEngineKind {
    SenseVoiceSmallLocal,
    WhisperLargeV3TurboLocal,
    AppleSpeechAnalyzer,
    GroqWhisperTurbo,
    BailianAsr,
    OpenAiTranscribe,
    DoubaoAsr,
}
impl SttEngineKind {
    pub const fn track(self) -> VoiceTrackKind {
        use SttEngineKind as E;
        match self {
            E::GroqWhisperTurbo | E::BailianAsr | E::OpenAiTranscribe | E::DoubaoAsr => {
                VoiceTrackKind::Cloud
            }
            _ => VoiceTrackKind::Local,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinnedSttModel {
    pub engine: SttEngineKind,
    pub model_id: &'static str,
    pub display_name: &'static str,
    pub approx_bytes: u64,
    pub expected_sha256: &'static str,
    pub idle_ttl_secs: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolishAttempt {
    Skipped,
    Succeeded { text: String, elapsed_ms: u64 },
    TimedOut,
    RouteUnavailable,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PolishFallbackReason {
    Disabled,
    TimedOut,
    RouteUnavailable,
    Failed,
    EmptyOutput,
    OutputTooLarge,
    RedactedSecret,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolishResolution {
    pub raw_text: String,
    pub polished_text: Option<String>,
    pub used_polish: bool,
    pub fallback_reason: Option<PolishFallbackReason>,
}
const PINNED_LOCAL_MODELS: [PinnedSttModel; 2] = [
    PinnedSttModel {
        engine: SttEngineKind::SenseVoiceSmallLocal,
        model_id: "sensevoice-small-int8-v1",
        display_name: "SenseVoice Small (Local)",
        approx_bytes: 240_000_000,
        expected_sha256: "aadfadf5f170c273147e8d51e33f8f7f299e454094da71bc3f97b50535e4ecfc",
        idle_ttl_secs: VOICE_STT_IDLE_TTL_SECS,
    },
    PinnedSttModel {
        engine: SttEngineKind::WhisperLargeV3TurboLocal,
        model_id: "whisper-large-v3-turbo-q5-v1",
        display_name: "Whisper Large v3 Turbo (Local)",
        approx_bytes: 574_000_000,
        expected_sha256: "01b351de4785a02ea022afdc8ad3b44711bd2d4d3be71d9e73ce4064f930b39e",
        idle_ttl_secs: VOICE_STT_IDLE_TTL_SECS,
    },
];

pub const fn estimate_pcm_duration_ms(pcm_bytes: usize) -> u64 {
    (pcm_bytes as u64).saturating_mul(1_000) / (VOICE_BYTES_PER_SECOND as u64)
}
pub fn validate_wav_16k_mono_pcm(bytes: &[u8]) -> Result<ValidatedWav, VoicePolicyError> {
    use VoicePolicyError::InvalidWav as W;
    let len = bytes.len();
    let u32le = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    if !(44..=VOICE_MAX_PAYLOAD_BYTES).contains(&len) || &bytes[..4] != b"RIFF" {
        return Err(W("header"));
    }
    if &bytes[8..12] != b"WAVE" || (u32le(4) as usize).checked_add(8) != Some(len) {
        return Err(W("header"));
    }
    let (mut pos, mut chunks, mut has_fmt, mut data) = (12usize, 0usize, false, None);
    let fmt = &WAV_MID[12..28];
    let bound = |a: usize, b: usize| a.checked_add(b).filter(|&e| e <= len).ok_or(W("chunk"));
    while pos < len {
        chunks += 1;
        let hdr = bound(pos, 8)?;
        let size = u32le(pos + 4) as usize;
        let next = bound(hdr, size.checked_add(size & 1).ok_or(W("chunk"))?)?;
        match &bytes[pos..pos + 4] {
            _ if chunks > 64 => return Err(W("too_many_chunks")),
            b"fmt " if has_fmt => return Err(W("duplicate_fmt")),
            b"fmt " if size < 16 || &bytes[hdr..hdr + 16] != fmt => return Err(W("fmt")),
            b"fmt " => has_fmt = true,
            b"data" if data.is_some() => return Err(W("duplicate_data")),
            b"data" => data = Some((hdr, validate_pcm_len(size)?)),
            b"JUNK" | b"FLLR" | b"LIST" | b"fact" | b"PEAK" => {}
            _ => return Err(W("unknown_chunk")),
        }
        pos = next;
    }
    let (data_offset, data_len) = data.filter(|_| has_fmt).ok_or(W("missing_chunk"))?;
    Ok(ValidatedWav {
        data_offset,
        data_len,
        duration_ms: estimate_pcm_duration_ms(data_len),
    })
}
pub fn encode_pcm16_mono_wav(pcm_le: &[u8]) -> Result<Vec<u8>, VoicePolicyError> {
    let n = validate_pcm_len(pcm_le.len())? as u32;
    let mut out = Vec::with_capacity(44 + pcm_le.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(n + 36).to_le_bytes());
    out.extend_from_slice(WAV_MID);
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(pcm_le);
    Ok(out)
}
pub fn sanitize_hotwords<'a, I: IntoIterator<Item = &'a str>>(
    candidates: I,
    shield: Option<&PrivacyShield>,
) -> Vec<String> {
    let (fb, redactor) = (PrivacyShield::absent(), SecretRedactor::default());
    let (active, mut seen) = (shield.unwrap_or(&fb), HashSet::new());
    let bad = |s: &str| is_forbidden_hotword(s, &redactor, active);
    candidates
        .into_iter()
        .filter_map(|raw| {
            let clean: String = raw
                .chars()
                .filter(|&c| !c.is_control() && !is_zero_width_or_bidi(c))
                .collect();
            let norm = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            let term = truncate_utf8(&norm, VOICE_MAX_HOTWORD_BYTES).trim();
            let ok = !term.is_empty() && !bad(raw) && !bad(&norm) && !bad(term);
            (ok && seen.insert(term.to_lowercase())).then(|| term.to_owned())
        })
        .take(VOICE_MAX_HOTWORDS)
        .collect()
}
pub fn merge_hotword_sources(sources: &[&[&str]], shield: Option<&PrivacyShield>) -> Vec<String> {
    sanitize_hotwords(sources.iter().flat_map(|s| s.iter().copied()), shield)
}
pub const fn validate_track_engine(
    enabled_track: VoiceTrackKind,
    engine: SttEngineKind,
) -> Result<(), VoicePolicyError> {
    use VoiceTrackKind as T;
    match (enabled_track, engine.track()) {
        (T::Local, T::Cloud) => Err(VoicePolicyError::CloudFallbackForbidden),
        (T::Cloud, T::Local) => Err(VoicePolicyError::TrackMismatch),
        _ => Ok(()),
    }
}
pub const fn is_fallback_allowed(enabled_track: VoiceTrackKind, candidate: SttEngineKind) -> bool {
    validate_track_engine(enabled_track, candidate).is_ok()
}
pub fn validate_language_hint(hint: &str) -> Result<&'static str, VoicePolicyError> {
    let (t, err) = (hint.trim(), VoicePolicyError::InvalidLanguageHint);
    if hint.chars().any(char::is_control) || t.is_empty() || t.chars().any(char::is_whitespace) {
        return Err(err);
    }
    "auto|zh|zh-CN|zh-TW|en|ja|es|fr|pt|de|ko"
        .split('|')
        .find(|l| l.eq_ignore_ascii_case(t))
        .ok_or(err)
}
pub const fn pinned_local_models() -> &'static [PinnedSttModel] {
    &PINNED_LOCAL_MODELS
}
pub fn pinned_local_model(engine: SttEngineKind) -> Option<&'static PinnedSttModel> {
    PINNED_LOCAL_MODELS.iter().find(|m| m.engine == engine)
}
pub fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
pub fn verify_model_sha256(expected_hex: &str, actual_hex: &str) -> Result<(), VoicePolicyError> {
    if !is_valid_sha256_hex(expected_hex) || !is_valid_sha256_hex(actual_hex) {
        return Err(VoicePolicyError::InvalidSha256);
    }
    let mut diff = 0u8;
    for (a, b) in expected_hex.bytes().zip(actual_hex.bytes()) {
        diff |= a ^ b;
    }
    (diff == 0)
        .then_some(())
        .ok_or(VoicePolicyError::Sha256Mismatch)
}
pub fn resolve_polish_outcome(
    raw_text: &str,
    polish_enabled: bool,
    attempt: PolishAttempt,
) -> PolishResolution {
    use PolishAttempt as A;
    use PolishFallbackReason as R;
    let (max, sec) = (VOICE_MAX_TRANSCRIPT_BYTES, SecretRedactor::default());
    let raw_text = truncate_utf8(raw_text, max).to_owned();
    let res: Result<String, R> = match attempt {
        _ if !polish_enabled => Err(R::Disabled),
        A::Skipped => Err(R::Disabled),
        A::TimedOut => Err(R::TimedOut),
        A::RouteUnavailable => Err(R::RouteUnavailable),
        A::Failed => Err(R::Failed),
        A::Succeeded { elapsed_ms: e, .. } if e > VOICE_POLISH_TIMEOUT_MS => Err(R::TimedOut),
        A::Succeeded { text, .. } if text.trim().is_empty() => Err(R::EmptyOutput),
        A::Succeeded { text, .. } if text.len() > max => Err(R::OutputTooLarge),
        A::Succeeded { text, .. } if sec.inspect(&text).is_err() => Err(R::RedactedSecret),
        A::Succeeded { text, .. } => Ok(text),
    };
    let (used_polish, fallback_reason) = (res.is_ok(), res.as_ref().err().copied());
    PolishResolution {
        raw_text,
        polished_text: res.ok(),
        used_polish,
        fallback_reason,
    }
}
const fn validate_pcm_len(len: usize) -> Result<usize, VoicePolicyError> {
    match len {
        1..=VOICE_MAX_PCM_DATA_BYTES if len.is_multiple_of(2) => Ok(len),
        _ => Err(VoicePolicyError::InvalidWav("pcm_len")),
    }
}
fn truncate_utf8(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
fn is_forbidden_hotword(text: &str, redactor: &SecretRedactor, shield: &PrivacyShield) -> bool {
    const PRE: &str = "sk-|ghp_|gho_|aiza|akia|xoxb-|bearer ";
    const SUB: &str = "-----begin|/users/|/home/|~/|:\\users\\|:/users/";
    let lo = text.to_ascii_lowercase();
    let hit = |p: &str, d| {
        !matches!(
            shield.evaluate(p, d),
            Pd::Allowed | Pd::Blocked(Pbr::InvalidPath)
        )
    };
    let blk = |p: &str| hit(p, false) || hit(p, true);
    let segs: Vec<_> = text
        .split(['/', '\\'])
        .filter(|s| !matches!(*s, "" | "." | ".."))
        .collect();
    let pre = |p: &str| {
        lo.match_indices(p)
            .any(|(i, _)| i == 0 || !lo.as_bytes()[i - 1].is_ascii_alphanumeric())
    };
    let tok = |w: &str| {
        let t = w.trim_matches(['"', '\'', '`', ',', ';', '(', ')', '[', ']', '{', '}']);
        !t.is_empty() && (is_high_risk(t) || blk(t))
    };
    redactor.inspect(text).is_err()
        || strip_host_home_prefixes(text) != text
        || SUB.split('|').any(|s| lo.contains(s))
        || PRE.split('|').any(pre)
        || blk(text)
        || blk(&segs.join("/"))
        || text
            .split(|c: char| c.is_whitespace() || c == '/' || c == '\\')
            .any(tok)
}
