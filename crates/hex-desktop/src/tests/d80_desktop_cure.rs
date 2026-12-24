//! D80 Demo v3.7.16 desktop bridge cure tests (`INV-D80-05`, `INV-D80-06`):
//! 1. Stale/closed parked `links.onboarding` transparently reconnects when
//!    `peer.live() == true`, while `!peer.live()` still fails closed with `Unavailable`.
//! 2. `Request::DepositCredential` tolerates a `3.5s` delay (`> 3s`, `< 10s`)
//!    without triggering `End::Lost` or killing `Peer`; real EOF still ends `Peer`.
//! 3. `SaveSpeechConfig`, `CreateService`, `UpdateService`, and `DeleteService`
//!    all use `reply_budget == Duration::from_secs(10)` and `!execution()`.
//! 4. `B05` focus `epoch` drift in `enroll_speech` and `begin` returns
//!    `ErrorCode::UserCancelled` (never `Unauthorized` / `"Untrusted daemon endpoint or proof"`),
//!    with 0 bytes sent to the daemon.
//! 5. `page` change or `!peer.live()` still strictly returns `ErrorCode::Unauthorized` (`denied()`).

use super::*;
use crate::enrollment::Binding;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use zeroize::Zeroizing;

fn desktop_for(m: &Mock) -> Desktop {
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    Desktop::new(host, Shortcut::default())
}

fn future_expiry_ms() -> Test<SafeU64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    Ok(SafeU64::new(now as u64 + 120_000)?)
}

fn speech_challenge() -> Test<SpeechCredentialChallenge> {
    Ok(SpeechCredentialChallenge {
        challenge_id: SpeechChallengeId::new(uuid::Uuid::now_v7().to_string()),
        credential_receipt_id: CredentialReceiptId::new(uuid::Uuid::now_v7().to_string()),
        provider: SpeechCredentialProvider::DoubaoSpeech,
        keychain_service: "dev.hexagon.daemon".into(),
        expires_at_ms: future_expiry_ms()?,
    })
}

fn service_challenge() -> Test<CredentialEnrollmentChallenge> {
    Ok(CredentialEnrollmentChallenge {
        credential_receipt_id: CredentialReceiptId::new(uuid::Uuid::now_v7().to_string()),
        draft_id: ServiceDraftId::new(uuid::Uuid::now_v7().to_string()),
        keychain_service: "dev.hexagon.daemon".into(),
        endpoint_preview: "https://api.example.invalid/v1/chat/completions".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        rev_binding: SafeU64::from_u32(1),
        expires_at_ms: future_expiry_ms()?,
    })
}

