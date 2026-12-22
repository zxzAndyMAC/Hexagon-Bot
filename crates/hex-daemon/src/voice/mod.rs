//! Daemon voice runtime: Keychain speech auth, cloud STT, blocking TTS worker, and bounded
//! private UDS `VoiceSynthChunk` downlink hub (`<= 48 KiB` wire, 0 B PCM in WebView JS).

pub mod speech_auth;
pub mod stt_service;
pub mod tts_service;

use crate::{Error, Result};
use hex_agent::live::{TurnCancel, speech_http::SpeechAuth};
use hex_protocol::{
    AppSettings, SafeU64, SpeechDiagnosticCode, TtsEngineId, TtsStreamState, VoiceSynthChunk,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use tts_service::{CloudTtsJob, TtsService};

pub const MAX_VOICE_SYNTH_CHUNK_WIRE: usize = 48 * 1024;
pub const MAX_LOCAL_FALLBACK_TEXT_BYTES: usize = 4_096;
const SUBSCRIBER_QUEUE_CAP: usize = 64;
const MAX_SYNTH_SUBSCRIBERS: usize = 8;

struct HubInner {
    closed: bool,
    next_id: u64,
    subscribers: Vec<(u64, mpsc::SyncSender<VoiceSynthChunk>)>,
}

/// Bounded fan-out hub feeding private authenticated UDS `SubscribeVoiceSynth` connections.
pub(crate) struct VoiceSynthHub {
    inner: Mutex<HubInner>,
}

impl Default for VoiceSynthHub {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HubInner {
                closed: false,
                next_id: 1,
                subscribers: Vec::new(),
            }),
        }
    }
}

pub(crate) struct VoiceSynthSubscription {
    id: u64,
    hub: Arc<VoiceSynthHub>,
    rx: mpsc::Receiver<VoiceSynthChunk>,
}

impl VoiceSynthSubscription {
    pub(crate) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> std::result::Result<VoiceSynthChunk, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

impl Drop for VoiceSynthSubscription {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.hub.inner.lock() {
            guard.subscribers.retain(|(id, _)| *id != self.id);
        }
    }
}

impl VoiceSynthHub {
    pub(crate) fn subscribe(self: &Arc<Self>) -> Result<VoiceSynthSubscription> {
        let mut guard = self.inner.lock().map_err(|_| Error::Stopped)?;
        if guard.closed || guard.subscribers.len() >= MAX_SYNTH_SUBSCRIBERS {
            return Err(Error::Denied);
        }
        let id = guard.next_id;
        guard.next_id = guard.next_id.saturating_add(1);
        let (tx, rx) = mpsc::sync_channel(SUBSCRIBER_QUEUE_CAP);
        guard.subscribers.push((id, tx));
        Ok(VoiceSynthSubscription {
            id,
            hub: Arc::clone(self),
            rx,
        })
    }

    pub(crate) fn publish(&self, chunk: VoiceSynthChunk) -> usize {
        if !chunk.validate_bounds() {
            return 0;
        }
        let Ok(encoded) = serde_json::to_vec(&chunk) else {
            return 0;
        };
        if encoded.len() > MAX_VOICE_SYNTH_CHUNK_WIRE {
            return 0;
        }
        let Ok(mut guard) = self.inner.lock() else {
            return 0;
        };
        let mut delivered = 0usize;
        guard
            .subscribers
            .retain(|(_, tx)| match tx.try_send(chunk.clone()) {
                Ok(()) => {
                    delivered += 1;
                    true
                }
                // Evict disconnected or stalled subscribers so backpressure never blocks synthesis.
                Err(mpsc::TrySendError::Disconnected(_) | mpsc::TrySendError::Full(_)) => false,
            });
        delivered
    }

    pub(crate) fn shutdown(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.closed = true;
            guard.subscribers.clear();
        }
    }
}

pub(crate) struct UtteranceSpeechSpec {
    pub session_id: String,
    pub utterance_seq: SafeU64,
    pub sentences: Vec<String>,
    pub speech_rate: i16,
    pub loudness_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<String>,
    pub calm_mode: bool,
}

/// Process-local runtime coordinating private UDS TTS downlink and active TTS/STT cancellation.
pub struct VoiceRuntime {
    synth_hub: Arc<VoiceSynthHub>,
    tts: Arc<TtsService>,
    stt_cancels: Mutex<HashMap<String, TurnCancel>>,
}

impl Default for VoiceRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self {
            synth_hub: Arc::new(VoiceSynthHub::default()),
            tts: Arc::new(TtsService::default()),
            stt_cancels: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn synth_hub(&self) -> &Arc<VoiceSynthHub> {
        &self.synth_hub
    }

