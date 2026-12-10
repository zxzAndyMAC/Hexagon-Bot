mod support;
use computer_use_runtime::approval::{Check, Decision, Kind, Risk};
use computer_use_runtime::{Error, Phase};
use proptest::prelude::*;
use serde_json::json;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;
use support::*;

fn waiting() -> (
    Arc<Runtime>,
    computer_use_runtime::Host,
    computer_use_runtime::Controller,
    World,
) {
    let (r, h, w) = new(Duration::from_secs(30));
    r.start(&h).unwrap();
    let c = r.bind(&h).unwrap();
    (r, h, c, w)
}

#[test]
fn no_authority_no_credential_loader_or_public_grant() {
    let (r, h, w) = bare(Duration::from_secs(30), owner(), make_source());
    r.start(&h).unwrap();
    let c = r.bind(&h).unwrap();
    let args = screenshot(&r);
    assert_eq!(r.request_approval(&c, &args), Err(Error::NeedsUser));
    assert_eq!(r.ready(&h, &c), Err(Error::NeedsUser));
    assert_eq!(r.observe(&c).unwrap_err(), Error::NeedsUser);
    assert_eq!(
        r.submit_approval(&h, &c, r.id(), "fixture-owner"),
        Err(Error::NeedsUser)
    );
    assert!(w.data.lock().unwrap().starts.is_empty());
    let (r, h, c, w) = waiting();
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    assert_eq!(r.approval_status(&c, &p.id), Ok(None));
    assert_eq!(r.request_approval(&c, &screenshot(&r)).unwrap().unwrap(), p);
    for bogus in ["true", "allow_once", "fixture-owner", r.id(), c.id(), &p.id] {
        assert_eq!(
            r.submit_approval(&h, &c, &p.id, bogus),
            Err(Error::Unauthorized)
        );
    }
    let mut bad = screenshot(&r);
    bad["allow"] = json!(true);
    assert_eq!(r.request_approval(&c, &bad), Err(Error::InvalidRequest));
    let (_, wrong, _, _) = waiting();
    assert_eq!(
        r.submit_approval(&wrong, &c, &p.id, "true"),
        Err(Error::Unauthorized)
    );
    assert_eq!(w.data.lock().unwrap().attempts, 0);
}

#[test]
fn forged_or_changed_pending_denial_and_duplicate_acknowledgements() {
    let (r, h, c, w) = waiting();
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    for n in 0..15 {
        let mut other = p.clone();
        match n {
            0 => other.id.push('x'),
            1 => other.owner.principal.push('x'),
            2 => other.owner.project.push('x'),
            3 => other.owner.host_generation += 1,
            4 => other.session.push('x'),
            5 => other.controller.push('x'),
            6 => other.app.signer.push('x'),
            7 => other.app.bundle.push('x'),
            8 => other.domain.push('x'),
            9 => other.target.window += 1,
            10 => other.action_sha256.push('x'),
            11 => other.version += 1,
            12 => other.kind = Kind::Sensitive,
            13 => other.authority_generation += 1,
            _ => other.risk = Risk::Login,
        }
        let src = sign(&w, &other, Decision::AllowSession);
        assert_eq!(
            r.submit_approval(&h, &c, &p.id, &src),
            Err(Error::Unauthorized)
        );
    }
    let src = sign(&w, &p, Decision::Deny);
    assert_eq!(r.submit_approval(&h, &c, &p.id, &src), Ok(Decision::Deny));
    assert_eq!(r.submit_approval(&h, &c, &p.id, &src), Ok(Decision::Deny));
    assert_eq!(r.approval_status(&c, &p.id), Ok(Some(Decision::Deny)));
    let late = sign(&w, &p, Decision::AlwaysAllowApp);
    assert!(r.submit_approval(&h, &c, &p.id, &late).is_err());
    assert_eq!(r.ready(&h, &c), Err(Error::NeedsUser));
    assert_eq!(r.renew_preference(&h, &c), Err(Error::NeedsUser));
    assert_eq!(w.data.lock().unwrap().attempts, 0);
}

