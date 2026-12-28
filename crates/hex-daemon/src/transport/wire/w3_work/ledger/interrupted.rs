use super::*;
use crate::{
    auth::AppKey,
    transport::{Client, Request, serve_host},
};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
static DRIFT: Mutex<Option<(String, usize, Vec<PathBuf>)>> = Mutex::new(None);
pub(super) fn at(root: &Root, index: usize) -> Result<()> {
    let mut guard = DRIFT.lock().map_err(|_| Error::Stopped)?;
    if guard
        .as_ref()
        .is_some_and(|(dir, i, _)| *dir == root.directory && *i == index)
        && let Some((_, _, paths)) = guard.take()
    {
        for path in paths {
            fs::write(path, "manual")?;
        }
    }
    Ok(())
}

fn launch(
    root: &Path,
    provider: Option<Vec<u8>>,
) -> Test<(Client, thread::JoinHandle<Result<()>>)> {
    let socket = root.join("daemon.sock");
    let root = root.to_owned();
    let host = thread::spawn(move || {
        if let Some(bytes) = provider {
            crate::transport::serve_live(&root, [42; 32], Some(&bytes))
        } else {
            serve_host(
                &root,
                [42; 32],
                HostServices::default().with_turn_edit(|req| {
                    Ok(["a", "b"]
                        .into_iter()
                        .map(|name| req.approve(name.into(), sha("old"), "new".into(), sha("new")))
                        .collect())
                }),
            )
        }
    });
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        match Client::connect(&socket, &AppKey::new([42; 32])) {
            Ok(c) => return Ok((c, host)),
            Err(_) if Instant::now() < until => thread::yield_now(),
            Err(e) => return Err(e.into()),
        }
    }
}
fn cmd(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh().into(),
        command,
    }
}
fn query(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh().into(),
        query,
    }
}

#[test]
fn early_batch_drift_never_publishes() -> Test {
    race(0, true, false)?;
    race(0, false, false)
}
#[test]
fn late_batch_drift_compensates_and_reconciles() -> Test {
    race(1, true, false)?;
    race(1, false, false)
}

#[test]
fn batch_drift_prevents_unverified_compensation() -> Test {
    race(1, true, true)?;
    race(1, false, true)
}

fn race(index: usize, undo: bool, both: bool) -> Test {
    static GATE: Mutex<()> = Mutex::new(());
    let _lock = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let h = tempfile::tempdir_in("/tmp")?;
    let run = h.path().join("run");
    let work = h.path().canonicalize()?.join("work");
    fs::create_dir(&work)?;
    let a = work.join("a");
    let b = work.join("b");
    fs::write(&a, "old")?;
    fs::write(&b, "old")?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh());
    let provider = serde_json::json!([{"id":backend_id,"model":"demo-chat","api":"chat","address":listener.local_addr()?,"composer":true}]);
    let (mut c, host) = launch(&run, Some(serde_json::to_vec(&provider)?))?;
    let ServerFrame::QueryResult {
        result: R::FallbackChainList { mut chains },
        ..
    } = c.ping(query(Q::ListFallbackChains))?
    else {
        return Err("chains".into());
    };
    let slot = FallbackSlot {
        backend_id,
        model_id: "demo-chat".into(),
        effort: None,
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    assert!(matches!(
        c.ping(cmd(C::UpsertFallbackChain {
            chain_id: Some(chains.remove(0).chain_id),
            name: "Online".into(),
            shared: true,
            slots: vec![slot]
        }))?,
        ServerFrame::CommandAck { .. }
    ));
    let bind = cmd(C::BindWorkspacePath {
        raw_path: work.to_str().ok_or("work")?.into(),
    });
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(bind.clone())?
    else {
        return Err("bind".into());
    };
    let ServerFrame::QueryResult {
        result: R::BotList { mut bots },
        ..
    } = c.ping(query(Q::ListBots))?
    else {
        return Err("list".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bots.remove(0).bot_id,
        },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("session".into());
    };
    let id = session.session_id.clone();
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd(C::SendMessage {
        retire_queued_item_id: None,
        session_id: id.clone(),
        text: "edit".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("turn".into());
    };
    let turn = dispatched_turn_ids.remove(0);
    let until = Instant::now() + Duration::from_secs(4);
    use std::io::{Read, Write};
    listener.set_nonblocking(true)?;
    let mut io = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < until => thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e.into()),
        }
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 8192 {
        let mut b = [0];
        io.read_exact(&mut b)?;
        header.push(b[0]);
    }
    let n = String::from_utf8(header)?
        .to_lowercase()
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse::<usize>()?;
    assert!(n <= MAX_FRAME);
    io.read_exact(&mut vec![0; n])?;
    io.write_all(br#"HTTP/1.1 200 OK
Content-Type: text/event-stream
Connection: close

data: {"choices":[{"index":0,"delta":{"content":"<proposed_plan>\nUpdate\n1. change\n</proposed_plan>"}}]}

data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

data: {"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":4}}

