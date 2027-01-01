mod ade_p0;
mod attestation;
mod d65_select_model;
mod d68_polish;
mod d70_acl_artifact;
mod d77_desktop_bridge;
mod d78_desktop_cure;
mod d80_desktop_cure;
mod d81_proto_desktop;
mod d83_desktop_cure;
mod df1_desktop_cure;
mod offline_sample;
mod scope;
mod v42_browser_repomap;
mod w34a;
mod w34b;
mod w35;
mod w351;
mod wire_contract;
use super::*;
use std::{path::PathBuf, time::Instant};

#[tokio::test]
#[ignore = "requires a trusted W1W offline binary in HEX_TEST_DAEMON"]
async fn real_sidecar() -> Test {
    let binary = PathBuf::from(std::env::var("HEX_TEST_DAEMON")?);
    let mut samples = Vec::new();
    let mut report = Vec::new();
    for i in 0..10 {
        let home = tempfile::tempdir()?;
        let root = home.path().canonicalize()?;
        let (action, mut actions) = tokio::sync::mpsc::unbounded_channel();
        let host = Arc::new(Host::with_driver(
            root.clone(),
            binary.clone(),
            Arc::new(move |a| {
                let _ = action.send(a);
            }),
        ));
        let start = Instant::now();
        let (first, second) = tokio::join!(host.peer(), host.peer());
        let peer = first.map_err(|e| format!("{e:?}"))?;
        report.push(format!("ready {i} {:?} pid {}", start.elapsed(), peer.pid));
        report.push(format!(
            "setup/spawn/wait/auth/ping+snapshot+info+first {:?}",
            host.phases().await.ok_or("missing phases")?
        ));
        assert!(Arc::ptr_eq(&peer, &second.map_err(|_| "second")?));
        #[cfg(target_os = "macos")]
        if std::env::var_os("HEX_TIMINGS").is_some() {
            let rss = std::process::Command::new("/bin/ps")
                .env_clear()
                .args(["-p", &peer.pid.to_string(), "-o", "rss="])
                .output()?;
            if rss.status.success() {
                report.push(format!(
                    "idle daemon RSS KiB {}",
                    std::str::from_utf8(&rss.stdout)?.trim().parse::<u64>()?
                ));
            }
        }

        let foreign = Host::new(root, binary.clone());
        assert!(matches!(
            foreign.peer().await,
            Err(ProtocolError {
                code: ErrorCode::Unauthorized,
                ..
            })
        ));
        assert_eq!(foreign.stop().await, Ok(()));
        let wrong = Peer::new(
            peer.run.clone(),
            peer.pid,
            wire::random().map_err(|_| "rng")?,
        );
        assert!(matches!(
            wrong.connect().await,
            Err(ProtocolError {
                code: ErrorCode::Unauthorized | ErrorCode::BackendUnavailable,
                ..
            })
        ));

        let mut io = peer.connect().await.map_err(|e| format!("{e:?}"))?;
        for _ in 0..100 {
            let (duration, epoch) = host::ping_on(&mut io).await.map_err(|e| format!("{e:?}"))?;
            assert_eq!(epoch, peer.epoch);
            samples.push(duration);
        }
        drop(io);
        let snapshot = ClientFrame::Query {
            request_id: "idle".into(),
            query: QueryRequest::CuaGlobalSnapshot,
        };
        assert!(
            matches!(Lane::Query.call(&peer,&snapshot).await,Ok(ServerFrame::QueryResult{
            result:QueryResponse::CuaGlobalSnapshot{snapshot},..
        }) if snapshot.active_run_count==0 && snapshot.active_runs.is_empty())
        );
        let status = ClientFrame::Query {
            request_id: "logs".into(),
            query: QueryRequest::DebugLogStatus,
        };
        assert!(matches!(
            Lane::Query.call(&peer, &status).await,
            Ok(ServerFrame::QueryResult {
                result: QueryResponse::DebugLogStatus { .. },
                ..
            })
        ));
        let stop = Lane::Command.call(&peer, &bridge::emergency()).await;
        report.push(format!("idle stop {stop:?}"));
        assert!(
            matches!(
                stop,
                Ok(ServerFrame::CommandAck {
                    result: CommandResponse::CuaEmergencyStopped { ref ack },
                    ..
                }) if ack.outcome == CuaStopOutcome::Rejected && ack.affected_run_count == 0
            ),
            "unexpected idle response {stop:?}"
        );
        let streams = streams::Streams::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let emit =
            Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
        let id = streams
            .subscribe(
                host.clone(),
                emit,
                Some(StreamTopic::CuaGlobalStatus),
                None,
                None,
            )
            .await
            .map_err(|_| "subscribe")?;
        assert!(
            matches!(timeout(wire::LIMIT,rx.recv()).await?,Some(ServerFrame::StreamEvent{
            subscription_id:key,daemon_instance_epoch,payload:StreamPayload::CuaGlobalStatus{snapshot},..})
            if key==id && daemon_instance_epoch==peer.epoch && snapshot.instance_epoch==peer.epoch
                && snapshot.active_run_count==0 && snapshot.active_runs.is_empty())
        );
        assert_eq!(streams.unsubscribe(Some(id)).await, Ok(()));
        streams.close().await;
        host.stop().await.map_err(|e| format!("{e:?}"))?;
        assert!(!peer.run.join("daemon.sock").exists());
        assert!(
            actions.try_recv().is_err(),
            "idle monitor dispatched a shortcut action"
        );
    }
    samples.sort();
    report.push(format!(
        "ping p50 {:?} p95 {:?} p99 {:?} max {:?}",
        samples[499], samples[949], samples[989], samples[999]
    ));
    if let Ok(path) = std::env::var("HEX_TIMINGS") {
        fs::write(path, report.join("\n"))?;
    }
    Ok(())
}

use hex_protocol::*;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};
use wire::Peer;

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Mock {
    held: tokio::sync::Mutex<Vec<UnixStream>>,
    _temp: tempfile::TempDir,
    listener: UnixListener,
    peer: Arc<Peer>,
}

impl streams::Source for Mock {
    async fn peer(&self) -> Result<Arc<Peer>> {
        Ok(self.peer.clone())
    }
}

