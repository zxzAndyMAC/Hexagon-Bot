use hex_daemon::store::*;
use uuid::Uuid;
type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn committed_tail_is_ordered_and_reopens() -> Test {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let bot = store.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let session = store.session(Target::Direct(bot), None)?;
    let fence = store.begin(session, bot)?;
    store.append(fence, "first")?;
    store.append(fence, "second")?;
    drop(store);
    let store = Store::open(dir.path())?;
    let tail = store.since(session, 1)?;
    assert_eq!(
        tail.iter()
            .map(|e| (e.seq, e.body.as_str()))
            .collect::<Vec<_>>(),
        [(2, "first"), (3, "second")]
    );
    assert_eq!(tail[0].id.get_version_num(), 7);
    assert_eq!(store.current(session, fence.turn, bot)?, fence);
    Ok(())
}

#[test]
fn concurrent_switch_has_one_winner_and_keeps_other_group_slot_live() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let slots = [
        hex_daemon::ids::BackendId::fresh(),
        hex_daemon::ids::BackendId::fresh(),
    ];
    let a = db.bot(&slots)?;
    let b = db.bot(&slots)?;
    let session = db.session(Target::Group(db.group(&[a, b])?), None)?;
    let old = db.begin(session, a)?;
    let peer = db.begin(session, b)?;
    let other = db.clone();
    let race = std::thread::spawn(move || other.switch(old, Switch::RateLimited));
    let one = db.switch(old, Switch::RateLimited);
    let two = race.join().map_err(|_| "join")?;
    assert_ne!(one.is_ok(), two.is_ok());
    let next = one.or(two)?;
    assert_eq!(next.epoch, 1);
    assert!(db.append(old, "late").is_err());
    assert!(db.append(Fence { bot: b, ..next }, "mixed").is_err());
    db.append(peer, "peer")?;
    assert_eq!(db.since(session, 0)?.len(), 4);
    assert_eq!(db.handoff(next.attempt)?.digest_through_seq, 2);
    assert!(db.switch(next, Switch::RateLimited).is_err());
    Ok(())
}

#[test]
fn uncertain_write_survives_restart_and_receipt_prevents_replay() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let bot = db.bot(&[
        hex_daemon::ids::BackendId::fresh(),
        hex_daemon::ids::BackendId::fresh(),
    ])?;
    let session = db.session(Target::Direct(bot), None)?;
    let old = db.begin(session, bot)?;
    let action = hex_daemon::ids::ActionId::fresh();
    db.intent(old, action)?;
    drop(db);
    let db = Store::open(dir.path())?;
    assert!(matches!(
        db.switch(old, Switch::RateLimited),
        Err(hex_daemon::Error::OutcomeUnknown)
    ));
    assert!(db.intent(old, hex_daemon::ids::ActionId::fresh()).is_err());
    db.receipt(old, action, [4; 32])?;
    let new = db.switch(old, Switch::RateLimited)?;
    assert!(db.intent(new, action).is_err());
    db.receipt(old, action, [4; 32])?;
    assert!(db.receipt(old, action, [2; 32]).is_err());
    assert_eq!(
        db.handoff(new.attempt)?.completed_tool_receipts,
        [(action, [4; 32])]
    );
    db.cancel(new)?;
    assert!(db.intent(new, hex_daemon::ids::ActionId::fresh()).is_err());
    assert!(db.append(new, "late").is_err());
    Ok(())
}

#[test]
fn stale_native_binding_forces_rebuild_before_resume() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let bot = db.bot(&[
        hex_daemon::ids::BackendId::fresh(),
        hex_daemon::ids::BackendId::fresh(),
    ])?;
    let session = db.session(Target::Direct(bot), None)?;
    let a = db.begin(session, bot)?;
    let native = Uuid::now_v7();
    db.synced(a, native, 1)?;
    assert_eq!(db.resume(a)?.native, Some(native));
    let b = db.switch(a, Switch::QuotaExhausted)?;
    db.append(b, "answer")?;
    let back = db.switch(b, Switch::Manual(a.backend))?;
    assert_eq!(db.resume(back)?.native, None);
    assert!(db.synced(a, native, 4).is_err());
    assert!(db.synced(back, native, 5).is_err());
    let fresh = Uuid::now_v7();
    db.synced(back, fresh, 4)?;
    assert_eq!(db.resume(back)?.native, Some(fresh));
    Ok(())
}

