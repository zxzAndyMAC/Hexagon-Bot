use super::*;
use serde_json::json;

const SESSION: &str = "01960c1a-7b2e-7a11-8f30-1a2b3c4d5e91";

fn command(id: &RequestId, command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: id.clone(),
        command,
    }
}

fn open() -> C {
    C::OpenBrowserSession {
        session_id: SESSION.into(),
        viewport: Some(BrowserViewport::default()),
    }
}

fn navigate() -> C {
    C::NavigateBrowser {
        session_id: SESSION.into(),
        action: BrowserNavigationAction::Reload,
    }
}

// Frozen wire/mod.rs::failure, independently spelled out to catch tag/shape drift.
fn rejection(id: &RequestId, code: &str, message: &str) -> serde_json::Value {
    json!({"type":"error","request_id":id,"subscription_id":null,
        "error":{"code":code,"message":message,"retryable":false,
        "recovery_action":{"kind":"none"},"details":null}})
}

#[tokio::test]
async fn navigation_after_refused_open_preserves_wire_errors_on_both_sockets() -> Test {
    let m = mock()?;
    let d = Arc::new(desktop(&m));
    let id = RequestId::from(uuid::Uuid::now_v7().to_string());
    let req = command(&id, open());
    let (result, server) = tokio::join!(d.request(Lane::Command, req.clone()), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, req);
        send(
            &mut io,
            &rejection(&id, "validation_failed", "ValidationFailed"),
        )
        .await?;
        Test::Ok(io)
    });
    let mut io = server?;
    assert_eq!(
        result,
        Err(ProtocolError::new(
            ErrorCode::ValidationFailed,
            "ValidationFailed"
        ))
    );
    // Hold a fresh call on the parked socket, forcing the other navigation
    // through a second application proof, without replacing the Peer.
    let start = || {
        let d = d.clone();
        let id = RequestId::from(uuid::Uuid::now_v7().to_string());
        let q = command(&id, navigate());
        let call = q.clone();
        (
            id,
            q,
            tokio::spawn(async move { d.request(Lane::Command, call).await }),
        )
    };
    let (a, first, t1) = start();
    assert_eq!(read(&mut io).await?, first);
    let (b, second, t2) = start();
    let mut other = m.accept(true).await?;
    assert_eq!(read(&mut other).await?, second);
    for (socket, id, task) in [(&mut other, b, t2), (&mut io, a, t1)] {
        let body = rejection(&id, "unauthorized", "Unauthorized");
        send(socket, &body).await?;
        let error = task.await?.err().ok_or("accepted refusal")?;
        assert_eq!(serde_json::to_value(error)?, body["error"]);
    }
    assert!(m.peer.live());
    Ok(())
}

