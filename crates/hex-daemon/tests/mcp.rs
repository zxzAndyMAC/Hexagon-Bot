use hex_core::{AutonomyLevel::*, AutonomyPolicy, McpServerState, WorkspaceScopeId, sha256};
use hex_daemon::{
    auth::{AppKey, AuthGate, Session},
    mcp::*,
    store::Store,
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::*},
};
type Test = Result<(), Box<dyn std::error::Error>>;
fn host() -> hex_daemon::Result<(AuthGate, Session)> {
    let gate = AuthGate::new([11; 32]);
    let c = gate.challenge()?;
    let p = AppKey::new([11; 32]).prove(c.bytes());
    let s = gate.accept(c, &p)?;
    Ok((gate, s))
}
const SCRIPT: &str = r#"import sys,json,os
def reply(q,x):
 print(json.dumps(dict(jsonrpc="2.0",id=q["id"],result=x)),flush=True)
batch=[]
for line in sys.stdin:
 q=json.loads(line)
 if q['method']=='initialize':
  reply(q,dict(protocolVersion="2025-03-26",capabilities=dict(tools={}),serverInfo=dict(name="fixture",version="1")))
 elif q['method']=='tools/call':
  x=q['params']['arguments']
  if x=="die":sys.exit(7)
  if x=="echo":reply(q,os.environ['MCP_CREDENTIAL'])
  elif type(x)==int:
   batch.append(q)
   if len(batch)==16:
    if len(sys.argv)>1:
     import time
     open(sys.argv[1],"w").close()
     while not os.path.exists(sys.argv[2]):time.sleep(0.003)
    for a in reversed(batch):reply(a,[a['params']['arguments'],os.getpid()])
  else:reply(q,os.getpid())
"#;
fn config() -> Server {
    Server {
        program: "/usr/bin/python3".into(),
        args: vec!["-I".into(), "-u".into(), "-c".into(), SCRIPT.into()],
        workspace: Some(WorkspaceScopeId::from_digest(sha256(b"one"))),
        policy: AutonomyPolicy::new(L3, L2),
        rss_limit: 128 * 1024 * 1024,
        credential: None,
    }
}
#[derive(Default)]
struct Meter {
    now: AtomicU64,
    rss: AtomicU64,
    sampled_at: AtomicU64,
}
impl Metrics for Meter {
    fn now_ms(&self) -> u64 {
        self.now.load(SeqCst)
    }
    fn rss(&self, pid: u32) -> hex_daemon::Result<u64> {
        self.sampled_at.store(self.now_ms(), SeqCst);
        match self.rss.load(SeqCst) {
            0 => process_rss(pid),
            n => Ok(n),
        }
    }
}
fn index() -> Vec<Tool> {
    vec![Tool {
        name: "run".into(),
        description: "fixture".into(),
        schema_sha256: sha256(b"{}").to_hex(),
        minimum_tier: 2,
    }]
}
#[test]
fn cold_index_concurrent_reversed_responses_idle_and_rss() -> Test {
    let d = tempfile::tempdir()?;
    let (gate, s) = host()?;
    let db = Store::open(d.path())?;
    let cfg = scoped_config(&db, &gate, &s, d.path())?;
    let host = db.mcp(&gate, &s, &cfg)?;
    host.cache(index())?;
    assert_eq!(host.pid()?, None);
    drop(db);
    let db = Store::open(d.path())?;
    let meter = Arc::new(Meter::default());
    db.mcp_metrics(meter.clone(), 2)?;
    let client = db.mcp(&gate, &s, &cfg)?;
    assert_eq!(client.tools()?.len(), 1);
    assert_eq!(client.pid()?, None);
    let pid = std::thread::scope(|pool| -> Result<u32, Box<dyn std::error::Error>> {
        let mut tasks = vec![];
        let (db, gate, s, cfg) = (&db, &gate, &s, &cfg);
        for i in 0..16 {
            tasks.push(pool.spawn(move || db.mcp(gate, s, cfg)?.call("run", json!(i))))
        }
        let mut pid = None;
        for (i, h) in tasks.into_iter().enumerate() {
            let v = h.join().map_err(|_| "thread")??;
            assert_eq!(v[0], i);
            assert_eq!(
                *pid.get_or_insert(v[1].as_u64().ok_or("pid")? as u32),
                v[1].as_u64().ok_or("pid")? as u32
            );
        }
        Ok(pid.ok_or("pid")?)
    })?;
    assert_eq!(client.pid()?, Some(pid));
    let rss = process_rss(pid)?;
    use std::io::Write;
    writeln!(std::io::stderr(), "MCP sample {rss} bytes")?;
    assert!(rss > 0);
    assert!(rss < cfg.rss_limit);
    meter.now.store(299999, SeqCst);
    db.sample_mcp()?;
    assert_eq!(client.pid()?, Some(pid));
    meter.now.store(300000, SeqCst);
    db.sample_mcp()?;
    assert_eq!(client.pid()?, None);
    assert!(process_rss(pid).is_err());
    client.call("run", json!("warm"))?;
    meter.rss.store(cfg.rss_limit + 1, SeqCst);
    db.sample_mcp()?;
    assert!(matches!(client.state()?, McpServerState::Tripped { .. }));
    assert!(client.call("run", json!("blocked")).is_err());
    Ok(())
}

