use super::*;
use crate::platform::{
    Agent,
    probe_cache::{InferenceLease, InferenceTarget},
};
use std::sync::{Arc, mpsc};

pub(super) type Staged = Arc<dyn Fn(&Connection) -> Result<()> + Send + Sync>;

fn fixture(root: &std::path::Path, group: bool) -> Result<(Runtime, Workers, Vec<Active>)> {
    let rt = Runtime {
        store: Store::open(root)?,
        ledger: crate::telemetry_store::Telemetry::open(root)?,
        providers: Default::default(),
        changes: Default::default(),
        spool: None,
    };
    let turns = rt.store.db.write(move |db| {
        let mut bot = Bot::all(db)?.remove(0);
        let lead = bot.bot_id.clone();
        let mut ids = vec![lead.clone()];
        let group_id = GroupId::new(fresh());
        let target = if group {
            bot.bot_id = BotId::new(fresh());
            bot.save(db)?;
            ids.push(bot.bot_id.clone());
            Group {
                group_id: group_id.clone(),
                display_name: "wave".into(),
                color_token: "teal".into(),
                member_bot_ids: ids.clone(),
                policy: GroupPolicy {
                    routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
                    max_bot_hops: 2,
                },
                avatar: None,
                created_at_ms: now()?,
                updated_at_ms: now()?,
            }
            .save(db)?;
            SessionTarget::GroupChat {
                group_id: group_id.clone(),
            }
        } else {
            SessionTarget::DirectBot {
                bot_id: lead.clone(),
            }
        };
        let s = sessions::create(db, target, WorkspaceScope::Unbound, None)?;
        let sid: Uuid = parse(s.session_id.as_str())?;
        let chain: Uuid = parse(bot.fallback_chain_id.as_str())?;
        db.execute("INSERT OR IGNORE INTO fallback_chains VALUES(?)", [chain])?;
        let mut turns = vec![];
        for id in ids {
            let bid: Uuid = parse(id.as_str())?;
            db.execute("INSERT OR IGNORE INTO bots VALUES(?,?)", [bid, chain])?;
            db.execute(
                "INSERT OR IGNORE INTO sessions VALUES(?, 'bot', ?, NULL)",
                [sid, bid],
            )?;
            let tid = Uuid::now_v7();
            db.execute("INSERT INTO turns VALUES(?,?,?,1,'live')", [tid, sid, bid])?;
            let turn_id = TurnId::new(tid.to_string());
            let a = Active {
                session_id: s.session_id.clone(),
                turn_id: turn_id.clone(),
                sent_effort: None,
                online: true,
                summary: TurnSummary {
                    turn_id,
                    bot_id: id,
                    attempt_epoch: safe(1)?,
                    backend_id: BackendId::new(fresh()),
                    model_id: "fixture".into(),
                    state: TurnState::Streaming,
                    started_at_ms: now()?,
                    finished_at_ms: None,
                },
            };
            a.save(db)?;
            turns.push(a);
        }
        if group {
            let tid = turns[0].turn_id.clone();
            CoordinatorWaveState {
                session: s.session_id,
                group: group_id,
                lead,
                generation: None,
                wave_id: tid.clone(),
                lead_turn: tid,
                source: None,
                round: 1,
                delegated: 1,
                batch: vec![group_tasks::PendingDelegation {
                    bot: turns[1].summary.bot_id.clone(),
                    bot_rev: safe(1)?,
                    task: GroupTaskId::new(fresh()),
                    instruction: "check".into(),
                    turn: Some(turns[1].turn_id.clone()),
                    result: None,
                }],
                interrupted: vec![],
                job: None,
                halted: false,
            }
            .save(db)?;
        }
        Ok(turns)
    })?;
    let mut workers = Workers::default();
    for a in &turns {
        workers.entries.insert(
            a.turn_id.clone(),
            WorkerEntry {
                control: Control::default(),
                session_id: a.session_id.clone(),
                unknown_side_effect: Default::default(),
                handle: thread::spawn(|| {}),
            },
        );
    }
    Ok((rt, workers, turns))
}

fn count(db: &Connection, sql: &str) -> Result<i64> {
    Ok(db.query_row(sql, [], |r| r.get(0))?)
}
fn sensitive(db: &Connection) -> Result<[i64; 3]> {
    Ok([
        count(
            db,
            "SELECT count(*) FROM wire_timeline WHERE body LIKE '%revokemarker%'",
        )?,
        count(
            db,
            "SELECT count(*) FROM wire_records WHERE kind='AssistantFullText'",
        )?,
        count(
            db,
            "SELECT count(*) FROM session_history_fts WHERE session_history_fts MATCH 'revokemarker'",
        )?,
    ])
}

