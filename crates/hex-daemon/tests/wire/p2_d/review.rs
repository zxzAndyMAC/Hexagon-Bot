use super::*;

#[test]
fn attachment_budget_counts_all_utf8_documents_before_dispatch() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let text = "中文".repeat(300);
    let submit = |c: &mut Peer, budget| -> Test<C> {
        c.cmd(C::SetContextPolicy {
            session_id: id.clone(),
            auto_compact_threshold_pct: Some(90),
            working_budget_tokens: Some(SafeU64::from_u32(budget)),
        })?;
        let mut cmd = send_text(&id, "read");
        let C::SendMessage {
            attachment_tokens, ..
        } = &mut cmd
        else {
            return Err("send".into());
        };
        let encoded = "5Lit5paH".repeat(300);
        let doc = ("document", "text/plain", text.as_str(), encoded.as_str());
        let folder = (
            "folder",
            "application/json",
            r#"{"entries":[],"folder_truncated":false}"#,
            "eyJlbnRyaWVzIjpbXSwiZm9sZGVyX3RydW5jYXRlZCI6ZmFsc2V9",
        );
        for (kind, mime, content, data) in [doc, doc, folder] {
            c.send(
                &json!({"BeginMedia":{"purpose":"composer_attachment","session_id":id,
                "asset_kind":kind,"display_name":"note","mime_type":mime,
                "byte_len":content.len(),"sha256":hex_core::sha256(content.as_bytes()).to_hex()}}),
            )?;
            let upload = c.read::<Value>()?["MediaStarted"]["upload_id"].clone();
            c.send(&json!({"AppendMedia":{"upload_id":upload,"offset":0,"data_base64":data}}))?;
            assert_eq!(
                c.read::<Value>()?["MediaProgress"]["next_offset"],
                content.len()
            );
            c.send(&json!({"FinishMedia":{"upload_id":upload}}))?;
            attachment_tokens.push(serde_json::from_value(
                c.read::<Value>()?["MediaStaged"]["attachment_token"].clone(),
            )?);
        }
        Ok(cmd)
    };
    let small = submit(&mut c, 2800)?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    assert_eq!(usage.window_tokens.get(), 0);
    assert_eq!(c.call(small)?, Err(ErrorCode::ContextOverflow));
    assert!(c.load(&id)?.entries.is_empty());
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));

    let mut p = d.client()?;
    p.sub("documents", timeline(&id), None)?;
    let large = submit(&mut c, 4096)?;
    c.cmd(large)?;
    let (mut io, body) = live::accept_body(&server)?;
    assert_eq!(body.matches(text.as_str()).count(), 2);
    assert!(body.contains("folder_manifest"));
    let request: Value = serde_json::from_str(&body)?;
    let prompt = request["messages"]
        .as_array()
        .and_then(|arr| arr.last())
        .and_then(|msg| msg["content"][0]["text"].as_str())
        .ok_or("prompt")?;
    let (_, media) = prompt.split_once('\n').ok_or("attachments")?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    let conversation = usage.breakdown.ok_or("parts")?.conversation.get();
    assert!(conversation >= 900 && conversation >= media.len().div_ceil(4) as u64);
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"read both"}))?;
    live::done(&mut io)?;
    drop(io);
    assert!(matches!(
        p.turn("documents", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let idle = c.load(&id)?.context_usage.ok_or("usage")?;
    assert!(idle.breakdown.ok_or("parts")?.conversation.get() < 900);
    let history = c.load(&id)?.entries;
    assert!(!serde_json::to_string(&history)?.contains(text.as_str()));
    d.stop()?;
    let d = live::boot(h.path(), json!([route]))?;
    let reopened = d.client()?.load(&id)?;
    assert_eq!(reopened.context_usage, Some(idle));
    assert_eq!(reopened.entries, history);
    d.stop()
}

fn approval_only(io: &mut std::net::TcpStream) -> Test {
    live::headers(io)?;
    let args = json!({"operation":"propose_plan","target":"Review\nCheck formatting"});
    live::delta(
        io,
        json!({"tool_calls":[{"index":0,"id":"request","type":"function",
        "function":{"name":"request_approval","arguments":args.to_string()}}]}),
    )?;
    let end = json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
    let usage = json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":4}});
    write!(io, "data: {end}\n\ndata: {usage}\n\ndata: [DONE]\n\n")?;
    Ok(())
}

fn allow_proposals(c: &mut Peer) -> Test {
    let bot = c.bots()?.remove(0);
    c.cmd(C::UpsertBot {
        bot_id: Some(bot.bot_id),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: None,
        capability_overrides: None,
        look_around: None,
    })?;
    Ok(())
}

#[test]
fn prompt_obeys_session_and_global_limits_before_and_after_switch() -> Test {
    use p2_b::{attest, digest};
    let h = home()?;
    let first = TcpListener::bind("127.0.0.1:0")?;
    let second = TcpListener::bind("127.0.0.1:0")?;
    let routes = vec![live::direct(&first)?, live::direct(&second)?];
    let d = live::boot(h.path(), json!(routes))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &routes)?;
    let ws = tempfile::tempdir()?;
    let workspace = c.bind(ws.path())?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    let R::AppSettings { settings } = c.query(Q::GetAppSettings)? else {
        return Err("settings".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(AutonomyTier::L3),
        ..Default::default()
    };
    let resource = digest(&settings)?;
    let kind = "UpdateAppSettings";
    let grant = attest(
        &mut c,
        kind,
        "global_app_settings",
        resource.to_hex(),
        resource,
        digest(&(kind, &patch))?,
    )?;
    c.cmd(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: Some(grant),
    })?;
    let s = c.load(&id)?.summary;
    let kind = "SetSessionPermissionMode";
    let mode = SessionPermissionMode::FullAutonomy;
    let receipt = attest(
        &mut c,
        kind,
        id.as_str(),
        s.updated_at_ms.get().to_string(),
        digest(&(&id, &s.target, &s.workspace, s.permission_mode))?,
        digest(&(kind, &id, mode))?,
    )?;
    c.cmd(C::SetSessionPermissionMode {
        session_id: id.clone(),
        mode,
        host_approval_receipt_id: Some(receipt),
    })?;
    let mut p = d.client()?;
    p.sub("policy", timeline(&id), None)?;
    c.chat(&id, "review")?;
    let (mut io, body) = live::accept_body(&first)?;
    assert!(
        body.contains("Only host-authorized writes and commands are permitted")
            && !body.contains("FullAutonomy.")
            && !body.contains("Only read-only inspection")
    );
    c.cmd(C::UpdateAppSettings {
        patch: AppSettingsPatch {
            default_autonomy_tier: Some(AutonomyTier::L1),
            ..Default::default()
        },
        host_approval_receipt_id: None,
    })?;
    io.write_all(b"HTTP/1.1 429 Error\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"insufficient_quota\"}}")?;
    io.shutdown(std::net::Shutdown::Write)?;
    let (mut io, body) = live::accept_body(&second)?;
    assert!(
        body.contains("Request approval before writing files")
            && !body.contains("ControlledApproval.")
            && !body.contains("Only host-authorized writes and commands are permitted")
    );
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"done"}))?;
    live::done(&mut io)?;
    drop(io);
    let events = p.turn("policy", 1)?;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}

