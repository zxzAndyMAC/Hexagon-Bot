//! C04 private-host approval. A host installs its authenticated evidence reader
//! before starting a session. Neither the MCP handler nor the ABI owns this reader.
use crate::{target::valid_label, Error, Owner, Scope, TargetId};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Check {
    Granted,
    Denied,
    Unknown,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preflight {
    pub accessibility: Check,
    pub screen_recording: Check,
    pub active_desktop: Check,
    pub isolated_profile: Check,
}
impl Preflight {
    fn permits(&self, target: &TargetId) -> bool {
        [
            self.accessibility,
            self.screen_recording,
            self.active_desktop,
        ]
        .iter()
        .all(|c| *c == Check::Granted)
            && (target.scope == Scope::Window || self.isolated_profile == Check::Granted)
    }
}

/// Established project policy is independent of the app preference. In
/// Hexagon, permission includes its per-action owner safety net.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExistingPolicy {
    pub project_consent: Check,
    pub permission: Check,
    pub sandbox: Check,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Risk {
    Routine,
    Login,
    Payment,
    Submit,
    Delete,
    SecuritySettings,
    OwnerConfirmation,
    Unknown,
}
/// Supply the verified bundle ID and signing identity of its responsible app.
/// Target names, executable paths and document titles cannot stand in for them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AppIdentity {
    pub bundle: String,
    pub signer: String,
}
fn identifier(s: &str) -> bool {
    valid_label(s)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}
