use super::*;
use stream::Pipe;

fn quota(b: &str) -> Vec<QuotaWindow> {
    [("5h", 18000), ("7d", 604800)]
        .into_iter()
        .map(|(name, duration): (&str, u32)| QuotaWindow {
            backend_id: Some(b.into()),
            pool_ref: "pool".into(),
            metric: "tokens".into(),
            window_id: name.into(),
            duration_s: Some(duration.into()),
            remaining_bps: Some(4000),
            reset_at_ms: None,
            observed_at_ms: 1.into(),
            valid_until_ms: None,
            source: "ledger".into(),
            trust_tier: QuotaTrustTier::LocalLedger,
            enforcement: QuotaEnforcement::Informational,
            burn_rate_eta_s: None,
        })
        .collect()
}

fn awake(mode: KeepAwakeMode) -> KeepAwakeState {
    KeepAwakeState {
        mode,
        active_assertion: false,
        active_task_count: 0,
        expires_at_ms: None,
        last_error: None,
    }
}

pub(super) fn plan(b: &str) -> BackendUpdatePlan {
    BackendUpdatePlan {
        plan_id: "plan".into(),
        backend_id: b.into(),
        from_version: Some("1".into()),
        target_version: "2".into(),
        channel: "stable".into(),
        install_path_kind: BackendInstallPathKind::Managed,
        expected_pin: "a".repeat(64).into(),
        display_command: "display only".into(),
        rollback_hint: "rollback".into(),
        runnable: true,
        expires_at_ms: SafeU64::MAX,
    }
}

pub(super) fn progress(p: &str, b: &str, n: u32) -> StreamPayload {
    StreamPayload::BackendUpdateProgress {
        event: BackendUpdateProgressEvent {
            plan_id: p.into(),
            backend_id: b.into(),
            seq: n.into(),
            stage: BackendUpdateStage::Installing,
            log_lines: vec![],
            done: false,
            error: None,
            timestamp_ms: 1.into(),
        },
    }
}

#[tokio::test]
async fn dual_windows_power_and_update_rpc() -> Test {
    let windows = |b: &str| S::QuotaWindows {
        backend_id: Some("b".into()),
        windows: quota(b),
        observed_at_ms: 1.into(),
    };
    rpc::query_pair(
        Q::GetQuotaWindows {
            backend_id: Some("b".into()),
        },
        windows("b"),
        [windows("wrong")],
    )
    .await?;
    use KeepAwakeMode::*;
    rpc::query_pair(Q::GetKeepAwake, S::KeepAwake { state: awake(Off) }, []).await?;
    rpc::command_pair(
        C::SetKeepAwakeMode {
            mode: AutoWhileActive,
            ttl_ms: None,
            reason: None,
        },
        A::KeepAwakeUpdated {
            state: awake(AutoWhileActive),
        },
        [A::KeepAwakeUpdated { state: awake(Off) }],
    )
    .await?;
    let updates = |b: &str| S::BackendUpdateList {
        updates: vec![BackendUpdateInfo {
            backend_id: b.into(),
            installed_version: None,
            latest_version: None,
            channel: "stable".into(),
            install_path_kind: BackendInstallPathKind::Managed,
            status: BackendUpdateStatus::Unknown,
            release_summary_lines: vec![],
            checked_at_ms: 1.into(),
            reason: None,
        }],
    };
    rpc::query_pair(
        Q::CheckBackendUpdate {
            backend_id: Some("b".into()),
        },
        updates("b"),
        [updates("wrong")],
    )
    .await?;
    rpc::command_pair(
        C::PrepareBackendUpdate {
            backend_id: "b".into(),
        },
        A::BackendUpdatePrepared { plan: plan("b") },
        [A::BackendUpdatePrepared {
            plan: plan("wrong"),
        }],
    )
    .await?;
    Ok(())
}

pub(super) async fn rejects(pipe: &mut Pipe, frame: ServerFrame) -> Test {
    send(&mut pipe.io, &frame).await?;
    pipe.terminal(ServerFrame::Error {
        request_id: None,
        subscription_id: Some("sub".into()),
        error: invalid(),
    })
    .await
}

#[tokio::test]
async fn snapshot_scopes_and_unsubscribe() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let windows = |b: &str| StreamPayload::QuotaWindowsChanged {
        backend_id: Some("b".into()),
        windows: quota(b),
        observed_at_ms: 1.into(),
    };
    let mut q = Pipe::open(
        &m,
        &d,
        StreamTopic::QuotaWindows {
            backend_id: Some("b".into()),
        },
        "sub",
        Some(2.into()),
    )
    .await?;
    q.deliver(&event("sub", 7, windows("b"))).await?;
    rejects(&mut q, event("sub", 8, windows("c"))).await?;
    let mut k = Pipe::open(&m, &d, StreamTopic::KeepAwake, "power", None).await?;
    k.deliver(&event(
        "power",
        1,
        StreamPayload::KeepAwakeChanged {
            state: awake(KeepAwakeMode::Off),
        },
    ))
    .await?;
    k.cancel(&d).await
}

