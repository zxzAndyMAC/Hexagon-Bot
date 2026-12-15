use super::*;
use std::fs;

fn chat_and_wait(d: &Daemon, c: &mut Peer, sid: &SessionId, text: &str) -> Test {
    let mut p = d.client()?;
    let sub_id = format!("wait-{}", uuid::Uuid::now_v7());
    p.sub(&sub_id, timeline(sid), Some(SafeU64::ZERO))?;
    let target_turn = c.chat(sid, text)?.remove(0);
    for seq in 1u64..=200 {
        let StreamPayload::SessionDelta { delta } = p.event(&sub_id, seq)? else {
            return Err("delta".into());
        };
        let done = match delta {
            StreamDeltaEvent::TurnCompleted { turn_id, .. }
            | StreamDeltaEvent::TurnFailed { turn_id, .. }
            | StreamDeltaEvent::TurnCancelled { turn_id, .. } => turn_id == target_turn,
            _ => false,
        };
        if done {
            p.unsub(&sub_id)?;
            return Ok(());
        }
    }
    Err("session stayed running".into())
}

#[test]
fn w32b1_fts5_search_cjk_operators_whitelist_and_backfill() -> Test {
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(&work)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let ws = c.bind(&work)?;
    let scope_id = ws.scope_id().ok_or("scope")?.clone();
    let sid_active = c.direct()?;
    let sid_arch = c.direct()?;
    c.cmd(C::BindWorkspace {
        session_id: sid_active.clone(),
        workspace: ws,
    })?;
    c.cmd(C::UpdateSessionMeta {
        session_id: sid_active.clone(),
        title: Some("Alpha 权限设计".into()),
        pinned: None,
        archived: None,
    })?;
    chat_and_wait(&d, &mut c, &sid_active, "请检查 会话 索引 与 alphaToken")?;

    chat_and_wait(&d, &mut c, &sid_arch, "归档会话专用关键词 zebraArchive")?;
    c.cmd(C::UpdateSessionMeta {
        session_id: sid_arch.clone(),
        title: None,
        pinned: None,
        archived: Some(true),
    })?;

    // 1-char & 2-char CJK hits + UTF-16 valid highlight ranges + zero raw HTML.
    for q in ["权", "权限", "会话", "alpha"] {
        let R::HistorySearchResults { hits, .. } = c.query(Q::SearchHistory {
            query: q.into(),
            session_id: None,
            workspace_scope_id: Some(scope_id.clone()),
            include_archived: false,
            limit: Some(20),
            offset: Some(0),
        })?
        else {
            return Err("search".into());
        };
        assert!(!hits.is_empty(), "expected hits for {q}");
        for hit in &hits {
            assert!(!hit.snippet.contains("<mark>"));
            for r in &hit.highlight_ranges {
                assert!(r.is_valid_for_text(&hit.snippet));
            }
        }
    }

    // Archived exclusion default vs include_archived=true.
    let R::HistorySearchResults { hits: hidden, .. } = c.query(Q::SearchHistory {
        query: "zebraArchive".into(),
        session_id: None,
        workspace_scope_id: None,
        include_archived: false,
        limit: None,
        offset: None,
    })?
    else {
        return Err("hidden".into());
    };
    assert!(hidden.is_empty());
    let R::HistorySearchResults { hits: shown, .. } = c.query(Q::SearchHistory {
        query: "zebraArchive".into(),
        session_id: None,
        workspace_scope_id: None,
        include_archived: true,
        limit: None,
        offset: None,
    })?
    else {
        return Err("shown".into());
    };
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].session_id, sid_arch);

    // Operator injection never fails; bounds fail closed.
    let R::HistorySearchResults { .. } = c.query(Q::SearchHistory {
        query: "\"OR\" NOT NEAR (foo):bar* ^baz".into(),
        session_id: None,
        workspace_scope_id: None,
        include_archived: true,
        limit: None,
        offset: None,
    })?
    else {
        return Err("injection".into());
    };
    assert_eq!(
        c.ask(Q::SearchHistory {
            query: "a".repeat(257),
            session_id: None,
            workspace_scope_id: None,
            include_archived: false,
            limit: None,
            offset: None,
        })?,
        Err(ErrorCode::ValidationFailed)
    );
    assert_eq!(
        c.ask(Q::SearchHistory {
            query: "alpha".into(),
            session_id: None,
            workspace_scope_id: None,
            include_archived: false,
            limit: None,
            offset: Some(501),
        })?,
        Err(ErrorCode::ValidationFailed)
    );

    // Wipe FTS5 meta & tables, relaunch daemon -> one-time backfill restores hits cleanly.
    d.stop()?;
    let db_path = h.path().join(".hexagon/v2/db/main.sqlite");
    let conn = rusqlite::Connection::open(&db_path)?;
    conn.execute_batch(
        "DELETE FROM history_search_meta;
         DELETE FROM session_history_fts;
         DELETE FROM session_history_docs;",
    )?;
    drop(conn);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let R::HistorySearchResults { hits, .. } = c.query(Q::SearchHistory {
        query: "权限".into(),
        session_id: None,
        workspace_scope_id: None,
        include_archived: false,
        limit: None,
        offset: None,
    })?
    else {
        return Err("backfill".into());
    };
    assert!(!hits.is_empty());
    d.stop()
}