#[test]
fn v415_revoke_before_commit() -> Result<()> {
    for group in [false, true] {
        for reason in ["token", "channel", "redaction"] {
            let tmp = tempfile::tempdir()?;
            let (rt, mut workers, turns) = fixture(tmp.path(), group)?;
            let channel = TurnCancel::default();
            let control = workers.entries[&turns.last().ok_or(Error::Invalid)?.turn_id]
                .control
                .clone();
            let token = control.token.lock().map_err(|_| Error::Stopped)?.clone();
            let target = InferenceTarget {
                agent: Agent::Codex,
                backend: fresh(),
                model: fresh(),
                session: fresh(),
                subject: fresh(),
                request: fresh(),
                protocol: agent::live::NativeProtocol::CodexAppServer,
                mode: core::SessionPermissionMode::ReadOnlyPlan,
                binary: core::sha256(b"fixture"),
                installation: fresh(),
                root: (1, 1),
            };
            control.bind_channel(InferenceLease::new(
                &target,
                Instant::now() + Duration::from_secs(60),
                channel.clone(),
            ))?;
            for a in &turns {
                let c = &workers.entries[&a.turn_id].control;
                let text = if group && a.turn_id == turns[0].turn_id {
                    "valid reply".into()
                } else {
                    format!("revokemarker {}", "word ".repeat(8500))
                };
                c.partial.lock().map_err(|_| Error::Stopped)?.visible = Some((
                    project::VisibleOutput::fixture(&text, b""),
                    SafeU64::ZERO,
                    safe(1)?,
                    c.token.lock().map_err(|_| Error::Stopped)?.clone(),
                ));
            }
            let (ready, rx) = mpsc::sync_channel(1);
            let (done, resume) = mpsc::sync_channel(1);
            let resume = std::sync::Mutex::new(resume);
            let a = &turns[0];
            workers
                .entries
                .get_mut(&a.turn_id)
                .ok_or(Error::Invalid)?
                .control
                .staged = Some(Arc::new(move |db| {
                if sensitive(db)? == [1; 3] {
                    ready.send(()).map_err(|_| Error::Stopped)?;
                    resume
                        .lock()
                        .map_err(|_| Error::Stopped)?
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| Error::Stopped)?;
                }
                Ok(())
            }));
            let revoke = thread::spawn(move || -> Result<()> {
                rx.recv_timeout(Duration::from_secs(5))
                    .map_err(|_| Error::Stopped)?;
                match reason {
                    "token" => token.revoke_output(),
                    "channel" => channel.cancel(),
                    _ => control.block_partial(&token),
                }
                done.send(()).map_err(|_| Error::Stopped)
            });
            workers.cancel(&rt, &a.session_id, &a.turn_id)?;
            revoke.join().map_err(|_| Error::Stopped)??;
            let db = Connection::open(rt.store.db.db_path())?;
            assert_eq!(sensitive(&db)?, [0; 3], "{group} {reason}");
            assert_eq!(
                count(
                    &db,
                    "SELECT count(*) FROM wire_timeline WHERE body LIKE '%valid reply%'"
                )?,
                i64::from(group)
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.kind')='turn_cancelled'"
                )?,
                1 + i64::from(group)
            );
        }
    }
    Ok(())
}

