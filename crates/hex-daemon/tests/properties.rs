use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    memory::{can_undo, validate},
    store::{Store, Switch, Target},
    telemetry_store::{Domain, Source, Telemetry, Usage},
};
use proptest::{
    prelude::*,
    test_runner::{Config, FileFailurePersistence, RngSeed},
};
use std::time::Duration;
use uuid::Uuid;
fn seeded(cases: u32) -> Config {
    Config {
        cases,
        rng_seed: RngSeed::Fixed(0x8295_2026_1214),
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "tests/properties.proptest-regressions",
        ))),
        ..Config::default()
    }
}
proptest! {
    #![proptest_config(seeded(512))]
    #[test]
    fn capabilities_never_survive_scope_subject_or_generation_change(
        changes in prop::collection::vec(0u8..6,0..12), privileged in any::<bool>()
    ){
        let gate=AuthGate::new([7;32]);
        let c=gate.challenge()?;
        let proof=AppKey::new([7;32]).prove(c.bytes());
        let s=gate.accept(c,&proof)?;
        let remote=gate.remote();
        let target=Uuid::now_v7();
        let op=if privileged{Op::Install}else{Op::Ping};
        let permit=gate.issue(&s,target,op,Duration::from_secs(3))?;
        let mut end=&s;
        let mut scope=target;
        let mut action=op;
        for &change in &changes{
            match change{
                0=>gate.revoke(&s)?,
                1=>gate.rotate(&s)?,
                2=>scope=Uuid::now_v7(),
                3=>end=&remote,
                4=>action=Op::Read,
                _=>{}
            }
        }
        prop_assert_eq!(gate.consume(end,scope,action,permit).is_ok(),changes.iter().all(|c|*c==5));
    }

    #[test]
    fn secret_markers_and_undo_boundary_are_fail_closed(
        offset in -100i64..5100,
        key in "(?i:api[ _-]?key|bearer|token|passphrase|client_secret)",
        filler in "[a-zA-Z0-9]{1,32}"
    ){
        let text=format!("remember {key}: {filler}");
        prop_assert!(validate(&text).is_err());
        prop_assert_eq!(can_undo(10000,10000+offset),(0..5000).contains(&offset));
    }
}

proptest! {
    #![proptest_config(seeded(32))]
    #[test]
    fn committed_effect_stays_unique_across_fences_but_usage_is_per_attempt(
        ops in prop::collection::vec(0u8..8,1..13), interrupted in any::<bool>()
    ){
        let root=tempfile::tempdir()?;
        let db=Store::open(root.path())?;
        let ledger=Telemetry::open(root.path())?;
        let bot=db.bot(&[Uuid::now_v7(),Uuid::now_v7()])?;
        let s=db.session(Target::Direct(bot),None)?;
        let a=db.begin(s,bot)?;
        let key=Uuid::now_v7();
        db.intent(a,key)?;
        if interrupted{
            prop_assert!(db.switch(a,Switch::RateLimited).is_err());
            prop_assert!(db.intent(a,key).is_err());
        }
        db.receipt(a,key,[4;32])?;
        let b=db.switch(a,Switch::QuotaExhausted)?;
        let request_id=Uuid::now_v7();
        let mut counted=[false;2];
        let mut messages=0;
        for step in ops{
            match step{
                0=>prop_assert!(db.append(a,"late").is_err()),
                1=>{db.append(b,"accepted")?;messages+=1;}
                2=>prop_assert!(db.switch(a,Switch::RateLimited).is_err()),
                3=>prop_assert!(db.intent(b,key).is_err()),
                4=>prop_assert!(db.switch(b,Switch::PolicyHardRefusal).is_err()),
                5=>db.receipt(a,key,[4;32])?,
                _=>{
                    let index=(step-6) as usize;
                    let attempt_id=[a,b][index].attempt;
                    let record=Usage{attempt_id,request_id,domain:Domain::Local,sample:0,input:21,output:1,source:Source::Exact};
                    prop_assert_eq!(ledger.record(record)?,!counted[index]);
                    counted[index]=true;
                }
            }
        }
        let events=db.since(s,2)?;
        prop_assert_eq!(events.len(),messages);
        prop_assert!(events.iter().all(|e|e.attempt==b.attempt));
        for (i,f) in [a,b].iter().enumerate(){
            prop_assert_eq!(ledger.output(f.attempt,Domain::Local)?,i64::from(counted[i]));
        }
        prop_assert_eq!(db.handoff(b.attempt)?.completed_tool_receipts.len(),1);
    }
}
