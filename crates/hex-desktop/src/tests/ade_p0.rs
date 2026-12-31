//! ADE-CORE-P0 desktop bridge & validation tests (D53 Wave A1).
//!
//! Covers:
//! - 10s read/control vs 30s `execution()` channel buckets (`bridge::execution` / `reply_budget`).
//! - 2 MiB chunked IDE protocol bounds (`2,097,152 B` pass / `2,097,153 B` reject, `32,768 B`
//!   chunk pass / `+1 B` reject, `65,536 B` UDS frame pass / `65,537 B` reject, `INV-ADE-26`).
//! - 16 KiB PTY input bound (`16,384 B` pass / `16,385 B` reject, `INV-ADE-13`).
//! - GitHub PR watch bound (`auto_fix_max_attempts <= 2` pass / `3` reject, `INV-ADE-28`).
//! - Forged `CreateGitHubPullRequest.host_approval_receipt_id` & renderer bypass rejection (`INV-ADE-02`).
//! - Plaintext credential rejection & cross-session / invalid session parameter fail-closed checks (`INV-ADE-09`).
//! - `ReviewProposedPlan.transition_to_mode` atomic approval guard (`INV-ADE-02` / `INV-ADE-24`).

use super::*;
use hex_protocol::*;
use std::time::Duration;

fn v7_sid() -> SessionId {
    SessionId::new(uuid::Uuid::now_v7().to_string())
}

fn v7_scope() -> WorkspaceScopeId {
    WorkspaceScopeId::new(uuid::Uuid::now_v7().to_string())
}

fn v7_worktree() -> WorktreeId {
    WorktreeId::new(uuid::Uuid::now_v7().to_string())
}

fn v7_upload() -> WorkspaceUploadId {
    WorkspaceUploadId::new(uuid::Uuid::now_v7().to_string())
}

fn v7_proc() -> ManagedProcessId {
    ManagedProcessId::new(uuid::Uuid::now_v7().to_string())
}

fn sha(ch: char) -> Sha256Hex {
    Sha256Hex::new(std::iter::repeat_n(ch, 64).collect::<String>())
}

fn scm_scope() -> ScmAccountScope {
    ScmAccountScope {
        host: "github.com".into(),
        account_id: "acct-dev".into(),
    }
}

fn qf(query: QueryRequest) -> ClientFrame {
    ClientFrame::Query {
        request_id: RequestId::new("req-ade-p0-q"),
        query,
    }
}

fn cf(command: CommandRequest) -> ClientFrame {
    ClientFrame::Command {
        request_id: RequestId::new("req-ade-p0-c"),
        command,
    }
}

