//! Persistent RPC regressions for daemon SCM labels and the first business byte.
use super::*;

fn prepare(plan: &HookApprovalRequestSummary) -> C {
    C::PrepareScmHookPlan {
        worktree_id: plan.worktree_id.clone(),
        action: plan.action.clone(),
        hooks_enabled_by_user: plan.hooks_enabled_by_user,
    }
}

fn inventory() -> HookApprovalRequestSummary {
    use ScmHookKind::*;
    let tag = "a".repeat(64);
    let hooks = [
        (PrePush, "0/pre-push"),
        (PostCheckout, "12/post-checkout"),
        (ReferenceTransaction, "1/reference-transaction"),
        (CustomConfigHook, "hook.Demo_2-qa.command"),
        (WorktreeSetup, "setup"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (kind, prefix))| HookFileSnapshotSummary {
        kind,
        relative_label: format!("{prefix}/{tag}:{i:064x}"),
        preview_summary: "offline".into(),
        identity: HookFileIdentity {
            device_id: 1.into(),
            inode: (i as u32 + 1).into(),
            sha256: "b".repeat(64).into(),
        },
    })
    .collect();
    HookApprovalRequestSummary {
        plan_id: uuid::Uuid::now_v7().to_string().into(),
        worktree_id: "tree".into(),
        action: ScmHookActionKind::WorktreeSetup {
            setup_label: "tools/setup.sh".into(),
        },
        combined_digest: "c".repeat(64).into(),
        hooks,
        hooks_enabled_by_user: true,
        expires_at_ms: Some(SafeU64::MAX),
    }
}

fn prepared(plan: HookApprovalRequestSummary) -> A {
    A::ScmHookPlanPrepared {
        plan,
        requires_human_approval: true,
    }
}

#[tokio::test]
async fn review_generated_inventory_reuses_authenticated_writer() -> Test {
    let m = mock()?;
    let state = desktop(&m);
    let mut socket = None;
    for id in ["first", "second"] {
        let plan = inventory();
        let frame = ClientFrame::Command {
            request_id: id.into(),
            command: prepare(&plan),
        };
        let ack = ServerFrame::CommandAck {
            request_id: id.into(),
            result: prepared(plan),
        };
        let (result, server) = tokio::join!(state.request(Lane::Command, frame.clone()), async {
            let io = match &mut socket {
                Some(io) => io,
                None => socket.insert(m.accept(true).await?),
            };
            assert_eq!(timeout(wire::LIMIT, read(io)).await??, frame);
            send(io, &ack).await
        });
        server?;
        assert_eq!(result, Ok(ack));
        assert!(m.peer.live());
    }
    Ok(())
}

#[test]
fn review_only_structured_labels_can_contain_separators() {
    let accepts =
        |plan: HookApprovalRequestSummary| crate::pair::command(&prepare(&plan), &prepared(plan));
    let mut short = inventory();
    short.hooks.truncate(1);
    short.hooks[0].relative_label = "0/pre-push".into();
    assert!(accepts(short));
    assert!(workspace::branch("fix/raw_path"));
    assert!(workspace::branch("功能/修复-raw_path-2"));
    assert!(!workspace::public_text("raw_path=private"));
    for bad in [
        "/Users/parent-W2",
        "C:/Users/parent-W2",
        "file:///private/parent-W2",
        "x/../secret",
        "x/./secret",
        "~/private",
        "x\\secret",
        "x/%2fsecret",
        "x/%2e%2E/secret",
        "x/raw_path=private",
        "x/%255cprivate",
        "x/\nsecret",
        "x/ghp_secret",
        "x/token=private",
    ] {
        assert!(!workspace::branch(bad), "{bad:?}");
        let mut plan = inventory();
        plan.action = ScmHookActionKind::WorktreeSetup {
            setup_label: bad.into(),
        };
        assert!(!accepts(plan), "{bad:?}");
    }
    for bad in [
        "../pre-push",
        "/private/parent-W2",
        "0/post-checkout",
        "file:///private",
        "0/pre-push/extra",
        "0/pre-push\n",
        "0/pre-push/aa:bb",
        "0/pre-push/%2f",
    ] {
        let mut plan = inventory();
        plan.hooks[0].relative_label = bad.into();
        assert!(!accepts(plan), "{bad:?}");
    }
    for i in 0..5 {
        let mut plan = inventory();
        plan.hooks[i].relative_label.push_str("/parent-W2");
        assert!(!accepts(plan));
    }
    for (i, prefix) in [
        (0, "01/pre-push"),
        (1, "0/pre-push"),
        (2, "../reference-transaction"),
        (3, "hook.bad.name.command"),
        (4, "tools/setup"),
    ] {
        let mut plan = inventory();
        plan.hooks[i].relative_label = format!("{prefix}/{}:{}", "a".repeat(64), "b".repeat(64));
        assert!(!accepts(plan), "{prefix}");
    }
    let mut plan = inventory();
    plan.hooks[0].identity.sha256 = "bad".into();
    assert!(!accepts(plan));
    let mut plan = inventory();
    plan.combined_digest = "bad".into();
    assert!(!accepts(plan));
    let mut plan = inventory();
    plan.action = ScmHookActionKind::Push {
        remote: "path/remote".into(),
    };
    assert!(!accepts(plan));
    assert!(!workspace::public_text("raw_path"));
    assert!(!workspace::public_text("fix/raw_path"));
}

