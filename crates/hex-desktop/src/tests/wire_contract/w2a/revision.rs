use super::*;
use crate::{approval, bridge};
use serde_json::{Value, json};
use tauri::ipc::InvokeBody;

fn args(command: Value) -> InvokeBody {
    InvokeBody::Json(json!({"frame":{"type":"command","request_id":"rpc","command":command}}))
}
fn handoff() -> C {
    C::HandoffSession {
        command_id: "key".into(),
        session_id: "parent".into(),
        focus_hint: None,
    }
}
#[test]
fn handoff_requires_distinct_local_child_and_parent_watermark_is_independent() {
    let mut child = summary(WorkspaceScope::Unbound);
    child.session_id = uuid::Uuid::now_v7().to_string().into();
    child.parent_session_id = Some("parent".into());
    child.last_seq = 0.into();
    let capsule = || HandoffCapsule {
        from_backend_id: "a".into(),
        from_model_id: "a".into(),
        to_backend_id: "b".into(),
        to_model_id: "b".into(),
        to_effort: None,
        goal_summary: String::new(),
        modified_files: vec![],
        verified_checks: vec![],
        open_constraints: vec![],
        synced_through_seq: 42.into(),
        created_at_ms: 1.into(),
    };
    let valid = |summary| {
        pair::command(
            &handoff(),
            &A::SessionHandedOff {
                summary,
                capsule: Box::new(capsule()),
            },
        )
    };
    assert!(valid(child.clone()));
    let mut same_id = child.clone();
    same_id.parent_session_id = Some(same_id.session_id.clone());
    assert!(!pair::command(
        &C::HandoffSession {
            command_id: "key".into(),
            session_id: same_id.session_id.clone(),
            focus_hint: None
        },
        &A::SessionHandedOff {
            summary: same_id,
            capsule: Box::new(capsule())
        }
    ));
    for id in ["parent", "", "bad\n"] {
        assert!(!valid(SessionSummary {
            session_id: id.into(),
            ..child.clone()
        }));
    }
    for parent_session_id in [None, Some("other".into())] {
        assert!(!valid(SessionSummary {
            parent_session_id,
            ..child.clone()
        }));
    }
    child.host_id = ExecutionHostId::RemoteHost {
        host_id: "elsewhere".into(),
    };
    assert!(!valid(child));
}

#[test]
fn nullable_command_fields_are_position_specific_in_both_decoders() {
    for command in [
        json!({"op":"update_app_settings","patch":{"default_autonomy_tier":null,"close_to_tray":null,"launch_at_login":null,"preferred_editor":null,"preferred_terminal":null,"spend_guardrails":{"daily_warn_micro_usd":null,"daily_hard_cap_micro_usd":null,"monthly_hard_cap_micro_usd":null}}}),
        json!({"op":"set_session_permission_mode","session_id":"s","mode":"workspace_auto"}),
        json!({"op":"resolve_tool_approval","session_id":"s","approval_id":"a","resolution":"approved_once","note":null}),
        json!({"op":"add_mcp_server","name":"m","transport":{"kind":"streamable_http","endpoint_url":"https://example.invalid"},"workspace_scope_id":null,"idle_timeout_ms":null,"max_rss_bytes":null,"secret_refs":[{"scheme":"keychain","redacted_label":"label","credential_handle_id":null}]}),
        json!({"op":"create_skill","name":"n","trigger_description":"t","scope":{"kind":"global"},"body_markdown":"b","slash_command":null,"lifecycle_hook":null}),
    ] {
        let mut command = command;
        command["host_approval_receipt_id"] = Value::Null;
        let body = args(command.clone());
        assert!(approval::native_frame(&body).is_ok(), "{command}");
        assert!(
            approval::intent("hex_native_command", &body).is_ok(),
            "{command}"
        );
        for k in [
            "unknown",
            "reply_to",
            "target_service_id",
            "credential_receipt_id",
        ] {
            let mut wrong = command.clone();
            wrong[k] = Value::Null;
            assert!(approval::native_frame(&args(wrong.clone())).is_err());
            assert!(approval::intent("hex_native_command", &args(wrong)).is_err());
        }
    }
    for command in [
        json!({"op":"compact_session_context","session_id":"s","focus_hint":null}),
        json!({"op":"upload_avatar","target":{"kind":"bot","bot_id":"b"},"attachment_token":"tok","crop":{"x":0.1,"y":0,"size":0.8}}),
        json!({"op":"handoff_session","command_id":"k","session_id":"s","focus_hint":null}),
        json!({"op":"update_session_meta","session_id":"s","title":null,"archived":null,"pinned":false}),
        json!({"op":"set_context_policy","session_id":"s","auto_compact_threshold_pct":null,"working_budget_tokens":null}),
        json!({"op":"upload_avatar","target":{"kind":"bot","bot_id":"b"},"attachment_token":"tok","crop":null}),
        json!({"op":"generate_avatar","command_id":"k","target":{"kind":"bot","bot_id":"b"},"prompt":null}),
        json!({"op":"dedupe_memories","workspace_scope_id":null,"bot_id":null}),
        json!({"op":"send_message","session_id":"s","text":"x","attachments":[],"mentions":[],"reply_to":null,"reply_target":null,"attachment_tokens":[]}),
    ] {
        assert!(
            approval::native_frame(&args(command.clone())).is_ok(),
            "{command}"
        );
    }
    for patch in [
        json!({"bad":null}),
        json!({"spend_guardrails":{"close_to_tray":null}}),
        json!({"preferred_terminal":{"op":"clear","value":null}}),
        json!({"close_to_tray":"true"}),
    ] {
        let body = args(json!({"op":"update_app_settings","patch":patch}));
        assert!(approval::native_frame(&body).is_err());
        assert!(approval::intent("hex_native_command", &body).is_err());
    }
}

