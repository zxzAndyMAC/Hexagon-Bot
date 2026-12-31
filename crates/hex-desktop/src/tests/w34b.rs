//! Wave 3.4B desktop unit tests: dual-track voice STT & Active Runs channel buckets,
//! validation, RPC pairing, stream matching, tray projection, offline `audio.rs` WAV/5-min/0-B/
//! concurrency invariants, `VoiceAudio` UDS staging, `rfd` artifact export atomic 0600 write,
//! `https://` external URL validator, and `tauri.conf.json` / `Entitlements.plist` invariants.

use super::*;
use crate::{
    audio::{
        AudioBackend, AudioController, BITS_PER_SAMPLE, BYTES_PER_SEC, CHANNELS, MAX_DURATION_MS,
        MAX_PCM_BYTES, SAMPLE_RATE_HZ, WAV_HEADER_BYTES, encode_wav, pcm_duration_ms,
    },
    invoke::{
        ArtifactExportEncoding, ArtifactExportKind, ExportArtifactArgs, MAX_EXPORT_ARTIFACT_BYTES,
        prepare_export_payload, sanitize_export_filename, validate_external_https_url,
        write_artifact_atomic_0600,
    },
};
use hex_protocol::*;
use sha2::Digest;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::io::AsyncWriteExt;
use zeroize::Zeroizing;

fn v7_sid() -> SessionId {
    SessionId::new(uuid::Uuid::now_v7().to_string())
}

fn qf(query: QueryRequest) -> ClientFrame {
    ClientFrame::Query {
        request_id: RequestId::new("req-w34b-q"),
        query,
    }
}

fn cf(command: CommandRequest) -> ClientFrame {
    ClientFrame::Command {
        request_id: RequestId::new("req-w34b-c"),
        command,
    }
}

fn sample_model(phase: SttModelDownloadPhase) -> SttModelStatus {
    SttModelStatus {
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        display_name: "SenseVoice Small (Local)".into(),
        approx_bytes: SafeU64::from_u32(240_000_000),
        phase,
        worker_warm: false,
        idle_unload_in_secs: Some(60),
        available_on_host: true,
    }
}

fn sample_run(tool: Option<&str>) -> ActiveRunEntry {
    ActiveRunEntry {
        session_id: v7_sid(),
        turn_id: TurnId::new(uuid::Uuid::now_v7().to_string()),
        bot_id: BotId::new(uuid::Uuid::now_v7().to_string()),
        group_id: None,
        group_task_id: None,
        session_title: "Refactor Voice Pipeline".into(),
        current_tool_name: tool.map(str::to_owned),
        phase: ActiveRunPhase::ToolExecuting,
        started_at_ms: SafeU64::from_u32(1_000),
        updated_at_ms: SafeU64::from_u32(2_000),
        ttft_ms: None,
    }
}