fn draft_binding(c: &CredentialEnrollmentChallenge) -> Binding {
    Binding::Draft {
        prepared: PreparedServiceDraft {
            draft_id: c.draft_id.clone(),
            endpoint_preview: c.endpoint_preview.clone(),
            protocol: c.protocol,
            requires_credential_enrollment: true,
            expires_at_ms: c.expires_at_ms,
        },
        target: None,
        revision: None,
        stored: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Stale/closed parked `links.onboarding` reconnects transparently when live
// ---------------------------------------------------------------------------

#[tokio::test]
async fn d80_stale_parked_onboarding_reconnects_when_live_and_fails_when_ended() -> Test {
    // (a) Parked oneshot receiver already dropped (`take.send(tx)` fails) while peer is live.
    {
        let m = mock()?;
        m.peer.links.park_stale_onboarding(true).await;
        let (link, server) = tokio::join!(m.peer.private_link(), m.accept(true));
        let link =
            link.map_err(|e| format!("expected transparent reconnect on send fail: {e:?}"))?;
        let _server = server?;
        assert!(m.peer.live());
        drop(link);
    }

    // (b) Parked task drops reply sender (`rx.await` fails) while peer is live.
    {
        let m = mock()?;
        m.peer.links.park_stale_onboarding(false).await;
        let (link, server) = tokio::join!(m.peer.private_link(), m.accept(true));
        let link = link.map_err(|e| format!("expected transparent reconnect on rx fail: {e:?}"))?;
        let _server = server?;
        assert!(m.peer.live());
        drop(link);
    }

    // (c) Negative control: when `!peer.live()`, private_link() fails closed with Unavailable
    //     and never dials a fresh connection.
    {
        let m = mock()?;
        m.peer.links.park_stale_onboarding(true).await;
        m.peer.end(wire::End::Shutdown);
        assert!(!m.peer.live());
        let err = m
            .peer
            .private_link()
            .await
            .err()
            .ok_or("expected Unavailable when peer is not live")?;
        assert_eq!(err, unavailable());
        assert_eq!(err.code, ErrorCode::BackendUnavailable);
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 2. DepositCredential with 3.5s delay (> 3s, < 10s) succeeds without End::Lost
// ---------------------------------------------------------------------------

#[tokio::test]
async fn d80_deposit_credential_3500ms_delay_succeeds_without_killing_peer() -> Test {
    assert_eq!(approval::KEYCHAIN_CONTROL_LIMIT, Duration::from_secs(10));

    let m = mock()?;
    let receipt_id = uuid::Uuid::now_v7().to_string();
    let binding_digest = [0x5au8; 32];
    let secret = b"synthetic-d80-slow-keychain-secret";
    let started = Instant::now();

    let call = enrollment::deposit(
        &m.peer,
        &receipt_id,
        binding_digest,
        Zeroizing::new(secret.to_vec()),
        &|| true,
    );
    let (result, server) = tokio::join!(call, async {
        let mut private = m.accept(true).await?;
        let header = wire::read(&mut private).await.map_err(|_| "header")?;
        let cipher = wire::read(&mut private).await.map_err(|_| "cipher")?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&header)?,
            json!({
                "DepositCredential": {
                    "receipt_id": receipt_id,
                    "binding_digest": binding_digest,
                }
            })
        );
        assert!(!cipher.windows(secret.len()).any(|w| w == secret));
        // Exceed the 3s default `wire::LIMIT`, staying well inside the 10s Keychain budget.
        tokio::time::sleep(Duration::from_millis(3500)).await;
        send(
            &mut private,
            &json!({"CredentialDeposited": {"fingerprint_redacted": "ref-0123456789ab"}}),
        )
        .await?;
        m.held.lock().await.push(private);
        Test::Ok(())
    });
    server?;

    assert!(
        started.elapsed() >= Duration::from_secs(3),
        "expected delayed deposit to exceed 3s wire::LIMIT"
    );
    assert_eq!(result, Ok("ref-0123456789ab".to_owned()));
    assert!(
        m.peer.live(),
        "3.5s DepositCredential must not trigger End::Lost or kill Peer"
    );

    // Negative control: real EOF on DepositCredential still goes through peer.transport
    // and retires Peer fail-closed.
    {
        let m_eof = mock()?;
        let eof_receipt = uuid::Uuid::now_v7().to_string();
        let call = enrollment::deposit(
            &m_eof.peer,
            &eof_receipt,
            [0x11u8; 32],
            Zeroizing::new(secret.to_vec()),
            &|| true,
        );
        let (res, server) = tokio::join!(call, async {
            let mut private = m_eof.accept(true).await?;
            let _header = wire::read(&mut private).await.map_err(|_| "header")?;
            let _cipher = wire::read(&mut private).await.map_err(|_| "cipher")?;
            drop(private);
            Test::Ok(())
        });
        server?;
        assert_eq!(res, Err(unavailable()));
        assert!(!m_eof.peer.live());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Keychain commands have 10s reply_budget and stay out of execution()
// ---------------------------------------------------------------------------

#[test]
fn d80_keychain_commands_reply_budget_10s_and_not_execution() {
    let cf = |command| ClientFrame::Command {
        request_id: RequestId::new("req-d80-budget"),
        command,
    };

    let frames = [
        cf(CommandRequest::SaveSpeechConfig {
            receipt_id: None,
            patch: SpeechConfigPatch::default(),
        }),
        cf(CommandRequest::CreateService {
            command_id: CommandId::new("cmd-d80-create"),
            draft_id: ServiceDraftId::new("draft-d80-create"),
            credential_receipt_id: None,
            enabled: true,
        }),
        cf(CommandRequest::UpdateService {
            command_id: CommandId::new("cmd-d80-update"),
            service_id: ServiceId::new("svc-d80-update"),
            expected_rev: SafeU64::from_u32(1),
            draft_id: ServiceDraftId::new("draft-d80-update"),
            credential_receipt_id: None,
        }),
        cf(CommandRequest::DeleteService {
            command_id: CommandId::new("cmd-d80-delete"),
            service_id: ServiceId::new("svc-d80-delete"),
            expected_rev: SafeU64::from_u32(1),
        }),
    ];

    for frame in &frames {
        assert!(
            !bridge::execution(frame),
            "keychain command must not enter execution() pool: {frame:?}"
        );
        assert_eq!(
            bridge::reply_budget(frame),
            Duration::from_secs(10),
            "keychain command must use 10s reply_budget: {frame:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 4. B05 focus epoch drift returns UserCancelled with 0 bytes sent to daemon
// ---------------------------------------------------------------------------

#[tokio::test]
async fn d80_b05_focus_epoch_drift_returns_user_cancelled_with_zero_bytes() -> Test {
    // (a) enroll_speech: focus epoch drifts during prompt -> UserCancelled, 0 bytes to daemon.
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let c = speech_challenge()?;
        m.peer
            .grants
            .remember_speech(d.page(), c.clone())
            .map_err(|e| format!("remember_speech failed: {e:?}"))?;

        let expected_epoch = 11u64;
        let current_epoch = Arc::new(AtomicU64::new(expected_epoch));
        let epoch_for_prompt = Arc::clone(&current_epoch);
        let page = d.page();

        let err = enrollment::enroll_speech(
            &d,
            &m.peer,
            page,
            c.provider,
            c.challenge_id.clone(),
            || {
                if d.page() != page || !m.peer.live() {
                    return Err(denied());
                }
                if current_epoch.load(Ordering::Acquire) != expected_epoch {
                    return Err(native::focus_lost_cancelled());
                }
                Ok(())
            },
            move |_body| async move {
                epoch_for_prompt.fetch_add(1, Ordering::AcqRel);
                Ok(Zeroizing::new(b"synthetic-speech-token".to_vec()))
            },
        )
        .await
        .err()
        .ok_or("expected UserCancelled on speech enroll focus drift")?;

        assert_eq!(err.code, ErrorCode::UserCancelled);
        assert_eq!(err, native::focus_lost_cancelled());
        assert!(!err.message.contains("Untrusted daemon endpoint or proof"));
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err(),
            "0 bytes may be sent to daemon on focus epoch drift"
        );
        assert!(
            m.peer
                .grants
                .take_speech(d.page(), c.challenge_id.as_str())
                .is_err()
        );
    }

    // (b) enroll_speech: focus epoch drifted before prompt -> prompt skipped, UserCancelled, 0 bytes.
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let c = speech_challenge()?;
        m.peer
            .grants
            .remember_speech(d.page(), c.clone())
            .map_err(|e| format!("remember_speech failed: {e:?}"))?;

        let prompt_called = Arc::new(AtomicBool::new(false));
        let prompt_flag = Arc::clone(&prompt_called);
        let err = enrollment::enroll_speech(
            &d,
            &m.peer,
            d.page(),
            c.provider,
            c.challenge_id.clone(),
            || -> Result<()> { Err(native::focus_lost_cancelled()) },
            move |_body| async move {
                prompt_flag.store(true, Ordering::Release);
                Ok(Zeroizing::new(b"synthetic-speech-token".to_vec()))
            },
        )
        .await
        .err()
        .ok_or("expected pre-prompt UserCancelled")?;

        assert_eq!(err.code, ErrorCode::UserCancelled);
        assert!(!prompt_called.load(Ordering::Acquire));
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }

    // (c) begin: focus epoch drifted before BeginCredentialEnrollment -> UserCancelled, 0 bytes.
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let c = service_challenge()?;
        m.peer
            .grants
            .remember(d.page(), draft_binding(&c))
            .map_err(|e| format!("remember draft failed: {e:?}"))?;
        let request = ClientFrame::Command {
            request_id: "req-d80-begin-pre".into(),
            command: CommandRequest::BeginCredentialEnrollment {
                draft_id: c.draft_id.clone(),
            },
        };
        let prompt_called = Arc::new(AtomicBool::new(false));
        let prompt_flag = Arc::clone(&prompt_called);

        let err = enrollment::begin(
            &d,
            &m.peer,
            d.page(),
            &request,
            || -> Result<()> { Err(native::focus_lost_cancelled()) },
            move |_body| async move {
                prompt_flag.store(true, Ordering::Release);
                Ok(Zeroizing::new(b"synthetic-service-key".to_vec()))
            },
        )
        .await
        .err()
        .ok_or("expected UserCancelled before begin RPC")?;

        assert_eq!(err.code, ErrorCode::UserCancelled);
        assert_eq!(err, native::focus_lost_cancelled());
        assert!(!err.message.contains("Untrusted daemon endpoint or proof"));
        assert!(!prompt_called.load(Ordering::Acquire));
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err(),
            "0 bytes may be sent to daemon when focus already drifted before begin()"
        );
    }

    // (d) begin: focus epoch drifts during prompt -> UserCancelled, 0 deposit bytes sent.
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let c = service_challenge()?;
        m.peer
            .grants
            .remember(d.page(), draft_binding(&c))
            .map_err(|e| format!("remember draft failed: {e:?}"))?;
        let request = ClientFrame::Command {
            request_id: "req-d80-begin-post".into(),
            command: CommandRequest::BeginCredentialEnrollment {
                draft_id: c.draft_id.clone(),
            },
        };
        let reply = ServerFrame::CommandAck {
            request_id: "req-d80-begin-post".into(),
            result: CommandResponse::CredentialEnrollmentStarted {
                challenge: c.clone(),
            },
        };
        let expected_epoch = 29u64;
        let current_epoch = Arc::new(AtomicU64::new(expected_epoch));
        let epoch_for_prompt = Arc::clone(&current_epoch);
        let page = d.page();

        let call = enrollment::begin(
            &d,
            &m.peer,
            page,
            &request,
            || {
                if d.page() != page || !m.peer.live() {
                    return Err(denied());
                }
                if current_epoch.load(Ordering::Acquire) != expected_epoch {
                    return Err(native::focus_lost_cancelled());
                }
                Ok(())
            },
            move |_body| async move {
                epoch_for_prompt.fetch_add(1, Ordering::AcqRel);
                Ok(Zeroizing::new(b"synthetic-service-key".to_vec()))
            },
        );
        let (result, server) = tokio::join!(call, async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, request);
            send(&mut io, &reply).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;

        let err = result
            .err()
            .ok_or("expected UserCancelled after prompt focus drift in begin()")?;
        assert_eq!(err.code, ErrorCode::UserCancelled);
        assert_eq!(err, native::focus_lost_cancelled());
        assert!(!err.message.contains("Untrusted daemon endpoint or proof"));
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err(),
            "0 private deposit bytes may be sent after focus drift in begin()"
        );
        assert!(m.peer.grants.take(d.page(), c.draft_id.as_str()).is_err());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// 5. page change or !peer.live() strictly returns Unauthorized (denied())
// ---------------------------------------------------------------------------

#[tokio::test]
async fn d80_page_change_or_dead_peer_still_returns_unauthorized() -> Test {
    // (a) enroll_speech: page navigation -> Unauthorized (even if focus also drifted).
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let page = d.page();
        let c = speech_challenge()?;
        m.peer
            .grants
            .remember_speech(page, c.clone())
            .map_err(|e| format!("remember_speech failed: {e:?}"))?;
        d.navigate();

        let err = enrollment::enroll_speech(
            &d,
            &m.peer,
            page,
            c.provider,
            c.challenge_id.clone(),
            || -> Result<()> {
                // Even if caller's focus check would report UserCancelled,
                // enroll_speech checks state.page() != page first and returns denied().
                Err(native::focus_lost_cancelled())
            },
            |_body| async move { Ok(Zeroizing::new(b"synthetic-speech-token".to_vec())) },
        )
        .await
        .err()
        .ok_or("expected Unauthorized on page change")?;
        assert_eq!(err, denied());
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }

    // (b) enroll_speech: !peer.live() -> Unauthorized (even if focus also drifted).
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let page = d.page();
        let c = speech_challenge()?;
        m.peer
            .grants
            .remember_speech(page, c.clone())
            .map_err(|e| format!("remember_speech failed: {e:?}"))?;
        m.peer.end(wire::End::Shutdown);

        let err = enrollment::enroll_speech(
            &d,
            &m.peer,
            page,
            c.provider,
            c.challenge_id.clone(),
            || -> Result<()> { Err(native::focus_lost_cancelled()) },
            |_body| async move { Ok(Zeroizing::new(b"synthetic-speech-token".to_vec())) },
        )
        .await
        .err()
        .ok_or("expected Unauthorized when peer is dead")?;
        assert_eq!(err, denied());
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }

    // (c) begin: page navigation -> Unauthorized (even if focus also drifted).
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let page = d.page();
        let c = service_challenge()?;
        m.peer
            .grants
            .remember(page, draft_binding(&c))
            .map_err(|e| format!("remember draft failed: {e:?}"))?;
        let request = ClientFrame::Command {
            request_id: "req-d80-begin-nav".into(),
            command: CommandRequest::BeginCredentialEnrollment {
                draft_id: c.draft_id.clone(),
            },
        };
        d.navigate();

        let err = enrollment::begin(
            &d,
            &m.peer,
            page,
            &request,
            || -> Result<()> { Err(native::focus_lost_cancelled()) },
            |_body| async move { Ok(Zeroizing::new(b"synthetic-service-key".to_vec())) },
        )
        .await
        .err()
        .ok_or("expected Unauthorized on page change in begin()")?;
        assert_eq!(err, denied());
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }

    // (d) begin: !peer.live() -> Unauthorized (even if focus also drifted).
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let page = d.page();
        let c = service_challenge()?;
        m.peer
            .grants
            .remember(page, draft_binding(&c))
            .map_err(|e| format!("remember draft failed: {e:?}"))?;
        let request = ClientFrame::Command {
            request_id: "req-d80-begin-dead".into(),
            command: CommandRequest::BeginCredentialEnrollment {
                draft_id: c.draft_id.clone(),
            },
        };
        m.peer.end(wire::End::Shutdown);

        let err = enrollment::begin(
            &d,
            &m.peer,
            page,
            &request,
            || -> Result<()> { Err(native::focus_lost_cancelled()) },
            |_body| async move { Ok(Zeroizing::new(b"synthetic-service-key".to_vec())) },
        )
        .await
        .err()
        .ok_or("expected Unauthorized when peer is dead in begin()")?;
        assert_eq!(err, denied());
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }

    Ok(())
}