#[test]
fn revision_execution_commands_are_isolated() {
    for command in [
        handoff(),
        C::DedupeMemories {
            bot_id: None,
            workspace_scope_id: None,
            dry_run: true,
        },
        C::UploadAvatar {
            target: AvatarTarget::Bot { bot_id: "b".into() },
            attachment_token: "tok".into(),
            crop: None,
        },
        C::GenerateAvatar {
            target: AvatarTarget::Bot { bot_id: "b".into() },
            command_id: "k".into(),
            prompt: None,
        },
    ] {
        let minimum = match &command {
            C::GenerateAvatar { .. } => 190,
            C::UploadAvatar { .. } => 15,
            _ => 30,
        };
        let frame = ClientFrame::Command {
            command,
            request_id: "r".into(),
        };
        assert!(bridge::execution(&frame));
        assert!(bridge::reply_budget(&frame) >= Duration::from_secs(minimum));
    }
}

#[tokio::test]
async fn long_skill_keeps_impacts_and_binds_tail() -> Test {
    let mut bodies = vec![];
    for tail in ["a", "b"] {
        let m = mock()?;
        let d = desktop(&m);
        let markdown = "界🙂".repeat(9200) + tail;
        let command = C::CreateSkill {
            name: "Long".into(),
            trigger_description: "Match".into(),
            scope: SkillScope::Global,
            body_markdown: markdown.clone(),
            slash_command: None,
            lifecycle_hook: None,
            host_approval_receipt_id: None,
        };
        let f = ClientFrame::Command {
            request_id: "r".into(),
            command,
        };
        assert!(wire::encode(&f).is_ok());
        use sha2::{Digest, Sha256};
        let body_hash = approval::hex(&Sha256::digest(markdown.as_bytes()));
        let decision = approval::hex(
            &approval::digest(&(
                "CreateSkill",
                "Long",
                "Match",
                SkillScope::Global,
                &markdown,
                None::<String>,
                None::<String>,
            ))
            .map_err(|_| "digest")?,
        );
        let result = approval::dispatch(
            &d,
            &m.peer,
            approval::Intent::Command(Box::new(f)),
            || true,
            |body| async {
                assert!(
                    body.len() < 4096
                        && body.contains("界🙂")
                        && body.contains("Long")
                        && body.contains("Match")
                );
                assert!(body.contains(&body_hash) && body.contains(&decision));
                bodies.push(body);
                Err(native::cancelled())
            },
        )
        .await;
        assert!(matches!(
            result,
            Err(ProtocolError {
                code: ErrorCode::UserCancelled,
                ..
            })
        ));
    }
    assert_ne!(bodies[0], bodies[1]);
    Ok(())
}

