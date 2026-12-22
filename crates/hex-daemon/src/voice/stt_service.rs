//! Cloud STT orchestration via `hex-agent::live::speech_http` (zero `reqwest` in `hex-daemon`).
//! Enforces dual-track isolation (`validate_track_engine`: zero silent Local -> Cloud fallback),
//! `.hexignore` + `SecretRedactor` hotword sanitization, and reversible AI polish.

use super::speech_auth::map_agent_diagnostic;
use crate::{Error, Result};
use hex_agent::live::{
    TurnCancel,
    speech_http::{
        CloudSttProvider, DoubaoAsrResourceId, HttpSttSession, SpeechAuth, SpeechError,
        SttRequestConfig, SttSession, SttTranscript,
    },
};
use hex_core::{
    PolishAttempt, PrivacyShield, SecretRedactor, SttEngineKind, VoiceTrackKind,
    encode_pcm16_mono_wav, pinned_local_models, resolve_polish_outcome, sanitize_hotwords,
    validate_track_engine, validate_wav_16k_mono_pcm,
};
use hex_protocol::{
    ErrorCode, SafeU64, ServiceKeyState, SpeechCredentialProvider, SpeechDiagnosticCode,
    SpeechProviderKeyEntry, SpeechRouteProbeResult, SpeechRouteTestKind, SttEngineId,
    SttModelDownloadPhase, SttModelStatus, VoiceSettings, VoiceTrack,
};
use std::time::Instant;

pub(crate) const fn map_engine_to_core(engine: SttEngineId) -> SttEngineKind {
    match engine {
        SttEngineId::SenseVoiceSmallLocal => SttEngineKind::SenseVoiceSmallLocal,
        SttEngineId::WhisperLargeV3TurboLocal => SttEngineKind::WhisperLargeV3TurboLocal,
        SttEngineId::AppleSpeechAnalyzer => SttEngineKind::AppleSpeechAnalyzer,
        SttEngineId::GroqWhisperTurbo => SttEngineKind::GroqWhisperTurbo,
        SttEngineId::BailianAsr => SttEngineKind::BailianAsr,
        SttEngineId::OpenAiTranscribe => SttEngineKind::OpenAiTranscribe,
        SttEngineId::DoubaoAsr => SttEngineKind::DoubaoAsr,
    }
}

pub(crate) const fn map_track_to_core(track: VoiceTrack) -> VoiceTrackKind {
    match track {
        VoiceTrack::Local => VoiceTrackKind::Local,
        VoiceTrack::Cloud => VoiceTrackKind::Cloud,
    }
}

pub(crate) const fn provider_for_engine(engine: SttEngineId) -> Option<SpeechCredentialProvider> {
    match engine {
        SttEngineId::DoubaoAsr => Some(SpeechCredentialProvider::DoubaoSpeech),
        SttEngineId::GroqWhisperTurbo => Some(SpeechCredentialProvider::GroqStt),
        SttEngineId::BailianAsr => Some(SpeechCredentialProvider::BailianAsr),
        SttEngineId::OpenAiTranscribe => Some(SpeechCredentialProvider::OpenAiSpeech),
        SttEngineId::SenseVoiceSmallLocal
        | SttEngineId::WhisperLargeV3TurboLocal
        | SttEngineId::AppleSpeechAnalyzer => None,
    }
}

/// Fail-closed check: Cloud engines REQUIRE `enabled_track == Some(VoiceTrack::Cloud)`,
/// ensuring Local or unconfigured tracks NEVER silently fall back to Cloud STT.
pub(crate) fn validate_stt_track(settings: &VoiceSettings, engine: SttEngineId) -> Result<()> {
    let track = match (settings.enabled_track, engine.track()) {
        (Some(t), _) => t,
        (None, VoiceTrack::Cloud) => return Err(Error::Rpc(ErrorCode::ValidationFailed)),
        (None, VoiceTrack::Local) => VoiceTrack::Local,
    };
    validate_track_engine(map_track_to_core(track), map_engine_to_core(engine))
        .map_err(|_| Error::Rpc(ErrorCode::ValidationFailed))
}

