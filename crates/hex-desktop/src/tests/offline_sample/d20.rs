//! Real daemon, isolated HOME, no UI or system shortcut registration.
use super::*;
use std::{io::Write, path::Path};

// Only the daemon can issue the test scope. Never derive a fixture ID.
pub(super) async fn fixture(s: &Sample, root: &Path, name: &str) -> Test<WorkspaceScope> {
    let dir = root.join(name);
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let scope = workspace::bind(&s.peer, &dir)
        .await
        .map_err(|e| format!("bind: {:?}", e.code))?;
    assert!(matches!(scope, WorkspaceScope::Directory { .. }));
    Ok(scope)
}
async fn logged_turn(s: &Sample, bot_id: &BotId, workspace: WorkspaceScope) -> Test<SessionId> {
    let CommandResponse::SessionCreated { session } = s
        .command(CommandRequest::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: workspace.clone(),
            title: None,
            is_instant: false,
        })
        .await?
    else {
        return Err("session".into());
    };
    assert_eq!(session.workspace.scope_id(), workspace.scope_id());
    let sid = session.session_id;
    let (id, mut rx) = s
        .listen(
            StreamTopic::SessionTimeline {
                session_id: sid.clone(),
            },
            None,
        )
        .await?;
    let sent = s.chat(&sid, "isolated offline diagnostics").await?;
    turn(&mut rx, &id, &sent, 1).await?;
    assert_eq!(s.streams.unsubscribe(Some(id)).await, Ok(()));
    Ok(sid)
}

fn partition<'a>(status: &'a DebugLogStatus, scope: &WorkspaceScope) -> Test<&'a WorkspaceScopeId> {
    let usage = status
        .workspaces
        .iter()
        .find(|w| Some(&w.workspace_scope_id) == scope.scope_id())
        .ok_or_else(|| format!("missing {scope:?} in {status:?}"))?;
    assert!(usage.bytes.get() > 0 && usage.file_count > 0);
    Ok(&usage.workspace_scope_id)
}

async fn status(s: &Sample) -> Test<DebugLogStatus> {
    let QueryResponse::DebugLogStatus { status } = s.query(QueryRequest::DebugLogStatus).await?
    else {
        return Err("DebugLogStatus".into());
    };
    Ok(status)
}

async fn toggle(s: &Sample, enabled: bool) -> Test {
    assert_eq!(
        s.command(CommandRequest::SetDebugLogging { enabled })
            .await?,
        CommandResponse::DebugLoggingUpdated { enabled }
    );
    assert_eq!(status(s).await?.enabled, enabled);
    Ok(())
}

