//! The private frame contains digests only. Reconstruct the typed decision when the
//! command arrives, and sample the resource again inside the command's transaction.
use super::*;
use rusqlite::OptionalExtension;

const TOOL: &str = "ResolveToolApproval";
const MODE: &str = "SetSessionPermissionMode";
const SETTINGS: &str = "UpdateAppSettings";
const USER_HOOK: &str = "UpsertUserHook";
const PIN_HOOK: &str = "ApproveWorkspaceHookConfig";
const FORCE_TASK: &str = "ForceCloseGroupTask";
const MCP: &str = "AddMcpServer";
const EXTERNAL_MCP: &str = "UpsertExternalMcpServer";
const WORKSPACE_MCP: &str = "ApproveWorkspaceMcpConfig";
const SKILL: &str = "CreateSkill";
const CONFIG_BACKUP: &str = "ApplyConfigBackupImport";
const ECOSYSTEM_IMPORT: &str = "ApplyEcosystemImport";
const PR_CREATE: &str = "CreateGitHubPullRequest";
const PLAN_REVIEW: &str = "ReviewProposedPlan";
const GIT_DISCARD: &str = "DiscardGitWorkingPaths";
const GIT_DROP_STASH: &str = "DropGitStash";
const GIT_PUSH: &str = "PushGitRemote";
const GIT_COMMIT_HOOKS: &str = "CreateGitCommitHooks";

fn git_scope_hash(target: &str) -> Result<(WorkspaceScopeId, Sha256Hex)> {
    let hash = target.strip_prefix("git-").ok_or(Error::Denied)?;
    check(
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
    )?;
    Ok((WorkspaceScopeId::new(target), Sha256Hex::new(hash)))
}

fn parse_stash_expected(expected: &str) -> Result<u32> {
    let inner = expected
        .strip_prefix("stash@{")
        .and_then(|s| s.strip_suffix('}'))
        .ok_or(Error::Denied)?;
    let idx = inner.parse::<u32>().map_err(|_| Error::Denied)?;
    check(format!("stash@{{{idx}}}") == expected)?;
    Ok(idx)
}

