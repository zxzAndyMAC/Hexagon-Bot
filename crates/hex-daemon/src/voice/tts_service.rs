//! Dedicated non-Tokio blocking TTS worker (`DoubaoTtsStream` thread invariant).
//!
//! `DoubaoTtsStream` owns an internal `current_thread` Tokio `Runtime`; every open,
//! `next_chunk`, `cancel`, and `Drop` executes strictly on a dedicated `std::thread`.
//! Raw 24kHz PCM chunks travel ONLY through `VoiceSynthHub` -> private UDS `SubscribeVoiceSynth`.

use super::{
    VoiceSynthHub,
    speech_auth::{map_agent_diagnostic, map_tts_resource},
};
use crate::{Error, Result};
use hex_agent::live::{
    TurnCancel,
    speech_http::SpeechAuth,
    tts_http::{DoubaoTtsStream, TTS_SAMPLE_RATE_HZ, TtsRequestConfig, TtsStream, TtsStreamMode},
};
use hex_core::SecretRedactor;
use hex_protocol::{
    DoubaoTtsResourceId, MAX_VOICE_SYNTH_PCM_BYTES, SafeU64, SpeechDiagnosticCode,
    SpeechRouteProbeResult, SpeechRouteTestKind, TtsEngineId, TtsStreamState,
    VOICE_SYNTH_BITS_PER_SAMPLE, VOICE_SYNTH_CHANNELS, VoiceSynthChunk,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

struct ActiveUtterance {
    seq: u64,
    cancel: TurnCancel,
}

/// Manages monotonic `utterance_seq`, `< 20ms` cancellation tokens, and dedicated blocking TTS.
pub(crate) struct TtsService {
    next_seq: AtomicU64,
    closed: AtomicBool,
    active: Mutex<HashMap<String, ActiveUtterance>>,
}

impl Default for TtsService {
    fn default() -> Self {
        Self {
            next_seq: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            active: Mutex::new(HashMap::new()),
        }
    }
}

pub(crate) struct CloudTtsJob {
    pub session_id: String,
    pub utterance_seq: SafeU64,
    pub resource_id: DoubaoTtsResourceId,
    pub speaker_id: String,
    pub use_sse_fallback: bool,
    pub speech_rate: i16,
    pub loudness_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<String>,
    pub calm_mode: bool,
    pub allow_local_fallback: bool,
    pub sentences: Vec<String>,
    pub fallback_text: String,
    pub auth: SpeechAuth,
}

impl TtsService {
    pub(crate) fn next_utterance_seq(&self) -> Result<SafeU64> {
        let raw = self.next_seq.fetch_add(1, Ordering::AcqRel);
        SafeU64::new(raw).map_err(|_| Error::Invalid)
    }

    pub(crate) fn cancel(&self, session_id: &str, utterance_seq: u64) -> bool {
        let Ok(mut map) = self.active.lock() else {
            return false;
        };
        if let Some(entry) = map.get(session_id)
            && (utterance_seq == 0 || entry.seq <= utterance_seq)
        {
            entry.cancel.cancel();
            map.remove(session_id);
            return true;
        }
        false
    }

    pub(crate) fn cancel_session(&self, session_id: &str) {
        let _ = self.cancel(session_id, 0);
    }

    pub(crate) fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut map) = self.active.lock() {
            for (_, entry) in map.drain() {
                entry.cancel.cancel();
            }
        }
    }

    /// Spawns a dedicated non-Tokio `std::thread` that exclusively owns, polls, cancels, and
    /// drops `DoubaoTtsStream`, streaming PCM chunks over `hub` and state metadata via `on_state`.
    pub(crate) fn spawn_cloud_synthesis(
        self: &Arc<Self>,
        hub: Arc<VoiceSynthHub>,
        job: CloudTtsJob,
        on_state: Arc<dyn Fn(TtsStreamState) + Send + Sync>,
    ) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        let cancel = TurnCancel::default();
        {
            let mut map = self.active.lock().map_err(|_| Error::Stopped)?;
            if let Some(prev) = map.insert(
                job.session_id.clone(),
                ActiveUtterance {
                    seq: job.utterance_seq.get(),
                    cancel: cancel.clone(),
                },
            ) {
                prev.cancel.cancel();
            }
        }
        let svc = Arc::clone(self);
        thread::Builder::new()
            .name("hex-tts-worker".into())
            .spawn(move || {
                run_blocking_tts_job(&svc, &hub, job, &cancel, &on_state);
            })?;
        Ok(())
    }
}