#[tokio::test]
async fn update_owner_first_frame_epoch_gap_and_resync() -> Test {
    let topic = StreamTopic::BackendUpdate {
        plan_id: "plan".into(),
    };
    for (outer, bad) in [
        (1, progress("plan", "other", 1)),
        (1, progress("wrong", "b", 1)),
        (1, progress("plan", "b", 2)),
        (2, progress("plan", "b", 2)),
    ] {
        let m = mock()?;
        let d = desktop(&m);
        assert!(m.peer.plan(&"plan".into()).is_none());
        assert_eq!(m.peer.remember_plan(d.page(), &plan("b")), Ok(()));
        assert!(m.peer.remember_plan(d.page(), &plan("other")).is_err());
        assert_eq!(m.peer.claim(d.page() + 1, &plan("b")), Err(denied()));
        let mut p = Pipe::open(&m, &d, topic.clone(), "sub", Some(0.into())).await?;
        rejects(&mut p, event("sub", outer, bad)).await?;
    }
    let m = mock()?;
    let d = desktop(&m);
    let mut p = Pipe::open(&m, &d, topic.clone(), "sub", None).await?;
    p.deliver(&event("sub", 1, progress("plan", "b", 1)))
        .await?;
    rejects(&mut p, event("sub", 2, progress("plan", "other", 2))).await?;
    let mut p = Pipe::open(&m, &d, topic, "resume", Some(2.into())).await?;
    p.deliver(&event("resume", 3, progress("plan", "b", 3)))
        .await?;
    let resync = ServerFrame::ResyncRequired {
        subscription_id: "resume".into(),
        reason: "gap".into(),
        current_head_seq: 12.into(),
    };
    send(&mut p.io, &resync).await?;
    p.terminal(resync).await
}

use crate::approval::{self, Intent};
use serde_json::json;
use tauri::ipc::InvokeBody;

fn reviewed(recovery: bool) -> Test<NeedsYouEntry> {
    let (json, _) = include_str!("../../attestation-vectors.txt")
        .lines()
        .nth(4)
        .and_then(|s| s.rsplit_once(' '))
        .ok_or("item")?;
    let mut item: NeedsYouEntry = serde_json::from_str(json)?;
    if recovery {
        item.detail = NeedsYouDetail::RecoveryCheckpoint {
            entry: RecoveryCheckpointSummary {
                command_id: "original".into(),
                action_id: "action".into(),
                session_id: "session".into(),
                turn_id: "turn".into(),
                attempt_count: 1,
                max_recovery_attempts: 3,
                status: RecoveryCheckpointStatus::Review,
                disposition: RecoveryDispositionKind::OutcomeUnknownReview {
                    reasons: vec![RecoveryHumanReviewReason::UnknownExternalWrite],
                },
                has_unknown_external_write: true,
                has_pending_human_approval: false,
                idempotent_safe: false,
                summary: "Offline review".into(),
            },
        };
    } else if let NeedsYouDetail::HookApproval { summary } = &mut item.detail {
        summary.expires_at_ms = Some(SafeU64::MAX);
    }
    Ok(item)
}

async fn list(io: &mut UnixStream, item: &NeedsYouEntry) -> Test {
    let ClientFrame::Query {
        request_id,
        query: Q::ListNeedsYou {
            include_resolved: false,
            ..
        },
    } = read(io).await?
    else {
        return Err("authority required".into());
    };
    send(
        io,
        &ServerFrame::QueryResult {
            request_id,
            result: S::NeedsYouList {
                entries: vec![item.clone()],
            },
        },
    )
    .await
}

fn resolve(item: &NeedsYouEntry, decision: NeedsYouDecision, note: Option<String>) -> ClientFrame {
    ClientFrame::Command {
        request_id: "rpc".into(),
        command: C::ResolveNeedsYou {
            item_id: item.item_id.clone(),
            decision,
            note,
            host_approval_receipt_id: None,
        },
    }
}

#[tokio::test]
async fn approval_binds_normalized_decision_and_note_through_consumption() -> Test {
    for recovery in [
        None,
        Some(RecoveryHumanDecision::ConfirmResume),
        Some(RecoveryHumanDecision::Abandon),
    ] {
        for note in ["  keep this exact note  ", "  \t"] {
            let m = mock()?;
            let d = desktop(&m);
            let item = reviewed(recovery.is_some())?;
            let choose = |new_command_id| {
                recovery.map_or(NeedsYouDecision::Approve, |decision| {
                    NeedsYouDecision::ConfirmRecovery {
                        decision,
                        new_command_id,
                    }
                })
            };
            let input = resolve(&item, choose(Some("renderer".into())), Some(note.into()));
            let call = approval::dispatch(
                &d,
                &m.peer,
                Intent::Command(Box::new(input)),
                || true,
                |body| async move {
                    assert!(body.contains(if recovery.is_some() {
                        "original"
                    } else {
                        "SHA-256"
                    }));
                    assert!(!body.contains("renderer"));
                    Ok(())
                },
            );
            let (actual, server) = tokio::join!(call, async {
                let mut q = m.accept(true).await?;
                list(&mut q, &item).await?;
                if recovery.is_some() {
                    let ClientFrame::Query {
                        request_id,
                        query: Q::ListBoundWorkspaces,
                    } = read(&mut q).await?
                    else {
                        return Err("expected ListBoundWorkspaces".into());
                    };
                    send(
                        &mut q,
                        &ServerFrame::QueryResult {
                            request_id,
                            result: S::BoundWorkspaces { workspaces: vec![] },
                        },
                    )
                    .await?;
                }
                list(&mut q, &item).await?;
                let mut private = m.accept(true).await?;
                let bytes = wire::read(&mut private).await.map_err(|_| "proof")?;
                let proof: serde_json::Value = serde_json::from_slice(&bytes)?;
                let decision = choose(None);
                let normalized = (!note.trim().is_empty()).then(|| note.to_string());
                let kind = if recovery.is_some() {
                    "NeedsYouRecoveryConfirm"
                } else {
                    "NeedsYouHookApproval"
                };
                assert_eq!(
                    proof,
                    json!({"AttestHumanApproval":{"kind":kind,"target_id":item.item_id,"resource_digest":approval::digest(&item).map_err(|_|"item")?,"expected_rev_or_pin":"1","decision_digest":approval::digest(&(&decision,&normalized)).map_err(|_|"decision")?}})
                );
                let receipt = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
                send(&mut private, &json!({"ApprovalAttested":receipt})).await?;
                let mut c = m.accept(true).await?;
                let frame = read(&mut c).await?;
                let ClientFrame::Command {
                    command:
                        C::ResolveNeedsYou {
                            decision: sent,
                            note: n,
                            host_approval_receipt_id: Some(id),
                            ..
                        },
                    ..
                } = &frame
                else {
                    return Err("missing receipt".into());
                };
                assert_eq!((sent, n, id), (&decision, &normalized, &receipt));
                assert_eq!(d.request(Lane::Command, frame).await, Err(denied()));
                let result = ServerFrame::CommandAck {
                    request_id: "rpc".into(),
                    result: A::NeedsYouResolved {
                        receipt: NeedsYouResolutionReceipt {
                            item_id: item.item_id.clone(),
                            host_approval_receipt_id: Some(receipt),
                            resolved_at_ms: 1.into(),
                        },
                    },
                };
                send(&mut c, &result).await?;
                m.held.lock().await.extend([q, private, c]);
                Test::Ok(result)
            });
            assert_eq!(actual, Ok(server?));
        }
    }
    Ok(())
}