async fn exercise(s: &Sample, home: &std::path::Path, report: &mut impl Write) -> Test {
    let (id, mut rx) = s.listen(StreamTopic::CuaGlobalStatus, None).await?;
    let first = next(&mut rx).await?;
    writeln!(
        report,
        "pid={} epoch={} {first:?}",
        s.peer.pid, s.peer.epoch
    )?;
    assert!(
        matches!(first,ServerFrame::StreamEvent{subscription_id,daemon_instance_epoch,payload:StreamPayload::CuaGlobalStatus{snapshot},..}
        if subscription_id==id && daemon_instance_epoch==s.peer.epoch && snapshot.instance_epoch==s.peer.epoch && snapshot.active_run_count==0 && snapshot.active_runs.is_empty())
    );
    let stop = s
        .command(CommandRequest::EmergencyStopCua { session_id: None })
        .await?;
    writeln!(report, "idle {stop:?}")?;
    assert!(
        matches!(stop,CommandResponse::CuaEmergencyStopped{ack} if ack.outcome==CuaStopOutcome::Rejected && ack.affected_run_count==0)
    );
    assert_eq!(s.streams.unsubscribe(Some(id)).await, Ok(()));
    let initial = status(s).await?;
    writeln!(report, "initial {initial:?}")?;
    assert!(!initial.enabled && initial.total_bytes.get() == 0);
    toggle(s, true).await?;
    let bot_id = s.bots().await?.first().ok_or("offline bot")?.bot_id.clone();
    let a = fixture(s, home, "partition-a").await?;
    let b = fixture(s, home, "partition-b").await?;
    assert_ne!(a.scope_id(), b.scope_id());
    let global_sid = logged_turn(s, &bot_id, WorkspaceScope::Unbound).await?;
    let a_sid = logged_turn(s, &bot_id, a.clone()).await?;
    let b_sid = logged_turn(s, &bot_id, b.clone()).await?;
    writeln!(report, "enabled {:?}", status(s).await?)?;
    toggle(s, false).await?;
    let frozen = status(s).await?;
    writeln!(report, "disabled {frozen:?}")?;
    assert!(frozen.global_bytes.get() > 0);
    let _ = s.bots().await?;
    assert_eq!(status(s).await?, frozen);
    assert_eq!(frozen.workspaces.len(), 2);
    let a_id = partition(&frozen, &a)?;
    let b_id = partition(&frozen, &b)?;
    let logs = home.join(".hexagon/v2/logs");
    assert_eq!(logs.canonicalize()?, logs);
    // W2 A2b: check the actual JSONL and export bytes while the isolated
    // daemon still owns the partitions. Status counters cannot show leaks.
    let marker = home.file_name().and_then(|s| s.to_str()).ok_or("marker")?;
    let check = |text: &str| {
        assert!(!text.is_empty());
        assert!(!text.contains(marker) && !text.contains("raw_path"));
    };
    check(&serde_json::to_string(&frozen)?);
    check(&fs::read_to_string(logs.join("global/current.jsonl"))?);
    for (scope, sid, other) in [(a_id, &a_sid, &b_sid), (b_id, &b_sid, &a_sid)] {
        let path = logs.join("workspaces").join(scope.as_str());
        assert_eq!(path.canonicalize()?, path);
        check(&fs::read_to_string(path.join("current.jsonl"))?);
        let bundle = s
            .command(CommandRequest::ExportDebugBundle {
                workspace_scope_id: Some(scope.clone()),
            })
            .await?;
        writeln!(report, "export {scope} {bundle:?}")?;
        let CommandResponse::DebugBundleExported {
            archive_path,
            bytes,
            redacted,
        } = bundle
        else {
            return Err("export".into());
        };
        let path = PathBuf::from(archive_path);
        assert!(path.is_absolute() && path.starts_with(home.join(".hexagon/v2/exports")));
        assert_eq!(path.canonicalize()?, path);
        assert!(redacted && bytes.get() > 0);
        let data = fs::read_to_string(path)?;
        check(&data);
        assert_eq!(data.len() as u64, bytes.get());
        assert!(data.contains(sid.as_str()));
        assert!(!data.contains(other.as_str()) && !data.contains(global_sid.as_str()));
    }
    let clear_a = s
        .command(CommandRequest::ClearDebugLogs {
            workspace_scope_id: Some(a_id.clone()),
        })
        .await?;
    let remaining = status(s).await?;
    writeln!(report, "clear A {clear_a:?} remaining {remaining:?}")?;
    assert!(
        matches!(clear_a,CommandResponse::DebugLogsCleared{freed_bytes} if freed_bytes.get()>0)
    );
    assert_eq!(remaining.workspaces.len(), 1);
    assert_eq!(partition(&remaining, &b)?, b_id);
    assert!(remaining.global_bytes.get() > 0);
    assert_eq!(remaining.global_bytes, frozen.global_bytes);
    assert_eq!(
        remaining.workspaces[0],
        *frozen
            .workspaces
            .iter()
            .find(|w| &w.workspace_scope_id == b_id)
            .ok_or("B missing")?
    );
    // Revocation must remove authority, including for D20 operations.
    for id in [a_id, b_id] {
        let result = s
            .command(CommandRequest::UnbindWorkspace {
                workspace_scope_id: id.clone(),
            })
            .await?;
        assert_eq!(
            result,
            CommandResponse::WorkspaceUnbound {
                workspace_scope_id: id.clone()
            }
        );
        for command in [
            CommandRequest::ExportDebugBundle {
                workspace_scope_id: Some(id.clone()),
            },
            CommandRequest::ClearDebugLogs {
                workspace_scope_id: Some(id.clone()),
            },
        ] {
            let request = ClientFrame::Command {
                request_id: request_id(),
                command,
            };
            let error = Lane::Command
                .call(&s.peer, &request)
                .await
                .err()
                .ok_or("revoked D20 operation accepted")?;
            writeln!(report, "revoked D20 {:?}", error.code)?;
            assert!(
                matches!(
                    error.code,
                    ErrorCode::Unauthorized
                        | ErrorCode::NotFound
                        | ErrorCode::UnboundWorkspaceMemoryDenied
                ),
                "revoked D20: {:?}",
                error.code
            );
        }
    }
    assert_eq!(
        s.query(QueryRequest::ListBoundWorkspaces).await?,
        QueryResponse::BoundWorkspaces { workspaces: vec![] }
    );
    let cleared = s
        .command(CommandRequest::ClearDebugLogs {
            workspace_scope_id: None,
        })
        .await?;
    writeln!(report, "clear {cleared:?}")?;
    assert!(
        matches!(cleared,CommandResponse::DebugLogsCleared{freed_bytes} if freed_bytes.get()>0)
    );
    let empty = status(s).await?;
    assert_eq!(empty.total_bytes, SafeU64::ZERO);
    assert!(empty.workspaces.is_empty());
    assert!(Arc::ptr_eq(
        &s.peer,
        &s.host.current().map_err(|_| "lost generation")?
    ));
    scm_plan(s, home).await
}

