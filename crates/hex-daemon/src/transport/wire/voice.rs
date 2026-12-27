//! Wire RPC adapter for speech configuration, Keychain credential enrollment, cloud STT,
//! route probes, and `< 20ms` TTS synthesis cancellation.

use super::*;
use crate::{
    platform::Host,
    voice::{
        speech_auth::{self, KEYCHAIN_SERVICE},
        stt_service, tts_service,
    },
};
use hex_agent::live::{TurnCancel, speech_http::SpeechAuth};
use hex_core::{PolishAttempt, PrivacyShield};
use std::time::{Duration, Instant};

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::GetSpeechConfig => k.store.db.call(|db| {
            let app = settings::load(db)?;
            let config = speech_auth::build_speech_config_view(db, &app)?;
            Ok(R::SpeechConfig { config })
        }),
        Q::ListSttModels => k.store.db.call(|db| {
            let states = speech_auth::list_key_states(db)?;
            Ok(R::SttModelList {
                models: stt_service::list_stt_models(&states),
            })
        }),
        _ => Err(Error::Rpc(ErrorCode::Unsupported)),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::PrepareSpeechCredential { provider } => prepare_credential(k, s, provider),
        C::SaveSpeechConfig { receipt_id, patch } => save_config(k, s, receipt_id, patch),
        C::DeleteSpeechCredential { provider } => delete_credential(k, s, provider),
        C::TestSpeechRoute {
            kind,
            tts_resource_id,
            speaker_id,
        } => test_route(k, s, kind, tts_resource_id, speaker_id),
        C::CancelVoiceSynthesis {
            session_id,
            utterance_seq,
        } => {
            valid(!session_id.trim().is_empty() && session_id.len() <= 128)?;
            let _ = k.voice.tts().cancel(&session_id, utterance_seq.get());
            Ok(A::VoiceSynthesisCancelled {
                session_id,
                utterance_seq,
            })
        }
        C::TranscribeVoice {
            audio_token,
            session_id,
            workspace_scope_id,
            engine_id,
            language_hint,
            ai_polish,
        } => {
            let input = TranscribeInput {
                audio_token,
                session_id,
                workspace_scope_id,
                engine_id,
                language_hint,
                ai_polish,
            };
            transcribe_voice(k, s, input)
        }
        C::CancelVoiceTranscription { audio_token } => {
            valid(!audio_token.trim().is_empty() && audio_token.len() <= 128)?;
            let _ = k.voice.cancel_stt(&audio_token);
            if let Ok(owner) = k.media_owner(s) {
                let _ = k.assets.cancel(owner, &AttachmentToken::new(audio_token));
            }
            Ok(A::VoiceTranscriptionCancelled)
        }
        _ => Err(Error::Rpc(ErrorCode::Unsupported)),
    }
}

fn prepare_credential(k: &Kernel, s: &Session, provider: SpeechCredentialProvider) -> Result<A> {
    let challenge = SpeechCredentialChallenge {
        challenge_id: SpeechChallengeId::new(fresh()),
        credential_receipt_id: CredentialReceiptId::new(fresh()),
        provider,
        keychain_service: KEYCHAIN_SERVICE.into(),
        expires_at_ms: now()?.checked_add(300_000).ok_or(Error::Invalid)?,
    };
    k.enroll_speech(s, &challenge)?;
    Ok(A::SpeechCredentialPrepared { challenge })
}

