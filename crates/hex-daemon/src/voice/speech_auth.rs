//! Keychain-backed speech credential metadata & configuration validation.
//! Zero plaintext API keys ever enter SQLite, DTOs, logs, or error strings.

use crate::{Error, Result};
use hex_agent::live::{
    speech_http::{
        DoubaoAsrResourceId, SpeechAuth, SpeechDiagnosticCode as AgentCode, SpeechSecret,
        reject_iam_env_mixup,
    },
    tts_http::{DEFAULT_SEED_TTS_30_VOICE_ID, DoubaoTtsResourceId as AgentTtsResourceId},
};
use hex_core::SecretRedactor;
use hex_protocol::{
    AppSettings, DoubaoSpeechConfig, DoubaoTtsResourceId, ErrorCode, MAX_SPEAKER_ID_BYTES,
    MAX_VOICE_CUSTOM_HOTWORDS, MAX_VOICE_HOTWORD_BYTES, ServiceKeyState, SpeechConfigView,
    SpeechCredentialProvider, SpeechDiagnosticCode, SpeechOutputSettings, SpeechProviderKeyEntry,
    VoiceSettings, is_valid_voice_language_hint,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const KEYCHAIN_SERVICE: &str = "dev.hexagon.daemon";

const ALL_PROVIDERS: [SpeechCredentialProvider; 5] = [
    SpeechCredentialProvider::DoubaoSpeech,
    SpeechCredentialProvider::GroqStt,
    SpeechCredentialProvider::BailianAsr,
    SpeechCredentialProvider::OpenAiSpeech,
    SpeechCredentialProvider::ElevenLabs,
];

pub(crate) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS speech_credentials(
            provider TEXT PRIMARY KEY,
            vault_key TEXT NOT NULL,
            fingerprint_redacted TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );",
    )?;
    db.prepare("SELECT provider,vault_key,fingerprint_redacted FROM speech_credentials")?;
    Ok(())
}

pub(crate) const fn provider_key(provider: SpeechCredentialProvider) -> &'static str {
    match provider {
        SpeechCredentialProvider::DoubaoSpeech => "doubao_speech",
        SpeechCredentialProvider::GroqStt => "groq_stt",
        SpeechCredentialProvider::BailianAsr => "bailian_asr",
        SpeechCredentialProvider::OpenAiSpeech => "openai_speech",
        SpeechCredentialProvider::ElevenLabs => "eleven_labs",
    }
}

pub(crate) fn uses_key(db: &Connection, key: Uuid) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM speech_credentials WHERE vault_key=?)",
        [key.to_string()],
        |r| r.get::<_, bool>(0),
    )?)
}

pub(crate) fn save_credential(
    db: &Connection,
    provider: SpeechCredentialProvider,
    vault_key: Uuid,
    fingerprint_redacted: &str,
    updated_at_ms: u64,
) -> Result<Option<Uuid>> {
    if !is_valid_fingerprint(fingerprint_redacted) {
        return Err(Error::Invalid);
    }
    let tag = provider_key(provider);
    let previous = db
        .query_row(
            "SELECT vault_key FROM speech_credentials WHERE provider=?",
            [tag],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|s| Uuid::parse_str(&s).ok());
    db.execute(
        "INSERT INTO speech_credentials(provider,vault_key,fingerprint_redacted,updated_at_ms)
         VALUES(?1,?2,?3,?4)
         ON CONFLICT(provider) DO UPDATE SET
             vault_key=excluded.vault_key,
             fingerprint_redacted=excluded.fingerprint_redacted,
             updated_at_ms=excluded.updated_at_ms",
        params![
            tag,
            vault_key.to_string(),
            fingerprint_redacted,
            updated_at_ms as i64
        ],
    )?;
    Ok(previous.filter(|old| *old != vault_key))
}

pub(crate) fn delete_credential(
    db: &Connection,
    provider: SpeechCredentialProvider,
) -> Result<Option<Uuid>> {
    let tag = provider_key(provider);
    let previous = db
        .query_row(
            "SELECT vault_key FROM speech_credentials WHERE provider=?",
            [tag],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|s| Uuid::parse_str(&s).ok());
    db.execute("DELETE FROM speech_credentials WHERE provider=?", [tag])?;
    Ok(previous)
}

