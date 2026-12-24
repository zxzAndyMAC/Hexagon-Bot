//! D81 Stage 1 protocol & desktop bridge contract tests (`INV-D81-08`, `INV-D81-09`):
//! 1. `DeleteSpeechCredential` uses `reply_budget == Duration::from_secs(10)` and stays
//!    outside `execution()`.
//! 2. `bridge::renderer_command` and `Lane::Command.validate` accept `DeleteSpeechCredential`.
//! 3. Response pairing accepts `DeleteSpeechCredential <-> SpeechCredentialDeleted` and
//!    rejects mismatched responses (both unit-level and over authenticated mock UDS).
//! 4. `G08` (`INV-D81-09`): focus-epoch drift in `media::batch` picker/paste gates returns
//!    `ErrorCode::UserCancelled` (never `"Untrusted daemon endpoint or proof"`), with 0
//!    dialog/read/upload side effects; document/page/peer integrity failures remain
//!    strictly fail-closed `ErrorCode::Unauthorized` (`denied()`).

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const ALL_SPEECH_PROVIDERS: [SpeechCredentialProvider; 5] = [
    SpeechCredentialProvider::DoubaoSpeech,
    SpeechCredentialProvider::GroqStt,
    SpeechCredentialProvider::BailianAsr,
    SpeechCredentialProvider::OpenAiSpeech,
    SpeechCredentialProvider::ElevenLabs,
];

fn sample_speech_config(provider: SpeechCredentialProvider) -> SpeechConfigView {
    SpeechConfigView {
        stt_provider_key_states: vec![SpeechProviderKeyEntry {
            provider,
            key_state: ServiceKeyState::Missing,
        }],
        tts_engine: None,
        doubao_config: DoubaoSpeechConfig::default(),
        allow_local_tts_fallback: true,
    }
}

// ---------------------------------------------------------------------------
// 1. DeleteSpeechCredential: 10s reply_budget, !execution(), validation PASS
// ---------------------------------------------------------------------------