#[tokio::test]
async fn approval_rejects_wrong_kind_cancel_reload_and_changed_revision() -> Test {
    for mode in 0..4 {
        let m = mock()?;
        let d = desktop(&m);
        let page = d.page();
        let mut item = reviewed(mode == 0)?;
        let f = resolve(&item, NeedsYouDecision::Approve, None);
        let (result, server) = tokio::join!(
            approval::dispatch(
                &d,
                &m.peer,
                Intent::Command(Box::new(f)),
                || d.page() == page,
                |_| async {
                    assert_ne!(mode, 0);
                    if mode == 1 {
                        return Err(native::cancelled());
                    }
                    if mode == 2 {
                        d.navigate();
                    }
                    Ok(())
                }
            ),
            async {
                let mut q = m.accept(true).await?;
                list(&mut q, &item).await?;
                if mode == 3 {
                    item.rev = 2.into();
                    list(&mut q, &item).await?;
                }
                Test::Ok(q)
            }
        );
        let _q = server?;
        assert_eq!(
            result,
            Err(if mode == 1 {
                native::cancelled()
            } else {
                denied()
            })
        );
        assert!(
            timeout(Duration::from_millis(20), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn native_allowlist_never_accepts_renderer_proofs_or_keys() -> Test {
    let item = reviewed(false)?;
    let mut args = json!({"frame":resolve(&item,NeedsYouDecision::Approve,None)});
    let parse = |v| approval::intent("hex_native_command", &InvokeBody::Json(v));
    assert!(parse(args.clone()).is_ok());
    args["frame"]["command"]["host_approval_receipt_id"] = json!(uuid::Uuid::now_v7().to_string());
    assert!(parse(args).is_err());
    let f = ClientFrame::Command {
        request_id: "rpc".into(),
        command: C::BeginCredentialEnrollment {
            draft_id: "draft".into(),
        },
    };
    let mut args = json!({"frame":f});
    assert!(parse(args.clone()).is_ok());
    args["frame"]["command"]["api_key"] = json!("synthetic");
    assert!(parse(args).is_err());
    Ok(())
}

pub(super) async fn independent_lanes(m: &Mock, d: &Desktop) -> Test {
    let q = |query| ClientFrame::Query {
        query,
        request_id: "q".into(),
    };
    let c = |command| ClientFrame::Command {
        command,
        request_id: "c".into(),
    };
    for (lane, req, reply) in [
        (
            Lane::Query,
            q(Q::ListServices),
            ServerFrame::QueryResult {
                request_id: "q".into(),
                result: S::ServiceList { services: vec![] },
            },
        ),
        (
            Lane::Command,
            c(C::CancelComposerDraft {
                draft_id: "d".into(),
            }),
            ServerFrame::CommandAck {
                request_id: "c".into(),
                result: A::ComposerDraftCancelled {
                    draft_id: "d".into(),
                },
            },
        ),
        (
            Lane::Command,
            c(input("x".into())),
            ServerFrame::CommandAck {
                request_id: "c".into(),
                result: A::PtyInputAccepted {
                    pty_session_id: "p".into(),
                    lane: PtyInputLane::Express,
                    accepted_bytes: 1.into(),
                },
            },
        ),
        (
            Lane::Command,
            c(C::EmergencyStopCua { session_id: None }),
            stop_ack("c".into(), CuaRunState::Idle),
        ),
    ] {
        let (result, server) = tokio::join!(d.request(lane, req.clone()), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, req);
            send(&mut io, &reply).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(result, Ok(reply));
    }
    Ok(())
}

#[tokio::test]
async fn slow_execution_saturation_reserves_read_stop_cancel_and_pty() -> Test {
    let m = mock()?;
    let d = Arc::new(desktop(&m));
    let mut jobs = vec![];
    let q = |query| ClientFrame::Query {
        query,
        request_id: "q".into(),
    };
    let c = |command| ClientFrame::Command {
        command,
        request_id: "c".into(),
    };
    let catalog = q(Q::FetchServiceModels {
        service_or_draft_id: "service".into(),
        cursor: None,
    });
    for (lane, f) in [
        (
            Lane::Command,
            c(C::TestService {
                service_or_draft_id: "service".into(),
                mode: ServiceTestMode::Catalog,
                model_id: None,
            }),
        ),
        (Lane::Query, catalog.clone()),
        (Lane::Query, q(Q::CheckBackendUpdate { backend_id: None })),
    ] {
        let state = d.clone();
        let copy = f.clone();
        let task = tokio::spawn(async move { state.request(lane, copy).await });
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, f);
        jobs.push((io, task, if lane == Lane::Command { "c" } else { "q" }));
    }
    assert_eq!(d.request(Lane::Query, catalog).await, Err(busy()));
    independent_lanes(&m, &d).await?;
    tokio::time::sleep(wire::LIMIT + Duration::from_millis(60)).await;
    for (mut io, task, id) in jobs {
        let error = ProtocolError::new(
            if id == "c" {
                ErrorCode::Unauthorized
            } else {
                ErrorCode::Conflict
            },
            "Known rejection",
        )
        .with_details("safe");
        send(
            &mut io,
            &ServerFrame::Error {
                request_id: Some(id.into()),
                subscription_id: None,
                error: error.clone(),
            },
        )
        .await?;
        assert_eq!(task.await?, Err(error));
        m.held.lock().await.push(io);
    }
    assert!(m.peer.live());
    Ok(())
}

#[tokio::test]
async fn backend_confirmation_checks_pin_and_does_not_time_out_live_progress() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let p = plan("b");
    m.peer.remember_plan(d.page(), &p).map_err(|_| "plan")?;
    let intent = |pin: &str| {
        approval::intent(
            "hex_confirm_backend_update",
            &InvokeBody::Json(json!({"requestId":"update","planId":p.plan_id,"expectedPin":pin})),
        )
        .map_err(|_| "intent")
    };
    let bad = intent(&"b".repeat(64))?;
    let rejected = approval::dispatch(
        &d,
        &m.peer,
        bad,
        || true,
        |_| async { Err(native::cancelled()) },
    )
    .await;
    assert_eq!(rejected, Err(denied()));
    let mut stream = Pipe::open(
        &m,
        &d,
        StreamTopic::BackendUpdate {
            plan_id: p.plan_id.clone(),
        },
        "live",
        None,
    )
    .await?;
    let call = approval::dispatch(
        &d,
        &m.peer,
        intent(p.expected_pin.as_str())?,
        || true,
        |body| async move {
            assert!(body.contains("display only") && body.contains("SHA-256"));
            Ok(())
        },
    );
    let (actual, server) = tokio::join!(call, async {
        let mut a = m.accept(true).await?;
        let data = wire::read(&mut a).await.map_err(|_| "proof")?;
        let proof: serde_json::Value = serde_json::from_slice(&data)?;
        assert_eq!(proof["AttestHumanApproval"]["kind"], "BackendUpdateConfirm");
        let id = uuid::Uuid::now_v7().to_string();
        send(&mut a, &json!({"ApprovalAttested":id})).await?;
        let mut c = m.accept(true).await?;
        let req = read(&mut c).await?;
        assert_eq!(
            req,
            ClientFrame::Command {
                request_id: "update".into(),
                command: C::ConfirmBackendUpdate {
                    plan_id: p.plan_id.clone(),
                    expected_pin: p.expected_pin.clone(),
                    approval_receipt_id: id.into()
                }
            }
        );
        assert_eq!(d.request(Lane::Command, req).await, Err(denied()));
        stream
            .deliver(&event("live", 1, progress("plan", "b", 1)))
            .await?;
        tokio::time::sleep(wire::LIMIT + Duration::from_millis(70)).await;
        stream
            .deliver(&event("live", 2, progress("plan", "b", 2)))
            .await?;
        let ack = ServerFrame::CommandAck {
            request_id: "update".into(),
            result: A::BackendUpdateConfirmed {
                plan_id: p.plan_id.clone(),
                backend_id: p.backend_id.clone(),
                started_at_ms: 1.into(),
            },
        };
        send(&mut c, &ack).await?;
        m.held.lock().await.extend([a, c]);
        Test::Ok(ack)
    });
    assert_eq!(actual, Ok(server?));
    assert_eq!(m.peer.claim(d.page(), &p), Err(denied()));
    stream.cancel(&d).await
}

#[tokio::test]
async fn managed_default_launch_uses_only_run_and_private_bootstrap() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let path = home.join("hex-daemon");
    fs::write(
        &path,
        br#"#!/bin/sh
test "$#" -eq 1 && test "$1" = "$HOME/.hexagon/v2/run" || exit 2
test -z "$CARGO_TARGET_DIR$TMPDIR$RUST_TEST_THREADS" || exit 3
n=$(/usr/bin/wc -c)
/bin/sleep 3.15
test "$n" -eq 32 && echo ok >checked
"#,
    )?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let h = Host::new(home.clone(), path);
    assert!(h.peer().await.is_err());
    assert_eq!(fs::read_to_string(home.join("checked"))?, "ok\n");
    Ok(())
}

pub(super) fn service_view(service: &str) -> ServiceView {
    ServiceView {
        id: service.into(),
        rev: 1.into(),
        preset_id: None,
        brand_key: None,
        name: "Offline".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        endpoint_display: "https://example.invalid".into(),
        enabled: true,
        key_state: ServiceKeyState::Missing,
        test_state: ServiceTestState::Untested,
        model_count: 0,
        is_background_utility: false,
        is_image_generation: false,
    }
}

#[tokio::test]
async fn services_and_model_selection_check_nested_owners() -> Test {
    let changed = |service: &str| StreamPayload::ServiceChanged {
        event: ServiceChangedEvent {
            kind: ServiceChangeKind::Updated,
            service_id: "s".into(),
            rev: 1.into(),
            timestamp_ms: 1.into(),
            service: Some(service_view(service)),
        },
    };
    let resolved = |session: &str| StreamPayload::ModelSelectionResolved {
        selection: Box::new(ResolvedModelSelection {
            session_id: session.into(),
            bot_id: "bot".into(),
            rev: 1.into(),
            saved_backend_id: "b".into(),
            saved_model_id: "m".into(),
            saved_effort: None,
            next_turn_backend_id: "b".into(),
            next_turn_model_id: "m".into(),
            next_turn_effort: None,
            active_backend_id: None,
            active_model_id: None,
            active_effort: None,
            applied_policy: MidTurnSwitchPolicy::NextTurnOnly,
            resolved_at_ms: 1.into(),
        }),
        handoff: None,
    };
    for (topic, good, bad) in [
        (StreamTopic::ServiceEvents, changed("s"), changed("other")),
        (
            StreamTopic::ModelSelection {
                session_id: "session".into(),
            },
            resolved("session"),
            resolved("other"),
        ),
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let mut pipe = Pipe::open(&m, &d, topic, "sub", None).await?;
        pipe.deliver(&event("sub", 1, good)).await?;
        rejects(&mut pipe, event("sub", 2, bad)).await?;
    }
    Ok(())
}

#[test]
fn notifications_require_consent_and_deduplicate_by_turn_and_revision() -> Test {
    let notifications = native::Notifications::default();
    let done = event(
        "sub",
        1,
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnCompleted {
                session_id: "s".into(),
                turn_id: "t".into(),
                bot_id: "b".into(),
                attempt_epoch: 1.into(),
                seq: 1.into(),
                committed_seq: 1.into(),
                active_generation_ms: 1.into(),
                output_tokens: 1.into(),
                live_tok_per_sec: 1.0,
            },
        },
    );
    let inbox = |rev: u32| -> Test<_> {
        let mut item = reviewed(false)?;
        item.rev = rev.into();
        Ok(ServerFrame::QueryResult {
            request_id: "inbox".into(),
            result: S::NeedsYouList {
                entries: vec![item],
            },
        })
    };
    assert_eq!(notifications.classify(&done), None);
    assert_eq!(notifications.classify(&inbox(1)?), None);
    notifications.set_enabled(true);
    assert_eq!(notifications.classify(&done), Some(false));
    assert_eq!(notifications.classify(&done), None);
    assert_eq!(notifications.classify(&inbox(1)?), Some(true));
    assert_eq!(notifications.classify(&inbox(1)?), None);
    assert_eq!(notifications.classify(&inbox(2)?), Some(true));
    Ok(())
}