fn save_config(
    k: &Kernel,
    s: &Session,
    receipt_id: Option<CredentialReceiptId>,
    patch: SpeechConfigPatch,
) -> Result<A> {
    if let Some(cfg) = patch.doubao_config.as_ref() {
        speech_auth::validate_doubao_config(cfg)?;
    }
    let deposited = match receipt_id {
        Some(ref rid) => {
            let (provider, vault_key, fingerprint) = k.take_speech_key(s, rid)?;
            // Fail-closed IAM AK/SK guard immediately upon claiming the deposited Keychain secret.
            let host = k.principal(s)?;
            let raw = match k.vault.read_at(&Host::new(&k.gate, host), vault_key) {
                Ok(raw) => raw,
                Err(Error::KeychainUnavailable) => {
                    k.retire_key(s, vault_key);
                    return Err(Error::KeychainUnavailable);
                }
                Err(_) => {
                    k.retire_key(s, vault_key);
                    return Err(Error::Denied);
                }
            };
            if speech_auth::parse_speech_auth(provider, &raw).is_err() {
                k.retire_key(s, vault_key);
                return Err(Error::Public(
                    ErrorCode::ValidationFailed,
                    "Invalid speech credential (OpenSpeech V3 rejects IAM AK/SK)",
                ));
            }
            Some((provider, vault_key, fingerprint))
        }
        None => None,
    };

    let deposited_key = deposited.as_ref().map(|(_, k, _)| *k);
    let ts = now()?.get();
    let res = k.store.db.write(move |db| {
        let mut previous_key = None;
        if let Some((provider, vault_key, fingerprint)) = deposited {
            previous_key = speech_auth::save_credential(db, provider, vault_key, &fingerprint, ts)?;
        }
        let mut app = settings::load(db)?;
        if let Some(engine) = patch.tts_engine {
            app.speech_output.tts_engine = Some(engine);
        }
        if let Some(doubao) = patch.doubao_config {
            app.speech_output.doubao = doubao;
        }
        if let Some(allow_fb) = patch.allow_local_tts_fallback {
            app.speech_output.allow_local_tts_fallback = allow_fb;
        }
        settings::validate(&app)?;
        settings::save(db, &app)?;
        let config = speech_auth::build_speech_config_view(db, &app)?;
        Ok((config, previous_key))
    });

    match res {
        Ok((config, previous_key)) => {
            if let Some(old) = previous_key {
                k.retire_key(s, old);
            }
            k.changes.notify();
            Ok(A::SpeechConfigSaved { config })
        }
        Err(err) => {
            if let Some(vault_key) = deposited_key {
                k.discard_uncommitted(s, vault_key);
            }
            Err(err)
        }
    }
}

fn delete_credential(k: &Kernel, s: &Session, provider: SpeechCredentialProvider) -> Result<A> {
    let (config, old_key) = k.store.db.write(move |db| {
        let old_key = speech_auth::delete_credential(db, provider)?;
        let app = settings::load(db)?;
        let config = speech_auth::build_speech_config_view(db, &app)?;
        Ok((config, old_key))
    })?;
    if let Some(old) = old_key {
        k.retire_key(s, old);
    }
    k.changes.notify();
    Ok(A::SpeechCredentialDeleted { config })
}

pub(super) fn load_provider_auth(
    k: &Kernel,
    s: &Session,
    provider: SpeechCredentialProvider,
) -> std::result::Result<SpeechAuth, SpeechDiagnosticCode> {
    let vault_key = k
        .store
        .db
        .call(move |db| speech_auth::lookup_vault_key(db, provider))
        .map_err(|_| SpeechDiagnosticCode::UpstreamError)?
        .ok_or(SpeechDiagnosticCode::MissingCredential)?;
    let host = k
        .principal(s)
        .map_err(|_| SpeechDiagnosticCode::AuthRejected)?;
    let bytes = k
        .vault
        .read_at(&Host::new(&k.gate, host), vault_key)
        .map_err(|_| SpeechDiagnosticCode::MissingCredential)?;
    speech_auth::parse_speech_auth(provider, &bytes)
}

