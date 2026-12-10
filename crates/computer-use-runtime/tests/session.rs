mod support;
use computer_use_runtime::{Error as E, Phase, Scope};
use computer_use_worker::lane::{Completion, Uncertain};
use proptest::prelude::*;
use serde_json::json;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;
use support::*;

#[test]
fn nine_states_require_the_host_and_reject_illegal_transitions() {
    let (r, h, w) = new(Duration::from_secs(4));
    assert_eq!(r.host_status(&h), Ok(Phase::New));
    assert_eq!(r.bind(&h).unwrap_err(), E::InvalidTransition(Phase::New));
    r.start(&h).unwrap();
    assert_eq!(r.host_status(&h), Ok(Phase::WaitingHost));
    assert_eq!(r.start(&h), Err(E::InvalidTransition(Phase::WaitingHost)));
    let c = r.bind(&h).unwrap();
    assert_eq!(r.status(&c), Ok(Phase::WaitingAppApproval));
    assert_eq!(r.observe(&c).unwrap_err(), E::NeedsUser);
    assert_eq!(
        r.bind(&h).unwrap_err(),
        E::InvalidTransition(Phase::WaitingAppApproval)
    );
    admit(&r, &h, &c, &w);
    assert_eq!(r.status(&c), Ok(Phase::Ready));
    assert_eq!(r.ready(&h, &c), Err(E::InvalidTransition(Phase::Ready)));
    let v = request(&r, &c, 1);
    let op = r.mutate(&c, &v).unwrap();
    assert_eq!(r.status(&c), Ok(Phase::Acting));
    assert_eq!(r.observe(&c).unwrap_err(), E::Busy);
    r.pause(&c).unwrap();
    assert_eq!(r.status(&c), Ok(Phase::Cancelling));
    assert_eq!(r.poll(&c, &op), Ok(None));
    assert_eq!(r.resume(&c).unwrap_err(), E::Busy);
    reply(&w, false, true, false);
    assert_eq!(
        r.poll(&c, &op),
        Ok(Some(Completion::CancelledBeforeDispatch))
    );
    assert_eq!(r.status(&c), Ok(Phase::Paused));
    assert_eq!(r.mutate(&c, &v).unwrap_err(), E::Paused);
    let next = r.resume(&c).unwrap();
    // C04 rotates the approval lease with the controller.
    admit(&r, &h, &next, &w);
    assert_ne!(next.id(), c.id());
    assert_eq!(r.status(&c), Err(E::Unauthorized));
    assert_eq!(r.mutate(&next, &v).unwrap_err(), E::StaleObservation);
    r.worker_disconnected(&h).unwrap();
    assert_eq!(r.host_status(&h), Ok(Phase::Failed));
    assert_eq!(r.restore(&h).unwrap_err(), E::Closed);
    assert_eq!(r.status(&next), Err(E::Unauthorized));
    r.host_close(&h).unwrap();
    assert_eq!(r.host_status(&h), Ok(Phase::Ended));
    assert_eq!(r.start(&h), Err(E::Closed));
}

#[test]
fn every_target_field_is_rechecked_and_refusal_spends_the_observation() {
    for change in 0..13 {
        let (r, _, c, w) = ready();
        let v = request(&r, &c, 1);
        let original = w.data.lock().unwrap().target.clone();
        {
            let mut m = w.data.lock().unwrap();
            let t = m.target.as_mut().unwrap();
            match change {
                0 => t.id.process += 1,
                1 => t.id.window += 1,
                2 => t.generation += 1,
                3 => t.geometry.origin_x += 1,
                4 => t.geometry.origin_y -= 1,
                5 => t.geometry.pixel_width += 1,
                6 => t.geometry.pixel_height += 1,
                7 => t.geometry.scale_milli += 1,
                8 => t.focused = false,
                9 => t.capable = false,
                10 => t.id.app.push('x'),
                11 => {
                    t.id.scope = Scope::IsolatedTab {
                        profile: "other".into(),
                        tab: "synthetic-tab".into(),
                    }
                }
                _ => {
                    t.id.scope = Scope::IsolatedTab {
                        profile: "fresh".into(),
                        tab: "other".into(),
                    }
                }
            }
        }
        assert_eq!(r.mutate(&c, &v).unwrap_err(), E::StaleObservation);
        w.data.lock().unwrap().target = original;
        assert_eq!(r.mutate(&c, &v).unwrap_err(), E::StaleObservation);
        assert_eq!(w.data.lock().unwrap().attempts, 0);
    }
}