#[test]
fn receipt_only_turn_keeps_its_goal_and_prior_outcome_without_a_blank_reply() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    allow_proposals(&mut c)?;
    let id = compacted_session(&d, &server)?.summary.session_id;
    let mut p = d.client()?;
    p.sub("receipt", timeline(&id), None)?;
    let seq = p.turn("receipt", 1)?.len() as u64 + 1;
    c.chat(&id, &"retain this task. ".repeat(80))?;
    let (mut io, _) = local_body(&server)?;
    approval_only(&mut io)?;
    drop(io);
    let events = p.turn("receipt", seq)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let cards = c.load(&id)?.entries;
    assert!(matches!(&cards.last().ok_or("card")?.kind,
        TimelineEntryKind::AssistantMessage { text, tool_receipts, .. }
        if text.is_empty() && tool_receipts.len() == 1));
    let cmd = C::CompactSessionContext {
        session_id: id.clone(),
        focus_hint: None,
    };
    let (_, body) = utility(&d, &server, cmd, json!({"goal":"omit","outcome":""}))?;
    let request: Value = serde_json::from_str(&body)?;
    let goal = request["messages"]
        .as_array()
        .and_then(|arr| arr.last())
        .and_then(|msg| msg["content"].as_str())
        .ok_or("goal")?;
    let input: Value = serde_json::from_str(goal)?;
    assert_eq!(
        input["messages"],
        json!([["user", "retain this task. ".repeat(80)]])
    );
    assert_eq!(c.load(&id)?.entries, cards);
    c.chat(&id, "continue")?;
    let (mut io, body) = local_body(&server)?;
    assert!(body.contains("confirmed by reviewer") && body.contains("retain this task"));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"done"}))?;
    live::done(&mut io)?;
    drop(io);
    p.turn("receipt", seq + events.len() as u64)?;
    d.stop()
}