fn pr_authority(
    db: &Connection,
    target: &str,
    expected: &str,
    resource: Digest,
) -> Result<(Option<WorkspaceScopeId>, Digest)> {
    check(!target.trim().is_empty() && expected == hex(resource))?;
    let scope: String = db
        .query_row(
            "SELECT b.scope FROM workspace_bindings b
             JOIN workspace_paths p USING(generation)
             WHERE p.directory IN (
               SELECT directory FROM managed_worktrees WHERE id=?1
               UNION
               SELECT directory FROM shared_checkouts WHERE id=?1
             )
             LIMIT 1",
            [target],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Denied)?;
    let managed_state: Option<(String, String)> = db
        .query_row(
            "SELECT head, branch FROM managed_worktrees WHERE id=?1",
            [target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let inner = digest(&(PR_CREATE, &scope, target, managed_state))?;
    Ok((Some(WorkspaceScopeId::new(scope)), inner))
}

fn hex(value: Digest) -> String {
    hex_core::ContentDigest::from_bytes(value).to_hex()
}

fn check(value: bool) -> Result<()> {
    if value { Ok(()) } else { Err(Error::Denied) }
}

fn skill_scope(db: &Connection, target: &str) -> Result<Option<WorkspaceScopeId>> {
    let (tag, rest) = target.split_once(':').ok_or(Error::Denied)?;
    if tag == "global" {
        check(!rest.trim().is_empty())?;
        return Ok(None);
    }
    let (id, name) = rest.split_once(':').ok_or(Error::Denied)?;
    check(!name.trim().is_empty())?;
    match tag {
        "workspace" => Ok(Some(WorkspaceScopeId::new(id))),
        "bot" => {
            Bot::get(db, &BotId::new(id))?;
            Ok(None)
        }
        _ => Err(Error::Denied),
    }
}

fn authority(
    db: &Connection,
    kind: &str,
    target: &str,
    expected: &str,
    resource: Digest,
) -> Result<(Option<String>, Digest)> {
    let (scope, inner) = match kind {
        "SwitchSessionAccount" => {
            let sid = SessionId::new(target);
            SessionSummary::get(db, &sid)?;
            check(expected == hex(resource))?;
            (None, resource)
        }
        TOOL => {
            let (entry, inner) = w3_bots::pending_tool(db, &ToolApprovalId::new(target))?;
            check(entry.rev.get().to_string() == expected && digest(&entry)? == resource)?;
            (entry.workspace_scope_id, inner)
        }
        MODE => {
            let mut session = SessionSummary::get(db, &SessionId::new(target))?;
            workspace::check(db, &session)?;
            sessions::project_labels(db, std::slice::from_mut(&mut session))?;
            check(
                !session.archived
                    && session.updated_at_ms.get().to_string() == expected
                    && digest(&(
                        &session.session_id,
                        &session.target,
                        &session.workspace,
                        session.permission_mode,
                    ))? == resource,
            )?;
            (session.workspace.scope_id().cloned(), resource)
        }
        SETTINGS => {
            check(
                target == "global_app_settings"
                    && expected == hex(resource)
                    && digest(&settings::load(db)?)? == resource,
            )?;
            (None, resource)
        }
        USER_HOOK => {
            check(!target.trim().is_empty())?;
            if expected == "global" {
                (None, resource)
            } else {
                let prior = db
                    .query_row(
                        "SELECT spec_json,updated_at_ms FROM user_hooks WHERE hook_id=?",
                        [target],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                    )
                    .optional()?;
                (
                    Some(WorkspaceScopeId::new(expected)),
                    digest(&(resource, prior))?,
                )
            }
        }
        PIN_HOOK => {
            let scope = WorkspaceScopeId::new(target);
            let pin = user_hooks::snapshot(db, &scope)?.0;
            check(
                pin.sha256.as_str() == expected
                    && digest(&(&scope, &pin.rel_path, pin.dev, pin.ino, &pin.sha256))? == resource,
            )?;
            (Some(scope), resource)
        }
        FORCE_TASK => {
            let task = group_tasks::load_task(db, &GroupTaskId::new(target))?;
            check(
                !task.status.is_closed()
                    && task.rev.get().to_string() == expected
                    && digest(&(
                        &task.task_id,
                        task.rev,
                        &task.session_id,
                        &task.group_id,
                        &task.title,
                    ))? == resource,
            )?;
            let scope = if let Some(sid) = &task.session_id {
                let session = SessionSummary::get(db, sid)?;
                workspace::check(db, &session)?;
                session.workspace.scope_id().cloned()
            } else {
                None
            };
            (scope, resource)
        }
        WORKSPACE_MCP => {
            let scope = WorkspaceScopeId::new(target);
            let root = workspace::persisted_roots(db, &scope)?
                .into_iter()
                .next()
                .ok_or(Error::Denied)?;
            check(workspace::fingerprint(&root.canonical_path)? == root.directory)?;
            let (pin, _) = crate::mcp::registry::snapshot(&root.canonical_path, &scope)?;
            check(pin.sha256.as_str()==expected
                && digest(&(&scope,&pin.rel_path,pin.dev,pin.ino,&pin.sha256))?==resource
                && db.query_row("SELECT EXISTS(SELECT 1 FROM mcp_workspace_approvals WHERE workspace_scope_id=? AND rel_path=? AND dev=? AND ino=? AND sha256=? AND status='pending_approval')",
                    rusqlite::params![target,pin.rel_path,pin.dev.get() as i64,pin.ino.get() as i64,expected], |r|r.get::<_,bool>(0))?)?;
            (Some(scope), resource)
        }
        MCP | EXTERNAL_MCP => {
            check(target == hex(resource))?;
            let scope = (expected != "global").then(|| WorkspaceScopeId::new(expected));
            (scope, resource)
        }
        SKILL => {
            check(
                expected.len() == 64
                    && expected
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            )?;
            (skill_scope(db, target)?, resource)
        }
        CONFIG_BACKUP => {
            check(
                target.len() == 64
                    && target
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    && expected == target,
            )?;
            (None, resource)
        }
        ECOSYSTEM_IMPORT => {
            check(target == hex(resource))?;
            let scope = (expected != "global").then(|| WorkspaceScopeId::new(expected));
            (scope, resource)
        }
        PLAN_REVIEW => {
            let raw: String = db
                .query_row("SELECT body FROM w3_plans WHERE plan=?", [target], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(Error::Denied)?;
            let plan: ProposedPlanCard = decode(raw)?;
            check(
                plan.plan_id.as_str() == target
                    && plan.status == ProposedPlanStatus::Pending
                    && plan.updated_at_ms.to_string() == expected,
            )?;
            let mut session = SessionSummary::get(db, &plan.session_id)?;
            workspace::check(db, &session)?;
            sessions::project_labels(db, std::slice::from_mut(&mut session))?;
            let want_resource = digest(&(
                &session.session_id,
                &plan.plan_id,
                &session.target,
                &session.workspace,
                session.permission_mode,
                plan.updated_at_ms,
            ))?;
            check(!session.archived && want_resource == resource)?;
            (session.workspace.scope_id().cloned(), resource)
        }
        PR_CREATE => pr_authority(db, target, expected, resource)?,
        GIT_DISCARD => {
            let (scope, hash) = git_scope_hash(target)?;
            let want = digest(&(GIT_DISCARD, &scope, &hash, &None::<String>))?;
            check(expected == hash.as_str() && resource == want)?;
            (Some(scope), resource)
        }
        GIT_DROP_STASH => {
            let (scope, hash) = git_scope_hash(target)?;
            let index = parse_stash_expected(expected)?;
            let want = digest(&(GIT_DROP_STASH, &scope, &hash, &index))?;
            check(resource == want)?;
            (Some(scope), resource)
        }
        _ => return Err(Error::Denied),
    };
    let generation = scope.map(|id| workspace::generation(db, &id)).transpose()?;
    Ok((generation, inner))
}

pub(in crate::transport::wire) struct Grant(Approval);

impl Kernel {
    pub(in crate::transport) fn attest(
        &self,
        s: &Session,
        kind: String,
        target: String,
        resource: Digest,
        expected: String,
        decision: Digest,
    ) -> Result<Reply> {
        let app = self.gate.application(s)?;
        let (generation, inner, candidate) = match kind.as_str() {
            MINIMAL => {
                let (rev, outer, inner) = services::minimal_binding(self, s, &target)?;
                if resource != outer || expected != rev.get().to_string() {
                    return Err(Error::Denied);
                }
                (None, inner, None)
            }
            "PrepareAppUpdateRestart" => {
                let status = self.app_update_status()?;
                let UpgradePhase::StagedVerified {
                    target_version: staged_ver,
                    binary_digest,
                } = &status.phase
                else {
                    return Err(Error::Denied);
                };
                let want_resource = digest(&(
                    "PrepareAppUpdateRestart",
                    &status.current_version,
                    staged_ver,
                    binary_digest,
                ))?;
                let want_decision =
                    digest(&("PrepareAppUpdateRestart", staged_ver, binary_digest))?;
                if target != *staged_ver
                    || expected != binary_digest.as_str()
                    || resource != want_resource
                    || decision != want_decision
                {
                    return Err(Error::Denied);
                }
                (None, want_resource, None)
            }
            "BackendUpdateConfirm" => {
                let plan = w3_runtime::approval_plan(self, s, &BackendUpdatePlanId::new(&target))?;
                if !plan.runnable
                    || update_resource(&plan)? != resource
                    || plan.expected_pin.as_str() != expected
                    || update_decision(&plan)? != decision
                {
                    return Err(Error::Denied);
                }
                (None, digest(&plan)?, None)
            }
            "NeedsYouHookApproval" | "NeedsYouRecoveryConfirm" => {
                let entry = w3_bots::needs_entry(self, s, &NeedsYouEntryId::new(&target))?;
                if !entry.requires_host_approval_receipt
                    || digest(&entry)? != resource
                    || entry.rev.get().to_string() != expected
                {
                    return Err(Error::Denied);
                }
                let candidate = match (&entry.detail, kind.as_str()) {
                    (NeedsYouDetail::HookApproval { .. }, "NeedsYouHookApproval") => None,
                    (NeedsYouDetail::RecoveryCheckpoint { .. }, "NeedsYouRecoveryConfirm") => {
                        Some(CommandId::new(fresh()))
                    }
                    _ => return Err(Error::Denied),
                };
                let inner = w3_bots::needs_resource(self, s, &entry)?;
                (
                    self.receipt_scope(s, entry.workspace_scope_id)?.generation,
                    inner,
                    candidate,
                )
            }
            PR_CREATE => {
                let (id, pin) = (target.clone(), expected.clone());
                let (scope, inner) = self
                    .store
                    .db
                    .call(move |db| pr_authority(db, &id, &pin, resource))?;
                let scope_id = scope.ok_or(Error::Denied)?;
                let R::WorktreeList { worktrees, .. } = self.worktree_list(s, scope_id.clone())?
                else {
                    return Err(Error::Denied);
                };
                let tree = worktrees
                    .into_iter()
                    .find(|w| w.worktree_id.as_str() == target && w.workspace_scope_id == scope_id)
                    .ok_or(Error::Denied)?;
                if tree.lifecycle != WorktreeLifecycle::Active || tree.head_oid.is_none() {
                    return Err(Error::Denied);
                }
                let path = self.directory(&scope_id)?;
                let remote = crate::scm::resolve_origin_remote(&path)?.ok_or(Error::Denied)?;
                let want_resource = digest(&(
                    PR_CREATE,
                    &scope_id,
                    &tree.worktree_id,
                    &remote.host,
                    &remote.owner,
                    &remote.repo,
                    &tree.branch_name,
                    &tree.head_oid,
                ))?;
                if want_resource != resource || expected != hex(want_resource) {
                    return Err(Error::Denied);
                }
                let generation = self
                    .store
                    .db
                    .call(move |db| workspace::generation(db, &scope_id))?;
                (Some(generation), inner, None)
            }
            GIT_PUSH | GIT_COMMIT_HOOKS => {
                let (scope, hash) = git_scope_hash(&target)?;
                let want = digest(&(kind.as_str(), &scope, &hash, &None::<String>))?;
                if expected != hash.as_str() || resource != want {
                    return Err(Error::Denied);
                }
                let scope_for_db = scope.clone();
                let generation = self
                    .store
                    .db
                    .call(move |db| workspace::generation(db, &scope_for_db))?;
                let repo_dir = self.directory(&scope)?;
                let roots = crate::scm::lease_order::resolve_git_roots(&repo_dir)?;
                let hook_scope = if kind == GIT_PUSH {
                    crate::scm::GitHookScope::Push
                } else {
                    crate::scm::GitHookScope::Commit
                };
                let bundle = crate::scm::scan_git_hooks(
                    &repo_dir,
                    std::path::Path::new(&roots.canonical_common_dir),
                    hook_scope,
                )?;
                let inner = digest(&(kind.as_str(), &scope, &bundle.combined_digest))?;
                (Some(generation), inner, None)
            }
            _ => {
                let (name, id, pin) = (kind.clone(), target.clone(), expected.clone());
                let (generation, inner) = self
                    .store
                    .db
                    .call(move |db| authority(db, &name, &id, &pin, resource))?;
                (generation, inner, None)
            }
        };
        let scope = Scope {
            app,
            epoch: self.epoch,
            generation,
        };
        let mut map = self.receipts.approvals.lock().map_err(|_| Error::Denied)?;
        map.retain(|_, a| a.until > Instant::now());
        if kind == MINIMAL
            && map
                .values()
                .any(|a| a.kind == MINIMAL && a.scope.app == app && a.target == target)
        {
            return Err(Error::Denied);
        }
        valid(map.len() < 128)?;
        let receipt = Uuid::now_v7();
        map.insert(
            receipt,
            Approval {
                inner,
                candidate,
                scope,
                until: Instant::now() + Duration::from_secs(30),
                kind,
                target,
                resource,
                expected,
                decision,
            },
        );
        Ok(Reply::ApprovalAttested(receipt))
    }

    pub(in crate::transport::wire) fn take_grant(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
    ) -> Result<Grant> {
        let a = self.pop_approval(receipt)?;
        check(
            a.scope.app == self.gate.application(s)?
                && a.scope.epoch == self.epoch
                && a.until > Instant::now(),
        )?;
        Ok(Grant(a))
    }
}

impl Grant {
    pub(in crate::transport::wire) fn check_pin(&self, pin: &HookWorkspaceApproval) -> Result<()> {
        check(
            self.0.kind == PIN_HOOK
                && self.0.resource
                    == digest(&(
                        &pin.workspace_scope_id,
                        &pin.rel_path,
                        pin.dev,
                        pin.ino,
                        &pin.sha256,
                    ))?,
        )
    }
    pub(in crate::transport::wire) fn consume(self, db: &Connection, c: &C) -> Result<()> {
        let a = self.0;
        check(!db.is_autocommit())?;
        let decision = match c {
            C::ResolveToolApproval {
                session_id,
                approval_id,
                resolution,
                note,
                ..
            } => {
                check(a.kind == TOOL && a.target == approval_id.as_str())?;
                let note = note.as_ref().filter(|n| !n.trim().is_empty());
                digest(&(TOOL, session_id, approval_id, resolution, note))?
            }
            C::SetSessionPermissionMode {
                session_id, mode, ..
            } => {
                check(a.kind == MODE && a.target == session_id.as_str())?;
                digest(&(MODE, session_id, mode))?
            }
            C::UpdateAppSettings { patch, .. } => {
                check(a.kind == SETTINGS)?;
                digest(&(SETTINGS, patch))?
            }
            C::UpsertUserHook {
                spec,
                host_approval_receipt_id: None,
            } => {
                check(
                    a.kind == USER_HOOK
                        && a.target == spec.hook_id
                        && match &spec.scope {
                            UserHookScope::UserGlobal => a.expected == "global",
                            UserHookScope::Workspace { workspace_scope_id } => {
                                a.expected == workspace_scope_id.as_str()
                                    && a.scope.generation.is_some()
                            }
                        }
                        && spec.enabled
                        && a.resource == digest(spec)?,
                )?;
                digest(&(USER_HOOK, c))?
            }
            C::ApproveWorkspaceHookConfig {
                workspace_scope_id,
                rel_path,
                expected_sha256,
                host_approval_receipt_id: None,
            } => {
                check(
                    a.kind == PIN_HOOK
                        && a.target == workspace_scope_id.as_str()
                        && rel_path == crate::hooks::registry::CONFIG
                        && a.expected == expected_sha256.as_str(),
                )?;
                digest(&(PIN_HOOK, c))?
            }
            C::UpdateGroupTask {
                task_id,
                expected_rev,
                force_reason: Some(_),
                host_approval_receipt_id: None,
                ..
            } => {
                check(
                    a.kind == FORCE_TASK
                        && a.target == task_id.as_str()
                        && a.expected == expected_rev.get().to_string(),
                )?;
                digest(&(FORCE_TASK, c))?
            }
            C::UpsertExternalMcpServer { input, .. } => {
                check(
                    a.kind == EXTERNAL_MCP
                        && a.resource == digest(input)?
                        && a.expected
                            == input
                                .workspace_scope_id
                                .as_ref()
                                .map_or("global", |id| id.as_str()),
                )?;
                digest(&(EXTERNAL_MCP, input))?
            }
            C::ApproveWorkspaceMcpConfig {
                workspace_scope_id,
                rel_path,
                expected_sha256,
                ..
            } => {
                check(
                    a.kind == WORKSPACE_MCP
                        && a.target == workspace_scope_id.as_str()
                        && rel_path == ".mcp.json"
                        && a.expected == expected_sha256.as_str(),
                )?;
                digest(&(WORKSPACE_MCP, a.resource))?
            }
            C::AddMcpServer {
                name,
                transport,
                workspace_scope_id,
                shared_across_sessions,
                idle_timeout_ms,
                max_rss_bytes,
                secret_refs,
                ..
            } => {
                let spec = (
                    name,
                    transport,
                    workspace_scope_id,
                    shared_across_sessions,
                    idle_timeout_ms,
                    max_rss_bytes,
                    secret_refs,
                );
                check(
                    a.kind == MCP
                        && a.resource == digest(&spec)?
                        && a.expected
                            == workspace_scope_id
                                .as_ref()
                                .map_or("global", |id| id.as_str()),
                )?;
                digest(&(MCP, spec))?
            }
            C::CreateSkill {
                name,
                trigger_description,
                scope,
                body_markdown,
                slash_command,
                lifecycle_hook,
                ..
            } => {
                let target = match scope {
                    SkillScope::Global => format!("global:{name}"),
                    SkillScope::Workspace { workspace_scope_id } => {
                        format!("workspace:{workspace_scope_id}:{name}")
                    }
                    SkillScope::Bot { bot_id } => format!("bot:{bot_id}:{name}"),
                };
                check(
                    a.kind == SKILL
                        && a.target == target
                        && a.expected == hex_core::sha256(body_markdown.as_bytes()).to_hex()
                        && a.resource
                            == digest(&(
                                name,
                                trigger_description,
                                scope,
                                body_markdown,
                                slash_command,
                                lifecycle_hook,
                            ))?,
                )?;
                digest(&(
                    SKILL,
                    name,
                    trigger_description,
                    scope,
                    body_markdown,
                    slash_command,
                    lifecycle_hook,
                ))?
            }
            C::ReviewProposedPlan {
                session_id,
                plan_id,
                approved,
                revision_note,
                transition_to_mode,
                ..
            } => {
                check(a.kind == PLAN_REVIEW && a.target == plan_id.as_str() && *approved)?;
                digest(&(
                    PLAN_REVIEW,
                    session_id,
                    plan_id,
                    approved,
                    revision_note,
                    transition_to_mode,
                ))?
            }
            C::CreateGitHubPullRequest {
                workspace_scope_id,
                worktree_id,
                title,
                body,
                base_branch,
                draft,
                ..
            } => {
                check(
                    a.kind == PR_CREATE
                        && a.target == worktree_id.as_str()
                        && a.expected == hex(a.resource),
                )?;
                let live_gen = workspace::generation(db, workspace_scope_id)?;
                check(a.scope.generation.as_deref() == Some(live_gen.as_str()))?;
                digest(&(
                    PR_CREATE,
                    workspace_scope_id,
                    worktree_id,
                    title,
                    body,
                    base_branch,
                    draft,
                ))?
            }
            C::DiscardGitWorkingPaths {
                workspace_scope_id,
                rel_paths,
                include_untracked,
                ..
            } => {
                let (_, hash) = git_scope_hash(workspace_scope_id.as_str())?;
                check(
                    a.kind == GIT_DISCARD
                        && a.target == workspace_scope_id.as_str()
                        && a.expected == hash.as_str(),
                )?;
                digest(&(
                    GIT_DISCARD,
                    workspace_scope_id,
                    rel_paths,
                    include_untracked,
                ))?
            }
            C::RunGitStashOp {
                workspace_scope_id,
                stash_op: GitStashOp::Drop { index, .. },
            } => {
                check(
                    a.kind == GIT_DROP_STASH
                        && a.target == workspace_scope_id.as_str()
                        && a.expected == format!("stash@{{{index}}}"),
                )?;
                digest(&(GIT_DROP_STASH, workspace_scope_id, index))?
            }
            _ => return Err(Error::Denied),
        };
        check(decision == a.decision)?;
        let (generation, inner) = authority(db, &a.kind, &a.target, &a.expected, a.resource)
            .map_err(|_| Error::Denied)?;
        check(a.until > Instant::now() && a.scope.generation == generation && a.inner == inner)
    }

    pub(in crate::transport::wire) fn consume_git_hooks(
        self,
        db: &Connection,
        c: &C,
        live_hook_digest: &str,
    ) -> Result<()> {
        let a = self.0;
        check(!db.is_autocommit())?;
        let (want_kind, scope_id, decision) = match c {
            C::RunGitSyncOp {
                workspace_scope_id,
                sync_op:
                    GitSyncOp::Push {
                        force_with_lease,
                        set_upstream,
                    },
                ..
            } => (
                GIT_PUSH,
                workspace_scope_id,
                digest(&(GIT_PUSH, workspace_scope_id, force_with_lease, set_upstream))?,
            ),
            C::CreateGitCommit {
                workspace_scope_id,
                message,
                amend,
                skip_hooks,
                ..
            } => (
                GIT_COMMIT_HOOKS,
                workspace_scope_id,
                digest(&(
                    GIT_COMMIT_HOOKS,
                    workspace_scope_id,
                    message,
                    amend,
                    skip_hooks,
                ))?,
            ),
            _ => return Err(Error::Denied),
        };
        let (_, hash) = git_scope_hash(scope_id.as_str())?;
        let want_resource = digest(&(want_kind, scope_id, &hash, &None::<String>))?;
        let want_inner = digest(&(want_kind, scope_id, live_hook_digest))?;
        let live_gen = workspace::generation(db, scope_id)?;
        check(
            a.kind == want_kind
                && a.target == scope_id.as_str()
                && a.expected == hash.as_str()
                && a.resource == want_resource
                && a.decision == decision
                && a.inner == want_inner
                && a.scope.generation.as_deref() == Some(live_gen.as_str())
                && a.until > Instant::now(),
        )
    }
}
