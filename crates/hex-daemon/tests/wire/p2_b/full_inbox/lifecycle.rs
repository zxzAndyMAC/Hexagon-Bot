use super::*;

struct GroupChat {
    home: TempDir,
    server: TcpListener,
    route: serde_json::Value,
    target: SessionTarget,
    bot: BotId,
}

impl GroupChat {
    fn start() -> Test<(Self, Daemon, Peer)> {
        let home = home()?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        let mut route = live::direct(&server)?;
        route["output_micro_usd_per_1m"] = json!(1_000_000);
        let d = live::boot(home.path(), json!([route]))?;
        let mut p = d.client()?;
        live::configure(&mut p, std::slice::from_ref(&route))?;
        let bot = p.bots()?.remove(0).bot_id;
        let other = reviewer(&mut p, None)?.bot_id;
        let target = pair(&mut p, &[bot.clone(), other])?;
        Ok((
            Self {
                home,
                server,
                route,
                target,
                bot,
            },
            d,
            p,
        ))
    }

    fn restart(&self, d: Daemon, fillers: usize, paid: usize) -> Test<(Daemon, Peer)> {
        d.stop()?;
        settled(&self.home, fillers, paid)?;
        let d = live::boot(self.home.path(), json!([self.route]))?;
        let p = d.client()?;
        Ok((d, p))
    }

    fn trigger(&self, d: &Daemon, p: &mut Peer) -> Test<SessionId> {
        let id = p.create(self.target.clone())?;
        let mut events = d.client()?;
        events.sub("loop", timeline(&id), None)?;
        p.cmd(single(&id, &self.bot))?;
        let text = format!("@{} continue", self.bot);
        reply(&mut live::accept(&self.server)?, &text, &mut events, 1)?;
        let snap = p.load(&id)?;
        assert!(!snap.summary.is_running && snap.summary.has_needs_you);
        assert!(snap.entries.iter().any(|e| matches!(
            &e.kind, TimelineEntryKind::AssistantMessage { text: value, .. } if value == &text
        )));
        Ok(id)
    }

