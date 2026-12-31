use super::*;

fn event(io: &mut TcpStream, frame: Value) -> Test {
    write!(io, "data: {frame}\n\n")?;
    Ok(())
}

fn summary(io: &mut TcpStream, text: &str) -> Test {
    event(
        io,
        json!({"type":"response.reasoning_summary_text.delta","delta":text}),
    )
}

fn answer(io: &mut TcpStream, text: &str) -> Test {
    event(
        io,
        json!({"type":"response.output_text.delta","item_id":"answer","delta":text}),
    )
}

fn complete(io: &mut TcpStream) -> Test {
    event(
        io,
        json!({"type":"response.completed","response":{"status":"completed",
        "usage":{"input_tokens":8,"output_tokens":4}}}),
    )
}

#[test]
fn responses_budget_includes_escaped_text_and_summary_and_settles_once() -> Test {
    for (body, fold) in [
        ("答a".repeat(4352), "公开".repeat(2902)),
        ("\"\\\n".repeat(12000), "摘要".into()),
        ("引\"\\\n".repeat(4000), "公开".repeat(1000)),
        ("\"\\\n".repeat(6000), "公开摘要".into()),
    ] {
        let h = home()?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        let mut route = metered(&server)?;
        route["api"] = json!("responses");
        let d = live::boot(h.path(), json!([route]))?;
        let mut c = d.client()?;
        let id = live::configure(&mut c, std::slice::from_ref(&route))?;
        let mut p = d.client()?;
        p.sub("large", timeline(&id), None)?;
        let turn = c.chat(&id, "answer")?.remove(0);
        let mut io = live::accept(&server)?;
        live::headers(&mut io)?;
        summary(&mut io, &fold)?;
        answer(&mut io, &body)?;
        complete(&mut io)?;
        drop(io);
        let events = p.turn("large", 1)?;
        let streamed: String = events
            .iter()
            .filter_map(|e| match e {
                StreamDeltaEvent::TextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(streamed, body);
        let snapshot = c.load(&id)?;
        let last = snapshot.entries.last().ok_or("answer")?;
        assert!(
            matches!(events.last(), Some(StreamDeltaEvent::TurnCompleted {
            turn_id, committed_seq, output_tokens, ..
        }) if *turn_id == turn && *committed_seq == last.seq && output_tokens.get() == 4)
        );
        assert_eq!(snapshot.entries.len(), 2);
        assert!(!snapshot.summary.is_running);
        let TimelineEntryKind::AssistantMessage {
            text,
            reasoning_summary: Some(reason),
            ..
        } = &last.kind
        else {
            return Err("missing assistant or public summary".into());
        };
        assert!(serde_json::to_vec(last)?.len() <= 32 * 1024);
        assert!(text != &body || reason.summary_text != fold);
        assert!(!text.is_empty() && body.starts_with(text));
        if text != &body {
            let TimelineEntryKind::AssistantMessage {
                full_text_bytes: Some(bytes),
                full_text_sha256: Some(hash),
                ..
            } = &last.kind
            else {
                return Err("missing full text metadata".into());
            };
            assert_eq!(bytes.get(), body.len() as u64);
            assert_eq!(hash.as_str(), hex_core::sha256(body.as_bytes()).to_hex());
        }
        let (shown, original) = (&reason.summary_text, &fold);
        {
            if shown != original {
                let prefix = shown
                    .strip_suffix("… [truncated]")
                    .ok_or("unmarked truncation")?;
                assert!(!prefix.is_empty() && original.starts_with(prefix));
            }
        }
        assert_charged(&mut c)?;
        d.stop()?;
        let reopened = live::boot(h.path(), json!([route]))?;
        let mut c = reopened.client()?;
        assert_eq!(c.load(&id)?.entries, snapshot.entries);
        assert_charged(&mut c)?;
        reopened.stop()?;
    }
    Ok(())
}

// The same saved, keyless Responses service selects a bot and handles the turn.
fn smart_group(c: &mut Peer, server: &TcpListener) -> Test<(SessionId, BotId)> {
    server.set_nonblocking(true)?;
    let A::ServicePrepared { prepared } = c.cmd(C::PrepareService {
        draft: ServiceDraftInput {
            preset_id: None,
            brand_key: None,
            name: "Replies".into(),
            protocol: ModelServiceProtocol::OpenAiResponses,
            base_url: format!("http://{}", server.local_addr()?),
            local_no_key: true,
        },
        expected_rev: None,
        target_service_id: None,
    })?
    else {
        return Err("prepare".into());
    };
    let catalog = server.try_clone()?;
    let responder = std::thread::spawn(move || -> Result<(), String> {
        let (mut io, headers) = w3_services::request(&catalog).map_err(|e| e.to_string())?;
        assert!(headers.starts_with("get /v1/models "));
        let body = r#"{"data":[{"id":"reviewer"}]}"#;
        write!(io,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).map_err(|e| e.to_string())
    });
    c.query(Q::FetchServiceModels {
        service_or_draft_id: prepared.draft_id.to_string(),
        cursor: None,
    })?;
    responder.join().map_err(|_| "catalog")??;
    let A::ServiceSaved { service } = c.cmd(C::CreateService {
        command_id: next_id().into(),
        draft_id: prepared.draft_id,
        credential_receipt_id: None,
        enabled: true,
    })?
    else {
        return Err("service".into());
    };
    c.cmd(C::SetBackgroundUtilityRoute {
        command_id: next_id().into(),
        service_id: Some(service.id),
        model_id: Some("reviewer".into()),
    })?;
    let R::BackendList { backends } = c.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backend".into());
    };
    let backend = backends
        .iter()
        .find(|b| b.display_name == "Replies")
        .ok_or("saved route")?;
    let (_, bot) = configure(c, &[json!({"id":backend.backend_id,"model":"reviewer"})])?;
    let other = c
        .bots()?
        .into_iter()
        .find(|b| b.bot_id != bot)
        .ok_or("other bot")?;
    let A::GroupSaved { group } = c.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "Review".into(),
        color_token: "accent".into(),
        member_bot_ids: vec![other.bot_id, bot.clone()],
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
            max_bot_hops: 3,
        },
    })?
    else {
        return Err("group".into());
    };
    Ok((
        c.create(SessionTarget::GroupChat {
            group_id: group.group_id,
        })?,
        bot,
    ))
}