#[tokio::test]
async fn probe_deadline_counts_setup_and_only_sent_commands_are_unknown() -> Test {
    let c = |command| ClientFrame::Command {
        request_id: "c".into(),
        command,
    };
    let q = |query| ClientFrame::Query {
        request_id: "q".into(),
        query,
    };
    for (lane, frame, expected) in [
        (
            Lane::Command,
            c(C::TestService {
                service_or_draft_id: "s".into(),
                mode: ServiceTestMode::Catalog,
                model_id: None,
            }),
            bridge::unconfirmed(),
        ),
        (
            Lane::Query,
            q(Q::FetchServiceModels {
                service_or_draft_id: "s".into(),
                cursor: None,
            }),
            unavailable(),
        ),
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let mut snapshot = Pipe::open(&m, &d, StreamTopic::UsageMicroCard, "sub", None).await?;
        let (actual, server) = tokio::join!(
            lane.call_at(
                &m.peer,
                &frame,
                Instant::now() - bridge::PROBE_LIMIT + Duration::from_millis(500),
                None
            ),
            async {
                let mut io = m.accept(true).await?;
                assert_eq!(read(&mut io).await?, frame);
                if lane == Lane::Query {
                    io.write_all(&[0, 0]).await?;
                }
                assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
                Test::Ok(())
            }
        );
        server?;
        assert_eq!(actual, Err(expected));
        assert!(m.peer.live());
        snapshot.deliver(&tick(&"sub".into(), 9)).await?;
        snapshot.cancel(&d).await?;
    }
    Ok(())
}