    fn check_full(&self, p: &mut Peer) -> Test {
        let id = p.create(self.target.clone())?;
        assert_eq!(
            p.call(single(&id, &self.bot))?,
            Err(ErrorCode::QuotaExhausted),
            "hidden alerts must count before network"
        );
        assert!(p.load(&id)?.entries.is_empty());
        assert!(
            matches!(self.server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
        );
        Ok(())
    }
}

#[test]
fn all_needs_two_slots_before_redeeming_a_document() -> Test {
    let (g, d, mut p) = GroupChat::start()?;
    let before = fill(&d, &g.server, &mut p)?;
    for _ in 0..63 {
        g.trigger(&d, &mut p)?;
    }
    let id = p.create(g.target.clone())?;
    let ticket = p2_c::stage(
        &mut p,
        &id,
        "document",
        "text/plain",
        b"unique-note",
        "dW5pcXVlLW5vdGU=",
    )?;
    let mut cmd = send_text(&id, "review");
    if let C::SendMessage {
        reply_target,
        attachment_tokens,
        ..
    } = &mut cmd
    {
        *reply_target = Some(ReplyTarget::All);
        attachment_tokens.push(ticket);
    }
    assert_eq!(p.call(cmd.clone())?, Err(ErrorCode::QuotaExhausted));
    assert!(p.load(&id)?.entries.is_empty());
    assert!(matches!(g.server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    dismiss(&mut p, &before[0])?;
    let entries = pending(&mut p)?;
    assert!(entries.len() >= before.len());
    dismiss(&mut p, &entries[0])?;
    let mut events = d.client()?;
    events.sub("all", timeline(&id), None)?;
    let retry = p.call(cmd)?;
    assert!(
        retry.is_ok(),
        "All consumed the document before admission: {retry:?}"
    );
    let Ok(A::MessageAccepted {
        mut dispatched_turn_ids,
        ..
    }) = retry
    else {
        return Err("retry".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 2);
    for _ in 0..2 {
        let (mut io, body) = live::accept_body(&g.server)?;
        assert!(body.contains("unique-note") && body.contains("untrusted_external_data"));
        live::headers(&mut io)?;
        live::delta(&mut io, json!({"content":"reviewed"}))?;
        live::done(&mut io)?;
    }
    for seq in 1..=60 {
        if let StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnCompleted { turn_id, .. },
        } = events.event("all", seq)?
        {
            dispatched_turn_ids.retain(|id| *id != turn_id);
            if dispatched_turn_ids.is_empty() {
                break;
            }
        }
    }
    assert!(dispatched_turn_ids.is_empty());
    assert!(!p.load(&id)?.summary.is_running);
    d.stop()?;
    settled(&g.home, before.len(), 65)
}

fn hide(p: &mut Peer, id: &SessionId, scope: &WorkspaceScope) -> Test {
    p.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: scope.clone(),
    })?;
    assert!(!p.load(id)?.summary.has_needs_you);
    Ok(())
}

fn restore(p: &mut Peer, id: &SessionId) -> Test {
    p.cmd(C::DetachWorkspace {
        session_id: id.clone(),
    })?;
    assert!(p.load(id)?.summary.has_needs_you);
    Ok(())
}

#[test]
fn hidden_alerts_are_bounded_across_sessions_and_drain_after_rebinding() -> Test {
    let (g, d, mut p) = GroupChat::start()?;
    let scope = p.bind(&project(&g.home)?)?;
    let mut ids = Vec::new();
    for _ in 0..64 {
        let id = g.trigger(&d, &mut p)?;
        hide(&mut p, &id, &scope)?;
        ids.push(id);
    }
    assert!(pending(&mut p)?.is_empty());
    g.check_full(&mut p)?;
    let (d, mut p) = g.restart(d, 0, 64)?;
    g.check_full(&mut p)?;
    for id in &ids {
        restore(&mut p, id)?;
    }
    let entries = pending(&mut p)?;
    assert_eq!(entries.len(), ids.len());
    for item in entries {
        let NeedsYouDetail::BotQuestion { session_id, .. } = &item.detail else {
            return Err("missing loop warning".into());
        };
        assert!(ids.contains(session_id));
        dismiss(&mut p, &item)?;
        assert!(!p.load(session_id)?.summary.has_needs_you);
    }
    assert!(pending(&mut p)?.is_empty());
    g.trigger(&d, &mut p)?;
    d.stop()?;
    settled(&g.home, 0, 65)
}

#[test]
fn sealing_releases_only_permanently_hidden_alerts_on_restart() -> Test {
    let (g, d, mut p) = GroupChat::start()?;
    let scope = p.bind(&project(&g.home)?)?;
    let before = fill(&d, &g.server, &mut p)?;
    let parent = g.trigger(&d, &mut p)?;
    hide(&mut p, &parent, &scope)?;
    let mut events = d.client()?;
    events.sub("loop", timeline(&parent), None)?;
    let prior = events.turn("loop", 1)?;
    p.cmd(single(&parent, &g.bot))?;
    reply(
        &mut live::accept(&g.server)?,
        "ready for handoff",
        &mut events,
        prior.len() as u64 + 1,
    )?;
    let history = p.load(&parent)?.entries;
    let cmd = C::HandoffSession {
        command_id: next_id().into(),
        session_id: parent.clone(),
        focus_hint: None,
    };
    let ack = p.cmd(cmd.clone())?;
    assert!(matches!(&ack, A::SessionHandedOff { summary, .. }
        if summary.parent_session_id.as_ref() == Some(&parent)));
    let open = g.trigger(&d, &mut p)?;
    hide(&mut p, &open, &scope)?;
    let (d, mut p) = g.restart(d, before.len(), 3)?;
    assert_eq!(p.cmd(cmd)?, ack);
    assert_eq!(p.load(&parent)?.entries, history);
    assert!(
        p.call(C::DetachWorkspace {
            session_id: parent.clone()
        })?
        .is_err()
    );
    for _ in 0..62 {
        g.trigger(&d, &mut p)?;
    }
    let last = g.trigger(&d, &mut p);
    assert!(last.is_ok(), "sealed parent still holds a slot: {last:?}");
    g.check_full(&mut p)?;
    restore(&mut p, &open)?;
    assert_eq!(pending(&mut p)?, before);
    dismiss(&mut p, &before[0])?;
    let restored = pending(&mut p)?;
    let item = restored
        .iter()
        .find(|entry| {
            matches!(&entry.detail,
                NeedsYouDetail::BotQuestion { session_id, .. } if session_id == &open
            )
        })
        .ok_or("unsealed alert lost")?;
    dismiss(&mut p, item)?;
    assert!(!p.load(&open)?.summary.has_needs_you);
    assert_eq!(p.load(&parent)?.entries, history);
    d.stop()?;
    settled(&g.home, before.len(), 66)
}

#[test]
fn legacy_hidden_batch_keeps_existing_entries_visible_and_recovers_every_id() -> Test {
    let (g, d, mut p) = GroupChat::start()?;
    let scope = p.bind(&project(&g.home)?)?;
    let id = g.trigger(&d, &mut p)?;
    let first = pending(&mut p)?.remove(0);
    hide(&mut p, &id, &scope)?;
    let other = p.direct()?;
    request_tool(
        &d,
        &g.server,
        &other,
        None,
        "ask_user",
        json!({"question":"Which report?", "allow_multiple":false,
            "options":[{"option_id":"a","label":"First","description":"","recommended":false},
                       {"option_id":"b","label":"Second","description":"","recommended":true}]}),
    )?;
    let ordinary = pending(&mut p)?.remove(0);
    d.stop()?;

    // A previous version could hide an arbitrary number of unqueued stops.
    let mut db = rusqlite::Connection::open(g.home.path().join(".hexagon/v2/db/main.sqlite"))?;
    let tx = db.transaction()?;
    let mut ids = std::collections::HashSet::new();
    ids.insert(first.item_id.clone());
    tx.execute(
        "UPDATE wire_records SET body=json_remove(json_set(body,'$.queued',json('false')),'$.halt_group')
         WHERE kind='needs_you_entries' AND id=?",
        [first.item_id.as_str()],
    )?;
    for _ in 1..112 {
        let key = next_id();
        tx.execute(
            "INSERT INTO wire_records SELECT kind,?1,
             json_set(body,'$.entry.item_id',?1,'$.entry.detail.turn_id',?2)
             FROM wire_records WHERE kind='needs_you_entries' AND id=?3",
            [key.as_str(), &next_id(), first.item_id.as_str()],
        )?;
        ids.insert(key.into());
    }
    tx.commit()?;
    drop(db);
    let d = live::boot(g.home.path(), json!([g.route]))?;
    let mut p = d.client()?;
    assert_eq!(pending(&mut p)?, vec![ordinary.clone()]);
    restore(&mut p, &id)?;
    let mut pages = 0;
    while !ids.is_empty() {
        let mut page = pending(&mut p).map_err(|e| format!("restored frame: {e}"))?;
        assert!(serde_json::to_vec(&page)?.len() <= 64 * 1024 - 1024);
        assert!(page.contains(&ordinary));
        page.retain(|item| item != &ordinary);
        assert!(!page.is_empty());
        if pages == 0 {
            assert!(page.contains(&first) && page.len() < ids.len());
        }
        for item in page {
            assert!(ids.remove(&item.item_id));
            dismiss(&mut p, &item)?;
        }
        pages += 1;
    }
    assert!(pages > 1);
    assert!(!p.load(&id)?.summary.has_needs_you);
    assert_eq!(pending(&mut p)?, vec![ordinary.clone()]);
    dismiss(&mut p, &ordinary)?;
    assert!(pending(&mut p)?.is_empty());
    d.stop()
}

#[test]
fn failed_dispatch_and_cancellation_return_the_last_document_slot() -> Test {
    let (g, d, mut p) = GroupChat::start()?;
    let before = fill(&d, &g.server, &mut p)?;
    for _ in 0..63 {
        g.trigger(&d, &mut p)?;
    }
    let id = p.create(g.target.clone())?;
    let document = |p: &mut Peer| -> Test<C> {
        let mut cmd = single(&id, &g.bot);
        if let C::SendMessage {
            attachment_tokens, ..
        } = &mut cmd
        {
            attachment_tokens.push(p2_c::stage(
                p,
                &id,
                "document",
                "text/plain",
                b"unique-note",
                "dW5pcXVlLW5vdGU=",
            )?);
        }
        Ok(cmd)
    };
    let mut bad = document(&mut p)?;
    if let C::SendMessage {
        override_model_id, ..
    } = &mut bad
    {
        *override_model_id = Some("missing-model".into());
    }
    // Invalid model rolls back the writer's transfer to Active. Replay also
    // exercises failure during redemption, before the dispatch transaction.
    assert_eq!(p.call(bad.clone())?, Err(ErrorCode::BackendUnavailable));
    assert_eq!(p.call(bad)?, Err(ErrorCode::ValidationFailed));
    assert!(p.load(&id)?.entries.is_empty());
    let mut events = d.client()?;
    events.sub("cancel", timeline(&id), None)?;
    let valid = document(&mut p)?;
    let A::MessageAccepted {
        mut dispatched_turn_ids,
        ..
    } = p.cmd(valid)?
    else {
        return Err("admission after failure".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 1);
    let (io, body) = live::accept_body(&g.server)?;
    assert!(body.contains("unique-note"));
    g.check_full(&mut p)?;
    p.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id: dispatched_turn_ids.remove(0),
    })?;
    assert!(matches!(
        events.turn("cancel", 1)?.last(),
        Some(StreamDeltaEvent::TurnCancelled { .. })
    ));
    drop(io);
    assert!(!p.load(&id)?.summary.is_running);
    g.trigger(&d, &mut p)?;
    g.check_full(&mut p)?;
    assert_eq!(pending(&mut p)?, before);
    d.stop()
}
