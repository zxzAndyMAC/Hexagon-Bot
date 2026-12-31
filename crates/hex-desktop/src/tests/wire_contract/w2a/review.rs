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
    inventory_with("Demo_2-qa")
}

fn inventory_with(name: &str) -> HookApprovalRequestSummary {
    use ScmHookKind::*;
    let key = format!("hook.{name}.command");
    let tag = "a".repeat(64);
    let hooks = [
        (PrePush, "0/pre-push"),
        (PostCheckout, "12/post-checkout"),
        (ReferenceTransaction, "1/reference-transaction"),
        (CustomConfigHook, key.as_str()),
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

// Reuse one authenticated socket per lane. A false rejection would retire
// the peer before the following RPC, even with a fresh request ID.
async fn consecutive(
    lane: Lane,
    calls: impl IntoIterator<Item = (ClientFrame, ServerFrame)>,
) -> Test {
    let m = mock()?;
    let state = desktop(&m);
    let mut socket = None;
    for (frame, reply) in calls {
        let (result, server) = tokio::join!(state.request(lane, frame.clone()), async {
            let io = match &mut socket {
                Some(io) => io,
                None => socket.insert(m.accept(true).await?),
            };
            assert_eq!(timeout(wire::LIMIT, read(io)).await??, frame);
            send(io, &reply).await
        });
        server?;
        assert_eq!(result, Ok(reply));
        assert!(m.peer.live());
    }
    Ok(())
}

fn hook_call(name: &str) -> (ClientFrame, ServerFrame) {
    let plan = inventory_with(name);
    let request_id = RequestId::new(uuid::Uuid::now_v7().to_string());
    (
        ClientFrame::Command {
            request_id: request_id.clone(),
            command: prepare(&plan),
        },
        ServerFrame::CommandAck {
            request_id,
            result: prepared(plan),
        },
    )
}

#[tokio::test]
async fn review_generated_inventory_reuses_authenticated_writer() -> Test {
    consecutive(
        Lane::Command,
        [
            "Demo_2-qa",
            "check-api-key",
            "lint_API_KEY",
            "raw_path",
            "Demo_2-qa",
        ]
        .map(hook_call),
    )
    .await?;
    for name in [
        "",
        "bad.name",
        "bad/name",
        "bad=secret",
        "ghp_example",
        "file:",
        "bad\\name",
        "bad\nname",
    ] {
        let (req, ack) = hook_call(name);
        rpc::leg(Lane::Command, &req, Some(&ack), Err(bridge::unconfirmed())).await?;
    }
    Ok(())
}

// The frozen sidecar uses the live branch as setup_label. 7b980c0d
// inventories Git hooks in that case without inventing a setup script.
#[tokio::test]
async fn review_branch_as_setup_label() -> Test {
    let mut plan = inventory_with("check-api-key");
    plan.action = ScmHookActionKind::WorktreeSetup {
        setup_label: "fix/raw_path+2".into(),
    };
    plan.hooks.retain(|h| h.kind != ScmHookKind::WorktreeSetup);
    let req = ClientFrame::Command {
        request_id: "review".into(),
        command: prepare(&plan),
    };
    let ack = ServerFrame::CommandAck {
        request_id: "review".into(),
        result: prepared(plan),
    };
    rpc::leg(Lane::Command, &req, Some(&ack), Ok(ack.clone())).await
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
    for text in [
        "raw_path=private",
        "draw_path",
        "check-api-key",
        "lint_API_KEY",
    ] {
        assert!(!workspace::public_text(text));
    }
    assert!(workspace::display_name(&"界".repeat(21)));
    assert!(!workspace::display_name(&"界".repeat(22)));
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

fn shared_tree(name: &str) -> WorktreeSummary {
    WorktreeSummary {
        is_main: None,
        is_current: None,
        is_bound: None,
        worktree_id: "tree".into(),
        workspace_scope_id: "scope".into(),
        kind: CheckoutKind::SharedCheckout,
        branch_name: name.into(),
        display_label: name.into(),
        head_oid: None,
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: vec![],
        account_scope: None,
    }
}

#[tokio::test]
async fn review_git_ref_round_trips_list_and_switch() -> Test {
    let tree = shared_tree("fix/raw_path");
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
        command: C::SendMessage {
            retire_queued_item_id: None,
            session_id: "s".into(),
            text: "x".repeat(63 * 1024),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        },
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

fn branch_call(lane: Lane, name: &str) -> (ClientFrame, ServerFrame) {
    let worktree = shared_tree(name);
    let id = RequestId::new(uuid::Uuid::now_v7().to_string());
    match lane {
        Lane::Query => (
            ClientFrame::Query {
                request_id: id.clone(),
                query: Q::ListWorktrees {
                    workspace_scope_id: "scope".into(),
                },
            },
            ServerFrame::QueryResult {
                request_id: id,
                result: S::WorktreeList {
                    workspace_scope_id: "scope".into(),
                    worktrees: vec![worktree],
                },
            },
        ),
        Lane::Command => (
            ClientFrame::Command {
                request_id: id.clone(),
                command: C::SwitchWorktreeBranch {
                    worktree_id: "tree".into(),
                    branch_name: name.into(),
                },
            },
            ServerFrame::CommandAck {
                request_id: id,
                result: A::WorktreeSwitched { worktree },
            },
        ),
    }
}

async fn branch_labels(lane: Lane) -> Test {
    consecutive(
        lane,
        [
            "fix/raw_path+1",
            "fix/raw_path+2",
            "fix/raw_path@v2",
            "draw_path+v3",
            "main",
        ]
        .map(|name| branch_call(lane, name)),
    )
    .await?;
    for name in [
        "/private/parent",
        "../bad",
        "file:///private/parent",
        "x/raw_path=private",
        "x/api-key=value",
        "x/\nparent",
        "x/%2fprivate",
    ] {
        let (req, reply) = branch_call(lane, name);
        let error = if lane == Lane::Command {
            bridge::unconfirmed()
        } else {
            invalid()
        };
        rpc::leg(lane, &req, Some(&reply), Err(error)).await?;
    }
    Ok(())
}

#[tokio::test]
async fn review_branch_labels_in_list() -> Test {
    branch_labels(Lane::Query).await
}

#[tokio::test]
async fn review_branch_labels_after_switch() -> Test {
    branch_labels(Lane::Command).await
}

#[tokio::test]
async fn review_workspace_leaf_registry() -> Test {
    let list = |label: &str| S::BoundWorkspaces {
        workspaces: vec![
            WorkspaceScope::Directory {
                scope_id: format!("dir-{}", "a".repeat(64)).into(),
                dir_hash: "a".repeat(64).into(),
                display_name: "raw_path".into(),
            },
            WorkspaceScope::GitRepo {
                scope_id: format!("git-{}", "b".repeat(64)).into(),
                common_dir_hash: "b".repeat(64).into(),
                display_name: label.into(),
                branch: None,
                dirty_count: 0,
            },
        ],
    };
    rpc::query_pair(
        Q::ListBoundWorkspaces,
        list("draw_path"),
        [
            "/Users/parent",
            "..",
            "file:///private",
            "raw_path=private",
            "api-key=value",
            "x\nname",
            "x\\name",
            ".hidden",
            "secrets.env",
            " trailing ",
            "sk-example-test-only",
        ]
        .map(list),
    )
    .await
}

#[tokio::test]
async fn account_identifier_is_data_only_in_worktree_scope() -> Test {
    let tree = |id: &str| WorktreeSummary {
        kind: CheckoutKind::ManagedWorktree,
        account_scope: Some(ScmAccountScope {
            host: "offline.invalid".into(),
            account_id: id.into(),
        }),
        ..shared_tree("topic")
    };
    let create = |id: &str| ClientFrame::Command {
        request_id: "create".into(),
        command: C::CreateManagedWorktree {
            workspace_scope_id: "scope".into(),
            branch_name: "topic".into(),
            base_ref: None,
            account_scope: tree(id).account_scope,
        },
    };
    let ack = |id: &str| ServerFrame::CommandAck {
        request_id: "create".into(),
        result: A::WorktreeCreated { worktree: tree(id) },
    };
    let list = |id: &str| S::WorktreeList {
        workspace_scope_id: "scope".into(),
        worktrees: vec![tree(id)],
    };
    let valid = "draw_path";
    rpc::leg(
        Lane::Command,
        &create(valid),
        Some(&ack(valid)),
        Ok(ack(valid)),
    )
    .await?;
    rpc::leg(
        Lane::Command,
        &create(valid),
        Some(&ack("other")),
        Err(bridge::unconfirmed()),
    )
    .await?;
    let bad = [
        "",
        ".",
        "..",
        "raw_path:parent",
        "raw_path %3Dparent",
        "raw_path%2fparent",
        "api_key",
        "/private/parent",
        "../file",
        "file:///private/parent",
        "raw_path=parent",
        "token=value",
        "sk-example-test-only",
        "test\rname",
    ];
    for id in bad {
        rpc::leg(
            Lane::Command,
            &create(id),
            Some(&ack(id)),
            Err(bridge::unconfirmed()),
        )
        .await?;
    }
    rpc::query_pair(
        Q::ListWorktrees {
            workspace_scope_id: "scope".into(),
        },
        list(valid),
        bad.map(list),
    )
    .await
}

#[test]
fn v43_native_probe_budget_and_hook_labels() -> Test {
    use crate::native::text::Language::*;
    let frame = ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command: C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    };
    assert_eq!(
        crate::bridge::reply_budget(&frame),
        std::time::Duration::from_secs(15)
    );
    let mut patrol = hex_protocol::LookAroundSuggestion {
        suggestion_id: uuid::Uuid::now_v7().to_string().into(),
        bot_id: uuid::Uuid::now_v7().to_string().into(),
        workspace_scope_id: None,
        title: "Review workspace selection".into(),
        evidence_summary: "This bot has no default workspace.".into(),
        status: hex_protocol::LookAroundSuggestionStatus::Pending,
        created_at_ms: hex_protocol::SafeU64::ZERO,
    };
    let mut labels = std::collections::HashSet::new();
    for lang in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        lang.patrol(&mut patrol);
        assert!(labels.insert((patrol.title.clone(), patrol.evidence_summary.clone())));
        assert_ne!(lang.fact_label("description"), "description");
        assert_ne!(lang.fact_label("expected_digest"), "expected_digest");
        for (key, value) in [
            ("event", "pre_tool_use"),
            ("event", "post_tool_use"),
            ("on_failure", "fail_closed"),
            ("on_failure", "fail_open"),
            ("kind", "workspace"),
            ("kind", "user_global"),
        ] {
            assert_ne!(lang.fact_value(key, value), value);
            assert_eq!(lang.fact_value("command", value), value);
        }
        let bytes = crate::approval::digest(&("PushGitRemote", "unit", true, false))
            .map_err(|_| "Git approval")?;
        let sig = crate::approval::hex(&bytes);
        assert_eq!(
            sig,
            "b8f0854c89cd4f231e076891878b3e9f447f3e0a599b49f1838cec3e865a0996"
        );
        let repo = "repo (main)";
        for body in [
            lang.git_push((&repo, &lang.flag(true), &lang.flag(false), &sig)),
            lang.git_commit((&repo, &lang.flag(false), &lang.flag(true), &"subject", &sig)),
            lang.git_drop((&repo, &"stash@{0}", &sig)),
            lang.git_discard((&repo, &2, &"paths", &lang.flag(true), &sig)),
            lang.git_pr((
                &repo,
                &"tree",
                &"feature",
                &"main",
                &lang.flag(true),
                &"title",
                &sig,
            )),
        ] {
            assert!(body.is_ok_and(|v| v.contains(repo) && v.contains(&sig)));
        }
    }
    Ok(())
}

#[test]
fn v44_patrol_inbox_localizes_nested_and_visible_text() -> Test {
    use crate::native::text::Language::*;
    use hex_protocol::*;
    let mut localized = std::collections::HashSet::new();
    for lang in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        let suggestion = LookAroundSuggestion {
            suggestion_id: uuid::Uuid::now_v7().to_string().into(),
            bot_id: uuid::Uuid::now_v7().to_string().into(),
            workspace_scope_id: None,
            title: "Review project rules".into(),
            evidence_summary: "The selected project has no saved rules.".into(),
            status: LookAroundSuggestionStatus::Pending,
            created_at_ms: SafeU64::ZERO,
        };
        let mut reply = QueryResponse::NeedsYouList {
            entries: vec![NeedsYouEntry {
                item_id: uuid::Uuid::now_v7().to_string().into(),
                title: suggestion.title.clone(),
                summary: suggestion.evidence_summary.clone(),
                severity: NeedsYouSeverity::Info,
                workspace_scope_id: None,
                bot_id: None,
                detail: NeedsYouDetail::LookAroundSuggestion { suggestion },
                requires_host_approval_receipt: false,
                rev: 1.into(),
                created_at_ms: SafeU64::ZERO,
            }],
        };
        crate::bridge::localize_patrol(&mut reply, lang);
        let QueryResponse::NeedsYouList { entries } = reply else {
            return Err("inbox".into());
        };
        let e = &entries[0];
        let NeedsYouDetail::LookAroundSuggestion { suggestion } = &e.detail else {
            return Err("patrol".into());
        };
        assert_eq!(e.title, suggestion.title);
        assert_eq!(e.summary, suggestion.evidence_summary);
        assert!(localized.insert((e.title.clone(), e.summary.clone())));
        for k in [
            "common_dir_hash",
            "dir_hash",
            "dirty_count",
            "scope_id",
            "branch",
        ] {
            assert_ne!(lang.fact_label(k), k);
        }
        for v in ["git_repo", "directory"] {
            assert_ne!(lang.fact_value("kind", v), v);
        }
    }
    Ok(())
}