#[test]
fn reobserve_expiry_and_final_dispatch_drift() {
    let (r, h, w) = new(Duration::from_millis(5));
    r.start(&h).unwrap();
    let c = r.bind(&h).unwrap();
    admit(&r, &h, &c, &w);
    let v = request(&r, &c, 1);
    thread::sleep(Duration::from_millis(10));
    assert_eq!(r.mutate(&c, &v).unwrap_err(), E::StaleObservation);
    assert_eq!(w.data.lock().unwrap().attempts, 0);
    let (r, _, c, w) = ready();
    let old = request(&r, &c, 1);
    let v = request(&r, &c, 1);
    assert_eq!(r.mutate(&c, &old).unwrap_err(), E::StaleObservation);
    w.data.lock().unwrap().drift_on_dispatch = true;
    assert_eq!(r.mutate(&c, &v).unwrap_err(), E::NotExecuted);
    assert_eq!(r.mutate(&c, &v).unwrap_err(), E::StaleObservation);
    assert!(w.data.lock().unwrap().starts.is_empty());
    let v = request(&r, &c, 1);
    w.data.lock().unwrap().target = None;
    assert_eq!(r.observe(&c).unwrap_err(), E::TargetUnavailable);
    assert_eq!(r.mutate(&c, &v).unwrap_err(), E::StaleObservation);
}

#[test]
fn foreign_connection_host_or_public_references_cannot_act_or_spend_another_observation() {
    let (r, h, c, w) = ready();
    let (other, foreign, wrong, _) = ready();
    let v = request(&r, &c, 1);
    assert_eq!(r.mutate(&wrong, &v).unwrap_err(), E::Unauthorized);
    assert_eq!(r.host_close(&foreign), Err(E::Unauthorized));
    assert_eq!(other.takeover(&h), Err(E::Unauthorized));
    let mut bad = v.clone();
    bad["session_id"] = json!(other.id());
    assert_eq!(r.mutate(&c, &bad).unwrap_err(), E::Unauthorized);
    for reference in [c.id(), r.id(), "synthetic-tab", "3", "1"] {
        bad = v.clone();
        bad["observation_id"] = json!(reference);
        assert_eq!(r.mutate(&c, &bad).unwrap_err(), E::StaleObservation);
    }
    let op = r.mutate(&c, &v).unwrap();
    let other_op = other.mutate(&wrong, &request(&other, &wrong, 1)).unwrap();
    assert_eq!(r.poll(&c, &other_op), Err(E::UnknownOperation));
    assert_eq!(r.cancel(&c, &other_op), Err(E::UnknownOperation));
    reply(&w, true, false, false);
    assert_eq!(r.poll(&c, &op), Ok(Some(Completion::Returned)));
    assert_eq!(r.poll(&c, &op), Err(E::UnknownOperation));
    assert_eq!(w.data.lock().unwrap().starts.len(), 1);
}

#[test]
fn each_mutation_variant_uses_the_frozen_payload_and_refusals_consume() {
    let (r, _, c, w) = ready();
    for index in 1..=7 {
        let v = request(&r, &c, index);
        let op = r.mutate(&c, &v).unwrap();
        reply(&w, index != 2, false, false);
        assert_eq!(
            r.poll(&c, &op),
            Ok(Some(if index == 2 {
                Completion::Failed
            } else {
                Completion::Returned
            }))
        );
        assert_eq!(w.data.lock().unwrap().starts.last(), Some(&v));
        assert_eq!(r.mutate(&c, &v).unwrap_err(), E::StaleObservation);
    }
    for bad in 0..5 {
        let mut v = request(&r, &c, if bad == 3 { 4 } else { 1 });
        let old = v.clone();
        let error = match bad {
            0 => {
                v["target_generation"] = json!(3);
                E::StaleObservation
            }
            1 => {
                v["approval"] = json!(true);
                E::InvalidRequest
            }
            2 => {
                v["action"]["x"] = json!(64);
                E::NotExecuted
            }
            3 => {
                v["action"]["path"][1]["y"] = json!(40);
                E::NotExecuted
            }
            _ => {
                w.data.lock().unwrap().reject = true;
                E::NotExecuted
            }
        };
        assert_eq!(r.mutate(&c, &v).unwrap_err(), error);
        assert_eq!(r.mutate(&c, &old).unwrap_err(), E::StaleObservation);
    }
    assert_eq!(w.data.lock().unwrap().starts.len(), 7);
    assert_eq!(w.data.lock().unwrap().frees, 7);
}

