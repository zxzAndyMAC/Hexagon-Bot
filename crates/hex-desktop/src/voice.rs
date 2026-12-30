//! Zero-JS-audio native voice capture & transcription orchestration (`W34B §1.1`).
//!
//! Security boundary:
//! - Raw PCM/WAV audio bytes NEVER cross the WebView JS bridge.
//! - Microphone permission is verified fail-closed via `HexagonPermissions::status(Microphone, false)`
//!   off the main thread before opening CoreAudio.
//! - Stop/cancel immediately destroys OS capture handles and wipes buffers (`0 B`), staging WAV
//!   directly over the authenticated private UDS `VoiceAudio` channel to obtain a single-use
//!   `audio_token`, then dispatching `CommandRequest::TranscribeVoice` on the 30s `execution()` lane.

use crate::{
    Desktop, Result, audio, bridge::Lane, denied, events, invalid, media, speech_out, unavailable,
    workspace,
};
use hex_protocol::{
    ClientFrame, CommandRequest, CommandResponse, ErrorCode, MAX_VOICE_DURATION_MS,
    MAX_VOICE_TTS_EVENT_BYTES, ProtocolError, SafeU64, ServerFrame, SessionId,
    SpeechDiagnosticCode, SttEngineId, VoiceTranscriptionResult, WorkspaceScopeId,
    is_valid_voice_language_hint,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindow};
use zeroize::Zeroizing;

/// Event payload pushed every 50ms to the trusted main window on `hex://voice-level`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct VoiceLevelEvent {
    pub rms: u8,
    pub elapsed_ms: u64,
}

/// Acknowledgement returned by `hex_voice_start_capture`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct VoiceCaptureStarted {
    pub started: bool,
    pub sample_rate_hz: u32,
    pub max_duration_ms: u64,
}

/// Request arguments for `hex_voice_stop_and_transcribe`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopAndTranscribeArgs {
    #[serde(default, alias = "session_id")]
    pub session_id: Option<SessionId>,
    #[serde(default, alias = "workspace_scope_id")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(alias = "engine_id")]
    pub engine_id: SttEngineId,
    #[serde(default, alias = "language_hint")]
    pub language_hint: Option<String>,
    #[serde(default, alias = "ai_polish")]
    pub ai_polish: bool,
}

