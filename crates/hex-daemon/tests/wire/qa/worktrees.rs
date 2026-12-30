use super::*;

fn switch(id: &WorktreeId) -> C {
    C::SwitchWorktreeBranch {
        worktree_id: id.clone(),
        branch_name: "qa-second".into(),
    }
}
#[test]
fn qa_parent_checkout() -> Test {
    use WorktreeReclaimStage::*;
    let h = home()?;
    let main = repo(h.path())?;
    git(&main, &["branch", "qa-second"])?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?;
    let shared = trees(&mut d.client()?, scope)?.remove(0);
    let id = create_tree(&d, scope)?;
    let list = trees(&mut d.client()?, scope)?;
    assert_eq!(list[0].branch_name, "main");
    assert_eq!(
        list.iter()
            .find(|t| t.branch_name == "qa-review")
            .ok_or("tree")?
            .worktree_id,
        id
    );
    let path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("tree")??
        .path();
    assert_eq!(branch(&path)?, "qa-review");
    // UI sends TombstoneToTrash directly for the primary row.
    let response = reclaim(&mut d.client()?, &shared.worktree_id, TombstoneToTrash)?;
    writeln!(
        std::io::stderr(),
        "main reclaim {}",
        serde_json::to_string(&response)?
    )?;
    assert_eq!(response, WorktreeReclaimOutcome::RejectedSharedCheckout);
    let result = d.client()?.call(switch(&id))?;
    writeln!(
        std::io::stderr(),
        "switch={result:?} git={}",
        branch(&path)?
    )?;
    assert!(
        matches!(result,Ok(A::WorktreeSwitched{worktree}) if worktree.worktree_id==id&&worktree.branch_name=="qa-second")
    );
    assert_eq!(branch(&path)?, "qa-second");
    assert_eq!(branch(&main)?, "main");
    for stage in [BeginQuiesce, TombstoneToTrash, CompleteReap] {
        assert!(matches!(
            reclaim(&mut d.client()?, &id, stage)?,
            WorktreeReclaimOutcome::Transitioned { .. }
        ));
    }
    assert!(!path.exists());
    assert_eq!(branch(&main)?, "main");
    d.stop()
}

#[test]
fn qa_reselect_without_refresh() -> Test {
    reselect(false)
}
#[test]
fn qa_reselect_with_refresh() -> Test {
    reselect(true)
}
fn reselect(refresh: bool) -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    git(&main, &["branch", "qa-second"])?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?;
    let primary = trees(&mut d.client()?, scope)?.remove(0);
    let id = create_tree(&d, scope)?;
    let list = trees(&mut d.client()?, scope)?;
    assert_eq!(list[0].branch_name, "main");
    assert_eq!(
        list.iter()
            .find(|t| t.branch_name == "qa-review")
            .ok_or("tree")?
            .worktree_id,
        id
    );
    let path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("tree")??
        .path();
    assert_eq!(pick(&d, &path)?.scope_id(), Some(scope));
    if refresh {
        assert!(
            trees(&mut d.client()?, scope)?
                .iter()
                .any(|t| t.worktree_id == id)
        );
    }
    let result = d.client()?.call(switch(&id))?;
    writeln!(
        std::io::stderr(),
        "after explicit selection, refresh={refresh}: {result:?}"
    )?;
    assert!(matches!(result, Ok(A::WorktreeSwitched { .. })));
    assert_eq!(branch(&path)?, "qa-second");
    assert_eq!(
        reclaim(
            &mut d.client()?,
            &primary.worktree_id,
            WorktreeReclaimStage::TombstoneToTrash
        )?,
        WorktreeReclaimOutcome::RejectedSharedCheckout
    );
    d.stop()
}