fn responses(server: &TcpListener) -> Test<(TcpStream, Value)> {
    let (mut io, headers) = w3_services::request(server)?;
    assert!(headers.starts_with("post /v1/responses "));
    let n = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse()?;
    let mut body = vec![0; n];
    io.read_exact(&mut body)?;
    live::headers(&mut io)?;
    Ok((io, serde_json::from_slice(&body)?))
}

#[path = "plan_conflicts.rs"]
mod plan_conflicts;

fn plan(io: &mut TcpStream, id: &str) -> Test {
    approval_call(io, id, "propose_plan", PLAN)
}

fn approval_call(io: &mut TcpStream, id: &str, operation: &str, target: &str) -> Test {
    event(
        io,
        json!({"type":"response.output_item.added","item":{
        "type":"function_call","name":"request_approval","id":id,"call_id":id}}),
    )?;
    let args = json!({"operation":operation,"target":target});
    event(
        io,
        json!({"type":"response.function_call_arguments.done","item_id":id,"arguments":args.to_string()}),
    )
}

#[test]
fn smart_approval_projects_early_and_late_public_summary_onto_one_card() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, bot) = smart_group(&mut c, &server)?;
    let mut stream = d.client()?;
    stream.sub("card", timeline(&id), None)?;
    let mut cmd = send_text(&id, "Review this");
    if let C::SendMessage { reply_target, .. } = &mut cmd {
        *reply_target = Some(ReplyTarget::Smart);
    }
    let mut sender = d.client()?;
    let send = std::thread::spawn(move || sender.cmd(cmd).map_err(|e| e.to_string()));
    let (mut utility, request) = responses(&server)?;
    assert!(request.get("tools").is_none());
    assert_eq!(request["max_output_tokens"], 1024);
    let rationale = "Review assignment";
    answer(
        &mut utility,
        &json!({"selected_bot_ids":[bot],"rationale":rationale}).to_string(),
    )?;
    complete(&mut utility)?;
    drop(utility);
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = send.join().map_err(|_| "send")??
    else {
        return Err("dispatch".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 1);
    let turn = &dispatched_turn_ids[0];
    let (mut io, request) = responses(&server)?;
    assert!(request["tools"].to_string().contains("request_approval"));
    let background = live::totals(&mut c)?;
    assert_eq!(background.total_input_tokens.get(), 8);
    assert_eq!(background.total_output_tokens.get(), 4);
    summary(&mut io, "public")?;
    plan(&mut io, "review")?;
    assert!(
        matches!(stream.event("card",1)?, StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::TurnStarted {bot_id, routing_rationale:Some(r), ..}
    } if bot_id == bot && r == rationale)
    );
    assert!(matches!(
        stream.event("card", 2)?,
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::ReasoningDelta { .. }
        }
    ));
    let StreamPayload::SessionDelta {
        delta:
            StreamDeltaEvent::ToolEvent {
                receipt,
                attempt_epoch,
                ..
            },
    } = stream.event("card", 3)?
    else {
        return Err("approval".into());
    };
    let check_card = |snap: &CanonicalSessionSnapshot, expected: Option<&str>| -> Test<SafeU64> {
        assert_eq!(snap.entries.len(), 2);
        let card = &snap.entries[1];
        assert!(serde_json::to_vec(card)?.len() <= 32 * 1024);
        assert!(matches!(&card.kind, TimelineEntryKind::AssistantMessage {
            bot_id, turn_id, attempt_epoch: epoch, reasoning_summary,routing_rationale:Some(r),text,tool_receipts,..
        } if bot_id==&bot && turn_id==turn && *epoch==attempt_epoch && reasoning_summary.as_ref().map(|fold|fold.summary_text.as_str())==expected && r==rationale
            && text.is_empty() && tool_receipts.as_slice()==std::slice::from_ref(&receipt)));
        Ok(card.seq)
    };
    let seq = check_card(&c.load(&id)?, None)?;
    summary(&mut io, " update")?;
    complete(&mut io)?;
    drop(io);
    let events = stream.turn("card", 4)?;
    assert!(
        matches!(events.last(),Some(StreamDeltaEvent::TurnCompleted { turn_id,committed_seq,output_tokens,.. })
        if turn_id==turn && *committed_seq==seq && *output_tokens==SafeU64::ZERO)
    );
    assert_eq!(check_card(&c.load(&id)?, Some("public update"))?, seq);
    assert_eq!(needs(&mut c)?.len(), 1);
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("usage".into());
    };
    assert_eq!(report.kpi.total_output_tokens.get(), 8);
    assert_eq!(report.kpi.total_input_tokens.get(), 16);
    d.stop()?;
    let reopened = Daemon::launch(h.path(), false)?;
    let mut c = reopened.client()?;
    assert_eq!(check_card(&c.load(&id)?, Some("public update"))?, seq);
    assert!(needs(&mut c)?.is_empty());
    assert_eq!(live::totals(&mut c)?.total_output_tokens.get(), 8);
    let db = rusqlite::Connection::open_with_flags(
        h.path().join(".hexagon/v2/db/telemetry.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let records: (i64, i64, i64) = db.query_row(
        "SELECT count(*),count(DISTINCT attempt_id),count(DISTINCT request_id)
         FROM (SELECT attempt_id,request_id FROM usage_records GROUP BY attempt_id,request_id
               HAVING sum(input_tokens)=8 AND sum(output_tokens)=4)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(records, (2, 2, 2));
    reopened.stop()
}

#[test]
fn late_summary_fits_the_published_approval_and_keeps_exact_charge() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = metered(&l)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &[route])?;
    let mut p = d.client()?;
    let (turn, mut io, item) = pending_call(&mut c, &mut p, &l, &id)?;
    let initial = c.load(&id)?;
    let seq = initial.summary.last_seq;
    let raw = "公\"\\\n".repeat(4100);
    summary(&mut io, &raw)?;
    complete(&mut io)?;
    drop(io);
    let events = p.turn("pending", 3)?;
    assert!(
        matches!(events.last(),Some(StreamDeltaEvent::TurnCompleted {
        turn_id,committed_seq,output_tokens,..
    }) if turn_id == &turn && *committed_seq==seq && *output_tokens == SafeU64::ZERO)
    );
    let snapshot = c.load(&id)?;
    assert_eq!(snapshot.entries.len(), initial.entries.len());
    let mut original = initial.entries.last().ok_or("published")?.clone();
    let projected = snapshot.entries.last().ok_or("loaded")?;
    assert!(serde_json::to_vec(projected)?.len() <= 32 * 1024);
    let TimelineEntryKind::AssistantMessage {
        reasoning_summary: Some(fold),
        ..
    } = &projected.kind
    else {
        return Err("late summary".into());
    };
    let prefix = fold
        .summary_text
        .strip_suffix("… [truncated]")
        .ok_or("truncation")?;
    assert!(!prefix.is_empty() && raw.starts_with(prefix));
    if let TimelineEntryKind::AssistantMessage {
        reasoning_summary, ..
    } = &mut original.kind
    {
        assert!(reasoning_summary.is_none());
        *reasoning_summary = Some(fold.clone());
    }
    assert_eq!(&original, projected);
    assert_charged(&mut c)?;
    settle(&mut c, &item, Rejected)?;
    assert_charged(&mut c)?;
    d.stop()
}

