//! D78 Demo v3.7.14 desktop bridge cure tests (`INV-D78-02`, `INV-D78-06`,
//! `INV-D78-07`, `INV-D78-08`):
//! - D78-P0-1: `Reply::KeychainUnavailable` serde + `enrollment::deposit` /
//!   `enroll_speech` error split & `epoch` drift rejection
//! - D78-P0-2: Hiring command `reply_budget` stratification (55s)
//! - D78-P0-5: `media::picker::map_picker_count` focus-loss `-2` -> `UserCancelled`
//! - D78-P1-2: 7-locale recovery dialog calibration, `recovery_summary` mapping,
//!   and readable workspace `display_name` resolution replacing raw `dir-...` hashes.

use super::*;
use crate::native::text::Language;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

const ALL_LANGUAGES: [Language; 7] = [
    Language::Hans,
    Language::Hant,
    Language::En,
    Language::Ja,
    Language::Es,
    Language::Pt,
    Language::Fr,
];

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

fn recovery_entry(scope_id: Option<WorkspaceScopeId>, summary: &str) -> NeedsYouEntry {
    NeedsYouEntry {
        item_id: NeedsYouEntryId::new(uuid::Uuid::now_v7().to_string()),
        title: "Recovery review".into(),
        summary: summary.to_owned(),
        severity: NeedsYouSeverity::High,
        workspace_scope_id: scope_id,
        bot_id: None,
        detail: NeedsYouDetail::RecoveryCheckpoint {
            entry: RecoveryCheckpointSummary {
                command_id: "cmd-recovery-01".into(),
                action_id: "act-recovery-01".into(),
                session_id: "sess-recovery-01".into(),
                turn_id: "turn-recovery-01".into(),
                attempt_count: 1,
                max_recovery_attempts: 3,
                status: RecoveryCheckpointStatus::Review,
                disposition: RecoveryDispositionKind::OutcomeUnknownReview {
                    reasons: vec![RecoveryHumanReviewReason::UnknownExternalWrite],
                },
                has_unknown_external_write: true,
                has_pending_human_approval: false,
                idempotent_safe: false,
                summary: summary.to_owned(),
            },
        },
        requires_host_approval_receipt: true,
        rev: SafeU64::from_u32(1),
        created_at_ms: SafeU64::from_u32(1_000),
    }
}

// ---------------------------------------------------------------------------
// 1. D78-P0-1: Reply::KeychainUnavailable serde & enrollment::deposit split
// ---------------------------------------------------------------------------