data: [DONE]

"#)?;
    drop(io);
    let plan = loop {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { mut snapshot },
            ..
        } = c.ping(query(Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        }))?
        else {
            return Err("snapshot".into());
        };
        if !snapshot.summary.is_running
            && let Some(plan) = snapshot.proposed_plans.pop()
        {
            break plan;
        }
        if Instant::now() >= until {
            return Err("turn not closed".into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    c.request(&Request::Shutdown)?;
    host.join().map_err(|_| "live")??;
    let (mut c, host) = launch(&run, None)?;
    c.ping(bind.clone())?;
    let review = cmd(C::ReviewProposedPlan {
        session_id: id.clone(),
        plan_id: plan.plan_id,
        approved: true,
        revision_note: None,
        transition_to_mode: None,
        host_approval_receipt_id: None,
    });
    let revert = cmd(C::RevertTurnCheckpoint {
        session_id: id.clone(),
        turn_id: turn.clone(),
    });
    let op = if undo {
        assert!(matches!(
            c.ping(review)?,
            ServerFrame::CommandAck {
                result: A::ProposedPlanReviewed { .. },
                ..
            }
        ));
        revert.clone()
    } else {
        review
    };
    let original = a.metadata()?.ino();
    *DRIFT.lock().map_err(|_| "drift")? = Some((
        workspace::fingerprint(&work)?,
        index,
        if both {
            vec![a.clone(), b.clone()]
        } else {
            vec![b.clone()]
        },
    ));
    let outcome = c.ping(op)?;
    c.request(&Request::Shutdown)?;
    host.join().map_err(|_| "host")??;
    let (mut c, host) = launch(&run, None)?;
    c.ping(bind)?;
    let diff = c.ping(query(Q::GetTurnDiff {
        session_id: id,
        turn_id: Some(turn),
    }))?;
    let retry = c.ping(revert)?;
    c.request(&Request::Shutdown)?;
    host.join().map_err(|_| "host")??;
    if both {
        assert!(
            matches!(outcome,ServerFrame::Error{ref error,..} if error.code==ErrorCode::UnknownSideEffectInFlight),
            "{outcome:?}"
        );
        assert!(matches!(diff,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict));
        assert!(
            matches!(retry,ServerFrame::Error{error,..} if error.code==ErrorCode::UnknownSideEffectInFlight)
        );
        assert_eq!(fs::read_to_string(&a)?, "manual");
        assert_eq!(fs::read_to_string(&b)?, "manual");
        return Ok(());
    }
    assert!(
        matches!(outcome,ServerFrame::Error{ref error,..} if error.code==ErrorCode::Conflict),
        "{outcome:?}"
    );
    assert_eq!(fs::read_to_string(&a)?, if undo { "new" } else { "old" });
    assert_eq!(fs::read_to_string(&b)?, "manual");
    assert_eq!(a.metadata()?.ino() == original, index == 0);
    assert!(
        matches!(diff,ServerFrame::QueryResult{result:R::TurnDiff{ref diff},..} if !diff.checkpoint_available && diff.files.len()==if undo{2}else{0}),
        "{diff:?}"
    );
    assert!(matches!(retry,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict));
    assert_eq!(fs::read_to_string(&b)?, "manual");
    let db = Connection::open(h.path().join("db/main.sqlite"))?;
    let n:u32=db.query_row("SELECT count(*) FROM effects e JOIN w3_edits w ON e.id=w.action WHERE e.status='Committed'",[],|r|r.get(0))?;
    assert_eq!(n, if undo { 2 } else { 0 });
    if undo {
        let action = db.query_row("SELECT action FROM w3_edits WHERE path='a'", [], |r| {
            r.get::<_, Uuid>(0)
        })?;
        let publication = EditPublication::get(&db, &action)?;
        assert!(publication.after == files::version(&a.metadata()?));
    }
    Ok(())
}