#[test]
fn v415_ack_before_consumer_cancel() -> Result<()> {
    for order in ["first", "late", "none", "eof", "blocked"] {
        let tmp = tempfile::tempdir()?;
        let (rt, mut workers, turns) = fixture(tmp.path(), false)?;
        let a = &turns[0];
        let control = &workers.entries[&a.turn_id].control;
        let mb = control.steer();
        let text = format!("ackmarker {}", "word ".repeat(100));
        let (_, waiter) = mb.enqueue(text.clone(), "ackmarker".into(), true)?;
        let id = mb.pop_next().ok_or(Error::Invalid)?.steer_id;
        if order == "late" {
            control.cancel();
        }
        if order != "none" {
            let secret: &[u8] = if order == "blocked" {
                b"ackmarker"
            } else {
                &[]
            };
            mb.confirm(&id, &core::SecretRedactor::new(), secret);
        }
        if order == "eof" {
            mb.flush_confirmed(&rt, a, control, None)?;
            mb.confirm(&id, &core::SecretRedactor::new(), &[]);
            mb.flush_confirmed(&rt, a, control, None)?;
        }
        workers.cancel(&rt, &a.session_id, &a.turn_id)?;
        let expected = i64::from(matches!(order, "first" | "eof"));
        let waiter = waiter.ok_or(Error::Stopped)?;
        assert_eq!(
            waiter.try_recv().ok(),
            Some(match order {
                "first" | "eof" => SteerDisposition::Injected,
                "blocked" => SteerDisposition::Unknown,
                _ => SteerDisposition::InterruptedForRequeue,
            })
        );
        assert!(waiter.try_recv().is_err());
        drop(workers);
        drop(rt);
        let reopened = Store::open(tmp.path())?;
        let db = Connection::open(reopened.db.db_path())?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM wire_timeline WHERE json_extract(body,'$.kind.text')=?",
                [&text],
                |r| r.get::<_, i64>(0)
            )?,
            expected
        );
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM session_history_fts WHERE session_history_fts MATCH 'ackmarker'"
            )?,
            expected
        );
        assert_eq!(
            count(
                &db,
                "SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.kind')='turn_steered'"
            )?,
            expected
        );
    }
    Ok(())
}