#[test]
fn takeover_cancels_then_drains_and_only_the_host_can_replace_the_binding() {
    let (r, h, c, w) = ready();
    let v = request(&r, &c, 2);
    let op = r.mutate(&c, &v).unwrap();
    r.takeover(&h).unwrap();
    assert_eq!(r.status(&c), Err(E::Unauthorized));
    assert_eq!(r.resume(&c).unwrap_err(), E::Unauthorized);
    assert_eq!(r.restore(&h).unwrap_err(), E::Busy);
    assert_eq!(r.drain(&h), Ok(None));
    reply(&w, false, true, false);
    assert_eq!(r.drain(&h), Ok(Some(Completion::CancelledBeforeDispatch)));
    let replacement = r.restore(&h).unwrap();
    assert_eq!(r.ready(&h, &c), Err(E::Unauthorized));
    admit(&r, &h, &replacement, &w);
    assert_eq!(r.poll(&replacement, &op), Err(E::UnknownOperation));
    assert_eq!(r.mutate(&replacement, &v).unwrap_err(), E::StaleObservation);
    assert!(r
        .mutate(&replacement, &request(&r, &replacement, 1))
        .is_ok());
}

#[test]
fn cancelled_close_late_receipt_and_unknown_do_not_replay() {
    for outcome in 0..3 {
        let (r, h, c, w) = ready();
        let v = request(&r, &c, 1);
        let op = r.mutate(&c, &v).unwrap();
        r.cancel(&c, &op).unwrap();
        r.close(&c).unwrap();
        assert_eq!(r.host_status(&h), Ok(Phase::Cancelling));
        assert_eq!(r.takeover(&h), Err(E::Busy));
        assert_eq!(r.drain(&h), Ok(None));
        assert_eq!(r.observe(&c).unwrap_err(), E::Unauthorized);
        match outcome {
            0 => {
                reply(&w, false, true, false);
                r.drain(&h).unwrap();
                assert_eq!(r.host_status(&h), Ok(Phase::Ended));
            }
            1 => {
                reply(&w, true, false, false);
                assert_eq!(
                    r.drain(&h),
                    Err(E::OutcomeUnknown(Uncertain::LateResultAfterCancel))
                );
            }
            _ => {
                assert_eq!(
                    r.worker_disconnected(&h),
                    Err(E::OutcomeUnknown(Uncertain::LostWorker))
                );
            }
        }
        if outcome != 0 {
            assert_eq!(r.host_status(&h), Ok(Phase::Failed));
            r.host_close(&h).unwrap();
        }
        assert_eq!(r.mutate(&c, &v).unwrap_err(), E::Unauthorized);
        let (restarted, _, fresh, _) = ready();
        assert_eq!(restarted.mutate(&fresh, &v).unwrap_err(), E::Unauthorized);
        assert_eq!(w.data.lock().unwrap().cancels, 1);
        assert_eq!(w.data.lock().unwrap().starts.len(), 1);
    }
}

#[test]
fn concurrent_callers_get_one_dispatch_and_busy() {
    let (r, _, c, w) = ready();
    let v = request(&r, &c, 1);
    let gate = Arc::new(Barrier::new(3));
    let mut callers = vec![];
    for _ in 0..2 {
        let (r, c, v, gate) = (r.clone(), c.clone(), v.clone(), gate.clone());
        callers.push(thread::spawn(move || {
            gate.wait();
            r.mutate(&c, &v)
        }));
    }
    gate.wait();
    let outcomes: Vec<_> = callers.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(outcomes.iter().filter(|v| v.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| matches!(v, Err(E::Busy)))
            .count(),
        1
    );
    assert_eq!(w.data.lock().unwrap().starts.len(), 1);
}

