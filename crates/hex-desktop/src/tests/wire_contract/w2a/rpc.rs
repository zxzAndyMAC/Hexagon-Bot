use super::*;

// Each leg starts with a fresh authenticated generation. Keep the mock
// socket open until the bridge either parks it or invalidates the peer.
pub(super) async fn leg(
    lane: Lane,
    request: &ClientFrame,
    reply: Option<&ServerFrame>,
    expected: Result<ServerFrame>,
) -> Test {
    let m = mock()?;
    let state = desktop(&m);
    // Direct W2 callbacks remain wire fixtures only. The renderer must refuse them.
    let call = || async {
        if matches!(
            request,
            ClientFrame::Command {
                command: C::ExecuteApprovedScmHook { .. } | C::ResolveRecoveryCheckpoint { .. },
                ..
            }
        ) {
            assert_eq!(state.request(lane, request.clone()).await, Err(denied()));
            lane.call(&m.peer, request).await
        } else {
            state.request(lane, request.clone()).await
        }
    };
    let (actual, wire) = tokio::join!(call(), async {
        let mut io = m.accept(true).await?;
        assert_eq!(&read(&mut io).await?, request);
        if let Some(reply) = reply {
            send(&mut io, reply).await?;
            m.held.lock().await.push(io);
        }
        Test::Ok(())
    });
    wire?;
    assert_eq!(actual, expected, "request {request:?}, reply {reply:?}");
    // B2: exercise the same Tauri resolver conversion as hex_query/hex_command.
    // Rejections must remain ProtocolError objects, not strings or successful ACKs.
    use tauri::ipc::{InvokeResponse, InvokeResponseBody};
    match (InvokeResponse::from(actual), expected) {
        (InvokeResponse::Ok(InvokeResponseBody::Json(body)), Ok(frame)) => {
            assert_eq!(serde_json::from_str::<ServerFrame>(&body)?, frame);
        }
        (InvokeResponse::Err(error), Err(payload)) => {
            assert_eq!(error.0, serde_json::to_value(payload)?)
        }
        _ => return Err("wrong invoke channel".into()),
    }
    if reply.is_none() {
        assert!(!m.peer.live());
        assert_eq!(call().await, Err(unavailable()));
        assert!(
            timeout(Duration::from_millis(10), m.listener.accept())
                .await
                .is_err()
        );
    }
    Ok(())
}

async fn verify(
    request: ClientFrame,
    reply: ServerFrame,
    mut invalid_replies: Vec<ServerFrame>,
) -> Test {
    let mut wrong_id = reply.clone();
    let (lane, other, mismatch) = match &mut wrong_id {
        ServerFrame::CommandAck { request_id, .. } => {
            *request_id = "foreign".into();
            (Lane::Command, Lane::Query, bridge::unconfirmed())
        }
        ServerFrame::QueryResult { request_id, .. } => {
            *request_id = "foreign".into();
            (Lane::Query, Lane::Command, invalid())
        }
        _ => return Err("not an RPC".into()),
    };
    assert_eq!(other.validate(&request), Err(invalid()));
    assert!(!bridge::urgent(&request));
    leg(lane, &request, Some(&reply), Ok(reply.clone())).await?;
    let error = ProtocolError::new(ErrorCode::PolicyHardRefusal, "拒绝")
        .with_details("offline")
        .with_recovery_action(ErrorRecoveryAction::RetryAfterMs {
            delay_ms: SafeU64::MAX,
        });
    let mut rejection = ServerFrame::Error {
        request_id: Some("rpc".into()),
        subscription_id: None,
        error: error.clone(),
    };
    leg(lane, &request, Some(&rejection), Err(error)).await?;
    if let ServerFrame::Error {
        subscription_id, ..
    } = &mut rejection
    {
        *subscription_id = Some("stray".into());
    }
    invalid_replies.extend([wrong_id, rejection]);
    for bad in invalid_replies {
        leg(lane, &request, Some(&bad), Err(mismatch.clone())).await?;
    }
    if matches!(lane, Lane::Command) {
        leg(lane, &request, None, Err(mismatch)).await?;
    }
    Ok(())
}

pub(super) async fn query_pair(query: Q, result: S, bad: impl IntoIterator<Item = S>) -> Test {
    let reply = |result| ServerFrame::QueryResult {
        request_id: "rpc".into(),
        result,
    };
    verify(
        ClientFrame::Query {
            request_id: "rpc".into(),
            query,
        },
        reply(result),
        bad.into_iter()
            .chain([S::BotList { bots: vec![] }])
            .map(reply)
            .collect(),
    )
    .await
}