#[tokio::test]
async fn shell_status_accepts_only_empty_body_and_reports_no_values() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let call = |v| crate::invoke::shell_report(&d, &InvokeBody::Json(v));
    assert!(call(json!({"path":"/tmp"})).is_err());
    assert!(call(json!(null)).is_err());
    assert_eq!(
        json!(call(json!({})).map_err(|_| "report")?),
        json!({"status":"pending","directory_count":0})
    );
    let path = d.host.shell.path(&m.peer.run).await.map_err(|_| "path")?;
    assert_eq!(
        json!(call(json!({})).map_err(|_| "report")?),
        json!({"status":"unsupported_shell","directory_count":std::env::split_paths(&path).count()})
    );
    Ok(())
}

async fn private(io: &mut UnixStream) -> Test<Value> {
    Ok(serde_json::from_slice(
        &wire::read(io).await.map_err(|_| "frame")?,
    )?)
}
#[tokio::test]
async fn cancel_invoke_is_document_peer_and_batch_scoped_and_never_finishes() -> Test {
    use crate::{invoke::cancel_media, media};
    for torn in [false, true] {
        let m = mock()?;
        let d = desktop(&m);
        let page = d.page();
        let batch = m.peer.batches.begin(page).map_err(|_| "begin")?;
        let body = InvokeBody::Json(json!({"batchId":batch.id}));
        assert!(cancel_media(&d, page + 1, &body).is_err());
        assert!(cancel_media(&desktop(mock()?.as_ref()), page, &body).is_err());
        assert!(
            cancel_media(
                &d,
                page,
                &InvokeBody::Json(json!({"batchId":batch.id,"uploadId":"x"}))
            )
            .is_err()
        );
        let path = m.peer.run.join("two.txt");
        fs::write(&path, vec![b'a'; 32769])?;
        let source = media::Source::file(&path, AttachmentPurpose::ComposerAttachment)
            .map_err(|_| "source")?;
        let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
        let current = || batch.active();
        let client = media::stage(&m.peer, page, Some(&sid), source, &current);
        let (result, server) = tokio::join!(client, async {
            let mut io = m.accept(true).await?;
            assert!(private(&mut io).await?.get("BeginMedia").is_some());
            let id = uuid::Uuid::now_v7().to_string();
            assert_ne!(id, batch.id);
            send(&mut io, &json!({"MediaStarted":{"upload_id":id}})).await?;
            assert_eq!(private(&mut io).await?["AppendMedia"]["offset"], 0);
            assert!(cancel_media(&d, page, &body).is_ok());
            assert!(cancel_media(&d, page, &body).is_err());
            if torn {
                io.write_all(&[0, 0]).await?;
                io.shutdown().await?;
            } else {
                send(
                    &mut io,
                    &json!({"MediaProgress":{"upload_id":id,"next_offset":32768}}),
                )
                .await?;
                assert_eq!(
                    private(&mut io).await?,
                    json!({"AbortMedia":{"upload_id":id}})
                );
                send(&mut io, &"Ok").await?;
            }
            assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
            Test::Ok(())
        });
        server?;
        assert!(matches!(
            batch.finish(result),
            Err(ProtocolError {
                code: ErrorCode::UserCancelled,
                retryable: false,
                ..
            })
        ));
        assert_eq!(m.peer.live(), !torn);
        if !torn {
            let next = m.peer.batches.begin(page).map_err(|_| "next")?;
            assert!(cancel_media(&d, page, &body).is_err());
            assert!(next.active());
            d.navigate();
            assert!(cancel_media(&d, page, &InvokeBody::Json(json!({"batchId":next.id}))).is_err());
        }
    }
    Ok(())
}

