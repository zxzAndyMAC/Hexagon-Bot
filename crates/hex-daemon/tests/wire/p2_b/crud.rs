use super::*;

#[test]
fn mcp_registration_and_skill_are_approved_once_and_durable() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let transport = McpServerTransportSpec::StreamableHttp {
        endpoint_url: "https://mcp.example.invalid/v1".into(),
    };
    let references = vec![SecretRefDescriptor {
        scheme: SecretRefScheme::Keychain,
        redacted_label: "keychain:github-main".into(),
        credential_handle_id: Some(next_id().into()),
    }];
    let add = |host_approval_receipt_id| C::AddMcpServer {
        name: "docs".into(),
        transport: transport.clone(),
        workspace_scope_id: None,
        shared_across_sessions: false,
        idle_timeout_ms: None,
        max_rss_bytes: None,
        secret_refs: references.clone(),
        host_approval_receipt_id,
    };
    assert_eq!(p.call(add(None))?, Err(ErrorCode::Unauthorized));
    let spec = (
        "docs",
        &transport,
        None::<WorkspaceScopeId>,
        false,
        None::<SafeU64>,
        None::<SafeU64>,
        &references,
    );
    let kind = "AddMcpServer";
    let proof = attest(
        &mut d.client()?,
        kind,
        &digest(&spec)?.to_hex(),
        "global".into(),
        digest(&spec)?,
        digest(&(kind, &spec))?,
    )?;
    let cmd = add(Some(proof));
    let A::McpServerAdded { server } = p.cmd(cmd.clone())? else {
        return Err("add".into());
    };
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    assert_eq!(server.state, McpServerState::Dormant);
    let body = "Summarize the document.";
    let slash = Some(SlashCommandSummary {
        command: "/summary".into(),
        description: "Summarize a file".into(),
        target: SlashCommandTarget::Skill {
            skill_name: "summary".into(),
        },
        min_autonomy: AutonomyTier::L1,
    });
    let create = |host_approval_receipt_id| C::CreateSkill {
        name: "summary".into(),
        trigger_description: "Summarize".into(),
        scope: SkillScope::Global,
        body_markdown: body.into(),
        slash_command: slash.clone(),
        lifecycle_hook: None,
        host_approval_receipt_id,
    };
    assert_eq!(p.call(create(None))?, Err(ErrorCode::Unauthorized));
    let kind = "CreateSkill";
    let hook = None::<LifecycleHookSpecSummary>;
    let resource = digest(&(
        "summary",
        "Summarize",
        SkillScope::Global,
        body,
        &slash,
        &hook,
    ))?;
    let decision = digest(&(
        kind,
        "summary",
        "Summarize",
        SkillScope::Global,
        body,
        &slash,
        &hook,
    ))?;
    let proof = attest(
        &mut p,
        kind,
        "global:summary",
        hex_core::sha256(body.as_bytes()).to_hex(),
        resource,
        decision,
    )?;
    let A::SkillCreated { skill } = p.cmd(create(Some(proof)))? else {
        return Err("create".into());
    };
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let list = Q::ListMcpServers {
        workspace_scope_id: None,
    };
    assert_eq!(
        p.query(list.clone())?,
        R::McpServerList {
            servers: vec![server.clone()]
        }
    );
    p.cmd(C::RemoveMcpServer {
        server_id: server.server_id,
    })?;
    assert_eq!(p.query(list)?, R::McpServerList { servers: vec![] });
    let bot_id = p.bots()?.remove(0).bot_id;
    assert!(
        matches!(p.query(Q::ListSkills{workspace_scope_id:None,bot_id:Some(bot_id.clone())})?,R::SkillCatalog{manifests,..} if manifests.contains(&skill))
    );
    p.cmd(C::BindBotSkill {
        bot_id: bot_id.clone(),
        skill_name: skill.name.clone(),
        content_digest: skill.content_digest,
        workspace_scope_id: None,
        credential_ref: None,
    })?;
    let delete = C::DeleteSkill {
        name: skill.name.clone(),
        scope: SkillScope::Global,
    };
    assert_eq!(p.call(delete.clone())?, Err(ErrorCode::Conflict));
    assert_eq!(
        p.call(C::DeleteSkill {
            name: skill.name.clone(),
            scope: SkillScope::Bot {
                bot_id: bot_id.clone()
            },
        })?,
        Err(ErrorCode::NotFound)
    );
    p.cmd(C::UnbindBotSkill {
        bot_id,
        skill_name: skill.name.clone(),
        workspace_scope_id: None,
    })?;
    assert_eq!(
        p.cmd(delete.clone())?,
        A::SkillDeleted {
            name: skill.name,
            scope: SkillScope::Global,
        }
    );
    assert_eq!(p.call(delete)?, Err(ErrorCode::NotFound));
    let dir = h.path().join(".hexagon/v2/skills/demo");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("SKILL.md");
    let disk = "---\nname: demo\ndescription: Offline\n---\nOriginal text";
    std::fs::write(&file, disk)?;
    assert!(
        matches!(p.query(Q::ListSkills { workspace_scope_id: None, bot_id: None })?,
        R::SkillCatalog { manifests, .. } if manifests.len() == 1 && manifests[0].name == "demo")
    );
    assert_eq!(
        p.call(C::DeleteSkill {
            name: "demo".into(),
            scope: SkillScope::Global,
        })?,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(std::fs::read_to_string(file)?, disk);
    d.stop()
}