pub(crate) fn resolve_doubao_asr_resource(
    raw: Option<&str>,
) -> std::result::Result<DoubaoAsrResourceId, SpeechError> {
    match raw {
        None => Ok(DoubaoAsrResourceId::SaucDuration),
        Some(id) => DoubaoAsrResourceId::parse(id).ok_or_else(|| {
            SpeechError::new(
                hex_agent::live::speech_http::SpeechDiagnosticCode::InvalidResponse,
                None,
                "unsupported Doubao ASR resource_id",
            )
        }),
    }
}

pub(crate) fn transcribe_cloud_wav(
    (engine, asr_resource_id): (SttEngineId, Option<&str>),
    auth: SpeechAuth,
    wav_bytes: &[u8],
    language_hint: Option<&str>,
    raw_hotwords: &[String],
    shield: Option<&PrivacyShield>,
    cancel: &TurnCancel,
) -> std::result::Result<(SttTranscript, u64), SpeechError> {
    let validated = validate_wav_16k_mono_pcm(wav_bytes).map_err(|_| {
        SpeechError::new(
            hex_agent::live::speech_http::SpeechDiagnosticCode::InvalidResponse,
            None,
            "invalid 16kHz 16-bit LE mono WAV payload",
        )
    })?;
    let provider = match engine {
        SttEngineId::DoubaoAsr => {
            CloudSttProvider::DoubaoAsr(resolve_doubao_asr_resource(asr_resource_id)?)
        }
        SttEngineId::GroqWhisperTurbo => CloudSttProvider::Groq,
        SttEngineId::BailianAsr => CloudSttProvider::Bailian,
        SttEngineId::OpenAiTranscribe => CloudSttProvider::OpenAi,
        SttEngineId::SenseVoiceSmallLocal
        | SttEngineId::WhisperLargeV3TurboLocal
        | SttEngineId::AppleSpeechAnalyzer => {
            return Err(SpeechError::new(
                hex_agent::live::speech_http::SpeechDiagnosticCode::InvalidResponse,
                None,
                "local engine cannot execute on cloud STT lane",
            ));
        }
    };
    let mut cfg = SttRequestConfig::new(provider);
    cfg.language = language_hint.map(str::to_owned);
    cfg.hotwords = sanitize_hotwords(raw_hotwords.iter().map(String::as_str), shield);
    let pcm = &wav_bytes[validated.data_offset..validated.data_offset + validated.data_len];
    let mut session = Box::new(HttpSttSession::new(cfg, auth, SecretRedactor::new()));
    session.push_pcm_16k_mono(pcm)?;
    let transcript = session.finish(cancel)?;
    Ok((transcript, validated.duration_ms))
}

pub(crate) fn apply_reversible_polish(
    raw_text: &str,
    polish_enabled: bool,
    attempt: PolishAttempt,
) -> (String, Option<String>, bool, Option<String>) {
    let resolved = resolve_polish_outcome(raw_text, polish_enabled, attempt);
    let reason = resolved.fallback_reason.map(|r| format!("{r:?}"));
    (
        resolved.raw_text,
        resolved.polished_text,
        resolved.used_polish,
        reason,
    )
}

pub(crate) fn probe_stt_route(
    auth: SpeechAuth,
    asr_resource_id: Option<&str>,
) -> SpeechRouteProbeResult {
    let started = Instant::now();
    let cancel = TurnCancel::default();
    // 200ms silent 16kHz 16-bit LE mono PCM (`6400` bytes).
    let silence = vec![0u8; 6_400];
    let Ok(wav) = encode_pcm16_mono_wav(&silence) else {
        return SpeechRouteProbeResult {
            kind: SpeechRouteTestKind::Stt,
            ok: false,
            diagnostic_code: SpeechDiagnosticCode::UpstreamError,
            latency_ms: SafeU64::ZERO,
            summary: Some("failed to encode probe WAV".into()),
        };
    };
    let res = transcribe_cloud_wav(
        (SttEngineId::DoubaoAsr, asr_resource_id),
        auth,
        &wav,
        Some("auto"),
        &[],
        None,
        &cancel,
    );
    let latency = SafeU64::new(started.elapsed().as_millis() as u64).unwrap_or(SafeU64::ZERO);
    match res {
        Ok(_) => SpeechRouteProbeResult {
            kind: SpeechRouteTestKind::Stt,
            ok: true,
            diagnostic_code: SpeechDiagnosticCode::Ok,
            latency_ms: latency,
            summary: Some("STT route verified".into()),
        },
        Err(err) => SpeechRouteProbeResult {
            kind: SpeechRouteTestKind::Stt,
            ok: false,
            diagnostic_code: map_agent_diagnostic(err.code),
            latency_ms: latency,
            summary: Some(err.message),
        },
    }
}