pub(crate) fn lookup_vault_key(
    db: &Connection,
    provider: SpeechCredentialProvider,
) -> Result<Option<Uuid>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT vault_key FROM speech_credentials WHERE provider=?",
            [provider_key(provider)],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| Uuid::parse_str(&s).map_err(|_| Error::Invalid))
        .transpose()
}

pub(crate) fn list_key_states(db: &Connection) -> Result<Vec<SpeechProviderKeyEntry>> {
    let mut out = Vec::with_capacity(ALL_PROVIDERS.len());
    for provider in ALL_PROVIDERS {
        let fp: Option<String> = db
            .query_row(
                "SELECT fingerprint_redacted FROM speech_credentials WHERE provider=?",
                [provider_key(provider)],
                |r| r.get(0),
            )
            .optional()?;
        let key_state = match fp {
            Some(fingerprint_redacted) => ServiceKeyState::Stored {
                fingerprint_redacted,
            },
            None => ServiceKeyState::Missing,
        };
        out.push(SpeechProviderKeyEntry {
            provider,
            key_state,
        });
    }
    Ok(out)
}

pub(crate) fn resolve_doubao_speaker_id(
    resource_id: DoubaoTtsResourceId,
    configured: Option<&str>,
) -> Option<String> {
    if let Some(s) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    (resource_id == DoubaoTtsResourceId::SeedTts30).then(|| DEFAULT_SEED_TTS_30_VOICE_ID.to_owned())
}

pub(crate) fn build_speech_config_view(
    db: &Connection,
    settings: &AppSettings,
) -> Result<SpeechConfigView> {
    let mut doubao_config = settings.speech_output.doubao.clone();
    if doubao_config.asr_resource_id.is_none() {
        doubao_config.asr_resource_id = Some(DoubaoAsrResourceId::SaucDuration.as_str().to_owned());
    }
    doubao_config.default_speaker_id = resolve_doubao_speaker_id(
        doubao_config.tts_resource_id,
        doubao_config.default_speaker_id.as_deref(),
    );
    Ok(SpeechConfigView {
        stt_provider_key_states: list_key_states(db)?,
        tts_engine: settings.speech_output.tts_engine,
        doubao_config,
        allow_local_tts_fallback: settings.speech_output.allow_local_tts_fallback,
    })
}

