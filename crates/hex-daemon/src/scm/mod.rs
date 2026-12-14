//! Native host entry points. An opaque repository scope shares memory,
//! never directory access. Each selection binds a local principal and generation.
use crate::{
    Error, Result,
    auth::{AuthGate, Op, Session, workspace},
    memory::WorkspaceScope,
    store::Store,
    upgrade::{data_root, private},
};
use hex_core::{LogicalTime, UuidV7, WorkspaceScopeId, scm_worktree::*};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use uuid::Uuid;
mod reclaim;
pub(crate) use reclaim::Reaper;
pub use reclaim::RenameObserver;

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
        ])
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(Error::Denied);
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|_| Error::Invalid)?
        .trim_end_matches('\n')
        .to_owned())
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
    state: Mutex<State>,
    reaper: Mutex<()>,
    pub(crate) admission: std::sync::RwLock<()>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            reaper: Mutex::new(()),
            admission: Default::default(),
            state: Mutex::new(State {
                retired: HashMap::new(),
                leases: WorktreeLeaseManager::new(uuid()),
                active: ActiveTurnGuard::new(),
            }),
        }
    }
}
pub struct Checkout {
    path: PathBuf,
    identity: String,
    generation: String,
    session_generation: u64,
    subject: Uuid,
    spec: WorktreeSpec,
}
impl Checkout {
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
        let mut state = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = state.active.release_turn(self.id, self.turn);
        if let Some(token) = self.lease.take() {
            let _ = state.leases.release(token);
        }
    }
}
impl<'a> Worktrees<'a> {
    fn state(&self) -> Result<MutexGuard<'_, State>> {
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
            path: path.into(),
            identity,
            generation,
            subject: self.session.subject(),
            session_generation,
            spec,
        })
    }
    fn verify(&self, c: &Checkout) -> Result<()> {
        self.local()?;
        if c.subject != self.session.subject()
            || self.gate.local_generation(self.session)? != c.session_generation
            || c.path.canonicalize()? != c.path
            || workspace::fingerprint(&c.path)? != c.identity
            || WorkspaceScope::resolve(Some(&c.path))?
                != WorkspaceScope::GitRepo(*c.spec.common_dir_id().digest().as_bytes())
        {
            return Err(Error::Denied);
        }
        let g = c.generation.clone();
        let dir = c.identity.clone();
        let id = c.spec.worktree_id().to_string();
        let managed = c.spec.kind() == CheckoutKind::ManagedWorktree;
        self.db.db.call(move |db| {
            if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_paths WHERE generation=?1 AND directory=?2)
                 AND CASE WHEN ?3 THEN (SELECT id FROM managed_worktrees WHERE directory=?2)=?4
                 ELSE NOT EXISTS(SELECT 1 FROM managed_worktrees WHERE directory=?2)
                  AND (SELECT id FROM shared_checkouts WHERE directory=?2)=?4 END",
                params![g, dir, managed, id],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Denied);
            }
            Ok(())
        })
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
    fn busy(&self, c: &Checkout) -> Result<bool> {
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
        let _exclusive = self
            .db
            .scm
            .admission
            .try_write()
            .map_err(|_| Error::Denied)?;
        let mut st = self.state()?;
        self.verify(c)?;
        let id = c.spec.worktree_id();
        st.active
            .check_git_mutation(id, c.spec.kind(), kind)
            .map_err(|_| Error::Denied)?;
        // The core guard enforces shared checkout policy. TurnStart and
        // GitMutate are distinct lease slots, so enforce the physical
        // checkout invariant for managed worktrees under the same lock.
        if kind.is_destructive() && (st.active.active_turn_count(id) > 0 || self.busy(c)?) {
            return Err(Error::Denied);
        }
        let common = st
            .leases
            .acquire(LeaseTarget::CommonDirWrite(c.spec.common_dir_id()))
            .map_err(|_| Error::Denied)?;
        let result = (|| {
            let mut staged = None;
            let slot = if let Some(check) = check {
                let mut plan = WorktreeStateMachine::new(c.spec.clone());
                plan.begin_quiesce().map_err(|_| Error::Denied)?;
                plan.tombstone_to_trash(
                    &check,
                    &st.active,
                    &st.leases,
                    LogicalTime::new(crate::upgrade::now()?),
                )
                .map_err(|_| Error::Denied)?;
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
                .map_err(|_| Error::Denied)?;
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
    pub(crate) fn inspect(&self, c: &Checkout) -> Result<(String, String, u32)> {
        self.verify(c)?;
        let head = git(&c.path, &["rev-parse", "HEAD"])?;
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
            branch(&c.path, name)?;
            let old = git(&c.path, &["rev-parse", "HEAD"])?;
            let old_branch = git(&c.path, &["symbolic-ref", "--short", "HEAD"])?;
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
    pub(crate) fn managed_metadata(
        &self,
        source: &Checkout,
        path: &Path,
    ) -> Result<Option<(String, String, String)>> {
        self.verify(source)?;
        let directory = workspace::fingerprint(path)?;
        let common = git(
            &source.path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let expected = Path::new(&common).canonicalize()?.join("worktrees");
        self.db.db.call(move |db| {
            let item = db
                .query_row(
                    "SELECT id,head,branch,admin FROM managed_worktrees WHERE directory=?",
                    [directory],
                    |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get::<_, String>(3)?)),
                )
                .optional()?;
            Ok(item.and_then(|(summary, admin)| {
                (Path::new(&admin).parent() == Some(expected.as_path())).then_some(summary)
            }))
        })
    }
    pub(crate) fn create_from(
        &self,
        source: &Checkout,
        path: &Path,
        name: &str,
        base: Option<&str>,
    ) -> Result<()> {
        self.mutate(source, GitMutationKind::CheckoutBranch, None, || {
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
                "HEAD".into()
            };
            let args = if exists {
                vec!["worktree", "add", "--", dst, name]
            } else {
                vec!["worktree", "add", "-b", name, "--", dst, &commit]
            };
            git(&source.path, &args)?;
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
pub use hooks::{Action, HookPlan, Invocation};
mod github;
pub use github::*;