#[test]
fn d81_delete_speech_credential_budget_validation_and_pairing() {
    for provider in ALL_SPEECH_PROVIDERS {
        let cmd = CommandRequest::DeleteSpeechCredential { provider };
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-d81-del-speech"),
            command: cmd.clone(),
        };

        assert!(
            !bridge::execution(&frame),
            "DeleteSpeechCredential must not enter execution() slow lane"
        );
        assert_eq!(
            bridge::reply_budget(&frame),
            Duration::from_secs(10),
            "DeleteSpeechCredential must use 10s Keychain reply_budget"
        );
        assert!(
            bridge::renderer_command(&cmd).is_ok(),
            "renderer_command must permit DeleteSpeechCredential"
        );
        assert!(
            Lane::Command.validate(&frame).is_ok(),
            "Lane::Command.validate must accept DeleteSpeechCredential"
        );

        let config = sample_speech_config(provider);
        let matching_ack = CommandResponse::SpeechCredentialDeleted {
            config: config.clone(),
        };
        assert!(
            bridge::w35_pair_command(&cmd, &matching_ack),
            "DeleteSpeechCredential must pair with SpeechCredentialDeleted"
        );

        // Negative controls: mismatched responses MUST fail pairing.
        let mismatched = [
            CommandResponse::SpeechConfigSaved { config },
            CommandResponse::VoiceSynthesisCancelled {
                session_id: "sess-d81".into(),
                utterance_seq: SafeU64::from_u32(1),
            },
            CommandResponse::BotDeleted {
                bot_id: BotId::new("bot-d81"),
            },
        ];
        for wrong in &mismatched {
            assert!(
                !bridge::w35_pair_command(&cmd, wrong),
                "DeleteSpeechCredential must reject mismatched response {wrong:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 2. End-to-end mock UDS CommandAck pairing for DeleteSpeechCredential
// ---------------------------------------------------------------------------

#[tokio::test]
async fn d81_delete_speech_credential_wire_pairing_accepts_match_and_rejects_mismatch() -> Test {
    // (a) Matching SpeechCredentialDeleted succeeds.
    {
        let m = mock()?;
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-d81-ok"),
            command: CommandRequest::DeleteSpeechCredential {
                provider: SpeechCredentialProvider::DoubaoSpeech,
            },
        };
        let reply = ServerFrame::CommandAck {
            request_id: RequestId::new("req-d81-ok"),
            result: CommandResponse::SpeechCredentialDeleted {
                config: sample_speech_config(SpeechCredentialProvider::DoubaoSpeech),
            },
        };
        let (res, server) = tokio::join!(Lane::Command.call(&m.peer, &frame), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, frame);
            send(&mut io, &reply).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(res, Ok(reply));
    }

    // (b) Mismatched SpeechConfigSaved fails closed with UnknownSideEffectInFlight.
    {
        let m = mock()?;
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-d81-bad"),
            command: CommandRequest::DeleteSpeechCredential {
                provider: SpeechCredentialProvider::GroqStt,
            },
        };
        let wrong_reply = ServerFrame::CommandAck {
            request_id: RequestId::new("req-d81-bad"),
            result: CommandResponse::SpeechConfigSaved {
                config: sample_speech_config(SpeechCredentialProvider::GroqStt),
            },
        };
        let (res, server) = tokio::join!(Lane::Command.call(&m.peer, &frame), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, frame);
            send(&mut io, &wrong_reply).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        let err = res
            .err()
            .ok_or("expected mismatched CommandAck to be rejected")?;
        assert_eq!(err.code, ErrorCode::UnknownSideEffectInFlight);
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 3. G08 (INV-D81-09): Focus drift -> UserCancelled; doc/peer failure -> Unauthorized
// ---------------------------------------------------------------------------

#[test]
fn d81_g08_pick_integrity_separates_focus_drift_from_doc_peer_failure() -> Test {
    // Both valid -> Ok.
    assert_eq!(media::batch::check_pick_integrity(true, true), Ok(()));

    // Doc/peer valid, focus drifted -> UserCancelled (never proof error).
    let focus_err = media::batch::check_pick_integrity(true, false)
        .err()
        .ok_or("expected UserCancelled on focus drift")?;
    assert_eq!(focus_err.code, ErrorCode::UserCancelled);
    assert_eq!(focus_err, native::focus_lost_cancelled());
    assert!(
        !focus_err
            .message
            .contains("Untrusted daemon endpoint or proof"),
        "focus drift must never report untrusted proof error"
    );

    // Doc/peer invalid -> Unauthorized regardless of focus state.
    for focus_matches in [true, false] {
        let auth_err = media::batch::check_pick_integrity(false, focus_matches)
            .err()
            .ok_or("expected Unauthorized on document/peer failure")?;
        assert_eq!(auth_err, denied());
        assert_eq!(auth_err.code, ErrorCode::Unauthorized);
    }

    // classify_pick_failure reclassifies denied() ONLY when doc/peer valid & focus drifted.
    assert_eq!(
        media::batch::classify_pick_failure(denied(), true, false),
        native::focus_lost_cancelled()
    );
    assert_eq!(
        media::batch::classify_pick_failure(denied(), false, false),
        denied()
    );
    assert_eq!(
        media::batch::classify_pick_failure(denied(), true, true),
        denied()
    );
    let other = ProtocolError::new(ErrorCode::ValidationFailed, "unsupported");
    assert_eq!(
        media::batch::classify_pick_failure(other.clone(), true, false),
        other
    );

    // drag.m split: [HexagonNative focus] == 0 returns -2 -> UserCancelled; -1 stays Unauthorized.
    let picker_focus = media::picker::map_picker_count(-2)
        .err()
        .ok_or("expected UserCancelled for drag.m -2")?;
    assert_eq!(picker_focus, native::focus_lost_cancelled());
    assert_eq!(picker_focus.code, ErrorCode::UserCancelled);
    assert!(
        !picker_focus
            .message
            .contains("Untrusted daemon endpoint or proof")
    );
    assert_eq!(media::picker::map_picker_count(-1), Err(denied()));

    Ok(())
}

#[tokio::test]
async fn d81_g08_paste_image_checked_focus_drift_vs_doc_peer_failure() -> Test {
    // (a) Pre-read focus drift -> UserCancelled, 0 disk/clipboard read.
    {
        let m = mock()?;
        let ticket = m
            .peer
            .batches
            .begin(1)
            .map_err(|e| format!("begin batch failed: {e:?}"))?;
        let read_called = Arc::new(AtomicBool::new(false));
        let read_flag = Arc::clone(&read_called);
        let err = media::batch::paste_image_checked(
            &ticket,
            || media::batch::check_pick_integrity(true, false),
            move || {
                media::batch::check_pick_integrity(true, false)?;
                read_flag.store(true, Ordering::Release);
                Ok(vec![1, 2, 3])
            },
        )
        .await
        .err()
        .ok_or("expected UserCancelled on pre-read focus drift")?;
        assert_eq!(err, native::focus_lost_cancelled());
        assert_eq!(err.code, ErrorCode::UserCancelled);
        assert!(!err.message.contains("Untrusted daemon endpoint or proof"));
        assert!(!read_called.load(Ordering::Acquire));
        let _ = ticket.finish::<()>(Ok(()));
    }

    // (b) Focus drifts during clipboard read -> UserCancelled, bytes discarded.
    {
        let m = mock()?;
        let ticket = m
            .peer
            .batches
            .begin(1)
            .map_err(|e| format!("begin batch failed: {e:?}"))?;
        let expected_epoch = 41u64;
        let current_epoch = Arc::new(AtomicU64::new(expected_epoch));
        let epoch_in_read = Arc::clone(&current_epoch);
        let err = media::batch::paste_image_checked(
            &ticket,
            || {
                media::batch::check_pick_integrity(
                    m.peer.live(),
                    current_epoch.load(Ordering::Acquire) == expected_epoch,
                )
            },
            move || {
                epoch_in_read.fetch_add(1, Ordering::AcqRel);
                Ok(vec![0x89, b'P', b'N', b'G'])
            },
        )
        .await
        .err()
        .ok_or("expected UserCancelled on mid-read focus drift")?;
        assert_eq!(err, native::focus_lost_cancelled());
        assert_eq!(err.code, ErrorCode::UserCancelled);
        assert!(!err.message.contains("Untrusted daemon endpoint or proof"));
        let _ = ticket.finish::<()>(Ok(()));
    }

    // (c) Document/peer invalidated during read (even if focus also drifted) -> Unauthorized.
    {
        let m = mock()?;
        let ticket = m
            .peer
            .batches
            .begin(1)
            .map_err(|e| format!("begin batch failed: {e:?}"))?;
        m.peer.end(wire::End::Shutdown);
        let err = media::batch::paste_image_checked(
            &ticket,
            || media::batch::check_pick_integrity(m.peer.live(), false),
            || Ok(vec![0x89, b'P', b'N', b'G']),
        )
        .await
        .err()
        .ok_or("expected Unauthorized when peer is dead")?;
        assert_eq!(err, denied());
        assert_eq!(err.code, ErrorCode::Unauthorized);
        let _ = ticket.finish::<()>(Ok(()));
    }

    // (d) Healthy document/peer & matching focus -> returns clipboard bytes.
    {
        let m = mock()?;
        let ticket = m
            .peer
            .batches
            .begin(1)
            .map_err(|e| format!("begin batch failed: {e:?}"))?;
        let bytes = media::batch::paste_image_checked(
            &ticket,
            || media::batch::check_pick_integrity(m.peer.live(), true),
            || Ok(vec![0x89, b'P', b'N', b'G']),
        )
        .await
        .map_err(|e| format!("expected healthy paste to succeed: {e:?}"))?;
        assert_eq!(bytes, vec![0x89, b'P', b'N', b'G']);
        let _ = ticket.finish::<()>(Ok(()));
    }

    Ok(())
}
