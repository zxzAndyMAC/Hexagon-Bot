use super::*;
fn item() -> std::result::Result<NeedsYouEntry, Box<dyn std::error::Error>> {
    let (body, _) = include_str!("../tests/attestation-vectors.txt")
        .lines()
        .nth(4)
        .and_then(|l| l.rsplit_once(' '))
        .ok_or("fixture")?;
    Ok(serde_json::from_str(body)?)
}
fn inbox(e: NeedsYouEntry) -> ServerFrame {
    ServerFrame::QueryResult {
        request_id: "q".into(),
        result: QueryResponse::NeedsYouList { entries: vec![e] },
    }
}
fn turn(sid: &str, id: &str) -> ServerFrame {
    ServerFrame::StreamEvent {
        subscription_id: "s".into(),
        daemon_instance_epoch: 0.into(),
        seq: 1.into(),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnCompleted {
                session_id: sid.into(),
                turn_id: id.into(),
                bot_id: "bot".into(),
                attempt_epoch: 1.into(),
                seq: 1.into(),
                committed_seq: 1.into(),
                active_generation_ms: 1.into(),
                output_tokens: 1.into(),
                live_tok_per_sec: 1.0,
            },
        },
    }
}

#[test]
fn paused_main_queue_coalesces_each_class_and_rechecks_at_delivery()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let n = Notifications::default();
    n.set_enabled(true);
    let mut entry = item()?;
    let mut wakes = Vec::new();
    let mut sid = String::new();
    for i in 0..2000 {
        sid = uuid::Uuid::now_v7().to_string();
        entry.item_id = uuid::Uuid::now_v7().to_string().into();
        let mut schedule = |needs| {
            wakes.push(needs);
            true
        };
        n.observe(&turn(&sid, &i.to_string()), 7, &mut schedule);
        n.observe(&inbox(entry.clone()), 7, schedule);
    }
    assert_eq!(wakes, [false, true]);
    n.sound.store(true, Ordering::Release);
    n.set_context(
        7,
        Context {
            session_id: Some(sid.clone().into()),
            ..Default::default()
        },
    )
    .map_err(|_| "context")?;
    assert!(
        matches!(n.take(true,7), Some((Target::NeedsYou(id),false,true)) if id == entry.item_id)
    );
    let (target, same, sound) = n.take(false, 7).ok_or("turn")?;
    assert!(same && sound);
    assert_eq!(
        serde_json::to_value(target)?,
        serde_json::json!({"target_kind":"session","target_id":sid})
    );
    assert!(n.take(false, 7).is_none() && n.take(true, 7).is_none());
    n.observe(&turn(&sid, "1999"), 7, |lane| {
        wakes.push(lane);
        true
    });
    assert_eq!(wakes.len(), 2);
    n.observe(&turn(&sid, "a"), 7, |_| true);
    n.set_context(
        7,
        Context {
            mute_turn: true,
            ..Default::default()
        },
    )
    .map_err(|_| "mute")?;
    assert!(n.take(false, 7).is_none());
    entry.rev = 9999u32.into();
    n.observe(&inbox(entry), 7, |_| true);
    n.reset();
    assert!(n.take(true, 8).is_none());
    n.observe(&turn(&sid, "b"), 8, |_| false);
    assert!(n.take(false, 8).is_none());
    n.sound.store(false, Ordering::Release);
    n.observe(&turn(&sid, "c"), 8, |lane| {
        wakes.push(lane);
        true
    });
    assert_eq!(wakes.len(), 3);
    assert!(matches!(n.take(false,8), Some((Target::Session(id),false,false)) if id.as_str()==sid));
    Ok(())
}

#[test]
fn queued_need_cannot_restore_a_cleared_count_or_expose_details()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let n = Notifications::default();
    n.set_enabled(true);
    let entry = item()?;
    let id = entry.item_id.clone();
    n.observe(&inbox(entry.clone()), 7, |_| true);
    assert_eq!(n.count.load(Ordering::Acquire), 1);
    let empty = ServerFrame::QueryResult {
        request_id: "q".into(),
        result: QueryResponse::NeedsYouList { entries: vec![] },
    };
    n.observe(&empty, 7, |_| false);
    assert!(n.take(true, 7).is_none());
    assert_eq!(n.count.load(Ordering::Acquire), 0);
    let mut fresh = entry;
    fresh.rev = 123u32.into();
    n.observe(&inbox(fresh.clone()), 7, |_| true);
    n.observe(&empty, 7, |_| false);
    fresh.rev = 124u32.into();
    let mut extra = 0;
    n.observe(&inbox(fresh), 7, |_| {
        extra += 1;
        true
    });
    assert_eq!(extra, 0);
    let (target, _, _) = n.take(true, 7).ok_or("pending hint")?;
    assert_eq!(
        serde_json::to_value(target)?,
        serde_json::json!({
            "target_kind":"needs_you", "target_id":id
        })
    );
    assert_eq!(n.count.load(Ordering::Acquire), 1);
    assert!(n.take(true, 7).is_none());
    Ok(())
}

