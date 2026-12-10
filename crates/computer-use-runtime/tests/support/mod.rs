use computer_use_runtime::approval::*;
use computer_use_runtime::{
    Controller, Dispatch, Geometry, Host, Owner, Scope, Session, Target, TargetId, TargetProbe,
};
use computer_use_worker::lane::{ActionAbi, Disconnected};
use serde_json::{json, Value};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type Runtime = Session<Adapter, Probe>;
pub struct Data {
    pub target: Option<Target>,
    pub probe_wait: Option<Arc<std::sync::Barrier>>,
    pub dispatch_wait: Option<Arc<std::sync::Barrier>>,
    pub starts: Vec<Value>,
    pub attempts: usize,
    pub frees: usize,
    pub cancels: usize,
    pub reject: bool,
    pub unguarded_token: bool,
    pub zero_after_commit: bool,
    pub drift_on_dispatch: bool,
    pub receipt: Option<Vec<u8>>,
}
#[derive(Clone)]
pub struct World {
    pub data: Arc<Mutex<Data>>,
    pub authority: Arc<TestAuthority>,
    pub dir: Arc<tempfile::TempDir>,
}
pub struct Adapter(World);
pub struct Probe(World);

fn rendezvous(barrier: Option<Arc<std::sync::Barrier>>) {
    if let Some(barrier) = barrier {
        barrier.wait();
        barrier.wait();
    }
}
impl TargetProbe for Probe {
    fn current(&mut self) -> Option<Target> {
        let barrier = self.0.data.lock().unwrap().probe_wait.take();
        rendezvous(barrier);
        self.0.data.lock().unwrap().target.clone()
    }
}
impl ActionAbi for Adapter {
    type Request = Dispatch;
    type Buffer = Vec<u8>;
    fn start(&mut self, req: &Dispatch) -> Result<Option<NonZeroU64>, Disconnected> {
        let barrier = self.0.data.lock().unwrap().dispatch_wait.take();
        rendezvous(barrier);
        let mut world = self.0.data.lock().unwrap();
        world.attempts += 1;
        if world.drift_on_dispatch {
            world.target.as_mut().unwrap().generation += 1
        }
        if world.unguarded_token {
            return Ok(NonZeroU64::new(1));
        }
        if world.reject {
            return Ok(None);
        }
        let Some(target) = world.target.clone() else {
            return Ok(None);
        };
        let token = req.commit_if_current(&target, || {
            world.starts.push(req.arguments().clone());
            NonZeroU64::new(1).unwrap()
        });
        Ok(if world.zero_after_commit { None } else { token })
    }
    fn poll(&mut self, _: NonZeroU64) -> Result<Option<Vec<u8>>, Disconnected> {
        Ok(self.0.data.lock().unwrap().receipt.take())
    }
    fn free(&mut self, _: Vec<u8>) {
        self.0.data.lock().unwrap().frees += 1
    }
    fn cancel(&mut self, _: NonZeroU64) -> Result<(), Disconnected> {
        self.0.data.lock().unwrap().cancels += 1;
        Ok(())
    }
}