fn mock() -> Test<Arc<Mock>> {
    let temp = tempfile::tempdir()?;
    let run = temp.path().canonicalize()?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    let path = run.join("daemon.sock");
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let peer = Arc::new(Peer::new(
        run,
        std::process::id(),
        wire::random().map_err(|_| "rng")?,
    ));
    Ok(Arc::new(Mock {
        held: Default::default(),
        _temp: temp,
        listener,
        peer,
    }))
}

impl Mock {
    async fn accept(&self, valid: bool) -> Test<UnixStream> {
        let (mut io, proof) = self.pending_proof(valid).await?;
        io.write_all(&proof).await?;
        Ok(io)
    }
    async fn pending_proof(&self, valid: bool) -> Test<(UnixStream, Vec<u8>)> {
        let (mut io, _) = timeout(wire::LIMIT, self.listener.accept()).await??;
        let nonce = getrandom::u64()
            .map_err(|_| "nonce")?
            .to_be_bytes()
            .repeat(4);
        io.write_all(&nonce).await?;
        let mut response = [0; 64];
        io.read_exact(&mut response).await?;
        let mut mac = Hmac::<Sha256>::new_from_slice(self.peer.key.as_ref()).map_err(|_| "key")?;
        mac.update(&nonce);
        mac.verify_slice(&response[..32])
            .map_err(|_| "client proof")?;
        let mut proof =
            Hmac::<Sha256>::new_from_slice(self.peer.key.as_ref()).map_err(|_| "key")?;
        proof.update(b"ready");
        proof.update(&response[32..]);
        proof.update(&nonce);
        let mut tag = proof.finalize().into_bytes();
        if !valid {
            tag[0] ^= 1;
        }
        Ok((io, tag.to_vec()))
    }
}

async fn read(io: &mut UnixStream) -> Test<ClientFrame> {
    let n = timeout(wire::LIMIT, io.read_u32()).await??;
    assert!((1..=65536).contains(&n));
    let mut buf = vec![0; n as usize];
    io.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
async fn send(io: &mut UnixStream, frame: &impl Serialize) -> Test {
    let data = serde_json::to_vec(frame)?;
    io.write_u32(data.len() as u32).await?;
    io.write_all(&data).await?;
    Ok(())
}

fn query() -> ClientFrame {
    ClientFrame::Query {
        request_id: "read".into(),
        query: QueryRequest::ListBots,
    }
}
fn command() -> ClientFrame {
    ClientFrame::Command {
        request_id: "write".into(),
        command: CommandRequest::DeleteBot {
            bot_id: "bot".into(),
        },
    }
}

#[test]
fn strict_routes() {
    assert!(Lane::Query.validate(&command()).is_err());
    assert!(Lane::Command.validate(&query()).is_err());
    for frame in [
        ClientFrame::Ping { seq: 1 },
        ClientFrame::Unsubscribe {
            subscription_id: "s".into(),
        },
        ClientFrame::Subscribe {
            subscription_id: "s".into(),
            topic: StreamTopic::UsageMicroCard,
            since_seq: None,
        },
    ] {
        assert!(Lane::Query.validate(&frame).is_err());
        assert!(Lane::Command.validate(&frame).is_err());
    }
}

#[tokio::test]
async fn endpoint_guards() -> Test {
    let m = mock()?;
    let run = &m.peer.run;
    let path = run.join("daemon.sock");
    assert!(matches!(wire::endpoint(run), Ok(Some(_))));
    assert!(
        wire::verify_peer(
            nix::unistd::geteuid().as_raw() ^ 1,
            Some(std::process::id() as i32),
            std::process::id()
        )
        .is_err()
    );
    assert!(wire::verify_peer(nix::unistd::geteuid().as_raw(), None, std::process::id()).is_err());
    fs::set_permissions(run, fs::Permissions::from_mode(0o750))?;
    assert!(wire::endpoint(run).is_err());
    fs::set_permissions(run, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o660))?;
    assert!(wire::endpoint(run).is_err());
    fs::rename(&path, run.join("other"))?;
    symlink(run.join("other"), &path)?;
    assert!(wire::endpoint(run).is_err());
    fs::remove_file(&path)?;
    fs::write(&path, [])?;
    assert!(wire::endpoint(run).is_err());
    symlink(run, run.join("alias"))?;
    assert!(wire::endpoint(&run.join("alias")).is_err());
    Ok(())
}

