use super::*;
use std::fs;

fn make_group(c: &mut Peer) -> Test<(GroupId, Vec<BotId>)> {
    let base_bot = c.bots()?.remove(0);
    let chain_id = base_bot.fallback_chain_id;
    let A::BotSaved { bot: second } = c.cmd(C::UpsertBot {
        bot_id: None,
        display_name: "Helper".into(),
        color_token: "teal".into(),
        soul_markdown: "Assist cleanly".into(),
        fallback_chain_id: chain_id,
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
        display_name: "Squad".into(),
        color_token: "indigo".into(),
        member_bot_ids: members.clone(),
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
            max_bot_hops: 2,
        },
    })?
    else {
        return Err("group".into());
    };
    Ok((group.group_id, members))
}

#[test]
fn w32b1_group_tasks_crud_optimistic_lock_comments_streams_and_restart() -> Test {
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join(".hexignore"), "blocked.txt\n")?;
    fs::write(work.join("ok.rs"), "fn main() {}\n")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut sub_all = d.client()?;
    let mut sub_grp = d.client()?;
    let (group_id, members) = make_group(&mut c)?;
    let ws = c.bind(&work)?;
    let A::SessionCreated { session } = c.cmd(C::CreateSession {
        target: SessionTarget::GroupChat {
            group_id: group_id.clone(),
        },
        workspace: ws,
        title: Some("Squad chat".into()),
        is_instant: false,
    })?
    else {
        return Err("session".into());
    };
    let session_id = session.session_id;
    sub_all.sub(
        "all-tasks",
        StreamTopic::GroupTasks { group_id: None },
        None,
    )?;
    sub_grp.sub(
        "grp-tasks",
        StreamTopic::GroupTasks {
            group_id: Some(group_id.clone()),
        },
        None,
    )?;

    // Reject secret in title, non-member owner, and shielded path (.env + .hexignore).
    assert_eq!(
        c.call(C::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: Some(session_id.clone()),
            title: "Use sk-test-secret-0123456789".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec![],
        })?,
        Err(ErrorCode::SecretRedactionBlocked)
    );
    assert_eq!(
        c.call(C::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: Some(session_id.clone()),
            title: "Bad owner".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Low,
            owner_bot_id: Some(BotId::new(uuid::Uuid::now_v7().to_string())),
            linked_turn_id: None,
            linked_rel_paths: vec![],
        })?,
        Err(ErrorCode::ValidationFailed)
    );
    for shielded in [".env", "blocked.txt"] {
        assert_eq!(
            c.call(C::CreateGroupTask {
                group_id: group_id.clone(),
                session_id: Some(session_id.clone()),
                title: "Shield check".into(),
                done_means: String::new(),
                status: GroupTaskStatus::Planned,
                priority: GroupTaskPriority::High,
                owner_bot_id: None,
                linked_turn_id: None,
                linked_rel_paths: vec![shielded.into()],
            })?,
            Err(ErrorCode::Unauthorized)
        );
    }

    let A::GroupTaskSaved { task } = c.cmd(C::CreateGroupTask {
        group_id: group_id.clone(),
        session_id: Some(session_id.clone()),
        title: "Ship Wave 3.2B".into(),
        done_means: "All checks green".into(),
        status: GroupTaskStatus::Planned,
        priority: GroupTaskPriority::High,
        owner_bot_id: Some(members[0].clone()),
        linked_turn_id: None,
        linked_rel_paths: vec!["ok.rs".into()],
    })?
    else {
        return Err("created".into());
    };
    assert_eq!(task.rev.get(), 1);
    assert_eq!(task.comment_count, 0);
    for (peer, sid) in [(&mut sub_all, "all-tasks"), (&mut sub_grp, "grp-tasks")] {
        let StreamPayload::GroupTaskChanged { event } = peer.event(sid, 1)? else {
            return Err("event".into());
        };
        assert_eq!(event.kind, GroupTaskChangeKind::Created);
        assert_eq!(event.task_id, task.task_id);
    }

    // Optimistic lock + transitions + OptionalStringPatch.
    assert_eq!(
        c.call(C::UpdateGroupTask {
            task_id: task.task_id.clone(),
            expected_rev: 99.into(),
            title: Some("Stale".into()),
            done_means: None,
            status: None,
            priority: None,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: None,
            force_reason: None,
            host_approval_receipt_id: None,
        })?,
        Err(ErrorCode::Conflict)
    );
    let A::GroupTaskSaved { task: updated } = c.cmd(C::UpdateGroupTask {
        task_id: task.task_id.clone(),
        expected_rev: 1.into(),
        title: None,
        done_means: None,
        status: Some(GroupTaskStatus::Done),
        priority: None,
        owner_bot_id: Some(OptionalStringPatch::Clear),
        linked_turn_id: None,
        linked_rel_paths: None,
        force_reason: None,
        host_approval_receipt_id: None,
    })?
    else {
        return Err("updated".into());
    };
    assert_eq!(updated.rev.get(), 2);
    assert_eq!(updated.status, GroupTaskStatus::Done);
    assert_eq!(updated.owner_bot_id, None);
    // Cross-terminal Done -> Cancelled rejected.
    assert_eq!(
        c.call(C::UpdateGroupTask {
            task_id: task.task_id.clone(),
            expected_rev: 2.into(),
            title: None,
            done_means: None,
            status: Some(GroupTaskStatus::Cancelled),
            priority: None,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: None,
            force_reason: None,
            host_approval_receipt_id: None,
        })?,
        Err(ErrorCode::Conflict)
    );
    // Reopen Done -> InProgress succeeds.
    let A::GroupTaskSaved { task: reopened } = c.cmd(C::UpdateGroupTask {
        task_id: task.task_id.clone(),
        expected_rev: 2.into(),
        title: None,
        done_means: None,
        status: Some(GroupTaskStatus::InProgress),
        priority: None,
        owner_bot_id: Some(OptionalStringPatch::Set {
            value: members[1].to_string(),
        }),
        linked_turn_id: None,
        linked_rel_paths: None,
        force_reason: None,
        host_approval_receipt_id: None,
    })?
    else {
        return Err("reopened".into());
    };
    assert_eq!(reopened.rev.get(), 3);
    assert_eq!(reopened.owner_bot_id.as_ref(), Some(&members[1]));

    // Comment author forced to User; invalid reply_to rejected.
    assert_eq!(
        c.call(C::AddGroupTaskComment {
            task_id: task.task_id.clone(),
            body: "Orphan reply".into(),
            reply_to_comment_id: Some(GroupTaskCommentId::new(uuid::Uuid::now_v7().to_string())),
        })?,
        Err(ErrorCode::NotFound)
    );
    let A::GroupTaskCommentAdded { comment, task_rev } = c.cmd(C::AddGroupTaskComment {
        task_id: task.task_id.clone(),
        body: "Looks good".into(),
        reply_to_comment_id: None,
    })?
    else {
        return Err("comment".into());
    };
    assert_eq!(comment.author_kind, GroupTaskCommentAuthorKind::User);
    assert_eq!(comment.author_bot_id, None);
    assert_eq!(comment.author_display, "User");
    assert_eq!(task_rev.get(), 4);

    let A::GroupTaskCommentAdded {
        comment: reply,
        task_rev: rev5,
    } = c.cmd(C::AddGroupTaskComment {
        task_id: task.task_id.clone(),
        body: "Second note".into(),
        reply_to_comment_id: Some(comment.comment_id.clone()),
    })?
    else {
        return Err("reply".into());
    };
    assert_eq!(rev5.get(), 5);
    assert_eq!(reply.reply_to_comment_id, Some(comment.comment_id));

    // Restart persistence + pagination check.
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let R::GroupTaskDetail {
        task: loaded,
        comments,
        has_more_comments,
    } = c.query(Q::GetGroupTask {
        task_id: task.task_id.clone(),
        comment_limit: Some(1),
        comment_offset: Some(0),
    })?
    else {
        return Err("detail".into());
    };
    assert_eq!(loaded.rev.get(), 5);
    assert_eq!(loaded.comment_count, 2);
    assert_eq!(comments.len(), 1);
    assert!(has_more_comments);

    // Delete with stale rev fails, valid rev succeeds.
    assert_eq!(
        c.call(C::DeleteGroupTask {
            task_id: task.task_id.clone(),
            expected_rev: 4.into(),
        })?,
        Err(ErrorCode::Conflict)
    );
    c.cmd(C::DeleteGroupTask {
        task_id: task.task_id.clone(),
        expected_rev: 5.into(),
    })?;
    assert_eq!(
        c.ask(Q::GetGroupTask {
            task_id: task.task_id,
            comment_limit: None,
            comment_offset: None,
        })?,
        Err(ErrorCode::NotFound)
    );
    d.stop()
}

