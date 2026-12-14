mod w2a;
use super::*;
use crate::monitor::{Action, Driver, Feed};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

fn snapshot(epoch: u32, count: u32) -> CuaGlobalSnapshot {
    CuaGlobalSnapshot {
        instance_epoch: epoch.into(),
        active_run_count: count,
        active_runs: (0..count)
            .map(|n| CuaRunSnapshot {
                cua_run_id: format!("run{n}").into(),
                session_id: "session".into(),
                host_id: ExecutionHostId::local(),
                target: CuaTarget::BuiltinBrowser {
                    target_id: "mock".into(),
                    url: "about:blank".into(),
                },
                state: CuaRunState::RunningBackground,
                status_summary: String::new(),
                decision_prompt: None,
                started_at_ms: 0.into(),
                updated_at_ms: 1.into(),
            })
            .collect(),
    }
}
fn global(id: &SubscriptionId, epoch: u32, seq: u32, count: u32) -> ServerFrame {
    ServerFrame::StreamEvent {
        subscription_id: id.clone(),
        daemon_instance_epoch: epoch.into(),
        seq: seq.into(),
        payload: StreamPayload::CuaGlobalStatus {
            snapshot: snapshot(epoch, count),
        },
    }
}

async fn pong(io: &mut UnixStream, epoch: u32) -> Test {
    let ClientFrame::Ping { seq } = read(io).await? else {
        return Err("missing Ping".into());
    };
    send(
        io,
        &ServerFrame::Pong {
            seq,
            protocol_version: PROTOCOL_VERSION,
            host: ExecutionHostId::local(),
            daemon_instance_epoch: epoch.into(),
        },
    )
    .await
}

async fn preview(io: &mut UnixStream, epoch: u32, count: u32) -> Test<SubscriptionId> {
    pong(io, epoch).await?;
    for (expected, result) in [
        (
            QueryRequest::CuaGlobalSnapshot,
            QueryResponse::CuaGlobalSnapshot {
                snapshot: snapshot(epoch, count),
            },
        ),
        (
            QueryRequest::ProtocolInfo,
            QueryResponse::ProtocolInfo {
                info: ProtocolVersionInfo::for_instance(epoch.into()),
                host: ExecutionHostId::local(),
            },
        ),
    ] {
        let ClientFrame::Query { request_id, query } = read(io).await? else {
            return Err("missing query".into());
        };
        assert_eq!(query, expected);
        send(io, &ServerFrame::QueryResult { request_id, result }).await?;
    }
    let ClientFrame::Subscribe {
        subscription_id,
        topic: StreamTopic::CuaGlobalStatus,
        since_seq: None,
    } = read(io).await?
    else {
        return Err("missing global stream".into());
    };
    assert_eq!(
        uuid::Uuid::parse_str(subscription_id.as_str())?.get_version_num(),
        7
    );
    Ok(subscription_id)
}

struct Watch {
    io: UnixStream,
    id: SubscriptionId,
    actions: UnboundedReceiver<Action>,
    task: tokio::task::JoinHandle<()>,
}

fn driver() -> (Driver, UnboundedReceiver<Action>) {
    let (tx, rx) = unbounded_channel();
    (
        Arc::new(move |action| {
            let _ = tx.send(action);
        }),
        rx,
    )
}

async fn watch(m: &Mock, preview_count: u32, first: u32) -> Test<Watch> {
    let (driver, actions) = driver();
    let (opened, server) =
        tokio::join!(async { Feed::open(m.peer.connect().await?).await }, async {
            let mut io = m.accept(true).await?;
            let id = preview(&mut io, 0, preview_count).await?;
            send(&mut io, &global(&id, 0, 17, first)).await?;
            Test::Ok((io, id))
        });
    let (io, id) = server?;
    let (epoch, feed) = opened.map_err(|e| format!("open {e:?}"))?;
    assert_eq!(epoch, m.peer.epoch);
    let task = tokio::spawn(feed.follow(m.peer.clone(), driver));
    Ok(Watch {
        io,
        id,
        actions,
        task,
    })
}

impl Watch {
    async fn event(&mut self, seq: u32, count: u32) -> Test {
        send(&mut self.io, &global(&self.id, 0, seq, count)).await
    }
    async fn next(&mut self) -> Test<Action> {
        timeout(wire::LIMIT, self.actions.recv())
            .await?
            .ok_or_else(|| "missing main-thread action".into())
    }
    async fn apply(&mut self, key: &Shortcut) -> Test {
        assert!(key.apply(self.next().await?).is_none());
        Ok(())
    }
    async fn ack(&mut self, seq: u32, registered: bool) -> Test<ServerFrame> {
        let id = format!("{}:{seq}", self.id);
        let request = read(&mut self.io).await?;
        assert_eq!(
            request,
            ClientFrame::Command {
                request_id: id.clone().into(),
                command: CommandRequest::AckCuaShortcutReady {
                    instance_epoch: 0.into(),
                    request_id: id.clone(),
                    registered
                }
            }
        );
        assert!(matches!(
            Lane::Command.validate(&request),
            Err(ProtocolError {
                code: ErrorCode::Unauthorized,
                ..
            })
        ));
        Ok(ServerFrame::CommandAck {
            request_id: id.clone().into(),
            result: CommandResponse::CuaShortcutAcked {
                instance_epoch: 0.into(),
                request_id: id,
                registered,
            },
        })
    }
    async fn quiet(&mut self) {
        assert!(
            timeout(Duration::from_millis(25), self.io.read_u8())
                .await
                .is_err()
        );
        assert!(self.actions.try_recv().is_err());
    }
}