#[tokio::test]
async fn workspace_file_rpc_checks_session_scope_relative_path_and_bytes() -> Test {
    let scope = WorkspaceScopeId::new("a".repeat(64));
    let list = Q::ListWorkspaceFiles {
        session_id: "s".into(),
        scope_id: scope.clone(),
        rel_dir: Some("src".into()),
        max_entries: Some(1),
    };
    let files = |scope_id, rel: &str| S::WorkspaceFiles {
        scope_id,
        entries: vec![WorkspaceFileEntry {
            rel_path: rel.into(),
            name: "f".into(),
            is_dir: false,
            size_bytes: Some(3.into()),
            git_status: None,
        }],
    };
    rpc::query_pair(
        list,
        files(scope.clone(), "src/f"),
        [
            files("other".into(), "src/f"),
            files(scope.clone(), "other/f"),
        ],
    )
    .await?;
    let hash = Sha256Hex::new("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    let read = Q::ReadWorkspaceFile {
        session_id: "s".into(),
        scope_id: scope.clone(),
        rel_path: "src/f".into(),
        max_bytes: Some(3),
    };
    let file = |rel: &str, text: &str| S::WorkspaceFileContent {
        file: WorkspaceFileContent {
            rel_path: rel.into(),
            content_utf8: text.into(),
            sha256: hash.clone(),
            size_bytes: 3.into(),
            truncated: false,
        },
    };
    rpc::query_pair(
        read,
        file("src/f", "abc"),
        [
            file("other", "abc"),
            file("src/f", "abd"),
            file("src/f", "ab"),
        ],
    )
    .await?;
    let write = |session: &str, rel: &str, text: String| C::WriteWorkspaceFile {
        session_id: session.into(),
        scope_id: scope.clone(),
        rel_path: rel.into(),
        content_utf8: text,
        expected_sha256: Some(hash.clone()),
    };
    let saved = |rel: &str, n: u32| A::WorkspaceFileWritten {
        result: WorkspaceFileWriteResult {
            rel_path: rel.into(),
            bytes_written: n.into(),
            sha256: hash.clone(),
        },
    };
    rpc::command_pair(
        write("s", "src/f", "abc".into()),
        saved("src/f", 3),
        [saved("src/f", 2), saved("other", 3)],
    )
    .await?;
    for path in ["/root", "src/../x", "src//x", "x\\y"] {
        assert!(!v3::valid_command(&write("s", path, String::new())));
    }
    assert!(!v3::valid_command(&write("", "f", String::new())));
    assert!(v3::valid_command(&write("s", "f", "界".repeat(16384))));
    assert!(!v3::valid_command(&write("s", "f", "界".repeat(16385))));
    let oversized = ClientFrame::Command {
        request_id: "r".into(),
        command: write("s", "f", "\"".repeat(48 * 1024)),
    };
    assert!(wire::encode(&oversized).is_err());
    let mut missing = serde_json::to_value(write("s", "f", String::new()))?;
    missing
        .as_object_mut()
        .ok_or("object")?
        .remove("session_id");
    assert!(serde_json::from_value::<C>(missing).is_err());
    Ok(())
}

