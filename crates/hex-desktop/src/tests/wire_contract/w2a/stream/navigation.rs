//! Page turnover is driven by the same synchronous callback as on_page_load.
//! Use UDS and explicit barriers, never a timer to guess when cleanup ran.
use super::*;

async fn cancelled(pipe: &mut Pipe) -> Test {
    assert_eq!(
        read(&mut pipe.io).await?,
        ClientFrame::Unsubscribe {
            subscription_id: pipe.id.clone()
        }
    );
    assert_eq!(timeout(wire::LIMIT, pipe.io.read(&mut [0])).await??, 0);
    assert!(timeout(wire::LIMIT, pipe.rx.recv()).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn silent_anonymous_replacement_receives_both_topics_and_leaves_host_watch_live() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut monitor = watch(&m, 0, 1).await?;
    let key = Shortcut::mock(|_| true);
    monitor.apply(&key).await?;
    let ack = monitor.ack(17, true).await?;
    send(&mut monitor.io, &ack).await?;
    for topic in [browser(), pty()] {
        let (id, rx) = start(&d, topic.clone(), None, None).await?;
        let mut old = Pipe::accept(&m, id.clone(), rx, topic.clone(), None).await?;
        assert_eq!(start(&d, topic.clone(), None, None).await?.0, id);
        d.navigate();
        // No frame, sleep or explicit unsubscribe before the second call.
        let (new, rx) = start(&d, topic.clone(), None, None).await?;
        assert_ne!(new, id);
        let mut fresh = Pipe::accept(&m, new.clone(), rx, topic.clone(), None).await?;
        cancelled(&mut old).await?;
        fresh.deliver(&sample(&topic, new.as_str(), 1)).await?;
        fresh.cancel(&d).await?;
        assert!(m.peer.live() && key.bound().is_some());
    }
    // The host Feed is not a UI subscription. Still processes authoritative idle.
    monitor.event(18, 0).await?;
    monitor.apply(&key).await?;
    assert!(key.bound().is_none());
    m.peer.end(wire::End::Shutdown);
    monitor.task.await?;
    Ok(())
}

#[tokio::test]
async fn full_registry_reopens_immediately_then_drains_without_another_invoke() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut old = Vec::new();
    for n in 0..crate::streams::MAX_STREAMS {
        let topic = match n % 3 {
            0 => browser(),
            1 => pty(),
            _ => StreamTopic::UsageMicroCard,
        };
        old.push(Pipe::open(&m, &d, topic, &format!("old-{n}"), None).await?);
    }
    assert_eq!(
        d.streams
            .subscribe(m.clone(), Arc::new(|_| Ok(())), Some(browser()), None, None)
            .await,
        Err(busy())
    );
    d.navigate();
    // The first admission must not wait for any task to reap the old map.
    let mut new = Vec::new();
    for n in 0..crate::streams::MAX_STREAMS {
        let topic = if n % 2 == 0 { browser() } else { pty() };
        let id = format!("new-{n}");
        let mut pipe = Pipe::open(&m, &d, topic.clone(), &id, None).await?;
        pipe.deliver(&sample(&topic, &id, 1)).await?;
        new.push(pipe);
    }
    for pipe in &mut old {
        cancelled(pipe).await?;
    }
    d.navigate();
    for pipe in &mut new {
        cancelled(pipe).await?;
    }
    assert!(m.peer.live());
    Ok(())
}

struct Delayed {
    peer: Arc<Peer>,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}
impl streams::Source for Delayed {
    async fn peer(&self) -> Result<Arc<Peer>> {
        self.entered.notify_one();
        self.resume.notified().await;
        Ok(self.peer.clone())
    }
}