#[test]
fn w32b1_fork_edit_regenerate_and_chunked_markdown_export() -> Test {
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(&work)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let ws = c.bind(&work)?;
    let sid = c.direct()?;
    c.cmd(C::BindWorkspace {
        session_id: sid.clone(),
        workspace: ws.clone(),
    })?;
    chat_and_wait(
        &d,
        &mut c,
        &sid,
        "first question from /Users/alice/secret/repo",
    )?;
    chat_and_wait(&d, &mut c, &sid, "second question")?;

    let before_snap = c.load(&sid)?;
    assert_eq!(before_snap.entries.len(), 5);

    // Lossless ForkSession + idempotency + revoked workspace fallback.
    let fork_cmd_id = CommandId::new(uuid::Uuid::now_v7().to_string());
    let fork_cmd = C::ForkSession {
        command_id: fork_cmd_id.clone(),
        source_session_id: sid.clone(),
        up_to_seq: 3.into(),
        title: Some("Forked branch".into()),
    };
    let A::SessionForked {
        session: forked,
        source_session_id,
        forked_at_seq,
    } = c.cmd(fork_cmd.clone())?
    else {
        return Err("forked".into());
    };
    assert_eq!(source_session_id, sid);
    assert_eq!(forked_at_seq.get(), 3);
    assert_eq!(forked.parent_session_id.as_ref(), Some(&sid));
    assert_eq!(forked.forked_from_seq, Some(3.into()));
    assert_eq!(
        forked.permission_mode,
        SessionPermissionMode::ControlledApproval
    );
    assert_eq!(c.load(&forked.session_id)?.entries.len(), 3);
    // Idempotent replay returns exact same session.
    let A::SessionForked {
        session: forked_again,
        ..
    } = c.cmd(fork_cmd)?
    else {
        return Err("forked_again".into());
    };
    assert_eq!(forked_again.session_id, forked.session_id);
    // Conflicting digest on same command_id rejected.
    assert_eq!(
        c.call(C::ForkSession {
            command_id: fork_cmd_id,
            source_session_id: sid.clone(),
            up_to_seq: 2.into(),
            title: None,
        })?,
        Err(ErrorCode::Conflict)
    );

    // EditAndRegenerate: immutable branch before target_user_seq (seq 4 = "second question").
    let edit_cmd_id = CommandId::new(uuid::Uuid::now_v7().to_string());
    let edit_cmd = C::EditAndRegenerate {
        command_id: edit_cmd_id,
        session_id: sid.clone(),
        target_user_seq: 4.into(),
        new_text: "revised second question".into(),
        reply_target: None,
        mentions: vec![],
        attachment_tokens: vec![],
    };
    let A::SessionEditedAndRegenerated {
        branch_session,
        source_session_id,
        branched_before_seq,
        user_entry_seq,
        dispatched_turn_ids,
    } = c.cmd(edit_cmd.clone())?
    else {
        return Err("edit_regen".into());
    };
    assert_eq!(source_session_id, sid);
    assert_eq!(branched_before_seq.get(), 3);
    assert_eq!(user_entry_seq.get(), 4);
    assert_eq!(dispatched_turn_ids.len(), 1);
    assert_eq!(branch_session.parent_session_id.as_ref(), Some(&sid));
    assert_eq!(branch_session.forked_from_seq, Some(3.into()));
    let mut p_branch = d.client()?;
    p_branch.sub("branch", timeline(&branch_session.session_id), None)?;
    p_branch.turn("branch", 1)?;
    // Idempotent replay does NOT double-fork or double-dispatch.
    let A::SessionEditedAndRegenerated {
        branch_session: branch_again,
        ..
    } = c.cmd(edit_cmd)?
    else {
        return Err("edit_again".into());
    };
    assert_eq!(branch_again.session_id, branch_session.session_id);
    // Source session stays 100% untouched.
    assert_eq!(c.load(&sid)?.entries, before_snap.entries);
    // Reject non-UserMessage target_user_seq (seq 3 is AssistantMessage).
    assert_eq!(
        c.call(C::EditAndRegenerate {
            command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
            session_id: sid.clone(),
            target_user_seq: 3.into(),
            new_text: "bad target".into(),
            reply_target: None,
            mentions: vec![],
            attachment_tokens: vec![],
        })?,
        Err(ErrorCode::ValidationFailed)
    );

    // ExportSessionMarkdown chunked + sanitized + SHA-256 verified.
    let mut offset = 0u64;
    let mut assembled = String::new();
    let mut expected_sha = None;
    loop {
        let R::SessionMarkdownChunk {
            content_sha256,
            total_bytes,
            markdown_chunk,
            next_offset,
            done,
            ..
        } = c.query(Q::ExportSessionMarkdown {
            session_id: sid.clone(),
            include_tool_summaries: true,
            offset: Some(SafeU64::new(offset).map_err(|_| "safe")?),
            max_bytes: Some(48.into()),
        })?
        else {
            return Err("export".into());
        };
        expected_sha.get_or_insert(content_sha256);
        assembled.push_str(&markdown_chunk);
        if done {
            assert_eq!(assembled.len() as u64, total_bytes.get());
            break;
        }
        offset = next_offset.ok_or("next_offset")?.get();
    }
    assert_eq!(
        hex_core::sha256(assembled.as_bytes()).to_hex(),
        expected_sha.ok_or("sha")?.as_str()
    );
    assert!(!assembled.contains("/Users/alice/"));
    assert!(assembled.contains("<home>/secret/repo"));
    assert!(assembled.contains("Tool (count):"));
    // Without tool summaries, tool line is omitted.
    let R::SessionMarkdownChunk { markdown_chunk, .. } = c.query(Q::ExportSessionMarkdown {
        session_id: sid,
        include_tool_summaries: false,
        offset: None,
        max_bytes: None,
    })?
    else {
        return Err("export_no_tools".into());
    };
    assert!(!markdown_chunk.contains("Tool (count):"));
    d.stop()
}

