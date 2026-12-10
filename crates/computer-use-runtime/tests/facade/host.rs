// Test target only. The private channel is inherited separately from MCP stdio.
use computer_use_runtime::{
    approval::*,
    facade::{Disconnect, HostEvents},
    *,
};
use computer_use_worker::lane::{ActionAbi, Disconnected};
use serde_json::{json, Value};
use std::{
    num::NonZeroU64,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
pub const APP: &str = "org.example.synthetic";
#[derive(Default)]
struct HostState {
    controller: Option<Controller>,
    pending: Option<Pending>,
    signed: Option<(Pending, Decision)>,
    disconnect: Option<Disconnect>,
    policy_revision: u64,
    hold_evidence: bool,
    in_evidence: bool,
}
#[derive(Default)]
struct HostFacts(Mutex<HostState>, Condvar);
#[derive(Default, Clone, Debug, PartialEq, serde::Serialize)]
struct Scene {
    x: u8,
    y: u8,
    clicks: u8,
    scroll: i64,
    keys: Vec<String>,
    text: String,
}
impl Scene {
    fn apply(&mut self, action: &Value) {
        match action["type"].as_str().unwrap() {
            "click" | "double_click" | "move" => {
                self.x = action["x"].as_u64().unwrap() as u8;
                self.y = action["y"].as_u64().unwrap() as u8;
                self.clicks += match action["type"].as_str() {
                    Some("click") => 1,
                    Some("double_click") => 2,
                    _ => 0,
                };
            }
            "drag" => {
                let end = action["path"].as_array().unwrap().last().unwrap();
                self.x = end["x"].as_u64().unwrap() as u8;
                self.y = end["y"].as_u64().unwrap() as u8;
            }
            "scroll" => self.scroll += action["scroll_y"].as_i64().unwrap(),
            "keypress" => self.keys.extend(
                action["keys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned()),
            ),
            "type" => self.text.push_str(action["text"].as_str().unwrap()),
            other => panic!("unhandled synthetic action {other}"),
        }
    }
    fn pixels(&self) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(64 * 40 * 4);
        for y in 0u8..40 {
            for x in 0u8..64 {
                pixels.extend_from_slice(&[x, y, 56, 255]);
            }
        }
        pixels[..4].copy_from_slice(&[self.x, self.y, self.clicks, 255]);
        pixels
    }
}

#[derive(Default)]
struct BackendState {
    started: Vec<Value>,
    cancelled: usize,
    freed: usize,
    captures: usize,
    effect_reads: usize,
    receipt: Option<Vec<u8>>,
    scene: Scene,
    before: Scene,
    mode: String,
    entered: bool,
    capable: bool,
}
#[derive(Clone, Default)]
pub struct Adapter {
    state: Arc<Mutex<BackendState>>,
    changed: Arc<Condvar>,
}
#[derive(Clone, Default)]
pub struct Fixture {
    backend: Adapter,
    host: Arc<HostFacts>,
}
impl Adapter {
    fn target(&self) -> Target {
        let state = self.state.lock().unwrap();
        let oversized = state.mode == "oversize";
        Target {
            id: TargetId {
                app: APP.into(),
                process: 3,
                window: 4,
                scope: Scope::Window,
            },
            generation: if state.mode == "changed" { 3 } else { 2 },
            geometry: Geometry {
                origin_x: 0,
                origin_y: 0,
                pixel_width: if oversized { 16384 } else { 64 },
                pixel_height: if oversized { 16384 } else { 40 },
                scale_milli: 1000,
            },
            focused: true,
            capable: state.capable,
        }
    }
}
impl Fixture {
    pub fn stats(&self) -> Value {
        let w = self.backend.state.lock().unwrap();
        let disconnected = self.host.0.lock().unwrap().disconnect;
        json!({"starts":w.started.len(),"cancels":w.cancelled,"captures":w.captures,"effect_reads":w.effect_reads,"frees":w.freed,
            "disconnect":disconnected.map(|d|format!("{d:?}")),"last":w.started.last(),"scene":w.scene})
    }
    pub fn create(&self, dir: &std::path::Path) -> (Arc<Runtime>, Arc<Host>) {
        self.create_with_ttl(dir, Duration::from_secs(90))
    }
    pub fn create_with_ttl(
        &self,
        dir: &std::path::Path,
        ttl: Duration,
    ) -> (Arc<Runtime>, Arc<Host>) {
        self.backend.state.lock().unwrap().capable = true;
        let (s, h) = Session::new(
            Owner {
                principal: "owner".into(),
                project: "fixture".into(),
                host_generation: 1,
            },
            self.backend.target().id,
            Duration::from_secs(30),
            self.backend.clone(),
            self.backend.clone(),
        )
        .unwrap();
        s.attach_authority(
            &h,
            self.host.clone(),
            Arc::new(Preferences::open(&dir.join("prefs")).unwrap()),
            "test-domain".into(),
            ttl,
        )
        .unwrap();
        (Arc::new(s), Arc::new(h))
    }
    pub fn owner(&self, s: &Runtime, h: &Host, command: &str) -> Value {
        match command {
            "stats" => self.stats(),
            "allow" | "once" | "deny" => {
                let choice = match command {
                    "allow" => Decision::AllowSession,
                    "once" => Decision::AllowOnce,
                    _ => Decision::Deny,
                };
                let (c, p) = {
                    let mut w = self.host.0.lock().unwrap();
                    let p = w.pending.clone().unwrap();
                    w.signed = Some((p.clone(), choice));
                    (w.controller.clone().unwrap(), p)
                };
                let result = s.submit_approval(h, &c, &p.id, "fixture-owner-receipt");
                if result.is_ok()
                    && choice != Decision::Deny
                    && s.status(&c) == Ok(Phase::WaitingAppApproval)
                {
                    s.ready(h, &c).unwrap();
                }
                json!(result.is_ok())
            }
            "takeover" => json!(s.takeover(h).is_ok()),
            "drain" => json!(format!("{:?}", s.drain(h))),
            "crash" => json!(format!("{:?}", s.worker_disconnected(h))),
            "phase" => json!(format!("{:?}", s.host_status(h).unwrap())),
            "entered" => {
                let (w, _) = self
                    .backend
                    .changed
                    .wait_timeout_while(
                        self.backend.state.lock().unwrap(),
                        Duration::from_secs(5),
                        |w| !w.entered,
                    )
                    .unwrap();
                json!(w.entered)
            }
            "finish" | "unverified" | "wrong-effect" | "cancelled" | "late" | "bad"
            | "uncertain" => {
                let mut w = self.backend.state.lock().unwrap();
                if command == "finish" {
                    let action = w.started.last().unwrap()["action"].clone();
                    w.scene.apply(&action);
                } else if command == "wrong-effect" {
                    w.scene.text.push('!');
                }
                w.receipt = Some(if command == "bad" {
                    b"malformed".to_vec()
                } else {
                    serde_json::to_vec(&json!({"protocol_version":1,"ok":!matches!(command,"cancelled"|"uncertain"),
                        "cancelled":command=="cancelled","outcome_unknown":command=="uncertain"})).unwrap()
                });
                json!(true)
            }
            "stop-seen" => {
                let c = self.host.0.lock().unwrap().controller.clone().unwrap();
                let limit = Instant::now() + Duration::from_secs(3);
                while c.is_live() && Instant::now() < limit {
                    std::thread::sleep(Duration::from_millis(1));
                }
                json!(!c.is_live())
            }
            "hold-evidence" | "release-evidence" => {
                self.host.0.lock().unwrap().hold_evidence = command == "hold-evidence";
                self.host.1.notify_all();
                json!(true)
            }
            "at-evidence" => {
                let (state, _) = self
                    .host
                    .1
                    .wait_timeout_while(self.host.0.lock().unwrap(), Duration::from_secs(4), |s| {
                        !s.in_evidence
                    })
                    .unwrap();
                json!(state.in_evidence)
            }
            "policy-changed" => {
                self.host.0.lock().unwrap().policy_revision += 1;
                json!(true)
            }
            "release-probe" => {
                self.backend.state.lock().unwrap().mode.clear();
                self.backend.changed.notify_all();
                json!(true)
            }
            "hold-before" | "hold-after" | "hold-probe" | "bad-pixels" | "incapable"
            | "oversize" | "retarget" => {
                let mut w = self.backend.state.lock().unwrap();
                w.mode = command.into();
                w.entered = false;
                if command == "incapable" {
                    w.capable = false;
                }
                json!(true)
            }
            _ => json!(false),
        }
    }
}
impl Adapter {
    fn wait_for_stop(&self, d: &Dispatch, when: &str) {
        {
            let mut w = self.state.lock().unwrap();
            if w.mode != when {
                return;
            }
            w.entered = true;
            self.changed.notify_all();
        }
        let end = Instant::now() + Duration::from_secs(6);
        while d.is_current(&self.target()) {
            assert!(Instant::now() < end, "carrier never stopped");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
pub type Runtime = Session<Adapter, Adapter>;
impl HostEvents for Fixture {
    fn bound(&mut self, c: Controller) {
        self.host.0.lock().unwrap().controller = Some(c);
    }
    fn requested(&mut self, p: Pending) {
        self.host.0.lock().unwrap().pending = Some(p);
    }
    fn disconnected(&mut self, d: Disconnect) {
        self.host.0.lock().unwrap().disconnect = Some(d);
    }
}
impl Authority for HostFacts {
    fn with_current(
        &self,
        _: &Owner,
        target: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(&Evidence),
    ) {
        let grant = Check::Granted;
        let generation = 1 + self.0.lock().unwrap().policy_revision;
        visit(&Evidence {
            preflight: Preflight {
                accessibility: grant,
                screen_recording: grant,
                active_desktop: grant,
                isolated_profile: Check::Unknown,
            },
            policy: ExistingPolicy {
                project_consent: grant,
                permission: grant,
                sandbox: grant,
            },
            app: AppIdentity {
                bundle: target.app.clone(),
                signer: "fixture-signer".into(),
            },
            authority_generation: generation,
            policy_generation: Default::default(),
            risk: if args["action"]["type"] == "type" {
                Risk::Submit
            } else {
                Risk::Routine
            },
        });
    }
    fn evidence(&self, owner: &Owner, target: &TargetId, args: &Value) -> Option<Evidence> {
        let mut snapshot = None;
        self.with_current(owner, target, args, &mut |e| snapshot = Some(e.clone()));
        let mut state = self.0.lock().unwrap();
        if state.hold_evidence {
            state.in_evidence = true;
            self.1.notify_all();
            let (mut state, timeout) = self
                .1
                .wait_timeout_while(state, Duration::from_secs(6), |s| s.hold_evidence)
                .unwrap();
            assert!(
                !timeout.timed_out(),
                "synthetic evidence lookup was not released"
            );
            state.in_evidence = false;
        }
        snapshot
    }
    fn decision(&self, p: &Pending, source: &str) -> Option<Decision> {
        if source != "fixture-owner-receipt" {
            return None;
        }
        self.0
            .lock()
            .unwrap()
            .signed
            .as_ref()
            .filter(|(fact, _)| fact == p)
            .map(|(_, d)| *d)
    }
}
impl TargetProbe for Adapter {
    fn current(&mut self) -> Option<Target> {
        {
            let mut state = self.state.lock().unwrap();
            if state.mode == "hold-probe" {
                state.entered = true;
                self.changed.notify_all();
                let (_state, timeout) = self
                    .changed
                    .wait_timeout_while(state, Duration::from_secs(5), |w| w.mode == "hold-probe")
                    .unwrap();
                assert!(!timeout.timed_out(), "synthetic probe was not released");
            }
        }
        Some(self.target())
    }
    fn capture(&mut self, selected: &Target) -> Option<(Target, Vec<u8>)> {
        let t = self.target();
        if t != *selected {
            return None;
        }
        let mut w = self.state.lock().unwrap();
        w.captures += 1;
        if w.mode == "retarget" {
            w.mode = "changed".into();
        }
        let pixels = if w.mode == "bad-pixels" {
            vec![1, 2, 3]
        } else {
            w.scene.pixels()
        };
        Some((t, pixels))
    }
    fn verify_effect(&mut self, o: &Observation, args: &Value) -> bool {
        let mut w = self.state.lock().unwrap();
        w.effect_reads += 1;
        let mut expected = w.before.clone();
        expected.apply(&args["action"]);
        args["observation_id"] == o.id && w.scene == expected && w.scene != w.before
    }
}
impl ActionAbi for Adapter {
    type Request = Dispatch;
    type Buffer = Vec<u8>;
    fn start(&mut self, d: &Dispatch) -> Result<Option<NonZeroU64>, Disconnected> {
        self.wait_for_stop(d, "hold-before");
        let id = d.commit_if_current(&self.target(), || {
            let mut w = self.state.lock().unwrap();
            w.started.push(d.arguments().clone());
            w.before = w.scene.clone();
            NonZeroU64::new(7).unwrap()
        });
        if id.is_some() {
            self.wait_for_stop(d, "hold-after");
        }
        Ok(id)
    }
    fn poll(&mut self, _: NonZeroU64) -> Result<Option<Vec<u8>>, Disconnected> {
        Ok(self.state.lock().unwrap().receipt.take())
    }
    fn free(&mut self, _: Vec<u8>) {
        self.state.lock().unwrap().freed += 1;
    }
    fn cancel(&mut self, _: NonZeroU64) -> Result<(), Disconnected> {
        self.state.lock().unwrap().cancelled += 1;
        Ok(())
    }
}
