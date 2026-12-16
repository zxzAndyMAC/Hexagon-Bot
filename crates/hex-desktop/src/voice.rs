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
    Desktop, Result, audio, bridge::Lane, denied, events, invalid, media, unavailable, workspace,
};
use hex_protocol::{
    ClientFrame, CommandRequest, CommandResponse, ErrorCode, MAX_VOICE_DURATION_MS, ProtocolError,
    ServerFrame, SessionId, SttEngineId, VoiceTranscriptionResult, WorkspaceScopeId,
    is_valid_voice_language_hint,
};
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};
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

/// Per-desktop voice runtime tracker binding in-flight transcription tokens to their document page.
#[derive(Default)]
pub struct VoiceState {
    inflight: Mutex<Option<(u64, Zeroizing<String>)>>,
}

impl VoiceState {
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
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    require_microphone_permission().await?;
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let generation = tauri::async_runtime::spawn_blocking(move || audio::start(page))
        .await
        .map_err(|_| unavailable())??;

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
