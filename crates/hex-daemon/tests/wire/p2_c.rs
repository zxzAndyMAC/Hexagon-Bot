use super::*;

#[test]
fn only_the_host_can_mint_staged_assets() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let id = p.direct()?;
    let before = p.load(&id)?.entries;
    let mut send = send_text(&id, "describe");
    if let C::SendMessage { attachments, .. } = &mut send {
        attachments.push(MessageAttachment::StagedAsset {
            attachment_id: "a".repeat(64),
            asset_kind: AttachmentKind::Image,
            display_name: "diagram.png".into(),
            mime_type: "image/png".into(),
            byte_len: SafeU64::from_u32(1000),
            width: Some(48),
            height: Some(48),
            preview_hash: None,
            folder_file_count: None,
            folder_truncated: false,
        });
    }
    assert_eq!(p.call(send)?, Err(ErrorCode::ValidationFailed));
    assert_eq!(p.load(&id)?.entries, before);
    d.stop()
}

use serde_json::{Value, json};
use std::net::TcpListener;

#[test]
fn public_reasoning_summary_survives_reload() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&listener)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let mut stream = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    stream.sub("fold", timeline(&id), None)?;
    let token = stage(
        &mut c,
        &id,
        "document",
        "text/plain",
        b"unique-note",
        "dW5pcXVlLW5vdGU=",
    )?;
    c.cmd(attached(&id, token))?;
    let (mut io, body) = live::accept_body(&listener)?;
    assert!(body.contains("unique-note") && body.contains("untrusted_external_data"));
    live::headers(&mut io)?;
    for frame in [
        json!({"type":"response.reasoning_summary_text.delta","delta":"public "}),
        json!({"type":"response.reasoning_summary_text.delta","delta":"summary"}),
        json!({"type":"response.output_text.delta","item_id":"answer","delta":"done"}),
        json!({"type":"response.completed","response":{"status":"completed"}}),
    ] {
        write!(io, "data: {frame}\n\n")?;
    }
    assert!(matches!(
        stream.turn("fold", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(c.load(&id)?.entries.iter().any(|e| matches!(&e.kind, TimelineEntryKind::AssistantMessage{reasoning_summary:Some(fold),..} if fold.summary_text=="public summary")));
    d.stop()
}

pub(super) fn stage(
    peer: &mut Peer,
    id: &SessionId,
    kind: &str,
    mime: &str,
    bytes: &[u8],
    encoded: &str,
) -> Test<AttachmentToken> {
    peer.send(
        &json!({"BeginMedia":{"purpose":"composer_attachment","session_id":id,
        "asset_kind":kind,"display_name":"note","mime_type":mime,
        "byte_len":bytes.len(),"sha256":hex_core::sha256(bytes).to_hex()}}),
    )?;
    let response: Value = peer.read()?;
    let upload = response["MediaStarted"]["upload_id"]
        .as_str()
        .ok_or("media start")?;
    peer.send(&json!({"AppendMedia":{"upload_id":upload,"offset":0,"data_base64":encoded}}))?;
    assert_eq!(
        peer.read::<Value>()?["MediaProgress"]["next_offset"],
        bytes.len()
    );
    peer.send(&json!({"FinishMedia":{"upload_id":upload}}))?;
    Ok(serde_json::from_value(
        peer.read::<Value>()?["MediaStaged"]["attachment_token"].clone(),
    )?)
}

fn attached(id: &SessionId, token: AttachmentToken) -> C {
    let mut cmd = send_text(id, "describe");
    if let C::SendMessage {
        attachment_tokens, ..
    } = &mut cmd
    {
        attachment_tokens.push(token);
    }
    cmd
}

#[test]
fn document_redeems_once_for_this_session_and_reaches_request() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let other = c.direct()?;
    let doc = |c: &mut Peer| {
        stage(
            c,
            &id,
            "document",
            "text/plain",
            b"unique-note",
            "dW5pcXVlLW5vdGU=",
        )
    };
    let wrong = doc(&mut c)?;
    assert!(c.call(attached(&other, wrong))?.is_err());
    let token = doc(&mut c)?;
    let mut stream = d.client()?;
    stream.sub("media", timeline(&id), None)?;
    d.client()?.cmd(attached(&id, token.clone()))?;
    let (mut io, body) = live::accept_body(&listener)?;
    assert!(body.contains("unique-note") && body.contains("untrusted_external_data"));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"received"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        stream.turn("media", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(c.call(attached(&id, token))?.is_err());
    let entries = c.load(&id)?.entries;
    let TimelineEntryKind::UserMessage { attachments, .. } = &entries[0].kind else {
        return Err("user entry".into());
    };
    assert!(matches!(
        attachments.as_slice(),
        [MessageAttachment::StagedAsset {
            asset_kind: AttachmentKind::Document,
            ..
        }]
    ));
    assert!(serde_json::to_vec(&attachments[0])?.len() < 1024);
    assert!(!serde_json::to_string(&entries)?.contains("unique-note"));
    d.stop()
}

fn needs(c: &mut Peer) -> Test<Vec<NeedsYouEntry>> {
    let R::NeedsYouList { entries } = c.query(Q::ListNeedsYou {
        workspace_scope_id: None,
        include_resolved: false,
    })?
    else {
        return Err("inbox".into());
    };
    Ok(entries)
}

fn limits(c: &mut Peer, guard: SpendGuardrails) -> Test {
    c.cmd(C::UpdateAppSettings {
        patch: AppSettingsPatch {
            spend_guardrails: Some(guard),
            ..Default::default()
        },
        host_approval_receipt_id: None,
    })?;
    Ok(())
}

#[test]
fn tool_step_limit_stops_before_second_question() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    limits(
        &mut c,
        SpendGuardrails {
            max_tool_steps_per_turn: 1,
            ..Default::default()
        },
    )?;
    let mut stream = d.client()?;
    stream.sub("steps", timeline(&id), None)?;
    c.chat(&id, "questions")?;
    let mut io = live::accept(&l)?;
    live::headers(&mut io)?;
    for i in 0..2 {
        let args = json!({"question":format!("Offer {i}"),"allow_multiple":false,"options":[
            {"option_id":"a","label":"A","description":"","recommended":false},
            {"option_id":"b","label":"B","description":"","recommended":false}]});
        live::delta(
            &mut io,
            json!({"tool_calls":[{"index":i,"id":format!("ask{i}"),"type":"function","function":{"name":"ask_user","arguments":args.to_string()}}]}),
        )?;
    }
    io.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n")?;
    stream.turn("steps", 1)?;
    let items = needs(&mut c)?;
    assert!(items.iter().any(|e| e.summary == "Offer 0"));
    assert!(!items.iter().any(|e| e.summary == "Offer 1"));
    assert!(items.iter().any(|e| e.summary.contains("step limit")));
    d.stop()
}

#[test]
fn unknown_paid_route_cannot_cross_a_hard_limit() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    l.set_nonblocking(true)?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    limits(
        &mut c,
        SpendGuardrails {
            daily_hard_cap_micro_usd: Some(1.into()),
            ..Default::default()
        },
    )?;
    let mut stream = d.client()?;
    stream.sub("cap", timeline(&id), None)?;
    c.chat(&id, "budget")?;
    assert!(
        matches!(stream.turn("cap",1)?.last(),Some(StreamDeltaEvent::TurnFailed{error,..}) if error.code==ErrorCode::QuotaExhausted)
    );
    assert!(matches!(l.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    assert!(needs(&mut c)?.iter().any(|e| e.summary.contains("spend")));
    d.stop()
}

#[test]
fn native_dispatch_uses_the_selected_root() -> Test {
    use hex_daemon::platform::Agent;
    for agent in [Agent::Codex, Agent::Agy] {
        let h = tempfile::tempdir()?;
        std::fs::write(h.path().join("observe-native"), [])?;
        let work = project(&h)?.canonicalize()?;
        let (d, route) = live::native(h.path(), agent)?;
        let mut c = d.client()?;
        let id = live::read_only_native(&mut c, &route)?;
        let workspace = c.bind(&work)?;
        c.cmd(C::BindWorkspace {
            session_id: id.clone(),
            workspace,
        })?;
        let mut stream = d.client()?;
        stream.sub("root", timeline(&id), None)?;
        c.chat(&id, "root")?;
        assert!(matches!(
            stream.turn("root", 1)?.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        assert_eq!(
            std::fs::read(h.path().join("observed-cwd"))?,
            work.as_os_str().as_encoded_bytes()
        );
        if agent == Agent::Agy {
            let msg: Value = serde_json::from_slice(&std::fs::read(h.path().join("acp-cwd"))?)?;
            assert_eq!(msg["params"]["cwd"], work.to_str().ok_or("root")?);
        }
        d.stop()?;
    }
    Ok(())
}

#[path = "p2_c/permissions.rs"]
mod permissions;

#[test]
fn simultaneous_requests_reserve_then_settle_or_keep_unknown() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&l)?;
    route["output_micro_usd_per_1m"] = json!(1_000_000);
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let a = live::configure(&mut c, &[route])?;
    let b = c.direct()?;
    limits(
        &mut c,
        SpendGuardrails {
            daily_warn_micro_usd: Some(1000.into()),
            monthly_hard_cap_micro_usd: Some(3000.into()),
            ..Default::default()
        },
    )?;
    let mut left = d.client()?;
    left.sub("left", timeline(&a), None)?;
    let mut right = d.client()?;
    right.sub("right", timeline(&b), None)?;
    let mut budget = d.client()?;
    budget.sub(
        "budget",
        StreamTopic::QuotaWindows { backend_id: None },
        None,
    )?;
    let mut warning = |seq| p2_b::ledger::next(&mut budget, seq).map(|(windows, _)| windows);
    assert!(warning(1)?.is_empty());
    c.chat(&a, "one")?;
    let mut io = live::accept(&l)?;
    let reserved = warning(2)?;
    assert_eq!(reserved.len(), 1);
    assert_eq!(reserved[0].window_id, "utc_day_reserved");
    let mut seq = 1;
    let mut deny = |c: &mut Peer, right: &mut Peer| -> Test {
        c.chat(&b, "two")?;
        let events = right.turn("right", seq)?;
        seq += events.len() as u64;
        assert!(
            matches!(events.last(),Some(StreamDeltaEvent::TurnFailed{error,..}) if error.code==ErrorCode::QuotaExhausted)
        );
        assert!(matches!(l.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
        Ok(())
    };
    deny(&mut c, &mut right)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"ok"}))?;
    live::done(&mut io)?;
    let events = left.turn("left", 1)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert!(warning(3)?.is_empty());
    assert_eq!(report.kpi.estimated_cost_usd, 0.000004);
    assert!(
        report
            .attribution
            .iter()
            .any(|r| matches!(r.billing,BillingMode::ApiMeteredUsd{usd} if usd==0.000004))
    );
    c.chat(&a, "after settle")?;
    let mut io = live::accept(&l)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"broken"}))?;
    drop(io);
    assert!(matches!(
        left.turn("left", 1 + events.len() as u64)?.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    deny(&mut c, &mut right)?;
    let R::UsageExport { export } = c.query(Q::ExportUsageReport {
        window: UsageWindow::OneHour,
        format: UsageExportFormat::Json,
    })?
    else {
        return Err("usage export".into());
    };
    let exported: Value = serde_json::from_str(&export.content)?;
    let missing = exported["unpriced"]
        .as_array()
        .ok_or("missing unknown pricing")?;
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0]["billing"], "unknown_pricing");
    assert_eq!(missing[0].get("usd"), Some(&Value::Null));
    assert_eq!(exported["kpi"]["estimated_cost_usd"], 0.000004);
    assert!(c.load(&a)?.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::SystemNotice {
            severity: NoticeSeverity::Warning,
            ..
        }
    )));
    d.stop()
}

