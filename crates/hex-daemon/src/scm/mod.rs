//! Native host entry points. An opaque repository scope shares memory,
//! never directory access. Each selection binds a local principal and generation.
use crate::{
    Error, Result,
    auth::{AuthGate, Op, Session, workspace},
    memory::WorkspaceScope,
    store::Store,
    upgrade::{data_root, private},
};
pub use hex_core::lock_hierarchy::{
    CheckoutMutex, CommonDirMutex, DeletionMutex, LOCK_LEVEL_CHECKOUT, LOCK_LEVEL_COMMON_DIR,
    LOCK_LEVEL_DELETION, LOCK_LEVEL_TURN_START, LOCK_LEVEL_WORKTREE_LEASE, LockOrderError,
    LockToken, OrderedMutex, OrderedRwLock, TurnStartMutex, WorktreeLeaseMutex,
};
use hex_core::{
    LogicalTime, UuidV7, WorkspaceScopeId, lock_hierarchy::OrderedMutexGuard, scm_worktree::*,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;
mod reclaim;
pub(crate) use reclaim::Reaper;
pub use reclaim::{RenameObserver, check_reclaim_status_clean};

pub(crate) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS managed_worktrees(
 id TEXT PRIMARY KEY, directory TEXT UNIQUE NOT NULL, admin TEXT NOT NULL,
 admin_identity TEXT NOT NULL,head TEXT NOT NULL,branch TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS shared_checkouts(
 directory TEXT PRIMARY KEY NOT NULL, id TEXT UNIQUE NOT NULL);
 CREATE TABLE IF NOT EXISTS worktree_trash(
 id TEXT PRIMARY KEY,trash_path TEXT UNIQUE NOT NULL, dev TEXT NOT NULL,ino TEXT NOT NULL,
 original TEXT NOT NULL,admin TEXT NOT NULL,archive TEXT NOT NULL,ready INTEGER NOT NULL DEFAULT 0);
 CREATE TABLE IF NOT EXISTS worktree_history(id TEXT PRIMARY KEY,tombstoned INTEGER NOT NULL,reaped INTEGER);")?;
    Ok(())
}
fn text(p: &Path) -> Result<&str> {
    p.to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or(Error::Invalid)
}
fn uuid() -> UuidV7 {
    let b = Uuid::now_v7().into_bytes();
    UuidV7::from_parts(
        u64::from_be_bytes([0, 0, b[0], b[1], b[2], b[3], b[4], b[5]]),
        u16::from_be_bytes([b[6] & 15, b[7]]),
        [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    )
}
fn command(path: &Path) -> Command {
    let mut cmd = Command::new("/usr/bin/git");
    cmd.env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .current_dir(path);
    cmd
}
fn switch_error(stderr: &[u8]) -> Error {
    let stderr = String::from_utf8_lossy(stderr);
    if stderr.contains("already used by worktree") || stderr.contains("already checked out at") {
        Error::Public(
            hex_protocol::ErrorCode::Conflict,
            "Branch is already checked out in another worktree.",
        )
    } else if stderr.contains("invalid reference") || stderr.contains("did not match any") {
        Error::Rpc(hex_protocol::ErrorCode::NotFound)
    } else {
        Error::Stale
    }
}

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = command(path);
    // hooksPath alone cannot suppress configuration-based hooks. Deny
    // mutations in their presence until an approved executor handles them.
    if matches!(args.first(), Some(&"switch" | &"worktree" | &"status"))
        && !args.starts_with(&["worktree", "list"])
    {
        let config = command(path)
            .args([
                "config",
                "--includes",
                "--get-regexp",
                "^(hook\\.|filter\\.|submodule\\..*\\.update)",
            ])
            .output()?;
        if config.status.code() != Some(1) || !config.stderr.is_empty() {
            return Err(Error::Denied);
        }
    }
    let out = cmd
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .output()?;
    if !out.status.success() {
        if args.first() == Some(&"switch") {
            return Err(switch_error(&out.stderr));
        }
        return Err(Error::Denied);
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|_| Error::Invalid)?
        .trim_end_matches('\n')
        .to_owned())
}
fn head_commit(path: &Path) -> Result<Option<String>> {
    let out = command(path)
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .output()?;
    if out.status.success() {
        return Ok(Some(
            String::from_utf8(out.stdout)
                .map_err(|_| Error::Invalid)?
                .trim()
                .into(),
        ));
    }
    let head = git(path, &["symbolic-ref", "HEAD"])?;
    if out.status.code() == Some(1)
        && git(path, &["for-each-ref", "--format=%(refname)", "--", &head])?.is_empty()
    {
        return Ok(None);
    }
    Err(Error::Denied)
}

fn git_run(path: &Path, args: &[&str]) -> Result<()> {
    let mut cmd = command(path);
    if matches!(args.first(), Some(&"switch" | &"worktree" | &"status"))
        && !args.starts_with(&["worktree", "list"])
    {
        let config = command(path)
            .args([
                "config",
                "--includes",
                "--get-regexp",
                "^(hook\\.|filter\\.|submodule\\..*\\.update)",
            ])
            .output()?;
        if config.status.code() != Some(1) || !config.stderr.is_empty() {
            return Err(Error::Denied);
        }
    }
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "credential.helper=",
    ])
    .args(args)
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    crate::platform::RunRef::launch(&mut cmd, true)
        .map_err(|_| Error::Denied)?
        .finish_hook(Duration::from_secs(30))
        .map_err(|_| Error::Denied)
}
fn branch(path: &Path, name: &str) -> Result<()> {
    if name.starts_with('-')
        || name.contains("@{")
        || git(path, &["check-ref-format", "--branch", name])? != name
    {
        return Err(Error::Invalid);
    }
    Ok(())
}
struct State {
    retired: HashMap<WorktreeId, WorktreeStateMachine>,
    leases: WorktreeLeaseManager,
    active: ActiveTurnGuard,
}
pub(crate) struct Registry {
    reaper: DeletionMutex<()>,
    common_dir: CommonDirMutex<()>,
    state: WorktreeLeaseMutex<State>,
    checkout: CheckoutMutex<()>,
    pub(crate) admission: std::sync::RwLock<()>,
    cat_file_pool: cat_file_pool::CatFileBatchPool,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            reaper: DeletionMutex::new(()),
            common_dir: CommonDirMutex::new(()),
            admission: Default::default(),
            state: WorktreeLeaseMutex::new(State {
                retired: HashMap::new(),
                leases: WorktreeLeaseManager::new(uuid()),
                active: ActiveTurnGuard::new(),
            }),
            checkout: CheckoutMutex::new(()),
            cat_file_pool: cat_file_pool::CatFileBatchPool::default(),
        }
    }
}
impl Registry {
    pub(crate) fn cat_file_pool(&self) -> &cat_file_pool::CatFileBatchPool {
        &self.cat_file_pool
    }
    pub(crate) fn acquire_leases(
        &self,
        targets: &[hex_core::scm_worktree::WorktreeLeaseTarget],
        include_checkout: bool,
    ) -> Result<lease_order::ScmLeaseGuard<'_>> {
        lease_order::acquire_multi_root_leases(self, targets, include_checkout)
    }
}
pub(crate) enum ManagedChild {
    Scoped(Box<Checkout>),
    // A picked linked checkout may create and list. Only a picked
    // primary conveys SCM access to the exact registered child.
    Metadata {
        id: String,
        head: String,
        branch: String,
    },
}
pub struct Checkout {
    parent: Option<(PathBuf, String)>,
    path: PathBuf,
    identity: String,
    generation: String,
    session_generation: u64,
    subject: Uuid,
    spec: WorktreeSpec,
}
impl Checkout {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn is_main_worktree(&self) -> Result<bool> {
        Ok(fs::symlink_metadata(self.path.join(".git"))?.is_dir())
    }