#[test]
fn ade_p0_channel_buckets_and_reply_budgets() {
    let sid = v7_sid();
    let scope = v7_scope();
    let upload = v7_upload();
    let proc_id = v7_proc();

    // 10s read/control bucket (MUST NOT enter execution()).
    let fast_frames = vec![
        qf(QueryRequest::ResolveWorkspaceGitRemote {
            workspace_scope_id: scope.clone(),
        }),
        qf(QueryRequest::ReadWorkspaceFileChunk {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            rel_path: "src/main.rs".into(),
            offset_bytes: SafeU64::ZERO,
            max_bytes: MAX_FILE_CHUNK_BYTES,
        }),
        qf(QueryRequest::ListManagedProcesses {
            session_id: sid.clone(),
        }),
        qf(QueryRequest::ReadManagedProcessLog {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
            cursor: SafeU64::ZERO,
            max_bytes: Some(MAX_MANAGED_PROCESS_LOG_READ_BYTES),
        }),
        qf(QueryRequest::ListManagedPorts {
            session_id: sid.clone(),
        }),
        cf(CommandRequest::BeginWorkspaceFileWrite {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            rel_path: "src/main.rs".into(),
            total_bytes: SafeU64::from_u32(1024),
            expected_sha256: Some(sha('a')),
        }),
        cf(CommandRequest::AppendWorkspaceFileChunk {
            session_id: sid.clone(),
            upload_id: upload.clone(),
            offset_bytes: SafeU64::ZERO,
            chunk_base64: "SGVsbG8=".into(),
        }),
        cf(CommandRequest::StopManagedProcess {
            session_id: sid.clone(),
            proc_id,
        }),
        cf(CommandRequest::WatchGitHubPullRequest {
            session_id: sid.clone(),
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            pr_number: SafeU64::from_u32(42),
            auto_fix_max_attempts: MAX_GITHUB_AUTO_FIX_ATTEMPTS,
        }),
    ];
    for frame in &fast_frames {
        assert!(
            !bridge::execution(frame),
            "expected fast read/control bucket for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), wire::LIMIT);
    }

    // 30s execution() bucket.
    let exec_frames = vec![
        qf(QueryRequest::FetchGitHubFailedCheckLogs {
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            run_id: SafeU64::from_u32(99),
            max_bytes: Some(MAX_GITHUB_CHECK_LOG_BYTES),
        }),
        cf(CommandRequest::CreateGitHubPullRequest {
            workspace_scope_id: scope.clone(),
            worktree_id: v7_worktree(),
            title: "feat: P0 closure".into(),
            body: "Verified build.".into(),
            base_branch: "main".into(),
            draft: false,
            host_approval_receipt_id: None,
        }),
        cf(CommandRequest::CommitWorkspaceFileWrite {
            session_id: sid.clone(),
            upload_id: upload,
            expected_sha256: Some(sha('a')),
            content_sha256: sha('b'),
        }),
        cf(CommandRequest::StartManagedProcess {
            session_id: sid,
            workspace_scope_id: scope,
            command: "npm run dev".into(),
            ready_pattern: Some("ready".into()),
            port_hint: Some(5173),
            cwd_rel: Some("ui".into()),
        }),
    ];
    for frame in &exec_frames {
        assert!(
            bridge::execution(frame),
            "expected 30s execution() bucket for {frame:?}"
        );
        assert_eq!(bridge::reply_budget(frame), Duration::from_secs(30));
    }
}

#[test]
fn ade_p0_chunked_ide_2mib_and_64kib_frame_boundaries() {
    let sid = v7_sid();
    let scope = v7_scope();
    let upload = v7_upload();

    // 2,097,152 B passes; 2,097,153 B fails closed.
    let ok_begin = cf(CommandRequest::BeginWorkspaceFileWrite {
        session_id: sid.clone(),
        workspace_scope_id: scope.clone(),
        rel_path: "src/huge.ts".into(),
        total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES).unwrap_or(SafeU64::ZERO),
        expected_sha256: Some(sha('a')),
    });
    assert!(Lane::Command.validate(&ok_begin).is_ok());

    let over_begin = cf(CommandRequest::BeginWorkspaceFileWrite {
        session_id: sid.clone(),
        workspace_scope_id: scope.clone(),
        rel_path: "src/huge.ts".into(),
        total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES + 1).unwrap_or(SafeU64::ZERO),
        expected_sha256: None,
    });
    assert_eq!(
        Lane::Command.validate(&over_begin).err().map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );

    // 32,768 B raw chunk (43,691 'A' + '=' = 43,692 B Base64) passes; 32,769 B raw chunk fails closed.
    let mut ok_chunk_b64 = "A".repeat(MAX_FILE_CHUNK_BASE64_BYTES - 1);
    ok_chunk_b64.push('=');
    let ok_append = cf(CommandRequest::AppendWorkspaceFileChunk {
        session_id: sid.clone(),
        upload_id: upload.clone(),
        offset_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES - u64::from(MAX_FILE_CHUNK_BYTES))
            .unwrap_or(SafeU64::ZERO),
        chunk_base64: ok_chunk_b64.clone(),
    });
    assert!(Lane::Command.validate(&ok_append).is_ok());
    let encoded = wire::encode(&ok_append);
    assert!(encoded.is_ok());

    // Offset + decoded bytes exceeding 2,097,152 B fails closed.
    let over_offset = cf(CommandRequest::AppendWorkspaceFileChunk {
        session_id: sid.clone(),
        upload_id: upload.clone(),
        offset_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES - u64::from(MAX_FILE_CHUNK_BYTES) + 1)
            .unwrap_or(SafeU64::ZERO),
        chunk_base64: ok_chunk_b64,
    });
    assert!(Lane::Command.validate(&over_offset).is_err());

    // Chunk exceeding 32,768 raw bytes (43,692 'A' = 32,769 raw bytes, +1 B over limit) fails closed.
    let over_chunk = cf(CommandRequest::AppendWorkspaceFileChunk {
        session_id: sid.clone(),
        upload_id: upload.clone(),
        offset_bytes: SafeU64::ZERO,
        chunk_base64: "A".repeat(MAX_FILE_CHUNK_BASE64_BYTES),
    });
    assert!(Lane::Command.validate(&over_chunk).is_err());

    // ReadWorkspaceFileChunk: 32,768 B passes, 32,769 B & 0 B fail closed.
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::ReadWorkspaceFileChunk {
                session_id: sid.clone(),
                workspace_scope_id: scope.clone(),
                rel_path: "src/huge.ts".into(),
                offset_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES).unwrap_or(SafeU64::ZERO),
                max_bytes: MAX_FILE_CHUNK_BYTES,
            }))
            .is_ok()
    );
    for bad_max in [0, MAX_FILE_CHUNK_BYTES + 1] {
        assert!(
            Lane::Query
                .validate(&qf(QueryRequest::ReadWorkspaceFileChunk {
                    session_id: sid.clone(),
                    workspace_scope_id: scope.clone(),
                    rel_path: "src/huge.ts".into(),
                    offset_bytes: SafeU64::ZERO,
                    max_bytes: bad_max,
                }))
                .is_err()
        );
    }
    // Offset > 2,097,152 B fails closed.
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::ReadWorkspaceFileChunk {
                session_id: sid.clone(),
                workspace_scope_id: scope.clone(),
                rel_path: "src/huge.ts".into(),
                offset_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES + 1).unwrap_or(SafeU64::ZERO),
                max_bytes: 1024,
            }))
            .is_err()
    );

    // Whole-frame UDS hard boundary: 65,536 B passes, 65,537 B fails closed in Lane::validate.
    let make_send = |text: String| ClientFrame::Command {
        request_id: RequestId::new("r"),
        command: CommandRequest::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text,
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: Vec::new(),
        },
    };
    let base_len = serde_json::to_vec(&make_send(String::new()))
        .map(|b| b.len())
        .unwrap_or(0);
    let exact_len = MAX_UDS_FRAME_BYTES - base_len;
    let at_65536 = make_send("x".repeat(exact_len));
    let at_65537 = make_send("x".repeat(exact_len + 1));
    assert_eq!(
        serde_json::to_vec(&at_65536).map(|b| b.len()).ok(),
        Some(MAX_UDS_FRAME_BYTES)
    );
    assert_eq!(
        serde_json::to_vec(&at_65537).map(|b| b.len()).ok(),
        Some(MAX_UDS_FRAME_BYTES + 1)
    );
    assert!(Lane::Command.validate(&at_65536).is_ok());
    assert_eq!(
        Lane::Command.validate(&at_65537).err().map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );

    // Path traversal & secret files rejected on chunked read/write.
    for bad_path in ["../escape.rs", "/etc/passwd", ".env", "sub/../../x.rs"] {
        assert!(
            Lane::Command
                .validate(&cf(CommandRequest::BeginWorkspaceFileWrite {
                    session_id: sid.clone(),
                    workspace_scope_id: scope.clone(),
                    rel_path: bad_path.into(),
                    total_bytes: SafeU64::from_u32(16),
                    expected_sha256: None,
                }))
                .is_err()
        );
    }

    // Commit requires valid SHA-256 hex.
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::CommitWorkspaceFileWrite {
                session_id: sid.clone(),
                upload_id: upload.clone(),
                expected_sha256: Some(sha('a')),
                content_sha256: sha('b'),
            }))
            .is_ok()
    );
    assert!(
        Lane::Command
            .validate(&cf(CommandRequest::CommitWorkspaceFileWrite {
                session_id: sid,
                upload_id: upload,
                expected_sha256: None,
                content_sha256: Sha256Hex::new("not-a-sha256"),
            }))
            .is_err()
    );
}