pub(crate) fn list_stt_models(key_states: &[SpeechProviderKeyEntry]) -> Vec<SttModelStatus> {
    let has_key = |provider: SpeechCredentialProvider| {
        key_states.iter().any(|entry| {
            entry.provider == provider && matches!(entry.key_state, ServiceKeyState::Stored { .. })
        })
    };
    let mut out = Vec::new();
    for pinned in pinned_local_models() {
        let engine_id = match pinned.engine {
            SttEngineKind::SenseVoiceSmallLocal => SttEngineId::SenseVoiceSmallLocal,
            SttEngineKind::WhisperLargeV3TurboLocal => SttEngineId::WhisperLargeV3TurboLocal,
            _ => continue,
        };
        out.push(SttModelStatus {
            engine_id,
            display_name: pinned.display_name.to_owned(),
            approx_bytes: SafeU64::new(pinned.approx_bytes).unwrap_or(SafeU64::ZERO),
            phase: SttModelDownloadPhase::NotInstalled,
            worker_warm: false,
            idle_unload_in_secs: Some(pinned.idle_ttl_secs),
            available_on_host: cfg!(target_os = "macos"),
        });
    }
    out.push(SttModelStatus {
        engine_id: SttEngineId::AppleSpeechAnalyzer,
        display_name: "Apple Speech Analyzer (Local)".into(),
        approx_bytes: SafeU64::ZERO,
        phase: SttModelDownloadPhase::Ready {
            installed_bytes: SafeU64::ZERO,
        },
        worker_warm: false,
        idle_unload_in_secs: None,
        available_on_host: cfg!(target_os = "macos"),
    });
    for (engine_id, label, provider) in [
        (
            SttEngineId::DoubaoAsr,
            "Volcengine OpenSpeech ASR V3 SAUC (Cloud)",
            SpeechCredentialProvider::DoubaoSpeech,
        ),
        (
            SttEngineId::GroqWhisperTurbo,
            "Groq Whisper Large v3 Turbo (Cloud)",
            SpeechCredentialProvider::GroqStt,
        ),
        (
            SttEngineId::BailianAsr,
            "Bailian Paraformer ASR (Cloud)",
            SpeechCredentialProvider::BailianAsr,
        ),
        (
            SttEngineId::OpenAiTranscribe,
            "OpenAI Audio Transcribe (Cloud)",
            SpeechCredentialProvider::OpenAiSpeech,
        ),
    ] {
        out.push(SttModelStatus {
            engine_id,
            display_name: label.to_owned(),
            approx_bytes: SafeU64::ZERO,
            phase: if has_key(provider) {
                SttModelDownloadPhase::Ready {
                    installed_bytes: SafeU64::ZERO,
                }
            } else {
                SttModelDownloadPhase::NotInstalled
            },
            worker_warm: false,
            idle_unload_in_secs: None,
            available_on_host: true,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubao_asr_resource_defaults_to_sauc_and_fails_closed_on_unknown() {
        assert_eq!(
            resolve_doubao_asr_resource(None),
            Ok(DoubaoAsrResourceId::SaucDuration)
        );
        assert_eq!(
            resolve_doubao_asr_resource(Some("volc.seedasr.sauc.duration")),
            Ok(DoubaoAsrResourceId::SaucDuration)
        );
        assert_eq!(
            resolve_doubao_asr_resource(Some("volc.bigasr.auc_turbo")),
            Ok(DoubaoAsrResourceId::AucTurbo)
        );
        assert!(resolve_doubao_asr_resource(Some("volc.invalid.asr")).is_err());
    }
}