#[test]
fn d78_p0_1_reply_keychain_unavailable_json_contract() -> Test {
    let parsed: approval::Reply = serde_json::from_str("\"KeychainUnavailable\"")?;
    assert_eq!(parsed, approval::Reply::KeychainUnavailable);

    let rejected: approval::Reply = serde_json::from_str("\"Rejected\"")?;
    assert_eq!(rejected, approval::Reply::Rejected);

    // `deny_unknown_fields` continues rejecting unknown variants and extra fields.
    assert!(serde_json::from_str::<approval::Reply>("\"UnknownVariant\"").is_err());
    assert!(
        serde_json::from_str::<approval::Reply>(
            r#"{"CredentialDeposited":{"fingerprint_redacted":"ref-0123456789ab","extra":1}}"#,
        )
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn d78_p0_1_deposit_splits_keychain_unavailable_from_rejected() -> Test {
    let secret_marker = "sk-synthetic-secret-do-not-leak";

    // (a) Reply::KeychainUnavailable -> ErrorCode::BackendUnavailable ("Keychain storage unavailable"),
    //     with 0 secret bytes and 0 UUIDs in the returned error message.
    {
        let m = mock()?;
        let receipt_id = uuid::Uuid::now_v7().to_string();
        let binding_digest = [0x42u8; 32];
        let call = enrollment::deposit(
            &m.peer,
            &receipt_id,
            binding_digest,
            Zeroizing::new(secret_marker.as_bytes().to_vec()),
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
            assert!(
                !cipher
                    .windows(secret_marker.len())
                    .any(|w| w == secret_marker.as_bytes())
            );
            send(&mut private, &"KeychainUnavailable").await?;
            m.held.lock().await.push(private);
            Test::Ok(())
        });
        server?;
        let err = result
            .err()
            .ok_or("expected BackendUnavailable for KeychainUnavailable")?;
        assert_eq!(err.code, ErrorCode::BackendUnavailable);
        assert_eq!(err.message, "Keychain storage unavailable");
        assert!(!err.message.contains(secret_marker));
        assert!(!err.message.contains(&receipt_id));
    }

    // (b) Negative control: Reply::Rejected -> ErrorCode::Unauthorized
    //     ("Untrusted daemon endpoint or proof").
    {
        let m = mock()?;
        let receipt_id = uuid::Uuid::now_v7().to_string();
        let binding_digest = [0x24u8; 32];
        let call = enrollment::deposit(
            &m.peer,
            &receipt_id,
            binding_digest,
            Zeroizing::new(secret_marker.as_bytes().to_vec()),
            &|| true,
        );
        let (result, server) = tokio::join!(call, async {
            let mut private = m.accept(true).await?;
            let _header = wire::read(&mut private).await.map_err(|_| "header")?;
            let _cipher = wire::read(&mut private).await.map_err(|_| "cipher")?;
            send(&mut private, &"Rejected").await?;
            m.held.lock().await.push(private);
            Test::Ok(())
        });
        server?;
        let err = result.err().ok_or("expected Unauthorized for Rejected")?;
        assert_eq!(err, denied());
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert_eq!(err.message, "Untrusted daemon endpoint or proof");
    }

    // (c) Positive control via enroll_speech -> returns redacted fingerprint only.
    {
        let m = mock()?;
        let d = desktop_for(&m);
        let c = speech_challenge()?;
        m.peer
            .grants
            .remember_speech(d.page(), c.clone())
            .map_err(|e| format!("remember_speech failed: {e:?}"))?;
        let call = enrollment::enroll_speech(
            &d,
            &m.peer,
            d.page(),
            c.provider,
            c.challenge_id.clone(),
            || true,
            |_body| async move { Ok(Zeroizing::new(secret_marker.as_bytes().to_vec())) },
        );
        let (result, server) = tokio::join!(call, async {
            let mut private = m.accept(true).await?;
            let _header = wire::read(&mut private).await.map_err(|_| "header")?;
            let _cipher = wire::read(&mut private).await.map_err(|_| "cipher")?;
            send(
                &mut private,
                &json!({"CredentialDeposited": {"fingerprint_redacted": "ref-0123456789ab"}}),
            )
            .await?;
            m.held.lock().await.push(private);
            Test::Ok(())
        });
        server?;
        let enrolled = result.map_err(|e| format!("enroll_speech failed: {e:?}"))?;
        assert_eq!(enrolled.credential_receipt_id, c.credential_receipt_id);
        assert_eq!(enrolled.provider, c.provider);
        assert_eq!(enrolled.fingerprint_redacted, "ref-0123456789ab");
    }

    Ok(())
}

#[tokio::test]
async fn d78_p0_1_speech_enroll_rejects_epoch_drift_without_deposit() -> Test {
    let m = mock()?;
    let d = desktop_for(&m);
    let c = speech_challenge()?;
    m.peer
        .grants
        .remember_speech(d.page(), c.clone())
        .map_err(|e| format!("remember_speech failed: {e:?}"))?;

    let expected_epoch = 7u64;
    let current_epoch = Arc::new(AtomicU64::new(expected_epoch));
    let epoch_for_live = Arc::clone(&current_epoch);
    let epoch_for_prompt = Arc::clone(&current_epoch);

    let result = enrollment::enroll_speech(
        &d,
        &m.peer,
        d.page(),
        c.provider,
        c.challenge_id.clone(),
        move || epoch_for_live.load(Ordering::Acquire) == expected_epoch,
        move |_body| async move {
            // Simulate focus drift occurring while the secure prompt was open.
            epoch_for_prompt.fetch_add(1, Ordering::AcqRel);
            Ok(Zeroizing::new(b"synthetic-speech-token".to_vec()))
        },
    )
    .await;

    assert_eq!(result, Err(denied()));
    // No private UDS connection may be attempted after focus epoch drift.
    assert!(
        timeout(Duration::from_millis(20), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. D78-P0-2: Hiring command reply budget stratification (55s)
// ---------------------------------------------------------------------------

#[test]
fn d78_p0_2_hiring_reply_budget_stratification() {
    let cf = |command| ClientFrame::Command {
        request_id: RequestId::new("req-d78-budget"),
        command,
    };
    let hid = HiringId::new("hire-d78-01");
    let bid = BotId::new("bot-d78-01");

    let start = cf(CommandRequest::StartHiringSession {
        role_intent: "Systems Rust engineer".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    });
    let swap = cf(CommandRequest::SwapHiringCandidate {
        hiring_id: hid.clone(),
        negative_tags: vec![CandidateRejectTag::TooVerbose],
        note: None,
    });
    assert!(bridge::execution(&start));
    assert!(bridge::execution(&swap));
    assert_eq!(bridge::reply_budget(&start), Duration::from_secs(55));
    assert_eq!(bridge::reply_budget(&swap), Duration::from_secs(55));

    // Negative controls: other execution/fast/probe commands retain their stratified budgets.
    let interview = cf(CommandRequest::SendInterviewTurn {
        hiring_id: hid.clone(),
        text: "Explain ownership.".into(),
        voice_audio_token: None,
        speak_reply: false,
    });
    let peer_review = cf(CommandRequest::RequestHiringPeerReview {
        hiring_id: hid.clone(),
        reviewer_bot_ids: vec![bid],
        focus_question: None,
    });
    let cancel = cf(CommandRequest::CancelHiringSession {
        hiring_id: hid,
        reason: HiringCancelReason::UserCancelled,
    });
    let speech_probe = cf(CommandRequest::TestSpeechRoute {
        kind: SpeechRouteTestKind::Tts,
        tts_resource_id: Some(DoubaoTtsResourceId::SeedTts30),
        speaker_id: Some("zh_female_test_01".into()),
    });

    assert_eq!(bridge::reply_budget(&interview), Duration::from_secs(30));
    assert_eq!(bridge::reply_budget(&peer_review), Duration::from_secs(30));
    assert_eq!(bridge::reply_budget(&cancel), wire::LIMIT);
    assert_eq!(bridge::reply_budget(&speech_probe), Duration::from_secs(15));
}

// ---------------------------------------------------------------------------
// 3. D78-P0-5: NSOpenPanel focus-loss (-2) maps to UserCancelled
// ---------------------------------------------------------------------------

#[test]
fn d78_p0_5_picker_focus_loss_mapping() -> Test {
    let focus_err = media::picker::map_picker_count(-2)
        .err()
        .ok_or("expected Err for count == -2")?;
    assert_eq!(focus_err.code, ErrorCode::UserCancelled);
    assert_eq!(
        focus_err.message,
        native::text::current().focus_lost_cancelled()
    );
    assert!(
        !focus_err
            .message
            .contains("Untrusted daemon endpoint or proof")
    );

    let cancel_err = media::picker::map_picker_count(0)
        .err()
        .ok_or("expected Err for count == 0")?;
    assert_eq!(cancel_err, native::cancelled());
    assert_eq!(cancel_err.code, ErrorCode::UserCancelled);

    // Negative controls: invariant/count violation (-1, -3) stays denied().
    assert_eq!(media::picker::map_picker_count(-1), Err(denied()));
    assert_eq!(media::picker::map_picker_count(-3), Err(denied()));

    // Positive controls: valid file counts succeed.
    assert_eq!(media::picker::map_picker_count(1), Ok(1));
    assert_eq!(media::picker::map_picker_count(128), Ok(128));
    Ok(())
}

// ---------------------------------------------------------------------------
// 4. D78-P1-2: 7-locale recovery dialog calibration & readable workspace name
// ---------------------------------------------------------------------------

#[test]
fn d78_p1_2_native_text_seven_locales_recovery_calibration() -> Test {
    assert_eq!(Language::Hans.resume(), "确认已核查并解锁");
    assert_eq!(Language::En.resume(), "Confirm reviewed & unlock");

    let known_summaries = [
        "Live external write requires reconciliation",
        "Unverified effect — read-only reconciliation required",
        "External write requires reconciliation",
        "Separate approval required",
        "Local projection",
        "Unverified native turn completion — read-only reconciliation required",
        "Unverified native write/command outcome — read-only reconciliation required",
        "Native process group cleanup unconfirmed — read-only reconciliation required",
        "Read-only reconciliation required",
    ];

    for lang in ALL_LANGUAGES {
        assert_ne!(lang.tool_label("native"), "native");
        let process = lang
            .process_cleanup((&"S", &"T", &"C", &"A", &1))
            .map_err(|e| format!("{e:?}"))?;
        assert!(
            ![
                "工作区",
                "工作區",
                "外部写入",
                "外部寫入",
                "workspace",
                "external write"
            ]
            .iter()
            .any(|w| process.contains(w))
        );
        let resume = lang.resume();
        assert!(
            !resume.trim().is_empty(),
            "resume must be non-empty for {lang:?}"
        );
        assert!(
            !resume.contains("{{") && !resume.contains("}}"),
            "resume contains raw placeholder for {lang:?}: {resume}"
        );

        let body = lang
            .recovery((
                &lang.recovery_summary(known_summaries[0]),
                &"sess-01",
                &"turn-01",
                &"cmd-01",
                &"act-01",
                &1u32,
                &lang.flag(true),
            ))
            .map_err(|e| format!("recovery render failed for {lang:?}: {e:?}"))?;
        assert!(
            !body.contains("Resume creates a new attempt"),
            "misleading English attempt wording must be removed for {lang:?}"
        );
        assert!(
            !body.contains("恢复会创建一次新尝试") && !body.contains("恢復會建立一次新嘗試"),
            "misleading CJK attempt wording must be removed for {lang:?}"
        );
        assert!(!body.contains("{{") && !body.contains("}}"));

        for raw in known_summaries {
            let localized = lang.recovery_summary(raw);
            assert!(
                !localized.trim().is_empty(),
                "recovery_summary({raw:?}) empty for {lang:?}"
            );
            assert!(
                lang.known_recovery_summary(raw).is_some(),
                "known summary {raw:?} must resolve via static table for {lang:?}"
            );
            if lang != Language::En {
                assert_ne!(
                    localized, raw,
                    "non-English locale {lang:?} must localize known summary {raw:?}"
                );
            }
        }

        // INV-D78-08 negative control: arbitrary or template-like text is NEVER
        // interpreted as a template key and passes through literally.
        for untrusted in ["{{scope}}", "native.resume", "Custom unknown summary"] {
            assert_eq!(lang.known_recovery_summary(untrusted), None);
            assert_eq!(lang.recovery_summary(untrusted), untrusted);
        }
    }
    Ok(())
}

#[tokio::test]
async fn d78_p1_2_recovery_confirm_resolves_workspace_name_and_falls_back() -> Test {
    let raw_scope_id = WorkspaceScopeId::new("dir-db2c1ed4a0b1c2d3e4f5a6b7c8d9e0f1");
    let dir_scope = WorkspaceScope::Directory {
        scope_id: raw_scope_id.clone(),
        dir_hash: Sha256Hex::new("a".repeat(64)),
        display_name: "demo-workspace".into(),
    };

    // Pure formatting check across all 7 locales.
    for lang in ALL_LANGUAGES {
        assert_eq!(
            approval::format_recovery_scope(lang, Some(&raw_scope_id), Some("demo-workspace")),
            "demo-workspace"
        );
        assert_eq!(
            approval::format_recovery_scope(lang, Some(&raw_scope_id), None),
            raw_scope_id.as_str()
        );
        assert_eq!(
            approval::format_recovery_scope(lang, None, None),
            lang.unbound()
        );
    }

    // End-to-end approval::dispatch:
    // (a) Bound workspace resolves readable display_name replacing raw `dir-...` hash.
    // (b) Missing workspace gracefully falls back to raw scope_id without failing.
    for (workspaces, expect_readable) in [(vec![dir_scope], true), (vec![], false)] {
        let m = mock()?;
        let d = desktop_for(&m);
        let item = recovery_entry(
            Some(raw_scope_id.clone()),
            "External write requires reconciliation",
        );
        let frame = ClientFrame::Command {
            request_id: "req-d78-rec".into(),
            command: CommandRequest::ResolveNeedsYou {
                item_id: item.item_id.clone(),
                decision: NeedsYouDecision::ConfirmRecovery {
                    decision: RecoveryHumanDecision::ConfirmResume,
                    new_command_id: None,
                },
                note: None,
                host_approval_receipt_id: None,
            },
        };

        let expected_scope_id = raw_scope_id.clone();
        let call = approval::dispatch(
            &d,
            &m.peer,
            approval::Intent::Command(Box::new(frame)),
            || true,
            move |body| async move {
                let lang = native::text::current();
                assert!(!body.contains("Resume creates a new attempt"));
                assert!(body.contains(lang.resume()));
                assert!(
                    body.contains(lang.recovery_summary("External write requires reconciliation",))
                );
                if expect_readable {
                    assert!(
                        body.contains("demo-workspace"),
                        "expected readable workspace display_name in body: {body}"
                    );
                    assert!(
                        !body.contains(expected_scope_id.as_str()),
                        "raw dir-... hash should be replaced by display_name in body: {body}"
                    );
                } else {
                    assert!(
                        body.contains(expected_scope_id.as_str()),
                        "expected graceful fallback to scope_id in body: {body}"
                    );
                }
                Ok(())
            },
        );

        let (actual, server) = tokio::join!(call, async {
            let mut q = m.accept(true).await?;

            // 1. Initial ListNeedsYou
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::ListNeedsYou { .. },
            } = read(&mut q).await?
            else {
                return Err("expected first ListNeedsYou".into());
            };
            send(
                &mut q,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::NeedsYouList {
                        entries: vec![item.clone()],
                    },
                },
            )
            .await?;

            // 2. ListBoundWorkspaces for readable workspace name resolution
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::ListBoundWorkspaces,
            } = read(&mut q).await?
            else {
                return Err("expected ListBoundWorkspaces".into());
            };
            send(
                &mut q,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::BoundWorkspaces { workspaces },
                },
            )
            .await?;

            // 3. Re-read ListNeedsYou after user confirmation
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::ListNeedsYou { .. },
            } = read(&mut q).await?
            else {
                return Err("expected second ListNeedsYou".into());
            };
            send(
                &mut q,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::NeedsYouList {
                        entries: vec![item.clone()],
                    },
                },
            )
            .await?;

            // 4. Private control AttestHumanApproval
            let mut private = m.accept(true).await?;
            let bytes = wire::read(&mut private).await.map_err(|_| "proof")?;
            let proof: serde_json::Value = serde_json::from_slice(&bytes)?;
            assert_eq!(
                proof["AttestHumanApproval"]["kind"],
                "NeedsYouRecoveryConfirm"
            );
            let receipt = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
            send(&mut private, &json!({"ApprovalAttested": receipt})).await?;

            // 5. Authorized ResolveNeedsYou command
            let mut c = m.accept(true).await?;
            let sent = read(&mut c).await?;
            let ClientFrame::Command {
                request_id,
                command:
                    CommandRequest::ResolveNeedsYou {
                        host_approval_receipt_id: Some(actual_receipt),
                        ..
                    },
            } = sent
            else {
                return Err("expected ResolveNeedsYou with receipt".into());
            };
            assert_eq!(actual_receipt, receipt);
            let ack = ServerFrame::CommandAck {
                request_id,
                result: CommandResponse::NeedsYouResolved {
                    receipt: NeedsYouResolutionReceipt {
                        item_id: item.item_id.clone(),
                        host_approval_receipt_id: Some(receipt),
                        resolved_at_ms: SafeU64::from_u32(1),
                    },
                },
            };
            send(&mut c, &ack).await?;
            m.held.lock().await.extend([q, private, c]);
            Test::Ok(ack)
        });

        assert_eq!(actual, Ok(server?));
    }

    Ok(())
}
