mod navigation;
use super::*;
use tokio::sync::mpsc;

pub(super) fn status(s: &str, nested: &str) -> StreamPayload {
    StreamPayload::BrowserStatus {
        event: BrowserStatusEvent {
            screencast_active: None,
            session_id: s.into(),
            state: BrowserSessionLifecycleState::Ready,
            latest_frame: Some(frame(nested)),
            cleanup: None,
            reason: Some("offline".into()),
            updated_at_ms: SafeU64::MAX,
        },
    }
}

fn osc(p: &str, seq: u32) -> StreamPayload {
    StreamPayload::PtyOutput {
        event: PtyStreamEvent::Osc7501 {
            seq: seq.into(),
            event: Osc7501Event {
                pty_session_id: p.into(),
                phase: Osc7501CommandPhase::CommandCompleted,
                status_text: "done".into(),
                truncated: true,
                exit_code: Some(0),
                command_label: None,
                duration_ms: Some(42.into()),
                observed_at_ms: SafeU64::MAX,
            },
        },
    }
}

fn exited(p: &str, seq: u32) -> StreamPayload {
    StreamPayload::PtyOutput {
        event: PtyStreamEvent::Exited {
            pty_session_id: p.into(),
            seq: seq.into(),
            exit_code: Some(0),
            cleanup: ProcessCleanupStatus::Confirmed,
            timestamp_ms: SafeU64::MAX,
        },
    }
}

fn sample(topic: &StreamTopic, id: &str, n: u32) -> ServerFrame {
    if topic == &browser() {
        event(id, n, status("s", "s"))
    } else {
        event(id, n, output(n, "界\r\n".into()))
    }
}

type Submission = (ServerFrame, Option<mpsc::Sender<bool>>);

// Model the WK evaluation completion, not a JS response on the wire.
pub(super) struct Pipe {
    pub io: UnixStream,
    id: SubscriptionId,
    rx: mpsc::Receiver<Submission>,
}

async fn start(
    d: &Desktop,
    topic: StreamTopic,
    id: Option<SubscriptionId>,
    since: Option<SafeU64>,
) -> Test<(SubscriptionId, mpsc::Receiver<Submission>)> {
    let (tx, rx) = mpsc::channel(2);
    let id = d
        .streams
        .subscribe_with_receipt(
            d.page(),
            d.host.clone(),
            Arc::new(move |f| {
                let (signal, wait) = mpsc::channel(1);
                let paced = matches!(f, ServerFrame::StreamEvent { .. });
                tx.try_send((f.clone(), paced.then_some(signal)))
                    .map_err(|_| unavailable())?;
                Ok(paced.then_some(wait))
            }),
            Some(topic),
            since,
            id,
        )
        .await
        .map_err(|e| format!("subscribe: {e:?}"))?;
    Ok((id, rx))
}

impl Pipe {
    pub async fn open(
        m: &Mock,
        d: &Desktop,
        topic: StreamTopic,
        id: &str,
        since: Option<SafeU64>,
    ) -> Test<Self> {
        let (key, rx) = start(d, topic.clone(), Some(id.into()), since).await?;
        assert_eq!(key, SubscriptionId::from(id));
        Self::accept(m, key, rx, topic, since).await
    }

    async fn accept(
        m: &Mock,
        id: SubscriptionId,
        rx: mpsc::Receiver<Submission>,
        topic: StreamTopic,
        since: Option<SafeU64>,
    ) -> Test<Self> {
        let io = subscribed(m, &id, topic, since).await?;
        Ok(Self { io, id, rx })
    }

    async fn next(&mut self) -> Test<Submission> {
        timeout(wire::LIMIT, self.rx.recv())
            .await?
            .ok_or_else(|| "missing delivery".into())
    }

    async fn hold(&mut self, frame: &ServerFrame) -> Test<mpsc::Sender<bool>> {
        send(&mut self.io, frame).await?;
        let (received, signal) = self.next().await?;
        assert_eq!(received, *frame);
        signal.ok_or_else(|| "missing receipt".into())
    }