#[tokio::test]
async fn old_invokes_cannot_register_or_cancel_after_bootstrap_or_before_first_poll() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let slow = Arc::new(Delayed {
        peer: m.peer.clone(),
        entered: Default::default(),
        resume: Default::default(),
    });
    let page = d.page();
    let old = d.streams.subscribe_with_receipt(
        page,
        slow.clone(),
        Arc::new(|_| Ok(None)),
        Some(browser()),
        None,
        None,
    );
    tokio::pin!(old);
    tokio::select! {
        _ = slow.entered.notified()=>(),
        _ = &mut old=>return Err("bootstrap barrier skipped".into()),
    }
    let late = d.streams.subscribe_with_receipt(
        page,
        m.clone(),
        Arc::new(|_| Ok(None)),
        Some(pty()),
        None,
        Some("same".into()),
    );
    let cancel = d.streams.unsubscribe_on(page, Some("same".into()));
    d.navigate();
    let mut current = Pipe::open(&m, &d, pty(), "same", None).await?;
    slow.resume.notify_one();
    assert_eq!(old.await, Err(unavailable()));
    assert_eq!(late.await, Err(unavailable()));
    assert_eq!(cancel.await, Err(unavailable()));
    current.deliver(&sample(&pty(), "same", 1)).await?;
    current.cancel(&d).await
}

