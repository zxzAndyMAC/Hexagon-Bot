use super::crud::{pending, request_tool, reviewer, session_approval};
use super::*;
use serde_json::json;
use std::net::TcpListener;

fn members(p: &mut Peer, group_id: Option<GroupId>, member_bot_ids: Vec<BotId>) -> Test<GroupId> {
    let A::GroupSaved { group } = p.cmd(C::UpsertGroup {
        group_id,
        display_name: "Review".into(),
        color_token: "accent".into(),
        member_bot_ids,
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
            max_bot_hops: 1,
        },
    })?
    else {
        return Err("group".into());
    };
    Ok(group.group_id)
}

fn propose(d: &Daemon, listener: &TcpListener, id: &SessionId, bot: &BotId) -> Test {
    request_tool(
        d,
        listener,
        id,
        Some(bot),
        "request_approval",
        json!({"operation":"propose_plan","target":"Review\nCheck formatting"}),
    )
}

#[test]
fn leaving_a_group_retires_only_that_members_pending_and_reusable_grants() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let a = reviewer(&mut p, None)?.bot_id;
    let b = reviewer(&mut p, None)?.bot_id;
    let group_id = members(&mut p, None, vec![a.clone(), b.clone()])?;
    let target = SessionTarget::GroupChat {
        group_id: group_id.clone(),
    };
    let approved = p.create(target.clone())?;
    let waiting = p.create(target)?;
    let other = p.create(SessionTarget::DirectBot { bot_id: a.clone() })?;
    for (id, bot) in [(&approved, &a), (&approved, &b), (&other, &a)] {
        propose(&d, &listener, id, bot)?;
        let ticket = pending(&mut p)?.remove(0);
        let cmd = session_approval(&mut p, &ticket)?;
        p.cmd(cmd)?;
    }
    propose(&d, &listener, &waiting, &a)?;
    let old = pending(&mut p)?.remove(0);
    let signed = session_approval(&mut p, &old)?;
    propose(&d, &listener, &waiting, &b)?;
    let mut kept = pending(&mut p)?;
    assert_eq!(kept.len(), 2);
    kept.retain(|entry| entry.bot_id.as_ref() == Some(&b));
    assert_eq!(kept.len(), 1);
    let history = p.load(&waiting)?.entries;
    members(&mut p, Some(group_id.clone()), vec![b.clone()])?;
    assert_eq!(pending(&mut p)?, kept);
    assert!(p.load(&waiting)?.summary.has_needs_you);
    assert_eq!(p.load(&waiting)?.entries, history);
    members(&mut p, Some(group_id), vec![a.clone(), b.clone()])?;
    assert_eq!(p.call(signed)?, Err(ErrorCode::Conflict));
    let cmd = session_approval(&mut p, &kept[0])?;
    p.cmd(cmd)?;
    assert!(!p.load(&waiting)?.summary.has_needs_you);
    propose(&d, &listener, &other, &a)?;
    propose(&d, &listener, &approved, &b)?;
    assert!(pending(&mut p)?.is_empty());
    assert_eq!(p.load(&other)?.proposed_plans.len(), 2);
    assert_eq!(p.load(&approved)?.proposed_plans.len(), 3);
    propose(&d, &listener, &approved, &a)?;
    assert_eq!(pending(&mut p)?.len(), 1);
    assert_eq!(p.load(&approved)?.proposed_plans.len(), 3);
    d.stop()
}