#[test]
fn ade_p0_pty_16kib_github_watch_forged_receipt_and_cross_session_guards() {
    let sid = v7_sid();
    let scope = v7_scope();
    let worktree = v7_worktree();

    // 1. PTY write boundary: 16,384 B passes, 16,385 B fails closed.
    let pty_ok = cf(CommandRequest::WritePtyInput {
        pty_session_id: PtySessionId::new("pty-1"),
        data: "a".repeat(MAX_PTY_INPUT_BYTES),
        lane: PtyInputLane::Standard,
    });
    let pty_over = cf(CommandRequest::WritePtyInput {
        pty_session_id: PtySessionId::new("pty-1"),
        data: "a".repeat(MAX_PTY_INPUT_BYTES + 1),
        lane: PtyInputLane::Standard,
    });
    assert!(Lane::Command.validate(&pty_ok).is_ok());
    assert_eq!(
        Lane::Command.validate(&pty_over).err().map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );

    // 2. WatchGitHubPullRequest auto_fix_max_attempts: 2 passes, 3 fails closed (INV-ADE-28).
    let watch_ok = cf(CommandRequest::WatchGitHubPullRequest {
        session_id: sid.clone(),
        account_scope: scm_scope(),
        repository: "acme/web".into(),
        pr_number: SafeU64::from_u32(7),
        auto_fix_max_attempts: 2,
    });
    let watch_over = cf(CommandRequest::WatchGitHubPullRequest {
        session_id: sid.clone(),
        account_scope: scm_scope(),
        repository: "acme/web".into(),
        pr_number: SafeU64::from_u32(7),
        auto_fix_max_attempts: 3,
    });
    assert!(Lane::Command.validate(&watch_ok).is_ok());
    assert_eq!(
        Lane::Command.validate(&watch_over).err().map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );

    // FetchGitHubFailedCheckLogs max_bytes: 16,384 passes, 16,385 fails closed.
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::FetchGitHubFailedCheckLogs {
                account_scope: scm_scope(),
                repository: "acme/web".into(),
                run_id: SafeU64::from_u32(101),
                max_bytes: Some(MAX_GITHUB_CHECK_LOG_BYTES),
            }))
            .is_ok()
    );
    assert!(
        Lane::Query
            .validate(&qf(QueryRequest::FetchGitHubFailedCheckLogs {
                account_scope: scm_scope(),
                repository: "acme/web".into(),
                run_id: SafeU64::from_u32(101),
                max_bytes: Some(MAX_GITHUB_CHECK_LOG_BYTES + 1),
            }))
            .is_err()
    );

    // 3. CreateGitHubPullRequest: renderer_command rejects both forged receipt AND raw bypass.
    let forged = Some(ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string()));
    for receipt in [None, forged] {
        let cmd = CommandRequest::CreateGitHubPullRequest {
            workspace_scope_id: scope.clone(),
            worktree_id: worktree.clone(),
            title: "feat: open PR".into(),
            body: "Clean diff.".into(),
            base_branch: "main".into(),
            draft: false,
            host_approval_receipt_id: receipt,
        };
        assert_eq!(
            bridge::renderer_command(&cmd).err().map(|e| e.code),
            Some(ErrorCode::Unauthorized)
        );
    }

    // Native Lane::Command rejects plaintext credentials in PR title/body and managed command.
    let leaked_pr = cf(CommandRequest::CreateGitHubPullRequest {
        workspace_scope_id: scope.clone(),
        worktree_id: worktree,
        title: "feat: add ghp_1234567890secret".into(),
        body: "details".into(),
        base_branch: "main".into(),
        draft: true,
        host_approval_receipt_id: None,
    });
    assert_eq!(
        Lane::Command.validate(&leaked_pr).err().map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );

    let leaked_proc = cf(CommandRequest::StartManagedProcess {
        session_id: sid.clone(),
        workspace_scope_id: scope.clone(),
        command: "OPENAI_API_KEY=sk-live12345 npm run dev".into(),
        ready_pattern: None,
        port_hint: Some(3000),
        cwd_rel: None,
    });
    assert_eq!(
        Lane::Command.validate(&leaked_proc).err().map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );

    // 4. Cross-session / malformed non-UUIDv7 session_id rejected fail-closed (INV-ADE-09 / INV-ADE-26).
    for bad_sid in ["", "not-a-uuid", "../other-session", "session-1"] {
        let bad_session = SessionId::new(bad_sid);
        assert!(
            Lane::Command
                .validate(&cf(CommandRequest::StopManagedProcess {
                    session_id: bad_session.clone(),
                    proc_id: v7_proc(),
                }))
                .is_err()
        );
        assert!(
            Lane::Query
                .validate(&qf(QueryRequest::ReadManagedProcessLog {
                    session_id: bad_session.clone(),
                    proc_id: v7_proc(),
                    cursor: SafeU64::ZERO,
                    max_bytes: Some(1024),
                }))
                .is_err()
        );
        assert!(
            Lane::Command
                .validate(&cf(CommandRequest::BeginWorkspaceFileWrite {
                    session_id: bad_session,
                    workspace_scope_id: scope.clone(),
                    rel_path: "src/app.ts".into(),
                    total_bytes: SafeU64::from_u32(64),
                    expected_sha256: None,
                }))
                .is_err()
        );
    }

    // 5. ReviewProposedPlan: transition_to_mode permitted only when approved == true,
    // and renderer_command MUST reject forged host_approval_receipt_id (INV-ADE-02).
    let plan_id = ProposedPlanId::new(uuid::Uuid::now_v7().to_string());
    let ok_plan_non_escalating = CommandRequest::ReviewProposedPlan {
        session_id: sid.clone(),
        plan_id: plan_id.clone(),
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::ControlledApproval),
        host_approval_receipt_id: None,
    };
    assert!(bridge::renderer_command(&ok_plan_non_escalating).is_ok());

    let forged_plan_receipt = CommandRequest::ReviewProposedPlan {
        session_id: sid.clone(),
        plan_id: plan_id.clone(),
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
        host_approval_receipt_id: Some(ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string())),
    };
    assert_eq!(
        bridge::renderer_command(&forged_plan_receipt)
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unauthorized)
    );

    let bad_plan_transition = cf(CommandRequest::ReviewProposedPlan {
        session_id: sid,
        plan_id,
        approved: false,
        revision_note: Some("revise step 2".into()),
        transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
        host_approval_receipt_id: None,
    });
    assert_eq!(
        Lane::Command
            .validate(&bad_plan_transition)
            .err()
            .map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );
}