#[tokio::test]
async fn review_git_ref_round_trips_list_and_switch() -> Test {
    let tree = WorktreeSummary {
        worktree_id: "tree".into(),
        workspace_scope_id: "scope".into(),
        kind: CheckoutKind::SharedCheckout,
        branch_name: "fix/raw_path".into(),
        display_label: "fix/raw_path".into(),
        head_oid: None,
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: vec![],
        account_scope: None,
    };
    let list = Q::ListWorktrees {
        workspace_scope_id: tree.workspace_scope_id.clone(),
    };
    let response = |worktree| S::WorktreeList {
        workspace_scope_id: "scope".into(),
        worktrees: vec![worktree],
    };
    rpc::query_pair(
        list,
        response(tree.clone()),
        [response(WorktreeSummary {
            display_label: "file:///private/parent-W2".into(),
            ..tree.clone()
        })],
    )
    .await?;
    let command = C::SwitchWorktreeBranch {
        worktree_id: tree.worktree_id.clone(),
        branch_name: tree.branch_name.clone(),
    };
    let request = ClientFrame::Command {
        request_id: "switch".into(),
        command,
    };
    let reply = ServerFrame::CommandAck {
        request_id: "switch".into(),
        result: A::WorktreeSwitched { worktree: tree },
    };
    rpc::leg(Lane::Command, &request, Some(&reply), Ok(reply.clone())).await
}

#[tokio::test]
async fn review_retired_before_command_during_proof_or_bind_ping() -> Test {
    for native in [false, true] {
        let m = mock()?;
        let state = desktop(&m);
        let request = ClientFrame::Command {
            request_id: "prepare".into(),
            command: prepare(&inventory()),
        };
        let (result, server) = tokio::join!(
            async {
                if native {
                    workspace::bind(&m.peer, m._temp.path()).await.map(|_| ())
                } else {
                    state.request(Lane::Command, request).await.map(|_| ())
                }
            },
            async {
                let mut io = if native {
                    let mut io = m.accept(true).await?;
                    assert!(matches!(read(&mut io).await?, ClientFrame::Ping { .. }));
                    io
                } else {
                    m.pending_proof(true).await?.0
                };
                m.peer.end(wire::End::Lost);
                assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
                Test::Ok(())
            }
        );
        server?;
        assert_eq!(result, Err(unavailable()), "native={native}");
        assert!(
            timeout(Duration::from_millis(10), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn review_writer_closed_before_or_after_request() -> Test {
    for sent in [false, true] {
        let m = mock()?;
        let state = desktop(&m);
        let request = ClientFrame::Command {
            request_id: "prepare".into(),
            command: prepare(&inventory()),
        };
        let (result, server) = tokio::join!(state.request(Lane::Command, request.clone()), async {
            // Current-thread runtime: close immediately after the proof, before
            // the client can poll writable, or after a full business frame.
            let mut io = m.accept(true).await?;
            if sent {
                assert_eq!(read(&mut io).await?, request);
            }
            drop(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(
            result,
            Err(if sent {
                bridge::unconfirmed()
            } else {
                unavailable()
            })
        );
        assert!(!m.peer.live());
        assert!(
            timeout(Duration::from_millis(10), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

// A current-thread join gives the peer no opportunity to write another
// fragment between the first read and retirement. Drain after EOF to check
// that the wire really contained a strict prefix, not a complete request.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn review_partial_write_retired_before_ack() -> Test {
    let m = mock()?;
    let state = desktop(&m);
    let request = ClientFrame::Command {
        request_id: "partial".into(),
        command: input("x".repeat(63 * 1024)),
    };
    let bytes = wire::encode(&request).map_err(|_| "frame")?;
    let (result, server) = tokio::join!(state.request(Lane::Command, request), async {
        let mut io = m.accept(true).await?;
        let mut prefix = vec![io.read_u8().await?];
        m.peer.end(wire::End::Lost);
        timeout(wire::LIMIT, io.read_to_end(&mut prefix)).await??;
        assert!(prefix.len() < bytes.len());
        assert!(bytes.starts_with(&prefix));
        Test::Ok(())
    });
    server?;
    assert_eq!(result, Err(bridge::unconfirmed()));
    assert!(
        timeout(Duration::from_millis(10), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

// Real zero-byte failure on a *reused* authenticated lease. Half-close only
// the client's writer. The idle socket's reader cannot observe a server EOF.
#[tokio::test]
async fn review_zero_bytes_on_parked_writer() -> Test {
    let m = mock()?;
    let state = desktop(&m);
    let request = ClientFrame::Command {
        request_id: "unsent".into(),
        command: prepare(&inventory()),
    };
    let (lease, socket) = tokio::join!(m.peer.lease(&request), m.accept(true));
    let mut socket = socket?;
    let mut lease = lease.map_err(|_| "authenticated lease")?;
    lease.io.shutdown().await?;
    lease.park();
    assert!(m.peer.live());
    assert_eq!(
        state.request(Lane::Command, request).await,
        Err(unavailable())
    );
    assert_eq!(timeout(wire::LIMIT, socket.read(&mut [0])).await??, 0);
    assert!(!m.peer.live());
    assert!(
        timeout(Duration::from_millis(10), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}