impl StopAndTranscribeArgs {
    pub(crate) fn validate(&self) -> Result<()> {
        let session_ok = self
            .session_id
            .as_ref()
            .is_none_or(|s| crate::v3::id(s.as_str()) && s.as_str().len() <= 128);
        let scope_ok = self
            .workspace_scope_id
            .as_ref()
            .is_none_or(|w| crate::v3::id(w.as_str()) && w.as_str().len() <= 128);
        let lang_ok = self
            .language_hint
            .as_deref()
            .is_none_or(is_valid_voice_language_hint);
        if !session_ok || !scope_ok || !lang_ok {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Request arguments for `hex_voice_barge_in_interrupt`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BargeInInterruptArgs {
    #[serde(alias = "session_id")]
    pub session_id: String,
    #[serde(alias = "utterance_seq")]
    pub utterance_seq: SafeU64,
}

impl BargeInInterruptArgs {
    pub(crate) fn validate(&self) -> Result<()> {
        if !crate::v3::id(&self.session_id) || self.session_id.len() > 128 {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Immediate local acknowledgement returned by `hex_voice_barge_in_interrupt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BargeInInterruptAck {
    pub interrupted: bool,
    pub session_id: String,
    pub utterance_seq: SafeU64,
}

/// Playback phase reported on `hex://voice-tts-state` (`< 256 B` metadata only, 0 B PCM).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTtsPlaybackState {
    Idle,
    Playing,
    Interrupted,
    Completed,
    FallbackLocal,
    Error,
}

/// Compact metadata event pushed to WebView on `hex://voice-tts-state` (`< 256 B`, 0 B PCM).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VoiceTtsStateEvent {
    pub session_id: String,
    pub utterance_seq: SafeU64,
    pub state: VoiceTtsPlaybackState,
    pub speaking: bool,
    pub buffered_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_code: Option<SpeechDiagnosticCode>,
}

impl VoiceTtsStateEvent {
    pub(crate) fn validated(
        session_id: &str,
        utterance_seq: SafeU64,
        state: VoiceTtsPlaybackState,
        speaking: bool,
        buffered_ms: u32,
        diagnostic_code: Option<SpeechDiagnosticCode>,
    ) -> Result<Self> {
        let ev = Self {
            session_id: session_id.to_owned(),
            utterance_seq,
            state,
            speaking,
            buffered_ms,
            diagnostic_code,
        };
        ev.validate_wire_budget().map(|()| ev)
    }

    pub fn validate_wire_budget(&self) -> Result<()> {
        let len = serde_json::to_vec(self).map_err(|_| invalid())?.len();
        (len < MAX_VOICE_TTS_EVENT_BYTES)
            .then_some(())
            .ok_or_else(invalid)
    }
}

const AUTO_BARGE_IN_RMS_THRESHOLD: u8 = 42;

struct DownlinkSlot {
    key: (u64, u64),
    generation: u64,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Default)]
struct DownlinkTracker {
    next_generation: u64,
    active: Option<DownlinkSlot>,
}

/// Per-desktop voice runtime tracker binding in-flight transcription tokens and the single-instance
/// private UDS TTS downlink pump to their document page and peer epoch.
#[derive(Default)]
pub struct VoiceState {
    inflight: Mutex<Option<(u64, Zeroizing<String>)>>,
    downlink: Mutex<DownlinkTracker>,
}

impl VoiceState {
    pub(crate) fn try_acquire_downlink(
        &self,
        page: u64,
        peer_epoch: u64,
    ) -> Option<(u64, tokio::sync::oneshot::Receiver<()>)> {
        let mut guard = match self.downlink.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard
            .active
            .as_ref()
            .is_some_and(|slot| slot.key == (page, peer_epoch))
        {
            return None;
        }
        if let Some(mut old) = guard.active.take()
            && let Some(tx) = old.cancel.take()
        {
            let _ = tx.send(());
        }
        guard.next_generation = guard.next_generation.saturating_add(1);
        let generation = guard.next_generation;
        let (tx, rx) = tokio::sync::oneshot::channel();
        guard.active = Some(DownlinkSlot {
            key: (page, peer_epoch),
            generation,
            cancel: Some(tx),
        });
        Some((generation, rx))
    }

    pub(crate) fn release_downlink(&self, generation: u64) {
        let mut guard = match self.downlink.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard
            .active
            .as_ref()
            .is_some_and(|slot| slot.generation == generation)
        {
            guard.active = None;
        }
    }

    pub(crate) fn stop_downlink(&self) {
        let mut guard = match self.downlink.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(mut old) = guard.active.take()
            && let Some(tx) = old.cancel.take()
        {
            let _ = tx.send(());
        }
    }

    #[cfg(test)]
    pub(crate) fn active_downlink_key(&self) -> Option<(u64, u64)> {
        let guard = match self.downlink.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.active.as_ref().map(|slot| slot.key)
    }

    pub(crate) fn set_inflight(&self, page: u64, token: &str) {
        let mut guard = match self.inflight.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = Some((page, Zeroizing::new(token.to_owned())));
    }

    pub(crate) fn clear_inflight_matching(&self, page: u64, token: &str) {
        let mut guard = match self.inflight.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard
            .as_ref()
            .is_some_and(|(p, t)| *p == page && t.as_str() == token)
        {
            *guard = None;
        }
    }

    pub(crate) fn take_inflight(&self, page: u64) -> Option<String> {
        let mut guard = match self.inflight.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.as_ref() {
            Some((p, _)) if *p == page => guard.take().map(|(_, t)| t.as_str().to_owned()),
            _ => None,
        }
    }

    pub(crate) fn clear_inflight(&self) {
        let mut guard = match self.inflight.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = None;
    }
}

async fn require_microphone_permission() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let granted = tauri::async_runtime::spawn_blocking(crate::permissions::microphone_granted)
            .await
            .map_err(|_| unavailable())?;
        if !granted {
            return Err(ProtocolError::new(
                ErrorCode::Unauthorized,
                "Microphone permission is required for voice input",
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(ProtocolError::new(
            ErrorCode::Unsupported,
            "Native microphone capture is supported on macOS only",
        ))
    }
}

pub async fn start_capture(view: WebviewWindow, page: u64) -> Result<VoiceCaptureStarted> {
    start_capture_with_mode(view, page, audio::CaptureMode::PushToTalk).await
}

pub async fn start_interview_capture(
    view: WebviewWindow,
    page: u64,
) -> Result<VoiceCaptureStarted> {
    start_capture_with_mode(view, page, audio::CaptureMode::FullDuplexInterview).await
}

async fn start_capture_with_mode(
    view: WebviewWindow,
    page: u64,
    mode: audio::CaptureMode,
) -> Result<VoiceCaptureStarted> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    require_microphone_permission().await?;
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let generation = tauri::async_runtime::spawn_blocking(move || match mode {
        audio::CaptureMode::PushToTalk => audio::start(page),
        audio::CaptureMode::FullDuplexInterview => audio::start_with_mode(page, mode),
    })
    .await
    .map_err(|_| unavailable())??;

    // In FullDuplexInterview mode, ensure the single-instance private authenticated UDS
    // VoiceSynthChunk downlink pump is attached directly to native speech_out (0 B PCM in JS).
    if mode == audio::CaptureMode::FullDuplexInterview
        && let Ok(peer) = state.host.current()
        && peer.live()
    {
        ensure_tts_downlink(view.clone(), page, peer);
    }

    // 50ms throttled level emitter bounded strictly to `(page, generation)` and 5-min hard cap.
    let meter_window = view.clone();
    drop(tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let state = meter_window.state::<Desktop>();
            if state.page() != page || !workspace::valid_document(&meter_window, &state, page) {
                let _ = tauri::async_runtime::spawn_blocking(audio::stop_all).await;
                break;
            }
            let Some(sample) = audio::poll(page, generation) else {
                break;
            };
            if let Ok(audience) = state.listeners.audience(page, events::VOICE_LEVEL) {
                let payload = VoiceLevelEvent {
                    rms: sample.rms,
                    elapsed_ms: sample.elapsed_ms,
                };
                let _ = state
                    .listeners
                    .emit(&meter_window, page, &audience, &payload);
            }
            if sample.mode == audio::CaptureMode::FullDuplexInterview
                && sample.active
                && sample.rms >= AUTO_BARGE_IN_RMS_THRESHOLD
                && let Some(tts_event) = speech_out::global().auto_barge_in(Instant::now())
            {
                emit_tts_state(&meter_window, page, &tts_event);
                forward_cancel_synthesis(&state, tts_event.session_id, tts_event.utterance_seq)
                    .await;
            }
            if sample.cap_reached || sample.elapsed_ms >= MAX_VOICE_DURATION_MS {
                if sample.pcm_bytes == 0 {
                    let _ = tauri::async_runtime::spawn_blocking(audio::stop_all).await;
                } else {
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        audio::stop_hardware_at_cap(page, generation);
                    })
                    .await;
                }
                break;
            }
            if !sample.active {
                break;
            }
        }
    }));

    Ok(VoiceCaptureStarted {
        started: true,
        sample_rate_hz: audio::SAMPLE_RATE_HZ,
        max_duration_ms: MAX_VOICE_DURATION_MS,
    })
}