#[test]
fn w32b1_retry_last_turn_and_delete_session_preserves_turn_spend() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let sid = c.direct()?;

    // Completed turn -> RetryLastTurn refuses with Conflict.
    chat_and_wait(&d, &mut c, &sid, "completed turn")?;
    assert_eq!(
        c.call(C::RetryLastTurn {
            command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
            session_id: sid.clone(),
        })?,
        Err(ErrorCode::Conflict)
    );

    // Cancelled turn -> RetryLastTurn retries without duplicating UserMessage.
    let mut p_cancel = d.client()?;
    p_cancel.sub("cancel-watch", timeline(&sid), None)?;
    let cancelled_turn = c.chat(&sid, "prompt to cancel")?.remove(0);
    c.cmd(C::CancelTurn {
        session_id: sid.clone(),
        turn_id: cancelled_turn.clone(),
    })?;
    for cseq in 1u64..=200 {
        let StreamPayload::SessionDelta { delta } = p_cancel.event("cancel-watch", cseq)? else {
            return Err("delta".into());
        };
        if matches!(
            delta,
            StreamDeltaEvent::TurnCancelled { ref turn_id, .. }
                | StreamDeltaEvent::TurnFailed { ref turn_id, .. }
                if turn_id == &cancelled_turn
        ) {
            break;
        }
    }
    p_cancel.unsub("cancel-watch")?;
    let entries_before = c.load(&sid)?.entries.len();
    let user_seq = c
        .load(&sid)?
        .entries
        .iter()
        .rev()
        .find(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }))
        .ok_or("user")?
        .seq;
    let mut p_retry = d.client()?;
    p_retry.sub("retry-watch", timeline(&sid), None)?;
    let retry_id = CommandId::new(uuid::Uuid::now_v7().to_string());
    let A::LastTurnRetried {
        user_entry_seq,
        dispatched_turn_ids,
        ..
    } = c.cmd(C::RetryLastTurn {
        command_id: retry_id.clone(),
        session_id: sid.clone(),
    })?
    else {
        return Err("retried".into());
    };
    assert_eq!(user_entry_seq, user_seq);
    assert_eq!(dispatched_turn_ids.len(), 1);
    for seq in 1u64..=200 {
        let StreamPayload::SessionDelta { delta } = p_retry.event("retry-watch", seq)? else {
            return Err("delta".into());
        };
        let done = match delta {
            StreamDeltaEvent::TurnCompleted { turn_id, .. }
            | StreamDeltaEvent::TurnFailed { turn_id, .. }
            | StreamDeltaEvent::TurnCancelled { turn_id, .. } => turn_id == dispatched_turn_ids[0],
            _ => false,
        };
        if done {
            break;
        }
    }
    p_retry.unsub("retry-watch")?;
    // Idempotent replay returns cached result without re-dispatching.
    let A::LastTurnRetried {
        dispatched_turn_ids: replay_turns,
        ..
    } = c.cmd(C::RetryLastTurn {
        command_id: retry_id,
        session_id: sid.clone(),
    })?
    else {
        return Err("replay".into());
    };
    assert_eq!(replay_turns, dispatched_turn_ids);
    let user_count_after = c
        .load(&sid)?
        .entries
        .iter()
        .filter(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }))
        .count();
    assert_eq!(user_count_after, 2);
    assert!(c.load(&sid)?.entries.len() >= entries_before);

    // Unknown side effect -> RetryLastTurn returns UnknownSideEffectInFlight, DeleteSession -> Conflict.
    let sid_unknown = c.direct()?;
    let mut p_unk = d.client()?;
    p_unk.sub("unk", timeline(&sid_unknown), None)?;
    c.chat(&sid_unknown, "/demo unknown")?;
    p_unk.turn("unk", 1)?;
    assert!(
        c.load(&sid_unknown)?
            .active_turns
            .iter()
            .any(|t| t.state == TurnState::PausedUnknownSideEffect)
    );
    assert_eq!(
        c.call(C::RetryLastTurn {
            command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
            session_id: sid_unknown.clone(),
        })?,
        Err(ErrorCode::UnknownSideEffectInFlight)
    );
    assert_eq!(
        c.call(C::DeleteSession {
            session_id: sid_unknown,
        })?,
        Err(ErrorCode::Conflict)
    );
    d.stop()?;

    // Seed a turn_spend row directly, relaunch, DeleteSession, verify turn_spend row preserved!
    let db_path = h.path().join(".hexagon/v2/db/main.sqlite");
    let conn = rusqlite::Connection::open(&db_path)?;
    conn.execute(
        "INSERT INTO turn_spend(request, at, source, reserved, actual) VALUES('req-keep-1', 1700000000000, 'api', 5000, 4200)",
        [],
    )?;
    drop(conn);

    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.cmd(C::DeleteSession {
        session_id: sid.clone(),
    })?;
    assert_eq!(
        c.ask(Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        })?,
        Err(ErrorCode::NotFound)
    );
    let R::HistorySearchResults { hits, .. } = c.query(Q::SearchHistory {
        query: "completed".into(),
        session_id: Some(sid),
        workspace_scope_id: None,
        include_archived: true,
        limit: None,
        offset: None,
    })?
    else {
        return Err("search_after_delete".into());
    };
    assert!(hits.is_empty());
    d.stop()?;

    let conn = rusqlite::Connection::open(&db_path)?;
    let spend_rows: i64 = conn.query_row(
        "SELECT count(*) FROM turn_spend WHERE request='req-keep-1' AND actual=4200",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(spend_rows, 1);
    Ok(())
}