#[test]
fn v415_group_retry_skips_interrupted_effect_owner() -> Result<()> {
    use crate::transport::wire::session_ops::retry::plan_retry;
    for status in [
        ToolExecutionStatus::Committed,
        ToolExecutionStatus::OutcomeUnknown,
    ] {
        let tmp = tempfile::tempdir()?;
        let (rt, mut workers, turns) = fixture(tmp.path(), true)?;
        let a = &turns[0];
        let sid = a.session_id.clone();
        let root = sid.clone();
        rt.store.db.write(move |db| {
            let mut s = SessionSummary::get(db, &root)?;
            sessions::append(
                db,
                &mut s,
                TimelineEntryKind::UserMessage {
                    text: "edit".into(),
                    attachments: vec![],
                    mentions: vec![],
                    reply_to: None,
                    steered_turn_id: None,
                },
            )?;
            Ok(())
        })?;
        for t in &turns {
            let c = &workers.entries[&t.turn_id].control;
            c.partial.lock().map_err(|_| Error::Stopped)?.visible = Some((
                project::VisibleOutput::fixture("partial", b""),
                safe(1)?,
                safe(1)?,
                c.token.lock().map_err(|_| Error::Stopped)?.clone(),
            ));
        }
        workers.cancel(&rt, &sid, &a.turn_id)?;
        let owner = a.turn_id.clone();
        let active = a.clone();
        let bots = rt.store.db.write(move |db| {
            // A reloaded interrupted entry may itself carry the irreversible receipt.
            let receipt = ToolReceiptSummary {
                call_id: "patch".into(), tool_name: "apply_patch".into(), status,
                tier: ToolExecutionTier::WriteOrCommandCard, summary: "patch".into(),
                digest: None, affected_target: None, payload: None,
            };
            let changed = db.execute(
                "UPDATE wire_timeline SET body=json_insert(body,'$.kind.tool_receipts[0]',json(?))
                 WHERE json_extract(body,'$.kind.turn_id')=? AND json_extract(body,'$.kind.interrupted')=1",
                [json(&receipt)?, owner.to_string()],
            )?;
            assert_eq!(changed, 1);
            let legacy = plan_retry(db,&sid)?.retry_bots;
            // A read label cannot mask a command, an unknown outcome or an adjacent effect.
            let mut seed = 0x41704_u32;
            for i in 0..32 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let mut reads = vec![ToolReceiptSummary {
                    tier: ToolExecutionTier::ReadChip, tool_name: "read_file".into(),
                    status: ToolExecutionStatus::Committed, ..receipt.clone()
                }; 1 + (seed as usize % 15)];
                let index = (seed >> 16) as usize % reads.len();
                match i % 4 {
                    0 => reads[index] = receipt.clone(),
                    1 => reads[index].tool_name = "run_shell".into(),
                    2 => reads[index].status = ToolExecutionStatus::OutcomeUnknown,
                    _ => {}
                }
                db.execute("UPDATE wire_timeline SET body=json_set(body,'$.kind.tool_receipts',json(?))
                    WHERE json_extract(body,'$.kind.turn_id')=?", [json(&reads)?, owner.to_string()])?;
                let bots = plan_retry(db,&sid)?.retry_bots;
                if i % 4 == 3 {
                    assert_eq!(bots.len(),2);
                } else {
                    assert_eq!(bots,legacy);
                }
            }
            // No assistant projection or stream replay is required for a durable effect.
            db.execute("UPDATE wire_timeline SET body=json_set(body,'$.kind.tool_receipts',json('[]'))
                WHERE json_extract(body,'$.kind.turn_id')=?", [owner.as_str()])?;
            active.publish_effect(db, receipt.clone())?;
            active.publish_effect(db, receipt)?;
            assert_eq!(active.effects(db)?.len(), 1);
            db.execute("DELETE FROM wire_log WHERE json_extract(body,'$.delta.kind')='tool_event'", [])?;
            assert_eq!(plan_retry(db,&sid)?.retry_bots, legacy);
            Ok(legacy)
        })?;
        assert_eq!(bots, [turns[1].summary.bot_id.clone()]);
    }
    Ok(())
}

#[test]
fn inv_v415_sec4_01_04_06_two_boundaries_and_cancel() -> Result<()> {
    for revoke in [true, false] {
        let tmp = tempfile::tempdir()?;
        let (rt, mut workers, turns) = fixture(tmp.path(), false)?;
        let a = &turns[0];
        let c = &workers.entries[&a.turn_id].control;
        let token = c.token.lock().map_err(|_| Error::Stopped)?.clone();
        let mb = c.steer();
        for (text, command) in [("first", "steer one"), ("first\n\nsecond", "steer two")] {
            c.partial.lock().map_err(|_| Error::Stopped)?.visible = Some((
                project::VisibleOutput::fixture(text, b""),
                SafeU64::ZERO,
                safe(1)?,
                token.clone(),
            ));
            mb.enqueue(command.into(), command.into(), true)?;
            let id = mb.pop_next().ok_or(Error::Invalid)?.steer_id;
            mb.confirm(&id, &core::SecretRedactor::new(), &[]);
            if command == "steer one" {
                mb.flush_confirmed(&rt, a, c, None)?;
            }
        }
        if revoke {
            token.revoke_output();
        }
        workers.cancel(&rt, &a.session_id, &a.turn_id)?;
        let db = Connection::open(rt.store.db.db_path())?;
        let mut stmt =
            db.prepare("SELECT json_extract(body,'$.kind.text') FROM wire_timeline ORDER BY seq")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut expected = vec!["first", "steer one"];
        if !revoke {
            expected.push("second");
        }
        expected.push("steer two");
        assert_eq!(rows, expected);
    }
    Ok(())
}

#[test]
fn inv_v416_sec2_02_05_to_08_failure_publication_fence() -> Result<()> {
    for cause in [
        "timeout",
        "backend",
        "redaction",
        "output",
        "logout",
        "unknown",
    ] {
        let home = tempfile::tempdir()?;
        let (rt, _workers, mut active) = fixture(home.path(), false)?;
        let active = active.remove(0);
        let sid = active.session_id.clone();
        rt.store.db.write_transaction(move |tx| {
            let token = TurnCancel::default();
            let lease = TurnCancel::default();
            let unknown = std::sync::atomic::AtomicBool::new(false);
            let text = format!("revokemarker {}", "字".repeat(27414)) + "ok";
            assert_eq!(text.len(), 82257);
            let marker: &[u8] = if cause == "redaction" {
                b"revokemarker"
            } else {
                b""
            };
            let output = project::VisibleOutput::fixture(&text, marker);
            commit_failure(tx, output, &token, Some(&lease), &unknown, |db, output| {
                let wrote =
                    recover_failure_projection(db, &active, SafeU64::ZERO, vec![], None, output)?;
                if wrote {
                    assert_eq!(sensitive(db)?, [1, 1, 1]);
                    match cause {
                        "output" => token.revoke_output(),
                        "logout" => lease.cancel(),
                        "unknown" => unknown.store(true, std::sync::atomic::Ordering::Release),
                        _ => {}
                    }
                }
                Ok(())
            })
        })?;
        rt.store.db.call(move |db| {
            if matches!(cause,"timeout"|"backend") {
                assert_eq!(sensitive(db)?,[1,1,1]);
                let row = db.query_row("SELECT body FROM wire_timeline ORDER BY seq DESC LIMIT 1",[],|r| r.get::<_,String>(0))?;
                assert!(matches!(sessions::history_entry(db,&sid,row)?.kind,
                    TimelineEntryKind::AssistantMessage{interrupted:true,text,..} if text.len()==82257));
            } else {
                assert_eq!(sensitive(db)?,[0;3],"{cause}");
            }
            Ok(())
        })?;
    }
    Ok(())
}