#[test]
fn isolated_bindings_and_crashes_fail_closed_without_echoes() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    db.mcp_metrics(Arc::new(Meter::default()), 2)?;
    let (gate, s) = host()?;
    let count = Arc::new(AtomicU64::new(0));
    let bind = || {
        let count = count.clone();
        Credential::bind(
            hex_core::SecretRefScheme::Keychain,
            "fixture",
            move |slot| {
                assert_eq!(slot.redacted_label(), "fixture");
                count.fetch_add(1, SeqCst);
                Ok(zeroize::Zeroizing::new("synthetic-canary".into()))
            },
        )
    };
    let mut a = scoped_config(&db, &gate, &s, d.path())?;
    a.credential = Some(Arc::new(bind()?));
    let c = db.mcp(&gate, &s, &a)?;
    c.cache(index())?;
    assert_eq!(count.load(SeqCst), 0);
    assert!(c.call("not-indexed", json!({})).is_err());
    assert_eq!(count.load(SeqCst), 0);
    assert!(matches!(
        c.call("run", json!("echo")),
        Err(hex_daemon::Error::Denied)
    ));
    assert_eq!(count.load(SeqCst), 1);
    let mut b = scoped_config(&db, &gate, &s, d.path())?;
    b.credential = Some(Arc::new(bind()?));
    let second = db.mcp(&gate, &s, &b)?;
    assert!(second.tools()?.is_empty());
    second.cache(index())?;
    let pid = second.call("run", json!("pid"))?;
    assert_ne!(c.call("run", json!("pid"))?, pid);
    let mut third = scoped_config(&db, &gate, &s, d.path())?;
    third.workspace = None;
    let other = db.mcp(&gate, &s, &third)?;
    other.cache(index())?;
    assert!(matches!(
        other.call("run", json!({})),
        Err(hex_daemon::Error::Exhausted)
    ));
    assert!(c.call("run", json!("die")).is_err());
    assert!(matches!(c.state()?, McpServerState::Tripped { .. }));
    assert_eq!(second.call("run", json!("pid"))?, pid);
    assert_ne!(other.call("run", json!("pid"))?, pid);
    let mut lower = scoped_config(&db, &gate, &s, d.path())?;
    lower.policy = AutonomyPolicy::new(L1, L3);
    let low = db.mcp(&gate, &s, &lower)?;
    low.cache(index())?;
    assert!(low.call("run", json!({})).is_err());
    gate.revoke(&s)?;
    assert!(second.call("run", json!("pid")).is_err());
    drop(db);
    assert!(process_rss(pid.as_u64().ok_or("pid")? as u32).is_err());
    Ok(())
}