#[tokio::test]
async fn navigation_during_server_proof_never_subscribes_or_ends_the_peer() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    for topic in [browser(), pty()] {
        let (_, mut rx) = start(&d, topic.clone(), None, None).await?;
        let (mut pending, _proof) = m.pending_proof(true).await?;
        d.navigate();
        assert_eq!(timeout(wire::LIMIT, pending.read(&mut [0])).await??, 0);
        assert!(timeout(wire::LIMIT, rx.recv()).await?.is_none());
        let mut fresh = Pipe::open(&m, &d, topic.clone(), "new", None).await?;
        fresh.deliver(&sample(&topic, "new", 1)).await?;
        fresh.cancel(&d).await?;
        assert!(m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn queued_tail_and_late_cleanup_do_not_touch_same_id_replacement() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    for topic in [browser(), pty()] {
        let mut old = Pipe::open(&m, &d, topic.clone(), "reuse", None).await?;
        let receipt = old.hold(&sample(&topic, "reuse", 1)).await?;
        let mut tail = sample(&topic, "reuse", 2);
        if let ServerFrame::StreamEvent {
            daemon_instance_epoch,
            ..
        } = &mut tail
        {
            *daemon_instance_epoch = 77.into();
        }
        send(&mut old.io, &tail).await?;
        let page = d.page();
        // Pin an unsubscribe waiter to the old phase before navigation.
        let cancel = d.streams.unsubscribe_on(page, Some(old.id.clone()));
        tokio::pin!(cancel);
        tokio::select! {biased;
            _ = &mut cancel=>return Err("cancel completed before task cleanup".into()),
            _ = std::future::ready(())=>(),
        }
        let waiter = d.streams.subscribe_with_receipt(
            page,
            d.host.clone(),
            Arc::new(|_| Ok(None)),
            Some(topic.clone()),
            None,
            Some(old.id.clone()),
        );
        tokio::pin!(waiter);
        tokio::select! {biased;
            _ = &mut waiter=>return Err("waiter crossed cancellation barrier".into()),
            _ = std::future::ready(())=>(),
        }
        d.navigate();
        let mut fresh = Pipe::open(&m, &d, topic.clone(), "reuse", None).await?;
        assert_eq!(timeout(wire::LIMIT, cancel).await?, Ok(()));
        assert_eq!(timeout(wire::LIMIT, waiter).await?, Err(unavailable()));
        assert!(receipt.try_send(true).is_err());
        assert!(old.rx.recv().await.is_none());
        // Cleanup of the old task has now run. The replacement must still
        // deliver, deduplicate and unsubscribe on its own authenticated socket.
        fresh.deliver(&sample(&topic, "reuse", 1)).await?;
        assert_eq!(
            start(&d, topic.clone(), Some("reuse".into()), None)
                .await?
                .0,
            fresh.id
        );
        fresh.cancel(&d).await?;
        assert!(m.peer.live());
    }
    Ok(())
}

#[test]
fn stream_invoke_arguments_remain_typed_camel_case() -> Test {
    use tauri::ipc::InvokeBody;
    let payload = InvokeBody::Json(serde_json::json!({
        "topic":pty(),"sinceSeq":MAX_SAFE_JS_INTEGER,"subscriptionId":"sub","page":12
    }));
    let args: SubscribeArgs = invoke_args(&payload).map_err(|_| "subscribe")?;
    assert_eq!(args.topic, Some(pty()));
    assert_eq!(args.since_seq, Some(SafeU64::MAX));
    assert_eq!(args.subscription_id, Some("sub".into()));
    let args: UnsubscribeArgs = invoke_args(&payload).map_err(|_| "unsubscribe")?;
    assert_eq!(args.subscription_id, Some("sub".into()));
    let args: SubscribeArgs =
        invoke_args(&InvokeBody::Json(serde_json::json!({}))).map_err(|_| "default")?;
    assert!(args.topic.is_none() && args.since_seq.is_none() && args.subscription_id.is_none());
    for payload in [
        InvokeBody::Raw(vec![]),
        InvokeBody::Json(serde_json::json!([])),
        InvokeBody::Json(serde_json::json!({"topic":{"kind":"unknown"}})),
        InvokeBody::Json(serde_json::json!({"sinceSeq":MAX_SAFE_JS_INTEGER+1})),
    ] {
        assert_eq!(
            invoke_args::<SubscribeArgs>(&payload).err(),
            Some(invalid())
        );
    }
    Ok(())
}

#[tokio::test]
async fn reused_callback_is_fenced_at_registration_and_script_execution() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let old = d.page();
    let listener = |page| d.register_listener(page, events::SERVER.into(), 17, [page as u32; 4]);
    assert_eq!(listener(old), Ok(17));
    let audience = d
        .listeners
        .audience(old, events::SERVER)
        .map_err(|_| "old")?;
    let queued = d
        .listeners
        .delivery_script(old, &audience, &sample(&pty(), "old", 1))
        .map_err(|_| "queue")?
        .ok_or("missing script")?;
    d.navigate();
    assert_eq!(listener(old), Err(denied()));
    assert_eq!(listener(d.page()), Ok(17));
    assert_eq!(
        d.register_listener(d.page(), events::SERVER.into(), 18, [0; 4]),
        Err(denied())
    );
    assert_eq!(
        d.listeners
            .delivery_script(d.page(), &audience, &sample(&pty(), "late", 2)),
        Err(denied())
    );
    let current = d
        .listeners
        .audience(d.page(), events::SERVER)
        .map_err(|_| "new")?;
    let fresh = d
        .listeners
        .delivery_script(d.page(), &current, &sample(&browser(), "fresh", 1))
        .map_err(|_| "submit")?
        .ok_or("missing script")?;
    // Record actual generated scripts for the offline JS execution check.
    assert!(queued.contains("__HEX_EVENT_PAGE__?.join()!==[0,0,0,0].join()"));
    assert!(fresh.contains("__HEX_EVENT_PAGE__?.join()!==[1,1,1,1].join()"));
    record(
        "navigation.json",
        serde_json::to_string(&[events::DOCUMENT, &queued, &fresh])?,
    )
}

// Neither test yields between end and navigate. In the page-first case,
// even the new page's admission must finish in the same poll.
#[tokio::test(flavor = "current_thread")]
async fn lost_before_navigation_task_cleans_first() -> Test {
    lost_before_navigation(true).await
}

#[tokio::test(flavor = "current_thread")]
async fn lost_before_navigation_page_detaches_first() -> Test {
    lost_before_navigation(false).await
}