#[test]
fn w34b_channel_buckets_and_reply_budgets() {
    // 10s read/control bucket (MUST NOT enter execution()).
    let fast_frames = vec![
        qf(QueryRequest::ListSttModels),
        qf(QueryRequest::ListActiveRuns),
        cf(CommandRequest::StartSttModelDownload {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        }),
        cf(CommandRequest::CancelSttModelDownload {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        }),
        cf(CommandRequest::DeleteSttModel {
            engine_id: SttEngineId::WhisperLargeV3TurboLocal,
        }),
        cf(CommandRequest::CancelVoiceTranscription {
            audio_token: "voice_tok_01".into(),
        }),
    ];
    for frame in &fast_frames {
        assert!(
            !bridge::execution(frame),
            "expected fast read/control bucket for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), wire::LIMIT);
    }

    // 30s execution() bucket: ONLY TranscribeVoice.
    let transcribe = cf(CommandRequest::TranscribeVoice {
        audio_token: "voice_tok_01".into(),
        session_id: Some(v7_sid()),
        workspace_scope_id: None,
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        language_hint: Some("zh-CN".into()),
        ai_polish: true,
    });
    assert!(bridge::execution(&transcribe));
    assert_eq!(bridge::reply_budget(&transcribe), Duration::from_secs(30));
}

#[test]
fn w34b_validation_and_rpc_pairing() {
    // Valid VoiceSettings passes, invalid hotwords / language_hint fail closed.
    let valid_voice = VoiceSettings {
        enabled_track: Some(VoiceTrack::Local),
        active_engine: Some(SttEngineId::SenseVoiceSmallLocal),
        language_hint: "zh-CN".into(),
        custom_hotwords: (0..MAX_VOICE_CUSTOM_HOTWORDS)
            .map(|i| format!("term-{i}"))
            .collect(),
        ai_polish_enabled: true,
    };
    let valid_patch = CommandRequest::UpdateAppSettings {
        patch: AppSettingsPatch {
            voice: Some(valid_voice.clone()),
            ..Default::default()
        },
        host_approval_receipt_id: None,
    };
    assert!(Lane::Command.validate(&cf(valid_patch.clone())).is_ok());

    let too_many_hotwords = VoiceSettings {
        custom_hotwords: (0..=MAX_VOICE_CUSTOM_HOTWORDS)
            .map(|i| format!("term-{i}"))
            .collect(),
        ..valid_voice.clone()
    };
    let bad_lang = VoiceSettings {
        language_hint: "klingon".into(),
        ..valid_voice.clone()
    };
    let blank_hotword = VoiceSettings {
        custom_hotwords: vec!["   ".into()],
        ..valid_voice.clone()
    };
    let ctrl_hotword = VoiceSettings {
        custom_hotwords: vec!["ok\nbad".into()],
        ..valid_voice.clone()
    };
    let long_hotword = VoiceSettings {
        custom_hotwords: vec!["a".repeat(MAX_VOICE_HOTWORD_BYTES + 1)],
        ..valid_voice.clone()
    };
    for bad in [
        too_many_hotwords,
        bad_lang,
        blank_hotword,
        ctrl_hotword,
        long_hotword,
    ] {
        let cmd = CommandRequest::UpdateAppSettings {
            patch: AppSettingsPatch {
                voice: Some(bad),
                ..Default::default()
            },
            host_approval_receipt_id: None,
        };
        assert!(Lane::Command.validate(&cf(cmd)).is_err());
    }

    // Audio token & TranscribeVoice validation.
    for bad_token in ["", " ", "tok/slash", "tok\nline", &"x".repeat(257)] {
        assert!(
            Lane::Command
                .validate(&cf(CommandRequest::TranscribeVoice {
                    audio_token: bad_token.into(),
                    session_id: None,
                    workspace_scope_id: None,
                    engine_id: SttEngineId::GroqWhisperTurbo,
                    language_hint: Some("en".into()),
                    ai_polish: false,
                }))
                .is_err()
        );
        assert!(
            Lane::Command
                .validate(&cf(CommandRequest::CancelVoiceTranscription {
                    audio_token: bad_token.into(),
                }))
                .is_err()
        );
    }
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::TranscribeVoice {
                audio_token: "tok_ok-1".into(),
                session_id: None,
                workspace_scope_id: None,
                engine_id: SttEngineId::GroqWhisperTurbo,
                language_hint: Some("invalid-lang".into()),
                ai_polish: false,
            }))
            .is_err()
    );

    // RPC pairing checks.
    assert!(rpc::query(
        &QueryRequest::ListSttModels,
        &QueryResponse::SttModelList {
            models: vec![sample_model(SttModelDownloadPhase::Downloading {
                downloaded_bytes: SafeU64::from_u32(100),
                total_bytes: Some(SafeU64::from_u32(200)),
            })],
        }
    ));
    assert!(!rpc::query(
        &QueryRequest::ListSttModels,
        &QueryResponse::SttModelList {
            models: vec![sample_model(SttModelDownloadPhase::Downloading {
                downloaded_bytes: SafeU64::from_u32(300),
                total_bytes: Some(SafeU64::from_u32(200)),
            })],
        }
    ));

    let run = sample_run(Some("run_shell"));
    assert!(rpc::query(
        &QueryRequest::ListActiveRuns,
        &QueryResponse::ActiveRunList {
            runs: vec![run.clone()],
            snapshot_at_ms: SafeU64::from_u32(2_500),
        }
    ));
    let mut bad_run = run.clone();
    bad_run.updated_at_ms = SafeU64::from_u32(500);
    assert!(!rpc::query(
        &QueryRequest::ListActiveRuns,
        &QueryResponse::ActiveRunList {
            runs: vec![bad_run],
            snapshot_at_ms: SafeU64::from_u32(2_500),
        }
    ));

    assert!(rpc::command(
        &CommandRequest::StartSttModelDownload {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        },
        &CommandResponse::SttModelDownloadStarted {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        }
    ));
    assert!(!rpc::command(
        &CommandRequest::StartSttModelDownload {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        },
        &CommandResponse::SttModelDownloadStarted {
            engine_id: SttEngineId::BailianAsr,
        }
    ));

    let good_result = VoiceTranscriptionResult {
        raw_text: "hello".into(),
        polished_text: Some("Hello.".into()),
        used_polish: true,
        fallback_reason: None,
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        duration_ms: SafeU64::from_u32(1_500),
        latency_ms: SafeU64::from_u32(120),
    };
    let transcribe_cmd = CommandRequest::TranscribeVoice {
        audio_token: "tok_ok-1".into(),
        session_id: None,
        workspace_scope_id: None,
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        language_hint: None,
        ai_polish: true,
    };
    assert!(rpc::command(
        &transcribe_cmd,
        &CommandResponse::VoiceTranscribed {
            result: good_result.clone(),
        }
    ));
    let mut bad_result = good_result;
    bad_result.polished_text = None; // inconsistent with used_polish: true
    assert!(!rpc::command(
        &transcribe_cmd,
        &CommandResponse::VoiceTranscribed { result: bad_result }
    ));

    // UpdateAppSettings reply must reflect requested voice settings.
    let updated_settings = AppSettings {
        voice: valid_voice,
        ..AppSettings::default()
    };
    assert!(rpc::command(
        &valid_patch,
        &CommandResponse::AppSettingsUpdated {
            settings: updated_settings,
        }
    ));
    assert!(!rpc::command(
        &valid_patch,
        &CommandResponse::AppSettingsUpdated {
            settings: AppSettings::default(),
        }
    ));
}