#[tokio::test]
#[ignore = "requires a trusted W1W offline binary in HEX_TEST_DAEMON"]
async fn full_host_idle_and_d20() -> Test {
    let home = tempfile::Builder::new().prefix("w2-parent-").tempdir()?;
    let root = home.path().canonicalize()?;
    let host = Host::new(
        root.clone(),
        PathBuf::from(std::env::var("HEX_TEST_DAEMON")?),
    );
    let peer = host.peer().await.map_err(|e| format!("bootstrap: {e:?}"))?;
    assert_eq!(peer.run, root.join(".hexagon/v2/run"));
    let s = Sample {
        host,
        peer,
        streams: Default::default(),
    };
    let mut report = Vec::new();
    let outcome = exercise(&s, &root, &mut report).await;
    let stopped = s.stop().await;
    if let Ok(path) = std::env::var("HEX_D20_REPORT") {
        fs::write(path, report)?;
    }
    outcome?;
    stopped
}

// No hook execution. Create a disposable checkout without templates or inherited
// Git settings, then prepare twice using only daemon-issued scope and tree IDs.
async fn scm_plan(s: &Sample, home: &Path) -> Test {
    use sha2::Digest;
    let root = home.join("checkout");
    fs::create_dir(&root)?;
    for args in [
        &["init", "--template=", "-b", "main"][..],
        &[
            "-c",
            "user.name=Offline",
            "-c",
            "user.email=fixture@offline.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
        &["branch", "fix/raw_path"],
        &["branch", "fix/raw_path+1"],
        &["branch", "fix/raw_path+2"],
    ] {
        let output = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("TMPDIR", home)
            .current_dir(&root)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err("isolated git setup".into());
        }
    }
    let scope = workspace::bind(&s.peer, &root)
        .await
        .map_err(|e| format!("checkout bind: {:?}", e.code))?;
    let list = QueryRequest::ListWorktrees {
        workspace_scope_id: scope.scope_id().ok_or("scope")?.clone(),
    };
    let QueryResponse::WorktreeList { worktrees, .. } = s.query(list.clone()).await? else {
        return Err("list".into());
    };
    let id = worktrees.first().ok_or("tree")?.worktree_id.clone();
    let file = root.join("setup.sh");
    fs::write(&file, b"offline")?;
    let hex = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    for _ in 0..2 {
        let CommandResponse::ScmHookPlanPrepared {
            plan,
            requires_human_approval: true,
        } = s
            .command(CommandRequest::PrepareScmHookPlan {
                worktree_id: id.clone(),
                action: ScmHookActionKind::WorktreeSetup {
                    setup_label: "setup.sh".into(),
                },
                hooks_enabled_by_user: true,
            })
            .await?
        else {
            return Err("plan".into());
        };
        let [hook] = plan.hooks.as_slice() else {
            return Err("inventory".into());
        };
        assert_eq!(hook.kind, ScmHookKind::WorktreeSetup);
        assert_eq!(hook.preview_summary, "offline");
        assert_eq!(hook.identity.sha256.as_str(), hex(b"offline"));
        let (prefix, digest) = hook.relative_label.split_once(':').ok_or("digest")?;
        assert_eq!(prefix.strip_prefix("setup/").ok_or("setup")?.len(), 64);
        assert_eq!(digest, hex(file.as_os_str().as_encoded_bytes()));
        assert!(!serde_json::to_string(&plan)?.contains("w2-parent-"));
    }
    for name in ["fix/raw_path", "fix/raw_path+1", "fix/raw_path+2"] {
        let CommandResponse::WorktreeSwitched { worktree } = s
            .command(CommandRequest::SwitchWorktreeBranch {
                worktree_id: id.clone(),
                branch_name: name.into(),
            })
            .await
            .map_err(|e| format!("switch {name}: {e}"))?
        else {
            return Err("switch".into());
        };
        assert_eq!(worktree.branch_name, name);
        assert_eq!(worktree.display_label, name);
        let QueryResponse::WorktreeList { worktrees, .. } = s.query(list.clone()).await? else {
            return Err("relist".into());
        };
        assert_eq!(worktrees, [worktree]);
    }

    // The optional account tag is local metadata. This operation only
    // creates a sibling checkout inside the sample's disposable HOME.
    let account = ScmAccountScope {
        host: "offline.invalid".into(),
        account_id: "draw_path".into(),
    };
    let CommandResponse::WorktreeCreated { worktree } = s
        .command(CommandRequest::CreateManagedWorktree {
            workspace_scope_id: scope.scope_id().ok_or("scope")?.clone(),
            branch_name: "account-check".into(),
            base_ref: Some("main".into()),
            account_scope: Some(account.clone()),
        })
        .await
        .map_err(|e| format!("account echo: {e}"))?
    else {
        return Err("managed checkout".into());
    };
    assert_eq!(worktree.account_scope, Some(account));

    // Inventory only, after every checkout mutation. No event, executable
    // bit, hook execution, approval or remote operation in this fixture.
    let custom = root.join("checks/offline");
    fs::create_dir(root.join("checks"))?;
    fs::write(&custom, b"inventory")?;
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(root.join(".git/config"))?;
    writeln!(
        config,
        r#"[hook "check-api-key"]
    command = checks/offline"#
    )?;
    drop(config);
    let CommandResponse::ScmHookPlanPrepared {
        plan,
        requires_human_approval: true,
    } = s
        .command(CommandRequest::PrepareScmHookPlan {
            worktree_id: id,
            action: ScmHookActionKind::WorktreeSetup {
                setup_label: "setup.sh".into(),
            },
            hooks_enabled_by_user: true,
        })
        .await
        .map_err(|e| format!("custom plan: {e}"))?
    else {
        return Err("custom plan".into());
    };
    assert_eq!(plan.hooks.len(), 2);
    let hook = plan
        .hooks
        .iter()
        .find(|h| h.kind == ScmHookKind::CustomConfigHook)
        .ok_or("custom hook")?;
    let (label, path_hash) = hook.relative_label.split_once(':').ok_or("custom digest")?;
    assert_eq!(
        label
            .strip_prefix("hook.check-api-key.command/")
            .ok_or("custom name")?
            .len(),
        64
    );
    assert_eq!(path_hash, hex(custom.as_os_str().as_encoded_bytes()));
    assert_eq!(hook.identity.sha256.as_str(), hex(b"inventory"));
    assert!(!serde_json::to_string(&plan)?.contains("w2-parent-"));
    Ok(())
}
