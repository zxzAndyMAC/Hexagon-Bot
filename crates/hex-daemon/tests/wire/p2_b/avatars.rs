use super::*;
use serde_json::{Value, json};
use std::net::TcpListener;

const IMAGE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEUlEQVR4nGP4z8AAQTD6PwMAPtUF+6guL00AAAAASUVORK5CYII=";
fn upload(p: &mut Peer, session: Option<&SessionId>) -> Test<AttachmentToken> {
    let purpose = if session.is_some() {
        "composer_attachment"
    } else {
        "avatar_upload"
    };
    p.send(&json!({"BeginMedia":{"purpose":purpose,"session_id":session,"asset_kind":"image","display_name":"avatar.png","mime_type":"image/png","byte_len":74,"sha256":"582ec00e06239d717c7b1b4f20b5b07a301d5bba808d0696f11e2aa477148344"}}))?;
    let id = p.read::<Value>()?["MediaStarted"]["upload_id"].clone();
    p.send(&json!({"AppendMedia":{"upload_id":id,"offset":0,"data_base64":IMAGE}}))?;
    assert_eq!(p.read::<Value>()?["MediaProgress"]["next_offset"], 74);
    p.send(&json!({"FinishMedia":{"upload_id":id}}))?;
    Ok(p.read::<Value>()?["MediaStaged"]["attachment_token"]
        .as_str()
        .ok_or("staging")?
        .into())
}

#[test]
fn one_shot_avatar_is_readable_only_through_live_owners() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let group = |group_id, display_name: &str| C::UpsertGroup {
        group_id,
        display_name: display_name.into(),
        color_token: "blue".into(),
        member_bot_ids: vec![bot_id.clone()],
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::MentionOnly,
            max_bot_hops: 1,
        },
    };
    let A::GroupSaved { group: g } = p.cmd(group(None, "Initial"))? else {
        return Err("group".into());
    };
    let id = p.create(SessionTarget::GroupChat {
        group_id: g.group_id.clone(),
    })?;
    p.cmd(group(Some(g.group_id.clone()), "Changed"))?;
    assert_eq!(p.load(&id)?.summary.title, "Changed");
    for target in [
        AvatarTarget::Group {
            group_id: g.group_id,
        },
        AvatarTarget::Bot { bot_id },
    ] {
        let cmd = C::UploadAvatar {
            target: target.clone(),
            attachment_token: upload(&mut d.client()?, None)?,
            crop: None,
        };
        let A::AvatarUpdated { avatar, .. } = p.cmd(cmd.clone())? else {
            return Err("avatar".into());
        };
        assert!(p.call(cmd)?.is_err());
        let read = |n: u32| Q::ReadAvatar {
            avatar_hash: avatar.hash.clone(),
            offset: SafeU64::ZERO,
            max_bytes: n.into(),
        };
        assert!(
            matches!(p.query(read(3))?,R::AvatarChunk{data_base64,done:false,..} if data_base64=="iVBO")
        );
        assert!(p.query(read(32769)).is_err());
        assert!(
            p.query(Q::ReadAttachmentPreview {
                preview_hash: avatar.hash.clone(),
                offset: SafeU64::ZERO,
                max_bytes: 32768.into()
            })
            .is_err()
        );
        p.cmd(C::DeleteAvatar { target })?;
        assert!(p.query(read(32768)).is_err());
        p.epoch()?;
    }
    d.stop()
}

#[test]
fn dedicated_image_route_is_durable_and_never_repeats_a_post() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let v = w3_services::enroll(&mut p, &server)?;
    let target = AvatarTarget::Bot {
        bot_id: p.bots()?.remove(0).bot_id,
    };
    let generate = || C::GenerateAvatar {
        command_id: next_id().into(),
        target: target.clone(),
        prompt: None,
    };
    assert_eq!(p.call(generate())?, Err(ErrorCode::BackendUnavailable));
    assert!(server.accept().is_err());
    let route = Some(ModelRoute {
        service_id: v.id.clone(),
        model_id: "lab-chat".into(),
    });
    let set = C::SetImageGenerationRoute {
        command_id: next_id().into(),
        route: route.clone(),
    };
    let ack = p.cmd(set.clone())?;
    assert_eq!(
        ack,
        A::ImageGenerationRouteUpdated {
            route: route.clone()
        }
    );
    assert_eq!(p.cmd(set.clone())?, ack);
    let mut events = d.client()?;
    events.sub("service", StreamTopic::ServiceEvents, None)?;
    assert!(
        matches!(events.event("service",1)?,StreamPayload::ServiceChanged{event} if event.kind==ServiceChangeKind::ImageGenerationChanged && event.service.as_ref().is_some_and(|s|s.is_image_generation))
    );
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(settings(&mut p)?.image_generation_route, route);
    assert_eq!(p.cmd(set)?, ack);
    p.cmd(update(AppSettingsPatch {
        spend_guardrails: Some(SpendGuardrails {
            daily_hard_cap_micro_usd: Some(1.into()),
            ..Default::default()
        }),
        ..Default::default()
    }))?;
    let listener = server.try_clone()?;
    let responder = std::thread::spawn(move || -> Result<(), String> {
        let (mut io, headers) = w3_services::request(&listener).map_err(|e| e.to_string())?;
        assert!(headers.starts_with("post /v1/images/generations "));
        let len: usize = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .ok_or("len")?
            .parse()
            .map_err(|_| "size")?;
        let mut body = vec![0; len];
        io.read_exact(&mut body).map_err(|e| e.to_string())?;
        let req: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        assert_eq!(req["model"], "lab-chat");
        assert_eq!(req["n"], 1);
        let response = json!({"data":[{"b64_json":IMAGE}]}).to_string();
        write!(io,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}",response.len()).map_err(|e|e.to_string())
    });
    let cmd = generate();
    let result = p.cmd(cmd.clone())?;
    responder.join().map_err(|_| "image response")??;
    assert!(matches!(result, A::AvatarUpdated { .. }));
    assert_eq!(p.cmd(cmd)?, result);
    assert!(server.accept().is_err());
    d.stop()
}