proptest! {
    // C03/D12: changing public references, retrying, cancelling and replacing
    // observations must never produce a second dispatch from any one receipt.
    #[test]
    fn generated_sequences_never_spend_an_observation_twice(steps in prop::collection::vec(0u8..8,1..80)){
        let(r,h,mut c,w)=ready();
        let mut v=request(&r,&c,1);let mut pending=None;
        for step in steps {
            match step {
                0 if r.status(&c)==Ok(Phase::Ready)=>v=request(&r,&c,1),
                1|2=>if let Ok(op)=r.mutate(&c,&v){pending=Some(op)},
                3=>if let Some(op)=&pending{let _=r.cancel(&c,op);},
                4=>if let Some(op)=pending.take(){reply(&w,false,true,false);let _=r.poll(&c,&op);},
                5=>{let _=r.pause(&c);},
                6=>if let Ok(fresh)=r.resume(&c){admit(&r,&h,&fresh,&w);c=fresh},
                _=>{let mut other=v.clone();other["session_id"]=json!("foreign");prop_assert!(r.mutate(&c,&other).is_err());}
            }
        }
        let state=w.data.lock().unwrap();
        let unique:std::collections::HashSet<_>=state.starts.iter().map(|a|a["observation_id"].as_str().unwrap()).collect();
        prop_assert_eq!(state.starts.len(),unique.len());
    }
}

