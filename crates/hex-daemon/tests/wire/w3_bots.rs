use super::*;

#[test]
fn project_is_bound_versioned_and_revoked_with_its_scope() -> Test {
    let h = home()?;
    let path = project(&h)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut peer = d.client()?;
    let bot_id = peer.bots()?.remove(0).bot_id;
    let workspace = peer.bind(&path)?;
    let scope = workspace.scope_id().ok_or("scope")?.clone();
    let add = C::AddProject {
        workspace: workspace.clone(),
        display_name: Some("Review".into()),
        default_bot_id: Some(bot_id.clone()),
        rules_markdown: Some("Check changes".into()),
        pinned: true,
    };
    let A::ProjectAdded { project } = peer.cmd(add.clone())? else {
        return Err("project".into());
    };
    assert_eq!(project.workspace, workspace);
    assert_eq!(project.kind, ProjectKind::PlainFolder);
    assert_eq!(peer.bots()?.remove(0).default_workspace_id, None);
    assert_eq!(peer.call(add.clone())?, Err(ErrorCode::Conflict));
    let remove = C::RemoveProject {
        project_id: project.project_id.clone(),
        expected_rev: project.rev,
    };
    peer.cmd(C::UpdateProject {
        project_id: project.project_id,
        expected_rev: project.rev,
        display_name: None,
        default_bot_id: None,
        rules_markdown: None,
        pinned: None,
        archived: Some(true),
    })?;
    assert_eq!(peer.call(remove)?, Err(ErrorCode::Conflict));
    assert_eq!(
        peer.query(Q::ListProjects {
            include_archived: false
        })?,
        R::ProjectList { projects: vec![] }
    );
    peer.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope,
    })?;
    assert!(peer.call(add)?.is_err());
    peer.bind(&path)?;
    assert_eq!(
        peer.query(Q::ListProjects {
            include_archived: true
        })?,
        R::ProjectList { projects: vec![] }
    );
    assert_eq!(peer.bots()?.remove(0).default_workspace_id, None);
    d.stop()
}

fn connectors(peer: &mut Peer) -> Test<Vec<ConnectorView>> {
    let R::ConnectorList { connectors } = peer.query(Q::ListConnectors)? else {
        return Err("list".into());
    };
    Ok(connectors)
}

#[test]
fn connector_preparation_never_grants_scopes_or_records_account_material() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut peer = d.client()?;
    let prepare = |scope: &str| C::PrepareConnectorAuth {
        connector_id: None,
        kind: ConnectorKind::GitHub,
        requested_scopes: vec![scope.into()],
        workspace_hint: Some("team".into()),
    };
    assert!(peer.call(prepare("password"))?.is_err());
    assert!(connectors(&mut peer)?.is_empty());
    let A::ConnectorAuthPrepared { plan } = peer.cmd(prepare("repo:read"))? else {
        return Err("prepare".into());
    };
    assert!(plan.auth_url_hint.is_none());
    let view = connectors(&mut peer)?.remove(0);
    assert_eq!(view.id, plan.connector_id);
    assert_eq!(view.status, ConnectorStatus::PendingAuth);
    assert!(view.account_display.is_none() && view.scopes.is_empty());
    let disconnect = C::DisconnectConnector {
        connector_id: view.id,
        expected_rev: view.rev,
    };
    peer.cmd(disconnect.clone())?;
    assert_eq!(peer.call(disconnect)?, Err(ErrorCode::Conflict));
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(
        connectors(&mut d.client()?)?.remove(0).status,
        ConnectorStatus::Disconnected
    );
    d.stop()
}

fn inbox(peer: &mut Peer) -> Test<Vec<NeedsYouEntry>> {
    let R::NeedsYouList { entries } = peer.query(Q::ListNeedsYou {
        workspace_scope_id: None,
        include_resolved: false,
    })?
    else {
        return Err("inbox".into());
    };
    Ok(entries)
}