async fn lost_before_navigation(task_first: bool) -> Test {
    for topic in [browser(), pty()] {
        let m = mock()?;
        let next = mock()?;
        let d = desktop(&m);
        let mut old = Pipe::open(&m, &d, topic.clone(), "lost", Some(91.into())).await?;
        let done = d.streams.completion(&old.id).await.ok_or("old task")?;
        tokio::pin!(done);

        m.peer.end(wire::End::Lost);
        d.navigate();
        if task_first {
            assert_eq!(timeout(wire::LIMIT, &mut done).await?, Ok(()));
        }
        // Inject a fresh peer at the same daemon epoch. A connection change
        // alone must retire the ID, even when the daemon did not restart.
        d.host.ready.send_replace(Some(next.peer.clone()));
        let reuse = d.streams.subscribe(
            d.host.clone(),
            Arc::new(|_| Ok(())),
            Some(topic.clone()),
            None,
            Some(old.id.clone()),
        );
        tokio::select! {
            biased;
            result = reuse => assert_eq!(result.map_err(|e| e.code), Err(ErrorCode::Conflict)),
            _ = std::future::ready(()) => return Err("unexpected wait for old task".into()),
        }
        let (id, rx) = tokio::select! {
            biased;
            result = start(&d, topic.clone(), Some("fresh".into()), None) => result?,
            _ = std::future::ready(()) => return Err("new admission yielded".into()),
        };
        if !task_first {
            assert_eq!(timeout(wire::LIMIT, done).await?, Ok(()));
        }
        assert!(timeout(wire::LIMIT, old.rx.recv()).await?.is_none());
        assert_eq!(timeout(wire::LIMIT, old.io.read(&mut [0])).await??, 0);
        retired(&d, &old.id, &topic).await;
        let mut fresh = Pipe::accept(&next, id, rx, topic.clone(), None).await?;
        // First submission must be the new frame, with no prior error and
        // no filtering by the old stream's much larger initial cursor.
        fresh.deliver(&sample(&topic, "fresh", 1)).await?;
        fresh.cancel(&d).await?;
        assert!(next.peer.live());
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn loss_after_detach_cannot_retire_a_reused_id() -> Test {
    for topic in [browser(), pty()] {
        let m = mock()?;
        let next = mock()?;
        let d = desktop(&m);
        let mut old = Pipe::open(&m, &d, topic.clone(), "same", Some(91.into())).await?;
        let done = d.streams.completion(&old.id).await.ok_or("old task")?;
        d.navigate();
        // The old peer is still healthy at the point of removal. Detach
        // synchronously, then lose it before its task can finish cleanup.
        tokio::select! {
            biased;
            result = d.streams.unsubscribe_on(d.page(), None) => assert_eq!(result, Ok(())),
            _ = std::future::ready(()) => return Err("detach yielded".into()),
        }
        m.peer.end(wire::End::Lost);
        d.host.ready.send_replace(Some(next.peer.clone()));
        let (id, rx) = tokio::select! {
            biased;
            result = start(&d, topic.clone(), Some(old.id.clone()), None) => result?,
            _ = std::future::ready(()) => return Err("replacement yielded".into()),
        };
        assert_eq!(timeout(wire::LIMIT, done).await?, Ok(()));
        assert!(timeout(wire::LIMIT, old.rx.recv()).await?.is_none());
        let mut current = Pipe::accept(&next, id, rx, topic.clone(), None).await?;
        current.deliver(&sample(&topic, "same", 1)).await?;
        current.cancel(&d).await?;
        // A stale tombstone would survive the normal cancellation.
        let mut again = Pipe::open(&next, &d, topic.clone(), "same", None).await?;
        again.deliver(&sample(&topic, "same", 1)).await?;
        again.cancel(&d).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn standards_broken_old_unsubscribe_cannot_end_same_id_on_new_page() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut old = Pipe::open(&m, &d, browser(), "reuse", None).await?;
    let receipt = old.hold(&sample(&browser(), "reuse", 1)).await?;
    let done = d.streams.completion(&old.id).await.ok_or("old task")?;
    // Close the server end while delivery is held. Navigation and admission
    // run in this poll, before the old task can attempt its Unsubscribe.
    drop(old.io);
    d.navigate();
    let (id, rx) = tokio::select! {
        biased;
        result = start(&d, browser(), Some(old.id.clone()), None) => result?,
        _ = std::future::ready(()) => return Err("new admission yielded".into()),
    };
    assert_eq!(timeout(wire::LIMIT, done).await?, Ok(()));
    assert!(receipt.try_send(true).is_err());
    assert!(old.rx.recv().await.is_none());
    assert!(m.peer.live());
    let mut fresh = Pipe::accept(&m, id, rx, browser(), None).await?;
    fresh.deliver(&sample(&browser(), "reuse", 1)).await?;
    wave3::independent_lanes(&m, &d).await?;
    fresh.cancel(&d).await
}

#[tokio::test]
async fn standards_current_stream_eof_retires_the_generation() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut pipe = Pipe::open(&m, &d, browser(), "active", None).await?;
    pipe.io.shutdown().await?;
    pipe.terminal(ServerFrame::Error {
        request_id: None,
        subscription_id: Some("active".into()),
        error: unavailable(),
    })
    .await?;
    assert!(!m.peer.live());
    assert!(d.streams.retired(&pipe.id).await);
    Ok(())
}

fn wrong_epoch(id: &SubscriptionId, nested: bool) -> ServerFrame {
    let mut frame = global(id, 0, 1, 0);
    if let ServerFrame::StreamEvent {
        daemon_instance_epoch,
        payload: StreamPayload::CuaGlobalStatus { snapshot },
        ..
    } = &mut frame
    {
        if nested {
            snapshot.instance_epoch = 77.into();
        } else {
            *daemon_instance_epoch = 77.into();
        }
    }
    frame
}

async fn navigate_before_epoch(nested: bool) -> Test {
    let m = mock()?;
    let d = Arc::new(desktop(&m));
    let topic = StreamTopic::CuaGlobalStatus;
    let mut old = Pipe::open(&m, &d, topic.clone(), "reuse", None).await?;
    let done = d.streams.completion(&old.id).await.ok_or("old task")?;
    // Suspend this poll after the old read, without yielding to cancellation.
    let (entered, wait) = std::sync::mpsc::channel();
    let (release, resume) = std::sync::mpsc::channel();
    streams::BEFORE_EPOCH.set(Some(Box::new(move || {
        assert!(entered.send(()).is_ok());
        assert!(resume.recv_timeout(wire::LIMIT).is_ok());
    })));
    let next = d.clone();
    let replacement = tokio::task::spawn_blocking(move || {
        wait.recv_timeout(wire::LIMIT)?;
        next.navigate();
        let admitted = tokio::runtime::Handle::current().block_on(start(
            &next,
            StreamTopic::CuaGlobalStatus,
            Some("reuse".into()),
            None,
        ))?;
        release.send(())?;
        Test::Ok(admitted)
    });
    send(&mut old.io, &wrong_epoch(&old.id, nested)).await?;
    let (id, rx) = timeout(wire::LIMIT, replacement).await???;
    assert_eq!(id, old.id);
    assert_eq!(timeout(wire::LIMIT, done).await?, Ok(()));
    assert!(old.rx.recv().await.is_none());
    assert!(m.peer.live());
    let mut fresh = Pipe::accept(&m, id, rx, topic, None).await?;
    fresh.deliver(&global(&old.id, 0, 1, 0)).await?;
    wave3::independent_lanes(&m, &d).await?;
    fresh.cancel(&d).await
}

#[tokio::test(flavor = "current_thread")]
async fn page_epoch_reuse_before_outer_check() -> Test {
    navigate_before_epoch(false).await
}

#[tokio::test(flavor = "current_thread")]
async fn page_epoch_reuse_before_cua_check() -> Test {
    navigate_before_epoch(true).await
}

#[tokio::test]
async fn page_epoch_active_outer_and_cua_mismatch_retire_peer() -> Test {
    for nested in [false, true] {
        let m = mock()?;
        let d = desktop(&m);
        let mut pipe = Pipe::open(&m, &d, StreamTopic::CuaGlobalStatus, "active", None).await?;
        send(&mut pipe.io, &wrong_epoch(&pipe.id, nested)).await?;
        pipe.terminal(error("active", unavailable())).await?;
        assert!(!m.peer.live());
        d.navigate();
        assert!(d.streams.retired(&pipe.id).await);
    }
    Ok(())
}