#[test]
fn seventeenth_call_hits_backpressure_while_active_calls_survive_idle_deadline() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let (gate, s) = host()?;
    let meter = Arc::new(Meter::default());
    db.mcp_metrics(meter.clone(), 1)?;
    let mut cfg = scoped_config(&db, &gate, &s, d.path())?;
    let ready = d.path().join("ready");
    let release = d.path().join("release");
    cfg.args
        .extend([ready.display().to_string(), release.display().to_string()]);
    let client = db.mcp(&gate, &s, &cfg)?;
    client.cache(index())?;
    std::thread::scope(|pool| -> Test {
        let client = &client;
        let jobs = (0..16)
            .map(|i| pool.spawn(move || client.call("run", json!(i))))
            .collect::<Vec<_>>();
        let started = std::time::Instant::now();
        while !ready.try_exists()? {
            if started.elapsed() > std::time::Duration::from_secs(5) {
                return Err("no barrier".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        meter.now.store(300000, SeqCst);
        assert!(until(|| meter.sampled_at.load(SeqCst) == 300000));
        db.sample_mcp()?;
        assert!(matches!(
            client.state()?,
            McpServerState::Warm {
                active_calls: 16,
                ..
            }
        ));
        assert!(matches!(
            client.call("run", json!("extra")),
            Err(hex_daemon::Error::Exhausted)
        ));
        std::fs::write(&release, b"continue")?;
        for (i, h) in jobs.into_iter().enumerate() {
            assert_eq!(h.join().map_err(|_| "thread")??[0], i);
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn session_rotation_reaps_only_the_revoked_identity() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let (gate, a) = host()?;
    let challenge = gate.challenge()?;
    let proof = AppKey::new([11; 32]).prove(challenge.bytes());
    let b = gate.accept(challenge, &proof)?;
    let cfg = scoped_config(&db, &gate, &a, d.path())?;
    let first = db.mcp(&gate, &a, &cfg)?;
    let second = db.mcp(&gate, &b, &cfg)?;
    first.cache(index())?;
    assert!(second.tools()?.is_empty());
    second.cache(index())?;
    let old = first.call("run", json!("pid"))?.as_u64().ok_or("pid")? as u32;
    let kept = second.call("run", json!("pid"))?;
    gate.rotate(&a)?;
    db.sample_mcp()?;
    assert!(process_rss(old).is_err());
    assert_eq!(second.call("run", json!("pid"))?, kept);
    Ok(())
}

fn connection(gate: &AuthGate) -> hex_daemon::Result<Session> {
    let c = gate.challenge()?;
    let p = AppKey::new([11; 32]).prove(c.bytes());
    gate.accept(c, &p)
}
fn until(mut condition: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while !condition() {
        if start.elapsed() > std::time::Duration::from_secs(4) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    true
}
#[test]
fn blocked_start_cannot_hide_automatic_idle_or_rss_and_late_dispatch() -> Test {
    use std::sync::{Mutex, mpsc};
    for rss in [false, true] {
        let d = tempfile::tempdir()?;
        let db = Store::open(d.path())?;
        let meter = Arc::new(Meter::default());
        db.mcp_metrics(meter.clone(), 2)?;
        let (gate, a) = host()?;
        let cfg = scoped_config(&db, &gate, &a, d.path())?;
        let first = db.mcp(&gate, &a, &cfg)?;
        first.cache(index())?;
        let pid = first.call("run", json!("pid"))?.as_u64().ok_or("pid")? as u32;
        let b = connection(&gate)?;
        let mut second = scoped_config(&db, &gate, &a, d.path())?;
        let marker = d.path().join("dispatched");
        second.args[3] = SCRIPT.replace("  x=q", "  open(sys.argv[1],'w').close()\n  x=q");
        second.args.push(marker.display().to_string());
        let (ready, start) = mpsc::channel();
        let (go, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        second.credential = Some(Arc::new(Credential::bind(
            hex_core::SecretRefScheme::Keychain,
            "test",
            move |_| {
                ready.send(()).map_err(|_| hex_daemon::Error::Stopped)?;
                wait.lock()
                    .map_err(|_| hex_daemon::Error::Stopped)?
                    .recv_timeout(std::time::Duration::from_secs(8))
                    .map_err(|_| hex_daemon::Error::Timeout)?;
                Ok(zeroize::Zeroizing::new("fixture-private".into()))
            },
        )?));
        let other = db.mcp(&gate, &b, &second)?;
        other.cache(index())?;
        std::thread::scope(|pool| -> Test {
            let j = pool.spawn(|| other.call("run", json!("pid")));
            start.recv_timeout(std::time::Duration::from_secs(4))?;
            gate.rotate(&b)?;
            if rss {
                meter.rss.store(cfg.rss_limit + 1, SeqCst)
            } else {
                meter.now.store(300000, SeqCst)
            }
            // No pool API call or manual sampling can cause this exit.
            let gone = until(|| process_rss(pid).is_err());
            go.send(())?;
            assert!(j.join().map_err(|_| "thread")?.is_err());
            assert!(!marker.exists(), "old generation dispatched");
            assert!(gone, "blocked resolver stalled automatic monitor");
            assert!(matches!(
                (rss, first.state()?),
                (true, McpServerState::Tripped { .. }) | (false, McpServerState::Dormant)
            ));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn opt_in_shares_only_proven_app_identity_across_business_sessions() -> Test {
    use hex_daemon::{ids::BackendId, store::Target};
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let (gate, a) = host()?;
    let b = connection(&gate)?;
    let bot = db.bot(&[BackendId::fresh()])?;
    let one = db.session(Target::Direct(bot), None)?;
    let two = db.session(Target::Direct(bot), None)?;
    assert_ne!(one, two);
    let mut cfg = scoped_config(&db, &gate, &a, d.path())?;
    cfg.workspace = None;
    let first = db.shared_mcp(&gate, &a, one, &cfg)?;
    first.cache(index())?;
    let second = db.shared_mcp(&gate, &b, two, &cfg)?;
    assert_eq!(second.tools()?.len(), 1);
    let (pid, also) = std::thread::scope(|scope| -> Result<_, Box<dyn std::error::Error>> {
        let x = scope.spawn(|| first.call("run", json!("pid")));
        let y = scope.spawn(|| second.call("run", json!("pid")));
        Ok((
            x.join().map_err(|_| "thread")??,
            y.join().map_err(|_| "thread")??,
        ))
    })?;
    assert_eq!(pid, also);
    let external = AuthGate::new([11; 32]);
    let stranger = connection(&external)?;
    assert!(db.shared_mcp(&gate, &stranger, two, &cfg).is_err());
    assert!(db.shared_mcp(&gate, &gate.remote(), two, &cfg).is_err());
    let other = db.shared_mcp(&external, &stranger, two, &cfg)?;
    assert!(other.tools()?.is_empty());
    other.cache(index())?;
    assert_ne!(other.call("run", json!("pid"))?, pid);
    let mut low = scoped_config(&db, &gate, &a, d.path())?;
    low.workspace = None;
    low.policy = AutonomyPolicy::new(L1, L3);
    let low_client = db.shared_mcp(&gate, &a, one, &low)?;
    assert!(low_client.tools()?.is_empty());
    low_client.cache(index())?;
    assert!(low_client.call("run", json!("pid")).is_err());
    let mut credential = scoped_config(&db, &gate, &a, d.path())?;
    credential.workspace = None;
    credential.credential = Some(Arc::new(Credential::bind(
        hex_core::SecretRefScheme::Keychain,
        "no-share",
        |_| Err(hex_daemon::Error::Denied),
    )?));
    assert!(db.shared_mcp(&gate, &b, two, &credential).is_err());
    let scoped = scoped_config(&db, &gate, &a, d.path())?;
    assert!(db.shared_mcp(&gate, &b, two, &scoped).is_err());
    let private = db.mcp(&gate, &b, &cfg)?;
    private.cache(index())?;
    let private_pid = private.call("run", json!("pid"))?;
    let workspace = db.mcp(&gate, &b, &scoped)?;
    assert!(workspace.tools()?.is_empty());
    workspace.cache(index())?;
    assert_ne!(workspace.call("run", json!("pid"))?, private_pid);
    gate.revoke(&a)?;
    db.sample_mcp()?;
    assert!(first.call("run", json!("pid")).is_err());
    assert_eq!(second.call("run", json!("pid"))?, pid);
    gate.revoke(&b)?;
    db.sample_mcp()?;
    assert!(process_rss(pid.as_u64().ok_or("pid")? as u32).is_err());
    Ok(())
}

#[test]
fn starting_reservation_counts_against_cap_and_index_change_cancels_spawn() -> Test {
    use std::sync::{Mutex, mpsc};
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    db.mcp_metrics(Arc::new(Meter::default()), 1)?;
    let (gate, s) = host()?;
    let mut cfg = scoped_config(&db, &gate, &s, d.path())?;
    let (ready, start) = mpsc::channel();
    let (go, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    cfg.credential = Some(Arc::new(Credential::bind(
        hex_core::SecretRefScheme::Keychain,
        "test",
        move |_| {
            ready.send(()).map_err(|_| hex_daemon::Error::Stopped)?;
            wait.lock()
                .map_err(|_| hex_daemon::Error::Stopped)?
                .recv_timeout(std::time::Duration::from_secs(6))
                .map_err(|_| hex_daemon::Error::Timeout)?;
            Ok(zeroize::Zeroizing::new("fixture-private".into()))
        },
    )?));
    let starting = db.mcp(&gate, &s, &cfg)?;
    starting.cache(index())?;
    let other_cfg = scoped_config(&db, &gate, &s, d.path())?;
    let other = db.mcp(&gate, &s, &other_cfg)?;
    other.cache(index())?;
    std::thread::scope(|pool| -> Test {
        let job = pool.spawn(|| starting.call("run", json!("pid")));
        start.recv_timeout(std::time::Duration::from_secs(4))?;
        let exhausted = matches!(
            other.call("run", json!("pid")),
            Err(hex_daemon::Error::Exhausted)
        );
        starting.cache(Vec::new())?;
        go.send(())?;
        assert!(job.join().map_err(|_| "thread")?.is_err());
        assert!(exhausted);
        assert!(starting.pid()?.is_none());
        other.call("run", json!("pid"))?;
        Ok(())
    })
}

#[test]
fn authority_change_during_initialize_cannot_reach_stdio() -> Test {
    use hex_daemon::{ids::BackendId, store::Target};
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let (gate, s) = host()?;
    let bot = db.bot(&[BackendId::fresh()])?;
    let business = db.session(Target::Direct(bot), None)?;
    let ready = d.path().join("ready");
    let release = d.path().join("release");
    let sent = d.path().join("sent");
    let mut cfg = config();
    cfg.workspace = None;
    cfg.args[3]=SCRIPT.replace("  reply(q,dict(protocolVersion", "  import time\n  open(sys.argv[1],'w').close()\n  while not os.path.exists(sys.argv[2]):time.sleep(0.003)\n  reply(q,dict(protocolVersion")
        .replace("  x=q","  open(sys.argv[3],'w').close()\n  x=q");
    cfg.args
        .extend([&ready, &release, &sent].map(|p| p.display().to_string()));
    let client = db.shared_mcp(&gate, &s, business, &cfg)?;
    client.cache(index())?;
    std::thread::scope(|pool| -> Test {
        let h = pool.spawn(|| client.call("run", json!("pid")));
        assert!(until(|| ready.exists()));
        let conn = rusqlite::Connection::open(d.path().join("main.sqlite"))?;
        conn.execute(
            "UPDATE sessions SET workspace_scope_id='drift' WHERE id=?",
            [business],
        )?;
        std::fs::write(&release, b"continue")?;
        assert!(h.join().map_err(|_| "thread")?.is_err());
        assert!(!sent.exists(), "tool reached child after workspace changed");
        Ok(())
    })
}
#[test]
fn timed_out_callback_cannot_spawn_or_free_capacity_early() -> Test {
    use std::sync::{Mutex, mpsc};
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    db.mcp_metrics(Arc::new(Meter::default()), 1)?;
    let (gate, s) = host()?;
    let mut cfg = scoped_config(&db, &gate, &s, d.path())?;
    let (go, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let (done, returned) = mpsc::channel();
    cfg.credential = Some(Arc::new(Credential::bind(
        hex_core::SecretRefScheme::Keychain,
        "test",
        move |_| {
            wait.lock()
                .map_err(|_| hex_daemon::Error::Stopped)?
                .recv_timeout(std::time::Duration::from_secs(9))
                .map_err(|_| hex_daemon::Error::Timeout)?;
            done.send(()).map_err(|_| hex_daemon::Error::Stopped)?;
            Ok(zeroize::Zeroizing::new("synthetic-late".into()))
        },
    )?));
    let starting = db.mcp(&gate, &s, &cfg)?;
    starting.cache(index())?;
    let other_cfg = scoped_config(&db, &gate, &s, d.path())?;
    let other = db.mcp(&gate, &s, &other_cfg)?;
    other.cache(index())?;
    assert!(matches!(
        starting.call("run", json!("pid")),
        Err(hex_daemon::Error::Timeout)
    ));
    assert!(matches!(
        other.call("run", json!("pid")),
        Err(hex_daemon::Error::Exhausted)
    ));
    go.send(())?;
    returned.recv_timeout(std::time::Duration::from_secs(1))?;
    assert!(until(|| other.call("run", json!("pid")).is_ok()));
    assert_eq!(starting.pid()?, None);
    Ok(())
}

use proptest::{prelude::*, test_runner::RngSeed};
proptest! {
    #![proptest_config(ProptestConfig{cases:20,rng_seed:RngSeed::Fixed(0x15ac_2026_1214),failure_persistence:None,..Default::default()})]
    #[test]
    fn shared_index_requires_same_proven_gate_and_effective_policy(
        same_gate in prop::bool::ANY,
        other_tier in prop::bool::ANY,
        rotate in prop::bool::ANY,
        same_business in prop::bool::ANY
    ) {
        use hex_daemon::{store::Target,ids::BackendId};
        let d=tempfile::tempdir()?;
        let db=Store::open(d.path())?;
        let (a,first)=host()?;
        let b=if same_gate { a.clone() } else {AuthGate::new([11;32])};
        let second=connection(&b)?;
        let bot=db.bot(&[BackendId::fresh()])?;
        let one=db.session(Target::Direct(bot),None)?;
        let two=if same_business {one} else {db.session(Target::Direct(bot),None)?};
        let mut cfg=config();
        cfg.workspace=None;
        let x=db.shared_mcp(&a,&first,one,&cfg)?;
        x.cache(index())?;
        let mut alt=config();
        alt.workspace=None;
        alt.policy=if other_tier { AutonomyPolicy::new(L3,L3) } else { AutonomyPolicy::new(L2,L3) };
        let y=db.shared_mcp(&b,&second,two,&alt)?;
        if rotate { a.rotate(&first)?; }
        prop_assert_eq!(x.tools().is_err(),rotate);
        prop_assert_eq!(y.tools()?.len(),usize::from(same_gate && !other_tier));
        prop_assert!(y.pid()?.is_none());
    }
}

#[test]
fn replacing_program_during_resolution_denies_launch() -> Test {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path())?;
    let (gate, s) = host()?;
    let mut cfg = scoped_config(&db, &gate, &s, root.path())?;
    let program = root.path().join("server");
    symlink(&cfg.program, &program)?;
    cfg.program = program.clone();
    cfg.credential = Some(Arc::new(Credential::bind(
        hex_core::SecretRefScheme::Keychain,
        "test",
        move |_| {
            std::fs::rename(&program, program.with_extension("old"))?;
            symlink("/usr/bin/python3", &program)?;
            Ok(zeroize::Zeroizing::new("test-private".into()))
        },
    )?));
    let c = db.mcp(&gate, &s, &cfg)?;
    c.cache(index())?;
    assert!(matches!(
        c.call("run", json!("pid")),
        Err(hex_daemon::Error::Denied)
    ));
    assert!(c.pid()?.is_none());
    Ok(())
}

const RECEIPTS: &str = r#"import os,sys,json,time
for line in sys.stdin:
 q=json.loads(line)
 r=dict(jsonrpc="2.0",id=q.get("id"))
 if q["method"]=="initialize":r["result"]={"capabilities":{}}
 elif q["method"]=="tools/call":
  x=q["params"]["arguments"]
  with open(sys.argv[1],"a") as f:f.write(x+"\n")
  if x=="disconnect":sys.exit(7)
  if x in ("hold","successor"):
   while not os.path.exists(sys.argv[1]+".go"):time.sleep(0.002)
  if x=="failed":r["error"]={"code":-32603,"message":"not for caller"}
  elif x=="both":r.update(result=True,error={"code":-32603,"message":"bad"})
  elif x=="wrong":r.update(result=True,id=q["id"]+1)
  elif x=="invalid":r["error"]=None
  elif x!="missing":r["result"]=os.getpid()
 else:continue
 print(json.dumps(r),flush=True)
"#;

fn receipts(path: &std::path::Path) -> Server {
    let mut s = config();
    s.workspace = None;
    s.args = vec![
        "-I".into(),
        "-u".into(),
        "-c".into(),
        RECEIPTS.into(),
        path.display().to_string(),
    ];
    s
}

#[test]
fn delivered_calls_require_a_matching_receipt_even_without_revocation() -> Test {
    use hex_daemon::Error;
    for mode in [
        "disconnect",
        "wrong",
        "missing",
        "invalid",
        "both",
        "failed",
        "ok",
    ] {
        let d = tempfile::tempdir()?;
        let path = d.path().join("calls");
        let db = Store::open(d.path())?;
        let (gate, a) = host()?;
        let cfg = receipts(&path);
        let c = db.mcp(&gate, &a, &cfg)?;
        c.cache(index())?;
        assert!(matches!(
            c.call("unknown", json!("unsent")),
            Err(Error::Denied)
        ));
        assert!(!path.exists());
        let result = c.call("run", json!(mode));
        match mode {
            "failed" => assert!(matches!(result, Err(Error::Stopped))),
            "ok" => assert_eq!(result?, json!(c.pid()?.ok_or("pid")?)),
            _ => assert!(
                matches!(result, Err(Error::OutcomeUnknown)),
                "{mode} {result:?}"
            ),
        }
        assert_eq!(std::fs::read_to_string(path)?, format!("{mode}\n"));
    }
    Ok(())
}

#[test]
fn delivered_timeout_is_unknown_and_not_replayed() -> Test {
    let d = tempfile::tempdir()?;
    let path = d.path().join("calls");
    let db = Store::open(d.path())?;
    let (gate, a) = host()?;
    let cfg = receipts(&path);
    let c = db.mcp(&gate, &a, &cfg)?;
    c.cache(index())?;
    let result = c.call("run", json!("hold"));
    assert_eq!(std::fs::read_to_string(path)?, "hold\n");
    assert!(
        matches!(result, Err(hex_daemon::Error::OutcomeUnknown)),
        "{result:?}"
    );
    assert!(c.pid()?.is_none());
    assert!(matches!(c.state()?, McpServerState::Tripped { .. }));
    Ok(())
}

#[test]
fn last_grant_reaped_before_completion_preserves_delivery_and_successor() -> Test {
    use hex_daemon::{ids::BackendId, store::Target};
    use std::{
        sync::{Mutex, mpsc},
        thread,
        time::Duration,
    };
    // Hold only the old caller's completion timestamp. The monitor can
    // reap it and a new call can consume its own credit independently.
    struct Clock {
        now: AtomicU64,
        pause: Mutex<Option<thread::ThreadId>>,
        reached: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Metrics for Clock {
        fn now_ms(&self) -> u64 {
            let pause = self
                .pause
                .lock()
                .is_ok_and(|mut id| id.take_if(|v| *v == thread::current().id()).is_some());
            if pause {
                let _ = self.reached.send(());
                if let Ok(rx) = self.release.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(8));
                }
            }
            self.now.load(SeqCst)
        }
        fn rss(&self, _: u32) -> hex_daemon::Result<u64> {
            Ok(100)
        }
    }
    for replace in [false, true] {
        let d = tempfile::tempdir()?;
        let path = d.path().join("calls");
        let db = Store::open(d.path())?;
        let (gate, a) = host()?;
        let b = connection(&gate)?;
        let cfg = receipts(&path);
        let bot = db.bot(&[BackendId::fresh()])?;
        let one = db.session(Target::Direct(bot), None)?;
        let two = db.session(Target::Direct(bot), None)?;
        let (reached, wait) = mpsc::channel();
        let (go, release) = mpsc::channel();
        let clock = Arc::new(Clock {
            now: AtomicU64::new(0),
            pause: Mutex::new(None),
            reached,
            release: Mutex::new(release),
        });
        db.mcp_metrics(clock.clone(), 1)?;
        let old = db.shared_mcp(&gate, &a, one, &cfg)?;
        let peer = db.shared_mcp(&gate, &b, two, &cfg)?;
        old.cache(index())?;
        thread::scope(|pool| -> Test {
            let job = pool.spawn(|| old.call("run", json!("hold")));
            assert!(until(
                || std::fs::read_to_string(&path).is_ok_and(|s| s == "hold\n")
            ));
            let pid = old.pid()?.ok_or("old pid")?;
            *clock.pause.lock().map_err(|_| "clock")? = Some(job.thread().id());
            gate.revoke(&a)?;
            db.sample_mcp()?;
            wait.recv_timeout(Duration::from_secs(4))?;
            assert_eq!(peer.pid()?, None);
            assert!(matches!(peer.state()?, McpServerState::Tripped { .. }));
            let next = if replace {
                clock.now.store(30000, SeqCst);
                let j = pool.spawn(|| peer.call("run", json!("successor")));
                assert!(until(
                    || std::fs::read_to_string(&path).is_ok_and(|s| s == "hold\nsuccessor\n")
                ));
                Some((j, peer.pid()?.ok_or("new pid")?))
            } else {
                None
            };
            go.send(())?;
            let outcome = job.join().map_err(|_| "old thread")?;
            if let Some((j, current)) = next {
                let state = peer.state()?;
                std::fs::write(path.with_extension("go"), b"")?;
                assert_ne!(current, pid);
                assert!(matches!(
                    state,
                    McpServerState::Warm {
                        active_calls: 1,
                        ..
                    }
                ));
                assert_eq!(j.join().map_err(|_| "new thread")??, json!(current));
                assert_eq!(peer.pid()?, Some(current));
                assert!(matches!(
                    peer.state()?,
                    McpServerState::Warm {
                        active_calls: 0,
                        ..
                    }
                ));
            } else {
                assert!(peer.pid()?.is_none());
            }
            assert_eq!(
                std::fs::read_to_string(&path)?,
                if replace {
                    "hold\nsuccessor\n"
                } else {
                    "hold\n"
                }
            );
            assert!(
                matches!(outcome, Err(hex_daemon::Error::OutcomeUnknown)),
                "{outcome:?}"
            );
            Ok(())
        })?;
    }
    Ok(())
}
#[test]
fn scope_alone_cannot_mint_mcp_authority() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let (gate, s) = host()?;
    assert!(db.mcp(&gate, &s, &config()).is_err());
    Ok(())
}

fn scoped_config(
    db: &Store,
    gate: &AuthGate,
    s: &Session,
    path: &std::path::Path,
) -> Result<Server, Box<dyn std::error::Error>> {
    let w = db.bind_directory(gate, s, path)?;
    let digest = w
        .scope_id()
        .ok_or("scope")?
        .as_str()
        .strip_prefix("dir-")
        .ok_or("directory")?;
    let mut cfg = config();
    cfg.workspace = Some(WorkspaceScopeId::from_digest(
        digest.parse().map_err(|_| "digest")?,
    ));
    Ok(cfg)
}