#[test]
fn reply_is_anchored_to_session_and_unicode_excerpt_limit() {
    let mut r = ReplyReference {
        target_session_id: "s".into(),
        target_seq: 1.into(),
        author_display: "Member".into(),
        excerpt: "界".repeat(240),
    };
    assert!(v3::reply(&"s".into(), &r));
    assert!(!v3::reply(&"other".into(), &r));
    r.excerpt.push('x');
    assert!(!v3::reply(&"s".into(), &r));
    r.excerpt = "api_key=synthetic".into();
    assert!(!v3::reply(&"s".into(), &r));
}

#[tokio::test]
async fn all_29_authenticated_sockets_include_monitor_and_both_stops() -> Test {
    full_pool(false, 12).await
}

#[tokio::test(flavor = "current_thread")]
async fn standards_cancelled_handoff_never_opens_a_thirtieth_socket() -> Test {
    full_pool(true, 12).await
}

#[tokio::test]
async fn inv_v410_sec10_twenty_streams_share_socket_limit_and_recover() -> Test {
    full_pool(false, crate::streams::MAX_STREAMS).await
}

#[tokio::test]
async fn inv_v410_sec10_lock_at_capacity_yields_and_resumes_one_stream() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut stream = Pipe::open(&m, &d, StreamTopic::KeepAwake, "lock", None).await?;
    let mut occupied = Vec::new();
    for _ in 0..25 {
        occupied.push(m.peer.links.reserve_socket().map_err(|_| "slot")?);
    }
    assert!(m.peer.links.reserve_socket().is_err());
    let started = Instant::now();
    let (sent, served) = tokio::join!(
        crate::wake_monitor::send_zero_secret_leases(
            &m.peer,
            SecretLeaseZeroizeReason::ScreenLocked
        ),
        async {
            let mut io = m.accept(true).await?;
            assert_eq!(stream.io.try_read(&mut [0])?, 0);
            assert!(m.peer.links.reserve_socket().is_err());
            let body = wire::read(&mut io).await.map_err(|_| "zeroize")?;
            assert!(String::from_utf8(body)?.contains("ZeroSecretLeases"));
            send(&mut io, &"Ok").await
        }
    );
    served?;
    sent.map_err(|_| "lock")?;
    assert!(started.elapsed() < Duration::from_millis(100));
    stream.io = m.accept(true).await?;
    assert!(
        matches!(read(&mut stream.io).await?,ClientFrame::Subscribe{subscription_id,..} if subscription_id.as_str()=="lock")
    );
    stream.cancel(&d).await?;
    assert!(m.peer.links.reserve_socket().is_ok());
    Ok(())
}