pub struct TestAuthority {
    pub after_witness: Mutex<Option<(std::path::PathBuf, Duration)>>,
    pub decision_wait: Mutex<Option<Arc<std::sync::Barrier>>>,
    pub evidence: Mutex<Option<Evidence>>,
    pub receipts: Mutex<Vec<(String, Pending, Decision)>>,
}
impl Authority for TestAuthority {
    fn with_current(
        &self,
        _: &Owner,
        _: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(&Evidence),
    ) {
        let state = self.evidence.lock().unwrap();
        let Some(mut e) = state.clone() else { return };
        if args["action"]["type"] == "screenshot" {
            e.risk = Risk::Routine;
        }
        visit(&e);
        let mut wait = self.after_witness.lock().unwrap();
        if let Some((path, _)) = wait.as_ref() {
            let db = rusqlite::Connection::open(path).unwrap();
            let witnessed: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM verified_preference_commits)",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if witnessed {
                let (_, delay) = wait.take().unwrap();
                std::thread::sleep(delay);
            }
        }
    }
    fn decision(&self, p: &Pending, source: &str) -> Option<Decision> {
        let wait = self.decision_wait.lock().unwrap().take();
        rendezvous(wait);
        self.receipts
            .lock()
            .unwrap()
            .iter()
            .find(|(s, f, _)| s == source && f == p)
            .map(|e| e.2)
    }
}
pub fn make_source() -> Arc<TestAuthority> {
    Arc::new(TestAuthority {
        after_witness: Default::default(),
        decision_wait: Default::default(),
        evidence: Mutex::new(Some(Evidence {
            preflight: Preflight {
                accessibility: Check::Granted,
                screen_recording: Check::Granted,
                active_desktop: Check::Granted,
                isolated_profile: Check::Granted,
            },
            policy: ExistingPolicy {
                project_consent: Check::Granted,
                permission: Check::Granted,
                sandbox: Check::Granted,
            },
            app: AppIdentity {
                bundle: "fixture-app".into(),
                signer: "fixture-signer".into(),
            },
            authority_generation: 1,
            policy_generation: PolicyRevision {
                upstream: 1,
                ..Default::default()
            },
            risk: Risk::Routine,
        })),
        receipts: Default::default(),
    })
}
pub fn new(ttl: Duration) -> (Arc<Runtime>, Host, World) {
    let (r, h, w) = bare(ttl, owner(), make_source());
    attach(
        &r,
        &h,
        &w,
        &w.dir.path().join("prefs.sqlite"),
        "fixture-domain",
        Duration::from_secs(60),
    );
    (r, h, w)
}
pub fn owner() -> Owner {
    Owner {
        project: "fixture-project".into(),
        principal: "fixture-owner".into(),
        host_generation: 4,
    }
}
pub fn bare(
    ttl: Duration,
    owner: Owner,
    authority: Arc<TestAuthority>,
) -> (Arc<Runtime>, Host, World) {
    let selected = TargetId {
        app: "fixture-app".into(),
        process: 9,
        window: 3,
        scope: Scope::IsolatedTab {
            profile: "fresh".into(),
            tab: "synthetic-tab".into(),
        },
    };
    let target = Target {
        id: selected.clone(),
        generation: 2,
        geometry: Geometry {
            origin_x: -10,
            origin_y: 4,
            pixel_width: 64,
            pixel_height: 40,
            scale_milli: 2000,
        },
        focused: true,
        capable: true,
    };
    let world = World {
        authority,
        dir: Arc::new(tempfile::tempdir().unwrap()),
        data: Arc::new(Mutex::new(Data {
            target: Some(target),
            probe_wait: None,
            dispatch_wait: None,
            starts: vec![],
            attempts: 0,
            frees: 0,
            cancels: 0,
            reject: false,
            unguarded_token: false,
            zero_after_commit: false,
            drift_on_dispatch: false,
            receipt: None,
        })),
    };
    let (runtime, host) = Session::new(
        owner,
        selected,
        ttl,
        Adapter(world.clone()),
        Probe(world.clone()),
    )
    .unwrap();
    (Arc::new(runtime), host, world)
}
pub fn attach(
    r: &Runtime,
    h: &Host,
    w: &World,
    path: &std::path::Path,
    domain: &str,
    ttl: Duration,
) {
    r.attach_authority(
        h,
        w.authority.clone(),
        Arc::new(Preferences::open(path).unwrap()),
        domain.into(),
        ttl,
    )
    .unwrap();
}
pub fn screenshot(r: &Runtime) -> Value {
    let mut v = fixtures()[0].clone();
    v["session_id"] = json!(r.id());
    v
}
pub fn sign(w: &World, p: &Pending, d: Decision) -> String {
    let id = format!("fixture-{}", uuid::Uuid::new_v4());
    w.authority
        .receipts
        .lock()
        .unwrap()
        .push((id.clone(), p.clone(), d));
    id
}
pub fn admit(r: &Runtime, h: &Host, c: &Controller, w: &World) {
    let p = r.request_approval(c, &screenshot(r)).unwrap().unwrap();
    let id = sign(w, &p, Decision::AllowSession);
    r.submit_approval(h, c, &p.id, &id).unwrap();
    r.ready(h, c).unwrap();
}
pub fn ready() -> (Arc<Runtime>, Host, Controller, World) {
    let (r, h, w) = new(Duration::from_secs(30));
    r.start(&h).unwrap();
    let c = r.bind(&h).unwrap();
    admit(&r, &h, &c, &w);
    (r, h, c, w)
}
pub fn fixtures() -> Vec<Value> {
    serde_json::from_str(include_str!(
        "../../../computer-use-contract/tests/fixtures/requests.v1.json"
    ))
    .unwrap()
}
pub fn request(r: &Runtime, c: &Controller, index: usize) -> Value {
    let o = r.observe(c).unwrap();
    let mut v = fixtures()[index].clone();
    v["session_id"] = json!(r.id());
    v["observation_id"] = json!(o.id);
    v["target_generation"] = json!(o.target.generation);
    v
}
pub fn reply(w: &World, ok: bool, cancelled: bool, unknown: bool) {
    w.data.lock().unwrap().receipt = Some(
        serde_json::to_vec(
            &json!({"protocol_version":1,"ok":ok,"cancelled":cancelled,"outcome_unknown":unknown}),
        )
        .unwrap(),
    );
}
