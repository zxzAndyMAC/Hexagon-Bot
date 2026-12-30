use super::*;
use std::path::PathBuf;

fn desktop() -> Desktop {
    Desktop::new(
        Arc::new(Host::new(PathBuf::new(), PathBuf::new())),
        Shortcut::default(),
    )
}

#[tokio::test]
async fn r7_pending_tasks_reject_before_build_and_recover_on_drop_or_failure() -> Result<()> {
    assert_eq!(streams::MAX_STREAMS + 9, 29);
    let d = desktop();
    let mut queued = Vec::new();
    for (gate, limit) in [
        (&d.pending.interactive, 1),
        (&d.pending.permissions, 1),
        (&d.pending.cli, 1),
        (&d.pending.connector, 1),
        (&d.pending.subscribe, streams::MAX_STREAMS),
        (&d.pending.unsubscribe, streams::MAX_STREAMS),
    ] {
        let mut built = 0;
        for i in 0..1000 {
            let pending = schedule(gate.enter(), |_| {
                built += 1;
                async { Err::<(), _>(denied()) }
            });
            if i < limit {
                queued.push(pending?);
            } else {
                assert_eq!(pending.err(), Some(busy()));
            }
        }
        assert_eq!(built, limit);
    }
    assert_eq!(queued.len(), 4 + 2 * streams::MAX_STREAMS);
    drop(queued.pop());
    assert!(d.pending.unsubscribe.enter().is_ok());
    assert!(d.pending.subscribe.enter().is_err());
    for task in queued {
        assert_eq!(task.await, Err(denied()));
    }
    assert!(d.pending.subscribe.enter().is_ok());
    let mut callback = None;
    let task = schedule(d.pending.cli.enter(), |hold| {
        callback = Some(hold);
        std::future::pending::<()>()
    })?;
    drop(task);
    assert!(d.pending.cli.enter().is_err());
    drop(callback);
    assert!(d.pending.cli.enter().is_ok());
    Ok(())
}

#[tokio::test]
async fn r7_listen_reservations_cover_pending_waiter_and_real_document_callback() -> Result<()> {
    let d = desktop();
    let enter = || events::acquire(&d.pending_listeners);
    let mut tasks = vec![];
    let mut callbacks = vec![];
    for i in 0..2000 {
        let task = schedule(enter(), |permit| {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            callbacks.push(events::document_callback(permit, tx));
            async move { rx }
        });
        if i < events::MAX_LISTENERS {
            tasks.push(task?);
        } else {
            assert_eq!(task.err(), Some(busy()));
        }
    }
    assert_eq!(callbacks.len(), 64);
    callbacks[0]("first".into());
    callbacks[0]("duplicate".into());
    assert!(enter().is_err());
    let mut rx = tasks.remove(0).await;
    assert_eq!(rx.try_recv().ok().as_deref(), Some("first"));
    assert!(rx.try_recv().is_err());
    let spare = enter()?;
    drop(tasks);
    assert!(enter().is_err());
    callbacks[1]("late".into());
    assert_eq!(d.pending_listeners.available_permits(), 1);
    drop(callbacks);
    drop(spare);
    assert_eq!(d.pending_listeners.available_permits(), 64);
    Ok(())
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn r7_cli_cancelled_waiter_does_not_reopen_running_worker() -> Result<()> {
    let d = desktop();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let job = schedule(d.pending.cli.enter(), |hold| {
        native::cli_job(hold, move || {
            ready.send(()).map_err(|_| unavailable())?;
            wait.recv_timeout(wire::LIMIT).map_err(|_| unavailable())?;
            Err::<(), _>(denied())
        })
    })?;
    let task = tokio::spawn(job);
    tokio::time::timeout(wire::LIMIT, started)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    task.abort();
    assert!(task.await.is_err_and(|e| e.is_cancelled()));
    for _ in 0..1000 {
        assert_eq!(
            schedule(d.pending.cli.enter(), |_| std::future::ready(())).err(),
            Some(busy())
        );
    }
    release.send(()).map_err(|_| unavailable())?;
    let permit = tokio::time::timeout(wire::LIMIT, async {
        loop {
            if let Ok(permit) = d.pending.cli.enter() {
                break permit;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .map_err(|_| unavailable())?;
    assert_eq!(
        native::cli_job(permit, || Err::<(), _>(denied())).await,
        Err(denied())
    );
    assert!(d.pending.cli.enter().is_ok());
    Ok(())
}