#[tokio::test]
async fn refuses_live_external_socket_and_parent_link() -> Test {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let root = home.join(".hexagon");
    symlink(&home, &root)?;
    let host = Host::new(home.clone(), home.join("missing"));
    assert!(matches!(
        host.peer().await,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    fs::remove_file(&root)?;
    let run = root.join("v2/run");
    fs::create_dir_all(&run)?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    let path = run.join("daemon.sock");
    let external = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    assert!(matches!(
        host.peer().await,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    assert!(host.stop().await.is_ok());
    assert!(path.exists());
    let mut conn = timeout(wire::LIMIT, external.accept()).await??.0;
    assert_eq!(conn.read(&mut [0]).await?, 0);
    Ok(())
}

#[tokio::test]
async fn bad_server_proof_sends_no_frame() -> Test {
    let m = mock()?;
    let frame = command();
    let (r, s) = tokio::join!(Lane::Command.call(&m.peer, &frame), m.accept(false));
    assert!(matches!(
        r,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    assert_eq!(s?.read(&mut [0]).await?, 0);
    Ok(())
}

#[tokio::test]
async fn slow_write_does_not_block_query_or_emergency() -> Test {
    let m = mock()?;
    let peer = m.peer.clone();
    let slow = tokio::spawn(async move { Lane::Command.call(&peer, &command()).await });
    let mut pending = m.accept(true).await?;
    assert_eq!(read(&mut pending).await?, command());
    let frame = query();
    let (res, server) = tokio::join!(Lane::Query.call(&m.peer, &frame), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, frame);
        send(
            &mut io,
            &ServerFrame::QueryResult {
                request_id: "read".into(),
                result: QueryResponse::BotList { bots: vec![] },
            },
        )
        .await?;
        Test::Ok(io)
    });
    let _reader = server?;
    assert!(matches!(res, Ok(ServerFrame::QueryResult { .. })));
    let mut times = Vec::new();
    let host = Host::new(PathBuf::new(), PathBuf::new());
    host.ready.send_replace(Some(m.peer.clone()));
    for _ in 0..50 {
        let result = press(&host);
        let mut io = m.accept(true).await?;
        let request = read(&mut io).await?;
        let received = Instant::now();
        let ClientFrame::Command {
            request_id,
            command: CommandRequest::EmergencyStopCua { session_id: None },
        } = request
        else {
            return Err("wrong command".into());
        };
        send(
            &mut io,
            &stop_ack(request_id, CuaRunState::PausedForDecision),
        )
        .await?;
        let (start, reply) = timeout(wire::LIMIT, result).await??;
        times.push(received.duration_since(start));
        assert!(matches!(reply, ServerFrame::CommandAck { .. }));
    }
    assert!(!slow.is_finished());
    send(
        &mut pending,
        &ServerFrame::CommandAck {
            request_id: "write".into(),
            result: CommandResponse::BotDeleted {
                bot_id: "bot".into(),
            },
        },
    )
    .await?;
    assert!(matches!(slow.await?, Ok(ServerFrame::CommandAck { .. })));
    times.sort();
    assert!(times[49] <= Duration::from_millis(200));
    let (io, server) = tokio::join!(m.peer.connect(), m.accept(true));
    let mut io = io.map_err(|_| "connect")?;
    let mut server = server?;
    let mut ping = Vec::new();
    for _ in 0..100 {
        let (sample, reply) = tokio::join!(host::ping_on(&mut io), async {
            let ClientFrame::Ping { seq } = read(&mut server).await? else {
                return Err("ping".into());
            };
            send(
                &mut server,
                &ServerFrame::Pong {
                    seq,
                    protocol_version: PROTOCOL_VERSION,
                    host: ExecutionHostId::local(),
                    daemon_instance_epoch: SafeU64::ZERO,
                },
            )
            .await
        });
        reply?;
        ping.push(sample.map_err(|_| "pong")?.0);
    }
    ping.sort();
    if let Ok(path) = std::env::var("HEX_MOCK_TIMINGS") {
        fs::write(
            path,
            format!(
                "dispatch p50 {:?} p95 {:?} max {:?}; ping p50 {:?} p99 {:?}",
                times[24], times[47], times[49], ping[49], ping[98]
            ),
        )?;
    }
    Ok(())
}

#[tokio::test]
async fn rejects_mismatched_or_oversized_replies() -> Test {
    for n in [0, 65537, 1] {
        let m = mock()?;
        let frame = query();
        let (res, server) = tokio::join!(Lane::Query.call(&m.peer, &frame), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, frame);
            if n == 1 {
                send(
                    &mut io,
                    &ServerFrame::QueryResult {
                        request_id: "different".into(),
                        result: QueryResponse::BotList { bots: vec![] },
                    },
                )
                .await?;
            } else {
                io.write_u32(n).await?;
            }
            Test::Ok(())
        });
        server?;
        assert!(matches!(
            res,
            Err(ProtocolError {
                code: ErrorCode::InvalidFrame,
                ..
            })
        ));
    }
    Ok(())
}

#[tokio::test]
async fn unconfirmed_write_never_replays() -> Test {
    let m = mock()?;
    for mode in 0..5 {
        let frame = bridge::emergency();
        let (res, server) = tokio::join!(Lane::Command.call(&m.peer, &frame), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, frame);
            match mode {
                0 => send(&mut io, &"Rejected").await?,
                1 => send(&mut io, &"Ok").await?,
                2 => tokio::time::sleep(wire::LIMIT + Duration::from_millis(10)).await,
                3 => {
                    send(
                        &mut io,
                        &ServerFrame::Error {
                            request_id: Some(
                                Lane::Command.validate(&frame).map_err(|_| "id")?.clone(),
                            ),
                            subscription_id: None,
                            error: ProtocolError::new(ErrorCode::CuaUnsupported, "Unsupported"),
                        },
                    )
                    .await?
                }
                _ => (),
            }
            Test::Ok(())
        });
        server?;
        let expected = match mode {
            0 => ErrorCode::Unsupported,
            3 => ErrorCode::CuaUnsupported,
            _ => ErrorCode::UnknownSideEffectInFlight,
        };
        assert_eq!(res.err().map(|e| e.code), Some(expected));
        assert!(
            timeout(Duration::from_millis(10), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

fn tick(id: &SubscriptionId, n: u32) -> ServerFrame {
    ServerFrame::StreamEvent {
        subscription_id: id.clone(),
        daemon_instance_epoch: SafeU64::ZERO,
        seq: n.into(),
        payload: StreamPayload::UsageMicroCard {
            tick: UsageMicroCardTick {
                live_tok_per_sec: 1.,
                primary_backend_id: None,
                primary_backend_name: None,
                primary_remaining_percent: None,
                measurement_source: MeasurementSource::ObservedLocal,
                timestamp_ms: SafeU64::ZERO,
            },
        },
    }
}
fn draft(id: &SubscriptionId, n: u32) -> ServerFrame {
    ServerFrame::StreamEvent {
        subscription_id: id.clone(),
        daemon_instance_epoch: SafeU64::ZERO,
        seq: n.into(),
        payload: StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftFailed {
                draft_id: "draft".into(),
                seq: n.into(),
                error: invalid(),
            },
        },
    }
}

async fn subscribed(
    m: &Mock,
    id: &SubscriptionId,
    topic: StreamTopic,
    since_seq: Option<SafeU64>,
) -> Test<UnixStream> {
    let mut io = m.accept(true).await?;
    assert_eq!(
        read(&mut io).await?,
        ClientFrame::Subscribe {
            subscription_id: id.clone(),
            topic,
            since_seq
        }
    );
    Ok(io)
}

#[tokio::test]
async fn independent_cancellation_and_deduplication() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let emit =
        Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
    let a = streams
        .subscribe(m.clone(), emit.clone(), None, None, None)
        .await
        .map_err(|_| "default")?;
    let mut first = subscribed(&m, &a, StreamTopic::UsageMicroCard, None).await?;
    assert_eq!(
        streams
            .subscribe(m.clone(), emit.clone(), None, None, None)
            .await,
        Ok(a.clone())
    );
    let b = SubscriptionId::from("explicit");
    let topic = StreamTopic::ComposeDraft {
        draft_id: "draft".into(),
    };
    let zero = Some(SafeU64::ZERO);
    assert_eq!(
        streams
            .subscribe(
                m.clone(),
                emit.clone(),
                Some(topic.clone()),
                zero,
                Some(b.clone())
            )
            .await,
        Ok(b.clone())
    );
    let mut second = subscribed(&m, &b, topic.clone(), zero).await?;
    assert!(matches!(
        streams
            .subscribe(m.clone(), emit.clone(), None, None, Some(b.clone()))
            .await,
        Err(ProtocolError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    send(&mut first, &tick(&a, 7)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(&a, 7)));
    send(&mut second, &draft(&b, 0)).await?;
    send(&mut second, &draft(&b, 1)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(draft(&b, 1)));
    send(&mut first, &tick(&a, 7)).await?;
    send(&mut first, &tick(&a, 8)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(&a, 8)));
    assert_eq!(streams.unsubscribe(None).await, Ok(()));
    assert_eq!(
        read(&mut first).await?,
        ClientFrame::Unsubscribe { subscription_id: a }
    );
    assert_eq!(streams.unsubscribe(None).await, Ok(()));
    send(&mut second, &draft(&b, 2)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(draft(&b, 2)));
    assert_eq!(streams.unsubscribe(Some(b.clone())).await, Ok(()));
    assert_eq!(
        read(&mut second).await?,
        ClientFrame::Unsubscribe { subscription_id: b }
    );
    Ok(())
}

#[tokio::test]
async fn delivery_failure_ends_only_one_stream_and_rejection_is_terminal() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let tx2 = tx.clone();
    let emit = Arc::new(move |frame: &ServerFrame| {
        if matches!(frame, ServerFrame::StreamEvent{seq,..} if seq.get()==2) {
            return Err(unavailable());
        }
        tx.send(frame.clone()).map_err(|_| unavailable())
    });
    let id = streams
        .subscribe(m.clone(), emit, None, None, None)
        .await
        .map_err(|_| "subscribe")?;
    let mut io = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
    send(&mut io, &tick(&id, 1)).await?;
    let mut batch = wire::encode(&tick(&id, 2)).map_err(|_| "failed delivery")?;
    batch.extend(wire::encode(&tick(&id, 3)).map_err(|_| "tail")?);
    io.write_all(&batch).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(&id, 1)));
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(lost(&id)));
    assert!(m.peer.live());
    let emit = Arc::new(move |f: &ServerFrame| tx2.send(f.clone()).map_err(|_| unavailable()));
    // No subsequent subscribe may be required to reap the failed task.
    assert_eq!(streams.unsubscribe(Some(id.clone())).await, Ok(()));
    assert!(streams.retired(&id).await);
    assert!(rx.try_recv().is_err());
    assert!(matches!(
        streams
            .subscribe(m.clone(), emit.clone(), None, None, Some(id.clone()))
            .await,
        Err(ProtocolError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
    let id = streams
        .subscribe(
            m.clone(),
            emit,
            None,
            Some(1.into()),
            Some("replacement".into()),
        )
        .await
        .map_err(|_| "replacement")?;
    let mut resumed = subscribed(&m, &id, StreamTopic::UsageMicroCard, Some(1.into())).await?;
    send(&mut resumed, &tick(&id, 1)).await?;
    send(&mut resumed, &tick(&id, 3)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(&id, 3)));
    send(&mut resumed, &"Rejected").await?;
    assert!(
        matches!(timeout(wire::LIMIT,rx.recv()).await?,Some(ServerFrame::Error{
        error:ProtocolError{code:ErrorCode::Unsupported,..},subscription_id:Some(key),..}) if key==id)
    );
    assert!(
        timeout(Duration::from_millis(200), m.listener.accept())
            .await
            .is_err()
    );
    streams.close().await;
    Ok(())
}

#[tokio::test]
async fn never_starts_on_busy_lock_or_untrusted_binary() -> Test {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let binary = home.join("hex-daemon");
    let host = Host::new(home.clone(), binary.clone());
    let run = home.join(".hexagon/v2/run");
    fs::create_dir_all(&run)?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    let lock = fs::File::create(run.join("daemon.lock"))?;
    lock.try_lock()?;
    assert!(matches!(
        host.peer().await,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    drop(lock);
    symlink("/bin/false", &binary)?;
    assert!(matches!(
        host.peer().await,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    fs::remove_file(&binary)?;
    fs::write(&binary, b"#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o777))?;
    assert!(matches!(
        host.peer().await,
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
    Ok(())
}

// Complete first-launch checks during installation, outside the protocol deadline.
fn install_shell_fixture(path: &std::path::Path, body: &str) -> Test {
    fs::write(
        path,
        format!("#!/bin/sh\nif [ \"$1\" = --fixture-check ]; then echo ready; exit 0; fi\n{body}"),
    )?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    let check = std::process::Command::new(path)
        .arg("--fixture-check")
        .env_clear()
        .current_dir(path.parent().ok_or("fixture parent")?)
        .output()?;
    assert!(check.status.success());
    assert_eq!(check.stdout, b"ready\n");
    Ok(())
}

#[tokio::test]
async fn cancel_during_bootstrap_reaps_only_owned_child() -> Test {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let binary = home.join("hex-daemon");
    install_shell_fixture(&binary, "exec 3>started\nexec /bin/sleep 10\n")?;
    let host = Arc::new(Host::new(home.clone(), binary));
    let client = host.clone();
    let start = tokio::spawn(async move { client.peer().await });
    timeout(wire::LIMIT, async {
        while !home.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert!(host.stop().await.is_ok());
    assert!(matches!(
        start.await?,
        Err(ProtocolError {
            code: ErrorCode::BackendUnavailable,
            ..
        })
    ));
    assert!(host.peer().await.is_err());
    Ok(())
}

#[tokio::test]
async fn wrong_topic_or_id_ends_subscription() -> Test {
    for wrong_topic in [false, true] {
        let m = mock()?;
        let streams = streams::Streams::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let emit =
            Arc::new(move |frame: &ServerFrame| tx.send(frame.clone()).map_err(|_| unavailable()));
        let id = streams
            .subscribe(m.clone(), emit, None, None, None)
            .await
            .map_err(|_| "subscribe")?;
        let mut io = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
        let unexpected = if wrong_topic {
            draft(&id, 1)
        } else {
            tick(&SubscriptionId::from("other"), 1)
        };
        send(&mut io, &unexpected).await?;
        assert!(
            matches!(timeout(wire::LIMIT,rx.recv()).await?,Some(ServerFrame::Error{subscription_id:Some(k),error:ProtocolError{code:ErrorCode::InvalidFrame,..},..}) if k==id)
        );
        streams.close().await;
    }
    Ok(())
}

#[test]
fn command_saturation_preserves_read_and_emergency_capacity() -> Test {
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    let state = Desktop::new(host, Shortcut::default());
    let _full = state.commands.try_acquire_many(8)?;
    assert!(matches!(
        state.permit(&command()),
        Err(ProtocolError {
            code: ErrorCode::RateLimited,
            ..
        })
    ));
    assert!(state.permit(&query()).is_ok());
    let _reads = state.queries.try_acquire_many(24)?;
    assert!(state.permit(&query()).is_err());
    assert!(state.permit(&bridge::emergency()).is_ok());
    Ok(())
}

fn stop_ack(request_id: RequestId, state: CuaRunState) -> ServerFrame {
    ServerFrame::CommandAck {
        request_id,
        result: CommandResponse::CuaEmergencyStopped {
            ack: CuaEmergencyStopAck {
                session_id: None,
                cua_run_id: None,
                outcome: CuaStopOutcome::Stopped,
                scope: CuaStopScope::LocalCuaAndBrowserWriteLeases,
                affected_run_count: 0,
                frozen_within_ms: SafeU64::ZERO,
                state,
                cleanup: ProcessCleanupStatus::Confirmed,
                reason: None,
            },
        },
    }
}

fn press(host: &Host) -> tokio::sync::oneshot::Receiver<(Instant, ServerFrame)> {
    press_with_slot(host, &Arc::new(Semaphore::new(1)))
}

fn press_with_slot(
    host: &Host,
    slots: &Arc<Semaphore>,
) -> tokio::sync::oneshot::Receiver<(Instant, ServerFrame)> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    shortcut::on_key(
        Instant::now(),
        global_hotkey::GlobalHotKeyEvent {
            id: shortcut::chord().id(),
            state: global_hotkey::HotKeyState::Pressed,
        },
        host.current().ok().map(monitor::Lease::test),
        slots,
        move |started, frame| {
            let _ = tx.send((started, frame));
        },
    );
    shortcut::on_key(
        Instant::now(),
        global_hotkey::GlobalHotKeyEvent {
            id: shortcut::chord().id(),
            state: global_hotkey::HotKeyState::Released,
        },
        host.current().ok().map(monitor::Lease::test),
        slots,
        |_, _| {},
    );
    rx
}

#[tokio::test]
async fn deadline_covers_scheduling_and_stalled_handshake() -> Test {
    let m = mock()?;
    let host = Host::new(PathBuf::new(), PathBuf::new());
    host.ready.send_replace(Some(m.peer.clone()));
    let pending = press(&host);
    let (mut io, _) = timeout(wire::LIMIT, m.listener.accept()).await??;
    let (started, reply) = timeout(Duration::from_millis(600), pending).await??;
    assert!(started.elapsed() < Duration::from_millis(600));
    assert!(matches!(
        reply,
        ServerFrame::Error {
            error: ProtocolError {
                code: ErrorCode::BackendUnavailable,
                ..
            },
            ..
        }
    ));
    assert_eq!(io.read(&mut [0]).await?, 0);
    let late = Instant::now() - Duration::from_millis(250);
    assert!(
        shortcut::dispatch(&m.peer, &bridge::emergency(), late)
            .await
            .is_err()
    );
    assert!(
        timeout(Duration::from_millis(50), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn no_cold_start_or_late_delivery_on_key() -> Test {
    let home = tempfile::tempdir()?;
    let host = Host::new(home.path().canonicalize()?, PathBuf::new());
    let pending = press(&host);
    let m = mock()?;
    host.ready.send_replace(Some(m.peer.clone()));
    let (_, result) = timeout(wire::LIMIT, pending).await??;
    assert!(matches!(result, ServerFrame::Error { .. }));
    assert!(!home.path().join(".hexagon").exists());
    assert!(
        timeout(Duration::from_millis(50), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn correlation_requires_matching_operation_and_entity() -> Test {
    let stale = stop_ack("old-session".into(), CuaRunState::PausedForDecision);
    let mut wrong_scope = stop_ack("stop".into(), CuaRunState::PausedForDecision);
    if let ServerFrame::CommandAck {
        result: CommandResponse::CuaEmergencyStopped { ack },
        ..
    } = &mut wrong_scope
    {
        ack.scope = CuaStopScope::SessionOnly;
    }
    let stop = ClientFrame::Command {
        request_id: "stop".into(),
        command: CommandRequest::EmergencyStopCua { session_id: None },
    };
    for (frame, wrong) in [
        (
            query(),
            ServerFrame::QueryResult {
                request_id: "read".into(),
                result: QueryResponse::GroupList { groups: vec![] },
            },
        ),
        (
            command(),
            ServerFrame::CommandAck {
                request_id: "write".into(),
                result: CommandResponse::GroupDeleted {
                    group_id: "bot".into(),
                },
            },
        ),
        (
            command(),
            ServerFrame::CommandAck {
                request_id: "write".into(),
                result: CommandResponse::BotDeleted {
                    bot_id: "other".into(),
                },
            },
        ),
        (stop.clone(), stale),
        (stop, wrong_scope),
        (
            ClientFrame::Command {
                request_id: "cancel".into(),
                command: CommandRequest::CancelTurn {
                    session_id: "new".into(),
                    turn_id: "t".into(),
                },
            },
            ServerFrame::CommandAck {
                request_id: "cancel".into(),
                result: CommandResponse::TurnCancelAck {
                    session_id: "old".into(),
                    turn_id: "t".into(),
                    cleanup: ProcessCleanupStatus::Confirmed,
                },
            },
        ),
    ] {
        let (lane, code) = if matches!(frame, ClientFrame::Query { .. }) {
            (Lane::Query, ErrorCode::InvalidFrame)
        } else {
            (Lane::Command, ErrorCode::UnknownSideEffectInFlight)
        };
        let m = mock()?;
        let reply = exchange(&m, lane, &frame, &wrong).await?;
        assert_eq!(reply.err().map(|e| e.code), Some(code));
        assert!(
            timeout(Duration::from_millis(50), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn stream_handshake_eof_invalidates_bad_proof_stops() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let emit = Arc::new(move |f: &ServerFrame| tx.try_send(f.clone()).map_err(|_| unavailable()));
    let id = streams
        .subscribe(m.clone(), emit.clone(), None, None, None)
        .await
        .map_err(|_| "subscribe")?;
    let mut first = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
    send(&mut first, &tick(&id, 42)).await?;
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(tick(&id, 42)));
    drop(first);
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(lost(&id)));
    let m = mock()?;
    let id = streams
        .subscribe(m.clone(), emit.clone(), None, None, None)
        .await
        .map_err(|_| "new")?;
    let (mut cut, _) = timeout(wire::LIMIT, m.listener.accept()).await??;
    cut.write_all(&[1; 32]).await?;
    cut.read_exact(&mut [0; 64]).await?;
    drop(cut);
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(lost(&id)));
    let m = mock()?;
    let id = streams
        .subscribe(m.clone(), emit, None, None, None)
        .await
        .map_err(|_| "proof")?;
    let mut forged = m.accept(false).await?;
    assert_eq!(forged.read(&mut [0]).await?, 0);
    assert_eq!(timeout(wire::LIMIT, rx.recv()).await?, Some(lost(&id)));
    assert!(
        timeout(Duration::from_millis(150), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_notification_allows_immediate_id_reuse() -> Test {
    terminal_fence(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_before_delivery_fences_cancel_and_reuse_per_id() -> Test {
    terminal_fence(false).await
}

// Simulate a host emit stalled before enqueue, or after enqueue but before
// returning. No JS acknowledgement is needed to release the host barrier.
async fn terminal_fence(enqueue_first: bool) -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let id = SubscriptionId::from("reused");
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let (entered, mut started) = tokio::sync::mpsc::channel(1);
    let (release, wait) = std::sync::mpsc::sync_channel(1);
    let wait = std::sync::Mutex::new(wait);
    let output = tx.clone();
    let emit = Arc::new(move |f: &ServerFrame| {
        let enqueue = || output.try_send(f.clone()).map_err(|_| unavailable());
        if enqueue_first {
            enqueue()?;
        }
        entered.try_send(()).map_err(|_| unavailable())?;
        wait.lock()
            .map_err(|_| unavailable())?
            .recv_timeout(wire::LIMIT)
            .map_err(|_| unavailable())?;
        if !enqueue_first {
            enqueue()?;
        }
        Ok(())
    });
    assert_eq!(
        streams
            .subscribe(m.clone(), emit, None, None, Some(id.clone()))
            .await,
        Ok(id.clone())
    );
    let mut first = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
    send(&mut first, &"Rejected").await?;
    assert_eq!(timeout(wire::LIMIT, started.recv()).await?, Some(()));
    if enqueue_first {
        assert!(matches!(rx.try_recv(), Ok(ServerFrame::Error { .. })));
    } else {
        assert!(rx.try_recv().is_err());
    }

    // Subscribing another ID used to prune the blocked generation.
    let other = SubscriptionId::from("unrelated");
    let emit = Arc::new(move |f: &ServerFrame| tx.try_send(f.clone()).map_err(|_| unavailable()));
    let bound = Duration::from_millis(500);
    let pending = Duration::from_millis(30);
    assert_eq!(
        timeout(
            bound,
            streams.subscribe(m.clone(), emit.clone(), None, None, Some(other.clone()))
        )
        .await?,
        Ok(other.clone())
    );
    let mut independent = subscribed(&m, &other, StreamTopic::UsageMicroCard, None).await?;
    let cancel = streams.unsubscribe(Some(id.clone()));
    tokio::pin!(cancel);
    if !enqueue_first {
        assert!(timeout(pending, &mut cancel).await.is_err());
    }
    let again = streams.subscribe(m.clone(), emit.clone(), None, None, Some(id.clone()));
    tokio::pin!(again);
    assert!(timeout(pending, &mut again).await.is_err());
    assert!(timeout(pending, m.listener.accept()).await.is_err());
    send(&mut independent, &tick(&other, 1)).await?;
    assert_eq!(timeout(bound, rx.recv()).await?, Some(tick(&other, 1)));
    assert_eq!(
        timeout(bound, streams.unsubscribe(Some(other.clone()))).await?,
        Ok(())
    );
    assert_eq!(
        read(&mut independent).await?,
        ClientFrame::Unsubscribe {
            subscription_id: other
        }
    );

    release.send(())?;
    assert_eq!(timeout(bound, again).await?, Ok(id.clone()));
    if !enqueue_first {
        assert!(
            matches!(rx.try_recv(),Ok(ServerFrame::Error{subscription_id:Some(k),..}) if k==id)
        );
        // Let the previous cancellation finish after the replacement is live.
        assert_eq!(timeout(bound, cancel).await?, Ok(()));
    }
    let mut next = subscribed(&m, &id, StreamTopic::UsageMicroCard, None).await?;
    assert_eq!(
        streams
            .subscribe(m.clone(), emit, None, None, Some(id.clone()))
            .await,
        Ok(id.clone())
    );
    send(&mut next, &tick(&id, 2)).await?;
    assert_eq!(timeout(bound, rx.recv()).await?, Some(tick(&id, 2)));
    assert_eq!(streams.unsubscribe(Some(id.clone())).await, Ok(()));
    assert_eq!(
        read(&mut next).await?,
        ClientFrame::Unsubscribe {
            subscription_id: id
        }
    );
    Ok(())
}

#[tokio::test]
async fn anonymous_topics_and_stream_limits() -> Test {
    let m = mock()?;
    let streams = streams::Streams::default();
    let emit = Arc::new(|_: &ServerFrame| Ok(()));
    let topic = Some(StreamTopic::BackendStatus);
    let id = streams
        .subscribe(m.clone(), emit.clone(), topic.clone(), None, None)
        .await
        .map_err(|_| "first")?;
    assert_eq!(
        streams
            .subscribe(m.clone(), emit.clone(), topic.clone(), None, None)
            .await,
        Ok(id.clone())
    );
    assert!(matches!(
        streams
            .subscribe(
                m.clone(),
                emit.clone(),
                topic.clone(),
                Some(9.into()),
                Some(id.clone())
            )
            .await,
        Err(ProtocolError {
            code: ErrorCode::Conflict,
            ..
        })
    ));
    assert!(serde_json::from_str::<StreamTopic>(r#"{"kind":"unknown"}"#).is_err());
    for n in 1..crate::streams::MAX_STREAMS {
        assert!(
            streams
                .subscribe(
                    m.clone(),
                    emit.clone(),
                    None,
                    None,
                    Some(SubscriptionId::new(n.to_string()))
                )
                .await
                .is_ok()
        );
    }
    assert!(matches!(
        streams.subscribe(m.clone(), emit, None, None, None).await,
        Err(ProtocolError {
            code: ErrorCode::RateLimited,
            ..
        })
    ));
    streams.close().await;
    Ok(())
}

#[test]
fn local_main_only_and_origin_separation() -> Test {
    for (raw, embedded, dev) in [
        ("tauri://localhost/", true, false),
        ("http://localhost:1420/", false, cfg!(debug_assertions)),
        ("http://localhost:5173/", false, false),
        ("https://localhost:1420/", false, false),
        ("tauri://user@localhost/", false, false),
        ("tauri://localhost.test/", false, false),
        ("https://example.com/", false, false),
        ("tauri://localhost:8080/", false, false),
        ("file:///index.html", false, false),
        ("blob:tauri://localhost/asset", false, false),
        ("data:image/png;base64,iVBORw0KGgo=", false, false),
        ("http://127.0.0.1:1420/", false, false),
    ] {
        let url = tauri::Url::parse(raw)?;
        for (mode, ok) in [(true, embedded), (false, dev)] {
            assert_eq!(trust::allowed("main", "main", &url, mode), ok);
            assert!(!trust::allowed("other", "main", &url, mode));
            assert!(!trust::allowed("main", "other", &url, mode));
        }
    }
    Ok(())
}

#[test]
fn bundled_sidecar_requires_pinned_bytes_and_stable_identity() -> Test {
    let tmp = tempfile::tempdir()?;
    let dir = tmp
        .path()
        .canonicalize()?
        .join("Fixture.app/Contents/MacOS");
    fs::create_dir_all(&dir)?;
    let bin = dir.join("hex-daemon");
    fs::write(&bin, b"abc")?;
    let pin = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert!(trust::bundled(&bin, None).is_err());
    assert!(trust::bundled(&bin, Some("incorrect")).is_err());
    let id = trust::bundled(&bin, Some(pin)).map_err(|_| "valid fixture")?;
    let other = tmp.path().join("hex-daemon");
    fs::rename(&bin, &other)?;
    assert!(trust::bundled(&other, Some(pin)).is_err());
    fs::write(&bin, b"abd")?;
    assert!(id.check(&bin).is_err());
    assert!(trust::bundled(&bin, Some(pin)).is_err());
    fs::remove_file(&bin)?;
    symlink(other, &bin)?;
    assert!(trust::bundled(&bin, Some(pin)).is_err());
    Ok(())
}

#[tokio::test]
async fn callback_budget_includes_handshake_delay_and_one_press_sends_once() -> Test {
    let m = mock()?;
    let host = Host::new(PathBuf::new(), PathBuf::new());
    host.ready.send_replace(Some(m.peer.clone()));
    let pending = press(&host);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let mut io = m.accept(true).await?;
    let ClientFrame::Command {
        request_id,
        command: CommandRequest::EmergencyStopCua { session_id: None },
    } = read(&mut io).await?
    else {
        return Err("wrong operation".into());
    };
    let received = Instant::now();
    send(
        &mut io,
        &stop_ack(request_id, CuaRunState::PausedForDecision),
    )
    .await?;
    let (started, reply) = timeout(wire::LIMIT, pending).await??;
    assert!(
        (Duration::from_millis(60)..=bridge::BUDGET).contains(&received.duration_since(started))
    );
    assert!(matches!(reply, ServerFrame::CommandAck { .. }));
    assert!(
        timeout(Duration::from_millis(50), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn stale_session_or_run_does_not_confirm_cua() {
    let snapshot = CuaRunSnapshot {
        cua_run_id: "old-run".into(),
        session_id: "old-session".into(),
        host_id: ExecutionHostId::local(),
        target: CuaTarget::BuiltinBrowser {
            target_id: "one".into(),
            url: "about:blank".into(),
        },
        state: CuaRunState::PausedForDecision,
        status_summary: String::new(),
        decision_prompt: None,
        started_at_ms: SafeU64::ZERO,
        updated_at_ms: SafeU64::ZERO,
    };
    assert!(!pair::query(
        &QueryRequest::GetCuaRun {
            session_id: "current".into()
        },
        &QueryResponse::CuaRun {
            run: Some(snapshot.clone())
        }
    ));
    let ack = CommandResponse::CuaControlAck { snapshot };
    assert!(!pair::command(
        &CommandRequest::ControlCuaRun {
            cua_run_id: "new-run".into(),
            action: CuaControlAction::Terminate
        },
        &ack
    ));
    assert!(!pair::command(
        &CommandRequest::EmergencyStopCua { session_id: None },
        &ack
    ));
}

#[tokio::test]
async fn concurrent_presses_share_one_slot_without_replay() -> Test {
    let m = mock()?;
    let host = Host::new(PathBuf::new(), PathBuf::new());
    host.ready.send_replace(Some(m.peer.clone()));
    let slot = Arc::new(Semaphore::new(1));
    let first = press_with_slot(&host, &slot);
    let mut io = m.accept(true).await?;
    let ClientFrame::Command {
        request_id,
        command: CommandRequest::EmergencyStopCua { session_id: None },
    } = read(&mut io).await?
    else {
        return Err("wrong command".into());
    };
    let (_, second) = timeout(Duration::from_millis(500), press_with_slot(&host, &slot)).await??;
    assert!(matches!(
        second,
        ServerFrame::Error {
            error: ProtocolError {
                code: ErrorCode::RateLimited,
                ..
            },
            ..
        }
    ));
    send(
        &mut io,
        &stop_ack(request_id, CuaRunState::PausedForDecision),
    )
    .await?;
    assert!(matches!(
        timeout(wire::LIMIT, first).await??.1,
        ServerFrame::CommandAck { .. }
    ));
    assert_eq!(slot.available_permits(), 1);
    assert!(
        timeout(Duration::from_millis(60), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

async fn exchange(
    m: &Mock,
    lane: Lane,
    frame: &ClientFrame,
    response: &ServerFrame,
) -> Test<Result<ServerFrame>> {
    let (reply, server) = tokio::join!(lane.call(&m.peer, frame), async {
        let mut io = m.accept(true).await?;
        assert_eq!(&read(&mut io).await?, frame);
        send(&mut io, response).await?;
        m.held.lock().await.push(io);
        Test::Ok(())
    });
    server?;
    // Drain Lease::park's first watch read on the current-thread queue before a test queues a writer.
    tokio::spawn(async {}).await?;
    Ok(reply)
}

fn summary(workspace: WorkspaceScope) -> SessionSummary {
    SessionSummary {
        session_id: "session".into(),
        host_id: ExecutionHostId::local(),
        title: String::new(),
        target: SessionTarget::DirectBot {
            bot_id: "bot".into(),
        },
        workspace,
        last_seq: 1.into(),
        is_running: false,
        active_cua_state: None,
        created_at_ms: SafeU64::ZERO,
        updated_at_ms: SafeU64::ZERO,
        pinned: false,
        archived: false,
        is_instant: false,
        has_needs_you: false,
        permission_mode: hex_protocol::SessionPermissionMode::default(),
        parent_session_id: None,
        forked_from_seq: None,
        avatar_hash: None,
    }
}

#[tokio::test]
async fn workspace_replies_bind_immutable_hashes_not_display_metadata() -> Test {
    let repo = |hash: &str, dirty| WorkspaceScope::GitRepo {
        scope_id: "scope".into(),
        common_dir_hash: Sha256Hex::new(hash.repeat(64)),
        display_name: "repo".into(),
        branch: None,
        dirty_count: dirty,
    };
    let directory = |hash: &str, name: &str| WorkspaceScope::Directory {
        scope_id: "scope".into(),
        dir_hash: Sha256Hex::new(hash.repeat(64)),
        display_name: name.into(),
    };
    for (workspace, mismatch, updated) in [
        (repo("a", 0), repo("b", 0), repo("a", 2)),
        (
            directory("c", "before"),
            directory("d", "before"),
            directory("c", "after"),
        ),
    ] {
        let session = summary(workspace.clone());
        let session_id = session.session_id;
        for command in [
            CommandRequest::CreateSession {
                target: session.target,
                workspace: workspace.clone(),
                title: None,
                is_instant: false,
            },
            CommandRequest::BindWorkspace {
                session_id: session_id.clone(),
                workspace: workspace.clone(),
            },
            CommandRequest::SwitchWorkspace {
                session_id: session_id.clone(),
                workspace,
            },
        ] {
            let created = matches!(command, CommandRequest::CreateSession { .. });
            let frame = ClientFrame::Command {
                request_id: "bind".into(),
                command,
            };
            for (scope, valid) in [(&mismatch, false), (&updated, true)] {
                let result = if created {
                    CommandResponse::SessionCreated {
                        session: summary(scope.clone()),
                    }
                } else {
                    CommandResponse::WorkspaceUpdated {
                        session_id: session_id.clone(),
                        workspace: scope.clone(),
                        seq: 1.into(),
                    }
                };
                let ack = ServerFrame::CommandAck {
                    request_id: "bind".into(),
                    result,
                };
                let reply = exchange(mock()?.as_ref(), Lane::Command, &frame, &ack).await?;
                if valid {
                    assert_eq!(reply, Ok(ack));
                } else {
                    assert!(matches!(
                        reply,
                        Err(ProtocolError {
                            code: ErrorCode::UnknownSideEffectInFlight,
                            ..
                        })
                    ));
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn load_session_checks_every_entry_and_nested_trace() -> Test {
    let summary = summary(WorkspaceScope::Unbound);
    let frame = ClientFrame::Query {
        request_id: "load".into(),
        query: QueryRequest::LoadSession {
            session_id: summary.session_id.clone(),
            since_seq: None,
            limit: None,
        },
    };
    for (entry_id, trace_id, valid) in [
        ("session", "session", true),
        ("other", "session", false),
        ("session", "other", false),
        ("other", "other", false),
    ] {
        let trace = SwitchoverTraceEvent {
            session_id: trace_id.into(),
            turn_id: "turn".into(),
            bot_id: "bot".into(),
            from_attempt_epoch: 0.into(),
            to_attempt_epoch: 1.into(),
            from_backend_id: "old".into(),
            from_model_id: "model".into(),
            to_backend_id: None,
            to_model_id: None,
            reason: SwitchoverReason::ManualSwitch,
            handoff_used: false,
            synced_through_seq: None,
            timestamp_ms: SafeU64::ZERO,
            summary: String::new(),
        };
        let entries = vec![
            TimelineEntry {
                seq: 0.into(),
                session_id: summary.session_id.clone(),
                timestamp_ms: SafeU64::ZERO,
                kind: TimelineEntryKind::UserMessage {
                    steered_turn_id: None,
                    text: String::new(),
                    attachments: vec![],
                    mentions: vec![],
                    reply_to: None,
                },
            },
            TimelineEntry {
                seq: 1.into(),
                session_id: entry_id.into(),
                timestamp_ms: SafeU64::ZERO,
                kind: TimelineEntryKind::SwitchoverNotice { trace },
            },
        ];
        let snapshot = Box::new(CanonicalSessionSnapshot {
            summary: summary.clone(),
            from_seq: 0.into(),
            head_seq: 1.into(),
            truncated: false,
            entries,
            active_turns: vec![],
            active_cua: None,
            context_usage: None,
            proposed_plans: vec![],
        });
        let response = ServerFrame::QueryResult {
            request_id: "load".into(),
            result: QueryResponse::SessionLoaded { snapshot },
        };
        let reply = exchange(mock()?.as_ref(), Lane::Query, &frame, &response).await?;
        if valid {
            assert_eq!(reply, Ok(response));
        } else {
            assert!(matches!(
                reply,
                Err(ProtocolError {
                    code: ErrorCode::InvalidFrame,
                    ..
                })
            ));
        }
    }
    Ok(())
}

fn lost(id: &SubscriptionId) -> ServerFrame {
    ServerFrame::Error {
        subscription_id: Some(id.clone()),
        request_id: None,
        error: unavailable(),
    }
}