#[tokio::test]
async fn atomic_first_event_and_interleaved_ack_on_same_socket() -> Test {
    let m = mock()?;
    let (tx, mut changes) = unbounded_channel();
    let key = Shortcut::mock(move |v| tx.send(v).is_ok());
    let mut w = watch(&m, 1, 0).await?;
    w.quiet().await;
    w.event(18, 1).await?;
    w.apply(&key).await?;
    assert_eq!(changes.try_recv(), Ok(true));
    let first = w.ack(18, true).await?;
    w.event(18, 1).await?;
    w.event(17, 0).await?;
    w.quiet().await;
    w.event(19, 2).await?;
    w.apply(&key).await?;
    let second = w.ack(19, true).await?;
    assert!(changes.try_recv().is_err());
    send(&mut w.io, &first).await?;
    w.event(20, 0).await?;
    w.apply(&key).await?;
    assert_eq!(changes.try_recv(), Ok(false));
    send(&mut w.io, &second).await?;
    w.quiet().await;
    assert!(key.bound().is_none());
    w.event(21, 1).await?;
    w.apply(&key).await?;
    assert_eq!(changes.try_recv(), Ok(true));
    let current = w.ack(21, true).await?;
    send(&mut w.io, &current).await?;
    send(&mut w.io, &current).await?;
    w.quiet().await;
    assert!(key.bound().is_some());
    m.peer.end(wire::End::Shutdown);
    w.apply(&key).await?;
    w.task.await?;
    assert_eq!(changes.try_recv(), Ok(false));
    assert!(w.actions.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn failed_registration_reports_false_and_only_host_request_id() -> Test {
    let m = mock()?;
    let mut w = watch(&m, 1, 1).await?;
    w.apply(&Shortcut::default()).await?;
    let ack = w.ack(17, false).await?;
    let Some(ServerFrame::Error {
        request_id: Some(id),
        subscription_id: None,
        error,
    }) = Shortcut::default().apply(w.next().await?)
    else {
        return Err("wrong warning route".into());
    };
    assert_eq!(error.code, ErrorCode::CuaUnsupported);
    assert_eq!(id.as_str(), format!("{}:17", w.id));
    assert!(matches!(w.next().await?, Action::Release(_)));
    send(&mut w.io, &ack).await?;
    w.quiet().await;
    m.peer.end(wire::End::Shutdown);
    w.task.await?;
    Ok(())
}

#[tokio::test]
async fn late_registration_cannot_rearm_and_release_failure_is_sticky() -> Test {
    let m = mock()?;
    let (tx, mut changes) = unbounded_channel();
    let key = Shortcut::mock(move |v| tx.send(v).is_ok() && v);
    let mut w = watch(&m, 0, 1).await?;
    let late = w.next().await?;
    w.event(18, 0).await?;
    w.apply(&key).await?;
    assert!(key.apply(late).is_none());
    assert!(changes.try_recv().is_err());
    w.quiet().await;
    w.event(19, 1).await?;
    w.apply(&key).await?;
    let _ = w.ack(19, true).await?;
    w.event(20, 0).await?;
    let failure = key.apply(w.next().await?);
    assert!(
        matches!(failure,Some(ServerFrame::Error{subscription_id:None,request_id:Some(id),error:ProtocolError{code:ErrorCode::CuaUnsupported,..}}) if id.as_str()==format!("{}:19",w.id))
    );
    assert!(key.bound().is_none());
    assert!(key.failed.load(Ordering::Acquire));
    w.event(21, 1).await?;
    w.apply(&key).await?;
    let _ = w.ack(21, false).await?;
    assert_eq!(changes.try_recv(), Ok(true));
    assert_eq!(changes.try_recv(), Ok(false));
    assert!(changes.try_recv().is_err());
    m.peer.end(wire::End::Shutdown);
    w.task.await?;
    Ok(())
}

#[tokio::test]
async fn mismatched_shortcut_ack_and_nested_epochs_retire_generation() -> Test {
    for n in 0..6 {
        let m = mock()?;
        let mut w = watch(&m, 1, 1).await?;
        let key = Shortcut::mock(|_| true);
        w.apply(&key).await?;
        let mut ack = w.ack(17, true).await?;
        let ServerFrame::CommandAck {
            request_id: outer,
            result:
                CommandResponse::CuaShortcutAcked {
                    instance_epoch,
                    request_id,
                    registered,
                },
        } = &mut ack
        else {
            return Err("ack".into());
        };
        match n {
            0 => *outer = "foreign".into(),
            1 => *instance_epoch = 1.into(),
            2 => *request_id = "foreign".into(),
            3 => *registered = false,
            _ => {
                ack = global(&w.id, 0, 18, 1);
                if let ServerFrame::StreamEvent {
                    daemon_instance_epoch,
                    payload: StreamPayload::CuaGlobalStatus { snapshot },
                    ..
                } = &mut ack
                {
                    if n == 4 {
                        *daemon_instance_epoch = 1.into();
                    } else {
                        snapshot.instance_epoch = 1.into();
                    }
                }
            }
        }
        send(&mut w.io, &ack).await?;
        assert_eq!(timeout(wire::LIMIT, m.peer.ended()).await?, wire::End::Lost);
        assert!(key.bound().is_none());
        w.apply(&key).await?;
        assert!(matches!(w.next().await?, Action::Warning(..)));
        w.task.await?;
    }
    Ok(())
}

#[tokio::test]
async fn missing_first_event_never_publishes_preview() -> Test {
    let m = mock()?;
    let (open, server) = tokio::join!(async { Feed::open(m.peer.connect().await?).await }, async {
        let mut io = m.accept(true).await?;
        let _ = preview(&mut io, 0, 1).await?;
        assert_eq!(
            timeout(wire::LIMIT + Duration::from_secs(1), io.read_u8())
                .await?
                .err()
                .map(|e| e.kind()),
            Some(std::io::ErrorKind::UnexpectedEof)
        );
        Test::Ok(())
    });
    server?;
    assert!(matches!(
        open,
        Err(ProtocolError {
            code: ErrorCode::BackendUnavailable,
            ..
        })
    ));
    Ok(())
}

#[tokio::test]
async fn reconnect_reauthenticates_and_child_exit_invalidates_again() -> Test {
    let m = mock()?;
    let (driver, mut actions) = driver();
    let host = Host::with_driver(PathBuf::new(), PathBuf::new(), driver);
    let child_input = host.test_child(m.peer.clone()).await?;
    let host = Arc::new(host);
    let key = Shortcut::mock(|_| true);
    let mut first = watch(&m, 0, 1).await?;
    first.apply(&key).await?;
    let _ = first.ack(17, true).await?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = unbounded_channel();
    let emit =
        Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
    let a = SubscriptionId::from("a");
    let b = SubscriptionId::from("b");
    let mut connections = Vec::new();
    for id in [&a, &b] {
        assert_eq!(
            streams
                .subscribe(host.clone(), emit.clone(), None, None, Some(id.clone()))
                .await,
            Ok(id.clone())
        );
        let mut socket = subscribed(&m, id, StreamTopic::UsageMicroCard, None).await?;
        send(&mut socket, &tick(id, 7)).await?;
        assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(id, 7)));
        connections.push(socket);
    }
    let old = m.peer.clone();
    let pending = tokio::spawn(async move { Lane::Command.call(&old, &command()).await });
    let mut slow = m.accept(true).await?;
    assert_eq!(read(&mut slow).await?, command());
    drop(first.io);
    timeout(wire::LIMIT, first.task).await??;
    assert!(host.current().is_err() && key.bound().is_none());
    assert!(matches!(
        timeout(wire::LIMIT, pending).await??,
        Err(ProtocolError {
            code: ErrorCode::UnknownSideEffectInFlight,
            ..
        })
    ));
    let mut expected = vec![lost(&a), lost(&b)];
    for _ in 0..2 {
        let notification = timeout(wire::LIMIT, rx.recv())
            .await?
            .ok_or("notification")?;
        let i = expected
            .iter()
            .position(|f| *f == notification)
            .ok_or("wrong or duplicate notification")?;
        expected.remove(i);
    }
    for mut socket in connections {
        assert_eq!(timeout(wire::LIMIT, socket.read(&mut [0])).await??, 0);
    }
    assert!(rx.try_recv().is_err());
    for id in [&a, &b] {
        streams
            .unsubscribe(Some(id.clone()))
            .await
            .map_err(|_| "lost cleanup")?;
        assert!(streams.retired(id).await);
    }
    let delayed = first.actions.try_recv()?;
    assert!(matches!(delayed, Action::Release(_)));
    let (new, server) = tokio::join!(host.peer(), async {
        let mut io = m.accept(true).await?;
        let id = preview(&mut io, 3, 0).await?;
        assert_ne!(id, first.id);
        send(&mut io, &global(&id, 3, 1, 1)).await?;
        Test::Ok((io, id))
    });
    let (mut io, id) = server?;
    let new = new.map_err(|_| "reconnect")?;
    assert_ne!(m.peer.epoch, new.epoch);
    assert!(
        key.apply(
            timeout(wire::LIMIT, actions.recv())
                .await?
                .ok_or("register")?
        )
        .is_none()
    );
    assert!(matches!(read(&mut io).await?,ClientFrame::Command{
        command:CommandRequest::AckCuaShortcutReady{instance_epoch,request_id,registered:true},..
    } if instance_epoch.get()==3 && request_id==format!("{id}:1")));
    assert!(key.apply(delayed).is_none());
    m.peer.end(wire::End::Lost);
    assert!(key.bound().is_some_and(|p| Arc::ptr_eq(&p.peer, &new)));
    assert!(matches!(
        streams
            .subscribe(host.clone(), emit.clone(), None, Some(7.into()), Some(a))
            .await,
        Err(ProtocolError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    let fresh = SubscriptionId::from("fresh");
    assert_eq!(
        streams
            .subscribe(host.clone(), emit, None, None, Some(fresh.clone()))
            .await,
        Ok(fresh.clone())
    );
    let mut socket = subscribed(&m, &fresh, StreamTopic::UsageMicroCard, None).await?;
    let mut reset = tick(&fresh, 1);
    if let ServerFrame::StreamEvent {
        daemon_instance_epoch,
        ..
    } = &mut reset
    {
        *daemon_instance_epoch = 3.into();
    }
    send(&mut socket, &reset).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(reset));
    drop(child_input);
    timeout(wire::LIMIT, async {
        while new.live() {
            host.reap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert!(host.current().is_err());
    assert!(
        key.apply(
            timeout(wire::LIMIT, actions.recv())
                .await?
                .ok_or("release")?
        )
        .is_none()
    );
    assert!(key.bound().is_none());
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(lost(&fresh)));
    streams.close().await;
    assert_eq!(host.stop().await, Ok(()));
    Ok(())
}

#[tokio::test]
async fn ui_resync_is_verbatim_terminal_and_retires_one_id() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = unbounded_channel();
    let emit = Arc::new(move |f: &ServerFrame| tx.send(f.clone()).map_err(|_| unavailable()));
    let topic = StreamTopic::ComposeDraft {
        draft_id: "draft".into(),
    };
    let id = SubscriptionId::from("resync");
    assert_eq!(
        streams
            .subscribe(
                m.clone(),
                emit.clone(),
                Some(topic.clone()),
                None,
                Some(id.clone())
            )
            .await,
        Ok(id.clone())
    );
    let mut io = subscribed(&m, &id, topic.clone(), None).await?;
    let frame = ServerFrame::ResyncRequired {
        subscription_id: id.clone(),
        reason: "gap Δ".into(),
        current_head_seq: 42.into(),
    };
    send(&mut io, &frame).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(frame));
    assert_eq!(io.read(&mut [0]).await?, 0);
    assert_eq!(streams.unsubscribe(Some(id.clone())).await, Ok(()));
    assert!(streams.retired(&id).await);
    assert!(matches!(
        streams
            .subscribe(
                m.clone(),
                emit.clone(),
                Some(topic.clone()),
                Some(42.into()),
                Some(id)
            )
            .await,
        Err(ProtocolError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    let id = streams
        .subscribe(
            m.clone(),
            emit,
            Some(topic.clone()),
            Some(42.into()),
            Some("new".into()),
        )
        .await
        .map_err(|_| "new")?;
    let mut io = subscribed(&m, &id, topic, Some(42.into())).await?;
    send(&mut io, &draft(&id, 42)).await?;
    send(&mut io, &draft(&id, 43)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(draft(&id, 43)));
    assert_eq!(streams.unsubscribe(Some(id.clone())).await, Ok(()));
    assert_eq!(
        read(&mut io).await?,
        ClientFrame::Unsubscribe {
            subscription_id: id
        }
    );
    assert!(m.peer.live() && rx.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn pong_protocol_info_stream_and_rpc_eof_invalidate_all_ui_ids() -> Test {
    for mode in 0..5 {
        let m = mock()?;
        let streams = streams::Streams::default();
        let (tx, mut rx) = unbounded_channel();
        let emit = Arc::new(move |f: &ServerFrame| tx.send(f.clone()).map_err(|_| unavailable()));
        let id = streams
            .subscribe(
                m.clone(),
                emit.clone(),
                Some(StreamTopic::CuaGlobalStatus),
                None,
                None,
            )
            .await
            .map_err(|_| "global")?;
        let mut io = subscribed(&m, &id, StreamTopic::CuaGlobalStatus, None).await?;
        let other = streams
            .subscribe(m.clone(), emit, None, None, None)
            .await
            .map_err(|_| "ui")?;
        let other_io = subscribed(&m, &other, StreamTopic::UsageMicroCard, None).await?;
        let initial = global(&id, 0, 2, 1);
        send(&mut io, &initial).await?;
        assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(initial));
        match mode {
            0 => {
                let (res, server) = tokio::join!(host::ping(&m.peer), async {
                    let mut ping = m.accept(true).await?;
                    pong(&mut ping, 1).await
                });
                server?;
                assert!(res.is_err());
            }
            1 => {
                let q = ClientFrame::Query {
                    request_id: "q".into(),
                    query: QueryRequest::ProtocolInfo,
                };
                let r = ServerFrame::QueryResult {
                    request_id: "q".into(),
                    result: QueryResponse::ProtocolInfo {
                        info: ProtocolVersionInfo::for_instance(1.into()),
                        host: ExecutionHostId::local(),
                    },
                };
                assert!(exchange(&m, Lane::Query, &q, &r).await?.is_err());
            }
            2 => send(&mut io, &global(&id, 1, 1, 0)).await?,
            3 => drop(other_io),
            _ => {
                let request = query();
                let (res, server) = tokio::join!(Lane::Query.call(&m.peer, &request), async {
                    let mut io = m.accept(true).await?;
                    read(&mut io).await
                });
                assert_eq!(server?, request);
                assert!(res.is_err());
            }
        }
        let a = timeout(wire::LIMIT, rx.recv()).await?;
        let b = timeout(wire::LIMIT, rx.recv()).await?;
        let actual = [a, b];
        assert!(actual.contains(&Some(lost(&id))) && actual.contains(&Some(lost(&other))));
        assert!(!m.peer.live());
        streams.close().await;
        assert!(rx.try_recv().is_err());
    }
    Ok(())
}

fn outcome(id: RequestId, value: CuaStopOutcome) -> ServerFrame {
    let mut frame = stop_ack(
        id,
        match value {
            CuaStopOutcome::Stopped => CuaRunState::PausedForDecision,
            CuaStopOutcome::Draining => CuaRunState::RunningBackground,
            CuaStopOutcome::Quarantined => CuaRunState::Aborted,
            CuaStopOutcome::Rejected => CuaRunState::Idle,
        },
    );
    if let ServerFrame::CommandAck {
        result: CommandResponse::CuaEmergencyStopped { ack },
        ..
    } = &mut frame
    {
        ack.outcome = value;
        ack.reason = Some("original reason".into());
        if value != CuaStopOutcome::Stopped {
            ack.cleanup = ProcessCleanupStatus::Unknown;
        }
    }
    frame
}

#[tokio::test]
async fn native_and_button_preserve_all_outcomes_and_session_scope() -> Test {
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host.clone(), Shortcut::default());
    for value in [
        CuaStopOutcome::Draining,
        CuaStopOutcome::Stopped,
        CuaStopOutcome::Quarantined,
        CuaStopOutcome::Rejected,
    ] {
        let key = press(&host);
        let mut io = m.accept(true).await?;
        let ClientFrame::Command { request_id, .. } = read(&mut io).await? else {
            return Err("native".into());
        };
        let reply = outcome(request_id, value);
        send(&mut io, &reply).await?;
        let (_, actual) = timeout(wire::LIMIT, key).await??;
        assert_eq!(actual, reply);
        assert_eq!(shortcut::stopped(&actual), value == CuaStopOutcome::Stopped);
        let request = ClientFrame::Command {
            request_id: "button".into(),
            command: CommandRequest::EmergencyStopCua {
                session_id: Some("one".into()),
            },
        };
        let mut expected = outcome("button".into(), value);
        if let ServerFrame::CommandAck {
            result: CommandResponse::CuaEmergencyStopped { ack },
            ..
        } = &mut expected
        {
            ack.session_id = Some("one".into());
            ack.scope = CuaStopScope::SessionOnly;
        }
        let (result, server) = tokio::join!(state.request(Lane::Command, request.clone()), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, request);
            send(&mut io, &expected).await
        });
        server?;
        assert_eq!(result, Ok(expected));
    }
    Ok(())
}

#[tokio::test]
async fn d20_read_bypasses_pending_write_and_rejects_wrong_pairing() -> Test {
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Arc::new(Desktop::new(host, Shortcut::default()));
    let write = ClientFrame::Command {
        request_id: "toggle".into(),
        command: CommandRequest::SetDebugLogging { enabled: true },
    };
    let pending = state.clone();
    let request = write.clone();
    let slow = tokio::spawn(async move { pending.request(Lane::Command, request).await });
    let mut io = m.accept(true).await?;
    assert_eq!(read(&mut io).await?, write);
    let q = ClientFrame::Query {
        request_id: "status".into(),
        query: QueryRequest::DebugLogStatus,
    };
    let status = ServerFrame::QueryResult {
        request_id: "status".into(),
        result: QueryResponse::DebugLogStatus {
            status: DebugLogStatus {
                enabled: false,
                total_bytes: 0.into(),
                max_bytes: 100.into(),
                global_bytes: 0.into(),
                workspaces: vec![],
            },
        },
    };
    let (read_result, server) = tokio::join!(state.request(Lane::Query, q.clone()), async {
        let mut client = m.accept(true).await?;
        assert_eq!(read(&mut client).await?, q);
        send(&mut client, &status).await?;
        Test::Ok(client)
    });
    let _reader = server?;
    assert_eq!(read_result, Ok(status));
    assert!(!slow.is_finished());
    let reply = ServerFrame::CommandAck {
        request_id: "toggle".into(),
        result: CommandResponse::DebugLoggingUpdated { enabled: true },
    };
    send(&mut io, &reply).await?;
    assert_eq!(slow.await?, Ok(reply));
    let wrong = ServerFrame::CommandAck {
        request_id: "toggle".into(),
        result: CommandResponse::DebugLoggingUpdated { enabled: false },
    };
    assert!(
        exchange(mock()?.as_ref(), Lane::Command, &write, &wrong)
            .await?
            .is_err()
    );
    // Opaque fixture only. No paths, directory authorization or log operations.
    let export = CommandRequest::ExportDebugBundle {
        workspace_scope_id: None,
    };
    let clear = CommandRequest::ClearDebugLogs {
        workspace_scope_id: None,
    };
    let bundle = CommandResponse::DebugBundleExported {
        archive_path: "fixture".into(),
        bytes: 14.into(),
        redacted: true,
    };
    let cleared = CommandResponse::DebugLogsCleared {
        freed_bytes: 1.into(),
    };
    for (command, result, bad) in [
        (export, bundle.clone(), cleared.clone()),
        (clear, cleared, bundle),
    ] {
        let request = ClientFrame::Command {
            request_id: "d20".into(),
            command,
        };
        let reply = ServerFrame::CommandAck {
            request_id: "d20".into(),
            result,
        };
        assert_eq!(
            exchange(mock()?.as_ref(), Lane::Command, &request, &reply).await?,
            Ok(reply)
        );
        let wrong = ServerFrame::CommandAck {
            request_id: "d20".into(),
            result: bad,
        };
        assert!(
            exchange(mock()?.as_ref(), Lane::Command, &request, &wrong)
                .await?
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn stale_preview_or_version_never_opens_subscription() -> Test {
    for stale_preview in [true, false] {
        let m = mock()?;
        let (open, server) =
            tokio::join!(async { Feed::open(m.peer.connect().await?).await }, async {
                let mut io = m.accept(true).await?;
                pong(&mut io, 7).await?;
                let ClientFrame::Query {
                    request_id,
                    query: QueryRequest::CuaGlobalSnapshot,
                } = read(&mut io).await?
                else {
                    return Err("preview".into());
                };
                send(
                    &mut io,
                    &ServerFrame::QueryResult {
                        request_id,
                        result: QueryResponse::CuaGlobalSnapshot {
                            snapshot: snapshot(if stale_preview { 6 } else { 7 }, 1),
                        },
                    },
                )
                .await?;
                if !stale_preview {
                    let ClientFrame::Query {
                        request_id,
                        query: QueryRequest::ProtocolInfo,
                    } = read(&mut io).await?
                    else {
                        return Err("info".into());
                    };
                    send(
                        &mut io,
                        &ServerFrame::QueryResult {
                            request_id,
                            result: QueryResponse::ProtocolInfo {
                                info: ProtocolVersionInfo::for_instance(6.into()),
                                host: ExecutionHostId::local(),
                            },
                        },
                    )
                    .await?;
                }
                assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
                Test::Ok(())
            });
        server?;
        assert!(matches!(
            open,
            Err(ProtocolError {
                code: ErrorCode::InvalidFrame,
                ..
            })
        ));
    }
    Ok(())
}

#[tokio::test]
async fn partial_next_event_survives_callback_and_missing_ack_releases() -> Test {
    let m = mock()?;
    let key = Shortcut::mock(|_| true);
    let mut w = watch(&m, 0, 1).await?;
    let action = w.next().await?;
    let bytes = wire::encode(&global(&w.id, 0, 18, 0)).map_err(|_| "encode")?;
    w.io.write_all(&bytes[..2]).await?;
    tokio::task::yield_now().await;
    assert!(key.apply(action).is_none());
    let _ = w.ack(17, true).await?;
    w.io.write_all(&bytes[2..]).await?;
    w.apply(&key).await?;
    assert!(key.bound().is_none() && m.peer.live());
    w.event(19, 1).await?;
    w.apply(&key).await?;
    let _ = w.ack(19, true).await?;
    timeout(wire::LIMIT + Duration::from_secs(1), m.peer.ended()).await?;
    w.apply(&key).await?;
    assert!(key.bound().is_none());
    assert!(matches!(w.next().await?, Action::Warning(..)));
    w.task.await?;
    assert_eq!(w.io.read(&mut [0]).await?, 0);
    Ok(())
}

#[tokio::test]
async fn no_page_ready_or_native_success_on_refusal_timeout_or_disconnect() -> Test {
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host.clone(), Shortcut::default());
    let forged = ClientFrame::Command {
        request_id: "fake:1".into(),
        command: CommandRequest::AckCuaShortcutReady {
            instance_epoch: 0.into(),
            request_id: "fake:1".into(),
            registered: true,
        },
    };
    assert!(matches!(
        state.request(Lane::Command, forged).await,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    assert!(
        timeout(Duration::from_millis(25), m.listener.accept())
            .await
            .is_err()
    );
    for mode in 0..3 {
        let key = press(&host);
        let mut io = m.accept(true).await?;
        let ClientFrame::Command { request_id, .. } = read(&mut io).await? else {
            return Err("native".into());
        };
        match mode {
            0 => send(&mut io, &"Rejected").await?,
            1 => {}
            _ => m.peer.end(wire::End::Lost),
        }
        let (_, reply) = timeout(wire::LIMIT + Duration::from_secs(1), key).await??;
        assert!(!shortcut::stopped(&reply));
        assert!(
            matches!(reply,ServerFrame::Error{request_id:Some(id),subscription_id:None,error}
            if id==request_id && error.code==if mode==0{ErrorCode::Unsupported}else{ErrorCode::UnknownSideEffectInFlight})
        );
        assert_eq!(io.read(&mut [0]).await?, 0);
        assert!(
            timeout(Duration::from_millis(25), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn fresh_proof_same_epoch_and_normal_exit_do_not_resurrect_or_notify() -> Test {
    let m = mock()?;
    let (driver, mut actions) = driver();
    let source = Host::with_driver(PathBuf::new(), PathBuf::new(), driver);
    let input = source.test_child(m.peer.clone()).await?;
    let host = Arc::new(source);
    m.peer.end(wire::End::Lost);
    let (connected, server) = tokio::join!(host.peer(), async {
        let mut io = m.accept(true).await?;
        let id = preview(&mut io, 0, 0).await?;
        send(&mut io, &global(&id, 0, 0, 0)).await?;
        Test::Ok(io)
    });
    let mut server = server?;
    let connected = connected.map_err(|_| "reconnect")?;
    assert!(!Arc::ptr_eq(&m.peer, &connected));
    assert_eq!(connected.epoch, m.peer.epoch);
    m.peer.end(wire::End::Shutdown);
    assert!(connected.live());
    let streams = streams::Streams::default();
    let (tx, mut rx) = unbounded_channel();
    let emit = Arc::new(move |f: &ServerFrame| tx.send(f.clone()).map_err(|_| unavailable()));
    let id = streams
        .subscribe(host.clone(), emit, None, None, None)
        .await
        .map_err(|_| "sub")?;
    let mut io = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
    host.begin_close();
    assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
    assert_eq!(timeout(wire::LIMIT, server.read(&mut [0])).await??, 0);
    streams.close().await;
    assert!(actions.try_recv().is_err() && rx.try_recv().is_err());
    drop(input);
    timeout(wire::LIMIT, async {
        while host.ready.borrow().is_some() {
            host.reap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(host.stop().await, Ok(()));
    Ok(())
}

#[tokio::test]
async fn main_thread_timeout_sends_negative_ack_and_late_callback_is_inert() -> Test {
    let m = mock()?;
    let mut w = watch(&m, 0, 1).await?;
    let key = Shortcut::mock(|_| true);
    let late = w.next().await?;
    tokio::time::sleep(wire::LIMIT + Duration::from_millis(30)).await;
    let ack = w.ack(17, false).await?;
    assert!(matches!(w.next().await?, Action::Warning(..)));
    w.apply(&key).await?;
    assert!(key.apply(late).is_none());
    assert!(key.bound().is_none());
    send(&mut w.io, &ack).await?;
    w.event(18, 1).await?;
    w.apply(&key).await?;
    let _ = w.ack(18, true).await?;
    assert!(key.bound().is_some());
    m.peer.end(wire::End::Shutdown);
    w.apply(&key).await?;
    w.task.await?;
    Ok(())
}

fn native_press(
    key: &Shortcut,
    slots: &Arc<Semaphore>,
) -> tokio::sync::oneshot::Receiver<ServerFrame> {
    let (send, rx) = tokio::sync::oneshot::channel();
    key.on_event(
        Instant::now(),
        global_hotkey::GlobalHotKeyEvent {
            id: shortcut::chord().id(),
            state: global_hotkey::HotKeyState::Pressed,
        },
        slots,
        move |_, reply| {
            let _ = send.send(reply);
        },
    );
    rx
}

#[tokio::test]
async fn status_reader_does_not_drop_a_native_press() -> Test {
    let m = mock()?;
    let mut w = watch(&m, 0, 1).await?;
    let key = Arc::new(Shortcut::mock(|_| true));
    w.apply(&key).await?;
    let ack = w.ack(17, true).await?;
    send(&mut w.io, &ack).await?;
    let (held, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let reader = key.clone();
    let task = tokio::task::spawn_blocking(move || -> Test {
        let status = reader.hold_status_read().ok_or("status reader")?;
        assert!(status.as_ref().is_some_and(|l| l.active()));
        held.send(()).map_err(|_| "ready")?;
        wait.recv_timeout(wire::LIMIT)?;
        Ok(())
    });
    timeout(wire::LIMIT, ready).await??;
    let pending = native_press(&key, &Arc::new(Semaphore::new(1)));
    let mut io = m.accept(true).await?;
    let ClientFrame::Command {
        request_id,
        command: CommandRequest::EmergencyStopCua { session_id: None },
    } = read(&mut io).await?
    else {
        return Err("native press".into());
    };
    let reply = outcome(request_id, CuaStopOutcome::Stopped);
    send(&mut io, &reply).await?;
    assert_eq!(timeout(wire::LIMIT, pending).await??, reply);
    release.send(())?;
    task.await??;
    m.peer.end(wire::End::Shutdown);
    w.apply(&key).await?;
    w.task.await?;
    Ok(())
}

#[tokio::test]
async fn native_press_cannot_cross_idle_during_proof_or_reply() -> Test {
    let m = mock()?;
    let mut w = watch(&m, 1, 1).await?;
    let key = Shortcut::mock(|_| true);
    let slots = Arc::new(Semaphore::new(1));
    w.apply(&key).await?;
    let ack = w.ack(17, true).await?;
    send(&mut w.io, &ack).await?;
    for (seq, delay_proof) in [(18, true), (20, false)] {
        let pending = native_press(&key, &slots);
        let (mut socket, proof) = m.pending_proof(true).await?;
        let late = if delay_proof {
            proof
        } else {
            socket.write_all(&proof).await?;
            let ClientFrame::Command { request_id, .. } = read(&mut socket).await? else {
                return Err("command".into());
            };
            wire::encode(&outcome(request_id, CuaStopOutcome::Stopped)).map_err(|_| "encode")?
        };
        w.event(seq, 0).await?;
        w.apply(&key).await?;
        w.event(seq + 1, 1).await?;
        w.apply(&key).await?;
        let fresh = w.ack(seq + 1, true).await?;
        send(&mut w.io, &fresh).await?;
        let _ = socket.write_all(&late).await;
        assert!(matches!(
            timeout(wire::LIMIT, pending).await??,
            ServerFrame::Error {
                error: ProtocolError {
                    code: ErrorCode::UnknownSideEffectInFlight,
                    ..
                },
                ..
            }
        ));
        match timeout(wire::LIMIT, socket.read(&mut [0])).await? {
            Ok(0) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::BrokenPipe
                ) => {}
            other => return Err(format!("unexpected stale socket read {other:?}").into()),
        }
        assert!(m.peer.live() && key.bound().is_some());
        assert_eq!(slots.available_permits(), 1);
    }
    let new = native_press(&key, &slots);
    let mut io = m.accept(true).await?;
    let ClientFrame::Command { request_id, .. } = read(&mut io).await? else {
        return Err("fresh command".into());
    };
    let response = outcome(request_id, CuaStopOutcome::Draining);
    send(&mut io, &response).await?;
    assert_eq!(timeout(wire::LIMIT, new).await??, response);
    m.peer.end(wire::End::Shutdown);
    w.apply(&key).await?;
    w.task.await?;
    Ok(())
}

#[tokio::test]
async fn invalidation_excludes_each_nonblocking_fragment_without_blocking_queries() -> Test {
    for by_cycle in [false, true] {
        let m = mock()?;
        let cycle = Arc::new(wire::Cycle::new());
        let peer = m.peer.clone();
        let ticket = cycle.clone();
        let (socket, mut reader) = UnixStream::pair()?;
        socket.writable().await?;
        let (inside, started) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let writer = tokio::task::spawn_blocking(move || -> Test<UnixStream> {
            let written = peer
                .try_live_write(Some(&ticket), || {
                    inside
                        .send(())
                        .map_err(|_| std::io::Error::other("reader"))?;
                    resume
                        .recv_timeout(wire::LIMIT)
                        .map_err(std::io::Error::other)?;
                    socket.try_write(&[0, 0])
                })
                .ok_or("first fragment")??;
            assert_eq!(written, 2);
            Ok(socket)
        });
        timeout(wire::LIMIT, started).await??;
        // A concurrent ordinary query may finish inside the writer barrier.
        let reply = ServerFrame::QueryResult {
            request_id: "read".into(),
            result: QueryResponse::BotList { bots: vec![] },
        };
        assert_eq!(
            timeout(
                Duration::from_secs(1),
                exchange(&m, Lane::Query, &query(), &reply)
            )
            .await??,
            Ok(reply)
        );
        let (attempt, entered) = tokio::sync::oneshot::channel();
        let closing = m.peer.clone();
        let activity = cycle.clone();
        let mut end = tokio::task::spawn_blocking(move || {
            let _ = attempt.send(());
            if by_cycle {
                activity.retire();
            } else {
                closing.end(wire::End::Lost);
            }
        });
        timeout(wire::LIMIT, entered).await??;
        assert!(timeout(Duration::from_millis(30), &mut end).await.is_err());
        release.send(())?;
        let socket = writer.await??;
        end.await?;
        assert!(
            m.peer
                .try_live_write(Some(&cycle), || socket.try_write(&[0, 1, 42]))
                .is_none()
        );
        drop(socket);
        let mut bytes = Vec::new();
        timeout(wire::LIMIT, reader.read_to_end(&mut bytes)).await??;
        assert_eq!(bytes, [0, 0]);
        assert_eq!(m.peer.live(), by_cycle);
    }
    Ok(())
}

#[tokio::test]
async fn remote_unavailable_retires_only_its_id_and_drops_tail() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = unbounded_channel();
    let emit = Arc::new(move |f: &ServerFrame| tx.send(f.clone()).map_err(|_| unavailable()));
    let id = SubscriptionId::from("unavailable");
    assert_eq!(
        streams
            .subscribe(m.clone(), emit.clone(), None, None, Some(id.clone()))
            .await,
        Ok(id.clone())
    );
    let mut io = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
    let error = ServerFrame::Error {
        request_id: None,
        subscription_id: Some(id.clone()),
        error: ProtocolError::new(ErrorCode::BackendUnavailable, "remote busy"),
    };
    let mut data = wire::encode(&error).map_err(|_| "error frame")?;
    data.extend(wire::encode(&tick(&id, 1)).map_err(|_| "tail")?);
    io.write_all(&data).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(error));
    assert_eq!(streams.unsubscribe(Some(id.clone())).await, Ok(()));
    assert!(m.peer.live() && streams.retired(&id).await && rx.try_recv().is_err());
    assert!(matches!(
        streams
            .subscribe(m.clone(), emit.clone(), None, None, Some(id))
            .await,
        Err(ProtocolError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    let new = SubscriptionId::from("replacement");
    assert_eq!(
        streams
            .subscribe(m.clone(), emit, None, None, Some(new.clone()))
            .await,
        Ok(new.clone())
    );
    let mut fresh = subscribed(&m, &new, StreamTopic::UsageMicroCard, None).await?;
    send(&mut fresh, &tick(&new, 1)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(&new, 1)));
    assert_eq!(streams.unsubscribe(Some(new)).await, Ok(()));
    Ok(())
}

#[tokio::test]
async fn stale_warning_keeps_history_and_shutdown_interrupts_backoff() -> Test {
    let m = mock()?;
    let other = mock()?;
    let host = Host::new(PathBuf::new(), PathBuf::new());
    host.ready.send_replace(Some(other.peer.clone()));
    let key = Shortcut::default();
    let stale = Action::Warning(monitor::Lease::test(m.peer.clone()), "old");
    assert!(key.suppress_stale_warning(&stale, &host));
    assert!(key.failed.load(Ordering::Acquire));
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    let mut attempts = host.ready.subscribe();
    let client = host.clone();
    let worker = tokio::spawn(async move {
        client.supervise().await;
    });
    // Each bootstrap attempt on this invalid home reports None. After the
    // fourth, the normal backoff would be 400ms.
    for _ in 0..4 {
        timeout(wire::LIMIT, attempts.changed()).await??;
    }
    assert_eq!(host.stop().await, Ok(()));
    timeout(Duration::from_millis(150), worker).await??;
    Ok(())
}