fn after(c: &mut Peer, id: &SessionId, seq: SafeU64) -> Test<CanonicalSessionSnapshot> {
    let R::SessionLoaded { snapshot } = c.query(Q::LoadSession {
        session_id: id.clone(),
        since_seq: Some(seq),
        limit: None,
    })?
    else {
        return Err("page".into());
    };
    Ok(*snapshot)
}

#[test]
fn only_the_last_approval_has_a_fold_and_pages_count_escaped_projection_bytes() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = metered(&l)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &[route])?;
    let mut p = d.client()?;
    p.sub("many", timeline(&id), None)?;
    let turn = c.chat(&id, &"check this task ".repeat(900))?.remove(0);
    let mut io = live::accept(&l)?;
    live::headers(&mut io)?;
    summary(&mut io, &"公\"\\\n".repeat(3800))?;
    plan(&mut io, "first")?;
    plan(&mut io, "second")?;
    complete(&mut io)?;
    drop(io);
    let events = p.turn("many", 1)?;
    let Some(StreamDeltaEvent::TurnCompleted {
        turn_id,
        committed_seq,
        ..
    }) = events.last()
    else {
        return Err("completed".into());
    };
    assert_eq!(turn_id, &turn);
    assert_eq!(committed_seq.get(), 3);
    let first = c.load(&id)?;
    assert!(first.truncated);
    assert_eq!(first.entries.len(), 2);
    assert!(
        matches!(&first.entries[1].kind, TimelineEntryKind::AssistantMessage {
        reasoning_summary:None,tool_receipts,..
    } if tool_receipts.len()==1 && tool_receipts[0].call_id=="first")
    );
    let last = after(&mut c, &id, first.entries[1].seq)?;
    assert!(!last.truncated);
    assert_eq!(last.entries.len(), 1);
    assert_eq!(last.entries[0].seq, *committed_seq);
    assert!(
        matches!(&last.entries[0].kind, TimelineEntryKind::AssistantMessage {
        reasoning_summary:Some(_),tool_receipts,..
    } if tool_receipts.len()==1 && tool_receipts[0].call_id=="second")
    );
    let size = serde_json::to_vec(&last.entries[0])?.len();
    assert!(size <= 32 * 1024 && serde_json::to_vec(&first.entries)?.len() + size > 45000);
    let delta = after(&mut c, &id, *committed_seq)?;
    assert!(delta.entries.is_empty() && !delta.truncated);
    assert_eq!(needs(&mut c)?.len(), 2);
    assert_charged(&mut c)?;
    d.stop()
}