#[test]
fn patrol_observes_missing_project_rules_and_dispatch_only_posts_a_notice() -> Test {
    let h = home()?;
    let path = project(&h)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let bot_id = p.bots()?.remove(0).bot_id;
    let workspace = p.bind(&path)?;
    let A::ProjectAdded { project } = p.cmd(C::AddProject {
        workspace: workspace.clone(),
        display_name: None,
        default_bot_id: None,
        rules_markdown: None,
        pinned: false,
    })?
    else {
        return Err("project".into());
    };
    let trigger = C::TriggerLookAround {
        bot_id: bot_id.clone(),
        workspace_scope_id: workspace.scope_id().cloned(),
    };
    assert!(p.call(trigger.clone())?.is_err());
    let config = LookAroundConfig {
        enabled: true,
        max_suggestions_per_run: 1,
        focus_prompt: "Check project rules".into(),
        ..Default::default()
    };
    p.cmd(C::UpdateLookAroundConfig {
        bot_id: bot_id.clone(),
        config,
    })?;
    p.cmd(trigger.clone())?;
    assert!(p.bots()?.remove(0).look_around.last_run_at_ms.is_some());
    let entry = inbox(&mut p)?.remove(0);
    let NeedsYouDetail::LookAroundSuggestion { suggestion } = entry.detail else {
        return Err("suggestion".into());
    };
    assert_eq!(suggestion.evidence_summary, "所选项目尚未保存规则。");
    let dispatch = |target_session_id| C::DispatchLookAroundSuggestion {
        suggestion_id: suggestion.suggestion_id.clone(),
        target_session_id,
    };
    let other = p.direct()?;
    assert!(p.call(dispatch(Some(other.clone())))?.is_err());
    assert!(p.load(&other)?.entries.is_empty());
    let A::LookAroundSuggestionDispatched {
        session_id,
        turn_id,
        ..
    } = p.cmd(dispatch(None))?
    else {
        return Err("dispatch".into());
    };
    assert_eq!(turn_id, None);
    let snapshot = p.load(&session_id)?;
    assert_eq!(snapshot.summary.workspace, workspace);
    assert!(
        matches!(&snapshot.entries[..],[TimelineEntry{kind:TimelineEntryKind::SystemNotice{message,..},..}] if message == "检查项目规则 — 所选项目尚未保存规则。")
    );
    assert_eq!(p.call(dispatch(None))?, Err(ErrorCode::Conflict));
    assert!(inbox(&mut p)?.is_empty());
    p.cmd(trigger)?;
    let outdated = inbox(&mut p)?.remove(0);
    p.cmd(C::UpdateProject {
        project_id: project.project_id,
        expected_rev: project.rev,
        display_name: None,
        default_bot_id: None,
        rules_markdown: Some("Require review".into()),
        pinned: None,
        archived: None,
    })?;
    assert!(inbox(&mut p)?.is_empty());
    assert_eq!(
        p.call(C::ResolveNeedsYou {
            item_id: outdated.item_id,
            decision: NeedsYouDecision::Approve,
            note: None,
            host_approval_receipt_id: None
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(std::fs::read_dir(path)?.count(), 0);
    d.stop()
}

#[test]
fn mcp_budget_uses_only_digest_matched_registered_schema_and_never_wakes_server() -> Test {
    use hex_daemon::transport::HostServices;
    let h = home()?;
    let marker = h.path().join("spawn");
    let register = || {
        wave::registration(
            HostServices::default(),
            "local",
            None,
            &marker,
            134217728,
            None,
        )
    };
    assert!(
        register()?
            .with_mcp_schema("local", "run", "{\"type\":\"object\"}")
            .is_err()
    );
    for cached in [false, true] {
        let mut services = register()?;
        if cached {
            services = services.with_mcp_schema("local", "run", "{}")?;
        }
        let mut host = wave::Host::start(&h.path().join("runtime"), services)?;
        let mut peer = host.client()?;
        let id = wave::servers(&mut peer, None)?.remove(0).server_id;
        assert_eq!(peer.bots()?.remove(0).estimated_mcp_context_tokens, 0);
        wave::control(
            &mut peer,
            &id,
            McpServerControlAction::Enable { secret_ref: None },
        )?;
        let bot = peer.bots()?.remove(0);
        assert_eq!(
            bot.estimated_mcp_context_tokens,
            if cached { 31 } else { 0 }
        );
        assert_eq!(
            peer.query(Q::GetBot {
                bot_id: bot.bot_id.clone()
            })?,
            R::BotDetail { bot }
        );

        let overrides = vec![
            CapabilityOverride {
                target: CapabilityOverrideTarget::McpServer {
                    server_id: id.clone(),
                },
                mode: CapabilityOverrideMode::ForceDisable,
            },
            CapabilityOverride {
                target: CapabilityOverrideTarget::McpTool {
                    server_id: id.clone(),
                    tool_name: "run".into(),
                },
                mode: CapabilityOverrideMode::ForceEnable,
            },
        ];
        let bot = peer.bots()?.remove(0);
        let edit = |items| upsert(&bot, Some(bot.bot_id.clone()), None, Some(items), None);
        let A::BotSaved { bot: disabled } = peer.cmd(edit(overrides.clone()))? else {
            return Err("overrides".into());
        };
        assert_eq!(disabled.estimated_mcp_context_tokens, 0);
        let session = peer.direct()?;
        assert_eq!(
            peer.call(send_text(&session, "Check"))?,
            Err(ErrorCode::Unauthorized)
        );
        let A::BotSaved { bot: enabled } = peer.cmd(edit(overrides[1..].to_vec()))? else {
            return Err("tool".into());
        };
        assert_eq!(
            enabled.estimated_mcp_context_tokens,
            if cached { 31 } else { 0 }
        );
        if !cached {
            assert_eq!(
                peer.call(send_text(&session, "Check"))?,
                Err(ErrorCode::Unauthorized)
            );
        }
        peer.cmd(edit(vec![]))?;
        wave::control(&mut peer, &id, McpServerControlAction::Disable)?;
        assert_eq!(peer.bots()?.remove(0).estimated_mcp_context_tokens, 0);
        assert_eq!(
            wave::servers(&mut peer, None)?.remove(0).spawn_count,
            SafeU64::ZERO
        );
        assert!(!marker.exists());
        host.stop()?;
    }
    Ok(())
}

#[test]
fn recovery_actions_require_more_than_a_page_id() -> Test {
    let h = home()?;
    wave::checkpoint(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let before = inbox(&mut p)?;
    let R::RecoveryCheckpointList { queue } = p.query(Q::ListRecoveryCheckpoints {
        include_terminal: false,
    })?
    else {
        return Err("queue".into());
    };
    assert_eq!(before.len(), 3);
    assert_eq!(before.len(), queue.human_review_required_count as usize);
    for checkpoint in queue.entries {
        assert!(before.iter().any(
            |i| matches!(&i.detail,NeedsYouDetail::RecoveryCheckpoint{entry} if entry==&checkpoint)
        ));
    }
    for item in &before {
        assert!(item.requires_host_approval_receipt);
        assert!(matches!(
            item.detail,
            NeedsYouDetail::RecoveryCheckpoint { .. }
        ));
        for receipt in [None, Some(ApprovalReceiptId::new(item.item_id.as_str()))] {
            let resolve = C::ResolveNeedsYou {
                item_id: item.item_id.clone(),
                decision: NeedsYouDecision::ConfirmRecovery {
                    decision: RecoveryHumanDecision::ConfirmResume,
                    new_command_id: Some(uuid::Uuid::now_v7().to_string().into()),
                },
                note: None,
                host_approval_receipt_id: receipt,
            };
            assert_eq!(p.call(resolve)?, Err(ErrorCode::Unauthorized));
        }
    }
    assert_eq!(inbox(&mut p)?, before);
    d.stop()
}

#[test]
fn pending_hook_is_scoped_and_deny_retires_the_native_plan() -> Test {
    let h = home()?;
    repo(h.path())?;
    let path = h.path().join("repo");
    std::fs::write(path.join("setup"), "echo checked > marker\n")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let scope = p.bind(&path)?.scope_id().ok_or("scope")?.clone();
    let worktree = wave::trees(&mut p, &scope)?.remove(0).worktree_id;
    let execute = wave::hook(&mut p, &worktree)?;
    let entry = inbox(&mut p)?.remove(0);
    assert_eq!(entry.workspace_scope_id, Some(scope));
    assert!(entry.requires_host_approval_receipt);
    let resolve = |decision, host_approval_receipt_id| C::ResolveNeedsYou {
        item_id: entry.item_id.clone(),
        decision,
        note: None,
        host_approval_receipt_id,
    };
    assert_eq!(
        p.call(resolve(NeedsYouDecision::Approve, None))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        p.call(resolve(
            NeedsYouDecision::Approve,
            Some(entry.item_id.as_str().into())
        ))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        p.call(resolve(NeedsYouDecision::Deny, None))?,
        Err(ErrorCode::Unauthorized)
    );
    let hook = attest(&mut d.client()?, &entry, &NeedsYouDecision::Deny, None)?;
    let recovery = NeedsYouDecision::ConfirmRecovery {
        decision: RecoveryHumanDecision::ConfirmResume,
        new_command_id: Some(next_id().into()),
    };
    assert_eq!(
        p.call(resolve(recovery, Some(hook.clone())))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        p.call(resolve(NeedsYouDecision::Deny, Some(hook)))?,
        Err(ErrorCode::Unauthorized)
    );
    let receipt = attest(&mut d.client()?, &entry, &NeedsYouDecision::Deny, None)?;
    let deny = resolve(NeedsYouDecision::Deny, Some(receipt));
    p.cmd(deny.clone())?;
    assert_eq!(p.call(deny)?, Err(ErrorCode::Unauthorized));
    assert_eq!(p.call(execute)?, Err(ErrorCode::Unauthorized));
    assert!(inbox(&mut p)?.is_empty());
    assert!(!path.join("marker").exists());
    d.stop()
}

#[test]
fn active_turn_questions_only_accept_the_offered_options_once() -> Test {
    use serde_json::json;
    let h = home()?;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    let id = live::configure(&mut p, &list)?;
    let mut stream = d.client()?;
    stream.sub("questions", timeline(&id), None)?;
    let turn = p.chat(&id, "Ask for a color")?.remove(0);
    let (mut io, body) = live::accept_body(&server)?;
    assert!(body.contains("ask_user"));
    live::headers(&mut io)?;
    let args = json!({"question":"Which color?","allow_multiple":false,"options":[
        {"option_id":"a","label":"Amber","description":"","recommended":false},
        {"option_id":"b","label":"Blue","description":"","recommended":true}
    ]});
    live::delta(
        &mut io,
        json!({"tool_calls":[{"index":0,"id":"color","type":"function","function":{"name":"ask_user","arguments":args.to_string()}}]}),
    )?;
    io.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n")?;
    stream.turn("questions", 1)?;
    let entry = inbox(&mut p)?.remove(0);
    assert!(!entry.requires_host_approval_receipt);
    assert!(
        matches!(&entry.detail,NeedsYouDetail::BotQuestion{turn_id:Some(t),session_id,..} if t==&turn && session_id==&id)
    );
    let choose = |option_ids| C::ResolveNeedsYou {
        item_id: entry.item_id.clone(),
        decision: NeedsYouDecision::SelectOptions { option_ids },
        note: None,
        host_approval_receipt_id: None,
    };
    let mut seed = 0x6d2b79f5u32;
    for _ in 0..32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let ids = match seed % 4 {
            0 => vec![],
            1 => vec!["a".into(), "b".into()],
            2 => vec!["a".into(), "a".into()],
            _ => vec![seed.to_string()],
        };
        assert!(p.call(choose(ids))?.is_err());
    }
    p.cmd(choose(vec!["b".into()]))?;
    assert!(p.call(choose(vec!["a".into()]))?.is_err());
    assert!(inbox(&mut p)?.is_empty());
    assert!(
        matches!(p.load(&id)?.entries.last().map(|e|&e.kind),Some(TimelineEntryKind::SystemNotice{message,..}) if message.contains("Blue"))
    );
    d.stop()
}

#[test]
fn git_project_does_not_grant_or_remove_workspace_authority() -> Test {
    let h = home()?;
    let (untrusted, _) = repo(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let workspace = p.bind(&h.path().join("repo"))?;
    let bot = p.bots()?.remove(0);
    let add = |workspace| C::AddProject {
        workspace,
        display_name: None,
        default_bot_id: Some(bot.bot_id.clone()),
        rules_markdown: None,
        pinned: false,
    };
    assert_eq!(p.call(add(untrusted))?, Err(ErrorCode::Unauthorized));
    let A::ProjectAdded { project } = p.cmd(add(workspace.clone()))? else {
        return Err("git".into());
    };
    assert_eq!(project.kind, ProjectKind::GitRepo);
    assert_eq!(p.bots()?.remove(0).default_workspace_id, None);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(
        p.query(Q::ListProjects {
            include_archived: true
        })?,
        R::ProjectList {
            projects: vec![project.clone()]
        }
    );
    p.cmd(C::RemoveProject {
        project_id: project.project_id,
        expected_rev: project.rev,
    })?;
    assert_eq!(
        p.query(Q::ListBoundWorkspaces)?,
        R::BoundWorkspaces {
            workspaces: vec![workspace]
        }
    );
    assert!(h.path().join("repo/.git").is_dir());
    d.stop()
}

#[test]
fn patrol_configuration_survives_bot_edits_and_rejects_forged_last_run() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let b = p.bots()?.remove(0);
    let mut config = LookAroundConfig {
        enabled: true,
        focus_prompt: "Check status".into(),
        quiet_hours_utc: Some("25:00-01:00".into()),
        max_suggestions_per_run: 2,
        last_run_at_ms: Some(SafeU64::from_u32(9)),
        ..Default::default()
    };
    let update = |config| C::UpdateLookAroundConfig {
        bot_id: b.bot_id.clone(),
        config,
    };
    assert_eq!(
        p.call(update(config.clone()))?,
        Err(ErrorCode::ValidationFailed)
    );
    config.quiet_hours_utc = None;
    p.cmd(update(config.clone()))?;
    config.last_run_at_ms = None;
    let A::BotSaved { bot } = p.cmd(C::UpsertBot {
        bot_id: Some(b.bot_id),
        display_name: "Edited".into(),
        color_token: b.color_token,
        soul_markdown: b.soul.markdown,
        fallback_chain_id: b.fallback_chain_id,
        tool_permissions: b.tool_permissions,
        default_workspace_id: None,
        capability_overrides: None,
        look_around: None,
    })?
    else {
        return Err("save".into());
    };
    assert_eq!(bot.look_around, config);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(p.bots()?.remove(0).look_around, config);
    p.cmd(C::TriggerLookAround {
        bot_id: bot.bot_id.clone(),
        workspace_scope_id: None,
    })?;
    let entry = inbox(&mut p)?.remove(0);
    p.cmd(C::ResolveNeedsYou {
        item_id: entry.item_id,
        decision: NeedsYouDecision::Dismiss,
        note: None,
        host_approval_receipt_id: None,
    })?;
    let R::LookAroundSuggestionList { suggestions } = p.query(Q::ListLookAroundSuggestions {
        bot_id: Some(bot.bot_id),
        include_resolved: true,
    })?
    else {
        return Err("list".into());
    };
    assert_eq!(suggestions[0].status, LookAroundSuggestionStatus::Dismissed);
    d.stop()
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}
fn attest(
    peer: &mut Peer,
    item: &NeedsYouEntry,
    decision: &NeedsYouDecision,
    note: Option<&str>,
) -> Test<ApprovalReceiptId> {
    use hex_daemon::transport::{Reply, Request};
    peer.send(&Request::AttestHumanApproval {
        kind: match item.detail {
            NeedsYouDetail::HookApproval { .. } => "NeedsYouHookApproval",
            NeedsYouDetail::RecoveryCheckpoint { .. } => "NeedsYouRecoveryConfirm",
            _ => return Err("not sensitive".into()),
        }
        .into(),
        target_id: item.item_id.to_string(),
        resource_digest: digest(item)?,
        expected_rev_or_pin: item.rev.get().to_string(),
        decision_digest: digest(&(decision, note))?,
    })?;
    let Reply::ApprovalAttested(id) = peer.read()? else {
        return Err("attestation denied".into());
    };
    Ok(id.to_string().into())
}

#[test]
fn recovery_receipt_is_bound_to_one_fence_and_consumed_on_decision_mismatch() -> Test {
    let h = home()?;
    wave::checkpoint(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let entries = inbox(&mut p)?;
    let external=entries.iter().find(|e| {
        matches!(&e.detail,NeedsYouDetail::RecoveryCheckpoint{entry} if entry.has_unknown_external_write)
    }).ok_or("external")?;
    let action = RecoveryHumanDecision::Abandon;
    let resolve = |item: &NeedsYouEntry, receipt_id, decision| C::ResolveNeedsYou {
        item_id: item.item_id.clone(),
        decision,
        note: None,
        host_approval_receipt_id: Some(receipt_id),
    };
    let abandon = NeedsYouDecision::ConfirmRecovery {
        decision: action,
        new_command_id: None,
    };
    let other = entries
        .iter()
        .find(|e| e.item_id != external.item_id)
        .ok_or("other")?;
    let receipt = attest(&mut d.client()?, external, &abandon, None)?;
    assert_eq!(
        p.call(resolve(other, receipt.clone(), abandon.clone()))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        p.call(resolve(external, receipt, abandon.clone()))?,
        Err(ErrorCode::Unauthorized)
    );
    let receipt = attest(&mut d.client()?, external, &abandon, None)?;
    assert_eq!(
        p.call(resolve(
            external,
            receipt.clone(),
            NeedsYouDecision::Approve
        ))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        p.call(resolve(external, receipt, abandon.clone()))?,
        Err(ErrorCode::Unauthorized)
    );
    let receipt = attest(&mut d.client()?, external, &abandon, None)?;
    let cmd = resolve(external, receipt, abandon);
    assert!(matches!(p.cmd(cmd.clone())?, A::NeedsYouResolved { .. }));
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    let remaining = entries
        .iter()
        .filter(|item| item.item_id != external.item_id)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(inbox(&mut p)?, remaining);
    d.stop()
}

#[test]
fn confirm_resume_uses_host_id_and_reissues_separate_operation_review() -> Test {
    let h = home()?;
    wave::checkpoint(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let before = inbox(&mut p)?;
    let awaiting = |e: &&NeedsYouEntry| matches!(&e.detail,NeedsYouDetail::RecoveryCheckpoint{entry} if entry.has_pending_human_approval);
    let item = before.iter().find(awaiting).ok_or("approval")?;
    let confirm = |new_command_id| NeedsYouDecision::ConfirmRecovery {
        decision: RecoveryHumanDecision::ConfirmResume,
        new_command_id,
    };
    let submit = |decision, note: Option<&str>| -> Test<C> {
        let receipt = attest(&mut d.client()?, item, &decision, note)?;
        Ok(C::ResolveNeedsYou {
            item_id: item.item_id.clone(),
            decision,
            note: note.map(str::to_owned),
            host_approval_receipt_id: Some(receipt),
        })
    };
    for cmd in [
        submit(confirm(None), Some(""))?,
        submit(confirm(None), Some("  "))?,
        submit(confirm(Some(uuid::Uuid::now_v7().to_string().into())), None)?,
    ] {
        assert_eq!(p.call(cmd.clone())?, Err(ErrorCode::ValidationFailed));
        assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    }
    for decision in [
        RecoveryHumanDecision::ConfirmResume,
        RecoveryHumanDecision::Abandon,
    ] {
        for note in [None, Some("Local review")] {
            let original = submit(
                NeedsYouDecision::ConfirmRecovery {
                    decision,
                    new_command_id: None,
                },
                note,
            )?;
            let mut changed = original.clone();
            let C::ResolveNeedsYou {
                decision: NeedsYouDecision::ConfirmRecovery { new_command_id, .. },
                ..
            } = &mut changed
            else {
                return Err("recovery".into());
            };
            *new_command_id = Some(next_id().into());
            assert_eq!(p.call(changed)?, Err(ErrorCode::ValidationFailed));
            assert_eq!(p.call(original)?, Err(ErrorCode::Unauthorized));
        }
    }
    assert_eq!(inbox(&mut p)?, before);
    let mut seed = 0x51a719abu32;
    for _ in 0..16 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let note = format!("Review {seed}");
        let cmd = submit(confirm(None), Some(&note))?;
        let mut wrong = cmd.clone();
        if let C::ResolveNeedsYou { note, .. } = &mut wrong {
            *note = Some(format!("Review {}", seed ^ 1));
        }
        assert_eq!(p.call(wrong)?, Err(ErrorCode::Unauthorized));
        assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    }
    let note = Some("Local review");
    let cmd = submit(confirm(None), note)?;
    let mut tampered = cmd.clone();
    if let C::ResolveNeedsYou { note, .. } = &mut tampered {
        *note = None;
    }
    assert_eq!(p.call(tampered)?, Err(ErrorCode::Unauthorized));
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    assert_eq!(inbox(&mut p)?, before);
    let cmd = submit(confirm(None), note)?;
    p.cmd(cmd.clone())?;
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    let after = inbox(&mut p)?;
    let pending = after.iter().filter(awaiting).collect::<Vec<_>>();
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].item_id, item.item_id);
    assert_eq!(pending[0].bot_id, item.bot_id);
    d.stop()
}

#[test]
fn hook_receipt_cannot_release_changed_bytes_or_replay_an_execution() -> Test {
    let h = home()?;
    repo(h.path())?;
    let path = h.path().join("repo");
    let script = path.join("setup");
    let marker = path.join("verified");
    std::fs::write(&script, "echo original > verified\n")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let scope = p.bind(&path)?.scope_id().ok_or("scope")?.clone();
    let worktree = wave::trees(&mut p, &scope)?.remove(0).worktree_id;
    let approval = |p: &mut Peer| -> Test<C> {
        wave::hook(p, &worktree)?;
        let entry = inbox(p)?.remove(0);
        let decision = NeedsYouDecision::Approve;
        let receipt = attest(&mut d.client()?, &entry, &decision, Some("Checked"))?;
        Ok(C::ResolveNeedsYou {
            item_id: entry.item_id,
            decision,
            note: Some("Checked".into()),
            host_approval_receipt_id: Some(receipt),
        })
    };
    let stale = approval(&mut p)?;
    std::fs::write(&script, "echo changed > verified\n")?;
    assert_eq!(p.call(stale.clone())?, Err(ErrorCode::Unauthorized));
    assert_eq!(p.call(stale)?, Err(ErrorCode::Unauthorized));
    assert!(!marker.exists());
    let approved = approval(&mut p)?;
    p.cmd(approved.clone())?;
    assert_eq!(std::fs::read_to_string(&marker)?, "changed\n");
    assert_eq!(p.call(approved)?, Err(ErrorCode::Unauthorized));
    d.stop()
}

#[test]
fn recovery_rechecks_private_checkpoint_material_even_when_the_view_is_unchanged() -> Test {
    let h = home()?;
    let (root, _, _) = wave::checkpoint(h.path())?;
    // Simulate a concurrent edit inside the writer, without opening a second live writer.
    rusqlite::Connection::open(root.parent().ok_or("root")?.join("db/main.sqlite"))?
        .execute_batch(
            "CREATE TRIGGER change_checkpoint AFTER INSERT ON wire_records
            WHEN NEW.kind='Connector' BEGIN
            UPDATE resume_checkpoints SET payload='changed' WHERE operation='approval';
            END",
        )?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let entries = inbox(&mut p)?;
    let item = entries.iter().find(|e| matches!(&e.detail,NeedsYouDetail::RecoveryCheckpoint{entry} if entry.has_pending_human_approval)).ok_or("approval")?;
    let decision = NeedsYouDecision::ConfirmRecovery {
        decision: RecoveryHumanDecision::Abandon,
        new_command_id: None,
    };
    let receipt = attest(&mut d.client()?, item, &decision, None)?;
    p.cmd(C::PrepareConnectorAuth {
        connector_id: None,
        kind: ConnectorKind::Linear,
        requested_scopes: vec![],
        workspace_hint: None,
    })?;
    assert_eq!(inbox(&mut p)?, entries);
    let cmd = C::ResolveNeedsYou {
        item_id: item.item_id.clone(),
        decision,
        note: None,
        host_approval_receipt_id: Some(receipt),
    };
    assert_eq!(p.call(cmd.clone())?, Err(ErrorCode::Unauthorized));
    assert_eq!(p.call(cmd)?, Err(ErrorCode::Unauthorized));
    assert_eq!(inbox(&mut p)?, entries);
    d.stop()
}

fn upsert(
    base: &Bot,
    bot_id: Option<BotId>,
    scope: Option<WorkspaceScopeId>,
    overrides: Option<Vec<CapabilityOverride>>,
    config: Option<LookAroundConfig>,
) -> C {
    C::UpsertBot {
        bot_id,
        display_name: "Review Bot".into(),
        color_token: base.color_token.clone(),
        soul_markdown: base.soul.markdown.clone(),
        fallback_chain_id: base.fallback_chain_id.clone(),
        tool_permissions: base.tool_permissions,
        default_workspace_id: scope,
        capability_overrides: overrides,
        look_around: config,
    }
}
#[test]
fn bot_inputs_persist_and_turn_admission_rechecks_the_selected_bot() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let base = p.bots()?.remove(0);
    let scope = p.bind(&project(&h)?)?.scope_id().cloned();
    let overrides = vec![CapabilityOverride {
        target: CapabilityOverrideTarget::Skill {
            skill_name: "review".into(),
        },
        mode: CapabilityOverrideMode::ForceEnable,
    }];
    let config = LookAroundConfig {
        enabled: true,
        max_suggestions_per_run: 1,
        ..Default::default()
    };
    let A::BotSaved { bot: initial } = p.cmd(upsert(&base, None, None, None, None))? else {
        return Err("initial".into());
    };
    assert_eq!(initial.default_workspace_id, None);
    let A::BotSaved { bot } = p.cmd(upsert(
        &base,
        Some(initial.bot_id),
        scope.clone(),
        Some(overrides.clone()),
        Some(config.clone()),
    ))?
    else {
        return Err("save".into());
    };
    assert_eq!(bot.default_workspace_id, scope);
    assert_eq!(bot.capability_overrides, overrides);
    assert_eq!(bot.look_around, config);
    assert_eq!(p.bots()?.remove(0), base);
    let id = bot.bot_id.clone();
    let session = p.create(SessionTarget::DirectBot { bot_id: id.clone() })?;
    assert_eq!(
        p.call(send_text(&session, "Check"))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(p.load(&session)?.entries.is_empty());
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(
        p.query(Q::GetBot { bot_id: id.clone() })?,
        R::BotDetail { bot }
    );
    let A::BotSaved { bot: partial } = p.cmd(upsert(&base, Some(id.clone()), None, None, None))?
    else {
        return Err("partial".into());
    };
    assert_eq!(partial.default_workspace_id, scope);
    assert_eq!(partial.capability_overrides, overrides);
    assert_eq!(partial.look_around, config);
    let edit = |overrides| upsert(&base, Some(id.clone()), scope.clone(), overrides, None);
    assert_eq!(
        p.call(edit(Some([overrides.clone(), overrides.clone()].concat())))?,
        Err(ErrorCode::ValidationFailed)
    );
    let A::BotSaved { bot } = p.cmd(edit(Some(vec![])))? else {
        return Err("edit".into());
    };
    assert!(bot.capability_overrides.is_empty());
    assert_eq!(bot.look_around, config);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(
        p.query(Q::GetBot { bot_id: id.clone() })?,
        R::BotDetail { bot }
    );
    p.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone().ok_or("scope")?,
    })?;
    assert_eq!(p.call(edit(None))?, Err(ErrorCode::Unauthorized));
    let R::BotDetail { bot } = p.query(Q::GetBot { bot_id: id })? else {
        return Err("read".into());
    };
    assert_eq!(bot.default_workspace_id, None);
    p.cmd(send_text(&session, "Check"))?;
    d.stop()
}
fn begin_connector(p: &mut Peer, connector_id: Option<ConnectorId>) -> Test<ConnectorAuthPlan> {
    let A::ConnectorAuthPrepared { plan } = p.cmd(C::PrepareConnectorAuth {
        connector_id,
        kind: ConnectorKind::GitHub,
        requested_scopes: vec!["repo:read".into()],
        workspace_hint: None,
    })?
    else {
        return Err("prepare".into());
    };
    Ok(plan)
}
fn complete_connector(plan: &ConnectorAuthPlan) -> C {
    C::CompleteConnectorAuth {
        command_id: next_id().into(),
        connector_id: plan.connector_id.clone(),
        challenge_id: plan.challenge_id.clone(),
        credential_receipt_id: Some(plan.challenge_id.clone().into()),
    }
}
#[test]
fn connector_completion_requires_a_private_deposit_bound_to_this_challenge() -> Test {
    let h = home()?;
    let d = w3_services::VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let plan = begin_connector(&mut p, None)?;
    assert_eq!(
        p.call(complete_connector(&plan))?,
        Err(ErrorCode::Unauthorized)
    );
    let mut no_receipt = complete_connector(&plan);
    if let C::CompleteConnectorAuth {
        credential_receipt_id,
        ..
    } = &mut no_receipt
    {
        *credential_receipt_id = None;
    }
    assert_eq!(p.call(no_receipt)?, Err(ErrorCode::Unauthorized));
    let other = begin_connector(&mut p, None)?;
    let plan = begin_connector(&mut p, Some(plan.connector_id))?;
    w3_services::deposit(&mut d.client()?, &plan.challenge_id, &plan)?;
    assert_eq!(d.key_count()?, 1);
    let mut wrong = complete_connector(&plan);
    if let C::CompleteConnectorAuth { connector_id, .. } = &mut wrong {
        *connector_id = other.connector_id.clone();
    }
    assert_eq!(p.call(wrong)?, Err(ErrorCode::Unauthorized));
    assert_eq!(d.key_count()?, 0);
    assert_eq!(
        p.call(complete_connector(&plan))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(
        connectors(&mut p)?
            .iter()
            .all(|c| c.status == ConnectorStatus::PendingAuth && c.scopes.is_empty())
    );
    let plan = begin_connector(&mut p, Some(plan.connector_id))?;
    assert_eq!(d.key_count()?, 0);
    w3_services::deposit(&mut d.client()?, &plan.challenge_id, &plan)?;
    let complete = complete_connector(&plan);
    let A::ConnectorAuthCompleted { connector } = p.cmd(complete.clone())? else {
        return Err("complete".into());
    };
    assert_eq!(connector.status, ConnectorStatus::Connected);
    assert_eq!(connector.scopes, plan.requested_scopes);
    assert!(connector.account_display.is_none());
    // INV-GH-AVATAR-05: this vault denies reads. A confirmed receipt stays connected offline.
    assert!(connector.avatar_hash.is_none());
    assert_eq!(d.key_count()?, 1);
    assert!(p.call(complete)?.is_err());
    let base = p.bots()?.remove(0);
    let overrides = vec![CapabilityOverride {
        target: CapabilityOverrideTarget::Connector {
            connector_id: plan.connector_id.clone(),
        },
        mode: CapabilityOverrideMode::ForceEnable,
    }];
    p.cmd(upsert(
        &base,
        Some(base.bot_id.clone()),
        None,
        Some(overrides),
        None,
    ))?;
    let session = p.direct()?;
    p.cmd(C::DisconnectConnector {
        connector_id: plan.connector_id,
        expected_rev: connector.rev,
    })?;
    assert_eq!(d.key_count()?, 0);
    assert_eq!(
        p.call(send_text(&session, "Check"))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(connectors(&mut p)?.iter().all(|c| c.scopes.is_empty()));
    d.stop()
}

#[test]
fn connector_rollback_consumes_the_proof_and_discards_the_new_vault_reference() -> Test {
    let h = home()?;
    let d = w3_services::VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let plan = begin_connector(&mut p, None)?;
    d.stop()?;
    rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?
      .execute_batch("CREATE TRIGGER abort_connector BEFORE UPDATE ON wire_records WHEN NEW.kind='Connector' AND json_extract(NEW.body,'$.view.status')='connected' BEGIN SELECT RAISE(ABORT,'fixture'); END")?;
    let d = w3_services::VaultHost::start(h.path())?;
    let mut p = d.client()?;
    assert_eq!(
        connectors(&mut p)?.remove(0).status,
        ConnectorStatus::Expired
    );
    assert!(p.call(complete_connector(&plan))?.is_err());
    let plan = begin_connector(&mut p, Some(plan.connector_id))?;
    w3_services::deposit(&mut d.client()?, &plan.challenge_id, &plan)?;
    assert_eq!(d.key_count()?, 1);
    assert!(p.call(complete_connector(&plan))?.is_err());
    assert_eq!(d.key_count()?, 0);
    assert_eq!(
        p.call(complete_connector(&plan))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_ne!(
        connectors(&mut p)?.remove(0).status,
        ConnectorStatus::Connected
    );
    d.stop()
}

#[test]
fn bookmarks_keep_defaults_and_only_committed_unbinding_revokes_the_matched_scope() -> Test {
    let h = home()?;
    let first = project(&h)?;
    let second = h.path().join("other");
    std::fs::create_dir(&second)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let base = p.bots()?.remove(0);
    let a = p.bind(&first)?;
    let b = p.bind(&second)?;
    let A::ProjectAdded { project } = p.cmd(C::AddProject {
        workspace: a.clone(),
        display_name: Some("Blocked".into()),
        default_bot_id: None,
        rules_markdown: None,
        pinned: false,
    })?
    else {
        return Err("project".into());
    };
    let create = |p: &mut Peer, ws: &WorkspaceScope| -> Test<BotId> {
        let A::BotSaved { bot } = p.cmd(upsert(&base, None, ws.scope_id().cloned(), None, None))?
        else {
            return Err("bot".into());
        };
        Ok(bot.bot_id)
    };
    let left = create(&mut p, &a)?;
    let right = create(&mut p, &b)?;
    let check = |p: &mut Peer, left_expected: Option<&WorkspaceScopeId>| -> Test {
        let bots = p.bots()?;
        let scope = |id: &BotId| -> Test<Option<&WorkspaceScopeId>> {
            Ok(bots
                .iter()
                .find(|v| &v.bot_id == id)
                .ok_or("bot")?
                .default_workspace_id
                .as_ref())
        };
        assert_eq!(scope(&left)?, left_expected);
        assert_eq!(scope(&right)?, b.scope_id());
        Ok(())
    };
    check(&mut p, a.scope_id())?;
    d.stop()?;
    rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?
        .execute_batch("CREATE TRIGGER abort_unbind AFTER UPDATE ON wire_records WHEN NEW.kind='Bot' AND json_extract(NEW.body,'$.default_workspace_id') IS NULL  BEGIN SELECT RAISE(ABORT,'fixture'); END")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let remove = |expected_rev| C::RemoveProject {
        project_id: project.project_id.clone(),
        expected_rev,
    };
    let revoke = C::UnbindWorkspace {
        workspace_scope_id: a.scope_id().ok_or("scope")?.clone(),
    };
    let A::ProjectUpdated { project: changed } = p.cmd(C::UpdateProject {
        project_id: project.project_id.clone(),
        expected_rev: project.rev,
        display_name: Some("Ready".into()),
        default_bot_id: None,
        rules_markdown: None,
        pinned: None,
        archived: None,
    })?
    else {
        return Err("edit".into());
    };
    assert_eq!(p.call(remove(project.rev))?, Err(ErrorCode::Conflict));
    check(&mut p, a.scope_id())?;
    p.cmd(remove(changed.rev))?;
    check(&mut p, a.scope_id())?;
    assert!(p.call(revoke.clone())?.is_err());
    check(&mut p, a.scope_id())?;
    d.stop()?;
    rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?
        .execute_batch("DROP TRIGGER abort_unbind")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    check(&mut p, a.scope_id())?;
    p.cmd(revoke)?;
    check(&mut p, None)?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    p.bind(&first)?;
    check(&mut p, None)?;
    d.stop()
}

// INV-GH-AVATAR-03/04: restart from a synthetic shared profile and exercise real wire ownership.
#[test]
fn connector_avatar_survives_gc_until_last_disconnect() -> Test {
    let h = home()?;
    let root = h.path().join(".hexagon/v2");
    let d = w3_services::VaultHost::start(h.path())?;
    let mut p = d.client()?;
    for _ in 0..2 {
        let plan = begin_connector(&mut p, None)?;
        w3_services::deposit(&mut p, &plan.challenge_id, &plan)?;
        p.cmd(complete_connector(&plan))?;
    }
    d.stop()?;
    let png = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    let hash = hex_daemon::assets::AssetStore::open(&root.canonicalize()?)?
        .import_remote_avatar(&png, Instant::now() + Duration::from_secs(10))?;
    let path = root.join("avatars").join(hash.as_str());
    let db = rusqlite::Connection::open(root.join("db/main.sqlite"))?;
    assert_eq!(
        db.execute(
            "UPDATE wire_records SET body=json_set(body,'$.view.account_display','@alice',
         '$.view.avatar_hash',?1) WHERE kind='Connector'",
            [hash.as_str()],
        )?,
        2
    );
    db.execute(
        "UPDATE wire_records SET body=json_set(body,'$.view.account_display','@sk-li')
        WHERE kind='Connector' AND id=(SELECT min(id) FROM wire_records WHERE kind='Connector')",
        [],
    )?;
    drop(db);
    let d = w3_services::VaultHost::start(h.path())?;
    let mut p = d.client()?;
    let views = connectors(&mut p)?;
    assert_eq!(
        views.iter().filter(|v| v.account_display.is_none()).count(),
        1
    );
    assert_eq!(
        views
            .iter()
            .filter(|v| v.account_display.as_deref() == Some("@alice"))
            .count(),
        1
    );
    let read = |size: u32| Q::ReadAvatar {
        avatar_hash: hash.clone(),
        offset: SafeU64::ZERO,
        max_bytes: size.into(),
    };
    p.cmd(C::CleanStorage {
        targets: vec![StorageCleanupTarget::OrphanAssets],
    })?;
    assert!(p.query(read(32769)).is_err());
    for c in connectors(&mut p)? {
        assert_eq!(c.avatar_hash.as_ref(), Some(&hash));
        assert!(path.exists());
        assert!(
            matches!(p.query(read(3))?, R::AvatarChunk { data_base64, done: false, .. }
            if data_base64 == "iVBO")
        );
        p.cmd(C::DisconnectConnector {
            connector_id: c.id.clone(),
            expected_rev: c.rev,
        })?;
        let after = connectors(&mut p)?
            .into_iter()
            .find(|v| v.id == c.id)
            .ok_or("missing")?;
        assert!(after.rev > c.rev && after.status == ConnectorStatus::Disconnected);
        assert_eq!((after.account_display, after.avatar_hash), (None, None));
    }
    assert!(!path.exists());
    p.send(&ClientFrame::Query {
        request_id: "old".into(),
        query: read(32768),
    })?;
    assert!(
        matches!(p.read::<ServerFrame>()?, ServerFrame::Error { error, .. }
        if error.code == ErrorCode::Unauthorized)
    );
    let id = connectors(&mut p)?.remove(0).id;
    let plan = begin_connector(&mut p, Some(id))?;
    w3_services::deposit(&mut p, &plan.challenge_id, &plan)?;
    let A::ConnectorAuthCompleted { connector } = p.cmd(complete_connector(&plan))? else {
        return Err("reconnect".into());
    };
    assert_eq!(connector.status, ConnectorStatus::Connected);
    assert_eq!(
        (connector.account_display, connector.avatar_hash),
        (None, None)
    );
    d.stop()
}