pub(super) async fn command_pair(command: C, result: A, bad: impl IntoIterator<Item = A>) -> Test {
    let reply = |result| ServerFrame::CommandAck {
        request_id: "rpc".into(),
        result,
    };
    verify(
        ClientFrame::Command {
            request_id: "rpc".into(),
            command,
        },
        reply(result),
        bad.into_iter()
            .chain([A::DebugLoggingUpdated { enabled: false }])
            .map(reply)
            .collect(),
    )
    .await
}

#[tokio::test]
async fn browser_reads_and_lifecycle() -> Test {
    use BrowserSessionLifecycleState::{Closed, Ready};
    let session_id = SessionId::from("s");
    let summary = |s: &str, f: Option<BrowserFrameSummary>| S::BrowserFrameSummary {
        session_id: s.into(),
        state: Ready,
        frame: f,
    };
    let q = Q::GetBrowserFrameSummary {
        session_id: session_id.clone(),
    };
    query_pair(
        q.clone(),
        summary("s", Some(frame("s"))),
        [summary("s", Some(frame("other"))), summary("other", None)],
    )
    .await?;
    query_pair(q, summary("s", None), []).await?;
    let mut wrong = diagnostics(String::new());
    if let S::BrowserDiagnostics { diagnostics } = &mut wrong {
        diagnostics.session_id = "other".into();
    }
    query_pair(diag_query(), diagnostics("诊断\n\"".into()), [wrong]).await?;
    let viewport = BrowserViewport::default();
    let opened = |s: &str| A::BrowserSessionOpened {
        session_id: s.into(),
        state: Ready,
        viewport,
    };
    command_pair(
        C::OpenBrowserSession {
            session_id: session_id.clone(),
            viewport: Some(viewport),
        },
        opened("s"),
        [opened("other")],
    )
    .await?;
    let closed = |s: &str| A::BrowserSessionClosed {
        session_id: s.into(),
        state: Closed,
        cleanup: ProcessCleanupStatus::Confirmed,
    };
    command_pair(
        C::CloseBrowserSession {
            session_id: session_id.clone(),
        },
        closed("s"),
        [closed("other")],
    )
    .await?;
    let navigated = |s: &str| A::BrowserNavigated {
        session_id: s.into(),
        viewport,
        outcome_unknown: true,
    };
    for action in [
        BrowserNavigationAction::Reload,
        BrowserNavigationAction::Back,
        BrowserNavigationAction::Forward,
        BrowserNavigationAction::Navigate {
            url: "https://offline.invalid".into(),
        },
        BrowserNavigationAction::SetViewport { viewport },
    ] {
        command_pair(
            C::NavigateBrowser {
                session_id: session_id.clone(),
                action,
            },
            navigated("s"),
            [navigated("other")],
        )
        .await?;
    }
    let capture = |s: &str| A::BrowserFrameCaptured { frame: frame(s) };
    command_pair(
        C::CaptureBrowserFrame { session_id },
        capture("s"),
        [capture("other")],
    )
    .await
}

