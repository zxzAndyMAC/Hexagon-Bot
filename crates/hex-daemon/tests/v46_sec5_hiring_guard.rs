#![forbid(unsafe_code)]
//! INV-V46-SEC5-04. Real daemon RPCs on a synthetic store, with no account or external route.
use hex_daemon::{
    auth::AppKey,
    hiring::HIRING_SESSION_TTL_MS,
    transport::{Client, Request, serve_live},
};
use hex_protocol::{
    BackendId, ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode,
    HiringCancelReason, HiringSessionView, QueryRequest, QueryResponse, ServerFrame,
};
use rusqlite::Connection;
use std::{
    fs, io,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [46; 32];

struct Daemon(Client, Option<thread::JoinHandle<hex_daemon::Result<()>>>);

impl Daemon {
    fn start(root: &Path, routes: serde_json::Value) -> Test<Self> {
        let run = root.join("run");
        fs::create_dir_all(&run)?;
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
        let socket = run.join("daemon.sock");
        let data = serde_json::to_vec(&routes)?;
        let task = thread::spawn(move || serve_live(&run, KEY, Some(&data)));
        let until = Instant::now() + Duration::from_secs(6);
        loop {
            match Client::connect(&socket, &AppKey::new(KEY)) {
                Ok(c) => return Ok(Self(c, Some(task))),
                Err(_) if Instant::now() < until && !task.is_finished() => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(err) => return Err(err.into()),
            }
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.request(&Request::Shutdown);
        if let Some(task) = self.1.take() {
            let _ = task.join();
        }
    }
}

fn request(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: Uuid::now_v7().to_string().into(),
        command,
    }
}

fn start(role: &str, preferred_backend_id: Option<BackendId>) -> ClientFrame {
    request(C::StartHiringSession {
        role_intent: role.into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id,
    })
}

fn active(client: &mut Client) -> Test<Option<Box<HiringSessionView>>> {
    match client.ping(ClientFrame::Query {
        request_id: Uuid::now_v7().to_string().into(),
        query: QueryRequest::GetActiveHiringSession,
    })? {
        ServerFrame::QueryResult {
            result: QueryResponse::ActiveHiringSession { session },
            ..
        } => Ok(session),
        _ => Err("missing active session response".into()),
    }
}

#[test]
fn inv_v46_sec5_04_existing_interview_blocks_http_after_route_validation() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("v2");
    let old = {
        let mut d = Daemon::start(&root, serde_json::json!([]))?;
        let ServerFrame::CommandAck {
            result: A::HiringSessionUpdated { session },
            ..
        } = d.0.ping(start("Rust maintainer", None))?
        else {
            return Err("missing initial candidate".into());
        };
        assert!(session.current_candidate.is_some());
        assert_eq!(
            session.expires_at_ms.get() - session.created_at_ms.get(),
            HIRING_SESSION_TTL_MS
        );
        session
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let id = Uuid::now_v7();
    let mut d = Daemon::start(
        &root,
        serde_json::json!([{
            "id":id, "model":"guard-test", "api":"chat", "address":listener.local_addr()?, "composer":true
        }]),
    )?;
    let db = Connection::open(root.join("db/main.sqlite"))?;
    let expired = Uuid::now_v7().to_string();
    db.execute(
        "INSERT INTO hiring_sessions(hiring_id,state,role_intent,prestudy_status_json,
            created_at_ms,updated_at_ms,expires_at_ms)
         SELECT ?1,'drafting','expired',prestudy_status_json,0,0,0 FROM hiring_sessions
         WHERE hiring_id=?2",
        rusqlite::params![expired, old.hiring_id.as_str()],
    )?;
    for (role, pref, expected) in [
        (" ", None, ErrorCode::ValidationFailed),
        (
            "New role",
            Some(BackendId::new(Uuid::now_v7().to_string())),
            ErrorCode::BackendUnavailable,
        ),
        (
            "New role",
            Some(BackendId::new(id.to_string())),
            ErrorCode::Conflict,
        ),
        ("New role", None, ErrorCode::Conflict),
    ] {
        let ServerFrame::Error { error, .. } = d.0.ping(start(role, pref))? else {
            return Err("unexpected second hire".into());
        };
        assert_eq!(error.code, expected);
        let stale: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM hiring_sessions WHERE hiring_id=?)",
            [&expired],
            |r| r.get(0),
        )?;
        assert_eq!(stale, expected != ErrorCode::Conflict);
        assert_eq!(active(&mut d.0)?.as_deref(), Some(old.as_ref()));
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }
    Ok(())
}