#[test]
fn qa_review_hook() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?;
    let id = create_tree(&d, scope)?;
    let listing = trees(&mut d.client()?, scope)?;
    let first = &listing[0];
    assert_eq!(first.branch_name, "main");
    let failed = d.client()?.call(switch(&id))?;
    assert!(failed.is_err()); // qa-second not created in this fixture
    assert_eq!(
        reclaim(
            &mut d.client()?,
            &first.worktree_id,
            WorktreeReclaimStage::TombstoneToTrash
        )?,
        WorktreeReclaimOutcome::RejectedSharedCheckout
    );
    let script = b"echo offline >must-not-run\n";
    for present in [false, true] {
        if present {
            fs::write(main.join(".git/hooks/post-checkout"), script)?;
        }
        let cmd = C::PrepareScmHookPlan {
            worktree_id: first.worktree_id.clone(),
            action: ScmHookActionKind::WorktreeSetup {
                setup_label: first.display_label.clone(),
            },
            hooks_enabled_by_user: true,
        };
        let A::ScmHookPlanPrepared {
            plan,
            requires_human_approval,
        } = d.client()?.cmd(cmd)?
        else {
            return Err("plan".into());
        };
        writeln!(
            std::io::stderr(),
            "hooks={} digest={}",
            plan.hooks.len(),
            plan.combined_digest.as_str()
        )?;
        assert!(
            requires_human_approval && plan.hooks_enabled_by_user && plan.expires_at_ms.is_some()
        );
        assert_eq!(plan.worktree_id, first.worktree_id);
        assert_eq!(plan.combined_digest.as_str().len(), 64);
        assert_eq!(plan.hooks.len(), usize::from(present));
        if present {
            let item = &plan.hooks[0];
            assert_eq!(item.kind, ScmHookKind::PostCheckout);
            assert_eq!(
                item.identity.sha256.as_str(),
                hex_core::sha256(script).to_hex()
            );
            assert!(item.preview_summary.contains("offline"));
        }
        let execute = C::ExecuteApprovedScmHook {
            plan_id: plan.plan_id,
            worktree_id: plan.worktree_id,
            expected_combined_digest: plan.combined_digest,
            verified_identities: plan.hooks.into_iter().map(|h| h.identity).collect(),
            hooks_enabled_by_user: true,
        };
        let mut peer = d.client()?;
        peer.send(&ClientFrame::Command {
            request_id: "execute".into(),
            command: execute,
        })?;
        let denied: ServerFrame = peer.read()?;
        writeln!(std::io::stderr(), "{}", serde_json::to_string(&denied)?)?;
        assert!(
            matches!(denied,ServerFrame::Error{request_id:Some(id),error,..}
            if id.as_str()=="execute" && error.code==ErrorCode::Unauthorized
            && error.message.contains("native host") && error.details.is_none())
        );
        assert!(!main.join("must-not-run").exists());
    }
    d.stop()
}