    pub fn spec(&self) -> &WorktreeSpec {
        &self.spec
    }
}
pub struct Worktrees<'a> {
    db: &'a Store,
    gate: &'a AuthGate,
    session: &'a Session,
}
impl Store {
    pub fn worktrees<'a>(&'a self, gate: &'a AuthGate, session: &'a Session) -> Worktrees<'a> {
        Worktrees {
            db: self,
            gate,
            session,
        }
    }
}
pub struct Active<'a> {
    registry: &'a Registry,
    id: WorktreeId,
    turn: hex_core::TurnId,
    lease: Option<LeaseToken>,
}
impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.registry.state.lock() {
            let _ = state.active.release_turn(self.id, self.turn);
            if let Some(token) = self.lease.take() {
                let _ = state.leases.release(token);
            }
        }
    }
}
impl<'a> Worktrees<'a> {
    fn state(&self) -> Result<OrderedMutexGuard<'_, LOCK_LEVEL_WORKTREE_LEASE, State>> {
        self.db.scm.state.try_lock().map_err(|_| Error::Denied)
    }
    fn local(&self) -> Result<()> {
        let id = self.session.subject();
        self.gate.consume(
            self.session,
            id,
            Op::Write,
            self.gate
                .issue(self.session, id, Op::Write, Duration::from_secs(1))?,
        )
    }
    pub fn select(&self, path: &Path) -> Result<Checkout> {
        self.lookup(path, None)
    }
    // Git enumeration is not a picker gesture. Only a previously granted
    // directory in this exact generation can be reopened by the wire.
    pub(crate) fn bound(&self, path: &Path, generation: &str) -> Result<Checkout> {
        self.lookup(path, Some(generation.to_owned()))
    }
    fn lookup(&self, path: &Path, expected: Option<String>) -> Result<Checkout> {
        let _admission = self
            .db
            .scm
            .admission
            .try_read()
            .map_err(|_| Error::Denied)?;
        self.local()?;
        if !path.is_absolute()
            || path.canonicalize()?.as_os_str() != path.as_os_str()
            || git(path, &["rev-parse", "--show-toplevel"])? != text(path)?
        {
            return Err(Error::Denied);
        }
        let session_generation = self.gate.local_generation(self.session)?;
        let selection = if expected.is_none() {
            Some(self.gate.select(self.session, text(path)?)?)
        } else {
            None
        };
        let id = hex_protocol::WorkspaceScopeId::new(
            WorkspaceScope::resolve(Some(path))?
                .id()
                .ok_or(Error::Denied)?,
        );
        let scope = WorkspaceScopeId::from_digest(
            id.as_str()
                .strip_prefix("git-")
                .ok_or(Error::Denied)?
                .parse()
                .map_err(|_| Error::Invalid)?,
        );
        let identity = workspace::fingerprint(path)?;
        let dir = identity.clone();
        let (generation, key, kind) = self.db.db.write(move |db| {
            if let Some(selection)=selection{selection.register(db)?;}
            if let Some(g)=expected && !workspace::selected(db,&id,&g,&dir)? {
                return Err(Error::Denied)
            }
            let key = db
                .query_row(
                    "SELECT id FROM managed_worktrees WHERE directory=?",
                    [&dir],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            // Persist the ID with the device, inode and canonical path.
            // A still-authorized handle can survive a writer reopen.
            let (key,kind)=match key {
                Some(key)=>(key,CheckoutKind::ManagedWorktree),
                None=>{
                    db.execute("INSERT INTO shared_checkouts VALUES(?,?) ON CONFLICT(directory) DO NOTHING",
                        [&dir,&WorktreeId::from_uuid(uuid()).to_string()])?;
                    (db.query_row("SELECT id FROM shared_checkouts WHERE directory=?",[dir],|r|r.get(0))?,CheckoutKind::SharedCheckout)
                }
            };
            Ok((workspace::generation(db, &id)?, key,kind))
        })?;
        let key = key.parse().map_err(|_| Error::Invalid)?;
        let spec = WorktreeSpec::new(
            key,
            scope,
            kind,
            git(path, &["symbolic-ref", "--short", "HEAD"])?,
            None,
        )
        .map_err(|_| Error::Invalid)?;
        Ok(Checkout {
            parent: None,
            path: path.into(),
            identity,
            generation,
            subject: self.session.subject(),
            session_generation,
            spec,
        })
    }
    pub(crate) fn verify(&self, c: &Checkout) -> Result<()> {
        self.local()?;
        if c.subject != self.session.subject()
            || self.gate.local_generation(self.session)? != c.session_generation
            || c.path.canonicalize().ok().as_ref() != Some(&c.path)
            || workspace::fingerprint(&c.path)? != c.identity
        {
            return Err(Error::Denied);
        }
        let scope = hex_protocol::WorkspaceScopeId::new(format!("git-{}", c.spec.common_dir_id()));
        let generation = c.generation.clone();
        let expected = WorkspaceScope::GitRepo(*c.spec.common_dir_id().digest().as_bytes());
        let directory = if let Some((parent, identity)) = &c.parent
            && !self.selected(c)?
        {
            if c.path.parent() != Some(self.managed_base()?.as_path())
                || parent.canonicalize().ok().as_ref() != Some(parent)
                || workspace::fingerprint(parent)? != *identity
                || WorkspaceScope::resolve(Some(parent))? != expected
                || !workspace::allowed(&parent.join(".git"))?
            {
                return Err(Error::Denied);
            }
            private(c.path.parent().ok_or(Error::Denied)?)?;
            identity.clone()
        } else {
            c.identity.clone()
        };
        let dir = c.identity.clone();
        let id = c.spec.worktree_id().to_string();
        let managed = c.spec.kind() == CheckoutKind::ManagedWorktree;
        let admin = self.db.db.call(move |db| {
            if !workspace::selected(db, &scope, &generation, &directory)? {
                return Err(Error::Denied);
            }
            if managed {
                let row = db.query_row(
                    "SELECT admin,admin_identity FROM managed_worktrees WHERE directory=? AND id=?",
                    params![dir,id],
                    |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)),
                ).optional()?.ok_or(Error::Denied)?;
                Ok(Some(row))
            } else {
                let shared: bool = db.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM managed_worktrees WHERE directory=?1)
                     AND EXISTS(SELECT 1 FROM shared_checkouts WHERE directory=?1 AND id=?2)",
                    params![dir, id],
                    |r| r.get(0),
                )?;
                if !shared {
                    return Err(Error::Denied);
                }
                Ok(None)
            }
        })?;
        if let Some((admin, identity)) = admin {
            let admin = PathBuf::from(admin);
            let common = admin.parent().and_then(Path::parent).ok_or(Error::Denied)?;
            let back = admin.join("gitdir");
            let marker = c.path.join(".git");
            if admin.parent() != Some(common.join("worktrees").as_path())
                || admin.canonicalize().ok().as_ref() != Some(&admin)
                || crate::memory::path_digest(common)? != c.spec.common_dir_id().digest()
                || workspace::fingerprint(&admin)? != identity
                || !workspace::allowed(common)?
                || !marker.symlink_metadata().is_ok_and(|m| m.is_file())
                || !back
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= 4096)
                || fs::read_to_string(back)?.trim_end_matches('\n') != text(&marker)?
                || git(&c.path, &["rev-parse", "--absolute-git-dir"])? != text(&admin)?
            {
                return Err(Error::Denied);
            }
        } else {
            let common = PathBuf::from(git(
                &c.path,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )?)
            .canonicalize()?;
            if !workspace::allowed(&common)? {
                return Err(Error::Denied);
            }
        }
        if WorkspaceScope::resolve(Some(&c.path))? != expected {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub fn list(&self, c: &Checkout) -> Result<Vec<PathBuf>> {
        self.verify(c)?;
        Ok(git(&c.path, &["worktree", "list", "--porcelain", "-z"])?
            .split('\0')
            .filter_map(|l| l.strip_prefix("worktree ").map(PathBuf::from))
            .collect())
    }
    pub fn turn(&self, c: &Checkout) -> Result<Active<'a>> {
        let _admission = self
            .db
            .scm
            .admission
            .try_read()
            .map_err(|_| Error::Denied)?;
        self.verify(c)?;
        let mut state = self.state()?;
        let id = c.spec.worktree_id();
        let turn = hex_core::TurnId::from_uuid(uuid());
        let lease = state
            .leases
            .acquire(LeaseTarget::Worktree {
                worktree_id: id,
                slot: WorktreeLeaseSlot::TurnStart,
                level: LeaseLevel::CheckoutRead,
            })
            .map_err(|_| Error::Denied)?;
        if state.active.register_turn(id, c.spec.kind(), turn).is_err() {
            let _ = state.leases.release(lease);
            return Err(Error::Denied);
        }
        Ok(Active {
            registry: &self.db.scm,
            id,
            turn,
            lease: Some(lease),
        })
    }
    pub(crate) fn busy(&self, c: &Checkout) -> Result<bool> {
        let dir = c.identity.clone();
        let scope = format!("git-{}", c.spec.common_dir_id());
        self.db.db.call(move |db| {
            let native: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions s JOIN turns t ON s.id=t.session_id
                 LEFT JOIN workspace_native n ON n.session=s.id
                 WHERE s.workspace_scope_id=? AND (n.directory IS NULL OR n.directory=?)
                 AND (t.status='running'
                   OR EXISTS(SELECT 1 FROM effects e WHERE e.turn_id=t.id AND e.status='OutcomeUnknown')
                   OR EXISTS(SELECT 1 FROM cleanup_barriers b WHERE b.session_id=s.id)
                   OR EXISTS(SELECT 1 FROM resume_checkpoints c WHERE c.turn=t.id AND c.operation='approval'
                             AND c.state IN ('review','queued'))))",
                params![scope,dir], |r| r.get(0),
            )?;
            if native || !db.table_exists(None,"wire_records")? { return Ok(native) }
            // Public wire sessions have a scope, never a path capability.
            // Conservatively protect the whole common directory for these.
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM wire_records r JOIN workspace_sessions s ON r.id=s.id
                 JOIN workspace_bindings b USING(generation)
                 WHERE b.scope=? AND r.kind='SessionSummary' AND json_extract(r.body,'$.is_running'))",
                [scope], |r|r.get(0),
            )?)
        })
    }
    // serialize preflight and lease acquisition. The core precheck tests
    // can_acquire(delete), so it must run BEFORE acquiring our own delete lease.
    fn mutate<T>(
        &self,
        c: &Checkout,
        kind: GitMutationKind,
        check: Option<ReclaimPrecheck>,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let conflict = || {
            if kind == GitMutationKind::CheckoutBranch {
                Error::Stale
            } else {
                Error::Denied
            }
        };
        let _exclusive = self.db.scm.admission.try_write().map_err(|_| conflict())?;
        let common_lock = self.db.scm.common_dir.try_lock().map_err(|_| conflict())?;
        let mut st = self
            .db
            .scm
            .state
            .lock_after(common_lock.token())
            .map_err(|_| conflict())?;
        self.verify(c)?;
        let id = c.spec.worktree_id();
        st.active
            .check_git_mutation(id, c.spec.kind(), kind)
            .map_err(|_| conflict())?;
        // The core guard enforces shared checkout policy. TurnStart and
        // GitMutate are distinct lease slots, so enforce the physical
        // checkout invariant for managed worktrees under the same lock.
        if kind.is_destructive() && (st.active.active_turn_count(id) > 0 || self.busy(c)?) {
            return Err(conflict());
        }
        let common = st
            .leases
            .acquire(LeaseTarget::CommonDirWrite(c.spec.common_dir_id()))
            .map_err(|_| conflict())?;
        let result = (|| {
            let mut staged = None;
            let slot = if let Some(check) = check {
                let mut plan = WorktreeStateMachine::new(c.spec.clone());
                plan.begin_quiesce().map_err(|_| conflict())?;
                plan.tombstone_to_trash(
                    &check,
                    &st.active,
                    &st.leases,
                    LogicalTime::new(crate::upgrade::now()?),
                )
                .map_err(|_| conflict())?;
                staged = Some(plan);
                WorktreeLeaseSlot::WorkspaceDelete
            } else {
                WorktreeLeaseSlot::GitMutate
            };
            let token = st
                .leases
                .acquire(LeaseTarget::Worktree {
                    worktree_id: id,
                    slot,
                    level: LeaseLevel::ExclusiveWrite,
                })
                .map_err(|_| conflict())?;
            let _checkout_lock = self
                .db
                .scm
                .checkout
                .lock_after(st.token())
                .map_err(|_| conflict())?;
            let result = f();
            if result.is_ok()
                && let Some(plan) = staged
            {
                st.retired.insert(id, plan);
            }
            st.leases.release(token).map_err(|_| Error::Stopped)?;
            result
        })();
        st.leases.release(common).map_err(|_| Error::Stopped)?;
        result
    }
    pub fn check_mutation(&self, c: &Checkout, kind: GitMutationKind) -> Result<()> {
        self.mutate(c, kind, None, || Ok(()))
    }
    pub(crate) fn inspect(&self, c: &Checkout) -> Result<(Option<String>, String, u32)> {
        self.verify(c)?;
        audit_wt_git_config(&c.path)?;
        let out = command(&c.path)
            .args(WT_HARDENED_ARGS)
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .output()?;
        let head = match out.status.code() {
            Some(0) => Some(
                String::from_utf8(out.stdout)
                    .map_err(|_| Error::Invalid)?
                    .trim()
                    .to_owned(),
            ),
            Some(1) if out.stderr.is_empty() => None,
            _ => return Err(Error::Denied),
        };
        let branch = git(&c.path, &["symbolic-ref", "--short", "HEAD"])?;
        let count = self.state()?.active.active_turn_count(c.spec.worktree_id());
        let scope = format!("git-{}", c.spec.common_dir_id());
        let dir = c.identity.clone();
        let runs:u32=self.db.db.call(move|db|Ok(db.query_row("SELECT
            (SELECT count(*) FROM turns t JOIN sessions s ON t.session_id=s.id LEFT JOIN workspace_native n ON n.session=s.id
             WHERE t.status='running' AND s.workspace_scope_id=?1 AND (n.directory IS NULL OR n.directory=?2))+
            (SELECT count(*) FROM wire_records r JOIN workspace_sessions ws ON r.id=ws.id JOIN workspace_bindings b USING(generation)
             WHERE b.scope=?1 AND r.kind='SessionSummary' AND json_extract(r.body,'$.is_running'))",params![scope,dir],|r|r.get(0))?))?;
        Ok((head, branch, runs.saturating_add(count as u32)))
    }
    pub fn switch(&self, c: &Checkout, name: &str) -> Result<()> {
        self.mutate(c, GitMutationKind::CheckoutBranch, None, || {
            let old = head_commit(&c.path)?.ok_or(Error::Public(
                hex_protocol::ErrorCode::ValidationFailed,
                "Create a first commit before switching branches.",
            ))?;
            branch(&c.path, name)?;
            let old_branch = git(&c.path, &["symbolic-ref", "--short", "HEAD"])?;
            if c.spec.kind() == CheckoutKind::ManagedWorktree {
                // Drift must fail before switch. Keep the conditional UPDATE
                // below as a second check across the external operation.
                let key = c.spec.worktree_id().to_string();
                let expected = (old.clone(), old_branch.clone());
                let current = self.db.db.call(move |db| {
                    Ok(db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM managed_worktrees
                         WHERE id=? AND head=? AND branch=?)",
                        params![key, expected.0, expected.1],
                        |r| r.get::<_, bool>(0),
                    )?)
                })?;
                if !current {
                    return Err(Error::Stale);
                }
            }
            git(&c.path, &["switch", "--no-guess", "--", name])?;
            if c.spec.kind() == CheckoutKind::ManagedWorktree {
                let id = c.spec.worktree_id().to_string();
                let head = git(&c.path, &["rev-parse", "HEAD"])?;
                let name = name.to_owned();
                self.db.db.write(move |db| {
                    let changed = db.execute(
                        "UPDATE managed_worktrees SET head=?,branch=?
                         WHERE id=? AND head=? AND branch=?",
                        params![head, name, id, old, old_branch],
                    )?;
                    if changed != 1 {
                        return Err(Error::OutcomeUnknown);
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })
    }
    pub fn create(&self, source: &Checkout, path: &Path, name: &str) -> Result<()> {
        self.create_from(source, path, name, None)
    }
    pub(crate) fn managed_base(&self) -> Result<PathBuf> {
        let data = data_root(&self.db.root).canonicalize()?;
        Ok(if data.ends_with(".hexagon/v2") {
            data.ancestors()
                .nth(2)
                .ok_or(Error::Denied)?
                .join(".hexagon-worktrees")
        } else {
            data.join("worktrees")
        })
    }

    // This is a private SCM handle, never a Selection. Neither creation
    // nor enumeration inserts a workspace_paths row. Look up the exact
    // registration before probing any unselected checkout with Git.
    pub(crate) fn managed_child(
        &self,
        source: &Checkout,
        path: &Path,
    ) -> Result<Option<ManagedChild>> {
        if path.parent() != Some(self.managed_base()?.as_path())
            || path.canonicalize()?.as_os_str() != path.as_os_str()
        {
            return Ok(None);
        }
        let identity = workspace::fingerprint(path)?;
        let directory = identity.clone();
        let item = self.db.db.call(move |db| {
            Ok(db
                .query_row(
                    "SELECT id,branch,admin,head FROM managed_worktrees WHERE directory=?",
                    [directory],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    },
                )
                .optional()?)
        })?;
        let Some((key, branch, admin, head)) = item else {
            return Ok(None);
        };
        self.verify(source)?;
        let common = Path::new(&admin)
            .parent()
            .and_then(Path::parent)
            .ok_or(Error::Denied)?;
        if Path::new(&admin).parent() != Some(common.join("worktrees").as_path())
            || crate::memory::path_digest(common)? != source.spec.common_dir_id().digest()
            || common.canonicalize()?.as_path() != common
            || !workspace::allowed(common)?
        {
            return Ok(None);
        }
        if source.parent.is_some()
            || source.spec.kind() != CheckoutKind::SharedCheckout
            || common != source.path.join(".git")
        {
            return Ok(Some(ManagedChild::Metadata {
                id: key,
                head,
                branch,
            }));
        }
        let checkout = Checkout {
            path: path.into(),
            identity,
            generation: source.generation.clone(),
            subject: source.subject,
            session_generation: source.session_generation,
            parent: Some((source.path.clone(), source.identity.clone())),
            spec: WorktreeSpec::new(
                key.parse().map_err(|_| Error::Invalid)?,
                source.spec.common_dir_id(),
                CheckoutKind::ManagedWorktree,
                branch,
                None,
            )
            .map_err(|_| Error::Invalid)?,
        };
        self.verify(&checkout)?;
        Ok(Some(ManagedChild::Scoped(Box::new(checkout))))
    }

    // Before executing a hook a separately picked checkout is mandatory,
    // even if a live primary binding suffices for read-only preview.
    pub(crate) fn selected(&self, c: &Checkout) -> Result<bool> {
        let scope = hex_protocol::WorkspaceScopeId::new(format!("git-{}", c.spec.common_dir_id()));
        let directory = c.identity.clone();
        let generation = c.generation.clone();
        self.db
            .db
            .call(move |db| workspace::selected(db, &scope, &generation, &directory))
    }
    pub(crate) fn create_from(
        &self,
        source: &Checkout,
        path: &Path,
        name: &str,
        base: Option<&str>,
    ) -> Result<()> {
        self.mutate(source, GitMutationKind::CheckoutBranch, None, || {
            if source.parent.is_some() && !self.selected(source)? {
                return Err(Error::Denied);
            }
            branch(&source.path, name)?;
            let parent = path.parent().ok_or(Error::Invalid)?;
            private(parent)?;
            if parent.canonicalize()? != parent
                || path.file_name().is_none()
                || path.try_exists()?
                || parent
                    .ancestors()
                    .any(|p| p.join(".git").symlink_metadata().is_ok())
            {
                return Err(Error::Denied);
            }
            let dst = text(path)?;
            let exists = git(
                &source.path,
                &["show-ref", "--verify", &format!("refs/heads/{name}")],
            )
            .is_ok();
            let commit = if let Some(base) = base {
                if base.starts_with('-')
                    || base.is_empty()
                    || !base
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
                {
                    return Err(Error::Invalid);
                }
                let oid = git(
                    &source.path,
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{base}^{{commit}}"),
                    ],
                )?;
                if exists
                    && git(
                        &source.path,
                        &["rev-parse", "--verify", &format!("refs/heads/{name}")],
                    )? != oid
                {
                    return Err(Error::Stale);
                }
                oid
            } else {
                if !exists && head_commit(&source.path)?.is_none() {
                    return Err(Error::Invalid);
                }
                "HEAD".into()
            };
            let args = if exists {
                vec!["worktree", "add", "--", dst, name]
            } else {
                vec!["worktree", "add", "-b", name, "--", dst, &commit]
            };
            git_run(&source.path, &args)?;
            let directory = workspace::fingerprint(path)?;
            let admin = git(path, &["rev-parse", "--absolute-git-dir"])?;
            let identity = workspace::fingerprint(Path::new(&admin))?;
            let head = git(path, &["rev-parse", "HEAD"])?;
            let name = name.to_owned();
            // Registration describes lifecycle only. A new directory
            // requires its own trusted picker selection for workspace I/O.
            self.db.db.write(move |db| {
                db.execute(
                    "INSERT INTO managed_worktrees VALUES(?,?,?,?,?,?)",
                    params![uuid().to_string(), directory, admin, identity, head, name],
                )?;
                Ok(())
            })
        })
    }
}
mod hooks;
pub(crate) use hooks::resolve_local_git_dirs;
pub use hooks::{
    Action, DEFAULT_HOOK_TIMEOUT_SECS, HookExecOutput, HookPlan, Invocation,
    MAX_HOOK_OUTPUT_TAIL_BYTES, MAX_HOOK_TIMEOUT_SECS, MIN_HOOK_TIMEOUT_SECS, SetupHookConfig,
    build_hook_env, load_repo_setup_config,
};
mod github;
pub(crate) use github::hosts_compatible;
pub use github::*;
pub mod pr_watch;
pub use pr_watch::{
    PrWatchBinding, PrWatchEvent, PrWatchWakeIntent, RegisterPrWatchRequest, WatchEventOutcome,
};
pub mod remote;
pub use remote::{
    MAX_REMOTE_URL_BYTES, REMOTE_RESOLVE_TIMEOUT, parse_git_remote_url, resolve_named_remote,
    resolve_origin_remote,
};
mod shadow_cache;
pub mod shadow_checkpoint;
pub(crate) mod shadow_diff;
mod shadow_git;
mod shadow_io;
mod shadow_rollback;
pub use shadow_checkpoint::{
    GC_THRESHOLD_BYTES, MAX_SHADOW_FILE_BYTES, MAX_TURN_REFS, ShadowCheckpointStore,
    ShadowPostTurnCapture, ShadowPreTurnCapture,
};
pub use shadow_diff::ParsedFileDiff;
pub mod branch_ops;
pub mod cat_file_pool;
pub mod lease_order;
mod stash_ops;
pub mod working_tree;
pub(crate) mod wt_guard;
pub(crate) use hooks::audit_wt_git_config;
pub use wt_guard::validate_wt_rel_path;

pub(crate) const WT_HARDENED_ARGS: [&str; 30] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.symlinks=false",
    "-c",
    "core.quotepath=false",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "protocol.fd.allow=never",
    "-c",
    "credential.helper=",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "tag.gpgSign=false",
    "-c",
    "core.pager=cat",
    "-c",
    "core.editor=true",
    "-c",
    "diff.external=",
];

pub(crate) struct GitOut {
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) success: bool,
    pub(crate) stdout_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHookScope {
    Commit,
    Push,
}

#[derive(Clone, Debug)]
pub struct VerifiedHookBundle {
    pub inventory: hex_core::autonomy_hooks::HookInventory,
    pub combined_digest: String,
    pub git_hooks: Vec<(String, Vec<u8>)>,
    pub custom_hooks: Vec<(String, Vec<u8>)>,
}

impl VerifiedHookBundle {
    #[must_use]
    pub fn has_hooks(&self) -> bool {
        !self.git_hooks.is_empty() || !self.custom_hooks.is_empty()
    }
}

pub(crate) fn reap_pgid(child: &mut std::process::Child, group: nix::unistd::Pid) {
    use nix::{
        errno::Errno,
        sys::signal::{Signal, killpg},
    };
    let _ = killpg(group, Signal::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
    let until = std::time::Instant::now() + Duration::from_millis(200);
    while killpg(group, None) != Err(Errno::ESRCH) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) struct GitExecSpec<'a> {
    pub(crate) repo: &'a Path,
    pub(crate) cfg: &'a [String],
    pub(crate) env: &'a std::collections::BTreeMap<String, String>,
    pub(crate) home: Option<&'a Path>,
    pub(crate) args: &'a [&'a str],
    pub(crate) stdin_payload: Option<&'a [u8]>,
    pub(crate) timeout: Duration,
    pub(crate) fallback_identity: bool,
}

