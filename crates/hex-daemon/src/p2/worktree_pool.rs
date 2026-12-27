pub use super::cow_seed::seed_dependencies;
use crate::{
    Error, Result,
    scm::{self, lease_order::resolve_git_roots},
    store::Store,
};
use hex_core::{
    LeaseLevel, LeaseTarget, PoolCleanCheck, PoolReturn, ReclaimPrecheck, WorkspaceScopeId,
    WorktreeId, WorktreeLeaseManager, WorktreeLeaseSlot, WorktreePoolStateMachine,
    scm_worktree::WorktreeLeaseTarget,
};
use rusqlite::{Connection, params};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

struct Slot {
    root: PathBuf,
    admin: PathBuf,
    target: WorktreeLeaseTarget,
    fingerprint: String,
}
impl Slot {
    fn matches(&self) -> Result<bool> {
        // Re-read the exact admin and common directory pointers as in SCM config audit.
        super::directory(&self.root)?;
        let (admin, common) = scm::resolve_local_git_dirs(&self.root, false)?;
        Ok(admin == self.admin
            && common == Path::new(&self.target.canonical_common_dir)
            && self.root == Path::new(&self.target.canonical_worktree)
            && fingerprint(&self.root, &self.admin)? == self.fingerprint)
    }

    fn transition(&self, db: &Connection, from: &str, to: &str, id: WorktreeId) -> Result<()> {
        let changed=db.execute(
            "UPDATE worktree_pool_slots SET state=?1,
             leased_worktree_id=CASE WHEN ?1='standby_warm' THEN NULL ELSE ?2 END,
             updated_at_ms=CAST(unixepoch('subsec')*1000 AS INTEGER)
             WHERE worktree_path=?3 AND state=?4 AND dev_ino_fingerprint=?5 AND (leased_worktree_id=?2 OR leased_worktree_id IS NULL)",
             params![to,id.to_string(),text(&self.root)?,from,self.fingerprint])?;
        if changed != 1 {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
fn text(p: &Path) -> Result<&str> {
    p.to_str().ok_or(Error::Invalid)
}
fn fingerprint(root: &Path, admin: &Path) -> Result<String> {
    use crate::auth::workspace::fingerprint;
    Ok(format!("{}:{}", fingerprint(root)?, fingerprint(admin)?))
}
fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = scm::run_git_bounded(root, args, None, Duration::from_secs(15))?;
    if !out.success || out.stdout_truncated {
        return Err(Error::Denied);
    }
    Ok(out.stdout)
}
// A terminal can outlive the host entry that originally started it.
fn cwd_clear(root: &Path) -> Result<bool> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let mut cmd = std::process::Command::new("/usr/sbin/lsof");
    cmd.env_clear().args([
        "-nP",
        "-a",
        "-u",
        &nix::unistd::geteuid().to_string(),
        "-d",
        "cwd",
        "-F0n",
    ]);
    let mut raw = vec![];
    super::run_child(cmd, false, 4, |bytes| {
        if raw.len() + bytes.len() > 4 * 1024 * 1024 {
            return Err(Error::Exhausted);
        }
        raw.extend_from_slice(bytes);
        Ok(())
    })?;
    let mut names = raw
        .split(|b| *b == 0)
        .filter_map(|f| f.strip_prefix(b"n"))
        .peekable();
    Ok(names.peek().is_some()
        && names.all(|n| {
            let path = Path::new(OsStr::from_bytes(n));
            path.is_absolute() && !path.starts_with(root)
        }))
}

fn status(root: &Path) -> Result<Vec<u8>> {
    git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
}

pub struct WorktreePool {
    registry: std::sync::Arc<scm::Registry>,
    scope: WorkspaceScopeId,
    slots: Vec<Slot>,
    machine: WorktreePoolStateMachine,
}
pub struct Lease {
    index: usize,
    id: WorktreeId,
}
impl WorktreePool {
    /// Enroll two or three dedicated, already created linked checkouts, never the main tree.
    pub fn warm(store: &Store, db: &mut Connection, paths: &[PathBuf]) -> Result<WorktreePool> {
        if !(2..=3).contains(&paths.len()) {
            return Err(Error::Invalid);
        }
        let targets = paths
            .iter()
            .map(|p| resolve_git_roots(p))
            .collect::<Result<Vec<_>>>()?;
        let _guard = store.scm.acquire_leases(&targets, true)?;
        let common = PathBuf::from(&targets[0].canonical_common_dir);
        let scope = WorkspaceScopeId::from_digest(crate::memory::path_digest(&common)?);
        let machine = WorktreePoolStateMachine::new(scope, paths.len()).ok_or(Error::Invalid)?;
        let mut slots = vec![];
        for (path, target) in paths.iter().zip(targets) {
            super::directory(path)?;
            let admin = scm::resolve_git_dir(path)?;
            if Path::new(&target.canonical_common_dir) != common
                || Path::new(&target.canonical_worktree) != path
                || admin.parent() != Some(common.join("worktrees").as_path())
                || !status(path)?.is_empty()
            {
                return Err(Error::Denied);
            }
            slots.push(Slot {
                root: path.clone(),
                fingerprint: fingerprint(path, &admin)?,
                admin,
                target,
            });
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM worktree_pool_slots WHERE workspace_scope_id=?",
            [scope.to_string()],
            |r| r.get(0),
        )?;
        if count != 0 && count != slots.len() as i64 {
            return Err(Error::Denied);
        }
        for slot in &slots {
            if count == 0 {
                tx.execute("INSERT INTO worktree_pool_slots VALUES(?,?,?,?,?,'standby_warm',NULL,0,CAST(unixepoch('subsec')*1000 AS INTEGER))",
                    params![Uuid::now_v7().to_string(),scope.to_string(),text(&slot.root)?,text(&slot.admin)?,slot.fingerprint])?;
            } else if !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM worktree_pool_slots WHERE workspace_scope_id=?
                 AND worktree_path=? AND dev_ino_fingerprint=? AND state='standby_warm')",
                params![scope.to_string(), text(&slot.root)?, slot.fingerprint],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Stale);
            }
        }
        tx.commit()?;
        Ok(WorktreePool {
            registry: store.scm.clone(),
            scope,
            slots,
            machine,
        })
    }

    pub fn lease(&mut self, db: &Connection, branch: &str, base_oid: &str) -> Result<Lease> {
        hex_core::validate_git_branch_name(branch).map_err(|_| Error::Denied)?;
        if !matches!(base_oid.len(), 40 | 64) || !base_oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid);
        }
        let index = self
            .machine
            .slots()
            .iter()
            .position(|s| *s == hex_core::PoolSlot::StandbyWarm)
            .ok_or(Error::Exhausted)?;
        let slot = &self.slots[index];
        let _guard = self
            .registry
            .acquire_leases(std::slice::from_ref(&slot.target), true)?;
        let id: WorktreeId = Uuid::now_v7()
            .to_string()
            .parse()
            .map_err(|_| Error::Invalid)?;
        let mut tokens = WorktreeLeaseManager::new(id.as_uuid());
        let common = tokens
            .acquire(LeaseTarget::CommonDirWrite(self.scope))
            .map_err(|_| Error::Denied)?;
        let write = tokens
            .acquire(LeaseTarget::Worktree {
                worktree_id: id,
                slot: WorktreeLeaseSlot::GitMutate,
                level: LeaseLevel::ExclusiveWrite,
            })
            .map_err(|_| Error::Denied)?;
        slot.transition(db, "standby_warm", "leased", id)?;
        if self.machine.lease(&common, &write) != Some(index) {
            return Err(Error::Stale);
        }
        // Never reset an existing user branch or overwrite ignored files.
        let result = slot.matches().and_then(|valid| {
            if !valid || !status(&slot.root)?.is_empty() {
                return Err(Error::Denied);
            }
            git(
                &slot.root,
                &["checkout", "--no-overwrite-ignore", "-b", branch, base_oid],
            )
        });
        if let Err(e) = result {
            self.machine.begin_release(id).ok_or(Error::Stale)?;
            self.machine
                .finish_release(id, PoolCleanCheck::default())
                .ok_or(Error::Stale)?;
            slot.transition(db, "leased", "quarantined", id)?;
            return Err(e);
        }
        db.execute(
            "UPDATE managed_worktrees SET id=?,head=?,branch=? WHERE directory=? AND admin=?",
            params![
                id.to_string(),
                base_oid,
                branch,
                crate::auth::workspace::fingerprint(&slot.root)?,
                text(&slot.admin)?
            ],
        )?;
        Ok(Lease { index, id })
    }
    pub(crate) fn current_lease(&self, id: WorktreeId) -> Result<Lease> {
        let index = self
            .machine
            .slots()
            .iter()
            .position(|s| *s == hex_core::PoolSlot::Leased(id))
            .ok_or(Error::Stale)?;
        Ok(Lease { index, id })
    }
    pub fn path(&self, lease: &Lease) -> Result<&Path> {
        if self.machine.slots().get(lease.index) != Some(&hex_core::PoolSlot::Leased(lease.id)) {
            return Err(Error::Stale);
        }
        Ok(&self.slots[lease.index].root)
    }

    /// Unknown liveness is a refusal. The reclaim owner receives quarantined slots after lock release.
    pub fn release(
        &mut self,
        db: &Connection,
        lease: Lease,
        observe: impl FnOnce(&Path) -> Option<(ReclaimPrecheck, usize)>,
        handoff: impl FnOnce(&Path, WorktreeId) -> Result<()>,
    ) -> Result<PoolReturn> {
        self.path(&lease)?;
        let slot = &self.slots[lease.index];
        let id = lease.id;
        let guard = self
            .registry
            .acquire_leases(std::slice::from_ref(&slot.target), true)?;
        slot.transition(db, "leased", "releasing", id)?;
        self.machine.begin_release(id).ok_or(Error::Stale)?;
        let live = observe(&slot.root);
        let same = slot.matches().unwrap_or(false);
        let bytes = same.then(|| status(&slot.root).ok()).flatten();
        let result = self
            .machine
            .finish_release(
                id,
                PoolCleanCheck {
                    status: bytes.as_deref(),
                    identity_matches: same && !guard.has_registered_active_turn(Some(id)),
                    liveness: live.map(|v| v.0),
                    child_or_pty_holders: live
                        .map(|v| v.1)
                        .filter(|&n| n != 0 || cwd_clear(&slot.root).unwrap_or(false)),
                },
            )
            .ok_or(Error::Stale)?;
        let quarantine = result == PoolReturn::HandOffToTrash;
        slot.transition(
            db,
            "releasing",
            if quarantine {
                "quarantined"
            } else {
                "standby_warm"
            },
            id,
        )?;
        drop(guard);
        if quarantine {
            handoff(&slot.root, id)?;
        }
        Ok(result)
    }
}