#[test]
fn qa_scm_is_not_a_directory_grant() -> Test {
    use WorktreeReclaimStage::*;
    let h = home()?;
    let main = repo(h.path())?;
    git(&main, &["branch", "qa-second"])?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?;
    let id = create_tree(&d, scope)?;
    let base = h.path().join(".hexagon-worktrees");
    let path = fs::read_dir(&base)?.next().ok_or("tree")??.path();
    let external = base.join("external");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "external",
            external.to_str().ok_or("path")?,
        ],
    )?;
    let list = trees(&mut d.client()?, scope)?;
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|t| t.branch_name != "external"));
    let primary = list[0].worktree_id.clone();
    let tty = terminal(&mut d.client()?, None, Some(scope.clone()))?;
    let mut stream = output(&d, &tty)?;
    write(&mut d.client()?, &tty, "pwd -P; exit 0\n")?;
    assert!(
        matches!(pty_event(&mut stream,1)?,E::OutputChunk{data,..} if data.trim()==main.canonicalize()?.to_str().ok_or("main")?)
    );
    assert!(matches!(
        pty_event(&mut stream, 2)?,
        E::Exited {
            exit_code: Some(0),
            ..
        }
    ));
    let fake = WorkspaceScopeId::new(format!(
        "dir-{}",
        hex_core::sha256(path.canonicalize()?.as_os_str().as_encoded_bytes()).to_hex()
    ));
    assert!(terminal(&mut d.client()?, None, Some(fake.clone())).is_err());
    refused(
        &d,
        Q::ListMcpServers {
            workspace_scope_id: Some(fake.clone()),
        },
        ErrorCode::Unauthorized,
    )?;
    assert_eq!(
        d.client()?.call(note(
            MemoryScope::Workspace { scope_id: fake },
            None,
            "local rule"
        ))?,
        Err(ErrorCode::UnboundWorkspaceMemoryDenied)
    );

    // Both directions of the Git registration matter, even with a live
    // generation, unchanged branch, and the correct common directory.
    let admin = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"])?);
    let back = admin.join("gitdir");
    let saved = fs::read(&back)?;
    fs::write(&back, "not-the-checkout")?;
    assert_eq!(d.client()?.call(switch(&id))?, Err(ErrorCode::Unauthorized));
    fs::write(&back, saved)?;
    let moved = base.join("old");
    fs::rename(&path, &moved)?;
    std::os::unix::fs::symlink(&moved, &path)?;
    assert_eq!(d.client()?.call(switch(&id))?, Err(ErrorCode::Unauthorized));
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    fs::copy(moved.join(".git"), path.join(".git"))?;
    assert_eq!(d.client()?.call(switch(&id))?, Err(ErrorCode::Unauthorized));
    fs::remove_file(path.join(".git"))?;
    fs::remove_dir(&path)?;
    fs::rename(&moved, &path)?;
    assert_eq!(branch(&path)?, "qa-review");
    // A different launcher with a valid application proof cannot consume
    // another data root's remembered tree or learn the primary's kind.
    let home2 = home()?;
    let other = desktop(home2.path())?;
    pick(&other, &main)?;
    assert_eq!(trees(&mut other.client()?, scope)?.len(), 1);
    let reject = |who: &Daemon| -> Test {
        assert_eq!(
            who.client()?.call(switch(&id))?,
            Err(ErrorCode::Unauthorized)
        );
        assert_eq!(
            who.client()?.call(C::ReclaimManagedWorktree {
                worktree_id: primary.clone(),
                stage: TombstoneToTrash
            })?,
            Err(ErrorCode::Unauthorized)
        );
        Ok(())
    };
    reject(&other)?;
    other.stop()?;
    // A formerly valid owner no longer proves even the category of a
    // checkout after replacement. Neither failure mutates the repository.
    let moved = main.with_file_name("moved");
    fs::rename(&main, &moved)?;
    fs::create_dir(&main)?;
    reject(&d)?;
    fs::remove_dir(&main)?;
    fs::rename(&moved, &main)?;
    git(&path, &["switch", "-q", "-c", "manual"])?;
    // INV-V46-GIT-01. An authorized checkout with branch drift is a conflict.
    assert_eq!(d.client()?.call(switch(&id))?, Err(ErrorCode::Conflict));
    assert_eq!(branch(&path)?, "manual");
    git(&path, &["switch", "-q", "qa-review"])?;
    // Delegated hook review may inspect the hook inventory, never
    // arbitrary script bytes in a directory the user did not pick.
    fs::write(path.join("setup"), "echo no >marker\n")?;
    assert!(hook(&mut d.client()?, &id).is_err());
    assert!(!path.join("marker").exists());
    let chosen = pick(&d, &external)?;
    let row = trees(&mut d.client()?, chosen.scope_id().ok_or("external")?)?.remove(0);
    assert_eq!(row.kind, CheckoutKind::SharedCheckout);
    assert_eq!(
        reclaim(&mut d.client()?, &row.worktree_id, TombstoneToTrash)?,
        WorktreeReclaimOutcome::RejectedSharedCheckout
    );
    assert_eq!(branch(&external)?, "external");
    d.client()?.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    reject(&d)?;
    let second = h.path().join("other");
    fs::create_dir(&second)?;
    let unrelated = repo(&second)?;
    pick(&d, &unrelated)?;
    reject(&d)?;
    assert_eq!(branch(&path)?, "qa-review");
    d.stop()
}