fn run_blocking_tts_job(
    svc: &TtsService,
    hub: &VoiceSynthHub,
    job: CloudTtsJob,
    cancel: &TurnCancel,
    on_state: &Arc<dyn Fn(TtsStreamState) + Send + Sync>,
) {
    let seq = job.utterance_seq;
    on_state(TtsStreamState::Started {
        utterance_seq: seq,
        engine: TtsEngineId::DoubaoTts3,
    });
    let redactor = SecretRedactor::new();
    let mut chunk_index = 0u32;
    let total_sentences = job.sentences.len();

    for (idx, sentence) in job.sentences.iter().enumerate() {
        if cancel.is_cancelled() || svc.closed.load(Ordering::Acquire) {
            on_state(TtsStreamState::Interrupted { utterance_seq: seq });
            clear_active_slot(svc, &job.session_id, seq.get());
            return;
        }
        let mut cfg = TtsRequestConfig::new(
            map_tts_resource(job.resource_id),
            job.speaker_id.clone(),
            sentence.clone(),
        );
        cfg.mode = if job.use_sse_fallback {
            TtsStreamMode::Sse
        } else {
            TtsStreamMode::Chunked
        };
        cfg.speech_rate = job.speech_rate;
        cfg.loudness_rate = job.loudness_rate;
        cfg.emotion_scale_tenths = job.emotion_scale_tenths;
        cfg.context_texts = job.context_texts.clone();
        cfg.calm_mode = job.calm_mode;

        let mut stream =
            match DoubaoTtsStream::open(cfg, job.auth.clone(), redactor.clone(), cancel) {
                Ok(s) => s,
                Err(err) => {
                    handle_tts_failure(
                        &job,
                        seq,
                        map_agent_diagnostic(err.code),
                        err.message,
                        on_state,
                    );
                    clear_active_slot(svc, &job.session_id, seq.get());
                    return;
                }
            };

        let is_last = idx + 1 == total_sentences;
        let stream_res = loop {
            if cancel.is_cancelled() || svc.closed.load(Ordering::Acquire) {
                stream.cancel();
                drop(stream);
                on_state(TtsStreamState::Interrupted { utterance_seq: seq });
                clear_active_slot(svc, &job.session_id, seq.get());
                return;
            }
            match stream.next_chunk(cancel) {
                Ok(Some(pcm)) => {
                    for slice in pcm.pcm_le16.chunks(MAX_VOICE_SYNTH_PCM_BYTES) {
                        if slice.is_empty() || !slice.len().is_multiple_of(2) {
                            continue;
                        }
                        let wire = VoiceSynthChunk {
                            session_id: job.session_id.clone(),
                            utterance_seq: seq,
                            chunk_index,
                            is_final: false,
                            sample_rate_hz: pcm.sample_rate.clamp(8_000, 48_000),
                            channels: VOICE_SYNTH_CHANNELS,
                            bits_per_sample: VOICE_SYNTH_BITS_PER_SAMPLE,
                            pcm_byte_len: slice.len() as u32,
                            pcm_base64: encode_base64(slice),
                            diagnostic_code: None,
                        };
                        chunk_index = chunk_index.saturating_add(1);
                        let _ = hub.publish(wire);
                    }
                    if pcm.is_final && is_last {
                        break Ok(());
                    }
                }
                Ok(None) => break Ok(()),
                Err(err) => break Err(err),
            }
        };
        // Explicit drop strictly on this dedicated non-Tokio worker thread.
        stream.cancel();
        drop(stream);

        if let Err(err) = stream_res {
            if cancel.is_cancelled() {
                on_state(TtsStreamState::Interrupted { utterance_seq: seq });
            } else {
                handle_tts_failure(
                    &job,
                    seq,
                    map_agent_diagnostic(err.code),
                    err.message,
                    on_state,
                );
            }
            clear_active_slot(svc, &job.session_id, seq.get());
            return;
        }
    }

    let _ = hub.publish(VoiceSynthChunk {
        session_id: job.session_id.clone(),
        utterance_seq: seq,
        chunk_index,
        is_final: true,
        sample_rate_hz: TTS_SAMPLE_RATE_HZ,
        channels: VOICE_SYNTH_CHANNELS,
        bits_per_sample: VOICE_SYNTH_BITS_PER_SAMPLE,
        pcm_byte_len: 0,
        pcm_base64: String::new(),
        diagnostic_code: Some(SpeechDiagnosticCode::Ok),
    });
    on_state(TtsStreamState::Completed { utterance_seq: seq });
    clear_active_slot(svc, &job.session_id, seq.get());
}