#[test]
fn late_usage_is_idempotent_and_a_locked_ledger_never_stalls_chat() -> Test {
    use hex_daemon::telemetry_store::*;
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let ledger = Telemetry::open(dir.path())?;
    let bot = db.bot(&[
        hex_daemon::ids::BackendId::fresh(),
        hex_daemon::ids::BackendId::fresh(),
    ])?;
    let s = db.session(Target::Direct(bot), None)?;
    let old = db.begin(s, bot)?;
    let new = db.switch(old, Switch::RateLimited)?;
    let record = Usage {
        attempt_id: old.attempt,
        request_id: hex_daemon::ids::RequestId::fresh(),
        domain: Domain::Local,
        sample: 1,
        input: 5,
        output: 3,
        source: Source::ObservedLocal,
    };
    let lock = rusqlite::Connection::open(dir.path().join("telemetry.sqlite"))?;
    lock.execute_batch("BEGIN IMMEDIATE")?;
    let writer = ledger.clone();
    let job = std::thread::spawn(move || writer.record(record));
    db.append(new, "chat")?;
    assert!(!job.is_finished());
    lock.execute_batch("ROLLBACK")?;
    assert!(job.join().map_err(|_| "join")??);
    assert!(!ledger.record(record)?);
    assert!(ledger.record(Usage {
        attempt_id: new.attempt,
        ..record
    })?);
    assert!(ledger.record(Usage {
        domain: Domain::Account,
        ..record
    })?);
    assert!(ledger.record(Usage {
        sample: 2,
        ..record
    })?);
    assert_eq!(ledger.output(old.attempt, Domain::Local)?, 6);
    let account = Uuid::now_v7();
    ledger.quota(account, 7, Source::Estimated)?;
    drop(ledger);
    let reopened = Telemetry::open(dir.path())?;
    assert!(!reopened.latest(account)?.authoritative);
    assert_eq!(reopened.output(new.attempt, Domain::Local)?, 3);
    Ok(())
}

#[test]
fn exhausted_chain_releases_the_slot_and_refuses_late_results() -> Test {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let bot = store.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let session = store.session(Target::Direct(bot), None)?;
    let old = store.begin(session, bot)?;
    assert!(store.switch(old, Switch::BackendUnavailable).is_err());
    assert!(store.append(old, "late").is_err());
    store.begin(session, bot)?;
    Ok(())
}

#[test]
fn telemetry_cannot_attach_to_a_misplaced_session_database() -> Test {
    let dir = tempfile::tempdir()?;
    drop(Store::open(dir.path())?);
    std::fs::rename(
        dir.path().join("main.sqlite"),
        dir.path().join("telemetry.sqlite"),
    )?;
    assert!(hex_daemon::telemetry_store::Telemetry::open(dir.path()).is_err());
    Ok(())
}

#[test]
fn one_unknown_action_blocks_reactivation_after_cancellation() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let bot = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let s = db.session(Target::Direct(bot), None)?;
    let old = db.begin(s, bot)?;
    let action = hex_daemon::ids::ActionId::fresh();
    db.intent(old, action)?;
    db.cancel(old)?;
    assert!(matches!(
        db.begin(s, bot),
        Err(hex_daemon::Error::OutcomeUnknown)
    ));
    db.receipt(old, action, [1; 32])?;
    db.begin(s, bot)?;
    Ok(())
}

#[test]
fn rebuild_plan_contains_the_frozen_capsule_and_gap_cursor() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let bot = db.bot(&[
        hex_daemon::ids::BackendId::fresh(),
        hex_daemon::ids::BackendId::fresh(),
    ])?;
    let s = db.session(Target::Direct(bot), None)?;
    let first = db.begin(s, bot)?;
    db.synced(first, Uuid::now_v7(), 1)?;
    let fallback = db.switch(first, Switch::RateLimited)?;
    db.append(fallback, "kept")?;
    let back = db.switch(fallback, Switch::Manual(first.backend))?;
    let plan = db.resume(back)?;
    assert_eq!(plan.replay_after, 1);
    assert_eq!(plan.rebuild.ok_or("capsule")?.identity_header, fallback);
    assert_eq!(db.since(s, plan.replay_after)?[1].body, "kept");
    Ok(())
}

#[test]
fn domain_ids_reject_wrong_version_and_variant_without_changing_wire_shape() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let b = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let s = db.session(Target::Direct(b), None)?;
    let f = db.begin(s, b)?;
    for key in ["attempt", "bot", "turn", "session", "backend"] {
        let mut value = serde_json::to_value(f)?;
        assert_eq!(value[key].as_str().ok_or("wire")?.len(), 36);
        for bad in [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-7000-0000-000000000001",
        ] {
            value[key] = serde_json::json!(bad);
            assert!(serde_json::from_value::<Fence>(value.clone()).is_err());
        }
    }
    Ok(())
}

#[test]
fn latest_quota_preserves_local_account_amount_and_provenance_across_reopen() -> Test {
    use hex_daemon::telemetry_store::{Source, Telemetry};
    let dir = tempfile::tempdir()?;
    let ledger = Telemetry::open(dir.path())?;
    let account = Uuid::now_v7();
    let other = Uuid::now_v7();
    ledger.quota(account, 11, Source::Exact)?;
    ledger.quota(other, u32::MAX, Source::Exact)?;
    ledger.quota(account, 0, Source::ObservedLocal)?;
    drop(ledger);
    let reopened = Telemetry::open(dir.path())?;
    let local = reopened.latest(account)?;
    assert_eq!(local.account, account);
    assert_eq!(local.remaining_units, 0);
    assert!(matches!(local.source, Source::ObservedLocal));
    assert!(!local.authoritative);
    let exact = reopened.latest(other)?;
    assert_eq!(exact.account, other);
    assert_eq!(exact.remaining_units, u32::MAX);
    assert!(matches!(exact.source, Source::Exact));
    assert!(exact.authoritative);
    reopened.quota(other, 7, Source::Estimated)?;
    let estimated = reopened.latest(other)?;
    assert!(matches!(estimated.source, Source::Estimated));
    assert!(!estimated.authoritative);
    assert!(reopened.latest(Uuid::now_v7()).is_err());
    Ok(())
}