#[test]
fn qa_hook_expiry_and_rebind() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    fs::write(main.join("setup"), "echo approved >verified\n")?;
    fs::create_dir_all(h.path().join(".hexagon/v2"))?;
    let mut host = Host::start(
        &h.path().join(".hexagon/v2/run"),
        HostServices::default().with_review(|_| true),
    )?;
    let prepare = || -> Test<(WorkspaceScopeId, C)> {
        let scope = bind(&mut host.client()?, &main)?;
        let tree = trees(&mut host.client()?, &scope)?.remove(0);
        Ok((scope, hook(&mut host.client()?, &tree.worktree_id)?))
    };
    let (scope, revoked) = prepare()?;
    host.client()?.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    let (again, expired) = prepare()?;
    assert_eq!(scope, again);
    assert_eq!(host.client()?.call(revoked)?, Err(ErrorCode::Unauthorized));
    std::thread::sleep(Duration::from_secs(30));
    assert_eq!(host.client()?.call(expired)?, Err(ErrorCode::Unauthorized));
    assert!(!main.join("verified").exists());
    let (_, fresh) = prepare()?;
    assert!(matches!(
        host.client()?.cmd(fresh)?,
        A::ScmHookExecuted {
            outcome: HookExecutionOutcome::ExecutedApproved { .. }
        }
    ));
    assert_eq!(fs::read_to_string(main.join("verified"))?, "approved\n");
    host.stop()
}

// An independently selected linked checkout retains the existing metadata-
// only creation path. It is not a picked primary and cannot delegate writes.
#[test]
fn qa_linked_source_metadata_only() -> Test {
    let h = home()?;
    let main = repo(h.path())?;
    git(&main, &["branch", "qa-second"])?;
    let linked = main.with_file_name("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().ok_or("linked")?,
        ],
    )?;
    let d = desktop(h.path()).map_err(|e| format!("launch: {e}"))?;
    let chosen = pick(&d, &linked).map_err(|e| format!("bind: {e}"))?;
    let scope = chosen.scope_id().ok_or("linked scope")?;
    let id = create_tree(&d, scope).map_err(|e| format!("create: {e}"))?;
    let list = trees(&mut d.client()?, scope).map_err(|e| format!("list: {e}"))?;
    assert!(
        list.iter()
            .any(|t| t.worktree_id == id && t.destructive_git_blocked)
    );
    assert_eq!(d.client()?.call(switch(&id))?, Err(ErrorCode::Unauthorized));
    d.stop()
}

#[test]
fn qa_preview_does_not_request_execution_consent_for_unpicked_tree() -> Test {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let h = home()?;
    let main = repo(h.path())?;
    let root = h.path().join(".hexagon/v2");
    fs::create_dir_all(&root)?;
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let mut host = Host::start(
        &root.join("run"),
        HostServices::default().with_review(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            false
        }),
    )?;
    let scope = bind(&mut host.client()?, &main)?;
    let A::WorktreeCreated { worktree } = host.client()?.cmd(C::CreateManagedWorktree {
        workspace_scope_id: scope,
        branch_name: "qa-review".into(),
        base_ref: None,
        account_scope: None,
    })?
    else {
        return Err("create".into());
    };
    let A::ScmHookPlanPrepared { plan, .. } = host.client()?.cmd(C::PrepareScmHookPlan {
        worktree_id: worktree.worktree_id,
        action: ScmHookActionKind::WorktreeSetup {
            setup_label: worktree.display_label,
        },
        hooks_enabled_by_user: true,
    })?
    else {
        return Err("plan".into());
    };
    let execute = C::ExecuteApprovedScmHook {
        plan_id: plan.plan_id,
        worktree_id: plan.worktree_id,
        expected_combined_digest: plan.combined_digest,
        verified_identities: plan.hooks.into_iter().map(|h| h.identity).collect(),
        hooks_enabled_by_user: true,
    };
    assert_eq!(host.client()?.call(execute)?, Err(ErrorCode::Unauthorized));
    assert_eq!(count.load(Ordering::SeqCst), 0);
    host.stop()
}