#[test]
fn observe_and_mutation_each_consume_only_their_pending_once() {
    let (r, h, c, w) = waiting();
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    let id = sign(&w, &p, Decision::AllowOnce);
    r.submit_approval(&h, &c, &p.id, &id).unwrap();
    r.ready(&h, &c).unwrap();
    let args = request(&r, &c, 1);
    assert_eq!(
        r.submit_approval(&h, &c, &p.id, &id),
        Ok(Decision::AllowOnce)
    );
    let q = r.request_approval(&c, &args).unwrap().unwrap();
    assert_ne!(p.id, q.id);
    assert_eq!(
        r.submit_approval(&h, &c, &q.id, &id),
        Err(Error::Unauthorized)
    );
    let id = sign(&w, &q, Decision::AllowOnce);
    r.submit_approval(&h, &c, &q.id, &id).unwrap();
    let op = r.mutate(&c, &args).unwrap();
    reply(&w, true, false, false);
    r.poll(&c, &op).unwrap();
    r.submit_approval(&h, &c, &q.id, &id).unwrap();
    assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::StaleObservation);
    assert_eq!(r.observe(&c).unwrap_err(), Error::NeedsUser);
    assert_eq!(w.data.lock().unwrap().starts, vec![args]);
}

#[test]
fn each_sensitive_context_including_unknown_requires_exact_confirmation() {
    for risk in [
        Risk::Login,
        Risk::Payment,
        Risk::Submit,
        Risk::Delete,
        Risk::SecuritySettings,
        Risk::Unknown,
        Risk::OwnerConfirmation,
    ] {
        let (r, h, c, w) = waiting();
        let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
        r.submit_approval(&h, &c, &p.id, &sign(&w, &p, Decision::AlwaysAllowApp))
            .unwrap();
        r.ready(&h, &c).unwrap();
        w.authority.evidence.lock().unwrap().as_mut().unwrap().risk = risk;
        let args = request(&r, &c, 1);
        assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::NeedsUser);
        let args = request(&r, &c, 1);
        let q = r.request_approval(&c, &args).unwrap().unwrap();
        assert_eq!(q.kind, Kind::Sensitive);
        assert_eq!(
            r.submit_approval(&h, &c, &q.id, &sign(&w, &q, Decision::AllowSession)),
            Err(Error::Unauthorized)
        );
        let id = sign(&w, &q, Decision::AllowOnce);
        r.submit_approval(&h, &c, &q.id, &id).unwrap();
        let mut changed = args.clone();
        changed["action"]["x"] = json!(4);
        assert_eq!(r.mutate(&c, &changed).unwrap_err(), Error::NeedsUser);
        assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::StaleObservation);
        let fresh = request(&r, &c, 1);
        let q = r.request_approval(&c, &fresh).unwrap().unwrap();
        r.submit_approval(&h, &c, &q.id, &sign(&w, &q, Decision::AllowOnce))
            .unwrap();
        let op = r.mutate(&c, &fresh).unwrap();
        reply(&w, true, false, false);
        r.poll(&c, &op).unwrap();
        assert_eq!(w.data.lock().unwrap().starts, vec![fresh]);
    }
}

fn store_session(
    path: &std::path::Path,
    owner: computer_use_runtime::Owner,
    domain: &str,
    source: Arc<TestAuthority>,
) -> (
    Arc<Runtime>,
    computer_use_runtime::Host,
    computer_use_runtime::Controller,
    World,
) {
    let (r, h, w) = bare(Duration::from_secs(30), owner, source);
    attach(&r, &h, &w, path, domain, Duration::from_secs(60));
    r.start(&h).unwrap();
    let c = r.bind(&h).unwrap();
    (r, h, c, w)
}

#[test]
fn persisted_preference_requires_a_new_host_lease_and_revokes_other_open_handles() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("prefs.sqlite");
    let (r, h, c, w) = store_session(&path, owner(), "demo", make_source());
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    let src = sign(&w, &p, Decision::AlwaysAllowApp);
    r.submit_approval(&h, &c, &p.id, &src).unwrap();
    r.ready(&h, &c).unwrap();
    let args = request(&r, &c, 1);
    let mut next_owner = owner();
    next_owner.host_generation += 1;
    let (next, nh, nc, nw) = store_session(&path, next_owner, "demo", make_source());
    assert_eq!(next.ready(&nh, &nc), Err(Error::NeedsUser));
    assert!(next.submit_approval(&nh, &nc, &p.id, &src).is_err());
    next.renew_preference(&nh, &nc).unwrap();
    next.ready(&nh, &nc).unwrap();
    let fresh = request(&next, &nc, 1);
    for change in 0..4 {
        let mut o = owner();
        let policy = make_source();
        let domain = if change == 0 { "other" } else { "demo" };
        match change {
            1 => o.principal.push('x'),
            2 => o.project.push('x'),
            3 => policy
                .evidence
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .app
                .signer
                .push('x'),
            _ => {}
        }
        let (a, b, c, _) = store_session(&path, o, domain, policy);
        assert_eq!(a.renew_preference(&b, &c), Err(Error::NeedsUser));
    }
    r.revoke_app(&h).unwrap();
    assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::NeedsUser);
    assert_eq!(next.mutate(&nc, &fresh).unwrap_err(), Error::NeedsUser);
    assert_eq!(r.renew_preference(&h, &c), Err(Error::NeedsUser));
    assert!(r.submit_approval(&h, &c, &p.id, &src).is_err());
    admit(&r, &h, &c, &w);
    assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::StaleObservation);
    assert!(r.mutate(&c, &request(&r, &c, 1)).is_ok());
    assert_eq!(nw.data.lock().unwrap().attempts, 0);
}