#[test]
fn dedupe_is_scoped_dry_and_undoable() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let scope = MemoryScope::BotExperience {
        bot_id: bot_id.clone(),
    };
    let mut ids = vec![];
    for (scope, pinned) in [
        (scope.clone(), false),
        (scope, true),
        (MemoryScope::UserPreference, false),
    ] {
        let A::MemorySaved { entry } = p.cmd(C::UpsertMemory {
            memory_id: None,
            scope,
            kind: MemoryKind::Preference,
            content: "Use concise summaries".into(),
            pinned,
        })?
        else {
            return Err("save".into());
        };
        ids.push(entry.memory_id);
    }
    let all = Q::QueryMemories {
        scope: None,
        search: None,
        include_tombstoned: false,
    };
    for dry_run in [true, false] {
        let cmd = C::DedupeMemories {
            workspace_scope_id: None,
            bot_id: Some(bot_id.clone()),
            dry_run,
        };
        assert!(
            matches!(p.cmd(cmd)?,A::MemoriesDeduped{removed_count:1,dry_run:d,..} if d==dry_run)
        );
        let R::MemoryList { entries } = p.query(all.clone())? else {
            return Err("query".into());
        };
        assert_eq!(entries.len(), if dry_run { 3 } else { 2 });
        assert!(entries.iter().any(|m| m.pinned && m.memory_id == ids[1]));
    }
    p.cmd(C::UndoDeleteMemory {
        memory_id: ids.remove(0),
    })?;
    d.stop()
}

use serde_json::json;
use std::net::TcpListener;

pub(super) fn pending(p: &mut Peer) -> Test<Vec<NeedsYouEntry>> {
    let R::NeedsYouList { entries } = p.query(Q::ListNeedsYou {
        workspace_scope_id: None,
        include_resolved: false,
    })?
    else {
        return Err("inbox".into());
    };
    Ok(entries)
}

