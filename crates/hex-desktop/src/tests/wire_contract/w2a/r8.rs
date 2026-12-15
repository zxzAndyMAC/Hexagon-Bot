use super::*;
use crate::events::{MAX_LISTENERS, SERVER};

#[tokio::test]
async fn r8_paused_driver_limits_snapshots_without_skipping_monitor_actions() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let key = Shortcut::mock(|_| true);
    for id in 0..MAX_LISTENERS as u32 {
        d.register_listener(d.page(), SERVER.into(), id, [1; 4])
            .map_err(|_| "register")?;
    }
    let mut watch = watch(&m, 0, 1).await?;
    let mut seq = 17;
    for round in 0..3 {
        let mut queued = Vec::new();
        let mut captures = 0;
        let mut peak = 0;
        for i in 0..100 {
            if round > 0 || i > 0 {
                seq += 1;
                watch.event(seq, 1).await?;
            }
            key.schedule(
                watch.next().await?,
                || {
                    captures += 1;
                    d.listeners.stop_audience(d.page())
                },
                |job| {
                    peak = peak.max(d.listeners.registration_shares());
                    queued.push(job);
                    true
                },
                |_, _| unreachable!(),
            );
        }
        assert_eq!(queued.len(), 100);
        let shares = d.listeners.registration_shares();
        assert_eq!((captures, peak, shares), (1, MAX_LISTENERS, MAX_LISTENERS));
        for job in queued {
            job.run(&key, &d.host, |_, _| unreachable!());
        }
        assert_eq!(d.listeners.registration_shares(), 0);
        let ack = watch.ack(seq, true).await?;
        send(&mut watch.io, &ack).await?;
        assert!(key.bound().is_some());
    }
    m.peer.end(wire::End::Shutdown);
    watch.apply(&key).await?;
    watch.task.await?;
    Ok(())
}

fn submit(d: &Desktop, key: &Shortcut, action: Action) -> Test<shortcut::Dispatch> {
    let mut queued = None;
    key.schedule(
        action,
        || d.listeners.stop_audience(d.page()),
        |job| {
            queued = Some(job);
            true
        },
        |_, _| unreachable!(),
    );
    queued.ok_or_else(|| "missed action".into())
}

#[tokio::test]
async fn r8_feedback_callback_and_failed_submission_share_one_snapshot() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let key = Shortcut::mock(|_| true);
    let lease = monitor::Lease::test(m.peer.clone());
    let warning = || Action::Warning(lease.clone(), "fixture");
    let register = |id| {
        d.register_listener(d.page(), SERVER.into(), id, [1; 4])
            .map_err(|_| "register")
    };
    register(1)?;
    register(2)?;
    for fallback in [false, true] {
        let mut delivery = None;
        let mut notify = |snapshot: shortcut::Snapshot, frame: ServerFrame| {
            delivery = snapshot.delivery(&key, &frame);
        };
        if fallback {
            key.schedule(
                Action::Release(lease.clone()),
                || d.listeners.stop_audience(d.page()),
                |job| {
                    assert_eq!(d.listeners.registration_shares(), 2);
                    drop(job);
                    false
                },
                notify,
            );
            assert!(key.failed.load(Ordering::Acquire));
        } else {
            let job = submit(&d, &key, warning())?;
            job.run(&key, &d.host, &mut notify);
        }
        let (audience, hold) = delivery.ok_or("missing feedback")?;
        d.listeners
            .remove(d.page(), SERVER, 1)
            .map_err(|_| "remove")?;
        register(1)?;
        assert_eq!(
            d.listeners
                .recipients(d.page(), &audience)
                .map_err(|_| "filter")?,
            [2]
        );
        drop(audience);
        let callback = crate::events::held(hold, |_| {});
        let mut warnings = 0;
        for _ in 0..100 {
            key.schedule(
                warning(),
                || unreachable!(),
                |job| {
                    job.run(&key, &d.host, |snapshot, frame| {
                        warnings += 1;
                        assert!(snapshot.delivery(&key, &frame).is_none());
                    });
                    true
                },
                |_, _| unreachable!(),
            );
        }
        assert_eq!(warnings, 100);
        // A held display must not consume the shortcut or the stop transport.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let bind = monitor::Lease::test(m.peer.clone());
        submit(&d, &key, Action::Register(bind.clone(), tx))?.run(
            &key,
            &d.host,
            |_, _| unreachable!(),
        );
        assert!(rx.await?);
        let reply = native_press(&key, &Arc::new(Semaphore::new(1)));
        let mut io = m.accept(true).await?;
        let ClientFrame::Command {
            request_id,
            command: C::EmergencyStopCua { session_id: None },
        } = read(&mut io).await?
        else {
            return Err("stop".into());
        };
        let expected = outcome(request_id, CuaStopOutcome::Stopped);
        send(&mut io, &expected).await?;
        assert_eq!(timeout(wire::LIMIT, reply).await??, expected);
        submit(&d, &key, Action::Release(bind))?.run(&key, &d.host, |_, _| unreachable!());
        assert!(key.bound().is_none());
        if !fallback {
            callback("done".into());
        }
        drop(callback);
        let restored = submit(&d, &key, warning())?;
        assert_eq!(d.listeners.registration_shares(), 2);
        drop(restored);
        assert_eq!(d.listeners.registration_shares(), 0);
    }
    Ok(())
}