#[test]
fn w34b_tray_consumes_active_runs_projection_without_polling() {
    let tray = crate::tray::Tray::default();
    let run = sample_run(Some("run_shell"));
    let query_frame = ServerFrame::QueryResult {
        request_id: RequestId::new("req-runs"),
        result: QueryResponse::ActiveRunList {
            runs: vec![run.clone()],
            snapshot_at_ms: SafeU64::from_u32(3_000),
        },
    };
    tray.update(&query_frame);
    let with_tool = tray.format_summary(1, 0);
    assert!(
        with_tool
            .as_deref()
            .is_some_and(|s| s.contains("run_shell"))
    );

    let stream_empty = ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-runs"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(2),
        payload: StreamPayload::ActiveRunsChanged {
            runs: vec![],
            snapshot_at_ms: SafeU64::from_u32(4_000),
        },
    };
    tray.update(&stream_empty);
    let idle = tray.format_summary(0, 0);
    assert!(idle.as_deref().is_some_and(|s| !s.contains("run_shell")));
}

struct MockAudioBackend {
    recording: AtomicBool,
    capped: AtomicBool,
    rms: AtomicU8,
    max_bytes: AtomicU64,
    buffer: StdMutex<Vec<u8>>,
}

impl MockAudioBackend {
    fn new() -> Self {
        Self {
            recording: AtomicBool::new(false),
            capped: AtomicBool::new(false),
            rms: AtomicU8::new(0),
            max_bytes: AtomicU64::new(0),
            buffer: StdMutex::new(Vec::new()),
        }
    }

    fn push_pcm(&self, data: &[u8], rms: u8) {
        if !self.recording.load(Ordering::Acquire) {
            return;
        }
        let max = self.max_bytes.load(Ordering::Acquire) as usize;
        let mut buf = match self.buffer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let remaining = max.saturating_sub(buf.len());
        let take = data.len().min(remaining) & !1;
        buf.extend_from_slice(&data[..take]);
        self.rms.store(rms, Ordering::Release);
        if buf.len() >= max {
            self.capped.store(true, Ordering::Release);
            self.recording.store(false, Ordering::Release);
            self.rms.store(0, Ordering::Release);
        }
    }
}

impl AudioBackend for MockAudioBackend {
    fn start(&self, max_pcm_bytes: u64) -> crate::Result<()> {
        if max_pcm_bytes == 0 || max_pcm_bytes > MAX_PCM_BYTES {
            return Err(invalid());
        }
        let mut buf = match self.buffer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        buf.clear();
        self.max_bytes.store(max_pcm_bytes, Ordering::Release);
        self.capped.store(false, Ordering::Release);
        self.rms.store(0, Ordering::Release);
        self.recording.store(true, Ordering::Release);
        Ok(())
    }

    fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Acquire)
    }

    fn cap_reached(&self) -> bool {
        self.capped.load(Ordering::Acquire)
    }

    fn current_rms(&self) -> u8 {
        self.rms.load(Ordering::Acquire)
    }

    fn pcm_byte_length(&self) -> u64 {
        let buf = match self.buffer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        buf.len() as u64
    }

    fn finish_and_drain(&self) -> crate::Result<Zeroizing<Vec<u8>>> {
        self.recording.store(false, Ordering::Release);
        self.capped.store(false, Ordering::Release);
        self.rms.store(0, Ordering::Release);
        let mut buf = match self.buffer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let taken = std::mem::take(&mut *buf);
        if taken.is_empty() {
            return Err(invalid());
        }
        Ok(Zeroizing::new(taken))
    }

    fn stop_hardware_at_cap(&self) {
        self.recording.store(false, Ordering::Release);
        self.capped.store(true, Ordering::Release);
        self.rms.store(0, Ordering::Release);
    }

    fn stop_all(&self) {
        self.recording.store(false, Ordering::Release);
        self.capped.store(false, Ordering::Release);
        self.rms.store(0, Ordering::Release);
        let mut buf = match self.buffer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        buf.fill(0);
        buf.clear();
        buf.shrink_to_fit();
    }

    fn retained_bytes(&self) -> u64 {
        let buf = match self.buffer.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        buf.len() as u64
    }
}