#[tokio::test]
async fn browser_actions_bind_the_displayed_frame() -> Test {
    let f = frame("s");
    let id = f.frame_id;
    let point = ImagePoint {
        x: 0.5,
        y: 12.25,
        width: 800.,
        height: 600.,
    };
    let draft = BrowserAnnotationDraft {
        trust: ContentTrust::UntrustedWebContent,
        annotation: ElementAnnotation::untrusted(
            f.origin,
            "button",
            None,
            "<button/>",
            f.viewport_box,
            1.,
            None,
            "备注",
            id.document_epoch,
            id.sequence,
        ),
        frame_id: id.clone(),
        timestamp_ms: SafeU64::MAX,
        page_x: 1,
        page_y: 3,
        tag: "button".into(),
        attributes: vec![],
        role: None,
        name: None,
        requires_human_confirmation: true,
    };
    let annotation = |s: &str| C::AnnotateBrowserElement {
        session_id: s.into(),
        frame_id: id.clone(),
        point,
        user_note: "备注".into(),
    };
    let annotated = |draft| A::BrowserElementAnnotated {
        draft: Box::new(draft),
    };
    let mut stale = draft.clone();
    stale.annotation.frame_seq = 8.into();
    command_pair(
        annotation("s"),
        annotated(draft.clone()),
        [
            annotated(stale),
            annotated(BrowserAnnotationDraft {
                requires_human_confirmation: false,
                ..draft.clone()
            }),
            annotated(BrowserAnnotationDraft {
                frame_id: frame("other").frame_id,
                ..draft
            }),
        ],
    )
    .await?;
    let invalid_request = |command| {
        assert_eq!(
            Lane::Command.validate(&ClientFrame::Command {
                request_id: "r".into(),
                command
            }),
            Err(invalid())
        )
    };
    invalid_request(annotation("other"));
    for count in [0, 1, 65] {
        invalid_request(C::DispatchBrowserInput {
            session_id: "s".into(),
            action: BrowserInputAction::Drag {
                frame_id: id.clone(),
                points: vec![point; count],
            },
        });
    }
    for action in [
        BrowserInputAction::Drag {
            frame_id: id.clone(),
            points: vec![point; 2],
        },
        BrowserInputAction::Click {
            frame_id: id.clone(),
            point,
        },
        BrowserInputAction::InsertText {
            frame_id: id.clone(),
            text: "offline".into(),
        },
        BrowserInputAction::Scroll {
            frame_id: id.clone(),
            point,
            delta_x: -4,
            delta_y: 37,
        },
    ] {
        let dispatch = |s: &str| C::DispatchBrowserInput {
            session_id: s.into(),
            action: action.clone(),
        };
        invalid_request(dispatch("other"));
        let ack = |frame_id| A::BrowserInputDispatched {
            session_id: "s".into(),
            frame_id,
            dispatched: false,
            outcome_unknown: true,
        };
        command_pair(
            dispatch("s"),
            ack(id.clone()),
            [
                ack(FrameId {
                    target_generation: 9.into(),
                    ..id.clone()
                }),
                ack(FrameId {
                    document_epoch: 9.into(),
                    ..id.clone()
                }),
                ack(FrameId {
                    sequence: 9.into(),
                    ..id.clone()
                }),
                ack(frame("other").frame_id),
            ],
        )
        .await?;
    }
    Ok(())
}

fn digest() -> Sha256Hex {
    "a".repeat(64).into()
}

