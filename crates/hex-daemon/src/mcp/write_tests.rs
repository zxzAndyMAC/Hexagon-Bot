//! Deterministic loss of pipe writability between dequeue and a real
//! ChildStdin write. Only the readiness observation is injected.
use super::*;
use crate::{
    auth::{AppKey, workspace::NativeGrant},
    ids::BackendId,
    memory::WorkspaceScope,
    store::Target,
};
use hex_core::AutonomyLevel::*;
use serde_json::json;
use std::{fs, process::Command, sync::atomic::AtomicBool};

struct Pressure {
    at: usize,
    armed: AtomicBool,
    reached: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl Metrics for Pressure {
    fn now_ms(&self) -> u64 {
        0
    }
    fn rss(&self, _: u32) -> Result<u64> {
        Ok(100)
    }
    fn write_ready(&self, offset: usize) -> bool {
        if self.at == offset && self.armed.swap(false, Ordering::SeqCst) {
            let _ = self.reached.send(());
            if let Ok(rx) = self.release.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(6));
            }
            return false;
        }
        true
    }
}
type Test = std::result::Result<(), Box<dyn std::error::Error>>;
const CHILD: &str = r#"import os,sys,json,time
for line in sys.stdin:
 q=json.loads(line)
 if q["method"]=="initialize": v={"capabilities":{"tools":{}}}
 elif q["method"]=="tools/call":
  if q["params"]["arguments"]!="peer":
   open(sys.argv[1],"w").close()
   if sys.argv[3]=="sent":
    while not os.path.exists(sys.argv[2]):time.sleep(0.002)
  v=os.getpid()
 else:continue
 print(json.dumps(dict(jsonrpc="2.0",id=q["id"],result=v)),flush=True)
"#;

#[test]
fn shared_pipe_revocation_at_delivery() -> Test {
    let Some(path) = std::env::var_os("HX_PIPE_TEST") else {
        for mode in ["unsent", "partial", "sent"] {
            let d = tempfile::tempdir()?;
            let cwd = d.path().join("workspace");
            fs::create_dir(&cwd)?;
            assert!(
                Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "mcp::write_tests::shared_pipe_revocation_at_delivery"
                    ])
                    .current_dir(&cwd)
                    .env("HX_PIPE_TEST", d.path())
                    .env("HX_PRESSURE", mode)
                    .status()?
                    .success(),
                "{mode}"
            );
        }
        return Ok(());
    };
    let mode = std::env::var("HX_PRESSURE")?;
    let root = std::path::Path::new(&path);
    let db = Store::open(root)?;
    let gate = AuthGate::new([3; 32]);
    let connect = || {
        let c = gate.challenge()?;
        let p = AppKey::new([3; 32]).prove(c.bytes());
        gate.accept(c, &p)
    };
    let a = connect()?;
    let b = connect()?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let selection = gate.select(&a, cwd.to_str().ok_or("cwd")?)?;
    db.db.write(move |db| selection.register(db))?;
    let session = || -> Result<_> {
        let grant = NativeGrant::cwd(&db)?;
        let bot = db.bot(&[BackendId::fresh()])?;
        let id = db.session(Target::Direct(bot), Some(grant.resolved.clone()))?;
        grant.attach(&db, id)?;
        Ok(id)
    };
    let one = session()?;
    let two = session()?;
    let WorkspaceScope::Directory(hash) = WorkspaceScope::resolve(Some(&cwd))? else {
        return Err("expected directory".into());
    };
    let marker = root.join("sent");
    let release = root.join("release");
    let cfg = Server {
        program: "/usr/bin/python3".into(),
        args: vec![
            "-I".into(),
            "-u".into(),
            "-c".into(),
            CHILD.into(),
            marker.display().to_string(),
            release.display().to_string(),
            mode.clone(),
        ],
        workspace: Some(WorkspaceScopeId::from_digest(
            hex_core::ContentDigest::from_bytes(hash),
        )),
        policy: AutonomyPolicy::new(L3, L2),
        rss_limit: 128 * 1024 * 1024,
        credential: None,
    };
    let (reached, wait) = mpsc::channel();
    let (go, proceed) = mpsc::channel();
    let pressure = Arc::new(Pressure {
        armed: AtomicBool::new(false),
        at: if mode == "partial" { 512 } else { 0 },
        reached,
        release: Mutex::new(proceed),
    });
    db.mcp_metrics(pressure.clone(), 2)?;
    let old = db.shared_mcp(&gate, &a, one, &cfg)?;
    let peer = db.shared_mcp(&gate, &b, two, &cfg)?;
    old.cache(vec![Tool {
        name: "run".into(),
        description: "fixture".into(),
        schema_sha256: sha256(b"{}").to_hex(),
        minimum_tier: 2,
    }])?;
    let pid = peer.call("run", json!("peer"))?;
    assert_eq!(old.call("run", json!("peer"))?, pid);
    pressure.armed.store(mode != "sent", Ordering::SeqCst);
    std::thread::scope(|pool| -> Test {
        let job = pool.spawn(|| old.call("run", json!("x".repeat(2048))));
        if mode == "sent" {
            let start = Instant::now();
            while !marker.exists() {
                if start.elapsed() > Duration::from_secs(4) {
                    return Err("missing request".into());
                }
                thread::sleep(Duration::from_millis(2));
            }
        } else {
            wait.recv_timeout(Duration::from_secs(4))?;
        }
        gate.rotate(&a)?;
        db.sample_mcp()?;
        assert_eq!(peer.pid()?, Some(pid.as_u64().ok_or("pid")? as u32));
        if mode == "sent" {
            fs::write(&release, b"resume")?;
        } else {
            go.send(())?;
        }
        assert!(job.join().map_err(|_| "thread")?.is_err());
        assert_eq!(marker.exists(), mode == "sent", "dispatch {mode}");
        if mode == "partial" {
            assert!(peer.pid()?.is_none());
            assert!(peer.call("run", json!("peer")).is_err());
        } else {
            assert_eq!(peer.call("run", json!("peer"))?, pid);
        }
        Ok(())
    })
}