/// Independent clocks. An environment policy change, durable project consent
/// transition or owner control transition invalidates earlier observations.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct PolicyRevision {
    pub upstream: u64,
    pub consent: u64,
    pub control: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    pub preflight: Preflight,
    pub policy: ExistingPolicy,
    pub app: AppIdentity,
    /// Changes on loss/recovery of host connection, identity or upstream authorization.
    pub authority_generation: u64,
    pub policy_generation: PolicyRevision,
    pub risk: Risk,
}
impl Evidence {
    fn permits(&self, target: &TargetId) -> bool {
        self.authority_generation != 0
            && self.app.bundle == target.app
            && identifier(&self.app.bundle)
            && identifier(&self.app.signer)
            && self.preflight.permits(target)
            && [
                &self.policy.project_consent,
                &self.policy.permission,
                &self.policy.sandbox,
            ]
            .iter()
            .all(|c| **c == Check::Granted)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Kind {
    App,
    Sensitive,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Decision {
    Deny,
    AllowOnce,
    AllowSession,
    AlwaysAllowApp,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Pending {
    pub id: String,
    pub kind: Kind,
    pub owner: Owner,
    pub session: String,
    pub controller: String,
    pub target: TargetId,
    pub app: AppIdentity,
    pub domain: String,
    pub action_type: String,
    pub action_sha256: String,
    pub risk: Risk,
    pub authority_generation: u64,
    pub policy_generation: PolicyRevision,
    pub version: u64,
}

/// Opaque, particular enqueue registered with an embedding host. Cancellation
/// is independent of the mutable poll lane and must be bounded and non-reentrant.
#[derive(Clone)]
pub struct HostOperation(Arc<OperationControl>);
struct OperationControl {
    id: std::num::NonZeroU64,
    cancel: Box<
        dyn Fn(std::num::NonZeroU64) -> Result<(), computer_use_worker::lane::Disconnected>
            + Send
            + Sync,
    >,
    state: Mutex<OperationState>,
    host_stop: std::sync::atomic::AtomicBool,
}
#[derive(Clone, Copy)]
enum OperationState {
    Running,
    Cancelled(Result<(), computer_use_worker::lane::Disconnected>),
    Drained,
}
impl HostOperation {
    pub(crate) fn new(
        id: std::num::NonZeroU64,
        cancel: impl Fn(std::num::NonZeroU64) -> Result<(), computer_use_worker::lane::Disconnected>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self(Arc::new(OperationControl {
            id,
            cancel: Box::new(cancel),
            state: Mutex::new(OperationState::Running),
            host_stop: false.into(),
        }))
    }
    pub fn id(&self) -> std::num::NonZeroU64 {
        self.0.id
    }
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn stop_from_host(&self) -> Result<(), computer_use_worker::lane::Disconnected> {
        self.0
            .host_stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.cancel()
    }
    pub(crate) fn cancel(&self) -> Result<(), computer_use_worker::lane::Disconnected> {
        use computer_use_worker::lane::Disconnected;
        let mut state = self.0.state.lock().map_err(|_| Disconnected)?;
        match *state {
            OperationState::Running => {
                let r = (self.0.cancel)(self.id());
                *state = OperationState::Cancelled(r);
                r
            }
            OperationState::Cancelled(result) => result,
            OperationState::Drained => Ok(()),
        }
    }
    pub(crate) fn host_stopped(&self) -> bool {
        self.0.host_stop.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Called while retiring this registration in the host's own active channel.
    pub fn finish(&self, receipt: DrainReceipt) -> DrainReceipt {
        use computer_use_worker::lane::{Completion, Uncertain};
        let mut state = self.0.state.lock().map_err(|_| Uncertain::Unconfirmed)?;
        let late = matches!(*state, OperationState::Cancelled(_))
            && matches!(receipt, Ok(Completion::Returned | Completion::Failed));
        *state = OperationState::Drained;
        if late {
            Err(Uncertain::LateResultAfterCancel)
        } else {
            receipt
        }
    }
}
pub use computer_use_worker::lane::Uncertain as DrainError;
pub type DrainReceipt =
    Result<computer_use_worker::lane::Completion, computer_use_worker::lane::Uncertain>;
/// Private identity for one attempt, allocated before entering the ABI.
#[derive(Clone)]
pub struct Reservation(Arc<()>);
impl Reservation {
    pub(crate) fn new() -> Self {
        Self(Arc::new(()))
    }
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
pub trait Authority: Send + Sync {
    /// Return None on loss of the authenticated private channel. Assess the
    /// actual target and operation, never a client-supplied sensitivity flag.
    fn with_current(
        &self,
        owner: &Owner,
        target: &TargetId,
        arguments: &Value,
        visit: &mut dyn FnMut(&Evidence),
    );
    /// with_current keeps the host policy snapshot valid through the bounded
    /// callback, including the final adapter enqueue. Never re-enter the session.
    fn evidence(&self, owner: &Owner, target: &TargetId, arguments: &Value) -> Option<Evidence> {
        let mut snapshot = None;
        self.with_current(owner, target, arguments, &mut |e| {
            snapshot = Some(e.clone())
        });
        snapshot
    }
    /// Hosts sharing an OS lane require cancellable enqueue. The default is
    /// a standalone SDK host with no separately owned activity channel.
    fn requires_registered_enqueue(&self) -> bool {
        false
    }
    fn reserve(&self, _owner: &Owner, _reservation: &Reservation) -> bool {
        !self.requires_registered_enqueue()
    }
    fn with_enqueue(
        &self,
        _reservation: &Reservation,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
        visit: &mut dyn FnMut(&Evidence) -> Option<HostOperation>,
    ) {
        self.with_current(owner, target, args, &mut |e| {
            let _ = visit(e);
        });
    }
    /// None leaves the reservation held. A confirmed retirement may still
    /// report an unknown effect.
    fn drained(
        &self,
        _reservation: &Reservation,
        operation: Option<&HostOperation>,
        receipt: DrainReceipt,
    ) -> Option<DrainReceipt> {
        Some(operation.map_or(receipt, |op| op.finish(receipt)))
    }
    /// Look up the actual owner decision for this entire pending fact. A card
    /// ID by itself, an automated reviewer, and a bare boolean are insufficient.
    fn decision(&self, pending: &Pending, source: &str) -> Option<Decision>;
}

/// Host-owned durable app preferences. Only authenticated session operations
/// can write. A new host must open its configured store and mint a new lease.
pub struct Preferences(Mutex<Connection>);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Change<'a> {
    Check,
    Revoke,
    Remember(&'a str),
}
struct Preference {
    version: u64,
    source: Option<String>,
}
impl Preferences {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let db = Connection::open(path).map_err(|_| Error::NeedsUser)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS app_preferences (scope TEXT PRIMARY KEY, version INTEGER NOT NULL CHECK(version>0), source TEXT); CREATE TABLE IF NOT EXISTS pending_app_preferences (scope TEXT NOT NULL, receipt TEXT PRIMARY KEY, version INTEGER NOT NULL, source TEXT NOT NULL); CREATE INDEX IF NOT EXISTS preferences_by_scope ON pending_app_preferences(scope); CREATE TABLE IF NOT EXISTS verified_preference_commits (scope TEXT PRIMARY KEY, receipt TEXT NOT NULL)").map_err(|_|Error::NeedsUser)?;
        Ok(Self(Mutex::new(db)))
    }
    fn read(db: &Connection, key: &str) -> Result<Preference, Error> {
        db.query_row(
            // W27 rows lack a post-commit witness. Preserve their version for
            // revocation and require a new owner decision before renewal.
            "SELECT version,NULL AS source FROM app_preferences WHERE scope=?1
             UNION ALL SELECT p.version,p.source FROM pending_app_preferences p
             JOIN verified_preference_commits v ON v.scope=p.scope AND v.receipt=p.receipt
             WHERE p.scope=?1 ORDER BY version DESC LIMIT 1",
            [key],
            |r| {
                Ok(Preference {
                    version: {
                        let raw: i64 = r.get(0)?;
                        u64::try_from(raw)
                            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, raw))?
                    },
                    source: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(|_| Error::NeedsUser)
        .map(|v| {
            v.unwrap_or(Preference {
                version: 0,
                source: None,
            })
        })
    }
    fn get(&self, key: &str) -> Result<Preference, Error> {
        let db = self.0.lock().map_err(|_| Error::NeedsUser)?;
        Self::read(&db, key)
    }
    fn at_version(&self, key: &str, version: u64, apply: &mut dyn FnMut()) {
        let Ok(mut db) = self.0.lock() else { return };
        let Ok(tx) = db.transaction_with_behavior(TransactionBehavior::Immediate) else {
            return;
        };
        if Self::read(&tx, key).is_ok_and(|p| p.version == version) {
            apply()
        }
        // No writes. Dropping the transaction releases the inter-process fence.
    }
    fn change(
        &self,
        key: &str,
        expected: Option<u64>,
        change: Change<'_>,
        current: impl Fn() -> bool,
    ) -> Result<u64, Error> {
        let mut db = self.0.lock().map_err(|_| Error::NeedsUser)?;
        let tx = db
            // W28/C04: a shared reader could previously delay COMMIT past the
            // deadline. Acquire the final writer lock *before* checking time.
            .transaction_with_behavior(TransactionBehavior::Exclusive)
            .map_err(|_| Error::NeedsUser)?;
        let prev = Self::read(&tx, key)?;
        if !current() || expected.is_some_and(|v| v != prev.version) {
            return Err(Error::NeedsUser);
        }
        let source = match change {
            Change::Check => return Ok(prev.version),
            Change::Revoke => None,
            Change::Remember(s) => Some(s),
        };
        let next = prev.version.checked_add(1).ok_or(Error::NeedsUser)?;
        let version = i64::try_from(next).map_err(|_| Error::NeedsUser)?;
        if let Some(source) = source {
            // W28/C04: SQLite may suspend even after the last pre-COMMIT clock
            // read. Commit the exact decision first, without making it usable.
            // Only its still-live submitter may acknowledge a *completed* commit.
            // Crash, replacement or late completion leaves an inert proposal.
            let receipt = Uuid::new_v4().to_string();
            tx.execute(
                "DELETE FROM pending_app_preferences WHERE scope=?1 AND receipt NOT IN
                (SELECT receipt FROM verified_preference_commits WHERE scope=?1)",
                [key],
            )
            .map_err(|_| Error::NeedsUser)?;
            tx.execute("INSERT INTO pending_app_preferences(scope,receipt,version,source) VALUES (?1,?2,?3,?4)",
                params![key,receipt,version,source]).map_err(|_| Error::NeedsUser)?;
            tx.commit().map_err(|_| Error::NeedsUser)?;
            if !current() {
                return Err(Error::NeedsUser);
            }
            let ack = db
                .transaction_with_behavior(TransactionBehavior::Exclusive)
                .map_err(|_| Error::NeedsUser)?;
            if Self::read(&ack, key)?.version != prev.version || !current() {
                return Err(Error::NeedsUser);
            }
            let written = ack
                .execute(
                    "INSERT INTO verified_preference_commits(scope,receipt)
                SELECT scope,receipt FROM pending_app_preferences WHERE scope=?1 AND receipt=?2
                ON CONFLICT(scope) DO UPDATE SET receipt=excluded.receipt",
                    params![key, receipt],
                )
                .map_err(|_| Error::NeedsUser)?;
            if written != 1 {
                return Err(Error::NeedsUser);
            }
            ack.execute(
                "DELETE FROM pending_app_preferences WHERE scope=?1 AND receipt<>?2",
                params![key, receipt],
            )
            .map_err(|_| Error::NeedsUser)?;
            ack.commit().map_err(|_| Error::NeedsUser)?;
        } else {
            tx.execute(
                "INSERT INTO app_preferences(scope,version,source) VALUES (?1,?2,NULL)
                ON CONFLICT(scope) DO UPDATE SET version=excluded.version, source=NULL",
                params![key, version],
            )
            .map_err(|_| Error::NeedsUser)?;
            tx.execute(
                "DELETE FROM verified_preference_commits WHERE scope=?1",
                [key],
            )
            .map_err(|_| Error::NeedsUser)?;
            tx.execute("DELETE FROM pending_app_preferences WHERE scope=?1", [key])
                .map_err(|_| Error::NeedsUser)?;
            if !current() {
                return Err(Error::NeedsUser);
            }
            tx.commit().map_err(|_| Error::NeedsUser)?;
        }
        Ok(next)
    }
}

#[derive(Clone)]
pub(crate) struct Trusted {
    authority: Arc<dyn Authority>,
    preferences: Arc<Preferences>,
    domain: String,
    ttl: Duration,
}
impl Trusted {
    pub(crate) fn new(
        authority: Arc<dyn Authority>,
        preferences: Arc<Preferences>,
        domain: String,
        ttl: Duration,
    ) -> Result<Self, Error> {
        if !identifier(&domain) || ttl.is_zero() || ttl > Duration::from_secs(3600) {
            return Err(Error::InvalidBinding);
        }
        Ok(Self {
            authority,
            preferences,
            domain,
            ttl,
        })
    }
}
pub(crate) fn screenshot(id: &str) -> Value {
    serde_json::json!({"protocol_version":1,"session_id":id,"action":{"type":"screenshot"}})
}
fn digest(v: &Value) -> String {
    format!("{:x}", Sha256::digest(v.to_string().as_bytes()))
}
fn key(owner: &Owner, domain: &str, app: &AppIdentity) -> String {
    serde_json::json!([
        owner.principal,
        owner.project,
        domain,
        app.bundle,
        app.signer
    ])
    .to_string()
}

#[derive(Clone)]
struct Lease {
    fact: Pending,
    expires: Instant,
    source: String,
    once: bool,
}
impl Lease {
    fn covers(&self, f: &Pending) -> bool {
        let p = &self.fact;
        Instant::now() < self.expires
            && !self.source.is_empty()
            && p.owner == f.owner
            && p.session == f.session
            && p.controller == f.controller
            && p.target == f.target
            && p.app == f.app
            && p.domain == f.domain
            && p.version == f.version
            && p.authority_generation == f.authority_generation
            && p.policy_generation == f.policy_generation
            && (!self.once || (p.action_sha256 == f.action_sha256 && p.risk == f.risk))
    }
}
struct Request {
    fact: Pending,
    arguments: Value,
    expires: Instant,
    signed: Option<(String, Decision, u64)>,
}
#[derive(Default)]
pub(crate) struct Gate {
    pub(crate) trusted: Option<Trusted>,
    pending: Option<Request>,
    app: Option<Lease>,
    sensitive: Option<Lease>,
    // Keep the last authenticated scope on disconnect so revoke does not need
    // to interrogate an inaccessible or already replaced target.
    last_key: Option<String>,
    require_owner: bool,
}
impl Gate {
    pub(crate) fn requires_supervisor(&self) -> bool {
        self.trusted
            .as_ref()
            .is_some_and(|t| t.authority.requires_registered_enqueue())
    }
    pub(crate) fn retire_binding(&mut self) {
        self.require_owner = true;
        self.clear()
    }
    pub(crate) fn cancel_request(&mut self) {
        self.pending = None;
        self.sensitive = None;
        self.app.take_if(|lease| lease.once);
    }
    pub(crate) fn clear(&mut self) {
        self.pending = None;
        self.app = None;
        self.sensitive = None;
    }
    pub(crate) fn preflight(
        &self,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
    ) -> Result<Preflight, Error> {
        self.trusted
            .as_ref()
            .and_then(|t| t.authority.evidence(owner, target, args))
            .map(|v| v.preflight)
            .ok_or(Error::NeedsUser)
    }
    fn fact(
        &self,
        owner: &Owner,
        target: &TargetId,
        session: &str,
        controller: &str,
        args: &Value,
    ) -> Result<(Pending, Preference), Error> {
        let t = self.trusted.as_ref().ok_or(Error::NeedsUser)?;
        let e = t
            .authority
            .evidence(owner, target, args)
            .filter(|v| v.permits(target))
            .ok_or(Error::NeedsUser)?;
        let scope = key(owner, &t.domain, &e.app);
        if self.last_key.as_ref().is_some_and(|k| *k != scope) {
            return Err(Error::NeedsUser);
        }
        let pref = t.preferences.get(&scope)?;
        Ok((
            Pending {
                id: String::new(),
                kind: Kind::App,
                owner: owner.clone(),
                session: session.into(),
                controller: controller.into(),
                target: target.clone(),
                app: e.app,
                domain: t.domain.clone(),
                action_type: args["action"]["type"]
                    .as_str()
                    .ok_or(Error::InvalidRequest)?
                    .into(),
                action_sha256: digest(args),
                risk: e.risk,
                authority_generation: e.authority_generation,
                policy_generation: e.policy_generation,
                version: pref.version,
            },
            pref,
        ))
    }
    pub(crate) fn request(
        &mut self,
        owner: &Owner,
        target: &TargetId,
        session: &str,
        c: &str,
        args: &Value,
    ) -> Result<Option<Pending>, Error> {
        let (mut f, _) = self.fact(owner, target, session, c, args)?;
        self.last_key = Some(key(owner, &f.domain, &f.app));
        if self.app.as_ref().is_some_and(|l| l.covers(&f)) {
            if f.risk == Risk::Routine || self.sensitive.as_ref().is_some_and(|l| l.covers(&f)) {
                return Ok(None);
            }
            f.kind = Kind::Sensitive;
        }
        if let Some(r) = &self.pending {
            f.id.clone_from(&r.fact.id);
            if r.fact == f
                && Instant::now() < r.expires
                && (r.signed.is_none()
                    || r.signed
                        .as_ref()
                        .is_some_and(|(_, d, _)| *d == Decision::Deny))
            {
                return Ok(Some(f));
            }
        }
        f.id = Uuid::new_v4().to_string();
        self.pending = Some(Request {
            fact: f.clone(),
            arguments: args.clone(),
            expires: Instant::now() + self.trusted.as_ref().unwrap().ttl,
            signed: None,
        });
        Ok(Some(f))
    }
    pub(crate) fn waiting_arguments(&self, id: &str) -> Option<&Value> {
        self.pending
            .as_ref()
            .filter(|r| r.fact.id == id && r.signed.is_none())
            .map(|r| &r.arguments)
    }
    pub(crate) fn query(&self, id: &str) -> Result<Option<Decision>, Error> {
        let r = self
            .pending
            .as_ref()
            .filter(|r| r.fact.id == id && (r.signed.is_some() || Instant::now() < r.expires))
            .ok_or(Error::NeedsUser)?;
        let f = &r.fact;
        let (now, _) = self.fact(&f.owner, &f.target, &f.session, &f.controller, &r.arguments)?;
        let version = r.signed.as_ref().map_or(f.version, |s| s.2);
        if now.version != version
            || now.app != f.app
            || now.risk != f.risk
            || now.authority_generation != f.authority_generation
            || now.policy_generation != f.policy_generation
        {
            return Err(Error::NeedsUser);
        }
        Ok(r.signed.as_ref().map(|s| s.1))
    }
    pub(crate) fn submit(
        &mut self,
        controller: &crate::Controller,
        id: &str,
        source: &str,
        observation_expires: Option<Instant>,
    ) -> Result<Decision, Error> {
        let c = controller.id();
        if !valid_label(source) {
            return Err(Error::Unauthorized);
        }
        let t = self.trusted.as_ref().ok_or(Error::NeedsUser)?;
        let r = self
            .pending
            .as_ref()
            .filter(|r| {
                r.fact.id == id
                    && r.fact.controller == c
                    && (r.signed.is_some() || Instant::now() < r.expires)
            })
            .ok_or(Error::NeedsUser)?;
        let f = r.fact.clone();
        let (now, _) = self.fact(&f.owner, &f.target, &f.session, c, &r.arguments)?;
        if let Some((old, choice, version)) = &r.signed {
            // Idempotent ack only; never remint an already spent lease.
            return if old == source
                && now.app == f.app
                && now.authority_generation == f.authority_generation
                && now.policy_generation == f.policy_generation
                && now.version == *version
                && now.risk == f.risk
            {
                Ok(*choice)
            } else {
                Err(Error::NeedsUser)
            };
        }
        if now.app != f.app
            || now.risk != f.risk
            || now.authority_generation != f.authority_generation
            || now.policy_generation != f.policy_generation
            || now.version != f.version
        {
            return Err(Error::NeedsUser);
        }
        let choice = t
            .authority
            .decision(&f, source)
            .ok_or(Error::Unauthorized)?;
        if f.kind == Kind::Sensitive && !matches!(choice, Decision::AllowOnce | Decision::Deny) {
            return Err(Error::Unauthorized);
        }
        if f.kind == Kind::Sensitive && !self.app.as_ref().is_some_and(|l| l.covers(&now)) {
            return Err(Error::NeedsUser);
        }
        let expires = observation_expires.map_or(r.expires, |end| end.min(r.expires));
        let change = match (f.kind, choice) {
            (Kind::App, Decision::AlwaysAllowApp) => Change::Remember(source),
            (Kind::App, Decision::Deny) => Change::Revoke,
            _ => Change::Check,
        };
        let mut result = Err(Error::NeedsUser);
        // C04 review: checking only before an owner lookup can persist an
        // expired decision after a delayed receipt or while SQLite is busy.
        t.authority
            .with_current(&f.owner, &f.target, &r.arguments, &mut |e| {
                if e.permits(&f.target)
                    && e.app == f.app
                    && e.risk == f.risk
                    && e.authority_generation == f.authority_generation
                    && e.policy_generation == f.policy_generation
                {
                    result = t.preferences.change(
                        &key(&f.owner, &f.domain, &f.app),
                        Some(f.version),
                        change,
                        || Instant::now() < expires && controller.admitted().is_ok(),
                    );
                }
            });
        let mut issued = f;
        issued.version = result.map_err(|reason| {
            if observation_expires.is_some_and(|end| Instant::now() >= end) {
                Error::StaleObservation
            } else {
                reason
            }
        })?;
        let active = controller.admitted().is_ok() && Instant::now() < expires;
        // A durable decision arrived on time. Delayed delivery of its commit
        // witness can outlive the current execution lease. Return its saved
        // receipt and require fresh admission before any execution.
        if !active && change == Change::Check {
            return Err(
                if observation_expires.is_some_and(|end| Instant::now() >= end) {
                    Error::StaleObservation
                } else {
                    Error::NeedsUser
                },
            );
        }
        let r = self.pending.as_mut().unwrap();
        if choice == Decision::Deny || !active {
            self.app = None;
            self.sensitive = None;
        } else {
            if issued.kind == Kind::App {
                self.require_owner = false;
            }
            let lease = Lease {
                fact: issued.clone(),
                expires: r.expires,
                source: source.into(),
                once: choice == Decision::AllowOnce,
            };
            match r.fact.kind {
                Kind::App => self.app = Some(lease),
                Kind::Sensitive => self.sensitive = Some(lease),
            }
        }
        r.signed = Some((source.into(), choice, issued.version));
        Ok(choice)
    }
    pub(crate) fn renew(
        &mut self,
        owner: &Owner,
        target: &TargetId,
        session: &str,
        c: &str,
        args: &Value,
    ) -> Result<(), Error> {
        if self.require_owner {
            return Err(Error::NeedsUser);
        }
        let (mut f, pref) = self.fact(owner, target, session, c, args)?;
        let source = pref.source.ok_or(Error::NeedsUser)?;
        if self.pending.as_ref().is_some_and(|r| {
            r.signed
                .as_ref()
                .is_some_and(|(_, d, _)| *d == Decision::Deny)
        }) {
            return Err(Error::NeedsUser);
        }
        f.id = Uuid::new_v4().to_string();
        self.last_key = Some(key(owner, &f.domain, &f.app));
        self.app = Some(Lease {
            fact: f,
            expires: Instant::now() + self.trusted.as_ref().unwrap().ttl,
            source,
            once: false,
        });
        Ok(())
    }
    pub(crate) fn revoke(
        &mut self,
        owner: &Owner,
        target: &TargetId,
        args: &Value,
    ) -> Result<(), Error> {
        self.retire_binding();
        if self.last_key.is_none() {
            let t = self.trusted.as_ref().ok_or(Error::NeedsUser)?;
            let e = t
                .authority
                .evidence(owner, target, args)
                .filter(|e| {
                    e.app.bundle == target.app
                        && identifier(&e.app.bundle)
                        && identifier(&e.app.signer)
                })
                .ok_or(Error::NeedsUser)?;
            self.last_key = Some(key(owner, &t.domain, &e.app));
        }
        let key = self.last_key.as_deref().ok_or(Error::NeedsUser)?;
        self.trusted
            .as_ref()
            .ok_or(Error::NeedsUser)?
            .preferences
            .change(key, None, Change::Revoke, || true)?;
        Ok(())
    }
    pub(crate) fn permit(
        &mut self,
        owner: &Owner,
        target: &TargetId,
        session: &str,
        c: &str,
        args: &Value,
        consume: bool,
    ) -> Result<Permit, Error> {
        let (f, _) = self.fact(owner, target, session, c, args)?;
        let app = self
            .app
            .as_ref()
            .filter(|l| l.covers(&f))
            .ok_or(Error::NeedsUser)?;
        let mut expires = app.expires;
        if f.risk != Risk::Routine {
            expires = expires.min(
                self.sensitive
                    .as_ref()
                    .filter(|l| l.covers(&f))
                    .ok_or(Error::NeedsUser)?
                    .expires,
            );
            if consume {
                self.sensitive = None;
            }
        }
        if consume && app.once {
            self.app = None;
        }
        Ok(Permit {
            fact: f,
            trusted: self.trusted.as_ref().unwrap().clone(),
            expires,
        })
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    app: AppIdentity,
    version: u64,
    authority: u64,
    policy: PolicyRevision,
}
pub(crate) struct Permit {
    fact: Pending,
    trusted: Trusted,
    expires: Instant,
}
impl std::fmt::Debug for Permit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Permit(<private>)")
    }
}
impl Permit {
    pub(crate) fn stamp(&self) -> Stamp {
        let f = &self.fact;
        Stamp {
            app: f.app.clone(),
            version: f.version,
            authority: f.authority_generation,
            policy: f.policy_generation,
        }
    }
    pub(crate) fn authority(&self) -> Arc<dyn Authority> {
        self.trusted.authority.clone()
    }
    fn at_current_version(&self, evidence: &Evidence, apply: &mut dyn FnMut()) {
        let f = &self.fact;
        if self.matches(evidence) {
            self.trusted.preferences.at_version(
                &key(&f.owner, &f.domain, &f.app),
                f.version,
                &mut || {
                    if Instant::now() < self.expires {
                        apply()
                    }
                },
            );
        }
    }
    pub(crate) fn commit(&self, args: &Value, apply: &mut dyn FnMut()) {
        let f = &self.fact;
        self.trusted
            .authority
            .with_current(&f.owner, &f.target, args, &mut |e| {
                self.at_current_version(e, apply)
            })
    }
    /// C05 reads may block in the adapter. Fence each external read separately
    /// and check the current grant again after it returns, before starting any
    /// subsequent pixel/effect read or exposing its result.
    pub(crate) fn read<T>(
        &self,
        controller: &crate::Controller,
        args: &Value,
        probe: impl FnOnce() -> T,
    ) -> Result<T, Error> {
        controller.admitted()?;
        let mut probe = Some(probe);
        let mut value = None;
        self.commit(args, &mut || {
            if controller.admitted().is_ok() {
                value = probe.take().map(|probe| probe());
            }
        });
        if !self.current(args) {
            return Err(Error::NeedsUser);
        }
        controller.admitted()?;
        value.ok_or(Error::NeedsUser)
    }
    pub(crate) fn enqueue(
        &self,
        reservation: &Reservation,
        args: &Value,
        apply: &mut dyn FnMut() -> Option<HostOperation>,
    ) {
        let f = &self.fact;
        self.trusted
            .authority
            .with_enqueue(reservation, &f.owner, &f.target, args, &mut |e| {
                let mut started = None;
                self.at_current_version(e, &mut || started = apply());
                started
            })
    }
    fn matches(&self, e: &Evidence) -> bool {
        let f = &self.fact;
        e.permits(&f.target)
            && e.app == f.app
            && e.risk == f.risk
            && e.authority_generation == f.authority_generation
            && e.policy_generation == f.policy_generation
    }
    pub(crate) fn current(&self, args: &Value) -> bool {
        let f = &self.fact;
        Instant::now() < self.expires
            && self
                .trusted
                .authority
                .evidence(&f.owner, &f.target, args)
                .is_some_and(|e| self.matches(&e))
            && self
                .trusted
                .preferences
                .get(&key(&f.owner, &f.domain, &f.app))
                .is_ok_and(|p| p.version == f.version)
            // The evidence lookup or preference database can itself block.
            && Instant::now() < self.expires
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    #[test]
    fn late_durable_decision_cannot_be_renewed_or_acknowledged_by_a_new_host() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("preferences");
        let preferences = Preferences::open(&path).unwrap();
        let observer = Connection::open(&path).unwrap();
        observer.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        let late = || {
            // The second connection can first see the fact *after* COMMIT.
            !observer
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pending_app_preferences)",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
        };
        assert_eq!(
            preferences.change("scope", Some(0), Change::Remember("old"), late),
            Err(Error::NeedsUser)
        );
        assert!(preferences.get("scope").unwrap().source.is_none());
        drop(preferences);
        let reopened = Preferences::open(&path).unwrap();
        assert!(reopened.get("scope").unwrap().source.is_none());
        reopened
            .change("scope", Some(0), Change::Remember("fresh"), || true)
            .unwrap();
        assert_eq!(
            reopened.get("scope").unwrap().source.as_deref(),
            Some("fresh")
        );
    }
    #[test]
    fn old_unsupervised_w27_preference_requires_a_new_decision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE app_preferences (scope TEXT PRIMARY KEY,version INTEGER NOT NULL,source TEXT);
            INSERT INTO app_preferences VALUES ('scope',7,'legacy')").unwrap();
        drop(db);
        let prefs = Preferences::open(&path).unwrap();
        let old = prefs.get("scope").unwrap();
        assert_eq!(old.version, 7);
        assert!(old.source.is_none());
        assert_eq!(
            prefs.change("scope", Some(7), Change::Remember("current"), || true),
            Ok(8)
        );
        assert_eq!(
            prefs.get("scope").unwrap().source.as_deref(),
            Some("current")
        );
    }
}
