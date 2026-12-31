use super::*;
use crate::scm::{Checkout, ManagedChild, Worktrees};
use WorktreeLifecycle as Life;
use WorktreeReclaimOutcome as Outcome;
use WorktreeReclaimStage as Stage;
use hex_core::scm_worktree as core;
use resources::Owner;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};

pub(super) fn check_branch(name: &str) -> Result<()> {
    core::validate_git_branch_name(name).map_err(|_| Error::Invalid)?;
    hex_core::SecretRedactor::new()
        .inspect(name)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))
}

pub(super) fn branch_error(err: Error) -> Error {
    match err {
        Error::Rpc(ErrorCode::NotFound) => {
            Error::Public(ErrorCode::NotFound, "Target branch does not exist.")
        }
        other => other,
    }
}

#[derive(Default)]
pub(super) struct Trees {
    pools: Mutex<HashMap<WorkspaceScopeId, crate::p2::worktree_pool::WorktreePool>>,
    pending: Mutex<HashMap<HookPlanId, Pending>>,
    entries: Mutex<HashMap<WorktreeId, Arc<Tree>>>,
}
struct Tree {
    owner: Owner,
    checkout: Checkout,
    quiescing: Mutex<Option<core::WorktreeStateMachine>>,
    account: Option<ScmAccountScope>,
}
fn lifecycle(v: core::WorktreeLifecycle) -> Result<Life> {
    Ok(match v {
        core::WorktreeLifecycle::Active => Life::Active,
        core::WorktreeLifecycle::Quiescing => Life::Quiescing,
        core::WorktreeLifecycle::TombstonedInTrash { tombstoned_at } => Life::TombstonedInTrash {
            tombstoned_at_ms: safe(tombstoned_at.as_u64())?,
        },
        core::WorktreeLifecycle::Reaped { reaped_at } => Life::Reaped {
            reaped_at_ms: safe(reaped_at.as_u64())?,
        },
    })
}
impl Tree {
    fn scope(&self) -> Result<&WorkspaceScopeId> {
        self.owner.scope.as_ref().ok_or(Error::Denied)
    }
    fn summary(&self, git: &Worktrees<'_>, current: &Path) -> Result<WorktreeSummary> {
        let spec = self.checkout.spec();
        let (head, branch_name, active_turn_count) = git.inspect(&self.checkout)?;
        check_branch(&branch_name)?;
        let kind = match spec.kind() {
            core::CheckoutKind::ManagedWorktree => CheckoutKind::ManagedWorktree,
            core::CheckoutKind::SharedCheckout => CheckoutKind::SharedCheckout,
        };
        let lifecycle = if self
            .quiescing
            .try_lock()
            .map_err(|_| Error::Stale)?
            .is_some()
        {
            Life::Quiescing
        } else {
            lifecycle(git.lifecycle(&self.checkout)?)?
        };
        let active_leases = if active_turn_count > 0 {
            vec![WorktreeLeaseSummary {
                slot: WorktreeLeaseSlot::TurnStart,
                level: LeaseLevel::CheckoutRead,
                active_count: active_turn_count,
            }]
        } else {
            vec![]
        };
        Ok(WorktreeSummary {
            is_main: Some(self.checkout.is_main_worktree()?),
            is_current: Some(self.checkout.path() == current),
            is_bound: Some(git.selected(&self.checkout)?),
            worktree_id: spec.worktree_id().to_string().into(),
            workspace_scope_id: self.scope()?.clone(),
            kind,
            display_label: branch_name.clone(),
            branch_name,
            head_oid: head,
            destructive_git_blocked: active_turn_count > 0 || lifecycle != Life::Active,
            active_turn_count,
            lifecycle,
            active_leases,
            account_scope: self.account.clone(),
        })
    }
}
impl Kernel {
    fn access(&self, s: &Session, id: &WorktreeId) -> Result<Arc<Tree>> {
        let tree = self
            .resources
            .trees
            .entries
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .cloned()
            .ok_or(Error::Denied)?;
        if self.owner(s, None, tree.owner.scope.clone())? != tree.owner {
            return Err(Error::Denied);
        }
        Ok(tree)
    }
    fn remember_tree(
        &self,
        git: &Worktrees<'_>,
        owner: &Owner,
        path: &Path,
        account: Option<ScmAccountScope>,
    ) -> Result<Arc<Tree>> {
        let checkout = git.bound(path, owner.generation.as_deref().ok_or(Error::Denied)?)?;
        self.cache_tree(checkout, owner, account)
    }
    fn cache_tree(
        &self,
        checkout: Checkout,
        owner: &Owner,
        account: Option<ScmAccountScope>,
    ) -> Result<Arc<Tree>> {
        let id = WorktreeId::new(checkout.spec().worktree_id().to_string());
        let mut entries = self
            .resources
            .trees
            .entries
            .lock()
            .map_err(|_| Error::Stopped)?;
        if let Some(old) = entries.get(&id)
            && old.owner == *owner
        {
            return Ok(old.clone());
        }
        let tree = Arc::new(Tree {
            owner: owner.clone(),
            checkout,
            quiescing: Mutex::default(),
            account,
        });
        entries.insert(id, tree.clone());
        Ok(tree)
    }
    fn managed_summary(
        &self,
        git: &Worktrees<'_>,
        owner: &Owner,
        item: ManagedChild,
        account_scope: Option<ScmAccountScope>,
    ) -> Result<WorktreeSummary> {
        match item {
            ManagedChild::Scoped(checkout) => {
                self.cache_tree(*checkout, owner, account_scope)?.summary(
                    git,
                    &self.directory(owner.scope.as_ref().ok_or(Error::Denied)?)?,
                )
            }
            ManagedChild::Metadata { id, head, branch } => {
                check_branch(&branch)?;
                Ok(WorktreeSummary {
                    is_main: Some(false),
                    is_current: Some(false),
                    is_bound: Some(false),
                    worktree_id: id.into(),
                    workspace_scope_id: owner.scope.clone().ok_or(Error::Denied)?,
                    kind: CheckoutKind::ManagedWorktree,
                    display_label: branch.clone(),
                    branch_name: branch,
                    head_oid: Some(head),
                    lifecycle: Life::Active,
                    destructive_git_blocked: true,
                    active_turn_count: 0,
                    active_leases: vec![],
                    account_scope,
                })
            }
        }
    }
    pub(super) fn worktree_response(&self, s: &Session, scope: WorkspaceScopeId) -> Result<R> {
        let R::WorktreeList {
            workspace_scope_id,
            worktrees,
        } = self.worktree_list(s, scope)?
        else {
            return Err(Error::Invalid);
        };
        fit_frame_vec(worktrees, |worktrees| R::WorktreeList {
            workspace_scope_id: workspace_scope_id.clone(),
            worktrees,
        })
    }