#[tokio::test]
async fn r8_failed_registration_still_nacks_and_releases_while_feedback_is_busy() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let key = Shortcut::mock(|_| true);
    d.register_listener(d.page(), SERVER.into(), 1, [1; 4])
        .map_err(|_| "register")?;
    let mut w = watch(&m, 0, 1).await?;
    let pending = submit(&d, &key, w.next().await?)?;
    assert_eq!(d.listeners.registration_shares(), 1);
    w.event(18, 1).await?;
    key.schedule(
        w.next().await?,
        || unreachable!(),
        |_| false,
        |_, _| unreachable!(),
    );
    assert!(key.failed.load(Ordering::Acquire));
    let ack = w.ack(18, false).await?;
    let mut warnings = 0;
    for _ in 0..2 {
        submit(&d, &key, w.next().await?)?.run(&key, &d.host, |snapshot, frame| {
            warnings += 1;
            assert!(snapshot.delivery(&key, &frame).is_none());
        });
    }
    assert_eq!(warnings, 1);
    send(&mut w.io, &ack).await?;
    pending.run(&key, &d.host, |_, _| unreachable!());
    assert!(key.bound().is_none());
    assert_eq!(d.listeners.registration_shares(), 0);
    w.event(19, 1).await?;
    let recovered = submit(&d, &key, w.next().await?)?;
    assert_eq!(d.listeners.registration_shares(), 1);
    recovered.run(&key, &d.host, |_, _| unreachable!());
    let ack = w.ack(19, true).await?;
    send(&mut w.io, &ack).await?;
    m.peer.end(wire::End::Shutdown);
    w.apply(&key).await?;
    w.task.await?;
    Ok(())
}

#[tokio::test]
async fn r8_empty_or_contended_registry_and_stale_warning_leave_slot_available() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let key = Shortcut::mock(|_| true);
    let lease = monitor::Lease::test(m.peer.clone());
    let warning = || Action::Warning(lease.clone(), "fixture");
    let empty = submit(&d, &key, warning())?;
    d.register_listener(d.page(), SERVER.into(), 1, [1; 4])
        .map_err(|_| "register")?;
    let mut locked = None;
    d.listeners
        .while_locked(|| locked = Some(submit(&d, &key, warning())))
        .map_err(|_| "lock")?;
    let current = submit(&d, &key, warning())?;
    assert_eq!(d.listeners.registration_shares(), 1);
    let mut count = 0;
    for job in [empty, locked.ok_or("dispatch")??] {
        job.run(&key, &d.host, |snapshot, frame| {
            count += 1;
            assert!(snapshot.delivery(&key, &frame).is_none());
        });
    }
    assert_eq!(count, 2);
    let replacement = mock()?;
    d.host.ready.send_replace(Some(replacement.peer.clone()));
    current.run(&key, &d.host, |_, _| unreachable!());
    assert_eq!(d.listeners.registration_shares(), 0);
    let dropped = submit(&d, &key, warning())?;
    assert_eq!(d.listeners.registration_shares(), 1);
    drop(dropped);
    let next = submit(
        &d,
        &key,
        Action::Warning(monitor::Lease::test(replacement.peer.clone()), "new"),
    )?;
    d.navigate();
    let mut checked = false;
    next.run(&key, &d.host, |snapshot, frame| {
        if let Some((audience, _)) = snapshot.delivery(&key, &frame) {
            checked = d.listeners.recipients(d.page(), &audience).is_err();
        }
    });
    assert!(checked);
    Ok(())
}