#[test]
fn w32b1_group_task_live_enrichment_quota_cascades_and_upgrade_probe() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (group_id, members) = make_group(&mut c)?;
    let A::SessionCreated { session } = c.cmd(C::CreateSession {
        target: SessionTarget::GroupChat {
            group_id: group_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        title: Some("Quota chat".into()),
        is_instant: false,
    })?
    else {
        return Err("session".into());
    };
    let sid = session.session_id;

    // Trigger an offline turn, link task to the active turn, verify read-only live started_at_ms.
    let mut p = d.client()?;
    p.sub("live", timeline(&sid), None)?;
    let turn_id = c.chat(&sid, "live check")?.remove(0);
    let A::GroupTaskSaved { task: live_task } = c.cmd(C::CreateGroupTask {
        group_id: group_id.clone(),
        session_id: Some(sid.clone()),
        title: "Track active turn".into(),
        done_means: String::new(),
        status: GroupTaskStatus::InProgress,
        priority: GroupTaskPriority::High,
        owner_bot_id: Some(members[0].clone()),
        linked_turn_id: Some(turn_id),
        linked_rel_paths: vec![],
    })?
    else {
        return Err("live_task".into());
    };
    let R::GroupTaskDetail { task: during, .. } = c.query(Q::GetGroupTask {
        task_id: live_task.task_id.clone(),
        comment_limit: None,
        comment_offset: None,
    })?
    else {
        return Err("during".into());
    };
    assert!(during.started_at_ms.is_some());
    // Wait for all turns of that wave to complete via stream events.
    let mut seq = 1u64;
    for _ in 0..2 {
        let evs = p.turn("live", seq)?;
        seq += evs.len() as u64;
    }
    assert!(!c.load(&sid)?.summary.is_running);
    let R::GroupTaskDetail { task: after, .. } = c.query(Q::GetGroupTask {
        task_id: live_task.task_id.clone(),
        comment_limit: None,
        comment_offset: None,
    })?
    else {
        return Err("after".into());
    };
    assert_eq!(after.started_at_ms, None);
    assert_eq!(after.active_tool_summary, None);

    // DeleteSession unlinks session_id/linked_turn_id without deleting the group task.
    c.cmd(C::DeleteSession {
        session_id: sid.clone(),
    })?;
    let R::GroupTaskDetail { task: unlinked, .. } = c.query(Q::GetGroupTask {
        task_id: live_task.task_id.clone(),
        comment_limit: None,
        comment_offset: None,
    })?
    else {
        return Err("unlinked".into());
    };
    assert_eq!(unlinked.session_id, None);
    assert_eq!(unlinked.linked_turn_id, None);

    // Fill active quota to 128; 129th active fails with QuotaExhausted, Done task still allowed.
    for i in 1..128 {
        c.cmd(C::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: None,
            title: format!("Active task {i}"),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec![],
        })?;
    }
    assert_eq!(
        c.call(C::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: None,
            title: "Overflow active".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec![],
        })?,
        Err(ErrorCode::QuotaExhausted)
    );
    let A::GroupTaskSaved { task: done_task } = c.cmd(C::CreateGroupTask {
        group_id: group_id.clone(),
        session_id: None,
        title: "Closed allowed".into(),
        done_means: String::new(),
        status: GroupTaskStatus::Done,
        priority: GroupTaskPriority::Low,
        owner_bot_id: None,
        linked_turn_id: None,
        linked_rel_paths: vec![],
    })?
    else {
        return Err("done_task".into());
    };
    assert_eq!(
        c.call(C::UpdateGroupTask {
            task_id: done_task.task_id,
            expected_rev: 1.into(),
            title: None,
            done_means: None,
            status: Some(GroupTaskStatus::Planned),
            priority: None,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: None,
            force_reason: None,
            host_approval_receipt_id: None,
        })?,
        Err(ErrorCode::QuotaExhausted)
    );

    // DeleteGroup cascades and removes all group_tasks.
    c.cmd(C::DeleteGroup {
        group_id: group_id.clone(),
    })?;
    let R::GroupTaskList {
        tasks, total_count, ..
    } = c.query(Q::ListGroupTasks {
        group_id: Some(group_id),
        session_id: None,
        include_closed: true,
        limit: None,
        offset: None,
    })?
    else {
        return Err("list".into());
    };
    assert!(tasks.is_empty());
    assert_eq!(total_count.get(), 0);
    d.stop()?;

    // Verify hot-upgrade VACUUM INTO + trusted_schema=OFF probe on all 7 new tables.
    let db_path = h.path().join(".hexagon/v2/db/main.sqlite");
    let conn = rusqlite::Connection::open(&db_path)?;
    conn.execute_batch(
        "DROP TABLE group_task_comments;
         DROP TABLE group_tasks;
         DROP TABLE session_history_fts;
         DROP TABLE session_history_docs;
         DROP TABLE history_search_meta;
         DROP TABLE session_forks;
         DROP TABLE session_turn_retries;",
    )?;
    drop(conn);
    let d = Daemon::launch(h.path(), false)?;
    d.stop()?;
    let conn = rusqlite::Connection::open(&db_path)?;
    for table in [
        "group_tasks",
        "group_task_comments",
        "session_history_docs",
        "session_history_fts",
        "history_search_meta",
        "session_forks",
        "session_turn_retries",
    ] {
        assert!(conn.table_exists(None, table)?, "missing table {table}");
    }
    Ok(())
}