fn test_route(
    k: &Kernel,
    s: &Session,
    kind: SpeechRouteTestKind,
    tts_resource_id: Option<DoubaoTtsResourceId>,
    speaker_id: Option<String>,
) -> Result<A> {
    let app = k.store.db.call(|db| settings::load(db))?;
    let auth = match load_provider_auth(k, s, SpeechCredentialProvider::DoubaoSpeech) {
        Ok(auth) => auth,
        Err(code) => {
            return Ok(A::SpeechRouteTested {
                result: SpeechRouteProbeResult {
                    kind,
                    ok: false,
                    diagnostic_code: code,
                    latency_ms: SafeU64::ZERO,
                    summary: Some(format!("Speech credential check failed: {code:?}")),
                },
            });
        }
    };
    let asr = app.speech_output.doubao.asr_resource_id.as_deref();
    let result = match kind {
        SpeechRouteTestKind::Stt => stt_service::probe_stt_route(auth, asr),
        SpeechRouteTestKind::Tts => {
            let db = &app.speech_output.doubao;
            let res_id = tts_resource_id.unwrap_or(db.tts_resource_id);
            let raw = speaker_id.as_deref().or(db.default_speaker_id.as_deref());
            let Some(spk) = speech_auth::resolve_doubao_speaker_id(res_id, raw) else {
                return Ok(A::SpeechRouteTested {
                    result: SpeechRouteProbeResult {
                        kind,
                        ok: false,
                        diagnostic_code: SpeechDiagnosticCode::ResourceSpeakerMismatch,
                        latency_ms: SafeU64::ZERO,
                        summary: Some("speaker_id is required to probe TTS route".into()),
                    },
                });
            };
            tts_service::probe_tts_route(auth, res_id, spk, db.use_sse_fallback)?
        }
    };
    Ok(A::SpeechRouteTested { result })
}

struct TranscribeInput {
    audio_token: String,
    session_id: Option<SessionId>,
    workspace_scope_id: Option<WorkspaceScopeId>,
    engine_id: SttEngineId,
    language_hint: Option<String>,
    ai_polish: bool,
}

fn transcribe_voice(k: &Kernel, s: &Session, input: TranscribeInput) -> Result<A> {
    let TranscribeInput {
        audio_token,
        session_id,
        workspace_scope_id,
        engine_id,
        language_hint,
        ai_polish,
    } = input;
    if let Some(hint) = language_hint.as_deref() {
        valid(is_valid_voice_language_hint(hint))?;
    }
    let app = k.store.db.call(|db| settings::load(db))?;
    stt_service::validate_stt_track(&app.voice, engine_id)?;

    let owner = k.media_owner(s)?;
    let wav_bytes = k.assets.consume_voice_audio(
        owner,
        &AttachmentToken::new(audio_token.clone()),
        session_id.as_ref(),
    )?;

    let Some(provider) = stt_service::provider_for_engine(engine_id) else {
        return Err(Error::Public(
            ErrorCode::BackendUnavailable,
            "Selected local STT runtime is not installed",
        ));
    };
    let auth = load_provider_auth(k, s, provider).map_err(|code| match code {
        SpeechDiagnosticCode::MissingCredential => Error::Public(
            ErrorCode::BackendUnavailable,
            "Speech provider credential is not configured",
        ),
        SpeechDiagnosticCode::IamKeyMisuse => Error::Public(
            ErrorCode::ValidationFailed,
            "OpenSpeech V3 requires X-Api-Key, never IAM AK/SK",
        ),
        _ => Error::Rpc(ErrorCode::Unauthorized),
    })?;

    let shield = workspace_scope_id
        .as_ref()
        .and_then(|scope| k.directory(scope).ok())
        .and_then(|dir| std::fs::File::open(dir).ok())
        .map(|fd| workspace_policy::load_shield_at_dir(&fd))
        .unwrap_or_else(PrivacyShield::absent);

    let cancel = TurnCancel::default();
    k.voice.register_stt(audio_token.clone(), cancel.clone());
    let started = Instant::now();
    let asr = app.speech_output.doubao.asr_resource_id.as_deref();
    let res = stt_service::transcribe_cloud_wav(
        (engine_id, asr),
        auth,
        &wav_bytes,
        language_hint.as_deref().or(Some(&app.voice.language_hint)),
        &app.voice.custom_hotwords,
        Some(&shield),
        &cancel,
    );
    k.voice.finish_stt(&audio_token);

    let (transcript, duration_ms) = res.map_err(|err| match err.code {
        hex_agent::live::speech_http::SpeechDiagnosticCode::Cancelled => Error::Stopped,
        hex_agent::live::speech_http::SpeechDiagnosticCode::Unauthorized => Error::Denied,
        hex_agent::live::speech_http::SpeechDiagnosticCode::RateLimited => {
            Error::Rpc(ErrorCode::QuotaExhausted)
        }
        hex_agent::live::speech_http::SpeechDiagnosticCode::AudioTooLong
        | hex_agent::live::speech_http::SpeechDiagnosticCode::PayloadTooLarge
        | hex_agent::live::speech_http::SpeechDiagnosticCode::InvalidIamCredentials => {
            Error::Invalid
        }
        _ => Error::Exhausted,
    })?;

    let polish_attempt = run_optional_polish(k, ai_polish, &transcript.text);
    let (raw_text, polished_text, used_polish, fallback_reason) =
        stt_service::apply_reversible_polish(&transcript.text, ai_polish, polish_attempt);
    let latency_ms = safe(started.elapsed().as_millis() as u64)?;
    Ok(A::VoiceTranscribed {
        result: VoiceTranscriptionResult {
            raw_text,
            polished_text,
            used_polish,
            fallback_reason,
            engine_id,
            duration_ms: safe(duration_ms)?,
            latency_ms,
        },
    })
}

