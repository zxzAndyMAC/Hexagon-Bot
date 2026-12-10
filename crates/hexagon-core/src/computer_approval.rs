//! C04 host-side bridge. A permission card records only a decision on the
//! pending SDK request. Its ledger action has no desktop or backend effect.
//! Ordinary tool discovery never registers this receipt implementation.
use crate::cards::{self, CardKind, CardState};
use crate::db::Db;
use crate::permissions;
use crate::tools::{Registry, ToolContext, ToolError};
use computer_use_runtime::approval::{Authority, Check, Decision, Evidence, Pending, Risk};
use computer_use_runtime::{Owner, Scope, TargetId};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

pub(crate) const RECEIPT: &str = "computer_app_approval_receipt";

/// An authenticated embedding host supplies the current native identity and
/// exact translation it would execute. No production fixture or default host.
pub trait Environment: Send + Sync {
    fn with_facts(
        &self,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(&Evidence, &Value),
    );
}

pub struct HexagonAuthority {
    db: Mutex<Db>,
    ctx: ToolContext,
    registry: Registry,
    project: String,
    host_generation: u64,
    environment: Arc<dyn Environment>,
    desktop: crate::desktop::actions::SdkDesktop,
}

impl HexagonAuthority {
    pub fn new(
        db: Db,
        ctx: ToolContext,
        host_generation: u64,
        environment: Arc<dyn Environment>,
    ) -> Result<Self, ToolError> {
        let root = ctx.repo_root.canonicalize()?;
        let dir: String = db.conn().query_row(
            "SELECT dir FROM projects WHERE id=?1",
            [&ctx.project_id],
            |r| r.get(0),
        )?;
        if ctx.project_id != crate::PROJECT_ID
            || std::path::Path::new(&dir).canonicalize()? != root
            || host_generation == 0
        {
            return Err(ToolError::BadInput(
                "computer approval project mismatch".into(),
            ));
        }
        // p1 is reused by independent databases. Scope the human preference
        // to this project root as well as the host-supplied configuration domain.
        let project = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
        Ok(Self {
            db: Mutex::new(db),
            ctx,
            registry: Registry::builtin(),
            project,
            host_generation,
            environment,
            desktop: crate::desktop::actions::SdkDesktop::shared(),
        })
    }
    pub fn owner(&self) -> Owner {
        Owner {
            principal: "owner".into(),
            project: self.project.clone(),
            host_generation: self.host_generation,
        }
    }
    /// Queue the pending fact. The owner chooses the scope when answering.
    pub fn request_card(&self, pending: &Pending) -> Result<String, ToolError> {
        if pending.owner != self.owner() {
            return Err(ToolError::BadInput(
                "computer approval scope mismatch".into(),
            ));
        }
        let db = self
            .db
            .lock()
            .map_err(|_| ToolError::NotExecuted("approval store unavailable".into()))?;
        let tx = db.conn().unchecked_transaction()?;
        let input = json!(pending);
        let a = crate::actions::prepare(
            &db,
            &self.ctx,
            RECEIPT,
            &input,
            Some(&format!("computer-approval:{}", pending.id)),
        )?;
        if let Some(q) = a.question_id {
            return Ok(q);
        }
        let id = cards::enqueue(
            &db,
            &self.ctx.project_id,
            Some(&self.ctx.agent_id),
            CardKind::Permission,
            json!({"tool":RECEIPT,"input":input,"raw_input":input,"action_id":a.id,"reason":"computer app decision","safety_net":true}),
            Some(&a.id),
        )?;
        crate::actions::set_question(&db, &self.ctx, &a.id, &id)?;
        db.append_event(
            &self.ctx.project_id,
            crate::trace::EventKind::PermissionAsked,
            json!({"tool":RECEIPT,"question_id":id,"safety_net":true}),
            Some(&self.ctx.agent_id),
            self.ctx.stage_run_id.as_deref(),
        )?;
        tx.commit()?;
        Ok(id)
    }
}
impl HexagonAuthority {
    fn with_policy(
        &self,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(Evidence),
    ) {
        if owner != &self.owner() {
            return;
        }
        self.environment
            .with_facts(owner, target, args, &mut |facts, input| {
                let mut evidence = facts.clone();
                let Ok(db) = self.db.lock() else { return };
                // Serialize the final bounded enqueue with owner consent and project
                // permission changes on other SQLite connections.
                let Ok(tx) = rusqlite::Transaction::new_unchecked(
                    db.conn(),
                    rusqlite::TransactionBehavior::Immediate,
                ) else {
                    return;
                };
                let Ok((enabled, version)) = crate::desktop::actions::consent_evidence(&db) else {
                    return;
                };
                let Ok(version) = u64::try_from(version) else {
                    return;
                };
                evidence.policy_generation.consent = version;
                if !enabled {
                    evidence.policy.project_consent = Check::Denied
                }
                if !crate::sandbox::status().available
                    || crate::evaluation::control::checkpoint(&self.ctx.repo_root).is_err()
                {
                    evidence.policy.sandbox = Check::Denied;
                }
                if !matches!(
                    permissions::instance_stopped(&db, &self.ctx.project_id, &self.ctx.agent_id),
                    Ok(false)
                ) || crate::actions::ensure_clear(&db, &self.ctx).is_err()
                {
                    evidence.policy.permission = Check::Denied;
                }
                let reading = args["action"]["type"] == "screenshot";
                let name = match (&target.scope, reading) {
                    (Scope::Window, true) => "computer_observe",
                    (Scope::Window, false) => "computer_action",
                    (Scope::IsolatedTab { .. }, true) => "browser_observe",
                    (Scope::IsolatedTab { .. }, false) => "browser_action",
                };
                let Some(tool) = self.registry.get(name) else {
                    return;
                };
                if tool.precondition(input, &self.ctx).is_err() {
                    evidence.policy.permission = Check::Denied
                }
                // The existing safety-net Ask precedes ordinary deny rules. A card
                // for an app does not waive a project deny at this new dispatch seam.
                if !matches!(
                    permissions::matching_rule(&db, &self.ctx, name, input, "deny"),
                    Ok(None)
                ) {
                    evidence.policy.permission = Check::Denied
                }
                let Ok(decision) =
                    permissions::evaluate(&db, &self.ctx, tool.as_ref(), name, input)
                else {
                    return;
                };
                match decision {
                    permissions::Decision::Deny { .. } => {
                        evidence.policy.permission = Check::Denied
                    }
                    // C04: all Hexagon mutations keep their exact per-action owner
                    // card, even when app prompting was disabled. Unknown also asks.
                    permissions::Decision::Ask { .. } if evidence.risk == Risk::Routine => {
                        evidence.risk = Risk::OwnerConfirmation
                    }
                    _ => {}
                }
                visit(evidence);
                drop(tx);
            });
    }
}
impl Authority for HexagonAuthority {
    fn with_current(
        &self,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(&Evidence),
    ) {
        self.with_policy(owner, target, args, &mut |mut e| {
            self.desktop.admission(&self.ctx, |admitted, revision| {
                e.policy_generation.control = revision;
                if !admitted {
                    e.policy.permission = Check::Denied;
                }
                visit(&e)
            });
        })
    }
    fn requires_registered_enqueue(&self) -> bool {
        true
    }
    fn reserve(
        &self,
        owner: &Owner,
        reservation: &computer_use_runtime::approval::Reservation,
    ) -> bool {
        owner == &self.owner() && self.desktop.reserve(&self.ctx, reservation)
    }
    fn with_enqueue(
        &self,
        reservation: &computer_use_runtime::approval::Reservation,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(&Evidence) -> Option<computer_use_runtime::approval::HostOperation>,
    ) {
        self.with_policy(owner, target, args, &mut |mut e| {
            self.desktop.enqueue(reservation, |revision| {
                e.policy_generation.control = revision;
                visit(&e)
            })
        })
    }
    fn drained(
        &self,
        reservation: &computer_use_runtime::approval::Reservation,
        op: Option<&computer_use_runtime::approval::HostOperation>,
        receipt: computer_use_runtime::approval::DrainReceipt,
    ) -> Option<computer_use_runtime::approval::DrainReceipt> {
        self.desktop.drained(reservation, op, receipt)
    }
    fn decision(&self, p: &Pending, source: &str) -> Option<Decision> {
        if p.owner != self.owner() {
            return None;
        }
        let db = self.db.lock().ok()?;
        let card = cards::get(&db, source).ok()?;
        if card.kind != CardKind::Permission.as_str()
            || card.state != CardState::Answered
            || card.answered_by.as_deref() != Some("owner")
            || card.project_id != self.ctx.project_id
            || card.agent_id.as_deref() != Some(&self.ctx.agent_id)
        {
            return None;
        }
        let a =
            crate::actions::get(&db, &card.project_id, card.payload["action_id"].as_str()?).ok()?;
        if a.question_id.as_deref() != Some(source)
            || a.tool != RECEIPT
            || a.agent_id != self.ctx.agent_id
            || card.payload["tool"] != RECEIPT
            || card.payload["raw_input"] != a.input
            || a.input != serde_json::to_value(p).ok()?
        {
            return None;
        }
        // The card carries the human's name on *both* allow and deny. Consult
        // the separate ledger outcome before accepting the offered scope.
        match a.state.as_str() {
            "denied" => Some(Decision::Deny),
            "succeeded" => {
                let raw:String=db.conn().query_row("SELECT json_extract(payload,'$.computer_approval_scope') FROM events WHERE project_id=?1 AND agent_id=?2 AND kind='permission_allowed' AND json_extract(payload,'$.question_id')=?3 AND json_extract(payload,'$.action_id')=?4 AND json_extract(payload,'$.via')='owner' AND json_extract(payload,'$.tool')=?5 ORDER BY id DESC LIMIT 1",rusqlite::params![card.project_id,self.ctx.agent_id,source,a.id,RECEIPT],|r|r.get(0)).ok()?;
                [
                    Decision::AllowOnce,
                    Decision::AllowSession,
                    Decision::AlwaysAllowApp,
                ]
                .into_iter()
                .find(|d| json!(d) == raw)
            }
            _ => None,
        }
    }
}
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use computer_use_runtime::approval::{
        AppIdentity, ExistingPolicy, Kind, Preferences, Preflight,
    };
    use computer_use_runtime::{Dispatch, Error, Geometry, Session, Target, TargetProbe};
    use computer_use_worker::lane::{ActionAbi, Disconnected};
    use std::num::NonZeroU64;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct Synthetic(AtomicUsize);
    impl Environment for Synthetic {
        fn with_facts(
            &self,
            _: &Owner,
            t: &TargetId,
            args: &Value,
            visit: &mut dyn FnMut(&Evidence, &Value),
        ) {
            let input = match args["action"]["type"].as_str() {
                Some("screenshot") => json!({"op":"observe","window_id":t.window}),
                Some("click") => {
                    json!({"op":"click","x":args["action"]["x"],"y":args["action"]["y"],"snapshot_id":args["observation_id"]})
                }
                _ => return,
            };
            visit(
                &Evidence {
                    preflight: Preflight {
                        accessibility: Check::Granted,
                        screen_recording: Check::Granted,
                        active_desktop: Check::Granted,
                        isolated_profile: Check::Unknown,
                    },
                    app: AppIdentity {
                        bundle: t.app.clone(),
                        signer: "synthetic-signer".into(),
                    },
                    policy: ExistingPolicy {
                        project_consent: Check::Granted,
                        permission: Check::Granted,
                        sandbox: Check::Granted,
                    },
                    authority_generation: 1,
                    policy_generation: computer_use_runtime::approval::PolicyRevision {
                        upstream: self.0.load(Ordering::SeqCst) as u64,
                        ..Default::default()
                    },
                    risk: Risk::Routine,
                },
                &input,
            );
        }
    }
    #[derive(Clone)]
    struct TargetFixture(Target);
    impl TargetProbe for TargetFixture {
        fn current(&mut self) -> Option<Target> {
            Some(self.0.clone())
        }
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    enum AbiFault {
        #[default]
        Healthy,
        UnguardedToken,
        GuardedZero,
        ChangedId,
        Malformed,
        Disconnected,
    }
    #[derive(Default)]
    struct Counts {
        starts: AtomicUsize,
        cancels: AtomicUsize,
        pending: std::sync::atomic::AtomicBool,
        fault: Mutex<AbiFault>,
        worker: Mutex<Option<std::sync::mpsc::Sender<std::sync::mpsc::Sender<()>>>>,
        during_poll: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        before_enqueue: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }
    impl Counts {
        fn start(&self) {
            let (tx, rx) = std::sync::mpsc::channel();
            self.worker
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .send(tx)
                .unwrap();
            rx.recv().unwrap();
        }
    }
    struct CountingBackend(Target, Arc<Counts>);
    impl ActionAbi for CountingBackend {
        type Request = Dispatch;
        type Buffer = Vec<u8>;
        fn start(&mut self, r: &Dispatch) -> Result<Option<NonZeroU64>, Disconnected> {
            assert!(r.is_current(&self.0));
            if let Some(change) = self.1.before_enqueue.lock().unwrap().take() {
                change();
            }
            let counts = self.1.clone();
            let fault = *counts.fault.lock().unwrap();
            if fault == AbiFault::UnguardedToken {
                counts.start();
                return Ok(NonZeroU64::new(1));
            }
            let guarded = r.enqueue_cancellable(
                &self.0,
                || {
                    self.1.start();
                    NonZeroU64::new(1).unwrap()
                },
                move |id| {
                    assert_eq!(id.get(), 1);
                    counts.cancels.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            );
            Ok(match (fault, guarded) {
                (AbiFault::GuardedZero, Some(_)) => None,
                (AbiFault::ChangedId, Some(_)) => NonZeroU64::new(2),
                _ => guarded,
            })
        }
        fn poll(&mut self, _: NonZeroU64) -> Result<Option<Vec<u8>>, Disconnected> {
            if let Some(f) = self.1.during_poll.lock().unwrap().take() {
                f();
            }
            match *self.1.fault.lock().unwrap() {
                AbiFault::Malformed => return Ok(Some(b"invalid".to_vec())),
                AbiFault::Disconnected => return Err(Disconnected),
                _ => {}
            }
            if self.1.pending.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let cancelled = self.1.cancels.load(Ordering::SeqCst) != 0;
            Ok(Some(serde_json::to_vec(&json!({"protocol_version":1,"ok":!cancelled,"cancelled":cancelled,"outcome_unknown":false})).unwrap()))
        }
        fn free(&mut self, _: Vec<u8>) {}
        fn cancel(&mut self, _: NonZeroU64) -> Result<(), Disconnected> {
            assert!(matches!(
                *self.1.fault.lock().unwrap(),
                AbiFault::UnguardedToken
            ));
            self.1.cancels.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    fn fixture() -> (
        Arc<HexagonAuthority>,
        crate::api::Workbench,
        tempfile::TempDir,
        Arc<Synthetic>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut wb = crate::api::Workbench::for_test(dir.path(), &["test"], None).unwrap();
        let path = dir.path().join("fixture.sqlite");
        wb.db
            .conn()
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
        wb.db = Db::open(&path).unwrap();
        crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
        let db = wb.db.open_control_peer().unwrap();
        let ctx = ToolContext {
            project_id: "p1".into(),
            agent_id: "a0".into(),
            repo_root: dir.path().to_owned(),
            caps: ["vision".into()].into(),
            ..Default::default()
        };
        let env = Arc::new(Synthetic(AtomicUsize::new(1)));
        let mut authority = HexagonAuthority::new(db, ctx, 9, env.clone()).unwrap();
        authority.desktop =
            crate::desktop::actions::SdkDesktop::isolated(dir.path().join("isolated-lock"));
        (Arc::new(authority), wb, dir, env)
    }
    fn consent(auth: &HexagonAuthority, enabled: bool) {
        auth.db.lock().unwrap().append_event("p1",crate::trace::EventKind::System,json!({"kind":"computer_control","actor":"owner","action":if enabled{"enable"}else{"disable"},"enabled":enabled,"screen_to_selected_model":enabled}),None,None).unwrap();
    }
    fn reviewer(auth: &HexagonAuthority, q: &str) {
        let db = auth.db.lock().unwrap();
        let _ = auth
            .registry
            .resolve(
                &db,
                &auth.ctx,
                q,
                true,
                None,
                "activation",
                None,
                "reviewer",
            )
            .unwrap();
    }
    type Runtime = Session<CountingBackend, TargetFixture>;
    fn new_session(
        auth: &Arc<HexagonAuthority>,
        dir: &std::path::Path,
    ) -> (
        Runtime,
        computer_use_runtime::Host,
        computer_use_runtime::Controller,
        Arc<Counts>,
    ) {
        let target = Target {
            id: TargetId {
                app: "org.fixture.Test".into(),
                process: 3,
                window: 4,
                scope: Scope::Window,
            },
            generation: 2,
            geometry: Geometry {
                origin_x: 0,
                origin_y: 0,
                pixel_width: 64,
                pixel_height: 40,
                scale_milli: 1000,
            },
            focused: true,
            capable: true,
        };
        let counts = Arc::new(Counts::default());
        let (s, h) = Session::new(
            auth.owner(),
            target.id.clone(),
            Duration::from_secs(30),
            CountingBackend(target.clone(), counts.clone()),
            TargetFixture(target),
        )
        .unwrap();
        let (sender, receiver) = std::sync::mpsc::channel::<std::sync::mpsc::Sender<()>>();
        *counts.worker.lock().unwrap() = Some(sender);
        let weak = Arc::downgrade(&counts);
        let worker = std::thread::spawn(move || {
            while let Ok(reply) = receiver.recv() {
                let Some(counts) = weak.upgrade() else {
                    break;
                };
                counts.starts.fetch_add(1, Ordering::SeqCst);
                let _ = reply.send(());
            }
        });
        s.supervise_worker(&h, computer_use_runtime::OwnedWorker::Thread(worker))
            .unwrap();
        s.attach_authority(
            &h,
            auth.clone(),
            Arc::new(Preferences::open(&dir.join("prefs")).unwrap()),
            "synthetic".into(),
            Duration::from_secs(120),
        )
        .unwrap();
        s.start(&h).unwrap();
        let c = s.bind(&h).unwrap();
        (s, h, c, counts)
    }
    #[test]
    fn shared_authority_requires_a_supervised_worker_before_binding() {
        let (auth, _, dir, _) = fixture();
        let target = Target {
            id: TargetId {
                app: "org.fixture.Test".into(),
                process: 1,
                window: 2,
                scope: Scope::Window,
            },
            generation: 1,
            geometry: Geometry {
                origin_x: 0,
                origin_y: 0,
                pixel_width: 1,
                pixel_height: 1,
                scale_milli: 1000,
            },
            focused: true,
            capable: true,
        };
        let counts = Arc::new(Counts::default());
        let (s, h) = Session::new(
            auth.owner(),
            target.id.clone(),
            Duration::from_secs(1),
            CountingBackend(target.clone(), counts.clone()),
            TargetFixture(target),
        )
        .unwrap();
        s.attach_authority(
            &h,
            auth.clone(),
            Arc::new(Preferences::open(&dir.path().join("prefs")).unwrap()),
            "synthetic".into(),
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(s.start(&h), Err(Error::InvalidBinding));
        assert!(s.bind(&h).is_err());
        assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
        assert!(auth.desktop.competing_kernel_lease());
    }
    #[test]
    fn existing_owner_card_and_permission_pipeline_guard_the_same_runtime() {
        let (auth, wb, dir, env) = fixture();
        assert!(auth.registry.get(RECEIPT).is_none());
        let (s, h, c, counts) = new_session(&auth, dir.path());
        let fixture: Vec<Value> = serde_json::from_str(include_str!(
            "../../computer-use-contract/tests/fixtures/requests.v1.json"
        ))
        .unwrap();
        let mut shot = fixture[0].clone();
        shot["session_id"] = json!(s.id());
        assert_eq!(s.request_approval(&c, &shot), Err(Error::NeedsUser));
        consent(&auth, true);
        let p = s.request_approval(&c, &shot).unwrap().unwrap();
        let q = auth.request_card(&p).unwrap();
        assert_eq!(auth.request_card(&p).unwrap(), q);

        assert_eq!(
            s.submit_approval(&h, &c, &p.id, &q),
            Err(Error::Unauthorized)
        );
        wb.permission_control()
            .save(&wb.db, &q, true, None, "activation")
            .unwrap();
        wb.continue_saved_permission(&q).unwrap();
        assert_eq!(
            s.submit_approval(&h, &c, &p.id, &q),
            Ok(Decision::AllowOnce)
        );
        s.ready(&h, &c).unwrap();
        s.observe(&c).unwrap();
        assert_eq!(s.observe(&c).unwrap_err(), Error::NeedsUser);
        let p = s.request_approval(&c, &shot).unwrap().unwrap();
        let q = auth.request_card(&p).unwrap();
        wb.permission_control()
            .save_computer_approval(&wb.db, &q, Decision::AlwaysAllowApp)
            .unwrap();
        wb.continue_saved_permission(&q).unwrap();
        assert_eq!(
            s.submit_approval(&h, &c, &p.id, &q),
            Ok(Decision::AlwaysAllowApp)
        );

        let action = || {
            let obs = s.observe(&c).unwrap();
            let mut a = fixture[1].clone();
            a["session_id"] = json!(s.id());
            a["observation_id"] = json!(obs.id);
            a["target_generation"] = json!(obs.target.generation);
            a
        };
        let stale = action();
        env.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!(s.mutate(&c, &stale).unwrap_err(), Error::NeedsUser);
        let new = s.request_approval(&c, &shot).unwrap().unwrap();
        let card = auth.request_card(&new).unwrap();
        wb.permission_control()
            .save_computer_approval(&wb.db, &card, Decision::AllowSession)
            .unwrap();
        wb.continue_saved_permission(&card).unwrap();
        s.submit_approval(&h, &c, &new.id, &card).unwrap();
        let first = action();
        assert_eq!(s.mutate(&c, &first).unwrap_err(), Error::NeedsUser);
        let a = action();
        let p = s.request_approval(&c, &a).unwrap().unwrap();
        assert_eq!(p.risk, Risk::OwnerConfirmation);
        assert_eq!(p.kind, Kind::Sensitive);
        let q = auth.request_card(&p).unwrap();
        reviewer(&auth, &q);
        assert_eq!(
            s.submit_approval(&h, &c, &p.id, &q),
            Err(Error::Unauthorized)
        );
        let a = action();
        let p = s.request_approval(&c, &a).unwrap().unwrap();
        let q = auth.request_card(&p).unwrap();
        assert!(wb
            .permission_control()
            .save_computer_approval(&wb.db, &q, Decision::AlwaysAllowApp)
            .is_err());
        wb.permission_control()
            .save(&wb.db, &q, true, None, "activation")
            .unwrap();
        wb.continue_saved_permission(&q).unwrap();
        s.submit_approval(&h, &c, &p.id, &q).unwrap();
        let op = s.mutate(&c, &a).unwrap();
        s.poll(&c, &op).unwrap();
        let a = action();
        let p = s.request_approval(&c, &a).unwrap().unwrap();
        let q = auth.request_card(&p).unwrap();
        wb.permission_control()
            .save(&wb.db, &q, false, None, "activation")
            .unwrap();
        wb.continue_saved_permission(&q).unwrap();
        assert_eq!(s.submit_approval(&h, &c, &p.id, &q), Ok(Decision::Deny));
        consent(&auth, false);
        assert_eq!(s.renew_preference(&h, &c), Err(Error::NeedsUser));
        assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
    }
    fn approved_click(
        auth: &Arc<HexagonAuthority>,
        wb: &crate::api::Workbench,
        dir: &std::path::Path,
    ) -> (
        Runtime,
        computer_use_runtime::Host,
        computer_use_runtime::Controller,
        Arc<Counts>,
        Value,
    ) {
        let (s, h, c, counts) = new_session(auth, dir);
        consent(auth, true);
        let fixture: Vec<Value> = serde_json::from_str(include_str!(
            "../../computer-use-contract/tests/fixtures/requests.v1.json"
        ))
        .unwrap();
        let mut shot = fixture[0].clone();
        shot["session_id"] = json!(s.id());
        let mut click = fixture[1].clone();
        let approve = |args: &Value, choice| {
            let p = s.request_approval(&c, args).unwrap().unwrap();
            let q = auth.request_card(&p).unwrap();
            wb.permission_control()
                .save_computer_approval(&wb.db, &q, choice)
                .unwrap();
            wb.continue_saved_permission(&q).unwrap();
            s.submit_approval(&h, &c, &p.id, &q).unwrap();
        };
        approve(&shot, Decision::AllowSession);
        s.ready(&h, &c).unwrap();
        let obs = s.observe(&c).unwrap();
        click["session_id"] = json!(s.id());
        click["observation_id"] = json!(obs.id);
        click["target_generation"] = json!(obs.target.generation);
        approve(&click, Decision::AllowOnce);
        (s, h, c, counts, click)
    }
    #[test]
    fn saved_click_rechecks_each_workbench_stop_at_the_actual_enqueue() {
        for stop in 0..3 {
            let (auth, wb, dir, _) = fixture();
            let (s, _h, c, counts, click) = approved_click(&auth, &wb, dir.path());
            let db = wb.db.open_control_peer().unwrap();
            let ctx = auth.ctx.clone();
            *counts.before_enqueue.lock().unwrap() = Some(Box::new(move || match stop {
                0 => {
                    db.append_event("p1", crate::trace::EventKind::Paused, json!({}), None, None)
                        .unwrap();
                }
                1 => {
                    crate::orchestra::write_agent_status(&db, "p1", "a0", true).unwrap();
                }
                _ => {
                    let a = crate::actions::prepare(&db, &ctx, "fixture_action", &json!({}), None)
                        .unwrap();
                    db.conn()
                        .execute(
                            "UPDATE tool_actions SET state='unknown' WHERE id=?1",
                            [a.id],
                        )
                        .unwrap();
                }
            }));
            assert_eq!(s.mutate(&c, &click).unwrap_err(), Error::NeedsUser);
            assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
            assert!(auth.desktop.competing_kernel_lease());
        }
    }
    #[test]
    fn unreadable_pause_evidence_refuses_an_otherwise_approved_enqueue() {
        let (auth, wb, dir, _) = fixture();
        let (s, _, c, counts, click) = approved_click(&auth, &wb, dir.path());
        let host = auth.clone();
        *counts.before_enqueue.lock().unwrap() = Some(Box::new(move || {
            let db = host.db.lock().unwrap();
            db.conn()
                .execute_batch(
                    "CREATE TEMP VIEW events AS SELECT id,project_id,kind,payload FROM main.events
                UNION ALL SELECT 'invalid-sequence','p1','paused','{}'",
                )
                .unwrap();
            assert!(crate::desktop::actions::consent_evidence(&db).unwrap().0);
            assert!(crate::orchestra::is_paused(&db, "p1").is_err());
        }));
        assert_eq!(s.mutate(&c, &click).unwrap_err(), Error::NeedsUser);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
        assert!(auth.desktop.competing_kernel_lease());
    }
    #[test]
    fn owner_pause_cancels_registered_enqueue_and_holds_both_lanes_until_drain() {
        use crate::desktop::actions::DesktopControl;
        let (auth, wb, dir, _) = fixture();
        let (s, h, c, counts, click) = approved_click(&auth, &wb, dir.path());
        counts.pending.store(true, Ordering::SeqCst);
        let _op = s.mutate(&c, &click).unwrap();
        assert!(!auth.desktop.competing_kernel_lease());
        assert!(!auth.desktop.competing_claim(dir.path()));
        auth.desktop
            .control_fixture(dir.path(), DesktopControl::Pause)
            .unwrap();
        assert_eq!(counts.cancels.load(Ordering::SeqCst), 1);
        assert_eq!(s.drain(&h).unwrap(), None);
        assert!(auth
            .desktop
            .control_fixture(dir.path(), DesktopControl::Resume)
            .is_err());
        assert!(!auth.desktop.competing_kernel_lease());
        assert!(!auth.desktop.competing_claim(dir.path()));
        counts.pending.store(false, Ordering::SeqCst);
        assert_eq!(
            s.drain(&h).unwrap(),
            Some(computer_use_worker::lane::Completion::CancelledBeforeDispatch)
        );
        assert_eq!(counts.cancels.load(Ordering::SeqCst), 1);
        assert!(auth.desktop.competing_kernel_lease());
        assert!(!auth.desktop.competing_claim(dir.path()));
        auth.desktop
            .control_fixture(dir.path(), DesktopControl::Resume)
            .unwrap();
        assert!(auth.desktop.competing_claim(dir.path()));
    }
    #[test]
    fn inconsistent_shared_abi_keeps_the_desktop_until_drain_or_bound_worker_exit() {
        use computer_use_runtime::{approval::DrainError, Phase};
        for fault in [
            AbiFault::UnguardedToken,
            AbiFault::GuardedZero,
            AbiFault::ChangedId,
            AbiFault::Malformed,
            AbiFault::Disconnected,
        ] {
            let (auth, wb, dir, _) = fixture();
            let (s, h, c, counts, click) = approved_click(&auth, &wb, dir.path());
            let (_, foreign, _, _) = new_session(&auth, dir.path());
            *counts.fault.lock().unwrap() = fault;
            let other = auth.clone();
            let root = dir.path().to_owned();
            *counts.before_enqueue.lock().unwrap() = Some(Box::new(move || {
                assert!(!other.desktop.competing_claim(&root));
                assert!(!other.desktop.competing_kernel_lease());
            }));
            let started = s.mutate(&c, &click);
            let unknown = match fault {
                AbiFault::Malformed | AbiFault::Disconnected => {
                    let op = started.unwrap();
                    s.poll(&c, &op).unwrap_err()
                }
                _ => started.unwrap_err(),
            };
            assert_eq!(
                unknown,
                Error::OutcomeUnknown(if fault == AbiFault::Disconnected {
                    DrainError::LostWorker
                } else {
                    DrainError::InvalidReceipt
                })
            );
            assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
            assert!(!auth.desktop.competing_kernel_lease());
            assert!(!auth.desktop.competing_claim(dir.path()));
            assert!(s.mutate(&c, &click).is_err());
            assert_eq!(s.reap_failed_worker(&foreign), Err(Error::Unauthorized));
            if fault == AbiFault::UnguardedToken {
                counts.pending.store(true, Ordering::SeqCst);
                assert_eq!(s.drain(&h), Ok(None));
                assert!(!auth.desktop.competing_kernel_lease());
                counts.pending.store(false, Ordering::SeqCst);
                assert!(s.drain(&h).unwrap().is_some());
                assert_eq!(s.host_status(&h), Ok(Phase::Ended));
            } else {
                assert_eq!(s.host_close(&h), Err(Error::Closed));
                assert_eq!(s.reap_failed_worker(&h), Err(Error::Busy));
                assert!(!auth.desktop.competing_kernel_lease());
                counts.worker.lock().unwrap().take();
                let until = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    match s.reap_failed_worker(&h) {
                        Ok(()) => break,
                        Err(Error::Busy) if std::time::Instant::now() < until => {
                            std::thread::yield_now()
                        }
                        other => panic!("reap failed {other:?}"),
                    }
                }
                assert_eq!(s.host_status(&h), Ok(Phase::Failed));
                assert!(!auth.desktop.competing_claim(dir.path()));
                s.host_close(&h).unwrap();
                assert_eq!(s.host_status(&h), Ok(Phase::Ended));
            }
            assert!(auth.desktop.competing_kernel_lease());
            assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
        }
    }
    #[test]
    fn pause_inside_poll_retires_to_paused_and_an_old_token_cannot_release_the_new_lane() {
        use crate::desktop::actions::DesktopControl;
        use computer_use_runtime::Phase;
        let (auth, wb, dir, _) = fixture();
        let (s, _h, c, _, click) = approved_click(&auth, &wb, dir.path());
        let old = s.mutate(&c, &click).unwrap();
        assert!(s.poll(&c, &old).unwrap().is_some());
        let (new, _, controller, counts, click) = approved_click(&auth, &wb, dir.path());
        let current = new.mutate(&controller, &click).unwrap();
        assert_eq!(new.poll(&controller, &old), Err(Error::UnknownOperation));
        assert!(!auth.desktop.competing_kernel_lease());
        let owner = auth.clone();
        let root = dir.path().to_owned();
        *counts.during_poll.lock().unwrap() = Some(Box::new(move || {
            owner
                .desktop
                .control_fixture(&root, DesktopControl::Pause)
                .unwrap();
        }));
        assert_eq!(
            new.poll(&controller, &current),
            Ok(Some(
                computer_use_worker::lane::Completion::CancelledBeforeDispatch
            ))
        );
        assert_eq!(new.status(&controller), Ok(Phase::Paused));
        assert_eq!(counts.cancels.load(Ordering::SeqCst), 1);
        assert!(auth.desktop.competing_kernel_lease());
    }
}