async fn full_pool(cancel_handoff: bool, stream_count: usize) -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut monitor = watch(&m, 0, 1).await?;
    let key = Shortcut::mock(|_| true);
    monitor.apply(&key).await?;
    let ack = monitor.ack(17, true).await?;
    send(&mut monitor.io, &ack).await?;
    let mut streams = Vec::new();
    for i in 0..stream_count {
        let topic = if stream_count == 12 {
            StreamTopic::KeepAwake
        } else {
            match i {
                8 => StreamTopic::SessionTimeline {
                    session_id: "s".into(),
                },
                9 => StreamTopic::WorkspaceDiagnostics {
                    workspace_scope_id: "scope".into(),
                },
                10 => StreamTopic::BrowserStatus {
                    session_id: "s".into(),
                },
                11 => StreamTopic::GroupTasks { group_id: None },
                12.. => StreamTopic::PtyOutput {
                    pty_session_id: format!("pty-{i}").into(),
                },
                _ => StreamTopic::KeepAwake,
            }
        };
        streams.push(Pipe::open(&m, &d, topic, &format!("power-{i}"), None).await?);
    }
    let q = |query| ClientFrame::Query {
        request_id: "q".into(),
        query,
    };
    let c = |command| ClientFrame::Command {
        request_id: "c".into(),
        command,
    };
    let slow = q(Q::FetchServiceModels {
        service_or_draft_id: "s".into(),
        cursor: None,
    });
    let mut requests = vec![q(Q::ListServices); 5];
    if stream_count == 12 {
        requests.extend(vec![slow.clone(); 3]);
        requests.extend([
            c(input("x".into())),
            c(input("y".into())),
            c(C::CancelComposerDraft {
                draft_id: "d".into(),
            }),
            c(C::BindWorkspacePath {
                raw_path: "unused".into(),
            }),
            ClientFrame::Ping { seq: 0 },
        ]);
    }
    let mut sockets = Vec::new();
    for request in &requests {
        let (client, server) = tokio::join!(m.peer.lease(request), m.accept(true));
        sockets.push((client.map_err(|_| "slot")?, server?));
    }
    let (private, server) = tokio::join!(m.peer.private_link(), m.accept(true));
    sockets.push((private.map_err(|_| "control")?, server?));
    assert_eq!(
        d.streams
            .subscribe(
                m.clone(),
                Arc::new(|_| Ok(())),
                Some(StreamTopic::ServiceEvents),
                None,
                None
            )
            .await,
        Err(busy())
    );
    assert!(matches!(m.peer.private_link().await,Err(e) if e==busy()));
    assert!(matches!(m.peer.lease(&slow).await,Err(e) if e==busy()));
    let slots = Arc::new(Semaphore::new(1));
    let native = native_press(&key, &slots);
    let (ui, served) = tokio::join!(d.request(Lane::Command, bridge::emergency()), async {
        let mut first = m.accept(true).await?;
        let mut second = m.accept(true).await?;
        assert_eq!(
            streams.len() + sockets.len() + [&monitor.io, &first, &second].len(),
            29
        );
        assert_eq!(
            d.request(Lane::Command, bridge::emergency()).await,
            Err(busy())
        );
        if cancel_handoff {
            use std::os::fd::AsFd;
            let listener =
                std::os::unix::net::UnixListener::from(m.listener.as_fd().try_clone_to_owned()?);
            let (private, mut old) = sockets.pop().ok_or("private")?;
            private.park();
            // No runtime yield until both the cancellation and reborrow are observed.
            tokio::select! {
                biased;
                _ = m.peer.private_link() => return Err("handoff did not suspend".into()),
                _ = std::future::ready(()) => {}
            }
            assert!(
                matches!(old.try_read(&mut [0]), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
            );
            let mut next = std::pin::pin!(m.peer.private_link());
            let rejected = tokio::select! {
                biased;
                result = &mut next => matches!(result, Err(e) if e == busy()),
                _ = std::future::ready(()) => false
            };
            assert!(
                matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock),
                "opened socket 30"
            );
            assert!(rejected);
            assert_eq!(timeout(wire::LIMIT, old.read(&mut [0])).await??, 0);
            let (new, server) = tokio::join!(m.peer.private_link(), m.accept(true));
            sockets.push((new.map_err(|_| "capacity leaked")?, server?));
            assert_eq!(sockets.len() + streams.len() + 3, 29);
            assert!(m.peer.live());
        }
        for io in [&mut first, &mut second] {
            let ClientFrame::Command {
                request_id,
                command: C::EmergencyStopCua { .. },
            } = read(io).await?
            else {
                return Err("stop".into());
            };
            send(io, &outcome(request_id, CuaStopOutcome::Stopped)).await?;
        }
        Test::Ok(())
    });
    served?;
    assert!(ui.is_ok());
    assert!(matches!(native.await?, ServerFrame::CommandAck { .. }));
    if stream_count == crate::streams::MAX_STREAMS {
        let (client, mut server) = sockets.pop().ok_or("private")?;
        client.park();
        assert!(matches!(m.peer.lease(&slow).await,Err(e) if e==busy()));
        let private = m.peer.private_link().await.map_err(|_| "reuse")?;
        drop(private);
        assert_eq!(timeout(wire::LIMIT, server.read(&mut [0])).await??, 0);
        let (client, server) = tokio::join!(m.peer.lease(&slow), m.accept(true));
        sockets.push((client.map_err(|_| "recovery")?, server?));
        assert_eq!(sockets.len() + streams.len(), 26);
    }
    for pipe in &mut streams {
        pipe.cancel(&d).await?;
    }
    m.peer.end(wire::End::Shutdown);
    monitor.task.await?;
    Ok(())
}