#[test]
fn w34b_audio_wav_header_five_minute_cap_zero_byte_release_and_concurrency() -> Test {
    // 1. Exact 44-byte RIFF/WAVE 16kHz 16-bit mono header verification.
    let pcm = vec![0x34u8, 0x12, 0x78, 0x56, 0x00, 0x00, 0xFF, 0x7F];
    let wav = encode_wav(&pcm).map_err(|_| "encode_wav failed")?;
    assert_eq!(wav.len(), WAV_HEADER_BYTES + pcm.len());
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(
        u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]),
        36 + pcm.len() as u32
    );
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[12..16], b"fmt ");
    assert_eq!(u32::from_le_bytes([wav[16], wav[17], wav[18], wav[19]]), 16);
    assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1);
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), CHANNELS);
    assert_eq!(
        u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
        SAMPLE_RATE_HZ
    );
    assert_eq!(
        u32::from_le_bytes([wav[28], wav[29], wav[30], wav[31]]),
        BYTES_PER_SEC as u32
    );
    assert_eq!(u16::from_le_bytes([wav[32], wav[33]]), 2);
    assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), BITS_PER_SAMPLE);
    assert_eq!(&wav[36..40], b"data");
    assert_eq!(
        u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]),
        pcm.len() as u32
    );
    assert_eq!(&wav[44..], pcm.as_slice());

    // Reject empty, odd-byte, or oversized PCM.
    assert!(encode_wav(&[]).is_err());
    assert!(encode_wav(&[1, 2, 3]).is_err());
    assert_eq!(pcm_duration_ms(MAX_PCM_BYTES), MAX_DURATION_MS);

    // 2. 5-minute hard cap & 0 B release on stop_and_take_wav / stop_all / page switch.
    let backend = Arc::new(MockAudioBackend::new());
    let controller = Arc::new(AudioController::new(backend.clone()));

    let gen1 = controller.start(7).map_err(|_| "start failed")?;
    assert!(controller.start(7).is_err()); // single active session enforced
    backend.push_pcm(&vec![0x11u8; MAX_PCM_BYTES as usize + 1024], 180);
    let poll = controller.poll(7, gen1).ok_or("missing poll")?;
    assert!(poll.cap_reached);
    assert!(!poll.active);
    assert_eq!(poll.pcm_bytes, MAX_PCM_BYTES);
    assert_eq!(poll.elapsed_ms, MAX_DURATION_MS);
    assert_eq!(poll.rms, 0);

    // Page mismatch on stop fails closed AND wipes backend to 0 B.
    assert!(controller.stop_and_take_wav(99).is_err());
    assert_eq!(controller.retained_bytes(), 0);

    // Normal stop_and_take_wav returns valid WAV and leaves backend at 0 B.
    let gen2 = controller.start(8).map_err(|_| "start 2 failed")?;
    backend.push_pcm(&[0x01, 0x02, 0x03, 0x04], 90);
    let live = controller.poll(8, gen2).ok_or("missing live poll")?;
    assert!(live.active && !live.cap_reached && live.rms == 90);
    let taken = controller
        .stop_and_take_wav(8)
        .map_err(|_| "take wav failed")?;
    assert_eq!(taken.len(), WAV_HEADER_BYTES + 4);
    assert_eq!(controller.retained_bytes(), 0);
    assert!(controller.poll(8, gen2).is_none());

    // 3. Concurrent stop/cancel safety across threads always lands at 0 B.
    let _gen3 = controller.start(9).map_err(|_| "start 3 failed")?;
    backend.push_pcm(&vec![0x22u8; 4096], 64);
    let mut handles = Vec::new();
    for i in 0..8 {
        let ctrl = controller.clone();
        handles.push(std::thread::spawn(move || {
            if i % 2 == 0 {
                let _ = ctrl.stop_and_take_wav(9);
            } else {
                ctrl.stop_all();
            }
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }
    assert_eq!(controller.retained_bytes(), 0);
    assert!(!backend.is_recording());

    // 4. Wall-clock 5-min cap: stop_hardware_at_cap halts mic hardware while preserving PCM for transcription.
    let gen4 = controller.start(10).map_err(|_| "start 4 failed")?;
    backend.push_pcm(&[0x10, 0x20, 0x30, 0x40, 0x50, 0x60], 110);
    // Stale page/generation does not stop active hardware.
    controller.stop_hardware_at_cap(99, gen4);
    controller.stop_hardware_at_cap(10, gen4 + 1);
    assert!(backend.is_recording());
    // Matching (page, generation) stops hardware mic & clears RMS while keeping PCM buffered.
    controller.stop_hardware_at_cap(10, gen4);
    assert!(!backend.is_recording());
    assert!(backend.cap_reached());
    assert_eq!(backend.current_rms(), 0);
    assert_eq!(controller.retained_bytes(), 6);
    let capped_wav = controller
        .stop_and_take_wav(10)
        .map_err(|_| "take capped wav failed")?;
    assert_eq!(capped_wav.len(), WAV_HEADER_BYTES + 6);
    assert_eq!(&capped_wav[44..], &[0x10, 0x20, 0x30, 0x40, 0x50, 0x60]);
    assert_eq!(controller.retained_bytes(), 0);
    Ok(())
}

#[test]
fn w34b_r2_approval_nullable_voice_and_settings_patch() -> Test {
    // approval::native_frame accepts `patch.voice: null` and `patch.voice.{enabled_track,active_engine}: null`.
    let voice_null = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-voice-null",
            "command": {
                "op": "update_app_settings",
                "patch": { "voice": null },
                "host_approval_receipt_id": null
            }
        }
    }));
    assert!(approval::native_frame(&voice_null).is_ok());

    let voice_fields_null = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-voice-fields-null",
            "command": {
                "op": "update_app_settings",
                "patch": {
                    "voice": {
                        "enabled_track": null,
                        "active_engine": null,
                        "language_hint": "auto",
                        "custom_hotwords": [],
                        "ai_polish_enabled": false
                    }
                }
            }
        }
    }));
    assert!(approval::native_frame(&voice_fields_null).is_ok());

    // settings::patched applies patch.voice and settings::valid enforces VoiceSettings constraints.
    let updated_voice = VoiceSettings {
        enabled_track: Some(VoiceTrack::Local),
        active_engine: Some(SttEngineId::SenseVoiceSmallLocal),
        language_hint: "zh-CN".into(),
        custom_hotwords: vec!["Hexagon".into()],
        ai_polish_enabled: true,
    };
    let patch = AppSettingsPatch {
        voice: Some(updated_voice.clone()),
        ..Default::default()
    };
    let merged = crate::settings::patched(AppSettings::default(), &patch);
    assert_eq!(merged.voice, updated_voice);
    assert!(crate::settings::valid(&merged));

    let invalid_voice = AppSettings {
        voice: VoiceSettings {
            language_hint: "invalid-locale".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(!crate::settings::valid(&invalid_voice));
    Ok(())
}

#[test]
fn w34b_r2_renderer_command_blocks_direct_voice_transcription() {
    let transcribe = CommandRequest::TranscribeVoice {
        audio_token: "voice_tok_01".into(),
        session_id: Some(v7_sid()),
        workspace_scope_id: None,
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        language_hint: Some("zh-CN".into()),
        ai_polish: true,
    };
    let cancel = CommandRequest::CancelVoiceTranscription {
        audio_token: "voice_tok_01".into(),
    };

    // Renderer hex_command MUST fail closed with Unauthorized.
    for cmd in [&transcribe, &cancel] {
        assert!(matches!(
            bridge::renderer_command(cmd),
            Err(ref e) if e.code == ErrorCode::Unauthorized
        ));
    }

    // Trusted native Lane::Command.validate admits valid frames from voice.rs.
    assert!(Lane::Command.validate(&cf(transcribe)).is_ok());
    assert!(Lane::Command.validate(&cf(cancel)).is_ok());
}

#[test]
fn w34b_artifact_export_and_external_https_and_csp_invariants() -> Test {
    // 1. tauri.conf.json widens ONLY frame-src to blob:, never adds script-src 'unsafe-inline'.
    let tauri_conf = include_str!("../../tauri.conf.json");
    assert!(tauri_conf.contains("frame-src blob:"));
    assert!(!tauri_conf.contains("frame-src 'none'"));
    assert!(!tauri_conf.contains("script-src 'unsafe-inline'"));
    assert!(tauri_conf.contains("default-src 'self'"));
    assert!(tauri_conf.contains("object-src 'none'"));
    assert!(tauri_conf.contains("base-uri 'none'"));

    // 2. Entitlements.plist declares audio-input entitlement.
    let entitlements = include_str!("../../Entitlements.plist");
    assert!(entitlements.contains("com.apple.security.device.audio-input"));

    // 3. Filename sanitization strips path separators and blocked secret names.
    assert_eq!(
        sanitize_export_filename("../../etc/passwd", ArtifactExportKind::Html),
        "passwd.html"
    );
    assert_eq!(
        sanitize_export_filename("chart.svg", ArtifactExportKind::Svg),
        "chart.svg"
    );
    assert_eq!(
        sanitize_export_filename("dir\\sub\\.env", ArtifactExportKind::Md),
        "artifact.md"
    );
    assert_eq!(
        sanitize_export_filename("id_rsa.pem", ArtifactExportKind::Json),
        "artifact.json"
    );
    assert_eq!(
        sanitize_export_filename("bad:name\n.csv", ArtifactExportKind::Csv),
        "badname.csv"
    );

    // 4. Payload validation (UTF-8, PNG base64 magic header, 10 MiB hard cap).
    let png_ok = ExportArtifactArgs {
        kind: ArtifactExportKind::Png,
        filename_suggested: "diagram".into(),
        content: "iVBORw0KGgo=".into(),
        encoding: ArtifactExportEncoding::Base64,
    };
    let (name, bytes) = prepare_export_payload(&png_ok).map_err(|_| "valid png rejected")?;
    assert_eq!(name, "diagram.png");
    assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);

    // UTF-8 PNG and non-PNG base64 bytes rejected fail-closed.
    assert!(
        prepare_export_payload(&ExportArtifactArgs {
            kind: ArtifactExportKind::Png,
            filename_suggested: "bad.png".into(),
            content: "not-a-png".into(),
            encoding: ArtifactExportEncoding::Utf8,
        })
        .is_err()
    );
    assert!(
        prepare_export_payload(&ExportArtifactArgs {
            kind: ArtifactExportKind::Png,
            filename_suggested: "fake.png".into(),
            content: "SGVsbG8=".into(),
            encoding: ArtifactExportEncoding::Base64,
        })
        .is_err()
    );
    assert!(
        prepare_export_payload(&ExportArtifactArgs {
            kind: ArtifactExportKind::Html,
            filename_suggested: "huge.html".into(),
            content: "x".repeat(MAX_EXPORT_ARTIFACT_BYTES + 1),
            encoding: ArtifactExportEncoding::Utf8,
        })
        .is_err()
    );

    // 5. Atomic 0600 write in destination directory; symlinks and relative paths rejected.
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let dest = root.join("export.html");
    let written = write_artifact_atomic_0600(&dest, b"<h1>ok</h1>").map_err(|_| "write failed")?;
    assert_eq!(written.get(), 11);
    assert_eq!(fs::read(&dest)?, b"<h1>ok</h1>");
    let mode = fs::symlink_metadata(&dest)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    // Zero leftover temporary files.
    let entries: Vec<_> = fs::read_dir(&root)?.filter_map(|e| e.ok()).collect();
    assert_eq!(entries.len(), 1);

    let sym = root.join("link.html");
    symlink(&dest, &sym)?;
    assert!(write_artifact_atomic_0600(&sym, b"nope").is_err());
    assert!(write_artifact_atomic_0600(Path::new("relative.html"), b"nope").is_err());

    // 6. External HTTPS URL strict validation.
    for ok in [
        "https://example.com",
        "https://docs.hexagon.dev/guide/sandbox?v=1#top",
        "https://127.0.0.1:8443/status",
    ] {
        assert!(validate_external_https_url(ok).is_ok(), "expected ok: {ok}");
    }
    for bad in [
        "",
        "http://example.com",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,<h1>x</h1>",
        "blob:https://example.com/uuid",
        "https://user:pass@example.com/",
        "https://user@example.com/",
        "https://example.com/a\nb",
        "https://example.com/a b",
        "https://",
        "https://example.com./",
        &format!("https://example.com/{}", "a".repeat(2_048)),
    ] {
        assert!(
            validate_external_https_url(bad).is_err(),
            "expected reject: {bad}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn w34b_voice_audio_private_uds_staging_never_exposes_bytes_to_js() -> Test {
    let m = mock()?;
    let wav = encode_wav(&vec![0x5Au8; 64 * 1024]).map_err(|_| "wav build failed")?;
    let expected_len = wav.len() as u64;
    let expected_sha = crate::approval::hex(&sha2::Sha256::digest(wav.as_slice()));
    let sid = v7_sid();
    let expected_sid = sid.clone();

    let client = media::stage_voice_audio(&m.peer, Some(&sid), wav, &|| true);
    let server = async {
        let mut io = m.accept(true).await?;
        let begin_raw = wire::read(&mut io)
            .await
            .map_err(|e| format!("read begin: {}", e.message))?;
        let begin: serde_json::Value = serde_json::from_slice(&begin_raw)?;
        assert_eq!(begin["BeginMedia"]["purpose"], "voice_audio");
        assert_eq!(begin["BeginMedia"]["asset_kind"], "document");
        assert_eq!(begin["BeginMedia"]["mime_type"], "audio/wav");
        assert_eq!(begin["BeginMedia"]["display_name"], "voice-capture.wav");
        assert_eq!(begin["BeginMedia"]["session_id"], expected_sid.as_str());
        assert_eq!(begin["BeginMedia"]["byte_len"], expected_len);
        assert_eq!(begin["BeginMedia"]["sha256"], expected_sha);

        let upload_id = uuid::Uuid::now_v7().to_string();
        let started = wire::encode(&serde_json::json!({
            "MediaStarted": { "upload_id": upload_id }
        }))
        .map_err(|e| format!("encode started: {}", e.message))?;
        io.write_all(&started).await?;

        let mut received = 0u64;
        while received < expected_len {
            let append_raw = wire::read(&mut io)
                .await
                .map_err(|e| format!("read append: {}", e.message))?;
            let append: serde_json::Value = serde_json::from_slice(&append_raw)?;
            assert_eq!(append["AppendMedia"]["upload_id"], upload_id);
            assert_eq!(append["AppendMedia"]["offset"], received);
            let b64 = append["AppendMedia"]["data_base64"]
                .as_str()
                .ok_or("missing base64")?;
            let chunk = crate::invoke::decode_base64_strict(b64).map_err(|_| "bad base64")?;
            assert!(chunk.len() <= MAX_MEDIA_CHUNK_BYTES as usize);
            received += chunk.len() as u64;
            let progress = wire::encode(&serde_json::json!({
                "MediaProgress": { "upload_id": upload_id, "next_offset": received }
            }))
            .map_err(|e| format!("encode progress: {}", e.message))?;
            io.write_all(&progress).await?;
        }

        let finish_raw = wire::read(&mut io)
            .await
            .map_err(|e| format!("read finish: {}", e.message))?;
        let finish: serde_json::Value = serde_json::from_slice(&finish_raw)?;
        assert_eq!(finish["FinishMedia"]["upload_id"], upload_id);
        let staged = wire::encode(&serde_json::json!({
            "MediaStaged": {
                "attachment_token": "voice_tok_stage_01",
                "purpose": "voice_audio",
                "asset_kind": "document",
                "sha256": expected_sha,
                "byte_len": expected_len,
                "ttl_secs": 30
            }
        }))
        .map_err(|e| format!("encode staged: {}", e.message))?;
        io.write_all(&staged).await?;
        Test::Ok(())
    };

    let (token_res, server_res) = tokio::join!(client, server);
    server_res?;
    let token = token_res.map_err(|e| format!("stage_voice_audio failed: {}", e.message))?;
    assert_eq!(token, "voice_tok_stage_01");

    // Non-WAV bytes rejected locally before opening any UDS socket.
    let bad = media::stage_voice_audio(
        &m.peer,
        Some(&sid),
        Zeroizing::new(b"not-wav".to_vec()),
        &|| true,
    )
    .await;
    assert!(bad.is_err());
    Ok(())
}

#[tokio::test]
async fn w34b_streams_stt_model_download_and_active_runs_roundtrip() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();

    // 1. SttModelDownload -> SttModelProgress
    let _io1 = {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let emit =
            Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
        let id = SubscriptionId::new(uuid::Uuid::now_v7().to_string());
        let server = tokio::spawn({
            let m = m.clone();
            let id = id.clone();
            async move {
                let mut io = m.accept(true).await?;
                let sub = read(&mut io).await?;
                assert!(matches!(
                    sub,
                    ClientFrame::Subscribe {
                        topic: StreamTopic::SttModelDownload,
                        ..
                    }
                ));
                send(
                    &mut io,
                    &ServerFrame::StreamEvent {
                        subscription_id: id,
                        daemon_instance_epoch: SafeU64::ZERO,
                        seq: SafeU64::from_u32(1),
                        payload: StreamPayload::SttModelProgress {
                            status: sample_model(SttModelDownloadPhase::Downloading {
                                downloaded_bytes: SafeU64::from_u32(512),
                                total_bytes: Some(SafeU64::from_u32(1024)),
                            }),
                        },
                    },
                )
                .await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(io)
            }
        });
        let sub_id = streams
            .subscribe(
                m.clone(),
                emit,
                Some(StreamTopic::SttModelDownload),
                None,
                Some(id.clone()),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(sub_id, id);
        let received = timeout(wire::LIMIT, rx.recv())
            .await?
            .ok_or("no stt frame")?;
        assert!(matches!(
            received,
            ServerFrame::StreamEvent {
                payload: StreamPayload::SttModelProgress { .. },
                ..
            }
        ));
        server.await??
    };

    // 2. ActiveRuns -> ActiveRunsChanged
    let _io2 = {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let emit =
            Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
        let id = SubscriptionId::new(uuid::Uuid::now_v7().to_string());
        let server = tokio::spawn({
            let m = m.clone();
            let id = id.clone();
            async move {
                let mut io = m.accept(true).await?;
                let sub = read(&mut io).await?;
                assert!(matches!(
                    sub,
                    ClientFrame::Subscribe {
                        topic: StreamTopic::ActiveRuns,
                        ..
                    }
                ));
                send(
                    &mut io,
                    &ServerFrame::StreamEvent {
                        subscription_id: id,
                        daemon_instance_epoch: SafeU64::ZERO,
                        seq: SafeU64::from_u32(1),
                        payload: StreamPayload::ActiveRunsChanged {
                            runs: vec![sample_run(Some("run_shell"))],
                            snapshot_at_ms: SafeU64::from_u32(9_000),
                        },
                    },
                )
                .await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(io)
            }
        });
        let sub_id = streams
            .subscribe(
                m.clone(),
                emit,
                Some(StreamTopic::ActiveRuns),
                None,
                Some(id.clone()),
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(sub_id, id);
        let received = timeout(wire::LIMIT, rx.recv())
            .await?
            .ok_or("no runs frame")?;
        assert!(matches!(
            received,
            ServerFrame::StreamEvent {
                payload: StreamPayload::ActiveRunsChanged { .. },
                ..
            }
        ));
        server.await??
    };

    streams.close().await;
    drop(_io1);
    drop(_io2);
    Ok(())
}