#[test]
fn interrupted_approval_does_not_finalize_a_partial_summary() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&l)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &[route])?;
    let mut p = d.client()?;
    let (turn, mut io, _) = pending_call(&mut c, &mut p, &l, &id)?;
    let before = c.load(&id)?.entries;
    summary(&mut io, "partial")?;
    event(
        &mut io,
        json!({"type":"response.failed","response":{"error":{"code":"insufficient_quota"}}}),
    )?;
    drop(io);
    let events = p.turn("pending", 3)?;
    assert!(
        matches!(events.first(),Some(StreamDeltaEvent::ReasoningDelta{delta,..}) if delta=="partial")
    );
    assert!(
        matches!(events.last(),Some(StreamDeltaEvent::TurnFailed{turn_id,error,..}) if *turn_id==turn && error.code==ErrorCode::QuotaExhausted)
    );
    // Failure appends one warning. Every pre-existing entry, including the
    // approval without a public summary, must remain byte-for-byte identical.
    let mut after = c.load(&id)?.entries;
    let notice = after.pop().ok_or("missing failure warning")?;
    assert_eq!(after, before);
    assert_eq!(notice.session_id, id);
    assert_eq!(
        notice.seq.get(),
        before.last().ok_or("approval")?.seq.get() + 1
    );
    assert_eq!(
        notice.kind,
        TimelineEntryKind::SystemNotice {
            code: Some(ErrorCode::QuotaExhausted),
            message: "This engine has no remaining quota.".into(),
            severity: NoticeSeverity::Warning,
        }
    );
    d.stop()
}