pub(super) fn request_tool(
    d: &Daemon,
    listener: &TcpListener,
    id: &SessionId,
    recipient: Option<&BotId>,
    tool: &str,
    args: serde_json::Value,
) -> Test {
    let mut stream = d.client()?;
    stream.sub("changes", timeline(id), None)?;
    let mut command = send_text(id, "Review this project");
    if let (Some(bot_id), C::SendMessage { reply_target, .. }) = (recipient, &mut command) {
        *reply_target = Some(ReplyTarget::SingleBot {
            bot_id: bot_id.clone(),
        });
    }
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = d.client()?.cmd(command)?
    else {
        return Err("send".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 1);
    let turn = dispatched_turn_ids[0].clone();
    let (mut io, body) = live::accept_body(listener)?;
    assert!(body.contains(tool));
    live::headers(&mut io)?;
    // Targeted group replies exercise the tool-only path.
    if recipient.is_none() {
        live::delta(&mut io, json!({"content":"Review ready"}))?;
    }
    live::delta(
        &mut io,
        json!({"tool_calls":[{
            "index":0,"id":"review","type":"function",
            "function":{"name":tool,"arguments":args.to_string()}
        }]}),
    )?;
    io.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n")?;
    for n in 1..=100 {
        let StreamPayload::SessionDelta { delta } = stream.event("changes", n)? else {
            return Err("timeline".into());
        };
        match delta {
            StreamDeltaEvent::TurnCompleted { turn_id, .. } if turn_id == turn => return Ok(()),
            StreamDeltaEvent::TurnFailed { turn_id, .. } if turn_id == turn => {
                return Err("request failed".into());
            }
            _ => {}
        }
    }
    Err("no terminal".into())
}

fn ask_question(d: &Daemon, listener: &TcpListener, id: &SessionId) -> Test {
    request_tool(
        d,
        listener,
        id,
        None,
        "ask_user",
        json!({
            "question":"Which report?", "allow_multiple":false,
            "options":[{"option_id":"a","label":"First","description":"","recommended":false},
                       {"option_id":"b","label":"Second","description":"","recommended":true}]
        }),
    )
}

fn propose(d: &Daemon, listener: &TcpListener, id: &SessionId, target: &str) -> Test {
    request_tool(
        d,
        listener,
        id,
        None,
        "request_approval",
        json!({"operation":"propose_plan","target":target}),
    )
}

#[test]
fn workspace_switch_hides_only_old_questions_and_allows_current_handoff() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    let id = live::configure(&mut p, &list)?;
    let first = p.bind(&project(&h)?)?;
    let other = h.path().join("second");
    std::fs::create_dir(&other)?;
    let second = p.bind(&other)?;
    p.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: first.clone(),
    })?;
    let switch = |workspace| C::SwitchWorkspace {
        session_id: id.clone(),
        workspace,
    };
    let dismiss = |item_id| C::ResolveNeedsYou {
        item_id,
        decision: NeedsYouDecision::Dismiss,
        note: None,
        host_approval_receipt_id: None,
    };
    ask_question(&d, &listener, &id)?;
    let old = pending(&mut p)?.remove(0);
    assert!(p.load(&id)?.summary.has_needs_you);
    p.cmd(switch(second.clone()))?;
    assert!(pending(&mut p)?.is_empty());
    assert!(!p.load(&id)?.summary.has_needs_you);
    assert_eq!(
        p.call(dismiss(old.item_id.clone()))?,
        Err(ErrorCode::Unauthorized)
    );
    p.cmd(switch(first))?;
    assert!(p.load(&id)?.summary.has_needs_you);
    assert_eq!(pending(&mut p)?, vec![old]);
    p.cmd(switch(second))?;
    d.stop()?;
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    assert!(!p.load(&id)?.summary.has_needs_you);
    ask_question(&d, &listener, &id)?;
    let current = pending(&mut p)?;
    assert_eq!(current.len(), 1);
    assert!(p.load(&id)?.summary.has_needs_you);
    let handoff = C::HandoffSession {
        command_id: next_id().into(),
        session_id: id.clone(),
        focus_hint: None,
    };
    assert_eq!(p.call(handoff.clone())?, Err(ErrorCode::Conflict));
    p.cmd(dismiss(current[0].item_id.clone()))?;
    assert!(!p.load(&id)?.summary.has_needs_you);
    assert!(
        matches!(p.cmd(handoff)?, A::SessionHandedOff { summary, .. }
        if summary.parent_session_id == Some(id))
    );
    d.stop()
}

pub(super) fn session_approval(p: &mut Peer, entry: &NeedsYouEntry) -> Test<C> {
    let NeedsYouDetail::ToolApproval {
        approval_id,
        session_id,
        ..
    } = &entry.detail
    else {
        return Err("expected approval".into());
    };
    let kind = "ResolveToolApproval";
    let resolution = ToolApprovalResolution::ApprovedSession;
    let grant = attest(
        p,
        kind,
        approval_id.as_str(),
        entry.rev.get().to_string(),
        digest(entry)?,
        digest(&(
            kind,
            session_id,
            approval_id,
            resolution,
            Option::<String>::None,
        ))?,
    )?;
    Ok(C::ResolveToolApproval {
        session_id: session_id.clone(),
        approval_id: approval_id.clone(),
        resolution,
        note: None,
        host_approval_receipt_id: Some(grant),
    })
}

