//! Wave 3.5 offline desktop unit tests:
//! - Monotonic `utterance_seq` drop & `< 20ms` immediate interrupt
//! - Software `BARGE_IN_SHIELD_MS = 120` auto suppression vs `0ms` manual interrupt
//! - 30s idle auto-stop -> `0 B` retained audio memory release state machine
//! - `CaptureMode` (`PushToTalk` vs `FullDuplexInterview`) stop-before-switch AEC transitions
//! - `hex://voice-tts-state` `< 256 B` & 0 B PCM invariant
//! - `VoiceSynthChunk` `> 24 KiB` PCM / `> 32 KiB` Base64 fail-closed rejection
//! - `enrollment.rs` speech credential enrollment zero-secret output & redacted fingerprint
//! - Timeout buckets (10s read/control, 15s `TestSpeechRoute`, 30s `execution()`) & validation

use super::*;
use crate::{
    audio::{AudioBackend, AudioController, CaptureMode},
    enrollment::SpeechEnrollResult,
    speech_out::{
        IDLE_STOP_TIMEOUT, ReapStep, SpeechOutBackend, SpeechOutController, VoiceTtsPlaybackState,
        VoiceTtsStateEvent,
    },
    voice::VoiceState,
};
use hex_protocol::*;
use std::{
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

fn ok<T>(res: Result<T>) -> std::result::Result<T, String> {
    res.map_err(|e| format!("{e:?}"))
}

fn qf(query: QueryRequest) -> ClientFrame {
    ClientFrame::Query {
        request_id: RequestId::new("req-w35-q"),
        query,
    }
}

fn cf(command: CommandRequest) -> ClientFrame {
    ClientFrame::Command {
        request_id: RequestId::new("req-w35-c"),
        command,
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut buf = [0u8; 4];
        buf[1..=chunk.len()].copy_from_slice(chunk);
        let v = u32::from_be_bytes(buf);
        for i in 0..4 {
            out.push(if i > chunk.len() {
                '='
            } else {
                TABLE[((v >> (18 - i * 6)) & 63) as usize] as char
            });
        }
    }
    out
}

fn make_chunk(session_id: &str, seq: u64, pcm: &[u8], is_final: bool) -> VoiceSynthChunk {
    VoiceSynthChunk {
        session_id: session_id.to_owned(),
        utterance_seq: SafeU64::new(seq).unwrap_or(SafeU64::ZERO),
        chunk_index: 0,
        is_final,
        sample_rate_hz: VOICE_SYNTH_SAMPLE_RATE_HZ,
        channels: VOICE_SYNTH_CHANNELS,
        bits_per_sample: VOICE_SYNTH_BITS_PER_SAMPLE,
        pcm_byte_len: pcm.len() as u32,
        pcm_base64: base64_encode(pcm),
        diagnostic_code: None,
    }
}

#[derive(Default)]
struct MockSpeechOutBackend {
    active_seq: AtomicU64,
    retained: AtomicU64,
    speaking: AtomicBool,
    enqueued_chunks: AtomicU64,
    interrupt_calls: AtomicU64,
    release_calls: AtomicU64,
}

impl SpeechOutBackend for MockSpeechOutBackend {
    fn begin_utterance(&self, utterance_seq: u64, _sample_rate_hz: u32) -> Result<()> {
        self.active_seq.store(utterance_seq, Ordering::Release);
        self.retained.store(0, Ordering::Release);
        Ok(())
    }

    fn enqueue_pcm(&self, utterance_seq: u64, pcm_le16: &[u8]) -> Result<bool> {
        if utterance_seq != self.active_seq.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.retained
            .fetch_add(pcm_le16.len() as u64, Ordering::AcqRel);
        self.enqueued_chunks.fetch_add(1, Ordering::AcqRel);
        self.speaking.store(true, Ordering::Release);
        Ok(true)
    }

    fn speak_local_fallback(&self, utterance_seq: u64, _text: &str) -> Result<()> {
        self.active_seq.store(utterance_seq, Ordering::Release);
        self.speaking.store(true, Ordering::Release);
        Ok(())
    }

    fn interrupt(&self, next_min_seq: u64) {
        self.active_seq.store(next_min_seq, Ordering::Release);
        self.retained.store(0, Ordering::Release);
        self.speaking.store(false, Ordering::Release);
        self.interrupt_calls.fetch_add(1, Ordering::AcqRel);
    }

    fn stop_and_release(&self, next_min_seq: u64) {
        self.active_seq.fetch_max(next_min_seq, Ordering::AcqRel);
        self.retained.store(0, Ordering::Release);
        self.speaking.store(false, Ordering::Release);
        self.release_calls.fetch_add(1, Ordering::AcqRel);
    }

    fn is_speaking(&self) -> bool {
        self.speaking.load(Ordering::Acquire)
    }

    fn retained_bytes(&self) -> u64 {
        self.retained.load(Ordering::Acquire)
    }
}

#[derive(Default)]
struct MockAecAudioBackend {
    running: AtomicBool,
    aec_enabled: AtomicBool,
    log: StdMutex<Vec<&'static str>>,
}

impl AudioBackend for MockAecAudioBackend {
    fn start(&self, max_pcm_bytes: u64) -> Result<()> {
        self.start_with_mode(max_pcm_bytes, CaptureMode::PushToTalk)
    }

    fn start_with_mode(&self, _max_pcm_bytes: u64, mode: CaptureMode) -> Result<()> {
        // Enforce strict stop-before-switch invariant: never start while running.
        if self.running.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let aec = mode == CaptureMode::FullDuplexInterview;
        self.aec_enabled.store(aec, Ordering::Release);
        self.running.store(true, Ordering::Release);
        if let Ok(mut log) = self.log.lock() {
            log.push(if aec { "start_aec" } else { "start_ptt" });
        }
        Ok(())
    }

    fn is_recording(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    fn cap_reached(&self) -> bool {
        false
    }

    fn current_rms(&self) -> u8 {
        0
    }

    fn pcm_byte_length(&self) -> u64 {
        0
    }

    fn finish_and_drain(&self) -> Result<Zeroizing<Vec<u8>>> {
        self.running.store(false, Ordering::Release);
        self.aec_enabled.store(false, Ordering::Release);
        Ok(Zeroizing::new(vec![0u8; 320]))
    }

    fn stop_hardware_at_cap(&self) {
        self.running.store(false, Ordering::Release);
    }

    fn stop_all(&self) {
        self.running.store(false, Ordering::Release);
        self.aec_enabled.store(false, Ordering::Release);
        if let Ok(mut log) = self.log.lock() {
            log.push("stop_all");
        }
    }

    fn retained_bytes(&self) -> u64 {
        0
    }
}

#[test]
fn w35_utterance_seq_monotonic_drop_and_fast_interrupt() -> Test {
    let backend = Arc::new(MockSpeechOutBackend::default());
    let ctrl = SpeechOutController::new(backend.clone());
    let t0 = Instant::now();
    let pcm = vec![0x12u8; 4_800]; // 100ms @ 24kHz 16-bit mono

    let ev1 = ok(ctrl.ingest_chunk(&make_chunk("hire-1", 5, &pcm, false), t0))?;
    assert!(matches!(
        ev1,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Playing && e.speaking
    ));
    assert_eq!(backend.enqueued_chunks.load(Ordering::Acquire), 1);

    // Late chunk from prior utterance (seq < 5) is dropped in O(1) without touching audio node.
    let stale = ok(ctrl.ingest_chunk(&make_chunk("hire-1", 4, &pcm, false), t0))?;
    assert!(stale.is_none());
    assert_eq!(backend.enqueued_chunks.load(Ordering::Acquire), 1);

    // Manual interrupt completes in < 20ms, flushes retained bytes to 0, and advances min_accepted_seq.
    let start_interrupt = Instant::now();
    let interrupted = ok(ctrl.interrupt("hire-1", 5, true, t0))?;
    assert!(start_interrupt.elapsed() < Duration::from_millis(20));
    assert!(matches!(
        interrupted,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Interrupted && !e.speaking && e.buffered_ms == 0
    ));
    assert_eq!(ctrl.retained_bytes(), 0);

    // Any delayed chunk for seq == 5 is dropped immediately after interrupt.
    let late_same = ok(ctrl.ingest_chunk(&make_chunk("hire-1", 5, &pcm, false), t0))?;
    assert!(late_same.is_none());
    assert_eq!(backend.enqueued_chunks.load(Ordering::Acquire), 1);

    // New utterance (seq == 6) plays normally.
    let next = ok(ctrl.ingest_chunk(&make_chunk("hire-1", 6, &pcm, false), t0))?;
    assert!(next.is_some());
    assert_eq!(backend.enqueued_chunks.load(Ordering::Acquire), 2);
    Ok(())
}

#[test]
fn w35_barge_in_shield_120ms_auto_vs_0ms_manual() -> Test {
    let backend = Arc::new(MockSpeechOutBackend::default());
    let ctrl = SpeechOutController::new(backend.clone());
    let t0 = Instant::now();
    let pcm = vec![0x01u8; 960];

    let _ = ok(ctrl.ingest_chunk(&make_chunk("hire-shield", 1, &pcm, false), t0))?;

    // Inside 120ms window: automatic energy barge-in MUST be suppressed.
    let t_inside = t0 + Duration::from_millis(BARGE_IN_SHIELD_MS - 1);
    assert!(!ctrl.auto_barge_in_allowed(t_inside));
    assert!(ok(ctrl.interrupt("hire-shield", 1, false, t_inside))?.is_none());
    assert_eq!(backend.interrupt_calls.load(Ordering::Acquire), 0);

    // Manual interrupt at 0ms bypasses shield immediately.
    let manual = ok(ctrl.interrupt("hire-shield", 1, true, t0))?;
    assert!(matches!(
        manual,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Interrupted
    ));
    assert_eq!(backend.interrupt_calls.load(Ordering::Acquire), 1);

    // Start utterance 2; at >= 120ms, automatic barge-in IS permitted.
    let _ = ok(ctrl.ingest_chunk(&make_chunk("hire-shield", 2, &pcm, false), t0))?;
    let t_after = t0 + Duration::from_millis(BARGE_IN_SHIELD_MS);
    assert!(ctrl.auto_barge_in_allowed(t_after));
    let auto_ev = ok(ctrl.interrupt("hire-shield", 2, false, t_after))?;
    assert!(matches!(
        auto_ev,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Interrupted
    ));
    assert_eq!(backend.interrupt_calls.load(Ordering::Acquire), 2);
    Ok(())
}

#[test]
fn w35_idle_30s_auto_stop_releases_to_zero_bytes() -> Test {
    let backend = Arc::new(MockSpeechOutBackend::default());
    let ctrl = SpeechOutController::new(backend.clone());
    let t0 = Instant::now();
    let pcm = vec![0x33u8; 4_800];

    let _ = ok(ctrl.ingest_chunk(&make_chunk("hire-idle", 1, &pcm, false), t0))?;
    assert_eq!(ctrl.retained_bytes(), 4_800);

    // Playback finishes; backend stops speaking, 29s later still within idle grace window.
    backend.speaking.store(false, Ordering::Release);
    assert!(
        ctrl.reap_if_idle(t0 + Duration::from_secs(SPEECH_OUT_IDLE_STOP_SECS - 1))
            .is_none()
    );
    assert_eq!(backend.release_calls.load(Ordering::Acquire), 0);

    // At 30s idle: engine auto-stops & releases buffers to 0 B and emits Idle metadata.
    let idle_ev = ctrl.reap_if_idle(t0 + IDLE_STOP_TIMEOUT);
    assert!(matches!(
        idle_ev,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Idle && !e.speaking && e.buffered_ms == 0
    ));
    assert_eq!(backend.release_calls.load(Ordering::Acquire), 1);
    assert_eq!(ctrl.retained_bytes(), 0);

    // Repeated reap is an idempotent no-op.
    assert!(
        ctrl.reap_if_idle(t0 + IDLE_STOP_TIMEOUT + Duration::from_secs(10))
            .is_none()
    );
    assert_eq!(backend.release_calls.load(Ordering::Acquire), 1);
    Ok(())
}

#[test]
fn w35_capture_mode_stop_before_switch_aec_invariants() -> Test {
    let backend = Arc::new(MockAecAudioBackend::default());
    let ctrl = AudioController::new(backend.clone());

    // PushToTalk keeps AEC disabled (zero regression to W34B).
    let _g1 = ok(ctrl.start_with_mode(1, CaptureMode::PushToTalk))?;
    assert_eq!(ctrl.active_mode(), Some(CaptureMode::PushToTalk));
    assert!(!backend.aec_enabled.load(Ordering::Acquire));

    // Switching to FullDuplexInterview MUST stop existing engine first before enabling AEC.
    let _g2 = ok(ctrl.switch_mode(1, CaptureMode::FullDuplexInterview))?;
    assert_eq!(ctrl.active_mode(), Some(CaptureMode::FullDuplexInterview));
    assert!(backend.aec_enabled.load(Ordering::Acquire));

    // Switching back to PushToTalk stops first and clears AEC.
    let _g3 = ok(ctrl.switch_mode(1, CaptureMode::PushToTalk))?;
    assert_eq!(ctrl.active_mode(), Some(CaptureMode::PushToTalk));
    assert!(!backend.aec_enabled.load(Ordering::Acquire));

    let log = backend.log.lock().map_err(|_| "lock")?.clone();
    assert_eq!(
        log,
        vec![
            "start_ptt",
            "stop_all",
            "start_aec",
            "stop_all",
            "start_ptt"
        ]
    );
    Ok(())
}

#[test]
fn w35_tts_state_event_under_256b_zero_pcm_and_chunk_size_rejection() -> Test {
    // 1. Metadata event stays strictly < 256 B and contains zero PCM fields.
    let ev = VoiceTtsStateEvent {
        session_id: "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e10".into(),
        utterance_seq: SafeU64::from_u32(42),
        state: VoiceTtsPlaybackState::Playing,
        speaking: true,
        buffered_ms: 250,
        diagnostic_code: Some(SpeechDiagnosticCode::Ok),
    };
    ok(ev.validate_wire_budget())?;
    let json = serde_json::to_string(&ev)?;
    assert!(json.len() < MAX_VOICE_TTS_EVENT_BYTES);
    assert!(!json.contains("pcm"));
    assert!(!json.contains("base64"));
    assert!(events::allowed(
        events::VOICE_TTS_STATE,
        &tauri::EventTarget::webview_window("main")
    ));

    // 2. Oversized VoiceSynthChunk (> 24 KiB PCM or > 32 KiB Base64) rejected fail-closed.
    let max_ok = make_chunk("hire-1", 1, &vec![0u8; MAX_VOICE_SYNTH_PCM_BYTES], false);
    assert!(bridge::validate_voice_synth_chunk(&max_ok).is_ok());

    let too_big_pcm = make_chunk(
        "hire-1",
        1,
        &vec![0u8; MAX_VOICE_SYNTH_PCM_BYTES + 2],
        false,
    );
    assert!(bridge::validate_voice_synth_chunk(&too_big_pcm).is_err());

    let wire_bytes = serde_json::to_vec(&too_big_pcm)?;
    assert!(wire::decode_voice_synth_chunk(&wire_bytes).is_err());

    let mut mismatched_len = make_chunk("hire-1", 1, &[0u8; 64], false);
    mismatched_len.pcm_byte_len = 62;
    assert!(bridge::validate_voice_synth_chunk(&mismatched_len).is_err());
    Ok(())
}

#[test]
fn w35_speech_enrollment_zero_secret_and_single_use_grant() -> Test {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock")?
        .as_millis() as u64;
    let receipt_id = CredentialReceiptId::new(uuid::Uuid::now_v7().to_string());
    let challenge_id = SpeechChallengeId::new(uuid::Uuid::now_v7().to_string());
    let challenge = SpeechCredentialChallenge {
        challenge_id: challenge_id.clone(),
        credential_receipt_id: receipt_id.clone(),
        provider: SpeechCredentialProvider::DoubaoSpeech,
        keychain_service: "dev.hexagon.daemon".into(),
        expires_at_ms: SafeU64::new(now_ms + 120_000)?,
    };

    let peer = Peer::new(Default::default(), 1, Zeroizing::new([9; 32]));
    ok(peer.grants.remember_speech(1, challenge.clone()))?;
    // Single-use take succeeds once, then replay fails closed.
    let first = ok(peer.grants.take_speech(1, challenge_id.as_str()))?;
    assert_eq!(first, challenge);
    assert!(peer.grants.take_speech(1, challenge_id.as_str()).is_err());

    // Serialized SpeechEnrollResult exposes only receipt_id + provider + redacted fingerprint.
    let result = SpeechEnrollResult {
        credential_receipt_id: receipt_id,
        provider: SpeechCredentialProvider::DoubaoSpeech,
        fingerprint_redacted: "ref-0123456789ab".into(),
    };
    let wire = serde_json::to_string(&result)?;
    assert!(wire.contains("ref-0123456789ab"));
    assert!(!wire.contains("api_key"));
    assert!(!wire.contains("secret"));
    Ok(())
}

#[test]
fn w35_timeout_buckets_validation_and_pairing() -> Test {
    let hid = HiringId::new(uuid::Uuid::now_v7().to_string());
    let bid = BotId::new(uuid::Uuid::now_v7().to_string());
    let cid = CommandId::new(uuid::Uuid::now_v7().to_string());

    // 10s read/control bucket (NOT in execution(), budget == wire::LIMIT).
    let fast_frames = vec![
        qf(QueryRequest::GetActiveHiringSession),
        qf(QueryRequest::GetSpeechConfig),
        cf(CommandRequest::ExtendHiringOffer {
            command_id: cid.clone(),
            hiring_id: hid.clone(),
            display_name: Some("Lin".into()),
            work_soul_override: None,
            persona: None,
            target_group_id: None,
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: true,
        }),
        cf(CommandRequest::CancelHiringSession {
            hiring_id: hid.clone(),
            reason: HiringCancelReason::UserCancelled,
        }),
        cf(CommandRequest::UpdateBotPersona {
            bot_id: bid.clone(),
            expected_persona_rev: Some(SafeU64::from_u32(1)),
            persona: Some(PersonaOverlay {
                enabled: true,
                calm_mode: false,
                style_markdown: "Direct and calm.".into(),
                voice_profile: None,
                persona_rev: SafeU64::from_u32(1),
            }),
        }),
        cf(CommandRequest::PrepareSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        }),
        cf(CommandRequest::CancelVoiceSynthesis {
            session_id: hid.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(2),
        }),
    ];
    for frame in &fast_frames {
        assert!(
            !bridge::execution(frame),
            "expected 10s bucket for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), wire::LIMIT);
    }

    // D80 (INV-D80-05): SaveSpeechConfig stays outside execution() with a 10s Keychain reply_budget.
    let save_speech = cf(CommandRequest::SaveSpeechConfig {
        receipt_id: None,
        patch: SpeechConfigPatch::default(),
    });
    assert!(!bridge::execution(&save_speech));
    assert_eq!(bridge::reply_budget(&save_speech), Duration::from_secs(10));

    // 15s probe bucket: TestSpeechRoute.
    let probe = cf(CommandRequest::TestSpeechRoute {
        kind: SpeechRouteTestKind::Tts,
        tts_resource_id: Some(DoubaoTtsResourceId::SeedTts30),
        speaker_id: Some("zh_female_test_01".into()),
    });
    assert!(!bridge::execution(&probe));
    assert_eq!(bridge::reply_budget(&probe), Duration::from_secs(15));

    // execution() bucket: hiring LLM/prestudy/peer-review ops.
    // D78-P0-2: StartHiringSession & SwapHiringCandidate use 55s reply_budget;
    // SendInterviewTurn & RequestHiringPeerReview remain at 30s.
    let exec_frames = vec![
        (
            cf(CommandRequest::StartHiringSession {
                role_intent: "Rust audio reviewer".into(),
                workspace_scope_id: None,
                target_group_id: None,
                preferred_backend_id: None,
            }),
            Duration::from_secs(55),
        ),
        (
            cf(CommandRequest::SendInterviewTurn {
                hiring_id: hid.clone(),
                text: "Explain AEC.".into(),
                voice_audio_token: None,
                speak_reply: true,
            }),
            Duration::from_secs(30),
        ),
        (
            cf(CommandRequest::SwapHiringCandidate {
                hiring_id: hid.clone(),
                negative_tags: vec![CandidateRejectTag::TooVerbose],
                note: None,
            }),
            Duration::from_secs(55),
        ),
        (
            cf(CommandRequest::RequestHiringPeerReview {
                hiring_id: hid.clone(),
                reviewer_bot_ids: vec![bid.clone()],
                focus_question: None,
            }),
            Duration::from_secs(30),
        ),
    ];
    for (frame, expected_budget) in &exec_frames {
        assert!(
            bridge::execution(frame),
            "expected execution bucket for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), *expected_budget);
        assert!(Lane::Command.validate(frame).is_ok());
    }

    // Fail-closed validation rejects oversized PersonaOverlay, empty peer reviewers, and leaked secrets.
    let bad_persona = CommandRequest::UpdateBotPersona {
        bot_id: bid.clone(),
        expected_persona_rev: None,
        persona: Some(PersonaOverlay {
            enabled: true,
            calm_mode: false,
            style_markdown: "x".repeat(MAX_PERSONA_STYLE_BYTES + 1),
            voice_profile: None,
            persona_rev: SafeU64::ZERO,
        }),
    };
    assert!(bridge::renderer_command(&bad_persona).is_err());

    let empty_reviewers = CommandRequest::RequestHiringPeerReview {
        hiring_id: hid.clone(),
        reviewer_bot_ids: vec![],
        focus_question: None,
    };
    assert!(bridge::renderer_command(&empty_reviewers).is_err());

    let secret_intent = CommandRequest::StartHiringSession {
        role_intent: "Use sk-1234567890abcdef1234567890".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    };
    assert!(bridge::renderer_command(&secret_intent).is_err());

    let secret_offer_name = CommandRequest::ExtendHiringOffer {
        command_id: cid,
        hiring_id: hid.clone(),
        display_name: Some("sk-1234567890abcdef1234567890".into()),
        work_soul_override: None,
        persona: None,
        target_group_id: None,
        fallback_chain_id: None,
        capability_overrides: vec![],
        import_interview_summary: false,
    };
    assert!(bridge::renderer_command(&secret_offer_name).is_err());

    // W35 pairing checks.
    assert!(bridge::w35_pair_command(
        &CommandRequest::CancelVoiceSynthesis {
            session_id: hid.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(7),
        },
        &CommandResponse::VoiceSynthesisCancelled {
            session_id: hid.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(7),
        },
    ));
    assert!(!bridge::w35_pair_command(
        &CommandRequest::CancelVoiceSynthesis {
            session_id: hid.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(7),
        },
        &CommandResponse::VoiceSynthesisCancelled {
            session_id: hid.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(8),
        },
    ));
    Ok(())
}

#[test]
fn w35_r2_double_interrupt_and_double_stop_all_are_idempotent() -> Test {
    let backend = Arc::new(MockSpeechOutBackend::default());
    let ctrl = SpeechOutController::new(backend.clone());
    let t0 = Instant::now();
    let pcm = vec![0x22u8; 1_920];

    // (a) Double interrupt(5) keeps min_seq == 6 and allows seq == 6 to play normally.
    let _ = ok(ctrl.ingest_chunk(&make_chunk("hire-idem", 5, &pcm, false), t0))?;
    let i1 = ok(ctrl.interrupt("hire-idem", 5, true, t0))?;
    let i2 = ok(ctrl.interrupt("hire-idem", 5, true, t0))?;
    assert!(i1.is_some() && i2.is_some());
    assert!(ok(ctrl.ingest_chunk(&make_chunk("hire-idem", 5, &pcm, false), t0))?.is_none());
    let ev6 = ok(ctrl.ingest_chunk(&make_chunk("hire-idem", 6, &pcm, false), t0))?;
    assert!(matches!(
        ev6,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Playing && e.utterance_seq.get() == 6
    ));
    assert_eq!(backend.enqueued_chunks.load(Ordering::Acquire), 2);

    // (b) Double stop_all() is strictly idempotent: releases once and allows seq == 7 to play.
    ctrl.stop_all();
    ctrl.stop_all();
    assert_eq!(backend.release_calls.load(Ordering::Acquire), 1);
    assert_eq!(ctrl.retained_bytes(), 0);
    assert!(ok(ctrl.ingest_chunk(&make_chunk("hire-idem", 6, &pcm, false), t0))?.is_none());
    let ev7 = ok(ctrl.ingest_chunk(&make_chunk("hire-idem", 7, &pcm, false), t0))?;
    assert!(matches!(
        ev7,
        Some(ref e) if e.state == VoiceTtsPlaybackState::Playing && e.utterance_seq.get() == 7
    ));
    assert_eq!(backend.enqueued_chunks.load(Ordering::Acquire), 3);
    Ok(())
}

#[tokio::test]
async fn w35_r2_on_demand_idle_reaper_self_exits_after_30s_release() -> Test {
    let backend = Arc::new(MockSpeechOutBackend::default());
    let ctrl = Arc::new(SpeechOutController::new(backend.clone()));
    let t0 = Instant::now();
    let pcm = vec![0x44u8; 2_400];

    // No reaper can be claimed while unallocated.
    assert!(ctrl.try_claim_reaper().is_none());
    assert!(!ctrl.reaper_active());

    let _ = ok(ctrl.ingest_chunk(&make_chunk("hire-reaper", 1, &pcm, false), t0))?;
    assert_eq!(ctrl.retained_bytes(), 2_400);

    // Single-instance claim succeeds once; second concurrent claim is deduped.
    let gen1 = ctrl.try_claim_reaper().ok_or("expected reaper claim")?;
    assert!(ctrl.try_claim_reaper().is_none());
    assert!(ctrl.reaper_active());

    // Drive the on-demand reaper task to 30s idle; it releases to 0 B and self-exits cleanly.
    backend.speaking.store(false, Ordering::Release);
    let reaper_ctrl = ctrl.clone();
    let task = tokio::spawn(async move {
        let before = reaper_ctrl.reap_step(
            gen1,
            t0 + Duration::from_secs(SPEECH_OUT_IDLE_STOP_SECS - 1),
        );
        assert_eq!(before, ReapStep::Continue);
        assert!(reaper_ctrl.reaper_active());
        reaper_ctrl.reap_step(gen1, t0 + IDLE_STOP_TIMEOUT)
    });
    let outcome = task.await?;
    assert!(matches!(
        outcome,
        ReapStep::Exit(Some(ref e))
            if e.state == VoiceTtsPlaybackState::Idle && !e.speaking && e.buffered_ms == 0
    ));
    assert_eq!(ctrl.retained_bytes(), 0);
    assert!(!ctrl.reaper_active());
    assert_eq!(backend.release_calls.load(Ordering::Acquire), 1);

    // Stopping early also causes the reaper to exit cleanly with 0 lingering tasks.
    let _ = ok(ctrl.ingest_chunk(&make_chunk("hire-reaper", 2, &pcm, false), t0))?;
    let gen2 = ctrl
        .try_claim_reaper()
        .ok_or("expected second reaper claim")?;
    ctrl.stop_all();
    assert_eq!(ctrl.reap_step(gen2, t0), ReapStep::Exit(None));
    assert!(!ctrl.reaper_active());
    Ok(())
}

#[tokio::test]
async fn w35_r2_tts_downlink_single_instance_dedup_and_epoch_replace() -> Test {
    let voice = VoiceState::default();
    assert_eq!(voice.active_downlink_key(), None);

    // First acquisition for (page=1, epoch=10) succeeds.
    let (gen1, mut rx1) = voice
        .try_acquire_downlink(1, 10)
        .ok_or("first downlink acquire failed")?;
    assert_eq!(voice.active_downlink_key(), Some((1, 10)));

    // Duplicate call for same (page=1, epoch=10) — e.g. start_interview_capture + Hiring stream —
    // is strictly deduped to at most 1 SubscribeVoiceSynth connection.
    assert!(voice.try_acquire_downlink(1, 10).is_none());

    // Peer epoch change cancels previous downlink and replaces it atomically.
    let (gen2, mut rx2) = voice
        .try_acquire_downlink(1, 11)
        .ok_or("epoch replacement acquire failed")?;
    assert_ne!(gen1, gen2);
    assert_eq!(voice.active_downlink_key(), Some((1, 11)));
    assert!(rx1.try_recv().is_ok());

    // Stale release from cancelled gen1 MUST NOT disturb active gen2.
    voice.release_downlink(gen1);
    assert_eq!(voice.active_downlink_key(), Some((1, 11)));

    // Active gen2 exit releases the slot so clean reconnect on (1, 11) succeeds.
    voice.release_downlink(gen2);
    assert_eq!(voice.active_downlink_key(), None);
    let (_gen3, mut rx3) = voice
        .try_acquire_downlink(1, 11)
        .ok_or("reconnect acquire failed")?;

    // Explicit stop_downlink cancels the active receiver and clears the slot.
    voice.stop_downlink();
    assert_eq!(voice.active_downlink_key(), None);
    assert!(rx2.try_recv().is_err());
    assert!(rx3.try_recv().is_ok());
    Ok(())
}
