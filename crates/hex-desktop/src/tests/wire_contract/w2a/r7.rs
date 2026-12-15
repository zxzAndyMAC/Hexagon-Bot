use super::*;
use crate::{events, invoke, tray};

#[tokio::test]
async fn r7_paused_rpc_admission_keeps_control_read_execution_and_urgent_lanes_separate() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let mut pending = vec![];
    let probe = ClientFrame::Query {
        request_id: "probe".into(),
        query: Q::FetchServiceModels {
            service_or_draft_id: "s".into(),
            cursor: None,
        },
    };
    let cancel = ClientFrame::Command {
        request_id: "cancel".into(),
        command: C::CancelComposerDraft {
            draft_id: "d".into(),
        },
    };
    for (lane, frame, limit) in [
        (Lane::Command, command(), 8),
        (Lane::Query, query(), 24),
        (Lane::Query, probe, 3),
        (Lane::Command, cancel, 1),
        (Lane::Command, bridge::emergency(), 1),
    ] {
        let mut builds = 0;
        for i in 0..100 {
            let queued = invoke::schedule(d.rpc_permit(Instant::now(), lane, &frame), |_| {
                builds += 1;
                std::future::ready(())
            });
            if i < limit {
                pending.push(queued.map_err(|_| "premature rejection")?);
            } else {
                assert_eq!(queued.err(), Some(busy()));
            }
        }
        assert_eq!(builds, limit);
    }
    assert_eq!(pending.len(), 37);
    drop(pending);
    assert_eq!(d.queries.available_permits(), 24);
    assert_eq!(d.commands.available_permits(), 8);
    assert_eq!(d.execution.available_permits(), 3);
    assert!(d.permit(&bridge::emergency()).is_ok());
    Ok(())
}

#[tokio::test]
async fn r7_tray_retains_original_registrations_without_waiting_for_feedback() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let page = d.page();
    let register = |id| {
        d.register_listener(page, events::SERVER.into(), id, [7; 4])
            .map_err(|_| "registration")
    };
    let mut held = vec![];
    for round in 0..4 {
        let mut task = None;
        let mut capture = || tray::start_stop(&d, |job| task = Some(job));
        if round == 1 {
            d.listeners.while_locked(capture).map_err(|_| "registry")?;
        } else {
            capture();
        }
        let task = task.ok_or("admission")?;
        if round < 2 {
            assert!(task.audience.is_none());
        }
        let (reply, expected) = tokio::join!(task.execute(&d), async {
            let mut io = m.accept(true).await?;
            let ClientFrame::Command {
                request_id,
                command: C::EmergencyStopCua { session_id: None },
            } = read(&mut io).await?
            else {
                return Err("stop".into());
            };
            if round == 0 {
                register(1)?;
                register(2)?;
            }
            if round == 2 {
                d.listeners
                    .remove(page, events::SERVER, 1)
                    .map_err(|_| "remove")?;
                register(1)?;
            }
            let expected = outcome(request_id, CuaStopOutcome::Stopped);
            send(&mut io, &expected).await?;
            Test::Ok(expected)
        });
        assert_eq!(reply, expected?);
        if round == 2 {
            register(3)?;
            let audience = task.audience.as_ref().ok_or("snapshot")?;
            assert_eq!(
                d.listeners
                    .recipients(page, audience)
                    .map_err(|_| "recipients")?,
                [2]
            );
        }
        if round >= 2 {
            d.tray
                .report(&reply, drop, |p| held.push(events::held(p, |_| {})));
            assert_eq!(held.len(), 1);
        }
        if round == 3 {
            d.navigate();
            assert!(
                d.listeners
                    .recipients(d.page(), task.audience.as_ref().ok_or("page")?)
                    .is_err()
            );
        }
    }
    Ok(())
}