    pub async fn deliver(&mut self, frame: &ServerFrame) -> Test {
        self.hold(frame).await?.try_send(true)?;
        Ok(())
    }

    pub async fn terminal(&mut self, expected: ServerFrame) -> Test {
        let (received, signal) = self.next().await?;
        assert_eq!(received, expected);
        assert!(signal.is_none());
        assert!(timeout(wire::LIMIT, self.rx.recv()).await?.is_none());
        Ok(())
    }

    pub async fn cancel(&mut self, d: &Desktop) -> Test {
        assert_eq!(d.streams.unsubscribe(Some(self.id.clone())).await, Ok(()));
        assert_eq!(
            read(&mut self.io).await?,
            ClientFrame::Unsubscribe {
                subscription_id: self.id.clone()
            }
        );
        assert!(self.rx.recv().await.is_none());
        Ok(())
    }
}

fn error(id: &str, error: ProtocolError) -> ServerFrame {
    ServerFrame::Error {
        request_id: None,
        subscription_id: Some(id.into()),
        error,
    }
}

#[tokio::test]
async fn cursors_paced_delivery_backpressure_and_cancel() -> Test {
    let m = mock()?;
    for topic in [browser(), pty()] {
        let d = desktop(&m);
        let mut a = Pipe::open(&m, &d, topic.clone(), "a", Some(5.into())).await?;
        for n in [4, 5] {
            send(&mut a.io, &sample(&topic, "a", n)).await?;
        }
        let stalled = a.hold(&sample(&topic, "a", 6)).await?;
        send(&mut a.io, &sample(&topic, "a", 6)).await?;
        let next = if topic == browser() {
            sample(&topic, "a", 91)
        } else {
            event("a", 7, osc("p", 7))
        };
        send(&mut a.io, &next).await?;
        assert!(
            timeout(Duration::from_millis(20), a.rx.recv())
                .await
                .is_err()
        );
        stalled.try_send(true)?;
        let (actual, done) = a.next().await?;
        assert_eq!(actual, next);
        done.ok_or("receipt")?.try_send(true)?;
        let last = if topic == pty() {
            event("a", 8, exited("p", 8))
        } else {
            sample(&topic, "a", 92)
        };
        let wait = a.hold(&last).await?;
        a.cancel(&d).await?;
        assert!(wait.try_send(true).is_err());

        let mut b = Pipe::open(&m, &d, topic.clone(), "b", None).await?;
        b.hold(&sample(&topic, "b", 1)).await?.try_send(false)?;
        b.terminal(error("b", unavailable())).await?;
        assert!(d.streams.retired(&b.id).await && m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn reject_wrong_channel_owner_id_sequence_or_gap() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut other = output(1, "untrusted".into());
    if let StreamPayload::PtyOutput {
        event: PtyStreamEvent::OutputChunk { pty_session_id, .. },
    } = &mut other
    {
        *pty_session_id = "foreign".into();
    }
    for (topic, frame) in [
        (browser(), event("a", 1, status("other", "s"))),
        (browser(), event("a", 1, status("s", "other"))),
        (browser(), sample(&pty(), "a", 1)),
        (browser(), sample(&browser(), "b", 1)),
        (pty(), sample(&browser(), "a", 1)),
        (pty(), sample(&pty(), "b", 1)),
        (pty(), event("a", 1, other)),
        (pty(), event("a", 1, osc("other", 1))),
        (pty(), event("a", 1, exited("other", 1))),
        (pty(), event("a", 1, output(2, String::new()))),
        (pty(), event("a", 1, osc("p", 2))),
        (pty(), event("a", 1, exited("p", 2))),
        (pty(), sample(&pty(), "a", 2)),
    ] {
        let mut stream = Pipe::open(&m, &d, topic, "a", Some(0.into())).await?;
        send(&mut stream.io, &frame).await?;
        stream.terminal(error("a", invalid())).await?;
        assert!(m.peer.live());
    }
    Ok(())
}

async fn retired(d: &Desktop, id: &SubscriptionId, topic: &StreamTopic) {
    assert!(d.streams.retired(id).await);
    assert_eq!(
        d.streams
            .subscribe(
                d.host.clone(),
                Arc::new(|_| Ok(())),
                Some(topic.clone()),
                None,
                Some(id.clone())
            )
            .await
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Conflict)
    );
}

#[tokio::test]
async fn resync_is_verbatim_terminal_and_isolates_old_tail() -> Test {
    for topic in [browser(), pty()] {
        let m = mock()?;
        let d = desktop(&m);
        let mut old = Pipe::open(&m, &d, topic.clone(), "old", Some(2.into())).await?;
        let resync = ServerFrame::ResyncRequired {
            subscription_id: old.id.clone(),
            reason: "缺口 / stale".into(),
            current_head_seq: 51.into(),
        };
        let mut bytes = wire::encode(&resync).map_err(|_| "resync")?;
        bytes.extend(wire::encode(&sample(&topic, "old", 3)).map_err(|_| "tail")?);
        old.io.write_all(&bytes).await?;
        old.terminal(resync).await?;
        retired(&d, &old.id, &topic).await;
        let mut new = Pipe::open(&m, &d, topic.clone(), "new", Some(51.into())).await?;
        send(&mut new.io, &sample(&topic, "new", 51)).await?;
        new.deliver(&sample(&topic, "new", 52)).await?;
        new.cancel(&d).await?;
        assert!(m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn epoch_or_eof_clears_both_ids_reauthenticates_and_starts_fresh() -> Test {
    for (trigger, epoch_failure) in [
        (browser(), true),
        (pty(), true),
        (browser(), false),
        (pty(), false),
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let input = d.host.test_child(m.peer.clone()).await?;
        let mut a = Pipe::open(&m, &d, browser(), "browser", None).await?;
        let mut b = Pipe::open(&m, &d, pty(), "pty", None).await?;
        let (first, second, other) = if trigger == browser() {
            (&mut a, &mut b, pty())
        } else {
            (&mut b, &mut a, browser())
        };
        let slow = second.hold(&sample(&other, second.id.as_str(), 1)).await?;
        send(&mut second.io, &sample(&other, second.id.as_str(), 2)).await?;
        if epoch_failure {
            let mut stale = sample(&trigger, first.id.as_str(), 1);
            if let ServerFrame::StreamEvent {
                daemon_instance_epoch,
                ..
            } = &mut stale
            {
                *daemon_instance_epoch = 7.into();
            }
            send(&mut first.io, &stale).await?;
        } else {
            first.io.shutdown().await?;
        }
        for pipe in [&mut a, &mut b] {
            pipe.terminal(lost(&pipe.id)).await?;
        }
        assert!(slow.try_send(true).is_err());
        assert!(!m.peer.live() && d.host.current().is_err());
        let (connected, server) = tokio::join!(d.host.peer(), async {
            let mut io = m.accept(true).await?;
            let id = preview(&mut io, 7, 0).await?;
            send(&mut io, &global(&id, 7, 0, 0)).await?;
            Test::Ok(io)
        });
        let mut monitor = server?;
        let fresh = connected.map_err(|_| "reconnect")?;
        assert_eq!(fresh.epoch, 7.into());
        assert!(!Arc::ptr_eq(&m.peer, &fresh));
        for (topic, old, new) in [
            (browser(), &a.id, "fresh-browser"),
            (pty(), &b.id, "fresh-pty"),
        ] {
            retired(&d, old, &topic).await;
            let mut pipe = Pipe::open(&m, &d, topic.clone(), new, None).await?;
            let mut current = sample(&topic, new, 1);
            if let ServerFrame::StreamEvent {
                daemon_instance_epoch,
                ..
            } = &mut current
            {
                *daemon_instance_epoch = fresh.epoch;
            }
            pipe.deliver(&current).await?;
            pipe.cancel(&d).await?;
        }
        d.host.begin_close();
        assert_eq!(timeout(wire::LIMIT, monitor.read(&mut [0])).await??, 0);
        drop(input);
        timeout(wire::LIMIT, async {
            while d.host.ready.borrow().is_some() {
                d.host.reap();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert_eq!(d.host.stop().await, Ok(()));
    }
    Ok(())
}

pub(super) async fn read_status(d: &Desktop, io: &mut UnixStream, n: u32) -> Test<Duration> {
    let id = RequestId::new(n.to_string());
    let q = ClientFrame::Query {
        request_id: id.clone(),
        query: diag_query(),
    };
    let reply = ServerFrame::QueryResult {
        request_id: id,
        result: diagnostics("offline".into()),
    };
    let started = Instant::now();
    let (result, server) = tokio::join!(d.request(Lane::Query, q.clone()), async {
        assert_eq!(read(io).await?, q);
        send(io, &reply).await
    });
    let elapsed = started.elapsed();
    server?;
    assert_eq!(result, Ok(reply));
    Ok(elapsed)
}

// No actual keypress or freeze: measure invocation of Shortcut::on_event
// through proof, scheduling, UDS write and complete mock ClientFrame decode.
pub(super) async fn measure_press(
    m: &Mock,
    key: &Shortcut,
    slots: &Arc<Semaphore>,
) -> Test<Duration> {
    let started = Instant::now();
    let pending = native_press(key, slots);
    let mut io = m.accept(true).await?;
    let frame = read(&mut io).await?;
    let elapsed = started.elapsed();
    let ClientFrame::Command {
        request_id,
        command: C::EmergencyStopCua { session_id: None },
    } = frame
    else {
        return Err("unexpected command during pressure".into());
    };
    let ack = outcome(request_id, CuaStopOutcome::Stopped);
    send(&mut io, &ack).await?;
    assert_eq!(timeout(wire::LIMIT, pending).await??, ack);
    assert!(
        elapsed < bridge::BUDGET,
        "callback to mock decode {elapsed:?}"
    );
    Ok(elapsed)
}

const BURST: u32 = 16;
const SAMPLES: u32 = 32;

async fn burst(pipe: &mut Pipe, round: u32) -> Test {
    let chunk = |n| event("busy", n, output(n, "x".repeat(8192)));
    let start = round * BURST + 1;
    let (writer, reader) = tokio::join!(
        async {
            for n in start..start + BURST {
                send(&mut pipe.io, &chunk(n)).await?;
            }
            Test::Ok(())
        },
        async {
            for n in start..start + BURST {
                let (frame, receipt) = timeout(wire::LIMIT, pipe.rx.recv())
                    .await?
                    .ok_or("lost output")?;
                assert_eq!(frame, chunk(n));
                receipt.ok_or("missing paced delivery")?.try_send(true)?;
            }
            Test::Ok(())
        }
    );
    writer?;
    reader
}

#[tokio::test]
async fn only_authoritative_cua_arms_shortcut_under_pty_pressure() -> Test {
    let m = mock()?;
    let d = Arc::new(desktop(&m));
    let mut w = watch(&m, 0, 0).await?;
    let (tx, mut changes) = mpsc::channel(2);
    let key = Shortcut::mock(move |value| tx.try_send(value).is_ok());
    let slots = Arc::new(Semaphore::new(1));
    let mut browser = Pipe::open(&m, &d, browser(), "browser", None).await?;
    let mut terminal = Pipe::open(&m, &d, pty(), "busy", Some(0.into())).await?;
    browser
        .deliver(&event("browser", 1, status("s", "s")))
        .await?;
    w.quiet().await;
    assert!(key.bound().is_none() && changes.try_recv().is_err());
    assert!(native_press(&key, &slots).await.is_err());
    assert!(
        timeout(Duration::from_millis(20), m.listener.accept())
            .await
            .is_err()
    );

    w.event(18, 1).await?;
    w.apply(&key).await?;
    let ack = w.ack(18, true).await?;
    send(&mut w.io, &ack).await?;
    assert_eq!(changes.try_recv(), Ok(true));
    let mut closed = status("s", "s");
    if let StreamPayload::BrowserStatus { event } = &mut closed {
        event.state = BrowserSessionLifecycleState::Closed;
        event.latest_frame = None;
    }
    let stalled = browser.hold(&event("browser", 2, closed)).await?;
    w.quiet().await;
    assert!(key.bound().is_some() && changes.try_recv().is_err());

    // Warm exactly one read connection, then hold all five ordinary write
    // sockets awaiting ACKs. No competing accept can be mistaken for stop.
    let q = ClientFrame::Query {
        request_id: "warm".into(),
        query: diag_query(),
    };
    let reply = ServerFrame::QueryResult {
        request_id: "warm".into(),
        result: diagnostics("warm".into()),
    };
    let (result, server) = tokio::join!(d.request(Lane::Query, q.clone()), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, q);
        send(&mut io, &reply).await?;
        Test::Ok(io)
    });
    let mut reader = server?;
    assert_eq!(result, Ok(reply));
    let mut held = Vec::new();
    for i in 0..5 {
        let state = d.clone();
        let id = RequestId::new(format!("held{i}"));
        let request = ClientFrame::Command {
            request_id: id.clone(),
            command: input("x".into()),
        };
        let write = request.clone();
        let task = tokio::spawn(async move { state.request(Lane::Command, write).await });
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, request);
        held.push((task, io, id));
    }
    assert_eq!(d.request(Lane::Command, command()).await, Err(busy()));
    let mut stops = vec![];
    let mut reads = vec![];
    let started = Instant::now();
    for round in 0..SAMPLES {
        let (load, stop, query) = tokio::join!(biased;
            burst(&mut terminal,round),
            measure_press(&m,&key,&slots),
            read_status(&d,&mut reader,round)
        );
        load?;
        stops.push(stop?.as_micros());
        reads.push(query?.as_micros());
    }
    let elapsed = started.elapsed();
    assert!(held.iter().all(|(task, _, _)| !task.is_finished()));
    for (task, mut io, request_id) in held {
        let response = ServerFrame::CommandAck {
            request_id,
            result: A::PtyInputAccepted {
                pty_session_id: "p".into(),
                lane: PtyInputLane::Express,
                accepted_bytes: 1.into(),
            },
        };
        send(&mut io, &response).await?;
        assert_eq!(task.await?, Ok(response));
        m.held.lock().await.push(io);
    }
    stalled.try_send(true)?;
    w.quiet().await;
    assert!(key.bound().is_some() && changes.try_recv().is_err());
    w.event(19, 0).await?;
    w.apply(&key).await?;
    assert_eq!(changes.try_recv(), Ok(false));
    browser
        .deliver(&event("browser", 3, status("s", "s")))
        .await?;
    w.quiet().await;
    assert!(changes.try_recv().is_err() && key.bound().is_none());
    assert!(
        timeout(Duration::from_millis(20), m.listener.accept())
            .await
            .is_err()
    );
    browser.cancel(&d).await?;
    terminal.cancel(&d).await?;
    m.peer.end(wire::End::Shutdown);
    w.task.await?;
    stops.sort_unstable();
    reads.sort_unstable();
    record(
        "pressure.txt",
        format!(
            "{} frames x 8192 in {elapsed:?}\nstop us {stops:?}\nread us {reads:?}\n",
            BURST * SAMPLES
        ),
    )
}

#[tokio::test]
async fn per_stream_refusals_keep_the_peer_and_recovery_hint() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    for (topic, code) in [
        (browser(), ErrorCode::BrowserUnavailable),
        (pty(), ErrorCode::RateLimited),
    ] {
        let mut pipe = Pipe::open(&m, &d, topic, "refused", None).await?;
        let reply = error(
            "refused",
            ProtocolError::new(code, "offline")
                .with_retryable(true)
                .with_recovery_action(ErrorRecoveryAction::RetryAfterMs {
                    delay_ms: 1000.into(),
                })
                .with_details("unavailable"),
        );
        send(&mut pipe.io, &reply).await?;
        pipe.terminal(reply).await?;
        assert!(m.peer.live());
    }
    Ok(())
}
