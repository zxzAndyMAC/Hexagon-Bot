use super::*;
use crate::{events, tray};

#[tokio::test]
async fn r6_tray_admission_precedes_spawn_and_blocked_displays_do_not_block_stop() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut tasks = vec![];
    let mut shows = vec![];
    let mut evals = vec![];
    for (index, value) in [
        CuaStopOutcome::Rejected,
        CuaStopOutcome::Stopped,
        CuaStopOutcome::Draining,
    ]
    .into_iter()
    .enumerate()
    {
        for _ in 0..2000 {
            tray::start_stop(&d, |job| tasks.push(job));
        }
        assert_eq!(tasks.len(), 1);
        let task = tasks.pop().ok_or("task")?;
        let (reply, expected) = tokio::join!(task.execute(&d), async {
            let mut io = m.accept(true).await?;
            let ClientFrame::Command {
                request_id,
                command: C::EmergencyStopCua { session_id: None },
            } = read(&mut io).await?
            else {
                return Err("stop".into());
            };
            tray::start_stop(&d, |job| tasks.push(job));
            assert!(tasks.is_empty());
            let reply = outcome(request_id, value);
            send(&mut io, &reply).await?;
            Test::Ok(reply)
        });
        assert_eq!(reply, expected?);
        d.tray.report(
            &reply,
            |permit| shows.push(permit),
            |permit| evals.push(events::held(permit, |_| {})),
        );
        assert_eq!(shows.len(), 1);
        assert_eq!(evals.len(), (index + 1).min(2));
        assert!(d.permit(&bridge::emergency()).is_ok());
        assert!(d.permit(&query()).is_ok());
    }
    // Complete one WK callback and destroy the other without invoking it.
    evals.remove(0)("true".into());
    evals.clear();
    shows.clear();
    let error = bridge::error_frame(&bridge::emergency(), unavailable());
    for _ in 0..2 {
        let mut admitted = 0;
        d.tray.report(
            &error,
            |p| shows.push(p),
            |p| {
                admitted += 1;
                drop(p);
            },
        );
        assert_eq!(admitted, 1);
        assert_eq!(shows.len(), 1);
        shows.clear();
    }
    Ok(())
}

#[test]
fn r6_unlisten_then_reload_retires_even_a_busy_click() -> Test {
    let d = Desktop::new(
        Arc::new(Host::new(PathBuf::new(), PathBuf::new())),
        Shortcut::default(),
    );
    assert!(!d.navigate()); // Cold target still belongs to first subscribed page.
    for (remove, id) in [(events::NAVIGATE, 1), (events::ATTACHMENTS, 2)] {
        let page = d.page();
        for (i, event) in [(1, events::NAVIGATE), (2, events::ATTACHMENTS)] {
            d.register_listener(page, event.into(), i, [page as u32; 4])
                .map_err(|_| "add")?;
        }
        d.listeners.ready(page, d.page()).map_err(|_| "ready")?;
        let old = d
            .listeners
            .audience(page, events::NAVIGATE)
            .map_err(|_| "target")?;
        d.listeners.remove(page, remove, id).map_err(|_| "remove")?;
        assert!(!d.listeners.is_ready(page));
        assert!(d.navigate());
        assert!(d.listeners.recipients(d.page(), &old).is_err());
    }
    assert!(d.navigate()); // A page without a fresh subscription is no longer cold start.
    Ok(())
}

#[test]
fn r6_listener_and_batch_notices_hold_real_callback_capacity() -> Test {
    let d = Desktop::new(
        Arc::new(Host::new(PathBuf::new(), PathBuf::new())),
        Shortcut::default(),
    );
    let mut callbacks = vec![];
    for _ in 0..events::MAX_LISTENERS {
        let permit = d.pending_listeners.clone().try_acquire_owned()?;
        callbacks.push(events::held(Arc::new(permit), |_| {}));
    }
    let notice = events::held(d.batch_notice.enter().map_err(|_| "batch")?, |_| {});
    for _ in 0..1000 {
        assert!(d.pending_listeners.try_acquire().is_err());
        assert!(d.batch_notice.enter().is_err());
    }
    d.navigate();
    callbacks.clear();
    notice("false".into());
    assert_eq!(
        d.pending_listeners.available_permits(),
        events::MAX_LISTENERS
    );
    assert!(d.batch_notice.enter().is_ok());
    Ok(())
}