#[cfg(unix)]
#[test]
fn frozen_contract_client_observes_then_spends_one_bound_mutation() {
    use computer_use_contract::{client::Client, serve, Computer, Reply};
    use computer_use_runtime::Controller;
    use computer_use_worker::lane::Operation;
    use serde_json::Value;
    use std::io::BufReader;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    // This fixture gets a controller at construction. A peer never presents
    // a Host or chooses a controller through the tool's JSON. No C05 routes.
    struct BoundFixture {
        session: Arc<Runtime>,
        controller: Controller,
        started: mpsc::Sender<Operation>,
    }
    impl Computer for BoundFixture {
        fn call(&mut self, args: &Value) -> Reply {
            let base = &args["session_id"];
            let mut meta = json!({"protocol_version":1,"session_id":base,"status":"failed",
                "dispatch":"not_executed","error_code":"stale_session","outcome_unknown":false,"next_step":"none"});
            let mut png = None;
            if base == self.session.id() {
                if args["action"]["type"] == "screenshot" {
                    if let Ok(o) = self.session.observe(&self.controller) {
                        meta = json!({"protocol_version":1,"session_id":base,"status":"completed",
                            "dispatch":"confirmed","error_code":null,"outcome_unknown":false,"next_step":"none",
                            "observation_id":o.id,"target_generation":o.target.generation,"controller_id":o.controller_id,
                            "target":{"kind":"tab","width":o.target.geometry.pixel_width,"height":o.target.geometry.pixel_height}});
                        png = Some(
                            include_bytes!("../../computer-use-contract/tests/fixtures/pixel.png")
                                .to_vec(),
                        );
                    }
                } else {
                    match self.session.mutate(&self.controller, args) {
                        Ok(op) => {
                            self.started.send(op).unwrap();
                            meta = json!({"protocol_version":1,"session_id":base,"status":"in_progress",
                            "dispatch":"dispatched","error_code":null,"outcome_unknown":false,"next_step":"poll"})
                        }
                        Err(E::StaleObservation) => {
                            meta["error_code"] = json!("stale_observation");
                            meta["next_step"] = json!("reobserve");
                        }
                        Err(E::Busy | E::Paused) => {
                            // C01 has no dedicated busy wire code. This fixture reports
                            // a temporary refusal, keeping the connection usable.
                            meta["status"] = json!("paused");
                            meta["error_code"] = json!("paused");
                            meta["next_step"] = json!("await_user");
                        }
                        Err(E::Unauthorized | E::Closed) => (),
                        Err(E::OutcomeUnknown(_)) => {
                            meta["status"] = json!("unknown");
                            meta["dispatch"] = json!("possibly_dispatched");
                            meta["outcome_unknown"] = json!(true);
                            meta["error_code"] = json!("outcome_unknown");
                            meta["next_step"] = json!("reobserve");
                        }
                        Err(_) => {
                            meta["error_code"] = json!("permission_denied");
                            meta["next_step"] = json!("reobserve");
                        }
                    }
                }
            }
            Reply {
                metadata: meta,
                png,
            }
        }
    }
    let (r, h, c, w) = ready();
    {
        let mut world = w.data.lock().unwrap();
        let g = &mut world.target.as_mut().unwrap().geometry;
        g.pixel_width = 1;
        g.pixel_height = 1;
    }
    let (server, client) = UnixStream::pair().unwrap();
    let (started, received) = mpsc::channel();
    let handler = BoundFixture {
        started,
        session: r.clone(),
        controller: c.clone(),
    };
    let host = thread::spawn(move || {
        serve(BufReader::new(server.try_clone().unwrap()), server, handler).unwrap()
    });
    let mut wire = Client::connect(
        BufReader::new(client.try_clone().unwrap()),
        client.try_clone().unwrap(),
    )
    .unwrap();
    let mut observe = fixtures()[0].clone();
    observe["session_id"] = json!(r.id());
    let mut call = |v: &Value| {
        wire.request("tools/call", json!({"name":"computer","arguments":v}))
            .unwrap()
    };
    let observed = call(&observe);
    assert_eq!(observed["content"][1]["type"], "image");
    let metadata = &observed["structuredContent"];
    assert_eq!(metadata["controller_id"], c.id());
    let mut v = fixtures()[6].clone();
    v["session_id"] = json!(r.id());
    v["observation_id"] = metadata["observation_id"].clone();
    v["target_generation"] = metadata["target_generation"].clone();
    let sent = call(&v);
    assert_eq!(sent["structuredContent"]["status"], "in_progress");
    let busy = call(&v);
    assert_eq!(busy["structuredContent"]["status"], "paused");
    assert_eq!(busy["structuredContent"]["dispatch"], "not_executed");
    reply(&w, true, false, false);
    assert_eq!(
        r.poll(&c, &received.recv().unwrap()),
        Ok(Some(Completion::Returned))
    );
    let duplicate = call(&v);
    assert_eq!(
        duplicate["structuredContent"]["error_code"],
        "stale_observation"
    );
    assert_eq!(duplicate["structuredContent"]["next_step"], "reobserve");
    r.pause(&c).unwrap();
    let next = r.resume(&c).unwrap();
    // C04 rotates the approval lease with the controller.
    admit(&r, &h, &next, &w);
    let stale = call(&v);
    assert_eq!(stale["structuredContent"]["error_code"], "stale_session");
    assert_eq!(r.mutate(&next, &v).unwrap_err(), E::StaleObservation);
    assert_eq!(w.data.lock().unwrap().starts, vec![v]);
    client.shutdown(Shutdown::Write).unwrap();
    host.join().unwrap();
}

#[test]
fn integer_valued_json_numbers_use_the_c01_numeric_contract() {
    let (r, _, c, w) = ready();
    for index in [1, 4] {
        let mut args = request(&r, &c, index);
        args["target_generation"] = json!(2.0);
        if index == 1 {
            args["action"]["x"] = json!(-0.0);
            args["action"]["y"] = json!(39.0);
        } else {
            args["action"]["path"][1]["x"] = json!(12.0);
        }
        let op = r.mutate(&c, &args).unwrap();
        reply(&w, true, false, false);
        assert_eq!(r.poll(&c, &op), Ok(Some(Completion::Returned)));
    }
    let mut args = request(&r, &c, 1);
    args["action"]["x"] = json!(0.5);
    assert_eq!(r.mutate(&c, &args).unwrap_err(), E::InvalidRequest);
    assert_eq!(w.data.lock().unwrap().starts.len(), 2);
}