#[test]
fn changed_host_generation_expiration_and_disconnect_fail_closed() {
    let (r, h, c, w) = waiting();
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    let src = sign(&w, &p, Decision::AllowSession);
    w.authority
        .evidence
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .authority_generation += 1;
    assert_eq!(
        r.submit_approval(&h, &c, &p.id, &src),
        Err(Error::NeedsUser)
    );
    admit(&r, &h, &c, &w);
    let args = request(&r, &c, 1);
    *w.authority.evidence.lock().unwrap() = None;
    assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::NeedsUser);
    r.connection_disconnected(&c).unwrap();
    let nc = r.restore(&h).unwrap();
    assert_eq!(
        r.submit_approval(&h, &c, &p.id, &src),
        Err(Error::Unauthorized)
    );
    assert_eq!(r.ready(&h, &nc), Err(Error::NeedsUser));
    assert_eq!(w.data.lock().unwrap().attempts, 0);

    let (r, h, w) = bare(Duration::from_secs(30), owner(), make_source());
    attach(
        &r,
        &h,
        &w,
        &w.dir.path().join("prefs"),
        "short",
        Duration::from_millis(60),
    );
    r.start(&h).unwrap();
    let c = r.bind(&h).unwrap();
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    let id = sign(&w, &p, Decision::AllowSession);
    thread::sleep(Duration::from_millis(80));
    assert_eq!(r.submit_approval(&h, &c, &p.id, &id), Err(Error::NeedsUser));
    admit(&r, &h, &c, &w);
    let args = request(&r, &c, 1);
    thread::sleep(Duration::from_millis(80));
    assert_eq!(r.mutate(&c, &args).unwrap_err(), Error::NeedsUser);
}

#[test]
fn app_once_and_sensitive_lease_expire_on_rebinding_or_observation_replacement() {
    let (r, h, c, w) = ready();
    w.authority.evidence.lock().unwrap().as_mut().unwrap().risk = Risk::Delete;
    let args = request(&r, &c, 1);
    let p = r.request_approval(&c, &args).unwrap().unwrap();
    let id = sign(&w, &p, Decision::AllowOnce);
    r.observe(&c).unwrap();
    assert_eq!(
        r.submit_approval(&h, &c, &p.id, &id),
        Err(Error::StaleObservation)
    );
    r.pause(&c).unwrap();
    let next = r.resume(&c).unwrap();
    assert_eq!(r.status(&next), Ok(Phase::WaitingAppApproval));
    assert!(r.submit_approval(&h, &next, &p.id, &id).is_err());
    assert_eq!(r.ready(&h, &next), Err(Error::NeedsUser));
}

#[test]
fn policy_loss_at_final_adapter_boundary_returns_without_dispatch() {
    for attr in 0..7 {
        let (r, _h, c, w) = ready();
        let args = request(&r, &c, 1);
        let barrier = Arc::new(Barrier::new(2));
        w.data.lock().unwrap().dispatch_wait = Some(barrier.clone());
        let worker = {
            let r = r.clone();
            thread::spawn(move || r.mutate(&c, &args))
        };
        barrier.wait();
        {
            let mut state = w.authority.evidence.lock().unwrap();
            let e = state.as_mut().unwrap();
            match attr {
                0 => e.preflight.accessibility = Check::Denied,
                1 => e.policy.permission = Check::Unknown,
                2 => e.policy.sandbox = Check::Denied,
                3 => e.policy.project_consent = Check::Denied,
                4 => e.risk = Risk::Payment,
                5 => e.app.signer.push('x'),
                _ => *state = None,
            }
        }
        barrier.wait();
        assert_eq!(worker.join().unwrap().unwrap_err(), Error::NeedsUser);
        assert!(w.data.lock().unwrap().starts.is_empty());
    }
}