pub(super) fn set_budget(c: &mut Peer, id: &SessionId, budget: u32) -> Test {
    c.cmd(C::SetContextPolicy {
        session_id: id.clone(),
        auto_compact_threshold_pct: Some(90),
        working_budget_tokens: Some(SafeU64::from_u32(budget)),
    })?;
    Ok(())
}

pub(super) fn answer(server: &TcpListener, content: &str) -> Test<String> {
    let (mut io, body) = live::accept_body(server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":content}))?;
    live::done(&mut io)?;
    Ok(body)
}

#[test]
fn plain_text_budget_covers_policy_and_rendered_prompt_once() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let bot = c.bots()?.remove(0);
    let custom_soul = "Provide concise, verified plain-text answers without guessing.";
    c.cmd(C::UpdateBotSoul {
        bot_id: bot.bot_id,
        expected_soul_rev: bot.soul.soul_rev,
        markdown: custom_soul.into(),
    })?;
    set_budget(&mut c, &id, 2060)?;
    d.stop()?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let baseline = third::measured(&mut c, &d, &server)?;
    let exact = third::chat_limit(&baseline)?;
    for budget in [2060, 2100, 2130, exact - 1] {
        if budget != 2060 {
            set_budget(&mut c, &id, budget)?;
        }
        let usage = c.load(&id)?.context_usage.ok_or("usage")?;
        assert_eq!(usage.working_budget_tokens, Some(SafeU64::from_u32(budget)));
        let b = usage.breakdown.ok_or("parts")?;
        assert_eq!((b.memory.get(), b.mcp_schemas.get()), (0, 0));
        assert_eq!(b.output_reserve.get(), 2048);
        assert_eq!(
            c.call(send_text(&id, "hi"))?,
            Err(ErrorCode::ContextOverflow)
        );
        assert!(b.system_rules.get() > 12);
        assert!(c.load(&id)?.entries.is_empty());
        assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }

    set_budget(&mut c, &id, exact)?;
    let mut stream = d.client()?;
    stream.sub("small", timeline(&id), None)?;
    c.chat(&id, "hi")?;
    let body: Value = serde_json::from_str(&answer(&server, "ok")?)?;
    let prompt = body["messages"][0]["content"].as_str().ok_or("prompt")?;
    assert!(
        prompt.contains(custom_soul)
            && !prompt.contains("ControlledApproval.")
            && prompt.len().div_ceil(4) <= 82
    );
    assert_eq!(third::chat_limit(&body)?, exact);
    assert!(matches!(
        stream.turn("small", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}

#[test]
fn relay_rechecks_forced_skill_after_restart_and_keeps_parent_on_drift() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, std::slice::from_ref(&route))?;
    let (id, bots) = group(&mut c)?;
    let target = bots[1].clone();
    let dir = h.path().join(".hexagon/v2/skills/demo");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    let manifest = "---\nname: demo\ndescription: Offline\n---\nReview steps";
    std::fs::write(&path, manifest)?;
    let R::SkillCatalog { manifests, .. } = c.query(Q::ListSkills {
        workspace_scope_id: None,
        bot_id: Some(target.clone()),
    })?
    else {
        return Err("catalog".into());
    };
    c.cmd(C::BindBotSkill {
        bot_id: target.clone(),
        workspace_scope_id: None,
        skill_name: "demo".into(),
        content_digest: manifests.first().ok_or("manifest")?.content_digest.clone(),
        credential_ref: None,
    })?;
    let chain = c.chains()?.remove(0).chain_id;
    c.cmd(C::UpsertBot {
        bot_id: Some(target.clone()),
        display_name: "Blue".into(),
        color_token: "accent".into(),
        soul_markdown: "Read carefully".into(),
        fallback_chain_id: chain,
        tool_permissions: ToolPermissionProfile::ReadOnly,
        default_workspace_id: None,
        capability_overrides: Some(vec![CapabilityOverride {
            target: CapabilityOverrideTarget::Skill {
                skill_name: "demo".into(),
            },
            mode: CapabilityOverrideMode::ForceEnable,
        }]),
        look_around: None,
    })?;
    d.stop()?;

    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let mut stream = d.client()?;
    stream.sub("forced", timeline(&id), None)?;
    let mut seq = 1;
    for changed in [false, true] {
        let bot_id = bots[0].clone();
        c.cmd(targeted(&id, ReplyTarget::SingleBot { bot_id }))?;
        let (mut io, _) = live::accept_body(&server)?;
        if changed {
            std::fs::write(&path, format!("{manifest} edited"))?;
        }
        let reply = format!("@{target} review {changed}");
        live::headers(&mut io)?;
        live::delta(&mut io, json!({"content":reply}))?;
        live::done(&mut io)?;
        drop(io);
        let parent = stream.turn("forced", seq)?;
        assert!(matches!(
            parent.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        seq += parent.len() as u64;
        if !changed {
            let body = answer(&server, "reviewed")?;
            assert!(body.contains(&reply) && !body.contains("review this"));
            let child = stream.turn("forced", seq)?;
            assert!(
                matches!(&child[0], StreamDeltaEvent::TurnStarted { bot_id, .. } if *bot_id == target)
            );
            assert!(matches!(
                child.last(),
                Some(StreamDeltaEvent::TurnCompleted { .. })
            ));
            seq += child.len() as u64;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut snap = c.load(&id)?;
        while snap.summary.is_running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            snap = c.load(&id)?;
        }
        assert!(!snap.summary.is_running);
        assert!(snap.entries.iter().any(|e| matches!(&e.kind,
            TimelineEntryKind::AssistantMessage { bot_id, text, .. }
            if bot_id == &bots[0] && text == &reply)));
        assert_eq!(
            snap.entries
                .iter()
                .filter(|e| matches!(&e.kind,
            TimelineEntryKind::AssistantMessage { bot_id, .. } if *bot_id == target))
                .count(),
            1
        );
        assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }
    d.stop()
}

#[test]
fn switched_slot_rechecks_the_rendered_text_against_the_working_limit() -> Test {
    let h = home()?;
    let first = TcpListener::bind("127.0.0.1:0")?;
    let second = TcpListener::bind("127.0.0.1:0")?;
    second.set_nonblocking(true)?;
    let routes = [live::direct(&first)?, live::direct(&second)?];
    let d = live::boot(h.path(), json!(routes))?;
    let mut c = d.client()?;
    let baseline = live::configure(&mut c, &routes)?;
    let bot = c.bots()?.remove(0);
    c.cmd(C::UpdateBotSoul {
        bot_id: bot.bot_id,
        expected_soul_rev: bot.soul.soul_rev,
        markdown: "Verify switchover budget cleanly.".into(),
    })?;
    let mut p = d.client()?;
    p.sub("baseline", timeline(&baseline), None)?;
    c.chat(&baseline, "hi")?;
    let body: Value = serde_json::from_str(&answer(&first, "ok")?)?;
    let exact = third::chat_limit(&body)?;
    p.turn("baseline", 1)?;

    // The original request fits exactly. Importing a transfer adds the watermark text.
    let id = c.direct()?;
    set_budget(&mut c, &id, exact)?;
    let mut p = d.client()?;
    p.sub("switch", timeline(&id), None)?;
    c.chat(&id, "hi")?;
    let (mut io, _) = live::accept_body(&first)?;
    io.write_all(b"HTTP/1.1 429 Error\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"insufficient_quota\"}}")?;
    io.shutdown(std::net::Shutdown::Write)?;
    let events = p.turn("switch", 1)?;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    assert!(matches!(events.last(),
        Some(StreamDeltaEvent::TurnFailed { error, .. }) if error.code == ErrorCode::ContextOverflow));
    assert!(matches!(second.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[test]
fn group_compaction_keeps_each_members_private_prefix_separate() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    let (id, bots) = group(&mut c)?;
    let mut p = d.client()?;
    p.sub("prefix", timeline(&id), None)?;
    let mut seq = 1;
    let labels = ["private-alpha", "private-beta", "continue"];
    for (i, label) in labels.iter().enumerate() {
        if i == 2 {
            let entries = c.load(&id)?.entries;
            c.cmd(C::CompactSessionContext {
                session_id: id.clone(),
                focus_hint: None,
            })?;
            assert_eq!(entries, c.load(&id)?.entries);
        }
        let mut cmd = send_text(&id, &format!("{label}. {}", "details ".repeat(70)));
        if let C::SendMessage { reply_target, .. } = &mut cmd {
            let bot_id = bots[i.min(1)].clone();
            *reply_target = Some(ReplyTarget::SingleBot { bot_id });
        }
        c.cmd(cmd)?;
        let body = answer(&server, "noted")?;
        if i == 2 {
            assert!(body.contains("private-beta") && !body.contains("private-alpha"));
        }
        seq += p.turn("prefix", seq)?.len() as u64;
    }
    d.stop()
}