#[test]
fn ade_p0_rpc_pairing_and_approval_fields_contract() -> Test {
    let sid = v7_sid();
    let other_sid = v7_sid();
    let scope = v7_scope();
    let worktree = v7_worktree();
    let upload = v7_upload();
    let proc_id = v7_proc();
    let ts = SafeU64::from_u32(1_000);

    // 1. RPC query pairing (positive & negative).
    assert!(pair::query(
        &QueryRequest::ResolveWorkspaceGitRemote {
            workspace_scope_id: scope.clone(),
        },
        &QueryResponse::WorkspaceGitRemote {
            workspace_scope_id: scope.clone(),
            remote: Some(GitRemoteInfo {
                host: "github.com".into(),
                owner: "acme".into(),
                repo: "web".into(),
                remote_name: "origin".into(),
            }),
        }
    ));
    assert!(!pair::query(
        &QueryRequest::ResolveWorkspaceGitRemote {
            workspace_scope_id: scope.clone(),
        },
        &QueryResponse::WorkspaceGitRemote {
            workspace_scope_id: v7_scope(),
            remote: None,
        }
    ));

    assert!(pair::query(
        &QueryRequest::FetchGitHubFailedCheckLogs {
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            run_id: SafeU64::from_u32(7),
            max_bytes: Some(MAX_GITHUB_CHECK_LOG_BYTES),
        },
        &QueryResponse::GitHubFailedCheckLogs {
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            run_id: SafeU64::from_u32(7),
            log_excerpt: "test failed".into(),
            truncated: false,
            redacted: true,
            fetched_at_ms: ts,
        }
    ));
    // Unredacted failed check logs must fail pairing.
    assert!(!pair::query(
        &QueryRequest::FetchGitHubFailedCheckLogs {
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            run_id: SafeU64::from_u32(7),
            max_bytes: Some(MAX_GITHUB_CHECK_LOG_BYTES),
        },
        &QueryResponse::GitHubFailedCheckLogs {
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            run_id: SafeU64::from_u32(7),
            log_excerpt: "raw".into(),
            truncated: false,
            redacted: false,
            fetched_at_ms: ts,
        }
    ));

    assert!(pair::query(
        &QueryRequest::ReadWorkspaceFileChunk {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            rel_path: "src/app.ts".into(),
            offset_bytes: SafeU64::ZERO,
            max_bytes: 16,
        },
        &QueryResponse::WorkspaceFileChunk {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            rel_path: "src/app.ts".into(),
            chunk_base64: "SGVsbG8=".into(),
            offset_bytes: SafeU64::ZERO,
            chunk_bytes: 5,
            total_bytes: SafeU64::from_u32(5),
            sha256: sha('a'),
            eof: true,
        }
    ));

    let proc_summary = ManagedProcessSummary {
        proc_id: proc_id.clone(),
        session_id: sid.clone(),
        workspace_scope_id: scope.clone(),
        run_ref_id: "runref-1".into(),
        command_preview: "npm run dev".into(),
        cwd_rel: None,
        status: ManagedProcessStatus::Ready,
        port_hint: Some(5173),
        listening_ports: vec![5173],
        exit_code: None,
        started_at_ms: ts,
        updated_at_ms: ts,
    };
    assert!(pair::query(
        &QueryRequest::ListManagedProcesses {
            session_id: sid.clone(),
        },
        &QueryResponse::ManagedProcessList {
            session_id: sid.clone(),
            processes: vec![proc_summary.clone()],
            max_per_session: MAX_MANAGED_PROCESSES_PER_SESSION,
        }
    ));
    // P1-2: Secret in command_preview or port 0 in listening_ports must fail pairing.
    let mut leaked_proc_summary = proc_summary.clone();
    leaked_proc_summary.command_preview = "OPENAI_API_KEY=sk-live12345 npm run dev".into();
    assert!(!pair::query(
        &QueryRequest::ListManagedProcesses {
            session_id: sid.clone(),
        },
        &QueryResponse::ManagedProcessList {
            session_id: sid.clone(),
            processes: vec![leaked_proc_summary.clone()],
            max_per_session: MAX_MANAGED_PROCESSES_PER_SESSION,
        }
    ));
    let mut zero_port_proc = proc_summary.clone();
    zero_port_proc.listening_ports = vec![0];
    assert!(!pair::query(
        &QueryRequest::ListManagedProcesses {
            session_id: sid.clone(),
        },
        &QueryResponse::ManagedProcessList {
            session_id: sid.clone(),
            processes: vec![zero_port_proc.clone()],
            max_per_session: MAX_MANAGED_PROCESSES_PER_SESSION,
        }
    ));
    assert!(pair::query(
        &QueryRequest::ReadManagedProcessLog {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
            cursor: SafeU64::ZERO,
            max_bytes: Some(1024),
        },
        &QueryResponse::ManagedProcessLog {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
            cursor: SafeU64::ZERO,
            next_cursor: SafeU64::from_u32(12),
            dropped_bytes: SafeU64::ZERO,
            log_chunk: "ready on 5173".into(),
            redacted: true,
            eof: false,
        }
    ));
    assert!(pair::query(
        &QueryRequest::ListManagedPorts {
            session_id: sid.clone(),
        },
        &QueryResponse::ManagedPortList {
            session_id: sid.clone(),
            ports: vec![ManagedPortSummary {
                port: 5173,
                host: "127.0.0.1".into(),
                protocol: "tcp".into(),
                session_id: sid.clone(),
                proc_id: Some(proc_id.clone()),
                run_ref_id: Some("runref-1".into()),
                observed_at_ms: ts,
            }],
            scanned_at_ms: ts,
        }
    ));
    // Non-loopback host in ManagedPortList must fail pairing (INV-ADE-16).
    assert!(!pair::query(
        &QueryRequest::ListManagedPorts {
            session_id: sid.clone(),
        },
        &QueryResponse::ManagedPortList {
            session_id: sid.clone(),
            ports: vec![ManagedPortSummary {
                port: 5173,
                host: "0.0.0.0".into(),
                protocol: "tcp".into(),
                session_id: sid.clone(),
                proc_id: Some(proc_id.clone()),
                run_ref_id: None,
                observed_at_ms: ts,
            }],
            scanned_at_ms: ts,
        }
    ));

    // 2. RPC command pairing (positive & negative).
    assert!(pair::command(
        &CommandRequest::CreateGitHubPullRequest {
            workspace_scope_id: scope.clone(),
            worktree_id: worktree.clone(),
            title: "feat: P0".into(),
            body: "clean".into(),
            base_branch: "main".into(),
            draft: true,
            host_approval_receipt_id: None,
        },
        &CommandResponse::GitHubPullRequestCreated {
            workspace_scope_id: scope.clone(),
            worktree_id: worktree.clone(),
            repository: "acme/web".into(),
            pr_number: SafeU64::from_u32(12),
            url: "https://github.com/acme/web/pull/12".into(),
            head_ref: "feat/p0".into(),
            base_ref: "main".into(),
            draft: true,
            created_at_ms: ts,
        }
    ));
    assert!(pair::command(
        &CommandRequest::WatchGitHubPullRequest {
            session_id: sid.clone(),
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            pr_number: SafeU64::from_u32(12),
            auto_fix_max_attempts: 2,
        },
        &CommandResponse::GitHubPullRequestWatched {
            session_id: sid.clone(),
            account_scope: scm_scope(),
            repository: "acme/web".into(),
            pr_number: SafeU64::from_u32(12),
            auto_fix_max_attempts: 2,
            watch_generation: SafeU64::from_u32(1),
            watched_at_ms: ts,
        }
    ));
    assert!(pair::command(
        &CommandRequest::BeginWorkspaceFileWrite {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            rel_path: "src/app.ts".into(),
            total_bytes: SafeU64::from_u32(5),
            expected_sha256: None,
        },
        &CommandResponse::WorkspaceFileWriteBegun {
            upload_id: upload.clone(),
            max_chunk_bytes: MAX_FILE_CHUNK_BYTES,
            expires_at_ms: ts,
        }
    ));
    assert!(pair::command(
        &CommandRequest::AppendWorkspaceFileChunk {
            session_id: sid.clone(),
            upload_id: upload.clone(),
            offset_bytes: SafeU64::ZERO,
            chunk_base64: "SGVsbG8=".into(),
        },
        &CommandResponse::WorkspaceFileChunkAppended {
            upload_id: upload.clone(),
            received_bytes: SafeU64::from_u32(5),
        }
    ));
    assert!(pair::command(
        &CommandRequest::CommitWorkspaceFileWrite {
            session_id: sid.clone(),
            upload_id: upload,
            expected_sha256: Some(sha('a')),
            content_sha256: sha('b'),
        },
        &CommandResponse::WorkspaceFileWriteCommitted {
            rel_path: "src/app.ts".into(),
            sha256: sha('b'),
            bytes_written: SafeU64::from_u32(5),
        }
    ));
    assert!(pair::command(
        &CommandRequest::StartManagedProcess {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            command: "npm run dev".into(),
            ready_pattern: None,
            port_hint: Some(5173),
            cwd_rel: None,
        },
        &CommandResponse::ManagedProcessStarted {
            process: proc_summary.clone(),
            initial_log: "ready".into(),
            ready: true,
        }
    ));
    // P1-2: Secret in initial_log / command_preview or port 0 must fail ManagedProcessStarted pairing.
    assert!(!pair::command(
        &CommandRequest::StartManagedProcess {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            command: "npm run dev".into(),
            ready_pattern: None,
            port_hint: Some(5173),
            cwd_rel: None,
        },
        &CommandResponse::ManagedProcessStarted {
            process: proc_summary,
            initial_log: "Authorization: Bearer secret_token_123".into(),
            ready: true,
        }
    ));
    assert!(!pair::command(
        &CommandRequest::StartManagedProcess {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            command: "npm run dev".into(),
            ready_pattern: None,
            port_hint: Some(5173),
            cwd_rel: None,
        },
        &CommandResponse::ManagedProcessStarted {
            process: leaked_proc_summary,
            initial_log: "ready".into(),
            ready: true,
        }
    ));
    assert!(!pair::command(
        &CommandRequest::StartManagedProcess {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            command: "npm run dev".into(),
            ready_pattern: None,
            port_hint: Some(5173),
            cwd_rel: None,
        },
        &CommandResponse::ManagedProcessStarted {
            process: zero_port_proc,
            initial_log: "ready".into(),
            ready: true,
        }
    ));
    assert!(pair::command(
        &CommandRequest::StopManagedProcess {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
        },
        &CommandResponse::ManagedProcessStopped {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
            cleanup: ProcessCleanupStatus::Confirmed,
            stopped_at_ms: ts,
        }
    ));
    // Cross-session response mismatch must fail pairing.
    assert!(!pair::command(
        &CommandRequest::StopManagedProcess {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
        },
        &CommandResponse::ManagedProcessStopped {
            session_id: other_sid,
            proc_id,
            cleanup: ProcessCleanupStatus::Confirmed,
            stopped_at_ms: ts,
        }
    ));

    // 3. approval::native_frame & approval::intent nullable field + INV-ADE-02 checks.
    let pr_body = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-pr-native",
            "command": {
                "op": "create_git_hub_pull_request",
                "workspace_scope_id": scope.as_str(),
                "worktree_id": worktree.as_str(),
                "title": "feat: P0 PR",
                "body": "Summary",
                "base_branch": "main",
                "draft": true,
                "host_approval_receipt_id": null
            }
        }
    }));
    assert!(approval::intent("hex_native_command", &pr_body).is_ok());

    // Forged receipt rejected on hex_native_command too.
    let forged_pr_body = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-pr-forged",
            "command": {
                "op": "create_git_hub_pull_request",
                "workspace_scope_id": scope.as_str(),
                "worktree_id": worktree.as_str(),
                "title": "feat: P0 PR",
                "body": "Summary",
                "base_branch": "main",
                "draft": true,
                "host_approval_receipt_id": uuid::Uuid::now_v7().to_string()
            }
        }
    }));
    assert_eq!(
        approval::intent("hex_native_command", &forged_pr_body)
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unauthorized)
    );

    // ReviewProposedPlan escalating via hex_native_command accepts null receipt and rejects forged receipt.
    let plan_escalate_body = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-plan-escalate",
            "command": {
                "op": "review_proposed_plan",
                "session_id": sid.as_str(),
                "plan_id": uuid::Uuid::now_v7().to_string(),
                "approved": true,
                "revision_note": null,
                "transition_to_mode": "workspace_auto",
                "host_approval_receipt_id": null
            }
        }
    }));
    assert!(approval::intent("hex_native_command", &plan_escalate_body).is_ok());

    let forged_plan_body = tauri::ipc::InvokeBody::Json(serde_json::json!({
        "frame": {
            "type": "command",
            "request_id": "req-plan-forged",
            "command": {
                "op": "review_proposed_plan",
                "session_id": sid.as_str(),
                "plan_id": uuid::Uuid::now_v7().to_string(),
                "approved": true,
                "revision_note": null,
                "transition_to_mode": "full_autonomy",
                "host_approval_receipt_id": uuid::Uuid::now_v7().to_string()
            }
        }
    }));
    assert_eq!(
        approval::intent("hex_native_command", &forged_plan_body)
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unauthorized)
    );

    // Explicit nulls on new ADE-P0 commands pass approval::native_frame without false rejection.
    for body_json in [
        serde_json::json!({
            "frame": {
                "type": "command",
                "request_id": "req-plan-null",
                "command": {
                    "op": "review_proposed_plan",
                    "session_id": sid.as_str(),
                    "plan_id": uuid::Uuid::now_v7().to_string(),
                    "approved": true,
                    "revision_note": null,
                    "transition_to_mode": null,
                    "host_approval_receipt_id": null
                }
            }
        }),
        serde_json::json!({
            "frame": {
                "type": "command",
                "request_id": "req-begin-null",
                "command": {
                    "op": "begin_workspace_file_write",
                    "session_id": sid.as_str(),
                    "workspace_scope_id": scope.as_str(),
                    "rel_path": "src/main.rs",
                    "total_bytes": 128,
                    "expected_sha256": null
                }
            }
        }),
        serde_json::json!({
            "frame": {
                "type": "command",
                "request_id": "req-proc-null",
                "command": {
                    "op": "start_managed_process",
                    "session_id": sid.as_str(),
                    "workspace_scope_id": scope.as_str(),
                    "command": "npm run dev",
                    "ready_pattern": null,
                    "port_hint": null,
                    "cwd_rel": null
                }
            }
        }),
    ] {
        let body = tauri::ipc::InvokeBody::Json(body_json);
        assert!(approval::native_frame(&body).is_ok());
    }
    Ok(())
}