fn clear_active_slot(svc: &TtsService, session_id: &str, seq: u64) {
    if let Ok(mut map) = svc.active.lock()
        && map.get(session_id).is_some_and(|e| e.seq == seq)
    {
        map.remove(session_id);
    }
}

fn handle_tts_failure(
    job: &CloudTtsJob,
    seq: SafeU64,
    code: SpeechDiagnosticCode,
    message: String,
    on_state: &Arc<dyn Fn(TtsStreamState) + Send + Sync>,
) {
    if job.allow_local_fallback {
        on_state(TtsStreamState::FallbackLocal {
            utterance_seq: seq,
            reason: format!("{code:?}: {message}"),
            fallback_text: (!job.fallback_text.is_empty()).then(|| job.fallback_text.clone()),
        });
    } else {
        on_state(TtsStreamState::Error {
            utterance_seq: seq,
            code,
            message,
        });
    }
}

/// Probes paired `(tts_resource_id, speaker_id)` on a dedicated non-Tokio `std::thread`.
pub(crate) fn probe_tts_route(
    auth: SpeechAuth,
    resource_id: DoubaoTtsResourceId,
    speaker_id: String,
    use_sse_fallback: bool,
) -> Result<SpeechRouteProbeResult> {
    let started = Instant::now();
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("hex-tts-probe".into())
        .spawn(move || {
            let cancel = TurnCancel::default();
            let mut cfg = TtsRequestConfig::new(map_tts_resource(resource_id), speaker_id, "Hello");
            cfg.mode = if use_sse_fallback {
                TtsStreamMode::Sse
            } else {
                TtsStreamMode::Chunked
            };
            let res = DoubaoTtsStream::open(cfg, auth, SecretRedactor::new(), &cancel).and_then(
                |mut stream| {
                    let chunk = stream.next_chunk(&cancel);
                    stream.cancel();
                    drop(stream);
                    chunk.map(|_| ())
                },
            );
            let _ = tx.send(res);
        })?;
    let latency = SafeU64::new(started.elapsed().as_millis() as u64).unwrap_or(SafeU64::ZERO);
    match rx.recv_timeout(Duration::from_secs(14)) {
        Ok(Ok(())) => Ok(SpeechRouteProbeResult {
            kind: SpeechRouteTestKind::Tts,
            ok: true,
            diagnostic_code: SpeechDiagnosticCode::Ok,
            latency_ms: latency,
            summary: Some("TTS route verified".into()),
        }),
        Ok(Err(err)) => Ok(SpeechRouteProbeResult {
            kind: SpeechRouteTestKind::Tts,
            ok: false,
            diagnostic_code: map_agent_diagnostic(err.code),
            latency_ms: latency,
            summary: Some(err.message),
        }),
        Err(_) => Ok(SpeechRouteProbeResult {
            kind: SpeechRouteTestKind::Tts,
            ok: false,
            diagnostic_code: SpeechDiagnosticCode::NetworkTimeout,
            latency_ms: latency,
            summary: Some("TTS probe timed out".into()),
        }),
    }
}

pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}