#[derive(Serialize)]
enum DownlinkControl {
    SubscribeVoiceSynth,
}

struct ReaperDropGuard(u64);
impl Drop for ReaperDropGuard {
    fn drop(&mut self) {
        speech_out::global().release_reaper(self.0);
    }
}

pub(crate) fn spawn_idle_reaper_if_needed(window: WebviewWindow, page: u64) {
    let Some(generation) = speech_out::global().try_claim_reaper() else {
        return;
    };
    drop(tauri::async_runtime::spawn(async move {
        let _guard = ReaperDropGuard(generation);
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            match speech_out::global().reap_step(generation, Instant::now()) {
                speech_out::ReapStep::Continue => {}
                speech_out::ReapStep::Exit(ev) => {
                    if let Some(ev) = ev {
                        emit_tts_state(&window, page, &ev);
                    }
                    break;
                }
            }
        }
    }));
}

pub(crate) fn ensure_tts_downlink(
    window: WebviewWindow,
    page: u64,
    peer: std::sync::Arc<crate::wire::Peer>,
) {
    let state = window.state::<Desktop>();
    let Some((generation, cancel_rx)) = state.voice.try_acquire_downlink(page, peer.epoch.get())
    else {
        return;
    };
    drop(tauri::async_runtime::spawn(async move {
        run_tts_downlink(window, page, peer, generation, cancel_rx).await;
    }));
}

async fn run_tts_downlink(
    window: WebviewWindow,
    page: u64,
    peer: std::sync::Arc<crate::wire::Peer>,
    generation: u64,
    mut cancel_rx: tokio::sync::oneshot::Receiver<()>,
) {
    let pump = async {
        let Ok(_socket) = peer.links.reserve_socket() else {
            return;
        };
        let Ok(mut io) = peer.connect().await else {
            return;
        };
        if peer
            .send_value(&io, &DownlinkControl::SubscribeVoiceSynth)
            .await
            .is_err()
        {
            return;
        }
        while peer.live() {
            let state = window.state::<Desktop>();
            if state.page() != page || !workspace::valid_document(&window, &state, page) {
                break;
            }
            let raw = tokio::select! {
                _ = &mut cancel_rx => break,
                res = crate::wire::read(&mut io) => match res {
                    Ok(raw) => raw,
                    Err(_) => break,
                },
            };
            if let Ok(chunk) = crate::wire::decode_voice_synth_chunk(&raw)
                && let Ok(Some(ev)) = speech_out::global().ingest_chunk(&chunk, Instant::now())
            {
                emit_tts_state(&window, page, &ev);
                spawn_idle_reaper_if_needed(window.clone(), page);
            }
        }
    };
    pump.await;
    window.state::<Desktop>().voice.release_downlink(generation);
}