#[test]
fn soul_change_revokes_bot_tickets_and_session_permissions_across_chats() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let bot = reviewer(&mut p, None)?;
    let target = SessionTarget::DirectBot {
        bot_id: bot.bot_id.clone(),
    };
    let one = p.create(target.clone())?;
    let two = p.create(target)?;
    let plan = "Review\nCheck formatting";
    propose(&d, &listener, &one, plan)?;
    let ticket = pending(&mut p)?.remove(0);
    let allow = session_approval(&mut p, &ticket)?;
    p.cmd(allow)?;
    propose(&d, &listener, &one, plan)?;
    assert!(pending(&mut p)?.is_empty());
    assert_eq!(p.load(&one)?.proposed_plans.len(), 2);
    propose(&d, &listener, &one, "Other\nCheck rules")?;
    let entry = pending(&mut p)?.remove(0);
    let old = session_approval(&mut p, &entry)?;
    propose(&d, &listener, &two, plan)?;
    assert_eq!(pending(&mut p)?.len(), 2);
    assert!(p.load(&one)?.summary.has_needs_you && p.load(&two)?.summary.has_needs_you);
    let update = |expected_soul_rev| C::UpdateBotSoul {
        bot_id: bot.bot_id.clone(),
        expected_soul_rev,
        markdown: "Review release notes".into(),
    };
    assert_eq!(p.call(update(SafeU64::ZERO))?, Err(ErrorCode::Conflict));
    assert_eq!(pending(&mut p)?.len(), 2);
    p.cmd(update(bot.soul.soul_rev))?;
    assert!(pending(&mut p)?.is_empty());
    assert!(!p.load(&one)?.summary.has_needs_you && !p.load(&two)?.summary.has_needs_you);
    assert_eq!(p.call(old)?, Err(ErrorCode::Conflict));
    propose(&d, &listener, &one, plan)?;
    assert_eq!(pending(&mut p)?.len(), 1);
    assert_eq!(p.load(&one)?.proposed_plans.len(), 2);
    d.stop()?;
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    assert!(pending(&mut p)?.is_empty());
    assert!(!p.load(&one)?.summary.has_needs_you);
    d.stop()
}

pub(super) fn reviewer(p: &mut Peer, default_workspace_id: Option<WorkspaceScopeId>) -> Test<Bot> {
    let chain = p.chains()?.remove(0);
    let A::BotSaved { bot } = p.cmd(C::UpsertBot {
        bot_id: None,
        display_name: "Reviewer".into(),
        color_token: "accent".into(),
        soul_markdown: "Review changes".into(),
        fallback_chain_id: chain.chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id,
        capability_overrides: None,
        look_around: None,
    })?
    else {
        return Err("bot".into());
    };
    Ok(bot)
}

#[test]
fn removing_a_default_workspace_only_invalidates_its_own_bots() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let scope = p.bind(&project(&h)?)?.scope_id().ok_or("scope")?.clone();
    let affected = reviewer(&mut p, Some(scope.clone()))?;
    let other = reviewer(&mut p, None)?;
    let plan = "Check\nReport";
    let mut chats = Vec::new();
    for bot in [&affected, &other] {
        let target = SessionTarget::DirectBot {
            bot_id: bot.bot_id.clone(),
        };
        let approved = p.create(target.clone())?;
        let waiting = p.create(target)?;
        propose(&d, &listener, &approved, plan)?;
        let entry = pending(&mut p)?
            .into_iter()
            .find(|e| e.bot_id.as_ref() == Some(&bot.bot_id))
            .ok_or("new approval")?;
        let cmd = session_approval(&mut p, &entry)?;
        p.cmd(cmd)?;
        propose(&d, &listener, &waiting, plan)?;
        chats.push((approved, waiting));
    }
    let [(approved, waiting), (other_approved, other_waiting)] = chats.as_slice() else {
        return Err("sessions".into());
    };
    ask_question(&d, &listener, approved)?;
    let mut expected = pending(&mut p)?;
    assert_eq!(expected.len(), 3);
    expected.retain(|e| {
        !matches!(&e.detail, NeedsYouDetail::ToolApproval {session_id,..}
        if session_id == waiting)
    });
    assert_eq!(expected.len(), 2);
    let history = p.load(waiting)?.entries;
    p.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope,
    })?;
    assert_eq!(pending(&mut p)?, expected);
    assert_eq!(p.load(waiting)?.entries, history);
    assert!(!p.load(waiting)?.summary.has_needs_you);
    assert!(p.load(approved)?.summary.has_needs_you);
    assert!(p.load(other_waiting)?.summary.has_needs_you);
    propose(&d, &listener, other_approved, plan)?;
    assert_eq!(p.load(other_approved)?.proposed_plans.len(), 2);
    assert_eq!(pending(&mut p)?, expected);
    propose(&d, &listener, approved, plan)?;
    assert_eq!(p.load(approved)?.proposed_plans.len(), 1);
    assert_eq!(pending(&mut p)?.len(), 3);
    d.stop()
}