    pub(super) fn worktree_list(&self, s: &Session, scope: WorkspaceScopeId) -> Result<R> {
        let git = self.store.worktrees(&self.gate, self.principal(s)?);
        let owner = self.owner(s, None, Some(scope.clone()))?;
        let path = self.directory(&scope)?;
        let root = self.remember_tree(&git, &owner, &path, None)?;
        let mut worktrees = vec![root.summary(&git, &path)?];
        for p in git.list(&root.checkout)? {
            if p == path {
                continue;
            }
            // A common Git directory is a memory namespace, not permission
            // to inspect another user's linked checkout.
            let Ok(fingerprint) = workspace::fingerprint(&p) else {
                continue;
            };
            let generation = owner.generation.clone();
            let target = scope.clone();
            let generation = generation.ok_or(Error::Denied)?;
            if !self
                .store
                .db
                .call(move |db| workspace::selected(db, &target, &generation, &fingerprint))?
            {
                if let Some(item) = git.managed_child(&root.checkout, &p)? {
                    worktrees.push(self.managed_summary(&git, &owner, item, None)?);
                }
                continue;
            }
            worktrees.push(
                self.remember_tree(&git, &owner, &p, None)?
                    .summary(&git, &path)?,
            );
        }
        Ok(R::WorktreeList {
            workspace_scope_id: scope,
            worktrees,
        })
    }
    pub(super) fn worktree_command(&self, s: &Session, c: C) -> Result<A> {
        let git = self.store.worktrees(&self.gate, self.principal(s)?);
        match c {
            C::CreateManagedWorktree {
                workspace_scope_id: scope,
                branch_name,
                base_ref,
                account_scope,
            } => {
                check_branch(&branch_name)?;
                if let Some(a) = &account_scope {
                    clean(&a.host)?;
                    clean(&a.account_id)?;
                }
                let owner = self.owner(s, None, Some(scope.clone()))?;
                let root = self.remember_tree(&git, &owner, &self.directory(&scope)?, None)?;
                let head = git.inspect(&root.checkout)?.0.ok_or(Error::Public(
                    ErrorCode::ValidationFailed,
                    "Create the first commit before adding a worktree.",
                ))?;
                // The private .hexagon state directory cannot be picked.
                // Place selectable checkouts beside it, never beneath it.
                let base = git.managed_base()?;
                crate::upgrade::private(&base)?;
                let pooled = if base_ref.is_none() {
                    let mut pools = self
                        .resources
                        .trees
                        .pools
                        .lock()
                        .map_err(|_| Error::Stopped)?;
                    if let Some(pool) = pools.get_mut(&scope) {
                        match pool.lease(&p2::connect(&self.store)?, &branch_name, &head) {
                            Ok(lease) => Some(pool.path(&lease)?.to_owned()),
                            Err(Error::Exhausted) => None,
                            Err(e) => return Err(e),
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                let path = if let Some(p) = pooled {
                    p
                } else {
                    let path = base.join(fresh());
                    git.create_from(&root.checkout, &path, &branch_name, base_ref.as_deref())?;
                    path
                };
                let item = git
                    .managed_child(&root.checkout, &path)?
                    .ok_or(Error::OutcomeUnknown)?;
                let worktree = self.managed_summary(&git, &owner, item, account_scope)?;
                Ok(A::WorktreeCreated { worktree })
            }
            C::SwitchWorktreeBranch {
                worktree_id,
                branch_name,
            } => {
                check_branch(&branch_name)?;
                let tree = self.access(s, &worktree_id)?;
                {
                    let phase = tree.quiescing.try_lock().map_err(|_| Error::Stale)?;
                    require(phase.is_none())?;
                    git.switch(&tree.checkout, &branch_name)
                        .map_err(branch_error)?;
                }
                Ok(A::WorktreeSwitched {
                    worktree: tree.summary(&git, &self.directory(tree.scope()?)?)?,
                })
            }
            C::SelectActiveWorktree {
                workspace_scope_id,
                worktree_id,
            } => {
                // Resolve checkout handles BEFORE acquiring exclusive admission
                // write lock (`remember_tree` -> `git.bound` takes `admission.try_read`).
                let owner = self.owner(s, None, Some(workspace_scope_id.clone()))?;
                let expected_gen = owner.generation.clone().ok_or(Error::Denied)?;
                let cached = self
                    .resources
                    .trees
                    .entries
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .get(&worktree_id)
                    .cloned();
                let tree = if let Some(found) = cached {
                    if found.owner != owner || found.scope()? != &workspace_scope_id {
                        return Err(Error::Denied);
                    }
                    found
                } else {
                    let scope_key = workspace_scope_id.clone();
                    let persisted = self
                        .store
                        .db
                        .call(move |db| workspace::persisted_roots(db, &scope_key))?;
                    let mut matched = None;
                    for row in persisted {
                        if row.generation != expected_gen {
                            continue;
                        }
                        let Ok(verified) =
                            resources::verify_rehydrated_root(&workspace_scope_id, &row)
                        else {
                            continue;
                        };
                        let Ok(candidate) = self.remember_tree(&git, &owner, &verified, None)
                        else {
                            continue;
                        };
                        if candidate.checkout.spec().worktree_id().to_string()
                            == worktree_id.as_str()
                        {
                            matched = Some(candidate);
                            break;
                        }
                    }
                    matched.ok_or(Error::Denied)?
                };
                let current_path = self.directory(&workspace_scope_id)?;
                let current_tree = self.remember_tree(&git, &owner, &current_path, None)?;
                let _guard = self
                    .store
                    .scm
                    .admission
                    .try_write()
                    .map_err(|_| Error::Stale)?;
                if self.owner(s, None, Some(workspace_scope_id.clone()))? != owner {
                    return Err(Error::Denied);
                }
                if self.directory(&workspace_scope_id)? != current_path {
                    return Err(Error::Stale);
                }
                git.verify(&tree.checkout)?;
                if !git.selected(&tree.checkout)? {
                    return Err(Error::Denied);
                }
                {
                    let phase = tree.quiescing.try_lock().map_err(|_| Error::Stale)?;
                    require(phase.is_none())?;
                }
                if git.busy(&current_tree.checkout)?
                    || git.busy(&tree.checkout)?
                    || git.inspect(&current_tree.checkout)?.2 > 0
                    || git.inspect(&tree.checkout)?.2 > 0
                {
                    return Err(Error::Stale);
                }
                // Construct and validate the full returnable WorktreeSummary BEFORE
                // any SQLite activation, in-memory root update, or cache eviction.
                let worktree = tree.summary(&git, tree.checkout.path())?;
                require(
                    worktree.is_current == Some(true)
                        && worktree.is_bound == Some(true)
                        && worktree.active_turn_count == 0
                        && worktree.lifecycle == Life::Active,
                )?;
                let dir_fp = workspace::fingerprint(tree.checkout.path())?;
                let canon = tree.checkout.path().to_path_buf();
                let scope_key = workspace_scope_id.clone();
                let gen_key = expected_gen.clone();
                self.store.db.write(move |db| {
                    turns::admission::open(db, &gen_key)?;
                    workspace::activate_selected_root(db, &scope_key, &gen_key, &dir_fp, &canon)
                })?;
                self.resources.remember(
                    &workspace_scope_id,
                    tree.checkout.path().to_path_buf(),
                    expected_gen,
                )?;
                crate::search::evict_workspace(&workspace_scope_id);
                turns::live::tools::diagnostics::evict_workspace_diagnostics(&workspace_scope_id);
                self.changes.notify();
                Ok(A::ActiveWorktreeSelected {
                    workspace_scope_id,
                    worktree,
                })
            }
            C::ReclaimManagedWorktree { worktree_id, stage } => {
                let t = self.access(s, &worktree_id)?;
                let outcome = self.reclaim(&git, &t, stage)?;
                Ok(A::WorktreeReclaimed {
                    worktree_id,
                    outcome,
                })
            }
            C::CreateGitHubPullRequest { .. } => github::create_pull_request_command(self, s, c),
            C::WatchGitHubPullRequest { .. } => github::watch_pull_request(self, s, c),
            _ => Err(Error::Invalid),
        }
    }
    fn reclaim(&self, git: &Worktrees<'_>, t: &Tree, stage: Stage) -> Result<Outcome> {
        let c = &t.checkout;
        if c.spec().kind() == core::CheckoutKind::SharedCheckout {
            // The frozen outcome has no detail field. The host translates
            // this reason only after current ownership has been proven.
            git.verify(c)?;
            return Ok(Outcome::RejectedSharedCheckout);
        }
        if self.directory(t.scope()?)? == c.path() {
            git.verify(c)?;
            return Ok(Outcome::RejectedSharedCheckout);
        }
        let mut phase = t.quiescing.try_lock().map_err(|_| Error::Stale)?;
        let state = match stage {
            Stage::BeginQuiesce => {
                require(phase.is_none())?;
                let _guard = self
                    .store
                    .scm
                    .admission
                    .try_write()
                    .map_err(|_| Error::Denied)?;
                let (_, _, active_turns) = git.inspect(c)?;
                if active_turns > 0 {
                    return Ok(Outcome::RejectedActiveTurns { active_turns });
                }
                if self
                    .resources
                    .trees
                    .pending
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .values()
                    .any(|p| {
                        p.tree.owner == t.owner
                            && p.tree.checkout.spec().worktree_id() == c.spec().worktree_id()
                            && p.valid()
                    })
                {
                    return Ok(Outcome::RejectedGatesFailed {
                        failures: vec![WorktreeReclaimGateFailure::UnsavedApprovals { count: 1 }],
                    });
                }
                let mut plan = core::WorktreeStateMachine::new(c.spec().clone());
                plan.begin_quiesce().map_err(|_| Error::Stale)?;
                self.resources.terminals.revoke(
                    t.scope()?,
                    t.owner.generation.as_deref().ok_or(Error::Denied)?,
                    self.cleanup_check,
                )?;
                *phase = Some(plan);
                Life::Quiescing
            }
            Stage::AbortQuiesce => {
                phase
                    .as_mut()
                    .ok_or(Error::Stale)?
                    .abort_quiesce()
                    .map_err(|_| Error::Stale)?;
                *phase = None;
                Life::Active
            }
            Stage::TombstoneToTrash => {
                require(phase.is_some())?;
                let (_, _, active_turns) = git.inspect(c)?;
                if active_turns > 0 {
                    return Ok(Outcome::RejectedActiveTurns { active_turns });
                }
                match git.reclaim(c, core::ReclaimPrecheck::default()) {
                    Ok(_) => {
                        *phase = None;
                        lifecycle(git.lifecycle(c)?)?
                    }
                    Err(Error::CrossVolumeRenameBlocked) => {
                        return Ok(Outcome::CrossVolumeRenameBlocked {
                            detail: "No private same-volume staging directory".into(),
                        });
                    }
                    Err(Error::OutcomeUnknown) => {
                        return Ok(Outcome::OutcomeUnknown {
                            detail: "Retirement requires reconciliation".into(),
                        });
                    }
                    Err(e) => return Err(e),
                }
            }
            Stage::CompleteReap => {
                let state = lifecycle(git.lifecycle(c)?)?;
                require(matches!(
                    state,
                    Life::TombstonedInTrash { .. } | Life::Reaped { .. }
                ))?;
                self.store
                    .reap_selected(1, Some(c.spec().worktree_id().to_string()))?;
                let result = lifecycle(git.lifecycle(c)?)?;
                require(matches!(result, Life::Reaped { .. }))?;
                result
            }
        };
        Ok(Outcome::Transitioned { lifecycle: state })
    }
}

impl Tree {
    fn hook_plan(
        &self,
        git: &Worktrees<'_>,
        action: &ScmHookActionKind,
        enabled: bool,
    ) -> Result<crate::scm::HookPlan> {
        use crate::scm::Action;
        let op = match action {
            ScmHookActionKind::WorktreeSetup { setup_label } => {
                clean(setup_label)?;
                // The sidecar sends display_label (the live branch).
                // Only an independent picker grant allows the
                // existing relative script preview. A delegated
                // handle never turns a label into a file read.
                if git.inspect(&self.checkout)?.1 == *setup_label {
                    Action::ReviewSetup
                } else if git.selected(&self.checkout)? {
                    if setup_label == "hexagon.json" {
                        Action::SetupFromConfig
                    } else {
                        Action::Setup(setup_label.into())
                    }
                } else {
                    return Err(Error::Denied);
                }
            }
            ScmHookActionKind::Push { remote } => {
                clean(remote)?;
                Action::Push(remote.clone())
            }
        };
        git.hooks(&self.checkout, op, enabled)
    }
}

struct Pending {
    tree: Arc<Tree>,
    issued: std::time::Instant,
    plan: crate::scm::HookPlan,
    summary: HookApprovalRequestSummary,
}
impl Pending {
    fn valid(&self) -> bool {
        self.issued.elapsed() < std::time::Duration::from_secs(30)
    }
}
impl Kernel {
    pub(super) fn hook_command(&self, s: &Session, c: C) -> Result<A> {
        self.hook_with_grant(s, c, None)
    }
    pub(super) fn hook_with_grant(
        &self,
        s: &Session,
        c: C,
        grant: Option<receipts::NeedsGrant>,
    ) -> Result<A> {
        use HookExecutionOutcome as H;
        use hex_core::autonomy_hooks::HookKind as Kind;
        let principal = self.principal(s)?;
        let git = self.store.worktrees(&self.gate, principal);
        let pending = &self.resources.trees.pending;
        match c {
            C::PrepareScmHookPlan {
                worktree_id,
                action,
                hooks_enabled_by_user,
            } => {
                let tree = self.access(s, &worktree_id)?;
                let plan = tree.hook_plan(&git, &action, hooks_enabled_by_user)?;
                let inventory = plan.inventory();
                let mut hooks = vec![];
                for h in inventory.hooks() {
                    let kind = match h.kind {
                        Kind::PrePush => ScmHookKind::PrePush,
                        Kind::ReferenceTransaction => ScmHookKind::ReferenceTransaction,
                        Kind::PostCheckout => ScmHookKind::PostCheckout,
                        Kind::WorktreeSetup => ScmHookKind::WorktreeSetup,
                        Kind::CustomConfigHook => ScmHookKind::CustomConfigHook,
                    };
                    hooks.push(HookFileSnapshotSummary {
                        kind,
                        relative_label: h.relative_label.clone(),
                        preview_summary: h.preview_summary.clone(),
                        identity: HookFileIdentity {
                            device_id: safe(h.identity.device_id)?,
                            inode: safe(h.identity.inode)?,
                            sha256: h.identity.sha256.to_hex().into(),
                        },
                    });
                }
                let summary = HookApprovalRequestSummary {
                    plan_id: fresh().into(),
                    worktree_id,
                    action,
                    combined_digest: inventory.combined_digest().to_hex().into(),
                    hooks,
                    hooks_enabled_by_user,
                    expires_at_ms: Some(now()?.checked_add(30000).ok_or(Error::Invalid)?),
                };
                valid(json(&summary)?.len() < MAX_FRAME - 1024)?;
                let phase = tree.quiescing.try_lock().map_err(|_| Error::Stale)?;
                require(phase.is_none())?;
                let mut plans = pending.lock().map_err(|_| Error::Stopped)?;
                plans.retain(|_, p| p.valid());
                if plans.len() >= 64 {
                    return Err(Error::Exhausted);
                }
                plans.insert(
                    summary.plan_id.clone(),
                    Pending {
                        tree: tree.clone(),
                        plan,
                        summary: summary.clone(),
                        issued: std::time::Instant::now(),
                    },
                );
                Ok(A::ScmHookPlanPrepared {
                    plan: summary,
                    requires_human_approval: true,
                })
            }
            C::ExecuteApprovedScmHook {
                plan_id,
                worktree_id,
                expected_combined_digest,
                verified_identities,
                hooks_enabled_by_user,
            } => {
                let tree = self.access(s, &worktree_id)?;
                let p = {
                    let mut plans = pending.lock().map_err(|_| Error::Stopped)?;
                    let p = plans.get(&plan_id).ok_or(Error::Denied)?;
                    if !p.valid()
                        || !Arc::ptr_eq(&tree, &p.tree)
                        || p.summary.combined_digest != expected_combined_digest
                        || p.summary.hooks_enabled_by_user != hooks_enabled_by_user
                        || !p
                            .summary
                            .hooks
                            .iter()
                            .map(|h| &h.identity)
                            .eq(&verified_identities)
                    {
                        return Err(Error::Denied);
                    }
                    plans.remove(&plan_id).ok_or(Error::Denied)?
                };
                // A delegated inventory is not consent to run a command
                // in the checkout. Reject before prompting a human. The
                // executor repeats both checks after the prompt.
                git.verify(&tree.checkout)?;
                if !git.selected(&tree.checkout)? {
                    return Err(Error::Public(
                        ErrorCode::Unauthorized,
                        "Select this checkout before requesting hook execution.",
                    ));
                }
                if let Some(grant) = grant {
                    grant.consume(
                        hook_resource(&p.summary, &tree)?,
                        w3_bots::needs_decision(&NeedsYouDecision::Approve)?,
                    )?;
                } else {
                    self.host
                        .confirm(&HumanReview::Hook {
                            application: tree.owner.app,
                            workspace_scope_id: tree.scope()?.clone(),
                            generation: tree.owner.generation.clone().ok_or(Error::Denied)?,
                            plan: p.summary.clone(),
                        })
                        .map_err(|_| {
                            Error::Public(
                                ErrorCode::Unauthorized,
                                "Hook execution requires confirmation from the native host.",
                            )
                        })?;
                }
                require(p.valid() && Arc::ptr_eq(&tree, &self.access(s, &worktree_id)?))?;
                let phase = tree.quiescing.try_lock().map_err(|_| Error::Stale)?;
                require(phase.is_none())?;
                let approved = p.plan.pending().is_some();
                let plan = if approved {
                    self.gate.approve_hooks(principal, p.plan)?
                } else {
                    p.plan
                };
                let outcome = match git.execute(&tree.checkout, plan, |invocation| {
                    tree.checkout.invoke(invocation)
                }) {
                    Ok(ref out) if out.succeeded() && approved => H::ExecutedApproved {
                        plan_id,
                        combined_digest: expected_combined_digest,
                    },
                    Ok(ref out) if out.succeeded() => H::ExecutedWithHooksDisabled,
                    Ok(out) => H::OutcomeUnknown {
                        detail: out.diagnostic_detail(),
                    },
                    Err(Error::Denied) => H::RejectedToctouMismatch {
                        detail: "Plan or checkout no longer valid".into(),
                    },
                    Err(Error::OutcomeUnknown) => H::OutcomeUnknown {
                        detail: "Execution requires reconciliation".into(),
                    },
                    Err(e) => return Err(e),
                };
                Ok(A::ScmHookExecuted { outcome })
            }
            _ => Err(Error::Invalid),
        }
    }
}
impl Trees {
    // Start holds the shared SCM admission guard until the PTY is visible.
    // BeginQuiesce holds exclusive admission while removing older terminals.
    pub(super) fn admit_terminal(&self, owner: &Owner) -> Result<()> {
        if owner.scope.is_none() {
            return Ok(());
        }
        let entries = self.entries.lock().map_err(|_| Error::Stopped)?;
        for t in entries
            .values()
            .filter(|t| t.owner.scope == owner.scope && t.owner.generation == owner.generation)
        {
            require(t.quiescing.try_lock().map_err(|_| Error::Stale)?.is_none())?;
        }
        Ok(())
    }
    pub(super) fn revoke(&self, id: &WorkspaceScopeId, generation: &str) -> Result<()> {
        let stale = |t: &Tree| {
            t.owner.scope.as_ref() == Some(id) && t.owner.generation.as_deref() == Some(generation)
        };
        let trees = self
            .entries
            .lock()
            .map_err(|_| Error::Stopped)
            .map(|mut entries| entries.retain(|_, t| !stale(t)));
        let plans = self
            .pending
            .lock()
            .map_err(|_| Error::Stopped)
            .map(|mut pending| pending.retain(|_, p| !stale(&p.tree)));
        trees.and(plans)
    }
}

impl Kernel {
    pub(super) fn pending_hooks(
        &self,
        s: &Session,
    ) -> Result<Vec<(WorkspaceScopeId, HookApprovalRequestSummary)>> {
        let plans = self
            .resources
            .trees
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .values()
            .filter(|p| p.valid())
            .map(|p| (p.tree.clone(), p.summary.clone()))
            .collect::<Vec<_>>();
        let mut entries = vec![];
        for (tree, summary) in plans {
            match self.access(s, &summary.worktree_id) {
                Ok(current) if Arc::ptr_eq(&current, &tree) => {
                    entries.push((tree.scope()?.clone(), summary))
                }
                Ok(_) | Err(Error::Denied) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(entries)
    }
    pub(super) fn dismiss_hook(
        &self,
        s: &Session,
        summary: &HookApprovalRequestSummary,
        grant: receipts::NeedsGrant,
    ) -> Result<()> {
        let tree = self.access(s, &summary.worktree_id)?;
        let git = self.store.worktrees(&self.gate, self.principal(s)?);
        git.verify(&tree.checkout)?;
        if !git.selected(&tree.checkout)? {
            return Err(Error::Denied);
        }
        let observed = tree.hook_plan(&git, &summary.action, summary.hooks_enabled_by_user)?;
        let mut plans = self
            .resources
            .trees
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?;
        let pending = plans.get(&summary.plan_id).ok_or(Error::Denied)?;
        if !pending.valid()
            || !Arc::ptr_eq(&pending.tree, &tree)
            || pending.summary != *summary
            || observed.inventory() != pending.plan.inventory()
        {
            return Err(Error::Denied);
        }
        grant.consume(
            hook_resource(&pending.summary, &tree)?,
            w3_bots::needs_decision(&NeedsYouDecision::Deny)?,
        )?;
        plans.remove(&summary.plan_id);
        Ok(())
    }
}

fn hook_resource(plan: &HookApprovalRequestSummary, tree: &Tree) -> Result<[u8; 32]> {
    let identities = plan.hooks.iter().map(|h| &h.identity).collect::<Vec<_>>();
    receipts::digest(&(
        &plan.plan_id,
        SafeU64::from_u32(1),
        plan,
        identities,
        tree.scope()?,
        tree.owner.generation.as_ref().ok_or(Error::Denied)?,
    ))
}

impl Kernel {
    pub(super) fn hook_resource(
        &self,
        s: &Session,
        summary: &HookApprovalRequestSummary,
    ) -> Result<[u8; 32]> {
        let tree = self.access(s, &summary.worktree_id)?;
        let plans = self
            .resources
            .trees
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?;
        let plan = plans.get(&summary.plan_id).ok_or(Error::Denied)?;
        if !plan.valid() || !Arc::ptr_eq(&plan.tree, &tree) || plan.summary != *summary {
            return Err(Error::Denied);
        }
        hook_resource(&plan.summary, &tree)
    }
}

impl Kernel {
    pub(super) fn pool_status(&self, s: &Session, scope: WorkspaceScopeId) -> Result<R> {
        let path = self.directory(&scope)?;
        self.owner(s, None, Some(scope.clone()))?;
        let key = scope
            .as_str()
            .strip_prefix("git-")
            .ok_or(Error::Denied)?
            .to_owned();
        let id = scope.clone();
        let slots=self.store.db.call(move|db|{
            let mut stmt=db.prepare("SELECT slot_id,state,leased_worktree_id,cow_seeded,updated_at_ms FROM worktree_pool_slots WHERE workspace_scope_id=? ORDER BY slot_id")?;
            let mut rows=stmt.query([key])?;
            let mut slots=vec![];
            while let Some(r)=rows.next()?{
                slots.push(WorktreePoolSlotView{workspace_scope_id:id.clone(),slot_id:r.get(0)?,state:decode(json(&r.get::<_,String>(1)?)?)?,leased_worktree_id:r.get::<_,Option<String>>(2)?.map(WorktreeId::new),cow_seeded:r.get(3)?,updated_at_ms:safe(r.get::<_,i64>(4)? as u64)?});
            }
            Ok(slots)
        })?;
        Ok(R::WorktreePoolStatus {
            workspace_scope_id: scope,
            slots,
            low_disk_paused: p2::free(&path)? < hex_core::MIN_COW_FREE_BYTES,
        })
    }
    pub(super) fn pool_command(&self, s: &Session, c: C) -> Result<A> {
        use crate::p2::worktree_pool::{WorktreePool, seed_dependencies};
        let git = self.store.worktrees(&self.gate, self.principal(s)?);
        match c {
            C::WarmWorktreePool {
                workspace_scope_id: scope,
                target_slots,
            } => {
                let n = target_slots.unwrap_or(2);
                valid((2..=3).contains(&n))?;
                let owner = self.owner(s, None, Some(scope.clone()))?;
                let path = self.directory(&scope)?;
                let root = self.remember_tree(&git, &owner, &path, None)?;
                let key = root.checkout.spec().common_dir_id().to_string();
                require(scope.as_str() == format!("git-{key}"))?;
                let base = git.managed_base()?;
                crate::upgrade::private(&base)?;
                let low_disk_paused = p2::free(&base)? < hex_core::MIN_COW_FREE_BYTES;
                if !low_disk_paused {
                    let mut pools = self
                        .resources
                        .trees
                        .pools
                        .lock()
                        .map_err(|_| Error::Stopped)?;
                    if !pools.contains_key(&scope) {
                        let mut db = p2::connect(&self.store)?;
                        let mut paths=db.prepare("SELECT worktree_path FROM worktree_pool_slots WHERE workspace_scope_id=? ORDER BY slot_id")?.query_map([&key],|r|r.get::<_,String>(0).map(std::path::PathBuf::from))?.collect::<rusqlite::Result<Vec<_>>>()?;
                        let mut seeded = vec![];
                        if paths.is_empty() {
                            for _ in 0..n {
                                let id = fresh();
                                let dst = base.join(&id);
                                git.create(&root.checkout, &dst, &format!("hx-pool-{id}"))?;
                                for name in ["node_modules", ".venv"] {
                                    if matches!(
                                        seed_dependencies(&path, &dst, name),
                                        Ok(hex_core::CowSeedDecision::Clone)
                                    ) {
                                        seeded.push(dst.clone());
                                    }
                                }
                                paths.push(dst);
                            }
                        }
                        require(
                            paths.iter().all(|p| p.parent() == Some(&base))
                                && self.directory(&scope)? == path,
                        )?;
                        let pool = WorktreePool::warm(&self.store, &mut db, &paths)?;
                        for p in seeded {
                            db.execute(
                                "UPDATE worktree_pool_slots SET cow_seeded=1 WHERE worktree_path=?",
                                [p.to_str().ok_or(Error::Denied)?],
                            )?;
                        }
                        pools.insert(scope.clone(), pool);
                    }
                }
                let R::WorktreePoolStatus { slots, .. } = self.pool_status(s, scope.clone())?
                else {
                    return Err(Error::Invalid);
                };
                Ok(A::WorktreePoolWarmed {
                    workspace_scope_id: scope,
                    slots,
                    low_disk_paused,
                })
            }
            C::ReleaseWorktreePoolSlot {
                workspace_scope_id,
                worktree_id,
            } => {
                let tree = self.access(s, &worktree_id)?;
                require(tree.scope()? == &workspace_scope_id)?;
                let mut pools = self
                    .resources
                    .trees
                    .pools
                    .lock()
                    .map_err(|_| Error::Stopped)?;
                let pool = pools.get_mut(&workspace_scope_id).ok_or(Error::Stale)?;
                let lease = pool.current_lease(tree.checkout.spec().worktree_id())?;
                let _admission = self
                    .store
                    .scm
                    .admission
                    .try_write()
                    .map_err(|_| Error::Denied)?;
                let live = git
                    .inspect(&tree.checkout)
                    .ok()
                    .map(|(_, _, n)| n)
                    .filter(|_| git.busy(&tree.checkout).is_ok_and(|b| !b));
                let pending = self
                    .resources
                    .trees
                    .pending
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .values()
                    .any(|p| p.tree.owner == tree.owner && p.valid());
                let mut trash = false;
                let result = pool.release(
                    &p2::connect(&self.store)?,
                    lease,
                    |_| {
                        let active_turns = live?;
                        (self.cleanup_check)().then_some((
                            core::ReclaimPrecheck {
                                active_turns,
                                unsaved_approvals: pending.into(),
                                ..Default::default()
                            },
                            0,
                        ))
                    },
                    |_, _| {
                        trash = true;
                        Ok(())
                    },
                )?;
                drop(_admission);
                if trash && live == Some(0) && !pending && (self.cleanup_check)() {
                    let _ = git.reclaim(&tree.checkout, core::ReclaimPrecheck::default());
                }
                self.resources
                    .trees
                    .entries
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .remove(&worktree_id);
                Ok(A::WorktreePoolSlotReleased {
                    workspace_scope_id,
                    worktree_id,
                    reused: result == hex_core::PoolReturn::Reused,
                })
            }
            C::CloneRepository {
                clone_id,
                repository_url,
                parent_workspace_scope_id: scope,
                target_dir_name,
                shallow,
            } => {
                let path = self.directory(&scope)?;
                let clone = crate::p2::safe_clone::SafeClone::prepare(
                    &self.gate,
                    self.principal(s)?,
                    &path,
                    &target_dir_name,
                    &repository_url,
                )?
                .shallow(shallow);
                let mut db = p2::connect(&self.store)?;
                let accepted_at_ms = now()?;
                let session=db.query_row("SELECT id FROM workspace_sessions JOIN workspace_bindings USING(generation) WHERE scope=? ORDER BY id LIMIT 1",[scope.as_str()],|r|r.get::<_,String>(0)).ok().map(SessionId::new);
                let gate = self.gate.clone();
                let slot = std::sync::OnceLock::new();
                gate.host_session(s, &slot)?;
                let principal = slot.into_inner().ok_or(Error::Denied)?;
                let store = self.store.clone();
                let changes = self.changes.clone();
                let id = clone_id.clone();
                self.resources.tasks.start("safe-clone", move |cancel| {
                    let publish = |stage, percent, workspace: Option<WorkspaceScope>| {
                        if let Some(sid) = session.clone()
                            && let Ok(updated_at_ms) = now()
                        {
                            let event = CloneProgressEvent {
                                clone_id: id.clone(),
                                stage,
                                percent,
                                message: String::new(),
                                workspace,
                                updated_at_ms,
                            };
                            let _ = store.db.write(move |db| {
                                p2::emit(db, &sid, |seq| StreamDeltaEvent::CloneProgress {
                                    session_id: sid.clone(),
                                    event,
                                    seq,
                                })
                            });
                            changes.notify();
                        }
                    };
                    let mut last = 0;
                    match clone
                        .cancellable(cancel)
                        .execute(&mut db, &gate, &principal, |v| {
                            if v > last {
                                last = v;
                                publish(CloneProgressStage::ReceivingObjects, v, None);
                            }
                        }) {
                        Ok(scope) => publish(CloneProgressStage::Completed, 100, Some(scope)),
                        Err(_) => publish(CloneProgressStage::Failed, last, None),
                    }
                })?;
                Ok(A::RepositoryCloneStarted {
                    clone_id,
                    accepted_at_ms,
                })
            }
            _ => Err(Error::Invalid),
        }
    }
}

#[cfg(test)]
#[test]
fn inv_v47_tail_10_branch_validation() {
    assert!(check_branch("qa46-not-present").is_ok());
    assert!(matches!(
        check_branch("sk-abcdefghijklmnopqrstuvwxyz0123456789"),
        Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
    ));
    assert!(matches!(
        branch_error(Error::Rpc(ErrorCode::NotFound)),
        Error::Public(ErrorCode::NotFound, "Target branch does not exist.")
    ));
}