pub(crate) fn validate_doubao_config(cfg: &DoubaoSpeechConfig) -> Result<()> {
    let redactor = SecretRedactor::new();
    if let Some(res) = cfg.asr_resource_id.as_deref() {
        let ok = !res.trim().is_empty()
            && res.len() <= 128
            && res.bytes().all(|b| b.is_ascii_graphic())
            && redactor.inspect(res).is_ok()
            && DoubaoAsrResourceId::parse(res).is_some();
        if !ok {
            return Err(Error::Invalid);
        }
    }
    if let Some(spk) = cfg.default_speaker_id.as_deref() {
        let chars_ok = if cfg.tts_resource_id == DoubaoTtsResourceId::SeedTts30 {
            spk.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        } else {
            spk.bytes().all(|b| b.is_ascii_graphic())
        };
        let ok = !spk.trim().is_empty()
            && spk.len() <= MAX_SPEAKER_ID_BYTES
            && chars_ok
            && redactor.inspect(spk).is_ok();
        if !ok {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

pub(crate) fn validate_voice_settings(v: &VoiceSettings) -> Result<()> {
    if !is_valid_voice_language_hint(&v.language_hint)
        || v.custom_hotwords.len() > MAX_VOICE_CUSTOM_HOTWORDS
    {
        return Err(Error::Invalid);
    }
    if let (Some(track), Some(engine)) = (v.enabled_track, v.active_engine)
        && engine.track() != track
    {
        return Err(Error::Rpc(ErrorCode::ValidationFailed));
    }
    let redactor = SecretRedactor::new();
    for hw in &v.custom_hotwords {
        if hw.trim().is_empty()
            || hw.len() > MAX_VOICE_HOTWORD_BYTES
            || hw.chars().any(char::is_control)
            || redactor.inspect(hw).is_err()
        {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

pub(crate) fn validate_speech_output(s: &SpeechOutputSettings) -> Result<()> {
    if !(-50..=100).contains(&s.default_speech_rate) {
        return Err(Error::Invalid);
    }
    validate_doubao_config(&s.doubao)
}

pub(crate) fn parse_speech_auth(
    provider: SpeechCredentialProvider,
    raw: &Zeroizing<Vec<u8>>,
) -> std::result::Result<SpeechAuth, SpeechDiagnosticCode> {
    let text = std::str::from_utf8(raw.as_slice())
        .map_err(|_| SpeechDiagnosticCode::AuthRejected)?
        .trim();
    if provider == SpeechCredentialProvider::DoubaoSpeech {
        reject_iam_env_mixup(Some(text), None, None).map_err(|e| map_agent_diagnostic(e.code))?;
        if let Some((app, access)) = text.split_once(':') {
            let app_key = SpeechSecret::new(app.trim().to_owned())
                .map_err(|e| map_agent_diagnostic(e.code))?;
            let access_key = SpeechSecret::new(access.trim().to_owned())
                .map_err(|e| map_agent_diagnostic(e.code))?;
            return Ok(SpeechAuth::AppAccessKey {
                app_key,
                access_key,
            });
        }
        let secret =
            SpeechSecret::new(text.to_owned()).map_err(|e| map_agent_diagnostic(e.code))?;
        return Ok(SpeechAuth::ApiKey(secret));
    }
    let secret = SpeechSecret::new(text.to_owned()).map_err(|e| map_agent_diagnostic(e.code))?;
    Ok(SpeechAuth::Bearer(secret))
}

pub(crate) const fn map_agent_diagnostic(code: AgentCode) -> SpeechDiagnosticCode {
    match code {
        AgentCode::ResourceSpeakerMismatch => SpeechDiagnosticCode::ResourceSpeakerMismatch,
        AgentCode::InvalidIamCredentials => SpeechDiagnosticCode::IamKeyMisuse,
        AgentCode::Unauthorized => SpeechDiagnosticCode::AuthRejected,
        AgentCode::RateLimited => SpeechDiagnosticCode::RateLimited,
        AgentCode::AudioTooLong
        | AgentCode::PayloadTooLarge
        | AgentCode::SecretRejected
        | AgentCode::InvalidResponse => SpeechDiagnosticCode::UpstreamError,
        AgentCode::Cancelled | AgentCode::UpstreamUnavailable => {
            SpeechDiagnosticCode::NetworkTimeout
        }
    }
}

pub(crate) const fn map_tts_resource(id: DoubaoTtsResourceId) -> AgentTtsResourceId {
    match id {
        DoubaoTtsResourceId::SeedTts30 => AgentTtsResourceId::SeedTts30,
        DoubaoTtsResourceId::SeedTts20 => AgentTtsResourceId::SeedTts20,
        DoubaoTtsResourceId::SeedTts10 => AgentTtsResourceId::SeedTts10,
        DoubaoTtsResourceId::SeedIcl20 => AgentTtsResourceId::SeedIcl20,
    }
}

fn is_valid_fingerprint(value: &str) -> bool {
    value.strip_prefix("ref-").is_some_and(|s| {
        s.len() == 12
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_speech_config_uses_seed_tts_30_v3_voice_and_sauc_duration_and_rejects_bad_inputs()
    -> Result<()> {
        let db = Connection::open_in_memory()?;
        init(&db)?;
        let app = AppSettings::default();
        let view = build_speech_config_view(&db, &app)?;
        assert_eq!(
            view.doubao_config.tts_resource_id,
            DoubaoTtsResourceId::SeedTts30
        );
        assert_eq!(
            view.doubao_config.default_speaker_id.as_deref(),
            Some(DEFAULT_SEED_TTS_30_VOICE_ID)
        );
        assert_eq!(
            view.doubao_config.asr_resource_id.as_deref(),
            Some("volc.seedasr.sauc.duration")
        );
        validate_doubao_config(&view.doubao_config)?;
        validate_doubao_config(&DoubaoSpeechConfig {
            asr_resource_id: Some("volc.bigasr.auc_turbo".into()),
            ..DoubaoSpeechConfig::default()
        })?;
        assert!(
            validate_doubao_config(&DoubaoSpeechConfig {
                asr_resource_id: Some("volc.unknown.asr".into()),
                ..DoubaoSpeechConfig::default()
            })
            .is_err()
        );
        assert!(
            validate_doubao_config(&DoubaoSpeechConfig {
                tts_resource_id: DoubaoTtsResourceId::SeedTts30,
                default_speaker_id: Some("../evil".into()),
                ..DoubaoSpeechConfig::default()
            })
            .is_err()
        );
        assert_eq!(
            resolve_doubao_speaker_id(DoubaoTtsResourceId::SeedTts30, None).as_deref(),
            Some(DEFAULT_SEED_TTS_30_VOICE_ID)
        );
        assert_eq!(
            resolve_doubao_speaker_id(DoubaoTtsResourceId::SeedTts30, Some("  ")).as_deref(),
            Some(DEFAULT_SEED_TTS_30_VOICE_ID)
        );
        assert_eq!(
            resolve_doubao_speaker_id(DoubaoTtsResourceId::SeedTts20, None),
            None
        );
        assert_eq!(
            resolve_doubao_speaker_id(DoubaoTtsResourceId::SeedIcl20, None),
            None
        );
        assert_eq!(
            resolve_doubao_speaker_id(DoubaoTtsResourceId::SeedTts10, None),
            None
        );
        assert_eq!(
            resolve_doubao_speaker_id(
                DoubaoTtsResourceId::SeedTts20,
                Some(" zh_female_vv_uranus_bigtts ")
            )
            .as_deref(),
            Some("zh_female_vv_uranus_bigtts")
        );
        Ok(())
    }

    #[test]
    fn dispatch_utterance_tts_uses_shared_speaker_resolver_for_v3_and_v2() -> Result<()> {
        use crate::voice::{UtteranceSpeechSpec, VoiceRuntime, dispatch_utterance_tts};
        use hex_protocol::{SafeU64, TtsStreamState as S};
        use std::sync::{Arc, mpsc};
        let rt = VoiceRuntime::new();
        let dual = SpeechAuth::AppAccessKey {
            app_key: SpeechSecret::new("app-ssot".into()).map_err(|_| Error::Invalid)?,
            access_key: SpeechSecret::new("acc-ssot".into()).map_err(|_| Error::Invalid)?,
        };
        let run = |res_id: DoubaoTtsResourceId| -> Option<SpeechDiagnosticCode> {
            let mut app = AppSettings::default();
            app.speech_output.allow_local_tts_fallback = false;
            app.speech_output.doubao.tts_resource_id = res_id;
            let (tx, rx) = mpsc::channel();
            let spec = UtteranceSpeechSpec {
                session_id: format!("ssot-{res_id:?}"),
                utterance_seq: SafeU64::from_u32(1),
                sentences: vec!["hi".into()],
                speech_rate: 0,
                loudness_rate: 0,
                emotion_scale_tenths: 10,
                context_texts: vec![],
                calm_mode: true,
            };
            let cb = Arc::new(move |st| drop(tx.send(st)));
            dispatch_utterance_tts(rt.tts(), rt.synth_hub(), spec, &app, Some(dual.clone()), cb);
            while let Ok(st) = rx.recv_timeout(std::time::Duration::from_millis(500)) {
                if let S::Error { code, .. } = st {
                    return Some(code);
                }
            }
            None
        };
        assert_eq!(
            run(DoubaoTtsResourceId::SeedTts30),
            Some(SpeechDiagnosticCode::AuthRejected)
        );
        assert_eq!(
            run(DoubaoTtsResourceId::SeedTts20),
            Some(SpeechDiagnosticCode::MissingCredential)
        );
        Ok(())
    }
}