// The first click is either the frozen UI's single middle stage, or the
// complete sequence. Never "repair" a failed click on the same checkout.
#[test]
fn r2_reclaim() -> Test {
    use WorktreeLifecycle as Life;
    use WorktreeReclaimOutcome as Outcome;
    use WorktreeReclaimStage::*;
    for staged in [false, true] {
        let h = home()?;
        let main = repo(h.path())?.canonicalize()?;
        git(&main, &["branch", "qa-second"])?;
        assert!(git(&main, &["remote"])?.is_empty());
        let head = git(&main, &["rev-parse", "HEAD"])?;
        let list = || git(&main, &["worktree", "list", "--porcelain"]);
        let baseline = list()?;
        let d = desktop(h.path())?;
        let w = pick(&d, &main)?;
        let scope = w.scope_id().ok_or("scope")?;
        let shared = trees(&mut d.client()?, scope)?.remove(0);
        assert_eq!(shared.kind, CheckoutKind::SharedCheckout);
        assert_eq!(
            reclaim(&mut d.client()?, &shared.worktree_id, TombstoneToTrash)?,
            Outcome::RejectedSharedCheckout
        );
        for name in ["qa-fresh", "qa-review"] {
            let A::WorktreeCreated { worktree } = d.client()?.cmd(C::CreateManagedWorktree {
                workspace_scope_id: scope.clone(),
                branch_name: name.into(),
                base_ref: None,
                account_scope: None,
            })?
            else {
                return Err("create".into());
            };
            let id = worktree.worktree_id;
            assert_eq!(worktree.kind, CheckoutKind::ManagedWorktree);
            assert_eq!(&worktree.workspace_scope_id, scope);
            assert_eq!(worktree.lifecycle, Life::Active);
            let path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .find(|p| branch(p).as_deref().ok() == Some(name))
                .ok_or("missing checkout")?
                .canonicalize()?;
            let admin = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"])?);
            assert!(admin.starts_with(main.join(".git/worktrees")));
            let target = if name == "qa-review" {
                assert!(
                    matches!(d.client()?.cmd(switch(&id))?,A::WorktreeSwitched{worktree} if worktree.worktree_id==id && worktree.branch_name=="qa-second")
                );
                "qa-second"
            } else {
                name
            };
            assert_eq!(branch(&path)?, target);
            assert_eq!(git(&path, &["rev-parse", "HEAD"])?, head);
            assert!(git(&path, &["status", "--porcelain"])?.is_empty());
            let before = list()?;
            assert!(before.contains(&format!(
                "worktree {}\nHEAD {head}\nbranch refs/heads/{target}",
                path.display()
            )));
            let step = |stage| -> Test<Result<WorktreeReclaimOutcome, ErrorCode>> {
                // Same launcher grant, separate authenticated RPC sockets.
                // No UI session id or workspace path travels in this command.
                let mut c = d.client()?;
                c.0.set_read_timeout(Some(Duration::from_secs(3)))?;
                let start = Instant::now();
                let reply = c.call(C::ReclaimManagedWorktree {
                    worktree_id: id.clone(),
                    stage,
                })?;
                writeln!(
                    std::io::stderr(),
                    "{target} {stage:?} {:?} {reply:?}",
                    start.elapsed()
                )?;
                match reply {
                    Ok(A::WorktreeReclaimed {
                        worktree_id,
                        outcome,
                    }) if worktree_id == id => Ok(Ok(outcome)),
                    Err(e) => Ok(Err(e)),
                    _ => Err("uncorrelated reclaim".into()),
                }
            };
            if !staged {
                let response = step(TombstoneToTrash)?;
                assert_eq!(list()?, before);
                assert!(path.is_dir() && admin.is_dir());
                assert!(
                    trees(&mut d.client()?, scope)?
                        .iter()
                        .any(|t| t.worktree_id == id && t.lifecycle == Life::Active)
                );
                assert_eq!(response, Err(ErrorCode::Conflict));
                continue;
            }
            assert_eq!(
                step(BeginQuiesce)?,
                Ok(Outcome::Transitioned {
                    lifecycle: Life::Quiescing
                })
            );
            assert!(
                trees(&mut d.client()?, scope)?
                    .iter()
                    .any(|t| t.worktree_id == id && t.lifecycle == Life::Quiescing)
            );
            assert_eq!(list()?, before);
            assert!(matches!(
                step(TombstoneToTrash)?,
                Ok(Outcome::Transitioned {
                    lifecycle: Life::TombstonedInTrash { .. }
                })
            ));
            assert_eq!(list()?, baseline);
            assert!(!path.try_exists()? && !admin.try_exists()?);
            let receipt = step(CompleteReap)?;
            assert!(matches!(
                receipt,
                Ok(Outcome::Transitioned {
                    lifecycle: Life::Reaped { .. }
                })
            ));
            assert_eq!(step(CompleteReap)?, receipt);
            assert_eq!(trees(&mut d.client()?, scope)?, vec![shared.clone()]);
            assert_eq!(list()?, baseline);
            assert!(
                !h.path()
                    .join(".hexagon/v2/trash/worktrees")
                    .join(id.as_str())
                    .try_exists()?
            );
            assert!(main.join(".git/hex-retired").join(id.as_str()).is_dir());
        }
        assert_eq!(branch(&main)?, "main");
        assert_eq!(git(&main, &["rev-parse", "HEAD"])?, head);
        assert_eq!(
            list()?.matches("worktree ").count(),
            if staged { 1 } else { 3 }
        );
        d.stop()?;
    }
    Ok(())
}