#[tokio::test]
async fn scm_account_scope_checkout_and_reclaim() -> Test {
    let account = ScmAccountScope {
        host: "offline.invalid".into(),
        account_id: "account".into(),
    };
    let page = GitHubSummaryPage {
        account_scope: account.clone(),
        repository: "org/repo".into(),
        etag_cache_hit: true,
        not_modified_304: true,
        quota: Some(ScmQuotaReserveSnapshot {
            limit: 5000,
            remaining: 250,
            remaining_percent: 5.,
            reserve_ratio_bps: 1000,
            background_poll_allowed: false,
            reset_at_ms: SafeU64::MAX,
            updated_at_ms: 23.into(),
        }),
        pull_requests: vec![],
        issues: vec![],
        check_runs: vec![],
        has_next_page: false,
    };
    let summary = |p| S::GitHubSummary {
        summary: Box::new(p),
    };
    query_pair(
        Q::FetchGitHubSummary {
            account_scope: account.clone(),
            repository: page.repository.clone(),
            query: GitHubQueryKind::CheckRuns {
                commit_oid: "offline".into(),
                page: 1,
            },
            priority: ScmRequestPriority::UserInitiated,
        },
        summary(page.clone()),
        [
            summary(GitHubSummaryPage {
                repository: "other".into(),
                ..page.clone()
            }),
            summary(GitHubSummaryPage {
                account_scope: ScmAccountScope {
                    account_id: "other".into(),
                    ..account.clone()
                },
                ..page
            }),
        ],
    )
    .await?;
    let w = WorktreeSummary {
        is_main: None,
        is_current: None,
        is_bound: None,
        worktree_id: "tree".into(),
        workspace_scope_id: "scope".into(),
        kind: CheckoutKind::ManagedWorktree,
        branch_name: "topic".into(),
        head_oid: None,
        display_label: "work".into(),
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: vec![],
        account_scope: Some(account),
    };
    let other = WorktreeSummary {
        workspace_scope_id: "foreign".into(),
        ..w.clone()
    };
    let list = |s: &str, tree| S::WorktreeList {
        workspace_scope_id: s.into(),
        worktrees: vec![tree],
    };
    query_pair(
        Q::ListWorktrees {
            workspace_scope_id: w.workspace_scope_id.clone(),
        },
        list("scope", w.clone()),
        [list("scope", other.clone()), list("foreign", other.clone())],
    )
    .await?;
    let created = |worktree| A::WorktreeCreated { worktree };
    command_pair(
        C::CreateManagedWorktree {
            workspace_scope_id: w.workspace_scope_id.clone(),
            branch_name: w.branch_name.clone(),
            base_ref: Some("main".into()),
            account_scope: w.account_scope.clone(),
        },
        created(w.clone()),
        [
            created(other),
            created(WorktreeSummary {
                account_scope: None,
                ..w.clone()
            }),
            created(WorktreeSummary {
                kind: CheckoutKind::SharedCheckout,
                ..w.clone()
            }),
        ],
    )
    .await?;
    // W15-W2A review: the protocol serde samples (tests.rs:1344,1457)
    // reuse the old branch. An RPC success must echo the requested one.
    let switched = |worktree| A::WorktreeSwitched { worktree };
    let next = WorktreeSummary {
        branch_name: "w15/w2a-proto-v2".into(),
        ..w.clone()
    };
    command_pair(
        C::SwitchWorktreeBranch {
            worktree_id: w.worktree_id.clone(),
            branch_name: next.branch_name.clone(),
        },
        switched(next.clone()),
        [
            switched(WorktreeSummary {
                worktree_id: "other".into(),
                ..next
            }),
            switched(WorktreeSummary {
                branch_name: "w15/w2a-proto".into(),
                ..w.clone()
            }),
        ],
    )
    .await?;
    let reclaimed = |t: &str| A::WorktreeReclaimed {
        worktree_id: t.into(),
        outcome: WorktreeReclaimOutcome::OutcomeUnknown {
            detail: "pending".into(),
        },
    };
    for stage in [
        WorktreeReclaimStage::BeginQuiesce,
        WorktreeReclaimStage::AbortQuiesce,
        WorktreeReclaimStage::TombstoneToTrash,
        WorktreeReclaimStage::CompleteReap,
    ] {
        command_pair(
            C::ReclaimManagedWorktree {
                worktree_id: w.worktree_id.clone(),
                stage,
            },
            reclaimed("tree"),
            [reclaimed("other")],
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn scm_hook_plan_and_execution_are_only_data() -> Test {
    let file = HookFileIdentity {
        device_id: 16.into(),
        inode: SafeU64::MAX,
        sha256: digest(),
    };
    let plan = HookApprovalRequestSummary {
        plan_id: "plan".into(),
        worktree_id: "tree".into(),
        action: ScmHookActionKind::Push {
            remote: "origin".into(),
        },
        combined_digest: digest(),
        hooks: vec![HookFileSnapshotSummary {
            kind: ScmHookKind::PrePush,
            relative_label: "pre-push".into(),
            preview_summary: "offline".into(),
            identity: file.clone(),
        }],
        hooks_enabled_by_user: true,
        expires_at_ms: Some(SafeU64::MAX),
    };
    let prepared = |plan| A::ScmHookPlanPrepared {
        plan,
        requires_human_approval: true,
    };
    let different = HookApprovalRequestSummary {
        worktree_id: "other".into(),
        ..plan.clone()
    };
    command_pair(
        C::PrepareScmHookPlan {
            worktree_id: plan.worktree_id.clone(),
            action: plan.action.clone(),
            hooks_enabled_by_user: true,
        },
        prepared(plan.clone()),
        [
            prepared(different.clone()),
            prepared(HookApprovalRequestSummary {
                action: ScmHookActionKind::WorktreeSetup {
                    setup_label: "setup".into(),
                },
                ..plan.clone()
            }),
        ],
    )
    .await?;
    // Protocol tests.rs:1524-1554 independently round-trips Setup and
    // Push. Reusing that Push plan for the Setup request is not a valid ACK.
    let setup = HookApprovalRequestSummary {
        action: ScmHookActionKind::WorktreeSetup {
            setup_label: "setup.sh".into(),
        },
        hooks: vec![HookFileSnapshotSummary {
            kind: ScmHookKind::WorktreeSetup,
            relative_label: "setup.sh".into(),
            ..plan.hooks[0].clone()
        }],
        ..plan.clone()
    };
    command_pair(
        C::PrepareScmHookPlan {
            worktree_id: setup.worktree_id.clone(),
            action: setup.action.clone(),
            hooks_enabled_by_user: true,
        },
        prepared(setup),
        [prepared(plan.clone())],
    )
    .await?;
    // W2 B2e: a branch label can be the setup label (WorktreeGitHubPanel).
    // A preview path must not erase the plan identity or review requirement.
    let mut nested = plan.clone();
    nested.action = ScmHookActionKind::WorktreeSetup {
        setup_label: "qa/second".into(),
    };
    nested.hooks[0].kind = ScmHookKind::WorktreeSetup;
    nested.hooks[0].preview_summary = "file:///private/unique-parent-W2".into();
    let command = C::PrepareScmHookPlan {
        worktree_id: nested.worktree_id.clone(),
        action: nested.action.clone(),
        hooks_enabled_by_user: true,
    };
    let ack = |plan| ServerFrame::CommandAck {
        request_id: "hook".into(),
        result: prepared(plan),
    };
    let wire = ack(nested.clone());
    nested.hooks[0].preview_summary = "[redacted]".into();
    leg(
        Lane::Command,
        &ClientFrame::Command {
            request_id: "hook".into(),
            command,
        },
        Some(&wire),
        Ok(ack(nested)),
    )
    .await?;
    let execute = C::ExecuteApprovedScmHook {
        plan_id: plan.plan_id.clone(),
        worktree_id: plan.worktree_id.clone(),
        expected_combined_digest: digest(),
        verified_identities: vec![file],
        hooks_enabled_by_user: true,
    };
    use HookExecutionOutcome::*;
    let executed = |outcome| A::ScmHookExecuted { outcome };
    let approved = |id: &str, combined_digest| {
        executed(ExecutedApproved {
            plan_id: id.into(),
            combined_digest,
        })
    };
    command_pair(
        execute.clone(),
        approved("plan", digest()),
        [
            approved("other", digest()),
            approved("plan", "b".repeat(64).into()),
            executed(PendingHumanApproval { summary: different }),
            executed(PendingHumanApproval {
                summary: HookApprovalRequestSummary {
                    hooks: vec![],
                    ..plan.clone()
                },
            }),
        ],
    )
    .await?;
    for outcome in [
        PendingHumanApproval { summary: plan },
        ExecutedWithHooksDisabled,
        RejectedToctouMismatch {
            detail: "changed".into(),
        },
        Denied {
            reason: "denied".into(),
        },
        OutcomeUnknown {
            detail: "unknown".into(),
        },
    ] {
        command_pair(execute.clone(), executed(outcome), []).await?;
    }
    Ok(())
}

#[tokio::test]
async fn harness_scopes_and_bot_bindings() -> Test {
    let ws = Some(WorkspaceScopeId::from("scope"));
    let descriptor = SecretRefDescriptor {
        scheme: SecretRefScheme::Keychain,
        redacted_label: "synthetic".into(),
        credential_handle_id: None,
    };
    let server = McpServerSummary {
        server_id: "mcp".into(),
        name: "offline".into(),
        server_fingerprint: digest(),
        workspace_scope_id: ws.clone(),
        enabled: true,
        shared_across_sessions: false,
        state: McpServerState::Dormant,
        cached_tool_count: 0,
        cached_tools: vec![],
        idle_timeout_ms: 300000.into(),
        scale_to_zero_remaining_ms: None,
        observed_rss_bytes: 0.into(),
        max_rss_bytes: SafeU64::MAX,
        spawn_count: 0.into(),
        secret_refs: vec![descriptor.clone()],
        lazy_search_active: false,
        exposed_schema_bytes: None,
    };
    query_pair(
        Q::ListMcpServers {
            workspace_scope_id: ws.clone(),
        },
        S::McpServerList {
            servers: vec![
                server.clone(),
                McpServerSummary {
                    workspace_scope_id: None,
                    server_id: "global".into(),
                    ..server.clone()
                },
            ],
        },
        [S::McpServerList {
            servers: vec![McpServerSummary {
                workspace_scope_id: Some("other".into()),
                ..server.clone()
            }],
        }],
    )
    .await?;
    let updated = |server| A::McpServerUpdated { server };
    for action in [
        McpServerControlAction::Enable {
            secret_ref: Some(descriptor.clone()),
        },
        McpServerControlAction::Disable,
        McpServerControlAction::Wake,
        McpServerControlAction::Reclaim,
    ] {
        let mut reply = server.clone();
        match &action {
            McpServerControlAction::Disable => reply.enabled = false,
            McpServerControlAction::Wake => {
                reply.state = McpServerState::Starting {
                    started_at_ms: 1.into(),
                }
            }
            McpServerControlAction::Enable { .. } | McpServerControlAction::Reclaim => {}
        }
        command_pair(
            C::ControlMcpServer {
                server_id: server.server_id.clone(),
                action,
            },
            updated(reply.clone()),
            [updated(McpServerSummary {
                server_id: "other".into(),
                ..reply
            })],
        )
        .await?;
    }
    let bot = BotId::from("bot");
    let target = |id: &str| SkillBindingTarget::Bot { bot_id: id.into() };
    let binding = SkillBindingSummary {
        target: target("bot"),
        skill_name: "review".into(),
        content_digest: digest(),
        enabled: true,
        credential_ref: Some(descriptor),
    };
    let manifest = |scope| SkillManifestSummary {
        name: "review".into(),
        trigger_description: "fixture".into(),
        scope,
        content_digest: digest(),
        revision: 1.into(),
        slash_command: None,
        lifecycle_hook: None,
    };
    let catalog = |scope, b| S::SkillCatalog {
        manifests: vec![manifest(SkillScope::Global), manifest(scope)],
        bindings: vec![b],
    };
    let other = SkillBindingSummary {
        target: target("other"),
        ..binding.clone()
    };
    query_pair(
        Q::ListSkills {
            workspace_scope_id: ws.clone(),
            bot_id: Some(bot.clone()),
        },
        catalog(
            SkillScope::Bot {
                bot_id: bot.clone(),
            },
            binding.clone(),
        ),
        [
            catalog(
                SkillScope::Bot {
                    bot_id: "other".into(),
                },
                binding.clone(),
            ),
            catalog(
                SkillScope::Workspace {
                    workspace_scope_id: "other".into(),
                },
                binding.clone(),
            ),
            catalog(SkillScope::Global, other.clone()),
        ],
    )
    .await?;
    let ack = |binding| A::BotSkillBindingUpdated { binding };
    let unbound = SkillBindingSummary {
        enabled: false,
        credential_ref: None,
        ..binding.clone()
    };
    command_pair(
        C::BindBotSkill {
            bot_id: bot.clone(),
            workspace_scope_id: ws.clone(),
            skill_name: binding.skill_name.clone(),
            content_digest: digest(),
            credential_ref: binding.credential_ref.clone(),
        },
        ack(binding.clone()),
        [
            ack(other),
            ack(unbound.clone()),
            ack(SkillBindingSummary {
                content_digest: "b".repeat(64).into(),
                ..binding.clone()
            }),
            ack(SkillBindingSummary {
                credential_ref: None,
                ..binding.clone()
            }),
        ],
    )
    .await?;
    command_pair(
        C::UnbindBotSkill {
            bot_id: bot,
            workspace_scope_id: ws,
            skill_name: binding.skill_name.clone(),
        },
        ack(unbound.clone()),
        [
            ack(binding),
            ack(SkillBindingSummary {
                skill_name: "foreign".into(),
                ..unbound.clone()
            }),
            ack(SkillBindingSummary {
                target: SkillBindingTarget::Global,
                ..unbound
            }),
        ],
    )
    .await
}

#[tokio::test]
async fn managed_pty_preserves_short_utf8_write_and_lane() -> Test {
    let dimensions = PtyDimensions {
        cols: 120,
        rows: 24,
    };
    let p = PtySessionSummary {
        pty_session_id: "p".into(),
        session_id: Some("s".into()),
        workspace_scope_id: Some("scope".into()),
        dimensions,
        state: PtySessionState::Running,
        started_at_ms: 1.into(),
        title: None,
        raw_ansi: false,
    };
    let started = |pty| A::PtySessionStarted { pty };
    command_pair(
        C::StartPtySession {
            session_id: p.session_id.clone(),
            workspace_scope_id: p.workspace_scope_id.clone(),
            dimensions,
            initial_label: Some("终端".into()),
        },
        started(p.clone()),
        [
            started(PtySessionSummary {
                session_id: None,
                ..p.clone()
            }),
            started(PtySessionSummary {
                workspace_scope_id: None,
                ..p
            }),
        ],
    )
    .await?;
    let accepted = |id: &str, lane, n: u32| A::PtyInputAccepted {
        pty_session_id: id.into(),
        lane,
        accepted_bytes: n.into(),
    };
    use PtyInputLane::{Express, Standard};
    command_pair(
        input("界\r".into()),
        accepted("p", Express, 3),
        [
            accepted("p", Standard, 3),
            accepted("p", Express, 5),
            accepted("other", Express, 3),
        ],
    )
    .await?;
    let resized = |id: &str, dimensions| A::PtySessionResized {
        pty_session_id: id.into(),
        dimensions,
    };
    command_pair(
        C::ResizePtySession {
            pty_session_id: "p".into(),
            dimensions,
        },
        resized("p", dimensions),
        [
            resized("other", dimensions),
            resized(
                "p",
                PtyDimensions {
                    cols: 80,
                    ..dimensions
                },
            ),
        ],
    )
    .await?;
    let terminated = |id: &str| A::PtySessionTerminated {
        pty_session_id: id.into(),
        cleanup: ProcessCleanupStatus::Confirmed,
    };
    command_pair(
        C::TerminatePtySession {
            pty_session_id: "p".into(),
            force: false,
        },
        terminated("p"),
        [terminated("other")],
    )
    .await
}

#[tokio::test]
async fn d21_reads_and_decisions_correlate_original_checkpoint() -> Test {
    let status = UpgradeStatusSnapshot {
        current_version: "v1".into(),
        phase: UpgradePhase::RolledBack {
            restored_version: "v1".into(),
            reason: UpgradeRollbackReason::TrialTimedOut {
                elapsed_ms: 5000.into(),
                timeout_ms: 4500.into(),
            },
            rolled_back_at_ms: SafeU64::MAX,
        },
        trial_timeout_ms: 4500.into(),
        snapshot_precheck: Some(UpgradeSnapshotPrecheckSummary {
            verified: true,
            main_db_bytes: 10.into(),
            required_disk_bytes: 25.into(),
            available_disk_bytes: 50.into(),
            main_sha256: Some(digest()),
            has_wal_digest: true,
            has_shm_digest: false,
        }),
        updated_at_ms: SafeU64::MAX,
    };
    query_pair(Q::GetUpgradeStatus, S::UpgradeStatus { status }, []).await?;
    let entry = RecoveryCheckpointSummary {
        command_id: "original".into(),
        action_id: "action".into(),
        session_id: "s".into(),
        turn_id: "turn".into(),
        attempt_count: 1,
        max_recovery_attempts: 3,
        status: RecoveryCheckpointStatus::Review,
        disposition: RecoveryDispositionKind::OutcomeUnknownReview {
            reasons: vec![RecoveryHumanReviewReason::UnknownExternalWrite],
        },
        has_unknown_external_write: true,
        has_pending_human_approval: false,
        idempotent_safe: false,
        summary: "offline".into(),
    };
    query_pair(
        Q::ListRecoveryCheckpoints {
            include_terminal: false,
        },
        S::RecoveryCheckpointList {
            queue: RecoveryQueueSnapshot {
                auto_resume_safe_count: 0,
                human_review_required_count: 1,
                halted_count: 0,
                entries: vec![entry.clone()],
            },
        },
        [],
    )
    .await?;
    use RecoveryHumanDecision::{Abandon, ConfirmResume};
    let resolved = |entry, applied_decision| A::RecoveryCheckpointResolved {
        entry,
        applied_decision,
    };
    for (decision, other, new_command_id) in [
        (ConfirmResume, Abandon, Some("new".into())),
        (Abandon, ConfirmResume, None),
    ] {
        command_pair(
            C::ResolveRecoveryCheckpoint {
                command_id: entry.command_id.clone(),
                action_id: entry.action_id.clone(),
                decision,
                new_command_id,
            },
            resolved(entry.clone(), decision),
            [
                resolved(entry.clone(), other),
                resolved(
                    RecoveryCheckpointSummary {
                        command_id: "new".into(),
                        ..entry.clone()
                    },
                    decision,
                ),
                resolved(
                    RecoveryCheckpointSummary {
                        action_id: "foreign".into(),
                        ..entry.clone()
                    },
                    decision,
                ),
            ],
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn shared_checkout_and_active_turn_refusals_are_successful_reclaim_results() -> Test {
    let worktree_id = WorktreeId::from("primary");
    let request = C::ReclaimManagedWorktree {
        worktree_id: worktree_id.clone(),
        stage: WorktreeReclaimStage::BeginQuiesce,
    };
    for (outcome, shape) in [
        (
            WorktreeReclaimOutcome::RejectedSharedCheckout,
            serde_json::json!({"kind":"rejected_shared_checkout"}),
        ),
        (
            WorktreeReclaimOutcome::RejectedActiveTurns { active_turns: 3 },
            serde_json::json!({"kind":"rejected_active_turns","active_turns":3}),
        ),
    ] {
        let reply = A::WorktreeReclaimed {
            worktree_id: worktree_id.clone(),
            outcome,
        };
        assert_eq!(serde_json::to_value(&reply)?["outcome"], shape);
        command_pair(request.clone(), reply, []).await?;
    }
    let ack = |text: &str| ServerFrame::CommandAck {
        request_id: "reclaim".into(),
        result: A::WorktreeReclaimed {
            worktree_id: worktree_id.clone(),
            outcome: WorktreeReclaimOutcome::OutcomeUnknown {
                detail: text.into(),
            },
        },
    };
    leg(
        Lane::Command,
        &ClientFrame::Command {
            request_id: "reclaim".into(),
            command: request,
        },
        Some(&ack("retirement failed /private/unique-parent-W2")),
        Ok(ack("[redacted]")),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn shared_checkout_labels_and_safe_scm_diagnostics_survive_tauri() -> Test {
    use tauri::ipc::InvokeResponse;
    let tree = WorktreeSummary {
        is_main: None,
        is_current: None,
        is_bound: None,
        worktree_id: "primary".into(),
        workspace_scope_id: "scope".into(),
        kind: CheckoutKind::SharedCheckout,
        branch_name: "qa/second".into(),
        head_oid: None,
        display_label: "主检出".into(),
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: vec![],
        account_scope: None,
    };
    let list = Q::ListWorktrees {
        workspace_scope_id: "scope".into(),
    };
    let listed = |tree| S::WorktreeList {
        workspace_scope_id: "scope".into(),
        worktrees: vec![tree],
    };
    query_pair(
        list.clone(),
        listed(tree.clone()),
        [listed(WorktreeSummary {
            display_label: "/private/parent".into(),
            ..tree.clone()
        })],
    )
    .await?;
    let switch = C::SwitchWorktreeBranch {
        worktree_id: "primary".into(),
        branch_name: "qa/second".into(),
    };
    command_pair(
        switch.clone(),
        A::WorktreeSwitched {
            worktree: tree.clone(),
        },
        [],
    )
    .await?;
    let cmd = |command| ClientFrame::Command {
        request_id: "rpc".into(),
        command,
    };
    for (lane, request) in [
        (
            Lane::Query,
            ClientFrame::Query {
                request_id: "rpc".into(),
                query: list,
            },
        ),
        (Lane::Command, cmd(switch)),
        (
            Lane::Command,
            cmd(C::ReclaimManagedWorktree {
                worktree_id: "primary".into(),
                stage: WorktreeReclaimStage::BeginQuiesce,
            }),
        ),
        (
            Lane::Command,
            cmd(C::PrepareScmHookPlan {
                worktree_id: "primary".into(),
                action: ScmHookActionKind::WorktreeSetup {
                    setup_label: "setup.sh".into(),
                },
                hooks_enabled_by_user: true,
            }),
        ),
    ] {
        for unsafe_text in [false, true] {
            let m = mock()?;
            let desktop = desktop(&m);
            let mut error = ProtocolError::new(ErrorCode::Conflict, "Checkout busy")
                .with_details("Active checkouts: 2")
                .with_retryable(true)
                .with_recovery_action(ErrorRecoveryAction::RetryAfterMs {
                    delay_ms: 500.into(),
                });
            let mut expected = error.clone();
            if unsafe_text {
                error.details = Some("file:///private/unique-parent-W2".into());
                error.recovery_action = ErrorRecoveryAction::Reauthenticate {
                    backend_id: "sk-example-test-only".into(),
                };
                expected.details = None;
                expected.recovery_action = ErrorRecoveryAction::None;
            }
            let (result, server) = tokio::join!(desktop.request(lane, request.clone()), async {
                let mut io = m.accept(true).await?;
                assert_eq!(read(&mut io).await?, request);
                send(
                    &mut io,
                    &ServerFrame::Error {
                        request_id: Some("rpc".into()),
                        subscription_id: None,
                        error,
                    },
                )
                .await?;
                Test::Ok(io)
            });
            let _io = server?;
            let InvokeResponse::Err(e) = InvokeResponse::from(result) else {
                return Err("unexpected ack".into());
            };
            assert_eq!(e.0, serde_json::to_value(expected)?);
        }
    }
    Ok(())
}