#[test]
fn event_mute_uses_fresh_events_at_the_same_page()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let n = Notifications::default();
    n.set_enabled(true);
    let mut entry = item()?;
    for (i, mute) in [(1u32, true), (2, false)] {
        n.set_context(
            7,
            Context {
                mute_needs_you: mute,
                mute_turn: !mute,
                ..Default::default()
            },
        )
        .map_err(|_| "ctx")?;
        entry.rev = i.into();
        assert_eq!(n.select(&inbox(entry.clone()), 7).is_some(), !mute);
        assert_eq!(n.select(&turn("s", &i.to_string()), 7).is_some(), mute);
    }
    Ok(())
}
#[test]
fn context_is_only_a_per_document_suppression_hint() {
    let n = Notifications::default();
    let id = SessionId::from(uuid::Uuid::now_v7().to_string());
    assert!(
        n.set_context(
            1,
            Context {
                session_id: Some(id.clone()),
                ..Default::default()
            }
        )
        .is_ok()
    );
    assert!(n.same(1, Some(&id)));
    assert!(!n.same(2, Some(&id)));
    assert!(!n.same(1, None));
    assert!(!n.same(1, Some(&"other".into())));
    assert!(
        n.set_context(
            1,
            Context {
                session_id: Some("file:///tmp".into()),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<Target>(r#"{"target_kind":"url","target_id":"https://bad"}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<Target>(
            r#"{"target_kind":"session","target_id":"x","action":"run"}"#
        )
        .is_err()
    );
}

#[tokio::test]
async fn slow_click_queries_keep_latest_and_resume_after_failure()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use std::cell::Cell;
    let n = Notifications::default();
    let (wake, main) = std::sync::mpsc::sync_channel(1);
    let pending = Cell::new(Some(0u32));
    let takes = Cell::new(0);
    let admit = || {
        let wake = wake.clone();
        n.admit_click(|out| {
            takes.set(takes.get()+1);
            if let Some(id)=pending.take() {
                let json=format!(r#"{{"target_kind":"session","target_id":"01960c1a-7b2e-7a11-8f30-{id:012}"}}"#);
                out[..json.len()].copy_from_slice(json.as_bytes());
            }
        },move |permit|assert!(wake.try_send(permit).is_ok()))
    };
    for round in 0..5 {
        let (target, hold) = admit().ok_or("no continuation")?;
        assert!(
            matches!(target,Target::Session(id) if id.as_str().ends_with(&format!("{:012}",round*1000)))
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        let query = confirmed_click(async { rx.await.unwrap_or(false) }, || round != 1);
        let (confirmed, ()) = tokio::join!(query, async {
            for index in 1..=1000 {
                pending.set(Some(round * 1000 + index));
                assert!(admit().is_none());
            }
            assert!(tx.send(round != 0).is_ok());
        });
        assert_eq!(confirmed, round >= 2);
        if confirmed {
            let done = events::held(hold, |_| {});
            assert!(admit().is_none());
            done("true".into());
        } else {
            drop(hold);
        }
        assert!(admit().is_none()); // queued continuation owns the slot
        drop(main.try_recv()?);
        assert!(main.try_recv().is_err());
        assert_eq!(takes.get(), round + 1);
    }
    let (last, hold) = admit().ok_or("latest")?;
    assert!(matches!(last,Target::Session(id) if id.as_str().ends_with("000000005000")));
    assert!(pending.get().is_none());
    drop(hold);
    drop(main.try_recv()?);
    assert!(admit().is_none()); // empty input / decode failure
    pending.set(Some(5001));
    let (_, hold) = admit().ok_or("after decode")?;
    assert!(!confirmed_click(std::future::pending(), || true).await);
    drop(hold);
    drop(main.try_recv()?);
    pending.set(Some(5002));
    let (_, hold) = admit().ok_or("after timeout")?;
    let job = tokio::spawn(async move {
        let _hold = hold;
        std::future::pending::<()>().await
    });
    job.abort();
    assert!(job.await.is_err());
    drop(main.try_recv()?);
    pending.set(Some(5003));
    drop(admit().ok_or("after cancellation")?);
    drop(main.try_recv()?);
    Ok(())
}

#[test]
fn r6_failed_wake_preserves_replacement_and_rejects_stale_snapshot()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let n = Notifications::default();
    n.set_enabled(true);
    let mut next = item()?;
    next.item_id = uuid::Uuid::now_v7().to_string().into();
    let id = next.item_id.clone();
    let empty = ServerFrame::QueryResult {
        request_id: "q".into(),
        result: QueryResponse::NeedsYouList { entries: vec![] },
    };
    let mut wakes = 0;
    n.observe(&inbox(item()?), 7, |_| {
        wakes += 1;
        if wakes == 1 {
            n.observe(&empty, 7, |_| false);
            n.observe(&inbox(next.clone()), 7, |_| false);
            return false;
        }
        true
    });
    assert_eq!(wakes, 2);
    n.observe(&empty, 6, |_| false);
    assert_eq!(n.count.load(Ordering::Acquire), 1);
    assert!(matches!(n.take(true,7),Some((Target::NeedsYou(got),_,_)) if id==got));
    Ok(())
}

#[test]
fn r6_empty_snapshot_wins_while_nonempty_schedule_is_paused()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use std::sync::Barrier;
    let n = Notifications::default();
    n.set_enabled(true);
    let pause = Barrier::new(2);
    let entry = inbox(item()?);
    let empty = ServerFrame::QueryResult {
        request_id: "q".into(),
        result: QueryResponse::NeedsYouList { entries: vec![] },
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            n.observe(&entry, 7, |_| {
                pause.wait();
                pause.wait();
                true
            })
        });
        pause.wait();
        assert_eq!(n.count.load(Ordering::Acquire), 1);
        n.observe(&empty, 7, |_| false);
        pause.wait();
    });
    assert!(n.take(true, 7).is_none());
    assert_eq!(n.count.load(Ordering::Acquire), 0);
    let mut next = item()?;
    next.item_id = uuid::Uuid::now_v7().to_string().into();
    let mut wakes = 0;
    n.observe(&inbox(next), 7, |_| {
        wakes += 1;
        true
    });
    assert_eq!(wakes, 1);
    assert!(n.take(true, 7).is_some());
    n.retire(8);
    n.observe(&empty, 7, |_| false);
    assert_eq!(n.count.load(Ordering::Acquire), 1);
    Ok(())
}