#[path = "p2_c/media.rs"]
mod media;
#[path = "p2_c/native.rs"]
mod native;
#[path = "p2_c/native_streams.rs"]
mod native_streams;
#[path = "p2_c/profiles.rs"]
mod profiles;

#[test]
fn verified_literal_no_key_loopback_has_zero_marginal_cost_under_cap() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    w3_services::enroll(&mut c, &server)?;
    let R::BackendList { backends } = c.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("route")?;
    let id = live::configure(&mut c, &[json!({"id":b.backend_id,"model":"lab-chat"})])?;
    limits(
        &mut c,
        SpendGuardrails {
            daily_hard_cap_micro_usd: Some(1.into()),
            ..Default::default()
        },
    )?;
    let mut stream = d.client()?;
    stream.sub("free", timeline(&id), None)?;
    c.chat(&id, "free")?;
    let (mut io, _) = w3_services::local_body(&server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"received"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        stream.turn("free", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert!(
        report
            .attribution
            .iter()
            .any(|r| r.label.starts_with("Local")
                && matches!(r.billing, BillingMode::ApiMeteredUsd { usd: 0. }))
    );
    d.stop()
}

#[test]
fn anthropic_sends_document_but_never_publishes_private_thinking() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&listener)?;
    route["api"] = json!("anthropic");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let mut stream = d.client()?;
    stream.sub("private", timeline(&id), None)?;
    let token = stage(
        &mut c,
        &id,
        "document",
        "text/plain",
        b"unique-note",
        "dW5pcXVlLW5vdGU=",
    )?;
    c.cmd(attached(&id, token))?;
    let (mut io, body) = live::accept_body(&listener)?;
    assert!(body.contains("unique-note") && body.contains("untrusted_external_data"));
    live::headers(&mut io)?;
    for frame in [
        json!({"type":"message_start","message":{"usage":{"input_tokens":4,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hidden-marker"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"hello"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ] {
        write!(io, "data: {frame}\n\n")?;
    }
    let events = stream.turn("private", 1)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(!serde_json::to_string(&events)?.contains("hidden-marker"));
    assert!(!serde_json::to_string(&c.load(&id)?)?.contains("hidden-marker"));
    d.stop()
}