#[tokio::test]
async fn ade_p0_review_proposed_plan_escalation_requires_host_approval() -> Test {
    let m = mock()?;
    let sid = v7_sid();
    let plan_id = ProposedPlanId::new(uuid::Uuid::now_v7().to_string());
    let ts = SafeU64::from_u32(1_000);

    // 1. Non-escalating ReviewProposedPlan passes ordinary channel without extra prompts or receipts.
    for (approved, mode) in [
        (true, None),
        (true, Some(SessionPermissionMode::ReadOnlyPlan)),
        (true, Some(SessionPermissionMode::ControlledApproval)),
        (false, None),
    ] {
        let cmd = CommandRequest::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan_id.clone(),
            approved,
            revision_note: None,
            transition_to_mode: mode,
            host_approval_receipt_id: None,
        };
        assert_eq!(approval::review::ordinary(&m.peer, &cmd).await, Ok(None));
    }

    // 2. Escalating to WorkspaceAuto or FullAutonomy from ReadOnlyPlan is HARD-REJECTED on ordinary channel.
    for target_mode in [
        SessionPermissionMode::WorkspaceAuto,
        SessionPermissionMode::FullAutonomy,
    ] {
        let snapshot = CanonicalSessionSnapshot {
            summary: SessionSummary {
                session_id: sid.clone(),
                host_id: ExecutionHostId::local(),
                title: "Plan Mode Session".into(),
                target: SessionTarget::DirectBot {
                    bot_id: BotId::new(uuid::Uuid::now_v7().to_string()),
                },
                workspace: WorkspaceScope::Unbound,
                last_seq: SafeU64::from_u32(1),
                is_running: false,
                active_cua_state: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                pinned: false,
                archived: false,
                is_instant: false,
                has_needs_you: false,
                permission_mode: SessionPermissionMode::ReadOnlyPlan,
                parent_session_id: None,
                forked_from_seq: None,
                avatar_hash: None,
            },
            from_seq: SafeU64::ZERO,
            head_seq: SafeU64::from_u32(1),
            truncated: false,
            entries: Vec::new(),
            active_turns: Vec::new(),
            active_cua: None,
            context_usage: None,
            proposed_plans: vec![ProposedPlanCard {
                plan_id: plan_id.clone(),
                session_id: sid.clone(),
                turn_id: None,
                title: "Build fullstack app".into(),
                steps: vec![ProposedPlanStep {
                    step_id: "s1".into(),
                    summary: "Scaffold backend".into(),
                    completed: false,
                    evidence_summary: None,
                }],
                status: ProposedPlanStatus::Pending,
                revision_note: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                workspace_scope_id: None,
            }],
        };
        let cmd = CommandRequest::ReviewProposedPlan {
            session_id: sid.clone(),
            plan_id: plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: Some(target_mode),
            host_approval_receipt_id: None,
        };
        let m_case = mock()?;
        let (res, server) = tokio::join!(approval::review::ordinary(&m_case.peer, &cmd), async {
            let mut io = m_case.accept(true).await?;
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::LoadSession { .. },
            } = read(&mut io).await?
            else {
                return Err("expected LoadSession".into());
            };
            send(
                &mut io,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::SessionLoaded {
                        snapshot: Box::new(snapshot),
                    },
                },
            )
            .await?;
            m_case.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(res.err().map(|e| e.code), Some(ErrorCode::Unauthorized));
    }
    Ok(())
}