    pub(crate) fn tts(&self) -> &Arc<TtsService> {
        &self.tts
    }

    pub(crate) fn register_stt(&self, audio_token: String, cancel: TurnCancel) {
        if let Ok(mut map) = self.stt_cancels.lock() {
            map.insert(audio_token, cancel);
        }
    }

    pub(crate) fn finish_stt(&self, audio_token: &str) {
        if let Ok(mut map) = self.stt_cancels.lock() {
            map.remove(audio_token);
        }
    }

    pub(crate) fn cancel_stt(&self, audio_token: &str) -> bool {
        if let Ok(mut map) = self.stt_cancels.lock()
            && let Some(token) = map.remove(audio_token)
        {
            token.cancel();
            return true;
        }
        false
    }

    pub(crate) fn shutdown(&self) {
        self.tts.shutdown();
        self.synth_hub.shutdown();
        if let Ok(mut map) = self.stt_cancels.lock() {
            for (_, token) in map.drain() {
                token.cancel();
            }
        }
    }
}

fn truncate_fallback_text(text: &str) -> String {
    let end = text.floor_char_boundary(text.len().min(MAX_LOCAL_FALLBACK_TEXT_BYTES));
    text[..end].to_owned()
}

/// Dispatches spoken sentence chunks to cloud TTS on a dedicated blocking `std::thread`,
/// or emits an explicit `FallbackLocal` / `Error` state event (never silent fallback).
pub(crate) fn dispatch_utterance_tts(
    tts: &Arc<TtsService>,
    hub: &Arc<VoiceSynthHub>,
    spec: UtteranceSpeechSpec,
    app: &AppSettings,
    tts_auth: Option<SpeechAuth>,
    on_state: Arc<dyn Fn(TtsStreamState) + Send + Sync>,
) {
    if spec.sentences.is_empty() {
        return;
    }
    let fallback_text = truncate_fallback_text(&spec.sentences.join(" "));
    let allow_local = app.speech_output.allow_local_tts_fallback;
    match app.speech_output.tts_engine {
        Some(TtsEngineId::AppleSpeechSynthesizer) => {
            on_state(TtsStreamState::FallbackLocal {
                utterance_seq: spec.utterance_seq,
                reason: "local_apple_speech_selected".into(),
                fallback_text: Some(fallback_text),
            });
            return;
        }
        Some(TtsEngineId::OpenAiTts | TtsEngineId::ElevenLabs) => {
            if allow_local {
                on_state(TtsStreamState::FallbackLocal {
                    utterance_seq: spec.utterance_seq,
                    reason: "cloud_tts_engine_unsupported".into(),
                    fallback_text: Some(fallback_text),
                });
            } else {
                on_state(TtsStreamState::Error {
                    utterance_seq: spec.utterance_seq,
                    code: SpeechDiagnosticCode::UnsupportedPlatform,
                    message: "Selected cloud TTS engine is not supported on this build".into(),
                });
            }
            return;
        }
        None | Some(TtsEngineId::DoubaoTts3) => {}
    }
    let db = &app.speech_output.doubao;
    let speaker = speech_auth::resolve_doubao_speaker_id(
        db.tts_resource_id,
        db.default_speaker_id.as_deref(),
    );
    match (tts_auth, speaker) {
        (Some(auth), Some(speaker_id)) => {
            let job = CloudTtsJob {
                session_id: spec.session_id,
                utterance_seq: spec.utterance_seq,
                resource_id: db.tts_resource_id,
                speaker_id,
                use_sse_fallback: db.use_sse_fallback,
                speech_rate: spec.speech_rate,
                loudness_rate: spec.loudness_rate,
                emotion_scale_tenths: spec.emotion_scale_tenths,
                context_texts: spec.context_texts,
                calm_mode: spec.calm_mode,
                allow_local_fallback: allow_local,
                sentences: spec.sentences,
                fallback_text,
                auth,
            };
            let _ = tts.spawn_cloud_synthesis(Arc::clone(hub), job, None, on_state);
        }
        _ if allow_local => on_state(TtsStreamState::FallbackLocal {
            utterance_seq: spec.utterance_seq,
            reason: "cloud_tts_unconfigured".into(),
            fallback_text: Some(fallback_text),
        }),
        _ => on_state(TtsStreamState::Error {
            utterance_seq: spec.utterance_seq,
            code: SpeechDiagnosticCode::MissingCredential,
            message: "Cloud TTS credential or speaker_id is not configured".into(),
        }),
    }
}

