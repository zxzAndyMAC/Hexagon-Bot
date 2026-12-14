use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    store::Store,
    telemetry_store::Telemetry,
};
use hex_telemetry::quota::Source;
use std::time::Duration;
use uuid::Uuid;
#[test]
fn isolated_read_only_subscription_sample_is_idempotent_and_never_inferred()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let _store = Store::open(dir.path())?;
    let ledger = Telemetry::open(dir.path())?;
    let gate = AuthGate::new([7; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([7; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let a = Uuid::now_v7();
    let b = Uuid::now_v7();
    let issue = |scope, op| gate.issue(&s, scope, op, Duration::from_secs(5));
    let sample = serde_json::json!({"primary":{"usedPercent":22.5,"windowDurationMins":300}});
    let submit = |pool| {
        ledger.observe_subscription(
            &gate,
            &s,
            issue(pool, Op::Write)?,
            a,
            Source::AppServer,
            &sample,
        )
    };
    assert!(
        ledger
            .subscription(&gate, &s, issue(a, Op::Read)?, a)?
            .is_none()
    );
    assert!(submit(b).is_err());
    assert!(submit(a)?);
    assert!(!submit(a)?);
    drop(ledger);
    let ledger = Telemetry::open(dir.path())?;
    assert_eq!(
        ledger
            .subscription(&gate, &s, issue(a, Op::Read)?, a)?
            .ok_or("missing")?
            .remaining_bps,
        7750
    );
    assert!(
        ledger
            .subscription(&gate, &s, issue(b, Op::Read)?, b)?
            .is_none()
    );
    Ok(())
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig{cases:32,rng_seed:proptest::test_runner::RngSeed::Fixed(0x1500_2026),..Default::default()})]
    #[test]
    fn subscription_requires_matching_scope_permission_and_fresh_window(
        same in any::<bool>(), write in any::<bool>(), fresh in any::<bool>(), used in 0u8..=100
    ) {
        let dir = tempfile::tempdir()?;
        let _store = Store::open(dir.path())?;
        let ledger = Telemetry::open(dir.path())?;
        let gate = AuthGate::new([5;32]);
        let c = gate.challenge()?;
        let proof = AppKey::new([5;32]).prove(c.bytes());
        let s = gate.accept(c,&proof)?;
        let pool = Uuid::now_v7();
        let permit = gate.issue(&s, if same {pool} else {Uuid::now_v7()}, if write {Op::Write} else {Op::Read}, Duration::from_secs(2))?;
        let mut raw = serde_json::json!({"rate_limits":{"five_hour":{"used_percentage":used}}});
        if !fresh { raw["rate_limits"]["five_hour"]["resets_at"]=1.into(); }
        let ok = ledger.observe_subscription(&gate,&s,permit,pool,Source::StatusLine,&raw);
        let expected = same && write && fresh;
        prop_assert_eq!(ok.is_ok(),expected);
        let read = gate.issue(&s,pool,Op::Read,Duration::from_secs(2))?;
        let view = ledger.subscription(&gate,&s,read,pool)?;
        prop_assert_eq!(view.map(|v| v.remaining_bps),expected.then_some((100-u16::from(used))*100));
    }
}