#[test]
fn removed_questions_stay_retired_after_rejoin_and_restart_and_allow_handoff() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let a = reviewer(&mut p, None)?.bot_id;
    let b = reviewer(&mut p, None)?.bot_id;
    let group_id = members(&mut p, None, vec![a.clone(), b.clone()])?;
    let chat = SessionTarget::GroupChat {
        group_id: group_id.clone(),
    };
    let id = p.create(chat.clone())?;
    let both = p.create(chat)?;
    let other = p.create(SessionTarget::DirectBot { bot_id: a.clone() })?;
    // The remaining member has a real handoff source before the question arrives.
    propose(&d, &listener, &id, &b)?;
    let ticket = pending(&mut p)?.remove(0);
    let approve = session_approval(&mut p, &ticket)?;
    p.cmd(approve)?;
    assert_eq!(p.load(&id)?.proposed_plans.len(), 1);
    let ask = |id: &SessionId, bot: &BotId| {
        request_tool(
            &d,
            &listener,
            id,
            Some(bot),
            "ask_user",
            json!({
                "question":"Which report?", "allow_multiple":false,
                "options":[{"option_id":"a","label":"First","description":"","recommended":false},
                           {"option_id":"b","label":"Second","description":"","recommended":true}]
            }),
        )
    };
    ask(&id, &a)?;
    let old = pending(&mut p)?.remove(0);
    ask(&both, &a)?;
    ask(&both, &b)?;
    ask(&other, &a)?;
    assert_eq!(pending(&mut p)?.len(), 4);
    let handoff = C::HandoffSession {
        command_id: next_id().into(),
        session_id: id.clone(),
        focus_hint: None,
    };
    assert_eq!(p.call(handoff.clone())?, Err(ErrorCode::Conflict));
    members(&mut p, Some(group_id.clone()), vec![b.clone()])?;
    assert!(!p.load(&id)?.summary.has_needs_you);
    assert!(p.load(&both)?.summary.has_needs_you);
    assert!(p.load(&other)?.summary.has_needs_you);
    let kept = pending(&mut p)?;
    assert_eq!(kept.len(), 2);
    assert!(
        matches!(p.cmd(handoff)?, A::SessionHandedOff { summary, .. }
        if summary.parent_session_id.as_ref() == Some(&id))
    );
    members(&mut p, Some(group_id), vec![a.clone(), b.clone()])?;
    assert_eq!(pending(&mut p)?, kept);
    d.stop()?;
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    assert_eq!(pending(&mut p)?, kept);
    let answer = |item_id| C::ResolveNeedsYou {
        item_id,
        decision: NeedsYouDecision::SelectOptions {
            option_ids: vec!["a".into()],
        },
        note: None,
        host_approval_receipt_id: None,
    };
    assert_eq!(p.call(answer(old.item_id))?, Err(ErrorCode::Unauthorized));
    for entry in kept {
        p.cmd(answer(entry.item_id))?;
    }
    assert!(!p.load(&both)?.summary.has_needs_you);
    assert!(!p.load(&other)?.summary.has_needs_you);
    d.stop()
}

fn signed_skill(p: &mut Peer, scope: SkillScope, body: &str) -> Test<C> {
    let kind = "CreateSkill";
    let name = "demo";
    let trigger = "Review";
    let target = match &scope {
        SkillScope::Global => format!("global:{name}"),
        SkillScope::Workspace { workspace_scope_id } => {
            format!("workspace:{workspace_scope_id}:{name}")
        }
        SkillScope::Bot { bot_id } => format!("bot:{bot_id}:{name}"),
    };
    let slash = None::<SlashCommandSummary>;
    let hook = None::<LifecycleHookSpecSummary>;
    let proof = attest(
        p,
        kind,
        &target,
        hex_core::sha256(body.as_bytes()).to_hex(),
        digest(&(name, trigger, &scope, body, &slash, &hook))?,
        digest(&(kind, name, trigger, &scope, body, &slash, &hook))?,
    )?;
    Ok(C::CreateSkill {
        name: name.into(),
        trigger_description: trigger.into(),
        scope,
        body_markdown: body.into(),
        slash_command: slash,
        lifecycle_hook: hook,
        host_approval_receipt_id: Some(proof),
    })
}

fn install_demo(root: &Path) -> Test {
    let dir = root.join("skills/demo");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: demo\ndescription: Offline\n---\nOriginal text",
    )?;
    Ok(())
}