proptest! {
    // C04/D12: no combination of missing platform/upstream facts may become
    // authorization, even when the authenticated owner previously approved.
    #[test]
    fn every_independent_precondition_is_live(mask in 0u8..128, unknown in any::<bool>()){
        let(r,_,c,w)=ready();
        let args=request(&r,&c,1);
        let check=|n:u8| if mask & (1<<n)==0 {Check::Granted}else if unknown {Check::Unknown}else{Check::Denied};
        {let mut s=w.authority.evidence.lock().unwrap();let e=s.as_mut().unwrap();
         e.preflight.accessibility=check(0);e.preflight.screen_recording=check(1);e.preflight.active_desktop=check(2);
         e.preflight.isolated_profile=check(3);e.policy.project_consent=check(4);e.policy.permission=check(5);e.policy.sandbox=check(6);}
        let p=r.preflight(&c).unwrap();prop_assert_eq!(p.accessibility,check(0));prop_assert_eq!(p.screen_recording,check(1));
        prop_assert_eq!(p.active_desktop,check(2));prop_assert_eq!(p.isolated_profile,check(3));
        prop_assert_eq!(r.mutate(&c,&args).is_ok(),mask==0);
        prop_assert_eq!(w.data.lock().unwrap().starts.len(),usize::from(mask==0));
    }
}

#[test]
fn delayed_owner_or_storage_cannot_persist_expired_consent() {
    for wait_on_store in [false, true] {
        let (r, h, w) = bare(Duration::from_secs(30), owner(), make_source());
        let path = w.dir.path().join("duration.sqlite");
        attach(&r, &h, &w, &path, "domain", Duration::from_millis(120));
        r.start(&h).unwrap();
        let c = r.bind(&h).unwrap();
        let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
        let source = sign(&w, &p, Decision::AlwaysAllowApp);
        let wait = Arc::new(Barrier::new(2));
        *w.authority.decision_wait.lock().unwrap() = Some(wait.clone());
        let db = rusqlite::Connection::open(&path).unwrap();
        let io = thread::spawn(move || r.submit_approval(&h, &c, &p.id, &source));
        wait.wait();
        if wait_on_store {
            db.execute_batch("BEGIN IMMEDIATE").unwrap();
            wait.wait();
        }
        thread::sleep(Duration::from_millis(155));
        if wait_on_store {
            db.execute_batch("ROLLBACK").unwrap()
        } else {
            wait.wait();
        }
        assert_eq!(io.join().unwrap(), Err(Error::NeedsUser));
        let (s, h, c, _) = store_session(&path, owner(), "domain", make_source());
        assert_eq!(s.renew_preference(&h, &c), Err(Error::NeedsUser));
    }
}

#[test]
fn signer_change_cannot_redirect_revoke_and_takeover_requires_fresh_owner() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prefs");
    let (r, h, c, w) = store_session(&path, owner(), "domain", make_source());
    let p = r.request_approval(&c, &screenshot(&r)).unwrap().unwrap();
    r.submit_approval(&h, &c, &p.id, &sign(&w, &p, Decision::AlwaysAllowApp))
        .unwrap();
    r.ready(&h, &c).unwrap();
    let (other, oh, oc, _) = store_session(&path, owner(), "domain", make_source());
    other.renew_preference(&oh, &oc).unwrap();
    other.ready(&oh, &oc).unwrap();
    r.takeover(&h).unwrap();
    let c = r.restore(&h).unwrap();
    assert_eq!(r.renew_preference(&h, &c), Err(Error::NeedsUser));
    admit(&r, &h, &c, &w);
    w.authority
        .evidence
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .app
        .signer
        .push('x');
    assert_eq!(
        r.request_approval(&c, &screenshot(&r)),
        Err(Error::NeedsUser)
    );
    r.revoke_app(&h).unwrap();
    assert_eq!(other.observe(&oc).unwrap_err(), Error::NeedsUser);
}
#[test]
fn token_without_fenced_enqueue_drains_and_retires_the_controller() {
    use computer_use_worker::lane::{Completion, Uncertain};
    let (r, h, c, w) = ready();
    let a = request(&r, &c, 1);
    w.data.lock().unwrap().unguarded_token = true;
    assert_eq!(
        r.mutate(&c, &a).unwrap_err(),
        Error::OutcomeUnknown(Uncertain::InvalidReceipt)
    );
    assert_eq!(r.host_status(&h), Ok(Phase::Cancelling));
    assert_eq!(r.status(&c), Err(Error::Unauthorized));
    reply(&w, false, true, false);
    assert_eq!(r.drain(&h), Ok(Some(Completion::CancelledBeforeDispatch)));
    assert_eq!(r.host_status(&h), Ok(Phase::Ended));
    assert_eq!(w.data.lock().unwrap().cancels, 1);
}

