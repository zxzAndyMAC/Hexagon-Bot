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
        let bot=db.bot(&[hex_daemon::ids::BackendId::fresh(),hex_daemon::ids::BackendId::fresh()])?;
        let s=db.session(Target::Direct(bot),None)?;
        let a=db.begin(s,bot)?;
        let key=hex_daemon::ids::ActionId::fresh();
        db.intent(a,key)?;
        if interrupted{
            prop_assert!(db.switch(a,Switch::RateLimited).is_err());
            prop_assert!(db.intent(a,key).is_err());
        }
        db.receipt(a,key,[4;32])?;
        let b=db.switch(a,Switch::QuotaExhausted)?;
        let request_id=hex_daemon::ids::RequestId::fresh();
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

proptest! {
    #![proptest_config(seeded(32))]
    #[test]
    fn virtual_group_schedule_keeps_receipts_bills_and_visible_heads_separate(
        schedule in prop::collection::vec((0u8..8,0u8..4),2..10)
    ){
        use hex_daemon::ids::{RequestId,BackendId};
        let dir=tempfile::tempdir()?;
        let db=Store::open(dir.path())?;
        let ledger=Telemetry::open(dir.path())?;
        let slots=[BackendId::fresh(),BackendId::fresh()];
        let a=db.bot(&slots)?;let b=db.bot(&slots)?;
        let s=db.session(Target::Group(db.group(&[a,b])?),None)?;
        let old=db.begin(s,a)?;let peer=db.begin(s,b)?;
        let mut live=old;
        let mut seen=[false;2];
        let mut heads=[1,2];
        let request_id=RequestId::fresh();
        let action=hex_daemon::ids::ActionId::fresh();
        let mut queue=schedule;
        // Equal virtual ticks execute in insertion order, without wall-clock sleeps.
        queue.extend([(0,5),(1,6),(2,7),(3,8),(4,4),(5,0),(5,9),(6,2),(6,3),(7,1)]);
        queue.sort_by_key(|&(tick,_)|tick);
        for (tick,op) in queue{
            match op{
                0 if tick<=4=>heads[0]=db.append(old,"before")?,
                0=>prop_assert!(db.append(old,"stale").is_err()),
                1=>heads[1]=db.append(peer,"peer")?,
                5=>db.intent(old,action)?,
                6=>db.intent(peer,action)?,
                7=>{
                    prop_assert!(db.receipt(peer,hex_daemon::ids::ActionId::fresh(),[1;32]).is_err());
                    db.receipt(old,action,[1;32])?;
                }
                8=>db.receipt(peer,action,[2;32])?,
                9=>{
                    db.receipt(old,action,[1;32])?;
                    prop_assert!(db.receipt(old,action,[2;32]).is_err());
                    prop_assert!(db.intent(live,action).is_err());
                    prop_assert_eq!(db.handoff(live.attempt)?.completed_tool_receipts,vec![(action,[1;32])]);
                }
                4=>{live=db.switch(old,Switch::RateLimited)?;heads[0]=db.since(s,0)?.last().ok_or(hex_daemon::Error::Invalid)?.seq;}
                _=>{
                    let i=(op-2) as usize;
                    let u=Usage{attempt_id:[old,peer][i].attempt,request_id,domain:Domain::Local,sample:1,input:21,output:1,source:Source::Exact};
                    prop_assert_eq!(ledger.record(u)?,!seen[i]);
                    seen[i]=true;
                }
            }
        }
        prop_assert_eq!(db.resume(live)?.through,heads[0]);
        prop_assert_eq!(db.resume(peer)?.through,heads[1]);
        let other=db.switch(peer,Switch::RateLimited)?;
        prop_assert_eq!(db.handoff(other.attempt)?.completed_tool_receipts,vec![(action,[2;32])]);
        for f in [old,peer]{prop_assert_eq!(ledger.output(f.attempt,Domain::Local)?,1);}
    }
}