pub(crate) fn emit_tts_state(
    window: &WebviewWindow,
    page: u64,
    event: &speech_out::VoiceTtsStateEvent,
) {
    if event.validate_wire_budget().is_err() {
        return;
    }
    let state = window.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(window, &state, page) {
        return;
    }
    if let Ok(audience) = state.listeners.audience(page, events::VOICE_TTS_STATE) {
        let _ = state.listeners.emit(window, page, &audience, event);
    }
}

async fn forward_cancel_synthesis(state: &Desktop, session_id: String, utterance_seq: SafeU64) {
    if let Ok(peer) = state.host.current()
        && peer.live()
    {
        let frame = ClientFrame::Command {
            request_id: uuid::Uuid::now_v7().to_string().into(),
            command: CommandRequest::CancelVoiceSynthesis {
                session_id,
                utterance_seq,
            },
        };
        if let Ok(_hold) = state.permit(&frame) {
            let _ = Lane::Command.call(&peer, &frame).await;
        }
    }
}

pub async fn barge_in_interrupt(
    view: WebviewWindow,
    page: u64,
    args: BargeInInterruptArgs,
) -> Result<BargeInInterruptAck> {
    args.validate()?;
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let sid = args.session_id.clone();
    let seq = args.utterance_seq.get();
    let event = tauri::async_runtime::spawn_blocking(move || {
        speech_out::global().interrupt(&sid, seq, true, Instant::now())
    })
    .await
    .map_err(|_| unavailable())??;
    if let Some(ev) = event {
        emit_tts_state(&view, page, &ev);
    }
    forward_cancel_synthesis(&state, args.session_id.clone(), args.utterance_seq).await;
    Ok(BargeInInterruptAck {
        interrupted: true,
        session_id: args.session_id,
        utterance_seq: args.utterance_seq,
    })
}

pub async fn stop_and_transcribe(
    view: WebviewWindow,
    page: u64,
    args: StopAndTranscribeArgs,
) -> Result<VoiceTranscriptionResult> {
    args.validate()?;
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        let _ = tauri::async_runtime::spawn_blocking(audio::stop_all).await;
        return Err(denied());
    }

    let wav = tauri::async_runtime::spawn_blocking(move || audio::stop_and_take_wav(page))
        .await
        .map_err(|_| unavailable())??;

    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }

    let peer = state.host.bound().await?;
    let audio_token = media::stage_voice_audio(&peer, args.session_id.as_ref(), wav, &|| {
        state.page() == page && peer.live()
    })
    .await?;

    state.voice.set_inflight(page, &audio_token);
    let tracked_token = audio_token.clone();

    let frame = ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command: CommandRequest::TranscribeVoice {
            audio_token,
            session_id: args.session_id,
            workspace_scope_id: args.workspace_scope_id,
            engine_id: args.engine_id,
            language_hint: args.language_hint,
            ai_polish: args.ai_polish,
        },
    };
    let reply = async {
        let _hold = state.permit(&frame)?;
        Lane::Command
            .authorized(&peer, &frame, None, &|| state.page() == page && peer.live())
            .await
    }
    .await;

    state.voice.clear_inflight_matching(page, &tracked_token);

    match reply? {
        ServerFrame::CommandAck {
            result: CommandResponse::VoiceTranscribed { result },
            ..
        } => Ok(result),
        ServerFrame::Error { error, .. } => Err(error),
        _ => Err(invalid()),
    }
}

pub async fn cancel_capture(view: WebviewWindow, page: u64) -> Result<()> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        let _ = tauri::async_runtime::spawn_blocking(audio::stop_all).await;
        state.voice.clear_inflight();
        return Err(denied());
    }
    let _ = tauri::async_runtime::spawn_blocking(audio::stop_all).await;
    if let Some(audio_token) = state.voice.take_inflight(page)
        && let Ok(peer) = state.host.current()
        && peer.live()
    {
        let frame = ClientFrame::Command {
            request_id: uuid::Uuid::now_v7().to_string().into(),
            command: CommandRequest::CancelVoiceTranscription { audio_token },
        };
        if let Ok(_hold) = state.permit(&frame) {
            let _ = Lane::Command.call(&peer, &frame).await;
        }
    }
    Ok(())
}