#[test]
fn inv_v46_sec5_04_concurrent_start_cancel_and_expired_replacement() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("v2");
    let mut d = Daemon::start(&root, serde_json::json!([]))?;
    let mut other = Client::connect(&root.join("run/daemon.sock"), &AppKey::new(KEY))?;
    let gate = Barrier::new(2);
    let (a, b) = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            gate.wait();
            other.ping(start("Writer", None))
        });
        gate.wait();
        (d.0.ping(start("Designer", None)), worker.join())
    });
    let replies = [a?, b.map_err(|_| "concurrent start panicked")??];
    assert_eq!(
        replies
            .iter()
            .filter(|f| matches!(
                f,
                ServerFrame::CommandAck {
                    result: A::HiringSessionUpdated { .. },
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(
        replies
            .iter()
            .filter(|f| matches!(f,
                ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
            ))
            .count(),
        1
    );
    let db = Connection::open(root.join("db/main.sqlite"))?;
    let counts = || {
        db.query_row(
        "SELECT (SELECT count(*) FROM hiring_sessions), (SELECT count(*) FROM hiring_candidates)",
        [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )
    };
    assert_eq!(counts()?, (1, 1));
    let winner = active(&mut d.0)?.ok_or("missing winner")?;
    assert!(matches!(
        d.0.ping(request(C::CancelHiringSession {
            hiring_id: winner.hiring_id,
            reason: HiringCancelReason::UserCancelled,
        }))?,
        ServerFrame::CommandAck {
            result: A::HiringSessionClosed { .. },
            ..
        }
    ));
    assert_eq!(counts()?, (0, 0));
    let ServerFrame::CommandAck {
        result: A::HiringSessionUpdated { session },
        ..
    } = d.0.ping(start("Second role", None))?
    else {
        return Err("cancel did not release the draft".into());
    };
    let old_topic = serde_json::to_string(&hex_protocol::StreamTopic::Hiring {
        hiring_id: session.hiring_id.clone(),
    })?;
    let logs = || {
        db.query_row(
            "SELECT count(*) FROM wire_log WHERE topic=?",
            [&old_topic],
            |r| r.get::<_, i64>(0),
        )
    };
    assert!(logs()? > 0);
    db.execute(
        "UPDATE hiring_sessions SET expires_at_ms=0 WHERE hiring_id=?",
        [session.hiring_id.as_str()],
    )?;
    assert!(active(&mut d.0)?.is_none());
    let ServerFrame::CommandAck {
        result: A::HiringSessionUpdated { session: fresh },
        ..
    } = d.0.ping(start("Fresh role", None))?
    else {
        return Err("expired draft blocked a new role".into());
    };
    assert_ne!(fresh.hiring_id, session.hiring_id);
    assert_eq!(logs()?, 0);
    assert_eq!(counts()?, (1, 1));
    assert_eq!(active(&mut d.0)?.as_deref(), Some(fresh.as_ref()));
    Ok(())
}

#[test]
fn inv_v417_sec3_cancel_closes_hiring_stream() -> Test {
    use hex_protocol::{SafeU64, StreamTopic};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("v2");
    let mut d = Daemon::start(&root, serde_json::json!([]))?;
    let c = &mut d.0;
    let ServerFrame::CommandAck {
        result: A::HiringSessionUpdated { session },
        ..
    } = c.ping(start("Designer", None))?
    else {
        return Err("start".into());
    };
    let hiring_id = session.hiring_id;
    let sub = |since_seq| ClientFrame::Subscribe {
        subscription_id: Uuid::now_v7().to_string().into(),
        topic: StreamTopic::Hiring {
            hiring_id: hiring_id.clone(),
        },
        since_seq,
    };
    let ServerFrame::ResyncRequired {
        current_head_seq, ..
    } = c.ping(sub(Some(SafeU64::MAX)))?
    else {
        return Err("live hiring gap must resync".into());
    };
    assert!(current_head_seq.get() > 0);
    assert!(
        matches!(c.ping(sub(Some(SafeU64::new(current_head_seq.get()-1)?)))?,
        ServerFrame::StreamEvent { seq, .. } if seq == current_head_seq)
    );
    assert!(matches!(
        c.ping(request(C::CancelHiringSession {
            hiring_id: hiring_id.clone(),
            reason: HiringCancelReason::UserCancelled,
        }))?,
        ServerFrame::CommandAck {
            result: A::HiringSessionClosed { .. },
            ..
        }
    ));
    // Two requests on the same socket fence the delete notification and pump.
    for _ in 0..2 {
        let frame = c.ping(ClientFrame::Query {
            request_id: Uuid::now_v7().to_string().into(),
            query: QueryRequest::GetActiveHiringSession,
        })?;
        assert!(
            matches!(
                frame,
                ServerFrame::QueryResult {
                    result: QueryResponse::ActiveHiringSession { session: None },
                    ..
                }
            ),
            "{frame:?}"
        );
    }
    assert!(
        matches!(c.ping(sub(None))?, ServerFrame::Error { error, .. } if error.code == ErrorCode::NotFound)
    );
    Ok(())
}