#[tokio::test]
async fn bot_default_workspace_none_preserves_only_on_update() -> Test {
    let scope = WorkspaceScopeId::new("a".repeat(64));
    let bot = |id: &str, default_workspace_id| A::BotSaved {
        bot: Bot {
            bot_id: id.into(),
            display_name: "Member".into(),
            color_token: "accent".into(),
            fallback_chain_id: "chain".into(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            soul: Soul {
                markdown: "Be concise.".into(),
                soul_rev: 1.into(),
                estimated_tokens: 3,
                updated_at_ms: 1.into(),
            },
            default_workspace_id,
            capability_overrides: vec![],
            estimated_mcp_context_tokens: 0,
            look_around: Default::default(),
            avatar: None,
            persona: None,
            created_at_ms: 1.into(),
            updated_at_ms: 1.into(),
        },
    };
    let upsert = |bot_id, default_workspace_id| C::UpsertBot {
        bot_id,
        display_name: "Member".into(),
        color_token: "accent".into(),
        soul_markdown: "Be concise.".into(),
        fallback_chain_id: "chain".into(),
        tool_permissions: ToolPermissionProfile::ReadOnly,
        default_workspace_id,
        capability_overrides: None,
        look_around: None,
    };
    let mut raw = serde_json::to_value(upsert(Some("b".into()), None))?;
    assert_eq!(
        raw.get("default_workspace_id"),
        Some(&serde_json::Value::Null)
    );
    let m = mock()?;
    let d = desktop(&m);
    let mut io = None;
    for omitted in [false, true] {
        if omitted {
            raw.as_object_mut()
                .ok_or("object")?
                .remove("default_workspace_id");
        }
        for prior in [Some(scope.clone()), None] {
            let frame = ClientFrame::Command {
                request_id: "rpc".into(),
                command: serde_json::from_value(raw.clone())?,
            };
            let ack = ServerFrame::CommandAck {
                request_id: "rpc".into(),
                result: bot("b", prior),
            };
            let (actual, server) = tokio::join!(d.request(Lane::Command, frame.clone()), async {
                if io.is_none() {
                    io = Some(m.accept(true).await?);
                }
                let link = io.as_mut().ok_or("link")?;
                assert_eq!(read(link).await?, frame);
                send(link, &ack).await
            });
            server?;
            assert_eq!(actual, Ok(ack));
            assert!(m.peer.live());
        }
    }
    let with = || bot("b", Some(scope.clone()));
    let without = || bot("b", None);
    assert!(pair::command(&upsert(None, None), &without()));
    assert!(!pair::command(&upsert(None, None), &with()));
    assert!(!pair::command(&upsert(Some("wrong".into()), None), &with()));
    for id in [None, Some("b".into())] {
        let cmd = upsert(id, Some(scope.clone()));
        assert!(pair::command(&cmd, &with()));
        assert!(!pair::command(&cmd, &without()));
        assert!(!pair::command(&cmd, &bot("b", Some("other".into()))));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ReceiptEnd {
    Eof,
    Deadline,
    Cancel,
    Rejected,
}

async fn private_receipt(bytes: &[u8], end: ReceiptEnd) -> Test {
    use ReceiptEnd::*;
    use std::os::fd::AsFd;
    let m = mock()?;
    let d = desktop(&m);
    let p = plan("b");
    m.peer.remember_plan(d.page(), &p).map_err(|_| "plan")?;
    let intent = approval::intent(
        "hex_confirm_backend_update",
        &InvokeBody::Json(
            json!({"requestId":"update","planId":p.plan_id,"expectedPin":p.expected_pin}),
        ),
    )
    .map_err(|_| "intent")?;
    let mut call = Box::pin(approval::dispatch(
        &d,
        &m.peer,
        intent,
        || true,
        |_| async { Ok(()) },
    ));
    let mut io = tokio::select! {
        _ = &mut call => return Err("no proof".into()),
        server = async {
            let mut io = m.accept(true).await?;
            let header=wire::read(&mut io).await.map_err(|_|"proof")?;
            assert!(serde_json::from_slice::<serde_json::Value>(&header)?["AttestHumanApproval"].is_object());
            io.write_all(bytes).await?;
            Test::Ok(io)
        } => server?,
    };
    if matches!(end, Eof) {
        io.shutdown().await?;
    }
    if matches!(end, Cancel) {
        tokio::select! { biased;
            _ = &mut call => return Err("incomplete receipt accepted".into()),
            _ = std::future::ready(()) => {}
        }
        drop(call);
    } else {
        let result = call.await;
        assert_eq!(
            result,
            Err(if matches!(end, Rejected) {
                denied()
            } else {
                unavailable()
            })
        );
    }
    assert_eq!(m.peer.live(), !matches!(end, Eof));
    assert_eq!(m.peer.claim(d.page(), &p), Err(denied()));
    if !matches!(end, Rejected) {
        assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
    }
    let listener = std::os::unix::net::UnixListener::from(m.listener.as_fd().try_clone_to_owned()?);
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    if m.peer.live() {
        independent_lanes(&m, &d).await?;
    }
    Ok(())
}

#[tokio::test]
async fn standards_private_eof_before_or_inside_header_ends_peer() -> Test {
    private_receipt(&[], ReceiptEnd::Eof).await?;
    private_receipt(&[0, 0], ReceiptEnd::Eof).await
}

#[tokio::test]
async fn standards_private_body_eof_ends_peer() -> Test {
    private_receipt(b"\0\0\0\x40synthetic-marker", ReceiptEnd::Eof).await
}

#[tokio::test]
async fn standards_private_local_deadline_cancel_and_rejection_stay_local() -> Test {
    private_receipt(b"\0\0\0\x0a\"Re", ReceiptEnd::Deadline).await?;
    private_receipt(&[0, 0], ReceiptEnd::Cancel).await?;
    private_receipt(b"\0\0\0\x0a\"Rejected\"", ReceiptEnd::Rejected).await
}