#[tokio::test]
async fn paste_reader_cancellation_timeout_and_stale_results_are_isolated() -> Test {
    use crate::{invoke::cancel_media, media::batch::paste_image};
    use std::sync::mpsc::sync_channel;
    let m = mock()?;
    let d = desktop(&m);
    let page = d.page();
    for cancel in [true, false] {
        let first = m.peer.batches.begin(page).map_err(|_| "first")?;
        let body = InvokeBody::Json(json!({"batchId":first.id}));
        let (start, started) = tokio::sync::oneshot::channel();
        let (release, paused) = sync_channel(1);
        let pending = paste_image(
            &first,
            || true,
            move || {
                let _ = start.send(());
                paused
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(|_| denied())?;
                Ok(vec![1])
            },
        );
        let (result, control) = tokio::join!(pending, async {
            started.await?;
            if cancel {
                cancel_media(&d, page, &body).map_err(|_| "cancel")?;
            }
            Test::Ok(())
        });
        control?;
        let failed = first.finish(result);
        assert_eq!(
            failed.err().map(|e| e.code),
            Some(if cancel {
                ErrorCode::UserCancelled
            } else {
                ErrorCode::BackendUnavailable
            })
        );
        let next = m.peer.batches.begin(page).map_err(|_| "next")?;
        assert!(cancel_media(&d, page, &body).is_err());
        let busy_result = paste_image(&next, || true, || Ok(vec![9])).await;
        assert_eq!(busy_result, Err(busy()));
        release.send(())?;
        let read = async {
            loop {
                let result = paste_image(&next, || true, || Ok(vec![2])).await;
                if result != Err(busy()) {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let received = timeout(wire::LIMIT, read).await?;
        assert_eq!(next.finish(received), Ok(vec![2]));
    }
    for retire in [false, true] {
        let page = d.page();
        let last = m.peer.batches.begin(page).map_err(|_| "last")?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (release, paused) = sync_channel(1);
        let (result, changed) = tokio::join!(
            paste_image(
                &last,
                || d.page() == page && m.peer.live(),
                move || {
                    let _ = tx.send(());
                    paused.recv_timeout(wire::LIMIT).map_err(|_| denied())?;
                    Ok(vec![3])
                }
            ),
            async {
                rx.await?;
                if retire {
                    m.peer.end(wire::End::Shutdown);
                } else {
                    d.navigate();
                }
                release.send(())?;
                Test::Ok(())
            }
        );
        changed?;
        assert!(last.finish(result).is_err());
    }
    assert!(
        timeout(Duration::from_millis(30), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn slow_handoff_keeps_control_slots_and_real_eof_retires_generation() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let frame = ClientFrame::Command {
        request_id: "r".into(),
        command: handoff(),
    };
    let (res, server) = tokio::join!(d.request(Lane::Command, frame.clone()), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, frame);
        let _one = d.permit(&frame).map_err(|_| "slot")?;
        let _two = d.permit(&frame).map_err(|_| "slot")?;
        assert!(d.permit(&frame).is_err());
        wave3::independent_lanes(&m, &d).await?;
        drop(io);
        Test::Ok(())
    });
    server?;
    assert_eq!(res, Err(bridge::unconfirmed()));
    assert!(!m.peer.live());
    Ok(())
}

#[tokio::test]
async fn written_avatar_timeout_is_local_and_not_replayed() -> Test {
    let m = mock()?;
    let frame = ClientFrame::Command {
        request_id: "r".into(),
        command: C::UploadAvatar {
            target: AvatarTarget::Bot { bot_id: "b".into() },
            attachment_token: "tok".into(),
            crop: None,
        },
    };
    let (res, server) = tokio::join!(Lane::Command.call(&m.peer, &frame), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, frame);
        assert_eq!(
            timeout(Duration::from_secs(18), io.read(&mut [0])).await??,
            0
        );
        assert!(
            timeout(Duration::from_millis(30), m.listener.accept())
                .await
                .is_err()
        );
        Test::Ok(())
    });
    server?;
    assert_eq!(res, Err(bridge::unconfirmed()));
    assert!(m.peer.live());
    Ok(())
}