#[test]
fn only_committed_vision_image_exposes_preview() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = w3_services::enroll(&mut p, &server)?;
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("route")?;
    let id = live::configure(&mut p, &[json!({"id":b.backend_id,"model":"lab-chat"})])?;
    d.stop()?;
    let services = hex_daemon::transport::HostServices::default()
        .with_service_vision(&v, "lab-chat", None, None)?;
    let mut host = wave::Host::start(&h.path().join(".hexagon/v2/run"), services)?;
    let mut p = host.client()?;
    let mut events = host.client()?;
    events.sub("image", timeline(&id), None)?;
    let token = upload(&mut p, Some(&id))?;
    let read = |preview_hash| Q::ReadAttachmentPreview {
        preview_hash,
        offset: SafeU64::ZERO,
        max_bytes: 32768.into(),
    };
    assert!(
        p.query(read(
            "582ec00e06239d717c7b1b4f20b5b07a301d5bba808d0696f11e2aa477148344".into()
        ))
        .is_err()
    );
    let mut cmd = send_text(&id, "describe");
    if let C::SendMessage {
        attachment_tokens, ..
    } = &mut cmd
    {
        attachment_tokens.push(token);
    }
    p.cmd(cmd)?;
    let (mut io, body) = w3_services::local_body(&server)?;
    assert!(body.contains("data:image/png;base64,"));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"received"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        events.turn("image", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let entries = p.load(&id)?.entries;
    let TimelineEntryKind::UserMessage { attachments, .. } = &entries[0].kind else {
        return Err("missing message".into());
    };
    let MessageAttachment::StagedAsset {
        preview_hash: Some(hash),
        ..
    } = &attachments[0]
    else {
        return Err("missing preview".into());
    };
    assert!(
        matches!(p.query(read(hash.clone()))?,R::AttachmentPreviewChunk{data_base64,done:true,..} if data_base64.starts_with("iVBOR"))
    );
    assert!(
        p.query(Q::ReadAvatar {
            avatar_hash: hash.clone(),
            offset: SafeU64::ZERO,
            max_bytes: 32768.into()
        })
        .is_err()
    );
    host.stop()?;

    // A pre-index timeline remains readable. A stale index alone cannot grant access.
    let path = h.path().join(".hexagon/v2/db/main.sqlite");
    let db = rusqlite::Connection::open(&path)?;
    let location: String = db.query_row(
        "DELETE FROM wire_records WHERE kind='PreviewLocation' AND id=? RETURNING body",
        [hash.as_str()],
        |r| r.get(0),
    )?;
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    assert!(matches!(
        d.client()?.query(read(hash.clone()))?,
        R::AttachmentPreviewChunk { done: true, .. }
    ));
    d.stop()?;
    let db = rusqlite::Connection::open(&path)?;
    db.execute(
        "INSERT INTO wire_records VALUES('PreviewLocation',?,?)",
        [hash.as_str(), location.as_str()],
    )?;
    assert_eq!(
        db.execute(
            "UPDATE wire_timeline SET body=json_remove(body,'$.kind.attachments[0].preview_hash')
             WHERE session=? AND seq=?",
            rusqlite::params![id.as_str(), i64::try_from(entries[0].seq.get())?],
        )?,
        1
    );
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let request_id = RequestId::from(next_id());
    p.send(&ClientFrame::Query {
        request_id: request_id.clone(),
        query: read(hash.clone()),
    })?;
    assert!(matches!(
        p.read::<ServerFrame>()?,
        ServerFrame::Error { request_id: Some(id), error, .. }
            if id == request_id && error.code == ErrorCode::Unauthorized
    ));
    d.stop()
}