#[test]
fn w32b1_retry_last_turn_group_precision_skips_completed_bots() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let base_bot = c.bots()?.remove(0);
    let A::BotSaved { bot: second } = c.cmd(C::UpsertBot {
        bot_id: None,
        display_name: "Retry Helper".into(),
        color_token: "teal".into(),
        soul_markdown: "Assist cleanly".into(),
        fallback_chain_id: base_bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::ReadOnly,
        default_workspace_id: None,
        capability_overrides: None,
        look_around: None,
    })?
    else {
        return Err("bot".into());
    };
    let members = vec![base_bot.bot_id, second.bot_id];
    let A::GroupSaved { group } = c.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "Retry Squad".into(),
        color_token: "indigo".into(),
        member_bot_ids: members,
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
            max_bot_hops: 2,
        },
    })?
    else {
        return Err("group".into());
    };
    let A::SessionCreated { session } = c.cmd(C::CreateSession {
        target: SessionTarget::GroupChat {
            group_id: group.group_id,
        },
        workspace: WorkspaceScope::Unbound,
        title: Some("Precision Retry".into()),
        is_instant: false,
    })?
    else {
        return Err("session".into());
    };
    let sid = session.session_id;
    let mut p = d.client()?;
    p.sub("grp-retry", timeline(&sid), None)?;
    let turns = c.chat(&sid, "dual bot wave")?;
    assert_eq!(turns.len(), 2);
    // Cancel ONLY the second bot's turn while letting the first bot finish cleanly.
    c.cmd(C::CancelTurn {
        session_id: sid.clone(),
        turn_id: turns[1].clone(),
    })?;
    let mut seq = 1u64;
    let mut settled = 0usize;
    while settled < 2 {
        let StreamPayload::SessionDelta { delta } = p.event("grp-retry", seq)? else {
            return Err("delta".into());
        };
        seq += 1;
        if matches!(
            delta,
            StreamDeltaEvent::TurnCompleted { .. }
                | StreamDeltaEvent::TurnCancelled { .. }
                | StreamDeltaEvent::TurnFailed { .. }
        ) {
            settled += 1;
        }
    }
    let before = c.load(&sid)?;
    let completed_bots: Vec<BotId> = before
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage { bot_id, .. } => Some(bot_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(completed_bots.len(), 1);

    // RetryLastTurn MUST re-dispatch ONLY the single cancelled bot!
    let A::LastTurnRetried {
        dispatched_turn_ids,
        ..
    } = c.cmd(C::RetryLastTurn {
        command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
        session_id: sid.clone(),
    })?
    else {
        return Err("retry".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 1);
    loop {
        let StreamPayload::SessionDelta { delta } = p.event("grp-retry", seq)? else {
            return Err("delta".into());
        };
        seq += 1;
        if matches!(
            delta,
            StreamDeltaEvent::TurnCompleted { ref turn_id, .. }
                if turn_id == &dispatched_turn_ids[0]
        ) {
            break;
        }
    }
    let after = c.load(&sid)?;
    let all_assistants: std::collections::HashSet<BotId> = after
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage { bot_id, .. } => Some(bot_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(all_assistants.len(), 2);
    // Now that both bots succeeded, RetryLastTurn refuses with Conflict.
    assert_eq!(
        c.call(C::RetryLastTurn {
            command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
            session_id: sid,
        })?,
        Err(ErrorCode::Conflict)
    );
    d.stop()
}