/// Splits reply text into sanitized spoken sentence chunks using `hex_core::SentenceChunker`.
pub(crate) fn chunk_reply_for_speech(reply_text: &str) -> Vec<String> {
    let has_han = reply_text
        .chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}'));
    let lang = if has_han {
        hex_core::speech_chunker::SpeechLanguage::Chinese
    } else {
        hex_core::speech_chunker::SpeechLanguage::English
    };
    let mut chunker = hex_core::speech_chunker::SentenceChunker::new(lang);
    let Some(seq) = chunker.begin() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    chunker.push(seq, reply_text, |chunk| out.push(chunk.to_owned()));
    chunker.flush(seq, |chunk| out.push(chunk.to_owned()));
    out
}

/// Convenience helper for interview replies: chunks speech text and routes through `dispatch_utterance_tts`.
pub(crate) fn speak_interview_reply(
    voice: &VoiceRuntime,
    meta: (String, SafeU64, crate::hiring::interview::InterviewTtsStyle),
    reply: &str,
    cfg: (&AppSettings, Option<SpeechAuth>),
    on_state: impl Fn(TtsStreamState) + Send + Sync + 'static,
) {
    let (session_id, utterance_seq, style) = meta;
    dispatch_utterance_tts(
        voice.tts(),
        voice.synth_hub(),
        UtteranceSpeechSpec {
            session_id,
            utterance_seq,
            sentences: chunk_reply_for_speech(reply),
            speech_rate: style.speech_rate,
            loudness_rate: style.loudness_rate,
            emotion_scale_tenths: style.emotion_scale_tenths,
            context_texts: style.context_texts,
            calm_mode: style.calm_mode,
        },
        cfg.0,
        cfg.1,
        Arc::new(on_state),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex_agent::live::speech_http::SpeechSecret;

    #[test]
    fn non_doubao_tts_engines_never_misroute_and_fallback_truncates_utf8_at_4096() -> Result<()> {
        let rt = VoiceRuntime::new();
        let secret =
            SpeechSecret::new("w35-test-key-0123456789".into()).map_err(|_| Error::Invalid)?;
        let auth = SpeechAuth::ApiKey(secret);
        let long_zh = "你好世界。".repeat(450);
        assert!(long_zh.len() > MAX_LOCAL_FALLBACK_TEXT_BYTES);

        let run_case = |engine: TtsEngineId, allow_local: bool| -> Vec<TtsStreamState> {
            let mut app = AppSettings::default();
            app.speech_output.tts_engine = Some(engine);
            app.speech_output.allow_local_tts_fallback = allow_local;
            app.speech_output.doubao.default_speaker_id = Some("spk_test".into());
            let events: Arc<Mutex<Vec<TtsStreamState>>> = Arc::new(Mutex::new(Vec::new()));
            let ev_c = Arc::clone(&events);
            dispatch_utterance_tts(
                rt.tts(),
                rt.synth_hub(),
                UtteranceSpeechSpec {
                    session_id: "s-tts-guard".into(),
                    utterance_seq: SafeU64::from_u32(1),
                    sentences: vec![long_zh.clone()],
                    speech_rate: 0,
                    loudness_rate: 0,
                    emotion_scale_tenths: 10,
                    context_texts: vec![],
                    calm_mode: false,
                },
                &app,
                Some(auth.clone()),
                Arc::new(move |st| {
                    if let Ok(mut g) = ev_c.lock() {
                        g.push(st);
                    }
                }),
            );
            events.lock().map(|g| g.clone()).unwrap_or_default()
        };

        let openai_err = run_case(TtsEngineId::OpenAiTts, false);
        assert!(matches!(
            openai_err.as_slice(),
            [TtsStreamState::Error {
                code: SpeechDiagnosticCode::UnsupportedPlatform,
                ..
            }]
        ));
        let eleven_fb = run_case(TtsEngineId::ElevenLabs, true);
        assert!(matches!(
            eleven_fb.as_slice(),
            [TtsStreamState::FallbackLocal { reason, fallback_text: Some(txt), .. }]
                if reason == "cloud_tts_engine_unsupported"
                    && !txt.is_empty()
                    && txt.len() <= MAX_LOCAL_FALLBACK_TEXT_BYTES
        ));
        let apple_fb = run_case(TtsEngineId::AppleSpeechSynthesizer, true);
        assert!(matches!(
            apple_fb.as_slice(),
            [TtsStreamState::FallbackLocal { fallback_text: Some(txt), .. }]
                if !txt.is_empty() && txt.len() <= MAX_LOCAL_FALLBACK_TEXT_BYTES
        ));
        Ok(())
    }
}