pub(crate) fn run_git_bounded(
    repo: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<GitOut> {
    run_git_index(repo, args, stdin, timeout, None, None)
}

fn run_git_index(
    repo: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
    index: Option<&Path>,
    file: Option<fs::File>,
) -> Result<GitOut> {
    hooks::audit_wt_git_config(repo)?;
    let cfg: Vec<String> = WT_HARDENED_ARGS
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| pair[1].to_owned())
        .collect();
    let mut env = std::collections::BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
    env.insert("LC_ALL".to_owned(), "C".to_owned());
    let fallback_identity = matches!(args.first(), Some(&"commit" | &"stash" | &"commit-tree"));
    if let Some(path) = index {
        env.insert("GIT_INDEX_FILE".into(), text(path)?.to_owned());
    }
    run_git_with_file(
        &GitExecSpec {
            repo,
            cfg: &cfg,
            env: &env,
            home: None,
            args,
            stdin_payload: stdin,
            timeout,
            fallback_identity,
        },
        file,
    )
}

pub(crate) fn run_git_env_bounded(
    repo: &Path,
    cfg: &[String],
    env: &std::collections::BTreeMap<String, String>,
    home: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<GitOut> {
    hooks::audit_wt_git_config(repo)?;
    let fallback_identity = matches!(args.first(), Some(&"commit" | &"stash" | &"commit-tree"));
    run_git_exec(&GitExecSpec {
        repo,
        cfg,
        env,
        home: Some(home),
        args,
        stdin_payload: stdin,
        timeout,
        fallback_identity,
    })
}

pub(crate) fn run_git_exec(spec: &GitExecSpec<'_>) -> Result<GitOut> {
    run_git_with_file(spec, None)
}

fn run_git_with_file(spec: &GitExecSpec<'_>, file: Option<fs::File>) -> Result<GitOut> {
    let GitExecSpec {
        repo,
        cfg,
        env,
        home,
        args,
        stdin_payload,
        timeout,
        fallback_identity,
    } = *spec;
    use nix::{
        errno::Errno,
        poll::{PollFd, PollFlags, PollTimeout, poll},
        unistd::{Pid, getpgid},
    };
    use std::{
        io::{Read, Write},
        os::{fd::AsFd, unix::process::CommandExt},
        time::Instant,
    };

    let mut cmd = Command::new("/usr/bin/git");
    cmd.env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .current_dir(repo);
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(h) = home {
        cmd.env("HOME", h);
    }
    if fallback_identity {
        let has_name = command(repo)
            .args(["config", "--local", "--get", "user.name"])
            .output()
            .is_ok_and(|o| o.status.success() && !o.stdout.is_empty());
        let has_email = command(repo)
            .args(["config", "--local", "--get", "user.email"])
            .output()
            .is_ok_and(|o| o.status.success() && !o.stdout.is_empty());
        if !has_name {
            cmd.env("GIT_AUTHOR_NAME", "Hexagon")
                .env("GIT_COMMITTER_NAME", "Hexagon");
        }
        if !has_email {
            cmd.env("GIT_AUTHOR_EMAIL", "local@hexagon.local")
                .env("GIT_COMMITTER_EMAIL", "local@hexagon.local");
        }
    }
    for kv in cfg {
        cmd.arg("-c").arg(kv);
    }
    cmd.args(args)
        .stdin(if let Some(file) = file {
            Stdio::from(file)
        } else if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn()?;
    let group = Pid::from_raw(child.id() as i32);
    if group.as_raw() <= 1 || getpgid(Some(group)) != Ok(group) {
        reap_pgid(&mut child, group);
        return Err(Error::Denied);
    }
    if let Some(payload) = stdin_payload
        && let Some(mut pipe) = child.stdin.take()
        && pipe.write_all(payload).is_err()
    {
        reap_pgid(&mut child, group);
        return Err(Error::Io(std::io::Error::other("git stdin write failed")));
    }

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut stdout_truncated = false;
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 8192];
    const MAX_OUT: usize = 4 * 1024 * 1024;
    const MAX_ERR: usize = 64 * 1024;

    while out_pipe.is_some() || err_pipe.is_some() {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            reap_pgid(&mut child, group);
            return Err(Error::Timeout);
        }
        let ms = (rem.as_nanos().div_ceil(1_000_000).min(50) as u16).max(1);
        let ready = match (&out_pipe, &err_pipe) {
            (Some(o), Some(e)) => {
                let mut fds = [
                    PollFd::new(o.as_fd(), PollFlags::POLLIN),
                    PollFd::new(e.as_fd(), PollFlags::POLLIN),
                ];
                match poll(&mut fds, PollTimeout::from(ms)) {
                    Err(Errno::EINTR) | Ok(0) => continue,
                    Err(_) => break,
                    Ok(_) => (fds[0].revents(), fds[1].revents()),
                }
            }
            (Some(o), None) => {
                let mut fds = [PollFd::new(o.as_fd(), PollFlags::POLLIN)];
                match poll(&mut fds, PollTimeout::from(ms)) {
                    Err(Errno::EINTR) | Ok(0) => continue,
                    Err(_) => break,
                    Ok(_) => (fds[0].revents(), None),
                }
            }
            (None, Some(e)) => {
                let mut fds = [PollFd::new(e.as_fd(), PollFlags::POLLIN)];
                match poll(&mut fds, PollTimeout::from(ms)) {
                    Err(Errno::EINTR) | Ok(0) => continue,
                    Err(_) => break,
                    Ok(_) => (None, fds[0].revents()),
                }
            }
            (None, None) => break,
        };
        if let (Some(rev), Some(p)) = (ready.0, out_pipe.as_mut()) {
            if rev.contains(PollFlags::POLLIN) {
                match p.read(&mut buf) {
                    Ok(0) => out_pipe = None,
                    Ok(n) => {
                        let room = MAX_OUT.saturating_sub(stdout.len());
                        if n > room {
                            stdout_truncated = true;
                        }
                        stdout.extend_from_slice(&buf[..n.min(room)]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => out_pipe = None,
                }
            } else if rev.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)
            {
                out_pipe = None;
            }
        }
        if let (Some(rev), Some(p)) = (ready.1, err_pipe.as_mut()) {
            if rev.contains(PollFlags::POLLIN) {
                match p.read(&mut buf) {
                    Ok(0) => err_pipe = None,
                    Ok(n) => {
                        let room = MAX_ERR.saturating_sub(stderr.len());
                        stderr.extend_from_slice(&buf[..n.min(room)]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => err_pipe = None,
                }
            } else if rev.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)
            {
                err_pipe = None;
            }
        }
    }
    drop(out_pipe);
    drop(err_pipe);
    loop {
        if let Some(status) = child.try_wait()? {
            reap_pgid(&mut child, group);
            return Ok(GitOut {
                stdout,
                stderr,
                success: status.success(),
                stdout_truncated,
            });
        }
        if Instant::now() >= deadline {
            reap_pgid(&mut child, group);
            return Err(Error::Timeout);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn scan_git_hooks(
    repo: &Path,
    common_dir: &Path,
    scope: GitHookScope,
) -> Result<VerifiedHookBundle> {
    use hex_core::{
        autonomy_hooks::{
            FileIdentity, HookGateDecision, HookInventory, HookKind, HookSnapshot, PushHookGate,
        },
        sha256,
    };
    use std::{io::Read, os::unix::fs::OpenOptionsExt};

    let audited = hooks::audit_wt_git_config(repo)?;
    if audited.common_dir != common_dir {
        return Err(Error::Denied);
    }
    let mut dirs = audited.hook_dirs;
    let names: &[(&str, HookKind)] = match scope {
        GitHookScope::Commit => &[
            ("pre-commit", HookKind::CustomConfigHook),
            ("commit-msg", HookKind::CustomConfigHook),
        ],
        GitHookScope::Push => &[
            ("pre-push", HookKind::PrePush),
            ("reference-transaction", HookKind::ReferenceTransaction),
        ],
    };
    let snap_file = |p: &Path,
                     kind: HookKind,
                     label: String|
     -> Result<Option<(HookSnapshot, Vec<u8>, bool)>> {
        let meta = match p.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() || p.canonicalize()? != p {
            return Err(Error::Denied);
        }
        let file = fs::File::options()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(p)?;
        let opened = file.metadata()?;
        if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) || !opened.is_file() {
            return Err(Error::Denied);
        }
        let mut bytes = Vec::new();
        file.take(1_048_577).read_to_end(&mut bytes)?;
        if bytes.len() > 1_048_576 {
            return Err(Error::Invalid);
        }
        let exec = (opened.mode() & 0o111) != 0;
        Ok(Some((
            HookSnapshot {
                kind,
                relative_label: label,
                identity: FileIdentity {
                    device_id: meta.dev(),
                    inode: meta.ino(),
                    sha256: sha256(&bytes),
                },
                preview_summary: String::new(),
            },
            bytes,
            exec,
        )))
    };
    let (mut snapshots, mut git_hooks) = (Vec::new(), Vec::new());
    dirs.sort();
    dirs.dedup();
    for (idx, dir) in dirs.iter().enumerate() {
        match dir.symlink_metadata() {
            Ok(m) if m.is_dir() && dir.canonicalize()? == *dir => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => return Err(Error::Denied),
        }
        for &(name, kind) in names {
            if let Some((snap, bytes, exec)) =
                snap_file(&dir.join(name), kind, format!("{idx}/{name}"))?
                && exec
            {
                snapshots.push(snap);
                if !git_hooks.iter().any(|(n, _)| n == name) {
                    git_hooks.push((name.to_owned(), bytes));
                }
            }
        }
    }
    let inventory = HookInventory::new(snapshots).map_err(|_| Error::Denied)?;
    let combined_digest = match PushHookGate::evaluate_inventory(&inventory, true) {
        HookGateDecision::PendingHumanApproval { combined_digest } => combined_digest.to_hex(),
        HookGateDecision::RunWithHooksDisabled { .. } => "none".to_owned(),
    };
    Ok(VerifiedHookBundle {
        inventory,
        combined_digest,
        git_hooks,
        custom_hooks: Vec::new(),
    })
}

pub(crate) fn sanitize_source_text(
    redactor: &hex_core::SecretRedactor,
    raw: &str,
    max_len: usize,
) -> String {
    let safe = if redactor.inspect(raw).is_ok() {
        raw.to_owned()
    } else {
        redactor.redact_for_diagnostic(raw)
    };
    safe.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .take(max_len)
        .collect()
}

pub(crate) fn parse_commit_records(raw: &[u8]) -> Result<Vec<hex_protocol::GitCommitEntry>> {
    let red = hex_core::SecretRedactor::new();
    let mut out = Vec::new();
    for rec in String::from_utf8_lossy(raw).split('\x1e') {
        let p: Vec<&str> = rec.trim_matches(['\n', '\r']).split('\x1f').collect();
        if p.len() < 6 || p[0].is_empty() {
            continue;
        }
        let secs = p[4].parse::<u64>().unwrap_or(0);
        out.push(hex_protocol::GitCommitEntry {
            oid: p[0].to_owned(),
            short_oid: p[1].to_owned(),
            subject: sanitize_source_text(&red, p[2], 4_000),
            author_name: sanitize_source_text(&red, p[3], 256),
            committed_at_ms: hex_protocol::SafeU64::new(secs.saturating_mul(1_000))
                .map_err(|_| Error::Invalid)?,
            parent_oids: p[5].split_whitespace().map(str::to_owned).collect(),
        });
    }
    Ok(out)
}

pub(crate) fn build_deterministic_commit_draft(
    status: &hex_protocol::GitWorkingStatus,
    generated_at_ms: hex_protocol::SafeU64,
) -> hex_protocol::GitCommitDraft {
    let staged: Vec<&hex_protocol::GitStatusEntry> = status
        .entries
        .iter()
        .filter(|e| e.staged.is_some())
        .collect();
    let mut by_dir: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for e in &staged {
        let group = e
            .rel_path
            .split_once('/')
            .map_or("root", |(d, _)| d)
            .to_owned();
        by_dir.entry(group).or_default().push(e.rel_path.clone());
    }
    let clusters = by_dir
        .into_iter()
        .take(16)
        .map(|(label, rel_paths)| hex_protocol::GitCommitHunkCluster {
            rationale: format!("{} staged file(s) under {label}", rel_paths.len()),
            label,
            rel_paths,
        })
        .collect();
    let subject = match staged.len() {
        0 => "chore: working tree clean".to_owned(),
        1 => format!("chore: update {}", staged[0].rel_path),
        n => format!("chore: update {n} staged files"),
    };
    let body_raw = staged
        .iter()
        .take(20)
        .map(|e| format!("- {}", e.rel_path))
        .collect::<Vec<_>>()
        .join("\n");
    let red = hex_core::SecretRedactor::new();
    hex_protocol::GitCommitDraft {
        workspace_scope_id: status.workspace_scope_id.clone(),
        subject: sanitize_source_text(&red, &subject, 256),
        body: sanitize_source_text(&red, &body_raw, 4_096),
        clusters,
        diagnostics_passed: true,
        generated_at_ms,
    }
}

pub(crate) fn synth_untracked_diff(
    repo: &Path,
    rel_path: &str,
) -> Result<hex_protocol::DiffFileEntry> {
    let bytes = wt_guard::read_rel_file_nofollow_bounded(
        repo,
        rel_path,
        cat_file_pool::MAX_CAT_FILE_BLOB_BYTES,
    )?;
    let digest = Some(hex_protocol::Sha256Hex::new(
        hex_core::sha256(&bytes).to_hex(),
    ));
    if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
        return Ok(hex_protocol::DiffFileEntry {
            relative_path: rel_path.to_owned(),
            added_lines: 0,
            removed_lines: 0,
            binary: true,
            hunks: Vec::new(),
            current_sha256: digest,
        });
    }
    let lines: Vec<hex_protocol::DiffLine> = String::from_utf8_lossy(&bytes)
        .lines()
        .enumerate()
        .map(|(i, l)| hex_protocol::DiffLine {
            kind: hex_protocol::DiffLineKind::Added,
            old_line: None,
            new_line: Some((i + 1) as u32),
            text: l.to_owned(),
        })
        .collect();
    let n = lines.len() as u32;
    let hunks = if n > 0 {
        vec![hex_protocol::DiffHunk {
            hunk_id: format!("wt:{rel_path}:0"),
            header: format!("@@ -0,0 +1,{n} @@"),
            lines,
        }]
    } else {
        Vec::new()
    };
    Ok(hex_protocol::DiffFileEntry {
        relative_path: rel_path.to_owned(),
        added_lines: n,
        removed_lines: 0,
        binary: false,
        hunks,
        current_sha256: digest,
    })
}

pub(crate) fn poll_read_fd(
    stdout: &mut std::process::ChildStdout,
    buf: &mut Vec<u8>,
    dl: std::time::Instant,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<usize> {
    use nix::{
        errno::Errno,
        poll::{PollFd, PollFlags, PollTimeout, poll},
    };
    use std::{io::Read, os::fd::AsFd, sync::atomic::Ordering, time::Instant};
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(Error::Stopped);
        }
        let rem = dl.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(Error::Timeout);
        }
        let ms = (rem.as_nanos().div_ceil(1_000_000).min(50) as u16).max(1);
        let mut fds = [PollFd::new(stdout.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(ms)) {
            Err(Errno::EINTR) | Ok(0) => continue,
            Err(_) => return Err(Error::Io(std::io::Error::other("poll failed"))),
            Ok(_) => {}
        }
        let rev = fds[0].revents().ok_or(Error::Eof)?;
        if rev.contains(PollFlags::POLLIN) {
            let mut tmp = [0u8; 8192];
            match stdout.read(&mut tmp) {
                Ok(0) => return Err(Error::Eof),
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    return Ok(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        if rev.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL) {
            return Err(Error::Eof);
        }
    }
}

pub(crate) fn parse_porcelain_entry<'a>(
    rec: &str,
    iter: &mut impl Iterator<Item = &'a [u8]>,
) -> Option<hex_protocol::GitStatusEntry> {
    use hex_protocol::{GitFileStatusKind as K, GitStatusEntry};
    let map = |ch| match ch {
        'M' => Some(K::Modified),
        'A' => Some(K::Added),
        'D' => Some(K::Deleted),
        'R' => Some(K::Renamed),
        'C' => Some(K::Copied),
        'T' => Some(K::TypeChanged),
        'U' => Some(K::Unmerged),
        _ => None,
    };
    let xy_entry = |xy: &str, rel: &str, orig: Option<String>| {
        let mut c = xy.chars();
        GitStatusEntry {
            rel_path: rel.to_owned(),
            orig_rel_path: orig,
            staged: c.next().and_then(map),
            unstaged: c.next().and_then(map),
            untracked: false,
        }
    };
    if let Some(rel) = rec.strip_prefix("? ") {
        return Some(GitStatusEntry {
            rel_path: rel.to_owned(),
            orig_rel_path: None,
            staged: None,
            unstaged: Some(K::Untracked),
            untracked: true,
        });
    }
    if let Some(rest) = rec.strip_prefix("1 ") {
        let mut f = rest.splitn(8, ' ');
        return Some(xy_entry(f.next()?, f.nth(6)?, None));
    }
    if let Some(rest) = rec.strip_prefix("2 ") {
        let mut f = rest.splitn(9, ' ');
        let (xy, rel) = (f.next()?, f.nth(7)?);
        let orig = iter.next().map(|b| String::from_utf8_lossy(b).into_owned());
        return Some(xy_entry(xy, rel, orig));
    }
    let rel = rec.strip_prefix("u ")?.splitn(10, ' ').nth(9)?;
    Some(GitStatusEntry {
        rel_path: rel.to_owned(),
        orig_rel_path: None,
        staged: Some(K::Unmerged),
        unstaged: Some(K::Unmerged),
        untracked: false,
    })
}

pub(crate) fn bound_diff_entry(entry: &mut hex_protocol::DiffFileEntry, max_bytes: usize) -> bool {
    let fits =
        |e: &hex_protocol::DiffFileEntry| serde_json::to_vec(e).is_ok_and(|v| v.len() <= max_bytes);
    if fits(entry) {
        return false;
    }
    let (mut lo, mut hi) = (0usize, entry.hunks.len());
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let probe = hex_protocol::DiffFileEntry {
            relative_path: entry.relative_path.clone(),
            added_lines: entry.added_lines,
            removed_lines: entry.removed_lines,
            binary: entry.binary,
            hunks: entry.hunks[..mid].to_vec(),
            current_sha256: entry.current_sha256.clone(),
        };
        if fits(&probe) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo < entry.hunks.len() {
        let mut partial = entry.hunks[lo].clone();
        entry.hunks.truncate(lo);
        let (mut l_lo, mut l_hi) = (0usize, partial.lines.len());
        while l_lo < l_hi {
            let mid = l_lo + (l_hi - l_lo).div_ceil(2);
            let mut probe = entry.clone();
            let mut hunk = partial.clone();
            hunk.lines.truncate(mid);
            probe.hunks.push(hunk);
            if fits(&probe) {
                l_lo = mid;
            } else {
                l_hi = mid - 1;
            }
        }
        if l_lo > 0 {
            partial.lines.truncate(l_lo);
            entry.hunks.push(partial);
        }
    }
    true
}

pub(crate) fn read_pipe_line(
    stdout: &mut std::process::ChildStdout,
    buf: &mut Vec<u8>,
    pos: &mut usize,
    max_len: usize,
    dl: std::time::Instant,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String> {
    let mut line = Vec::with_capacity(128);
    loop {
        let avail = &buf[*pos..];
        if let Some(i) = avail.iter().position(|&b| b == b'\n') {
            if line.len() + i > max_len {
                return Err(Error::Invalid);
            }
            line.extend_from_slice(&avail[..i]);
            *pos += i + 1;
            return String::from_utf8(line).map_err(|_| Error::Invalid);
        }
        if line.len() + avail.len() > max_len {
            return Err(Error::Invalid);
        }
        line.extend_from_slice(avail);
        *pos = buf.len();
        buf.clear();
        *pos = 0;
        poll_read_fd(stdout, buf, dl, cancel)?;
    }
}

pub(crate) fn read_pipe_exact(
    stdout: &mut std::process::ChildStdout,
    buf: &mut Vec<u8>,
    pos: &mut usize,
    len: usize,
    dl: std::time::Instant,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let avail = &buf[*pos..];
        if avail.is_empty() {
            buf.clear();
            *pos = 0;
            poll_read_fd(stdout, buf, dl, cancel)?;
        } else {
            let n = avail.len().min(len - out.len());
            out.extend_from_slice(&avail[..n]);
            *pos += n;
        }
    }
    Ok(out)
}

pub(crate) fn detect_repo_state(gd: &Path, detached: bool) -> hex_protocol::GitRepoState {
    use hex_protocol::GitRepoState as S;
    if gd.join("MERGE_HEAD").exists() {
        S::Merging
    } else if gd.join("rebase-merge").exists() || gd.join("rebase-apply").exists() {
        S::Rebasing
    } else if gd.join("CHERRY_PICK_HEAD").exists() {
        S::CherryPicking
    } else if detached {
        S::Detached
    } else {
        S::Clean
    }
}

pub(crate) fn parse_stash_records(raw: &[u8]) -> Result<Vec<hex_protocol::GitStashEntry>> {
    let red = hex_core::SecretRedactor::new();
    let mut stashes = Vec::new();
    for rec in String::from_utf8_lossy(raw).split('\x1e') {
        let p: Vec<&str> = rec.trim_matches(['\n', '\r']).split('\x1f').collect();
        let idx = p
            .first()
            .and_then(|s| s.strip_prefix("stash@{"))
            .and_then(|s| s.strip_suffix('}'))
            .and_then(|n| n.parse::<u32>().ok());
        let (Some(idx), true) = (idx, p.len() >= 3) else {
            continue;
        };
        let br = p[1]
            .strip_prefix("WIP on ")
            .or_else(|| p[1].strip_prefix("On "))
            .and_then(|s| s.split(':').next())
            .map(str::to_owned);
        let ms = p[2].parse::<u64>().unwrap_or(0).saturating_mul(1_000);
        stashes.push(hex_protocol::GitStashEntry {
            index: idx,
            stash_ref: format!("stash@{{{idx}}}"),
            message: sanitize_source_text(&red, p[1], 1_024),
            branch: br,
            created_at_ms: hex_protocol::SafeU64::new(ms).map_err(|_| Error::Invalid)?,
        });
    }
    Ok(stashes)
}

pub(crate) fn spawn_cat_file_child(
    common_dir: &Path,
    flag: &str,
) -> Result<(
    std::process::Child,
    nix::unistd::Pid,
    std::process::ChildStdin,
    std::process::ChildStdout,
)> {
    use nix::unistd::{Pid, getpgid};
    use std::os::unix::process::CommandExt;
    const ENV: [(&str, &str); 5] = [
        ("PATH", "/usr/bin:/bin"),
        ("LC_ALL", "C"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_TERMINAL_PROMPT", "0"),
    ];
    let mut cmd = Command::new("/usr/bin/git");
    cmd.env_clear()
        .envs(ENV)
        .args(WT_HARDENED_ARGS)
        .arg("--git-dir")
        .arg(common_dir)
        .args(["cat-file", flag])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = cmd.spawn()?;
    let group = Pid::from_raw(child.id() as i32);
    if group.as_raw() <= 1 || getpgid(Some(group)) != Ok(group) {
        reap_pgid(&mut child, group);
        return Err(Error::Denied);
    }
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        reap_pgid(&mut child, group);
        return Err(Error::Invalid);
    };
    Ok((child, group, stdin, stdout))
}

pub(crate) fn open_dir_nofollow(path: &Path) -> Result<fs::File> {
    use nix::{
        fcntl::{OFlag, openat},
        sys::stat::Mode,
    };
    let fl = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut dir = fs::File::open("/")?;
    for part in path.strip_prefix("/").map_err(|_| Error::Denied)?.iter() {
        let name = part.to_str().ok_or(Error::Denied)?;
        dir = fs::File::from(openat(&dir, name, fl, Mode::empty()).map_err(|_| Error::Denied)?);
    }
    Ok(dir)
}

pub(crate) fn resolve_git_dir(repo: &Path) -> Result<PathBuf> {
    let out = run_git_bounded(
        repo,
        &["rev-parse", "--absolute-git-dir"],
        None,
        Duration::from_secs(15),
    )?;
    if !out.success {
        return Err(Error::Denied);
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

pub(crate) fn git_nul_list(repo: &Path, prefix: &[&str], paths: &[String]) -> Result<Vec<String>> {
    let mut args = prefix.to_vec();
    args.extend(paths.iter().map(String::as_str));
    let out = run_git_bounded(repo, &args, None, Duration::from_secs(15))?;
    if !out.success || out.stdout_truncated {
        return Err(Error::Denied);
    }
    Ok(out
        .stdout
        .split(|&x| x == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

pub(crate) fn exec_git_mutation(
    repo: &Path,
    scope_id: hex_protocol::WorkspaceScopeId,
    shield: &hex_core::PrivacyShield,
    c: hex_protocol::CommandRequest,
    hooks: Option<&VerifiedHookBundle>,
    busy: bool,
    now_ms: hex_protocol::SafeU64,
) -> Result<hex_protocol::CommandResponse> {
    use hex_protocol::{CommandRequest as C, CommandResponse as A};
    Ok(match c {
        C::StageGitPaths { rel_paths, .. } => A::GitPathsStaged {
            workspace_scope_id: scope_id,
            affected_paths: working_tree::stage_paths(repo, &rel_paths, shield)?,
        },
        C::UnstageGitPaths { rel_paths, .. } => A::GitPathsUnstaged {
            workspace_scope_id: scope_id,
            affected_paths: working_tree::unstage_paths(repo, &rel_paths, shield)?,
        },
        C::ApplyGitHunkIndex {
            rel_path,
            hunk_patch,
            reverse,
            expected_file_sha256,
            ..
        } => {
            let new_file_sha256 = working_tree::apply_hunk_index(
                repo,
                &rel_path,
                &hunk_patch,
                reverse,
                &expected_file_sha256,
                shield,
            )?;
            A::GitHunkIndexApplied {
                workspace_scope_id: scope_id,
                rel_path,
                reverse,
                new_file_sha256,
            }
        }
        C::DiscardGitWorkingPaths {
            rel_paths,
            include_untracked,
            ..
        } => A::GitWorkingPathsDiscarded {
            workspace_scope_id: scope_id,
            discarded_paths: working_tree::discard_working_paths(
                repo,
                &rel_paths,
                include_untracked,
                shield,
            )?,
        },
        C::CreateGitCommit {
            message,
            amend,
            skip_hooks,
            ..
        } => A::GitCommitCreated {
            workspace_scope_id: scope_id,
            commit: working_tree::create_commit(repo, &message, amend, skip_hooks, hooks, shield)?,
        },
        C::RunGitStashOp { stash_op, .. } => {
            let (stash_ref, remaining_count) = branch_ops::run_stash_op(repo, &stash_op, shield)?;
            A::GitStashOpCompleted {
                workspace_scope_id: scope_id,
                stash_ref,
                remaining_count,
            }
        }
        C::RunGitSyncOp { sync_op, .. } => A::GitSyncOpCompleted {
            workspace_scope_id: scope_id,
            sync_op,
            summary: working_tree::run_sync_op(repo, sync_op, hooks)?,
            completed_at_ms: now_ms,
        },
        C::SwitchGitBranch {
            branch_name,
            stash_dirty,
            ..
        } => A::GitBranchSwitched {
            result: branch_ops::switch_branch(
                repo,
                scope_id,
                &branch_name,
                stash_dirty,
                shield,
                busy,
                false,
            )?,
        },
        C::CreateGitBranch {
            branch_name,
            start_point,
            checkout,
            ..
        } => A::GitBranchCreated {
            workspace_scope_id: scope_id,
            branch: branch_ops::create_branch(
                repo,
                &branch_name,
                start_point.as_deref(),
                checkout,
                busy,
            )?,
            checked_out: checkout,
        },
        _ => return Err(Error::Invalid),
    })
}

pub(crate) fn run_git_staged_hooks(
    repo: &Path,
    bundle: &VerifiedHookBundle,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<GitOut> {
    use std::{
        io::Write,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    let staged = tempfile::Builder::new()
        .prefix("hex-wt-hooks-")
        .tempdir_in("/tmp")?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o700))?;
    let mut cfg: Vec<String> = WT_HARDENED_ARGS
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|pair| pair[1] != "core.hooksPath=/dev/null")
        .map(|pair| pair[1].to_owned())
        .collect();
    if bundle.git_hooks.is_empty() {
        cfg.push("core.hooksPath=/dev/null".to_owned());
    } else {
        for (name, bytes) in &bundle.git_hooks {
            let target = staged.path().join(name);
            let mut f = fs::File::options()
                .create_new(true)
                .write(true)
                .custom_flags(nix::libc::O_NOFOLLOW)
                .open(&target)?;
            f.write_all(bytes)?;
            drop(f);
            fs::set_permissions(&target, fs::Permissions::from_mode(0o500))?;
        }
        cfg.push(format!(
            "core.hooksPath={}",
            staged.path().to_str().ok_or(Error::Invalid)?
        ));
    }
    for (idx, (key, bytes)) in bundle.custom_hooks.iter().enumerate() {
        let target = staged.path().join(format!("custom_{idx}"));
        let mut f = fs::File::options()
            .create_new(true)
            .write(true)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(&target)?;
        f.write_all(bytes)?;
        drop(f);
        fs::set_permissions(&target, fs::Permissions::from_mode(0o500))?;
        cfg.push(format!("{key}={}", target.to_str().ok_or(Error::Invalid)?));
    }
    let home = tempfile::Builder::new()
        .prefix("hex-wt-home-")
        .tempdir_in("/tmp")?;
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700))?;
    let env = build_hook_env(
        &[("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")],
        &[],
    )?;
    run_git_env_bounded(repo, &cfg, &env, home.path(), args, stdin, timeout)
}