#[test]
fn stop_intent_precedes_probe_and_adapter_commit() {
    use std::time::Instant;
    // The adapter blocks at each of three different seams. On another thread
    // the notification must fence dispatch before it can acquire the mutex.
    for seam in 0..3 {
        for stop in 0..4 {
            let (r, h, c, w) = ready();
            let v = request(&r, &c, 1);
            let gate = Arc::new(Barrier::new(2));
            if seam == 2 {
                w.data.lock().unwrap().dispatch_wait = Some(gate.clone())
            } else {
                w.data.lock().unwrap().probe_wait = Some(gate.clone())
            }
            thread::scope(|threads| {
                let action = threads.spawn(|| {
                    if seam == 0 {
                        r.observe(&c).map(|_| ())
                    } else {
                        r.mutate(&c, &v).map(|_| ())
                    }
                });
                gate.wait();
                let stopping = threads.spawn(|| match stop {
                    0 => r.takeover(&h),
                    1 => r.host_close(&h),
                    2 => r.worker_disconnected(&h),
                    _ => r.connection_disconnected(&c),
                });
                let deadline = Instant::now() + Duration::from_secs(3);
                let fenced = loop {
                    if matches!(r.observe(&c), Err(E::Paused)) {
                        break true;
                    }
                    if Instant::now() >= deadline {
                        break false;
                    }
                    thread::yield_now()
                };
                gate.wait(); // Always let the fixture return before asserting.
                assert!(fenced);
                assert!(matches!(
                    action.join().unwrap(),
                    Err(E::Paused | E::NotExecuted)
                ));
                assert_eq!(stopping.join().unwrap(), Ok(()));
            });
            assert_eq!(r.status(&c), Err(E::Unauthorized));
            assert_eq!(
                r.host_status(&h),
                Ok(match stop {
                    1 => Phase::Ended,
                    2 => Phase::Failed,
                    _ => Phase::Paused,
                })
            );
            assert!(w.data.lock().unwrap().starts.is_empty());
        }
    }
}

#[test]
fn pending_readiness_and_late_eof_are_bound_to_the_original_connection() {
    let (r, h, w) = new(Duration::from_secs(30));
    r.start(&h).unwrap();
    let old = r.bind(&h).unwrap();
    r.takeover(&h).unwrap();
    assert!(r.ready(&h, &old).is_err());
    assert_eq!(r.status(&old), Err(E::Unauthorized));
    let fresh = r.restore(&h).unwrap();
    assert_eq!(r.ready(&h, &old), Err(E::Unauthorized));
    admit(&r, &h, &fresh, &w);
    let op = r.mutate(&fresh, &request(&r, &fresh, 1)).unwrap();
    assert_eq!(r.connection_disconnected(&old), Err(E::Unauthorized));
    assert_eq!(r.host_status(&h), Ok(Phase::Acting));
    assert_eq!(w.data.lock().unwrap().cancels, 0);
    assert_eq!(
        r.connection_disconnected(&fresh),
        Err(E::OutcomeUnknown(Uncertain::Unconfirmed))
    );
    assert_eq!(r.host_status(&h), Ok(Phase::Cancelling));
    assert_eq!(r.poll(&fresh, &op), Err(E::Unauthorized));
    reply(&w, false, true, false);
    r.drain(&h).unwrap();
    assert_eq!(r.host_status(&h), Ok(Phase::Paused));
    assert_eq!(w.data.lock().unwrap().cancels, 1);
}

#[test]
fn malformed_and_unknown_adapter_receipts_retire_the_runtime_without_replay() {
    for malformed in [false, true] {
        let (r, h, c, w) = ready();
        let v = request(&r, &c, 1);
        let op = r.mutate(&c, &v).unwrap();
        if malformed {
            w.data.lock().unwrap().receipt = Some(b"invalid".to_vec())
        } else {
            reply(&w, false, false, true)
        }
        let cause = if malformed {
            Uncertain::InvalidReceipt
        } else {
            Uncertain::Unconfirmed
        };
        assert_eq!(r.poll(&c, &op), Err(E::OutcomeUnknown(cause)));
        assert_eq!(r.host_status(&h), Ok(Phase::Failed));
        assert_eq!(r.mutate(&c, &v).unwrap_err(), E::Unauthorized);
        let world = w.data.lock().unwrap();
        assert_eq!((world.frees, world.starts.len()), (1, 1));
    }
}
