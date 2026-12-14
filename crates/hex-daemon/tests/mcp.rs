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
}
impl Metrics for Meter {
    fn now_ms(&self) -> u64 {
        self.now.load(SeqCst)
    }
    fn rss(&self, pid: u32) -> hex_daemon::Result<u64> {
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
    let cfg = config();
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
    let mut a = config();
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
    let mut b = config();
    b.credential = Some(Arc::new(bind()?));
    let second = db.mcp(&gate, &s, &b)?;
    assert!(second.tools()?.is_empty());
    second.cache(index())?;
    let pid = second.call("run", json!("pid"))?;
    assert_ne!(c.call("run", json!("pid"))?, pid);
    let mut third = config();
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
    let mut lower = config();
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
    let mut cfg = config();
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
    let cfg = config();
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