pub(super) fn transcribe_volatile_for_hiring(
    k: &Kernel,
    s: &Session,
    audio_token: String,
) -> Result<String> {
    let app = k.store.db.call(|db| settings::load(db))?;
    let Some(engine_id) = app.voice.active_engine else {
        return Err(Error::Public(
            ErrorCode::BackendUnavailable,
            "Voice STT engine is not configured",
        ));
    };
    stt_service::validate_stt_track(&app.voice, engine_id)?;
    let input = TranscribeInput {
        audio_token,
        session_id: None,
        workspace_scope_id: None,
        engine_id,
        language_hint: Some(app.voice.language_hint),
        ai_polish: false,
    };
    match transcribe_voice(k, s, input)? {
        A::VoiceTranscribed { result } => Ok(result.raw_text),
        _ => Err(Error::Invalid),
    }
}

pub(super) fn merge_hiring_voice_input(
    k: &Kernel,
    s: &Session,
    text: String,
    voice_audio_token: Option<String>,
) -> Result<String> {
    let mut out = text.trim().to_owned();
    if let Some(tok) = voice_audio_token {
        let spoken = transcribe_volatile_for_hiring(k, s, tok)?;
        let sp = spoken.trim();
        if out.is_empty() {
            out = spoken;
        } else if !sp.is_empty() {
            out.push('\n');
            out.push_str(sp);
        }
    }
    valid(!out.trim().is_empty() && out.len() <= MAX_HIRING_INTERVIEW_TURN_BYTES)?;
    clean(&out)?;
    Ok(out)
}

fn run_optional_polish(k: &Kernel, enabled: bool, raw_text: &str) -> PolishAttempt {
    run_optional_polish_with_providers(&k.providers, enabled, raw_text)
}