#[test]
fn disk_skill_conflict_consumes_grant_and_preserves_binding_across_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let list = Q::ListSkills {
        workspace_scope_id: None,
        bot_id: Some(bot_id.clone()),
    };
    let cmd = signed_skill(&mut p, SkillScope::Global, "New body")?;
    // The directory appeared after attestation, before the command.
    install_demo(&h.path().join(".hexagon/v2"))?;
    let R::SkillCatalog { manifests, .. } = p.query(list.clone())? else {
        return Err("list".into());
    };
    assert_eq!(manifests.len(), 1);
    let bind = C::BindBotSkill {
        bot_id: bot_id.clone(),
        workspace_scope_id: None,
        skill_name: "demo".into(),
        content_digest: manifests[0].content_digest.clone(),
        credential_ref: None,
    };
    p.cmd(bind.clone())?;
    let original = p.query(list.clone())?;
    assert!(matches!(&original, R::SkillCatalog { bindings, .. }
        if bindings.len() == 1 && bindings[0].enabled));
    let mut tampered = signed_skill(&mut p, SkillScope::Global, "Signed text")?;
    if let C::CreateSkill { body_markdown, .. } = &mut tampered {
        *body_markdown = "Different text".into();
    }
    assert_eq!(p.call(tampered)?, Err(ErrorCode::Unauthorized));
    assert_eq!(p.call(cmd.clone())?, Err(ErrorCode::Conflict));
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    assert_eq!(p.query(list.clone())?, original);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(p.query(list.clone())?, original);
    p.cmd(bind)?;
    let cmd = signed_skill(&mut p, SkillScope::Bot { bot_id }, "Bot body")?;
    assert!(matches!(p.cmd(cmd)?, A::SkillCreated { .. }));
    assert!(matches!(p.query(list)?, R::SkillCatalog { manifests, .. }
        if manifests.len() == 2));
    d.stop()
}

#[test]
fn workspace_and_bot_disk_skills_conflict_only_in_their_own_layers() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let path = project(&h)?;
    let scope = p.bind(&path)?.scope_id().ok_or("workspace")?.clone();
    install_demo(&path.join(".hexagon"))?;
    install_demo(&h.path().join(".hexagon/v2/bots").join(bot_id.as_str()))?;
    let query = Q::ListSkills {
        workspace_scope_id: Some(scope.clone()),
        bot_id: Some(bot_id.clone()),
    };
    let original = p.query(query.clone())?;
    assert!(matches!(&original, R::SkillCatalog { manifests, .. } if manifests.len() == 2));
    for layer in [
        SkillScope::Bot { bot_id },
        SkillScope::Workspace {
            workspace_scope_id: scope,
        },
    ] {
        let cmd = signed_skill(&mut p, layer, "Other body")?;
        assert_eq!(p.call(cmd)?, Err(ErrorCode::Conflict));
        assert_eq!(p.query(query.clone())?, original);
    }
    let global = signed_skill(&mut p, SkillScope::Global, "Global body")?;
    assert!(matches!(p.cmd(global)?, A::SkillCreated { .. }));
    assert!(matches!(p.query(query)?, R::SkillCatalog { manifests, .. }
        if manifests.len() == 3));
    d.stop()
}

#[test]
fn simultaneous_skill_creates_have_one_durable_winner() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let mut q = d.client()?;
    let first = signed_skill(&mut p, SkillScope::Global, "First body")?;
    let second = signed_skill(&mut q, SkillScope::Global, "Second body")?;
    let start = std::sync::Barrier::new(2);
    let (left, right) = std::thread::scope(|scope| -> Test<_> {
        let child = scope.spawn(|| {
            start.wait();
            p.call(first).map_err(|e| e.to_string())
        });
        start.wait();
        let right = q.call(second)?;
        Ok((child.join().map_err(|_| "create")??, right))
    })?;
    let winner = match (left, right) {
        (Ok(A::SkillCreated { skill }), Err(ErrorCode::Conflict))
        | (Err(ErrorCode::Conflict), Ok(A::SkillCreated { skill })) => skill,
        _ => return Err("expected exactly one winner".into()),
    };
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let list = Q::ListSkills {
        workspace_scope_id: None,
        bot_id: None,
    };
    assert!(
        matches!(d.client()?.query(list)?, R::SkillCatalog { manifests, .. }
        if manifests == vec![winner])
    );
    d.stop()
}