#[test]
fn inv_v411_sec8_fork_search_export_and_delete_use_complete_answer() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let mut route = metered(&server)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let mut stream = d.client()?;
    stream.sub("full", timeline(&id), None)?;
    c.chat(&id, "report")?;
    let mut io = live::accept(&server)?;
    live::headers(&mut io)?;
    let page = "| 第十六节 | 🙂 |\n".repeat(600);
    for _ in 0..6 {
        answer(&mut io, &page)?;
    }
    answer(&mut io, "第二十节 tailkeyword")?;
    complete(&mut io)?;
    drop(io);
    assert!(matches!(
        stream.turn("full", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let seq = c.load(&id)?.summary.last_seq;
    let A::SessionForked { session, .. } = c.cmd(C::ForkSession {
        command_id: uuid::Uuid::now_v7().to_string().into(),
        source_session_id: id.clone(),
        up_to_seq: seq,
        title: None,
    })?
    else {
        return Err("fork".into());
    };
    for sid in [id, session.session_id] {
        let snapshot = c.load(&sid)?;
        let TimelineEntryKind::AssistantMessage {
            text,
            full_text_sha256: Some(hash),
            ..
        } = &snapshot.entries.last().ok_or("missing")?.kind
        else {
            return Err("prefix".into());
        };
        let mut full = text.clone();
        loop {
            let R::TimelineEntryTextChunk {
                content_sha256,
                text_chunk,
                done,
                ..
            } = c.query(Q::ReadTimelineEntryTextChunk {
                session_id: sid.clone(),
                seq,
                offset: SafeU64::new(full.len() as u64)?,
                max_bytes: 24576.into(),
            })?
            else {
                return Err("chunk".into());
            };
            assert_eq!(&content_sha256, hash);
            assert!(!text_chunk.is_empty());
            full += &text_chunk;
            if done {
                break;
            }
        }
        assert_eq!(full, format!("{}第二十节 tailkeyword", page.repeat(6)));
        let R::HistorySearchResults { hits, .. } = c.query(Q::SearchHistory {
            query: "tailkeyword".into(),
            session_id: Some(sid.clone()),
            workspace_scope_id: None,
            include_archived: false,
            limit: None,
            offset: None,
        })?
        else {
            return Err("search".into());
        };
        assert_eq!(hits.len(), 1);
        let mut offset = None;
        let mut markdown = String::new();
        loop {
            let R::SessionMarkdownChunk {
                markdown_chunk,
                next_offset,
                done,
                ..
            } = c.query(Q::ExportSessionMarkdown {
                session_id: sid.clone(),
                include_tool_summaries: false,
                offset,
                max_bytes: Some(24576.into()),
            })?
            else {
                return Err("export".into());
            };
            markdown += &markdown_chunk;
            if done {
                break;
            }
            offset = Some(next_offset.ok_or("progress")?);
        }
        assert!(markdown.contains("tailkeyword"));
        c.cmd(C::DeleteSession {
            session_id: sid.clone(),
        })?;
        let db = rusqlite::Connection::open_with_flags(
            h.path().join(".hexagon/v2/db/main.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        assert!(
            !db.prepare("SELECT 1 FROM wire_records WHERE kind='AssistantFullText' AND id LIKE ?")?
                .exists([format!("{sid}/%")])?
        );
    }
    d.stop()
}

#[test]
fn sec9_human_draft_is_searchable_exportable_and_retryable_with_attachment() -> Test {
    check_human_attachment(
        "Continue the previous turn with these ask_question answers.\n{\"wizard_id\":\"demo\",\"state\":\"draft\",\"note\":\"review\"}",
        "review",
        2,
    )
}

#[test]
fn sec9_canonical_wizard_text_with_attachment_remains_user_input() -> Test {
    check_human_attachment(
        concat!(
            "Continue the previous turn with these ask_question answers.\n",
            r#"{"answer_text":null,"answers":[],"wizard_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02"}"#
        ),
        "01960c1a",
        3,
    )
}

fn check_human_attachment(prompt: &str, needle: &str, previous_version: u32) -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let routes = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(routes))?;
    let mut c = d.client()?;
    let sid = live::configure(&mut c, &routes)?;
    let mut stream = d.client()?;
    stream.sub("human", timeline(&sid), None)?;

    let token = stage(
        &mut c,
        &sid,
        "document",
        "text/plain",
        b"unique-note",
        "dW5pcXVlLW5vdGU=",
    )?;
    let mut cmd = attached(&sid, token);
    if let C::SendMessage { text, .. } = &mut cmd {
        *text = prompt.into();
    }
    c.cmd(cmd)?;
    let (io, body) = live::accept_body(&server)?;
    assert!(body.contains("unique-note") && body.contains(needle));
    drop(io);
    let failed = stream.turn("human", 1)?;
    assert!(matches!(
        failed.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    let entry = c.load(&sid)?.entries.remove(0);
    assert!(
        matches!(entry.kind,TimelineEntryKind::UserMessage{text,attachments,..} if text==prompt && attachments.len()==1)
    );
    let R::HistorySearchResults { hits, .. } = c.query(Q::SearchHistory {
        query: needle.into(),
        session_id: Some(sid.clone()),
        workspace_scope_id: None,
        include_archived: false,
        limit: None,
        offset: None,
    })?
    else {
        return Err("search".into());
    };
    assert!(hits.iter().any(|hit| hit.seq == entry.seq));
    let R::SessionMarkdownChunk { markdown_chunk, .. } = c.query(Q::ExportSessionMarkdown {
        session_id: sid.clone(),
        include_tool_summaries: false,
        offset: None,
        max_bytes: Some(24576.into()),
    })?
    else {
        return Err("export".into());
    };
    assert!(markdown_chunk.contains(needle) && markdown_chunk.contains("wizard"));
    assert!(markdown_chunk.contains("document"));
    c.cmd(C::RetryLastTurn {
        command_id: uuid::Uuid::now_v7().to_string().into(),
        session_id: sid.clone(),
    })?;
    let (mut io, body) = live::accept_body(&server)?;
    assert!(body.contains("unique-note") && body.contains(needle));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"received"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        stream.turn("human", failed.len() as u64 + 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()?;
    // Both older detectors omitted user input that resembled a continuation.
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute(
        "UPDATE history_search_meta SET schema_version=?",
        [previous_version],
    )?;
    db.execute_batch("DELETE FROM session_history_fts; DELETE FROM session_history_docs;")?;
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    let R::HistorySearchResults { hits, .. } = d.client()?.query(Q::SearchHistory {
        query: needle.into(),
        session_id: Some(sid),
        workspace_scope_id: None,
        include_archived: false,
        limit: None,
        offset: None,
    })?
    else {
        return Err("restored search".into());
    };
    assert!(hits.iter().any(|hit| hit.seq == entry.seq));
    d.stop()
}
