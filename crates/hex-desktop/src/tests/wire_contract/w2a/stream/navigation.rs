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
    for n in 0..12 {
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
    for n in 0..12 {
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