#[tokio::test]
async fn ade_p0_create_pr_rejects_inactive_headless_or_same_branch_worktree() -> Test {
    use std::sync::atomic::{AtomicBool, Ordering};
    let scope = v7_scope();
    let worktree_id = v7_worktree();

    let cases = [
        (
            "inactive_quiescing",
            WorktreeLifecycle::Quiescing,
            "feat/p0",
            Some("deadbeef"),
        ),
        (
            "missing_head_oid",
            WorktreeLifecycle::Active,
            "feat/p0",
            None,
        ),
        (
            "same_branch_as_base",
            WorktreeLifecycle::Active,
            "main",
            Some("deadbeef"),
        ),
    ];

    for (label, lifecycle, branch_name, head_oid) in cases {
        let m = mock()?;
        let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
        host.ready.send_replace(Some(m.peer.clone()));
        let state = Desktop::new(host, Shortcut::default());
        let body = tauri::ipc::InvokeBody::Json(serde_json::json!({
            "frame": {
                "type": "command",
                "request_id": format!("req-pr-{label}"),
                "command": {
                    "op": "create_git_hub_pull_request",
                    "workspace_scope_id": scope.as_str(),
                    "worktree_id": worktree_id.as_str(),
                    "title": "feat: P0 PR",
                    "body": "Summary",
                    "base_branch": "main",
                    "draft": false,
                    "host_approval_receipt_id": null
                }
            }
        }));
        let intent = approval::intent("hex_native_command", &body)
            .map_err(|e| format!("intent failed for {label}: {e:?}"))?;
        let summary = WorktreeSummary {
            is_main: None,
            is_current: None,
            is_bound: None,
            worktree_id: worktree_id.clone(),
            workspace_scope_id: scope.clone(),
            kind: CheckoutKind::ManagedWorktree,
            branch_name: branch_name.into(),
            head_oid: head_oid.map(str::to_owned),
            display_label: branch_name.into(),
            lifecycle,
            active_turn_count: 0,
            destructive_git_blocked: false,
            active_leases: Vec::new(),
            account_scope: None,
        };
        let confirmed = Arc::new(AtomicBool::new(false));
        let confirmed_flag = confirmed.clone();
        let (res, server) = tokio::join!(
            approval::dispatch(
                &state,
                &m.peer,
                intent,
                || true,
                move |_| {
                    confirmed_flag.store(true, Ordering::SeqCst);
                    async { Ok(()) }
                }
            ),
            async {
                let mut io = m.accept(true).await?;
                let ClientFrame::Query {
                    request_id,
                    query: QueryRequest::ListWorktrees { .. },
                } = read(&mut io).await?
                else {
                    return Err("expected ListWorktrees".into());
                };
                send(
                    &mut io,
                    &ServerFrame::QueryResult {
                        request_id,
                        result: QueryResponse::WorktreeList {
                            workspace_scope_id: scope.clone(),
                            worktrees: vec![summary],
                        },
                    },
                )
                .await?;
                m.held.lock().await.push(io);
                Test::Ok(())
            }
        );
        server?;
        assert_eq!(
            res.err().map(|e| e.code),
            Some(ErrorCode::Unauthorized),
            "expected fail-closed Unauthorized for {label}"
        );
        assert!(
            !confirmed.load(Ordering::SeqCst),
            "confirm dialog must NOT be shown for invalid worktree case {label}"
        );
    }
    Ok(())
}