#[test]
fn inv_v410_sec11_reclaim_checks_current_every_stage() -> Test {
    use WorktreeReclaimStage::*;
    let h = home()?;
    let main = repo(h.path())?;
    let external = h.path().join("external");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "external",
            external.to_str().ok_or("path")?,
        ],
    )?;
    let d = desktop(h.path())?;
    let w = pick(&d, &main)?;
    let scope = w.scope_id().ok_or("scope")?;
    let id = create_tree(&d, scope)?;
    let path = fs::read_dir(h.path().join(".hexagon-worktrees"))?
        .next()
        .ok_or("tree")??
        .path();
    let mut peer = d.client()?;
    for (current, name) in [(&external, "external"), (&path, "qa-review")] {
        assert_eq!(pick(&d, current)?.scope_id(), Some(scope));
        let list = trees(&mut peer, scope)?;
        for branch_name in ["main", "external", "qa-review"] {
            let row = list
                .iter()
                .find(|r| r.branch_name == branch_name)
                .ok_or("missing checkout")?;
            assert_eq!(row.is_main, Some(branch_name == "main"));
            assert_eq!(row.is_current, Some(branch_name == name));
            if branch_name == "qa-review" && name != "qa-review" {
                continue;
            }
            for stage in [BeginQuiesce, AbortQuiesce, TombstoneToTrash, CompleteReap] {
                assert_eq!(
                    reclaim(&mut peer, &row.worktree_id, stage)?,
                    WorktreeReclaimOutcome::RejectedSharedCheckout
                );
                assert_eq!(branch(&main)?, "main");
                assert_eq!(branch(&external)?, "external");
                assert_eq!(branch(&path)?, "qa-review");
            }
        }
    }
    pick(&d, &main)?;
    for stage in [BeginQuiesce, TombstoneToTrash, CompleteReap] {
        assert!(matches!(
            reclaim(&mut peer, &id, stage)?,
            WorktreeReclaimOutcome::Transitioned { .. }
        ));
    }
    assert!(!path.exists());
    assert_eq!(branch(&main)?, "main");
    assert_eq!(branch(&external)?, "external");
    d.stop()
}