#[tokio::test]
async fn slow_browser_replies_cover_first_byte_prefix_and_body() -> Test {
    let m = mock()?;
    let d = Arc::new(desktop(&m));
    let mut w = watch(&m, 0, 1).await?;
    let key = Shortcut::mock(|_| true);
    w.apply(&key).await?;
    let ack = w.ack(17, true).await?;
    send(&mut w.io, &ack).await?;
    let mut calls = vec![];
    for (n, c) in [
        open(),
        navigate(),
        C::CaptureBrowserFrame {
            session_id: SESSION.into(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        let id = RequestId::from(uuid::Uuid::now_v7().to_string());
        let q = command(&id, c);
        let desktop = d.clone();
        let call = q.clone();
        let task = tokio::spawn(async move { desktop.request(Lane::Command, call).await });
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, q);
        let (reply, split) = match n {
            0 => (
                ServerFrame::CommandAck {
                    request_id: id,
                    result: A::BrowserSessionOpened {
                        session_id: SESSION.into(),
                        state: BrowserSessionLifecycleState::Ready,
                        viewport: BrowserViewport::default(),
                    },
                },
                0,
            ),
            1 => (
                ServerFrame::Error {
                    request_id: Some(id),
                    subscription_id: None,
                    error: ProtocolError::new(ErrorCode::BrowserUnavailable, "BrowserUnavailable")
                        .with_details("No active browser")
                        .with_retryable(true)
                        .with_recovery_action(ErrorRecoveryAction::RetryAfterMs {
                            delay_ms: 250.into(),
                        }),
                },
                1,
            ),
            _ => (
                ServerFrame::CommandAck {
                    request_id: id,
                    result: A::BrowserFrameCaptured {
                        frame: frame(SESSION),
                    },
                },
                12,
            ),
        };
        let data = wire::encode(&reply).map_err(|_| "encode")?;
        io.write_all(&data[..split]).await?;
        calls.push((task, io, data, split, reply));
    }
    stream::measure_press(&m, &key, &Arc::new(Semaphore::new(1))).await?;
    let q = ClientFrame::Query {
        request_id: "ordinary".into(),
        query: diag_query(),
    };
    let r = ServerFrame::QueryResult {
        request_id: "ordinary".into(),
        result: diagnostics(String::new()),
    };
    let (result, server) = tokio::join!(d.request(Lane::Query, q.clone()), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, q);
        send(&mut io, &r).await?;
        Test::Ok(io)
    });
    let _reader = server?;
    assert_eq!(result, Ok(r));
    tokio::time::sleep(wire::LIMIT + Duration::from_millis(180)).await;
    for (task, mut io, data, split, reply) in calls {
        let expected = match reply {
            ServerFrame::Error { error, .. } => Err(error),
            _ => Ok(reply),
        };
        let sent = io.write_all(&data[split..]).await;
        assert_eq!(task.await?, expected);
        sent?;
        m.held.lock().await.push(io);
    }
    m.peer.end(wire::End::Shutdown);
    w.task.await?;
    Ok(())
}

#[tokio::test]
async fn late_navigation_cannot_confirm_another_write_or_trigger_replay() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let id = RequestId::from("delayed");
    let request = command(&id, navigate());
    let (outcome, server) = tokio::join!(d.request(Lane::Command, request.clone()), async {
        let mut socket = m.accept(true).await?;
        assert_eq!(read(&mut socket).await?, request);
        let started = Instant::now();
        // A trickling reply cannot reset the overall timer.
        tokio::time::sleep(Duration::from_millis(250)).await;
        socket.write_all(&[0]).await?;
        assert_eq!(
            timeout(Duration::from_secs(13), socket.read(&mut [0])).await??,
            0
        );
        assert!(started.elapsed() >= Duration::from_millis(9800));
        assert!(
            timeout(Duration::from_millis(25), m.listener.accept())
                .await
                .is_err()
        );
        Test::Ok(())
    });
    server?;
    assert_eq!(outcome, Err(bridge::unconfirmed()));
    let wrong_id = rejection(&"delayed".into(), "unauthorized", "Unauthorized");
    let mismatch = serde_json::from_value(wrong_id)?;
    rpc::leg(
        Lane::Command,
        &command(&"new".into(), navigate()),
        Some(&mismatch),
        Err(bridge::unconfirmed()),
    )
    .await?;
    Ok(())
}

#[test]
fn embedded_image_policy_allows_only_local_sources() -> Test {
    let conf: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tauri.conf.json"))?;
    let csp = conf["app"]["security"]["csp"]
        .as_str()
        .ok_or("missing policy")?;
    let mut images = vec![];
    for rule in csp.split(';') {
        let mut tokens = rule.split_whitespace();
        match tokens.next() {
            Some("img-src") => images.extend(tokens),
            Some("style-src") => {
                assert_eq!(tokens.collect::<Vec<_>>(), ["'self'", "'unsafe-inline'"])
            }
            _ => assert!(!tokens.any(|s| matches!(
                s,
                "*" | "'unsafe-inline'" | "'unsafe-eval'" | "'wasm-unsafe-eval'"
            ))),
        }
    }
    images.sort_unstable();
    assert_eq!(images, ["'self'", "blob:", "data:"]);
    Ok(())
}