#[test]
fn shared_reader_and_observation_deadline_cannot_publish_an_expired_preference() {
    for expire_observation in [false, true] {
        let short = Duration::from_millis(200);
        let (r, h, w) = bare(
            if expire_observation {
                short
            } else {
                Duration::from_secs(30)
            },
            owner(),
            make_source(),
        );
        let path = w.dir.path().join("shared-reader.sqlite");
        attach(
            &r,
            &h,
            &w,
            &path,
            "domain",
            if expire_observation {
                Duration::from_secs(10)
            } else {
                short
            },
        );
        r.start(&h).unwrap();
        let c = r.bind(&h).unwrap();
        let shot = screenshot(&r);
        let args = if expire_observation {
            // Spend an app-once observation so the next (action-bound) app
            // decision can attempt a lasting preference on the same receipt.
            let p = r.request_approval(&c, &shot).unwrap().unwrap();
            let src = sign(&w, &p, Decision::AllowOnce);
            r.submit_approval(&h, &c, &p.id, &src).unwrap();
            r.ready(&h, &c).unwrap();
            request(&r, &c, 1)
        } else {
            shot
        };
        let p = r.request_approval(&c, &args).unwrap().unwrap();
        let src = sign(&w, &p, Decision::AlwaysAllowApp);
        let wait = Arc::new(Barrier::new(2));
        *w.authority.decision_wait.lock().unwrap() = Some(wait.clone());
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader
            .execute_batch(
                "PRAGMA journal_mode=DELETE; BEGIN; SELECT count(*) FROM app_preferences;",
            )
            .unwrap();
        let io = thread::spawn(move || r.submit_approval(&h, &c, &p.id, &src));
        wait.wait();
        wait.wait();
        thread::sleep(short + Duration::from_millis(55));
        reader.execute_batch("ROLLBACK").unwrap();
        assert_eq!(
            io.join().unwrap(),
            Err(if expire_observation {
                Error::StaleObservation
            } else {
                Error::NeedsUser
            })
        );
        let (s, h, c, _) = store_session(&path, owner(), "domain", make_source());
        assert_eq!(s.renew_preference(&h, &c), Err(Error::NeedsUser));
        assert!(w.data.lock().unwrap().starts.is_empty());
    }
}
#[test]
fn zero_after_fenced_enqueue_keeps_unknown_and_refuses_replay() {
    use computer_use_worker::lane::Uncertain;
    let (r, h, c, w) = ready();
    let a = request(&r, &c, 1);
    w.data.lock().unwrap().zero_after_commit = true;
    assert_eq!(
        r.mutate(&c, &a).unwrap_err(),
        Error::OutcomeUnknown(Uncertain::InvalidReceipt)
    );
    assert_eq!(r.host_status(&h), Ok(Phase::Failed));
    assert_eq!(r.mutate(&c, &a).unwrap_err(), Error::Unauthorized);
    assert_eq!(w.data.lock().unwrap().starts, vec![a]);
}

#[test]
fn delayed_saved_receipt_reports_the_durable_choice_without_an_execution_lease() {
    let (s, h, w) = bare(Duration::from_secs(10), owner(), make_source());
    let path = w.dir.path().join("late-delivery");
    let ttl = Duration::from_millis(300);
    attach(&s, &h, &w, &path, "example", ttl);
    s.start(&h).unwrap();
    let c = s.bind(&h).unwrap();
    let p = s.request_approval(&c, &screenshot(&s)).unwrap().unwrap();
    let src = sign(&w, &p, Decision::AlwaysAllowApp);
    *w.authority.after_witness.lock().unwrap() =
        Some((path.clone(), ttl + Duration::from_millis(20)));
    assert_eq!(
        s.submit_approval(&h, &c, &p.id, &src),
        Ok(Decision::AlwaysAllowApp)
    );
    assert_eq!(
        s.approval_status(&c, &p.id),
        Ok(Some(Decision::AlwaysAllowApp))
    );
    assert_eq!(
        s.submit_approval(&h, &c, &p.id, &src),
        Ok(Decision::AlwaysAllowApp)
    );
    assert_eq!(s.ready(&h, &c), Err(Error::NeedsUser));
    let (next, other, controller, _) = store_session(&path, owner(), "example", make_source());
    next.renew_preference(&other, &controller).unwrap();
    next.ready(&other, &controller).unwrap();
    assert!(w.data.lock().unwrap().starts.is_empty());
}
