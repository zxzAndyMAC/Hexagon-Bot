use super::*;
use crate::{approval, media};
use serde_json::{Value, json};

async fn private(io: &mut UnixStream) -> Test<Value> {
    let data = wire::read(io).await.map_err(|_| "frame")?;
    assert!(data.len() + 4 <= 52 * 1024);
    Ok(serde_json::from_slice(&data)?)
}
fn upload(token: &str) -> C {
    C::UploadAvatar {
        target: AvatarTarget::Bot {
            bot_id: "bot".into(),
        },
        attachment_token: token.into(),
        crop: None,
    }
}
fn message(sid: &SessionId, token: &str) -> C {
    C::SendMessage {
        retire_queued_item_id: None,
        session_id: sid.clone(),
        text: String::new(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![token.into()],
        reply_target: None,
        diff_annotations: vec![],
    }
}

#[tokio::test]
async fn media_authenticated_chunks_owner_page_session_and_abort() -> Test {
    for fail in ["", "offset", "ttl", "hash", "purpose", "cancel"] {
        let m = mock()?;
        let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
        let path = m.peer.run.join("note.txt");
        fs::write(&path, vec![b'a'; 32769])?;
        let source = media::Source::file(&path, AttachmentPurpose::ComposerAttachment)
            .map_err(|_| "file")?;
        let live = AtomicBool::new(true);
        let current = || live.load(Ordering::Acquire);
        let client = media::stage(&m.peer, 4, Some(&sid), source, &current);
        let (result, server) = tokio::join!(client, async {
            let mut io = m.accept(true).await?;
            let begin = private(&mut io).await?;
            let b = &begin["BeginMedia"];
            assert_eq!(b["byte_len"], 32769);
            assert_eq!(b["session_id"], json!(sid));
            assert_eq!(b["display_name"], "note.txt");
            assert!(
                !begin
                    .to_string()
                    .contains(m.peer.run.to_str().ok_or("path")?)
            );
            let id = uuid::Uuid::now_v7().to_string();
            send(&mut io, &json!({"MediaStarted":{"upload_id":id}})).await?;
            for (offset, n) in [(0, 32768), (32768, 1)] {
                let request = private(&mut io).await?;
                let append = &request["AppendMedia"];
                assert_eq!(append["offset"], offset);
                assert_eq!(append["upload_id"], id);
                assert_eq!(
                    pair::chunk_len(append["data_base64"].as_str().ok_or("bytes")?),
                    Some(n)
                );
                if fail == "cancel" {
                    live.store(false, Ordering::Release);
                }
                send(&mut io,&json!({"MediaProgress":{"upload_id":id,"next_offset":if fail=="offset"{1}else{offset+n}}})).await?;
                if matches!(fail, "offset" | "cancel") {
                    break;
                }
            }
            if !matches!(fail, "offset" | "cancel") {
                assert_eq!(
                    private(&mut io).await?,
                    json!({"FinishMedia":{"upload_id":id}})
                );
                send(&mut io,&json!({"MediaStaged":{"attachment_token":"token","purpose":if fail=="purpose"{"avatar_upload"}else{"composer_attachment"},"asset_kind":"document","sha256":if fail=="hash"{json!("a".repeat(64))}else{b["sha256"].clone()},"byte_len":32769,"ttl_secs":if fail=="ttl"{301}else{300}}})).await?;
            }
            if !fail.is_empty() {
                assert_eq!(
                    private(&mut io).await?,
                    json!({"AbortMedia":{"upload_id":id}})
                );
                send(&mut io, &"Ok").await?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(io)
        });
        let _held = server?;
        let cmd = message(&sid, "token");
        assert!(m.peer.tokens.claim(4, &upload("token")).is_err());
        assert!(
            m.peer
                .tokens
                .claim(4, &message(&"another".into(), "token"))
                .is_err()
        );
        assert!(m.peer.tokens.claim(3, &cmd).is_err());
        assert!(mock()?.peer.tokens.claim(4, &cmd).is_err());
        assert_eq!(result.is_ok(), fail.is_empty());
        assert_eq!(m.peer.tokens.claim(4, &cmd).is_ok(), fail.is_empty());
        assert!(m.peer.tokens.claim(4, &cmd).is_err());
    }
    Ok(())
}

#[test]
fn read_domains_offsets_base64_and_subjects() {
    let hash = Sha256Hex::new("a".repeat(64));
    let q = Q::ReadAvatar {
        avatar_hash: hash.clone(),
        offset: 0.into(),
        max_bytes: 32768.into(),
    };
    let reply = |data: &str| S::AvatarChunk {
        avatar_hash: hash.clone(),
        mime_type: "image/png".into(),
        total_bytes: 1.into(),
        offset: 0.into(),
        data_base64: data.into(),
        next_offset: None,
        done: true,
    };
    assert!(pair::query(&q, &reply("YQ==")));
    assert!(!pair::query(&q, &reply("Yg=")));
    assert!(!pair::query(
        &Q::ReadAttachmentPreview {
            preview_hash: hash.clone(),
            offset: 0.into(),
            max_bytes: 1.into()
        },
        &reply("YQ==")
    ));
    assert!(!crate::rpc::valid_query(&Q::ReadAvatar {
        avatar_hash: hash.clone(),
        offset: 0.into(),
        max_bytes: 32769.into()
    }));
    assert!(!pair::command(
        &upload("token"),
        &A::AvatarUpdated {
            target: AvatarTarget::Bot {
                bot_id: "other".into()
            },
            avatar: AvatarSpec {
                hash,
                mime_type: "image/png".into(),
                updated_at_ms: 1.into()
            }
        }
    ));
}

async fn inbox(io: &mut UnixStream, item: &NeedsYouEntry) -> Test {
    let ClientFrame::Query {
        request_id,
        query:
            Q::ListNeedsYou {
                include_resolved: false,
                workspace_scope_id: None,
            },
    } = read(io).await?
    else {
        return Err("inbox".into());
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

async fn empty_workspaces(io: &mut UnixStream) -> Test {
    let ClientFrame::Query {
        request_id,
        query: Q::ListBoundWorkspaces,
    } = read(io).await?
    else {
        return Err("workspaces".into());
    };
    send(
        io,
        &ServerFrame::QueryResult {
            request_id,
            result: S::BoundWorkspaces { workspaces: vec![] },
        },
    )
    .await
}

fn tool(required: bool) -> Test<NeedsYouEntry> {
    let (body, _) = include_str!("../../attestation-vectors.txt")
        .lines()
        .nth(4)
        .and_then(|l| l.rsplit_once(' '))
        .ok_or("vector")?;
    let mut e: NeedsYouEntry = serde_json::from_str(body)?;
    e.requires_host_approval_receipt = required;
    e.detail = NeedsYouDetail::ToolApproval {
        session_id: "s".into(),
        turn_id: Some("t".into()),
        approval_id: "a".into(),
        tool_name: "fixture".into(),
        target: "object".into(),
        tier: AutonomyTier::L1,
        requires_host_approval_receipt: required,
    };
    Ok(e)
}

#[tokio::test]
async fn tool_proof_uses_authoritative_pending_item_and_normalized_decision() -> Test {
    for (resolution, required, approval) in [
        (ToolApprovalResolution::ApprovedSession, false, true),
        (ToolApprovalResolution::ApprovedOnce, true, true),
        (ToolApprovalResolution::ApprovedOnce, false, false),
        (ToolApprovalResolution::Rejected, true, false),
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let item = tool(required)?;
        let command = C::ResolveToolApproval {
            session_id: "s".into(),
            approval_id: "a".into(),
            resolution,
            note: Some("  ".into()),
            host_approval_receipt_id: None,
        };
        let frame = ClientFrame::Command {
            request_id: "request".into(),
            command: command.clone(),
        };
        let call = approval::dispatch(
            &d,
            &m.peer,
            approval::Intent::Command(Box::new(frame)),
            || true,
            |body| async move {
                assert!(approval && body.contains("fixture"));
                Ok(())
            },
        );
        let (result, server) = tokio::join!(call, async {
            let mut q = m.accept(true).await?;
            inbox(&mut q, &item).await?;
            let mut held = vec![];
            let mut proof = None;
            if approval {
                empty_workspaces(&mut q).await?;
                inbox(&mut q, &item).await?;
                empty_workspaces(&mut q).await?;
                let mut p = m.accept(true).await?;
                let request = private(&mut p).await?;
                assert_eq!(
                    request,
                    json!({"AttestHumanApproval":{"kind":"ResolveToolApproval","target_id":"a","resource_digest":approval::digest(&item).map_err(|_|"digest")?,"expected_rev_or_pin":"1","decision_digest":approval::digest(&("ResolveToolApproval","s","a",resolution,None::<String>)).map_err(|_|"tuple")?}})
                );
                let id = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
                send(&mut p, &json!({"ApprovalAttested":id})).await?;
                proof = Some(id);
                held.push(p);
            }
            let mut c = m.accept(true).await?;
            let ClientFrame::Command {
                request_id,
                command:
                    C::ResolveToolApproval {
                        host_approval_receipt_id,
                        note,
                        ..
                    },
            } = read(&mut c).await?
            else {
                return Err("command".into());
            };
            assert_eq!(host_approval_receipt_id, proof);
            assert_eq!(note, None);
            send(
                &mut c,
                &ServerFrame::CommandAck {
                    request_id,
                    result: A::ToolApprovalResolved {
                        session_id: "s".into(),
                        approval_id: "a".into(),
                        resolution,
                        resolved_at_ms: 1.into(),
                    },
                },
            )
            .await?;
            held.extend([q, c]);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(held)
        });
        let _held = server?;
        assert!(result.is_ok(), "{result:?}");
    }
    Ok(())
}

#[test]
fn d42_ready_is_document_bound_and_mute_is_event_specific() -> Test {
    let listeners = events::Listeners::default();
    assert!(listeners.ready(0, 0).is_err());
    let n = native::Notifications::default();
    n.set_enabled(true);
    n.set_context(
        1,
        serde_json::from_value(json!({"sessionId":null,"muteNeedsYou":true}))?,
    )
    .map_err(|_| "mute")?;
    let e = tool(true)?;
    let frame = ServerFrame::QueryResult {
        request_id: "i".into(),
        result: S::NeedsYouList {
            entries: vec![e.clone(), e],
        },
    };
    n.observe(&frame, 1, |_| false);
    assert_eq!(n.count.load(Ordering::Acquire), 1);
    n.reset();
    assert_eq!(n.classify(&frame), None);
    n.observe(
        &ServerFrame::QueryResult {
            request_id: "i".into(),
            result: S::NeedsYouList { entries: vec![] },
        },
        1,
        |_| false,
    );
    assert_eq!(n.count.load(Ordering::Acquire), 0);
    Ok(())
}

#[tokio::test]
async fn document_ready_is_idempotent_and_tray_follows_confirmed_settings() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let page = d.page();
    for (id, event) in [(1, events::NAVIGATE), (2, events::ATTACHMENTS)] {
        assert!(d.listeners.ready(page, d.page()).is_err());
        assert!(d.register_listener(page, event.into(), id, [9; 4]).is_ok());
    }
    for value in [true, false] {
        assert!(d.listeners.ready(page, d.page()).is_ok());
        assert!(d.listeners.is_ready(page));
        crate::settings::apply(
            &d,
            &AppSettings {
                close_to_tray: value,
                completion_sound_enabled: value,
                ..Default::default()
            },
        );
        assert_eq!(d.tray.close.load(Ordering::Acquire), value);
        assert_eq!(d.notifications.sound.load(Ordering::Acquire), value);
    }
    d.navigate();
    assert!(!d.listeners.is_ready(page));
    assert!(d.listeners.ready(page, d.page()).is_err());
    let receipt = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
    assert!(m.peer.claim_receipt(&receipt).is_ok());
    assert!(m.peer.claim_receipt(&receipt).is_err());
    Ok(())
}

#[tokio::test]
async fn unbound_session_batch_skips_oversize_and_preserves_valid_item() -> Test {
    use media::batch::{Input, process};
    let m = mock()?;
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    let bad = m.peer.run.join("large.txt");
    fs::File::create(&bad)?.set_len(10 * 1024 * 1024 + 1)?;
    let good = m.peer.run.join("valid.txt");
    fs::write(&good, b"ok")?;
    let inputs = || {
        vec![
            Input::Path(bad.clone()),
            Input::Path(good.clone()),
            Input::Path(good.clone()),
        ]
    };
    let missing = process(&m.peer, 0, None, inputs(), &|| true)
        .await
        .map_err(|_| "missing")?;
    assert_eq!(json!(missing)["rejected"][0]["code"], "session_required");
    let client = process(&m.peer, 0, Some(sid.clone()), inputs(), &|| true);
    let (batch, server) = tokio::join!(client, async {
        let mut q = m.accept(true).await?;
        let ClientFrame::Query {
            request_id,
            query:
                Q::LoadSession {
                    session_id,
                    limit: Some(0),
                    ..
                },
        } = read(&mut q).await?
        else {
            return Err("session".into());
        };
        assert_eq!(session_id, sid);
        let mut s = summary(WorkspaceScope::Unbound);
        s.session_id = session_id;
        let snapshot = Box::new(CanonicalSessionSnapshot {
            summary: s,
            from_seq: 0.into(),
            head_seq: 1.into(),
            truncated: false,
            entries: vec![],
            active_turns: vec![],
            active_cua: None,
            context_usage: None,
            proposed_plans: vec![],
        });
        send(
            &mut q,
            &ServerFrame::QueryResult {
                request_id,
                result: S::SessionLoaded { snapshot },
            },
        )
        .await?;
        let mut io = m.accept(true).await?;
        let b = private(&mut io).await?;
        assert_eq!(b["BeginMedia"]["display_name"], "valid.txt");
        let id = uuid::Uuid::now_v7().to_string();
        send(&mut io, &json!({"MediaStarted":{"upload_id":id}})).await?;
        assert_eq!(
            private(&mut io).await?["AppendMedia"]["data_base64"],
            "b2s="
        );
        send(
            &mut io,
            &json!({"MediaProgress":{"upload_id":id,"next_offset":2}}),
        )
        .await?;
        assert_eq!(private(&mut io).await?["FinishMedia"]["upload_id"], id);
        send(&mut io,&json!({"MediaStaged":{"attachment_token":"tok","purpose":"composer_attachment","asset_kind":"document","sha256":b["BeginMedia"]["sha256"],"byte_len":2,"ttl_secs":1}})).await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>((io, q))
    });
    let _held = server?;
    let out = serde_json::to_value(batch.map_err(|_| "batch")?)?;
    assert_eq!(out["rejected"][0]["code"], "too_large");
    assert_eq!(out["rejected"][1]["code"], "duplicate");
    assert_eq!(out["items"][0]["attachment_token"], "tok");
    assert!(!out.to_string().contains("large.txt"));
    Ok(())
}

#[tokio::test]
async fn needs_you_is_not_a_second_tool_settlement_route() -> Test {
    let item = tool(false)?;
    let m = mock()?;
    let d = desktop(&m);
    let frame = ClientFrame::Command {
        request_id: "r".into(),
        command: C::ResolveNeedsYou {
            item_id: item.item_id.clone(),
            decision: NeedsYouDecision::Approve,
            note: None,
            host_approval_receipt_id: None,
        },
    };
    let (res, server) = tokio::join!(d.request(Lane::Command, frame), async {
        let mut io = m.accept(true).await?;
        inbox(&mut io, &item).await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(io)
    });
    let _held = server?;
    assert!(matches!(
        res,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    Ok(())
}

#[test]
fn timeline_budget_includes_serialization_overhead() -> Test {
    let mut entry = TimelineEntry {
        seq: 1.into(),
        session_id: "s".into(),
        timestamp_ms: 1.into(),
        kind: TimelineEntryKind::UserMessage {
            steered_turn_id: None,
            text: String::new(),
            attachments: vec![],
            mentions: vec![],
            reply_to: None,
        },
    };
    let size = 32768 - serde_json::to_vec(&entry)?.len();
    for (n, ok) in [(size, true), (size + 1, false)] {
        if let TimelineEntryKind::UserMessage { text, .. } = &mut entry.kind {
            *text = "t".repeat(n);
        }
        assert_eq!(crate::rpc::timeline(&entry), ok);
    }
    Ok(())
}