fn run_optional_polish_with_providers(
    providers: &turns::providers::Providers,
    enabled: bool,
    raw_text: &str,
) -> PolishAttempt {
    if !enabled || raw_text.trim().is_empty() {
        return PolishAttempt::Skipped;
    }
    let Some(route) =
        providers.pick_internal_route(None, turns::providers::InternalRoutePolicy::HttpOnly)
    else {
        return PolishAttempt::RouteUnavailable;
    };
    let started = Instant::now();
    let prompt = format!(
        "Lightly punctuate and clarify this voice transcript without altering facts or adding \
         information. Return ONLY the polished text:\n\n{raw_text}"
    );
    let timeout = Duration::from_millis(hex_core::VOICE_POLISH_TIMEOUT_MS);
    match turns::live::utility::infer_bounded(
        providers.clone(),
        route.id.clone(),
        prompt,
        timeout,
        None,
    ) {
        Ok(Some(text)) => {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            PolishAttempt::Succeeded { text, elapsed_ms }
        }
        Ok(None) => PolishAttempt::TimedOut,
        Err(_) => PolishAttempt::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{
        Agent, Auth as PlatformAuth, Protocol as PlatformProtocol,
        probe::{ProbeReport, cache_epoch},
        probe_cache::Live,
    };
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    #[test]
    fn voice_keeps_raw_transcript_without_http() -> Result<()> {
        let tmp = tempfile::Builder::new()
            .prefix("hx-d77-voice-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin_dir = home.join(".local/bin");
        for dir in [&home, &home.join(".local"), &bin_dir] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let codex_bin = bin_dir.join("codex");
        let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{"userAgent":"codex-voice"}}\n' "$id" ;;
    *'"method":"thread/start"'*) printf '{"id":%s,"result":{"thread":{"id":"th-voice"}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"th-voice","turnId":"turn-1","delta":"Hello, world!"}}\n'
      printf '{"method":"turn/completed","params":{"threadId":"th-voice","turn":{"id":"turn-1","status":"completed"}}}\n'
      ;;
  esac
done
"#;
        std::fs::write(
            &codex_bin,
            script.replacen(
                "while IFS",
                &format!("touch '{}'/started\nwhile IFS", base.display()),
                1,
            ),
        )?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;
        let id = uuid::Uuid::now_v7();
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let report = ProbeReport {
            legacy_codex: false,
            version: Some("0.177.4".into()),
            auth: PlatformAuth::Authenticated,
            protocol: PlatformProtocol::Cli,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            observed: Instant::now(),
        };
        let mut live = Live::new(inst.clone(), report, cache_epoch());
        live.execution = Some(crate::platform::direct_launch::Execution { home: home.clone() });
        let live = Arc::new(live);
        let ev = live.clone();
        let pin = inst.pin();
        let profile = turns::providers::NativeProfile {
            approved_version: "0.177.4".into(),
            probe: Arc::new(move || {
                require(ev.current())?;
                Ok(turns::providers::NativeEvidence {
                    pin,
                    version: "0.177.4".into(),
                    observed: ev.observed()?,
                    auth: hex_agent::Auth::Authenticated,
                    session_ready: hex_agent::Ready::Ready,
                    protocol: hex_core::ProtocolAxis::Cli,
                })
            }),
            id,
            agent: Agent::Codex,
            pin,
        };
        let dyn_spec = turns::providers::DynamicNative {
            live,
            canonical_path: inst.path().to_path_buf(),
            binary_sha256: inst.binary_sha256(),
            verified_node: None,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            home: Some(home),
        };
        let route = Arc::new(turns::providers::Route::native_dynamic(profile, dyn_spec)?);
        let providers =
            turns::providers::Providers::with_test_routes([9u8; 32], vec![route.clone()])?;
        assert!(matches!(
            turns::live::utility::infer_bounded(
                providers.clone(),
                route.id.clone(),
                "test".into(),
                Duration::from_secs(1),
                None
            ),
            Err(Error::Rpc(ErrorCode::BackendUnavailable))
        ));
        assert!(matches!(
            turns::live::utility::generate_native_draft(
                &providers,
                &route,
                &DraftId::new(fresh()),
                hex_agent::live::DraftKind::Bot,
                "test",
                Duration::from_secs(1),
                &hex_agent::live::TurnCancel::default()
            ),
            Err(Error::Rpc(ErrorCode::BackendUnavailable))
        ));
        let attempt = run_optional_polish_with_providers(&providers, true, "hello world");
        let (raw, polished, used, reason) =
            stt_service::apply_reversible_polish("hello world", true, attempt);
        assert!(!used && reason.is_some());
        assert_eq!(raw, "hello world");
        assert_eq!(polished, None);
        assert!(!base.join("started").exists());
        Ok(())
    }
}
