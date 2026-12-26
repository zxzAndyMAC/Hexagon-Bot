//! Demo v3.8 Stage 1 desktop bridge & native adapter tests:
//! - `INV-V38-DROP-01`: `drag.m` hooks only `::WryWebView` subclass `cls` (never `WKWebView`/`NSView`),
//!   0 `draggingPasteboard` reads in hover handlers, >=32ms throttle, 3-path `leave` guarantee,
//!   and `tauri://drag-drop` remains disabled in `events.rs`.
//! - `INV-V38-TREE-01`: `files.m` `+ (int)trash:...` uses `lstat` + `AT_SYMLINK_NOFOLLOW` +
//!   `F_GETPATH`, never follows symlinks (real temp dir symlink test leaves target intact),
//!   and fails closed on dev/ino/parent/kind mismatch.
//! - `INV-V38-DROP-02` & bridge validation: `Landing::IdeTree`, `CommitDroppedImportArgs`,
//!   `bridge::renderer_command`, `Lane::validate`, `rpc::{query, command}`, and
//!   `StreamTopic::WorkspaceDiagnostics` pairing.

use super::*;
use hex_protocol::*;
use tauri::EventTarget;

type Test = std::result::Result<(), Box<dyn std::error::Error>>;

// ---------------------------------------------------------------------------
// 1. INV-V38-DROP-01: drag.m static invariants & events.rs boundary
// ---------------------------------------------------------------------------

#[test]
fn v38_drag_m_only_hooks_wry_subclass_zero_pasteboard_hover_and_three_leave_paths() -> Test {
    let drag_src = include_str!("../drag.m");
    let events_src = include_str!("../events.rs");

    // tauri://drag-drop remains forbidden; hex://native-drag-hover & hex://ide-drop-staged allowed.
    assert!(events::allowed(events::NATIVE_DRAG_HOVER, &EventTarget::Any));
    assert!(events::allowed(events::IDE_DROP_STAGED, &EventTarget::Any));
    assert!(!events::allowed("tauri://drag-drop", &EventTarget::Any));
    assert!(!events::allowed("tauri://drag-enter", &EventTarget::Any));
    assert!(events_src.contains("Never register a JS listener with that broadcast system."));

    // Only concrete `::WryWebView` subclass `cls` is mutated — NEVER WKWebView or NSView.
    assert!(drag_src.contains(r#"containsString:@"::WryWebView""#));
    assert!(!drag_src.contains("class_replaceMethod(WKWebView"));
    assert!(!drag_src.contains("class_addMethod(WKWebView"));
    assert!(!drag_src.contains("class_replaceMethod(NSView"));
    assert!(!drag_src.contains("class_addMethod(NSView"));
    assert!(drag_src.contains("class_addMethod(cls, exitSel, onExit, exitTypes)"));

    // >= 32ms hover throttle.
    assert!(drag_src.contains("32ULL * NSEC_PER_MSEC"));

    // ZERO NSPasteboard / draggingPasteboard reads inside hover functions & hover blocks.
    let hover_start = drag_src
        .find("static BOOL extractHoverPoint(")
        .ok_or("extractHoverPoint missing")?;
    let hover_end = drag_src[hover_start..]
        .find("static BOOL localFile(")
        .ok_or("localFile boundary missing")?
        + hover_start;
    let hover_section = &drag_src[hover_start..hover_end];
    assert!(hover_section.contains("handleHoverMove("));
    assert!(hover_section.contains("handleHoverExit("));
    for line in hover_section.lines() {
        let code = line.split("//").next().unwrap_or("");
        assert!(
            !code.contains("draggingPasteboard") && !code.contains("NSPasteboard"),
            "hover handlers MUST NEVER read NSPasteboard / draggingPasteboard: {line}"
        );
    }

    let guard_start = drag_src
        .find("static void guardDestination(")
        .ok_or("guardDestination missing")?;
    let guard_section = &drag_src[guard_start..];
    for line in guard_section.lines() {
        let code = line.split("//").next().unwrap_or("");
        assert!(
            !code.contains("draggingPasteboard") && !code.contains("NSPasteboard"),
            "guardDestination hover/drop hook installation MUST NEVER read pasteboard: {line}"
        );
    }

    // R2 hardening: !out null guard in takeHover:, method check before imp_implementationWithBlock,
    // and HoverLeave preservation in pushHover.
    assert!(drag_src.contains("if (!NSThread.isMainThread || !out || hoverCount <= 0) return 0;"));
    let check_pos = guard_section
        .find("if (!enterMethod || !updateMethod)")
        .ok_or("enterMethod/updateMethod check missing")?;
    let block_pos = guard_section
        .find("imp_implementationWithBlock")
        .ok_or("imp_implementationWithBlock missing")?;
    assert!(
        check_pos < block_pos,
        "method check MUST happen before imp_implementationWithBlock"
    );
    assert!(drag_src.contains("hoverQueue[idx][0] != HoverLeave"));

    // R2 P1: files.rs uses path-component ends_with (never raw String::ends_with).
    let files_rs_src = include_str!("../files.rs");
    assert!(files_rs_src.contains("Path::new(&proof.canonical_path).ends_with(&target.rel_path)"));
    assert!(!files_rs_src.contains("!proof.canonical_path.ends_with(&target.rel_path)"));

    // Three-path leave guarantee: draggingExited:, performDrop (performDragOperation:), HexagonPicker.clear.
    assert!(drag_src.contains("handleHoverExit("));
    assert!(drag_src.contains("@selector(draggingExited:)"));
    let clear_start = drag_src
        .find("+ (void)clear {")
        .ok_or("HexagonPicker clear missing")?;
    let clear_end = drag_src[clear_start..]
        .find("+ (int)takeHover:")
        .ok_or("takeHover missing")?
        + clear_start;
    assert!(drag_src[clear_start..clear_end].contains("recordHoverLeave("));

    let drop_start = drag_src
        .find("static BOOL performDrop(")
        .ok_or("performDrop missing")?;
    let drop_end = drag_src[drop_start..]
        .find("static void guardDestination(")
        .ok_or("guardDestination missing")?
        + drop_start;
    assert!(drag_src[drop_start..drop_end].contains("recordHoverLeave("));
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. INV-V38-TREE-01: files.m lstat trash does NOT follow symlinks & fails closed
// ---------------------------------------------------------------------------

#[test]
fn v38_files_m_trash_static_lstat_invariants() -> Test {
    let files_src = include_str!("../files.m");
    let trash_start = files_src
        .find("+ (int)trash:(const Buffer *)path")
        .ok_or("HexagonFiles trash selector missing")?;
    let trash_body = &files_src[trash_start..];
    assert!(trash_body.contains("lstat("));
    assert!(trash_body.contains("AT_SYMLINK_NOFOLLOW"));
    assert!(trash_body.contains("F_GETPATH"));
    assert!(trash_body.contains("O_NOFOLLOW_ANY"));
    assert!(trash_body.contains("O_SYMLINK"));
    assert!(trash_body.contains("trashItemAtURL:"));
    assert!(
        !trash_body.contains("URLByResolvingSymlinksInPath"),
        "trash must never resolve symlinks"
    );
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn v38_files_trash_symlink_preserves_target_and_mismatch_fails_closed() -> Test {
    use std::os::unix::fs::{MetadataExt, symlink};

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let parent_meta = std::fs::symlink_metadata(&root)?;

    // External target file that MUST survive trashing a symlink pointing to it.
    let target_file = root.join("external_target.txt");
    std::fs::write(&target_file, b"precious-target-data")?;
    let link_name = format!("v38-test-link-{}", uuid::Uuid::now_v7());
    let link_path = root.join(&link_name);
    symlink(&target_file, &link_path)?;
    let link_meta = std::fs::symlink_metadata(&link_path)?;
    assert!(link_meta.file_type().is_symlink());

    let valid_proof = TrashProof {
        canonical_path: link_path.to_str().ok_or("non-utf8 path")?.to_owned(),
        dev: SafeU64::new(link_meta.dev())?,
        ino: SafeU64::new(link_meta.ino())?,
        parent_dev: SafeU64::new(parent_meta.dev())?,
        parent_ino: SafeU64::new(parent_meta.ino())?,
        is_dir: false,
        is_symlink: true,
    };

    // Fail-closed negative controls: every mismatched field must fail without removing link or target.
    let mut bad_ino = valid_proof.clone();
    bad_ino.ino = SafeU64::new(link_meta.ino().saturating_add(1))?;
    assert!(files::trash_verified(&bad_ino).is_err());

    let mut bad_dev = valid_proof.clone();
    bad_dev.dev = SafeU64::new(link_meta.dev().saturating_add(1))?;
    assert!(files::trash_verified(&bad_dev).is_err());

    let mut bad_parent = valid_proof.clone();
    bad_parent.parent_ino = SafeU64::new(parent_meta.ino().saturating_add(1))?;
    assert!(files::trash_verified(&bad_parent).is_err());

    let mut wrong_kind = valid_proof.clone();
    wrong_kind.is_symlink = false;
    assert!(files::trash_verified(&wrong_kind).is_err());

    let mut both_flags = valid_proof.clone();
    both_flags.is_dir = true;
    assert!(files::trash_verified(&both_flags).is_err());

    assert!(std::fs::symlink_metadata(&link_path).is_ok());
    assert_eq!(std::fs::read(&target_file)?, b"precious-target-data");

    // Positive control: trashing the symlink removes ONLY the symlink; target file stays intact.
    files::trash_verified(&valid_proof).map_err(|e| format!("{e:?}"))?;
    assert!(
        std::fs::symlink_metadata(&link_path).is_err(),
        "symlink itself should be moved to Trash"
    );
    assert_eq!(
        std::fs::read(&target_file)?,
        b"precious-target-data",
        "symlink target file MUST remain untouched"
    );

    // Best-effort cleanup of our uniquely named test symlink from ~/.Trash.
    if let Some(home) = std::env::var_os("HOME") {
        let trashed = std::path::PathBuf::from(home).join(".Trash").join(&link_name);
        if std::fs::symlink_metadata(&trashed).is_ok_and(|m| m.file_type().is_symlink()) {
            let _ = std::fs::remove_file(&trashed);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. INV-V38-DROP-02: Landing::IdeTree & CommitDroppedImport validation
// ---------------------------------------------------------------------------

#[test]
fn v38_landing_ide_tree_and_commit_import_validation() -> Test {
    let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
    let scope = WorkspaceScopeId::new(format!("git-{}", "a".repeat(64)));
    let sha = Sha256Hex::new("b".repeat(64));

    let json = serde_json::json!({
        "zone": "ide_tree",
        "session_id": sid,
        "scope_id": scope,
        "target_rel_dir": "src/components"
    });
    let parsed: media::picker::Landing = serde_json::from_value(json)?;
    assert_eq!(
        parsed,
        media::picker::Landing::IdeTree {
            session_id: sid.clone(),
            scope_id: scope.clone(),
            target_rel_dir: "src/components".to_owned(),
        }
    );

    // Valid root ("") and nested directory.
    assert!(media::picker::validate_ide_tree_landing(&sid, &scope, "").is_ok());
    assert!(media::picker::validate_ide_tree_landing(&sid, &scope, "src/components").is_ok());

    // Invalid relative directories fail closed.
    for bad_dir in [
        "/abs/path",
        "../escape",
        "src/../escape",
        "src/",
        ".git",
        ".git/hooks",
        ".env",
        "a\\b",
        "src/bad\0dir",
    ] {
        assert!(
            media::picker::validate_ide_tree_landing(&sid, &scope, bad_dir).is_err(),
            "expected `{bad_dir}` to be rejected"
        );
    }

    // Invalid session_id or scope_id fails closed.
    assert!(
        media::picker::validate_ide_tree_landing(&SessionId::new("not-v7"), &scope, "src")
            .is_err()
    );
    assert!(
        media::picker::validate_ide_tree_landing(&sid, &WorkspaceScopeId::new("bad"), "src")
            .is_err()
    );

    // CommitDroppedImportArgs validation (compact default_action + sparse overrides).
    let valid_commit = media::picker::CommitDroppedImportArgs {
        batch_id: ImportBatchId::new(uuid::Uuid::now_v7().to_string()),
        session_id: sid.clone(),
        scope_id: scope.clone(),
        default_action: Some(DropConflictResolution::Skip),
        overrides: vec![CommitDroppedImportDecision {
            rel_path: "src/app.tsx".to_owned(),
            resolution: DropConflictResolution::KeepBoth,
            expected_sha256: Some(sha.clone()),
        }],
    };
    assert!(media::picker::validate_commit_dropped_import(&valid_commit).is_ok());

    // Compact 500-item "Apply to remaining" commit with default_action + sparse overrides
    // stays strictly under 52 KiB UDS frame cap.
    let compact_500 = CommitDroppedImportRequest {
        batch_id: ImportBatchId::new(uuid::Uuid::now_v7().to_string()),
        session_id: sid.clone(),
        scope_id: scope.clone(),
        default_action: Some(DropConflictResolution::KeepBoth),
        overrides: (0..10)
            .map(|i| CommitDroppedImportDecision {
                rel_path: format!("src/module_{i}/file_{i}.tsx"),
                resolution: DropConflictResolution::Overwrite,
                expected_sha256: Some(sha.clone()),
            })
            .collect(),
    };
    let encoded_compact = serde_json::to_vec(&compact_500)?;
    assert!(
        encoded_compact.len() < 52 * 1024,
        "compact 500-item CommitDroppedImportRequest must stay well under 52 KiB (got {} B)",
        encoded_compact.len()
    );
    let compact_args = media::picker::CommitDroppedImportArgs {
        batch_id: compact_500.batch_id,
        session_id: compact_500.session_id,
        scope_id: compact_500.scope_id,
        default_action: compact_500.default_action,
        overrides: compact_500.overrides,
    };
    assert!(media::picker::validate_commit_dropped_import(&compact_args).is_ok());

    // Neither default_action nor overrides -> rejected fail-closed.
    let empty_commit = media::picker::CommitDroppedImportArgs {
        batch_id: ImportBatchId::new(uuid::Uuid::now_v7().to_string()),
        session_id: sid.clone(),
        scope_id: scope.clone(),
        default_action: None,
        overrides: Vec::new(),
    };
    assert!(media::picker::validate_commit_dropped_import(&empty_commit).is_err());

    // Oversized > 52 KiB overrides payload fails closed before touching UDS.
    let huge_overrides: Vec<_> = (0..450)
        .map(|i| CommitDroppedImportDecision {
            rel_path: format!("dir/{}/{i}.txt", "a".repeat(120)),
            resolution: DropConflictResolution::Overwrite,
            expected_sha256: Some(sha.clone()),
        })
        .collect();
    let oversized_commit = media::picker::CommitDroppedImportArgs {
        batch_id: ImportBatchId::new(uuid::Uuid::now_v7().to_string()),
        session_id: sid,
        scope_id: scope,
        default_action: Some(DropConflictResolution::Skip),
        overrides: huge_overrides,
    };
    assert!(media::picker::validate_commit_dropped_import(&oversized_commit).is_err());

    let mut bad_sha = valid_commit.clone();
    bad_sha.overrides[0].expected_sha256 = Some(Sha256Hex::new("not-a-sha"));
    assert!(media::picker::validate_commit_dropped_import(&bad_sha).is_err());

    let mut bad_path = valid_commit;
    bad_path.overrides[0].rel_path = ".git/config".to_owned();
    assert!(media::picker::validate_commit_dropped_import(&bad_path).is_err());

    Ok(())
}

// ---------------------------------------------------------------------------
// 4. Bridge validation, renderer_command fail-closed gates & RPC pairing
// ---------------------------------------------------------------------------

#[test]
fn v38_bridge_validation_and_rpc_pairing() -> Test {
    let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
    let scope = WorkspaceScopeId::new(format!("git-{}", "c".repeat(64)));
    let receipt = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
    let sha = Sha256Hex::new("d".repeat(64));

    // Destructive commands & forged receipts MUST be rejected by renderer_command with Unauthorized.
    let blocked_cmds = [
        CommandRequest::DiscardGitWorkingPaths {
            workspace_scope_id: scope.clone(),
            rel_paths: vec!["src/main.rs".to_owned()],
            include_untracked: false,
            host_approval_receipt_id: Some(receipt.clone()),
        },
        CommandRequest::DiscardGitWorkingPaths {
            workspace_scope_id: scope.clone(),
            rel_paths: vec!["src/main.rs".to_owned()],
            include_untracked: false,
            host_approval_receipt_id: None,
        },
        CommandRequest::RunGitStashOp {
            workspace_scope_id: scope.clone(),
            stash_op: GitStashOp::Drop {
                index: 0,
                host_approval_receipt_id: Some(receipt.clone()),
            },
        },
        CommandRequest::RunGitStashOp {
            workspace_scope_id: scope.clone(),
            stash_op: GitStashOp::Drop {
                index: 0,
                host_approval_receipt_id: None,
            },
        },
        CommandRequest::CreateGitCommit {
            workspace_scope_id: scope.clone(),
            message: "feat: forged hook receipt".to_owned(),
            amend: false,
            skip_hooks: false,
            hook_approval_receipt_id: Some(receipt.clone()),
        },
        CommandRequest::RunGitSyncOp {
            workspace_scope_id: scope.clone(),
            sync_op: GitSyncOp::Push {
                force_with_lease: false,
                set_upstream: false,
            },
            host_approval_receipt_id: None,
        },
        CommandRequest::RunGitSyncOp {
            workspace_scope_id: scope.clone(),
            sync_op: GitSyncOp::Fetch,
            host_approval_receipt_id: Some(receipt),
        },
    ];
    for cmd in &blocked_cmds {
        assert!(matches!(
            bridge::renderer_command(cmd),
            Err(ref e) if e.code == ErrorCode::Unauthorized
        ));
    }

    // Valid non-destructive commands pass renderer_command & Lane::Command.validate.
    let switch_cmd = CommandRequest::SwitchGitBranch {
        session_id: sid.clone(),
        workspace_scope_id: scope.clone(),
        branch_name: "feature/v38".to_owned(),
        stash_dirty: true,
    };
    let create_entry = CommandRequest::CreateWorkspaceEntry {
        session_id: sid.clone(),
        scope_id: scope.clone(),
        rel_path: "src/new_mod.rs".to_owned(),
        kind: WorkspaceEntryKind::File,
    };
    let rename_entry = CommandRequest::RenameWorkspaceEntry {
        session_id: sid.clone(),
        scope_id: scope.clone(),
        from_rel_path: "src/new_mod.rs".to_owned(),
        to_rel_path: "src/renamed_mod.rs".to_owned(),
    };
    for cmd in [&switch_cmd, &create_entry, &rename_entry] {
        assert!(bridge::renderer_command(cmd).is_ok());
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-v38"),
            command: cmd.clone(),
        };
        assert!(Lane::Command.validate(&frame).is_ok());
    }

    // Invalid branch name (`-flag`, `..`) and `.git` tree mutations rejected fail-closed.
    for bad_branch in ["-f", "--force", "feat..bad", "bad/.lock"] {
        let bad_switch = CommandRequest::SwitchGitBranch {
            session_id: sid.clone(),
            workspace_scope_id: scope.clone(),
            branch_name: bad_branch.to_owned(),
            stash_dirty: false,
        };
        assert!(bridge::renderer_command(&bad_switch).is_err());
    }
    let bad_git_create = CommandRequest::CreateWorkspaceEntry {
        session_id: sid.clone(),
        scope_id: scope.clone(),
        rel_path: ".git/evil".to_owned(),
        kind: WorkspaceEntryKind::File,
    };
    assert!(bridge::renderer_command(&bad_git_create).is_err());

    // Query validation & RPC pairing.
    let diag_query = QueryRequest::GetWorkspaceDiagnostics {
        workspace_scope_id: scope.clone(),
    };
    assert!(
        Lane::Query
            .validate(&ClientFrame::Query {
                request_id: RequestId::new("q-v38-diag"),
                query: diag_query.clone(),
            })
            .is_ok()
    );
    assert!(rpc::query(
        &diag_query,
        &QueryResponse::WorkspaceDiagnostics {
            snapshot: WorkspaceDiagnosticsSnapshot {
                workspace_scope_id: scope.clone(),
                revision: SafeU64::from_u32(1),
                diagnostics: Vec::new(),
                error_count: 0,
                warning_count: 0,
                truncated: false,
                root_cause_summary: None,
                updated_at_ms: SafeU64::ZERO,
            },
        }
    ));
    assert!(!rpc::query(
        &diag_query,
        &QueryResponse::WorkspaceDiagnostics {
            snapshot: WorkspaceDiagnosticsSnapshot {
                workspace_scope_id: WorkspaceScopeId::new("git-other"),
                revision: SafeU64::from_u32(1),
                diagnostics: Vec::new(),
                error_count: 0,
                warning_count: 0,
                truncated: false,
                root_cause_summary: None,
                updated_at_ms: SafeU64::ZERO,
            },
        }
    ));

    // Command response pairing.
    assert!(rpc::command(
        &switch_cmd,
        &CommandResponse::GitBranchSwitched {
            result: GitBranchSwitchResult {
                workspace_scope_id: scope.clone(),
                branch_name: "feature/v38".to_owned(),
                head_oid: None,
                stash_ref: Some("stash@{0}".to_owned()),
            },
        }
    ));
    assert!(rpc::command(
        &CommandRequest::ApplyGitHunkIndex {
            workspace_scope_id: scope.clone(),
            rel_path: "src/lib.rs".to_owned(),
            hunk_patch: "@@ -1 +1 @@\n-a\n+b\n".to_owned(),
            reverse: false,
            expected_file_sha256: sha.clone(),
        },
        &CommandResponse::GitHunkIndexApplied {
            workspace_scope_id: scope,
            rel_path: "src/lib.rs".to_owned(),
            reverse: false,
            new_file_sha256: sha,
        }
    ));

    Ok(())
}

#[tokio::test]
async fn v38_workspace_diagnostics_stream_topic_validation_and_bounds() -> Test {
    struct NoPeerSource;
    impl streams::Source for NoPeerSource {
        async fn peer(&self) -> Result<Arc<wire::Peer>> {
            Err(unavailable())
        }
    }

    let streams = streams::Streams::default();
    let host = Arc::new(NoPeerSource);

    // Invalid empty workspace_scope_id fails validation BEFORE touching host.peer().
    let bad = streams
        .subscribe(
            Arc::clone(&host),
            Arc::new(|_| Ok(())),
            Some(StreamTopic::WorkspaceDiagnostics {
                workspace_scope_id: WorkspaceScopeId::new(""),
            }),
            None,
            None,
        )
        .await;
    assert!(matches!(bad, Err(ref e) if e.code == ErrorCode::InvalidFrame));

    // Valid workspace_scope_id passes topic validation and reaches host.peer() -> BackendUnavailable.
    let scope = WorkspaceScopeId::new(format!("git-{}", "e".repeat(64)));
    let valid_res = streams
        .subscribe(
            host,
            Arc::new(|_| Ok(())),
            Some(StreamTopic::WorkspaceDiagnostics {
                workspace_scope_id: scope,
            }),
            None,
            None,
        )
        .await;
    assert!(matches!(
        valid_res,
        Err(ref e) if e.code == ErrorCode::BackendUnavailable
    ));

    // Static check: streams.rs keeps exhaustive match on StreamTopic (no wildcard `_ =>`) and pairs payload.
    let streams_src = include_str!("../streams.rs");
    let topic_match_start = streams_src
        .find("|| !match &topic {")
        .ok_or("streams.rs match &topic missing")?;
    let topic_match_end = streams_src[topic_match_start..]
        .find("return Err(invalid());")
        .ok_or("streams.rs match &topic end missing")?
        + topic_match_start;
    let topic_match_body = &streams_src[topic_match_start..topic_match_end];
    assert!(topic_match_body.contains("StreamTopic::WorkspaceDiagnostics"));
    assert!(
        !topic_match_body.contains("_ =>"),
        "streams.rs must keep exhaustive match on StreamTopic with no wildcard"
    );
    assert!(streams_src.contains("StreamPayload::WorkspaceDiagnostics"));

    // Runtime positive/negative tests for streams::matches_topic(WorkspaceDiagnostics).
    let scope_a = WorkspaceScopeId::new(format!("git-{}", "f".repeat(64)));
    let scope_b = WorkspaceScopeId::new(format!("git-{}", "0".repeat(64)));
    let topic_a = StreamTopic::WorkspaceDiagnostics {
        workspace_scope_id: scope_a.clone(),
    };
    let make_payload = |ws: WorkspaceScopeId, msg: &str| StreamPayload::WorkspaceDiagnostics {
        snapshot: WorkspaceDiagnosticsSnapshot {
            workspace_scope_id: ws,
            revision: SafeU64::from_u32(1),
            diagnostics: vec![WorkspaceDiagnosticEntry {
                rel_path: "src/config.rs".to_owned(),
                line: 12,
                column: 3,
                end_line: None,
                end_column: None,
                severity: WorkspaceDiagSeverity::Error,
                toolchain: WorkspaceDiagToolchain::Rust,
                code: Some("E0425".to_owned()),
                message: msg.to_owned(),
            }],
            error_count: 1,
            warning_count: 0,
            truncated: false,
            root_cause_summary: None,
            updated_at_ms: SafeU64::from_u32(1_000),
        },
    };

    // Positive: matching scope + ordinary code tokens (`file:`, `api_key`, `token=`, `%2f`).
    assert!(streams::matches_topic(
        &topic_a,
        &make_payload(
            scope_a.clone(),
            "cannot find value `api_key` in file:src/auth.rs?token=foo&p=%2f"
        ),
        SafeU64::from_u32(1)
    ));
    // Negative: mismatched workspace_scope_id.
    assert!(!streams::matches_topic(
        &topic_a,
        &make_payload(scope_b, "unused variable `x`"),
        SafeU64::from_u32(1)
    ));
    // Negative: mismatched payload channel.
    assert!(!streams::matches_topic(
        &topic_a,
        &StreamPayload::ActiveRunsChanged {
            runs: Vec::new(),
            snapshot_at_ms: SafeU64::ZERO,
        },
        SafeU64::from_u32(1)
    ));
    // Negative: high-confidence secret prefix in diagnostic message.
    for leaked in [
        "error near sk-proj-1234567890abcdef",
        "bad token ghp_1234567890abcdef",
        "aws AKIAIOSFODNN7EXAMPLE",
        "-----BEGIN PRIVATE KEY-----",
    ] {
        assert!(
            !streams::matches_topic(
                &topic_a,
                &make_payload(scope_a.clone(), leaked),
                SafeU64::from_u32(1)
            ),
            "matches_topic must reject secret diagnostic `{leaked}`"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 5. R2 P1: Source-safe validation across code search, diagnostics & git commits
// ---------------------------------------------------------------------------

#[test]
fn v38_source_safe_validation_allows_code_tokens_and_blocks_real_secrets() {
    let scope = WorkspaceScopeId::new(format!("git-{}", "1".repeat(64)));

    let allowed_samples = [
        "const api_key = env.API_KEY;",
        "fetch('file:///tmp/demo?token=abc&password=123&secret=xyz&path=%2fusr')",
        "fix: parse api_key, token=, password=, secret=, file: links and %2f escapes",
        "cannot find `secret_key` in module `auth`",
    ];
    for sample in allowed_samples {
        assert!(
            workspace::source_safe_text(sample, 4_096),
            "source_safe_text must allow ordinary code sample `{sample}`"
        );
        assert!(rpc::query(
            &QueryRequest::SearchWorkspaceCode {
                workspace_scope_id: scope.clone(),
                query: "api_key".to_owned(),
                is_regex: false,
                case_sensitive: false,
                include_glob: None,
                exclude_glob: None,
                max_matches: Some(10),
            },
            &QueryResponse::WorkspaceCodeSearchResults {
                workspace_scope_id: scope.clone(),
                matches: vec![WorkspaceCodeMatch {
                    rel_path: "src/auth.ts".to_owned(),
                    line_number: 7,
                    column_utf16: 0,
                    line_text: sample.to_owned(),
                    highlight_ranges: Vec::new(),
                }],
                truncated: false,
                elapsed_ms: SafeU64::from_u32(2),
            }
        ));
        assert!(rpc::query(
            &QueryRequest::GetWorkspaceDiagnostics {
                workspace_scope_id: scope.clone(),
            },
            &QueryResponse::WorkspaceDiagnostics {
                snapshot: WorkspaceDiagnosticsSnapshot {
                    workspace_scope_id: scope.clone(),
                    revision: SafeU64::from_u32(1),
                    diagnostics: vec![WorkspaceDiagnosticEntry {
                        rel_path: "src/auth.ts".to_owned(),
                        line: 7,
                        column: 1,
                        end_line: None,
                        end_column: None,
                        severity: WorkspaceDiagSeverity::Warning,
                        toolchain: WorkspaceDiagToolchain::TypeScript,
                        code: None,
                        message: sample.to_owned(),
                    }],
                    error_count: 0,
                    warning_count: 1,
                    truncated: false,
                    root_cause_summary: None,
                    updated_at_ms: SafeU64::ZERO,
                },
            }
        ));
        assert!(rpc::command(
            &CommandRequest::CreateGitCommit {
                workspace_scope_id: scope.clone(),
                message: sample.to_owned(),
                amend: false,
                skip_hooks: false,
                hook_approval_receipt_id: None,
            },
            &CommandResponse::GitCommitCreated {
                workspace_scope_id: scope.clone(),
                commit: GitCommitEntry {
                    oid: "a".repeat(40),
                    short_oid: "aaaaaaa".to_owned(),
                    subject: sample.to_owned(),
                    author_name: "Dev".to_owned(),
                    committed_at_ms: SafeU64::ZERO,
                    parent_oids: Vec::new(),
                },
            }
        ));
    }

    let blocked_samples = [
        "const k = 'sk-live-secret12345';",
        "token = ghp_abcdefghijklmnopqrstuvwxyz",
        "github_pat_11AAAAA_secret",
        "xoxb-12345-67890",
        "xoxp-12345-67890",
        "AKIAIOSFODNN7EXAMPLE",
        "-----BEGIN RSA PRIVATE KEY-----",
        "bad\x00nul-char",
    ];
    for secret in blocked_samples {
        assert!(
            !workspace::source_safe_text(secret, 4_096),
            "source_safe_text must block high-confidence secret `{secret}`"
        );
    }
    assert!(!workspace::source_safe_text("hello", 4));
}

// ---------------------------------------------------------------------------
// 6. R2 P0: Destructive Git commands native approval routing & extended timeouts
// ---------------------------------------------------------------------------

#[test]
fn v38_destructive_git_commands_approval_intent_and_timeout_buckets() -> Test {
    use std::time::Duration;
    let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
    let scope = WorkspaceScopeId::new(format!("git-{}", "2".repeat(64)));
    let forged = Some(ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string()));

    let native_cmds = [
        CommandRequest::DiscardGitWorkingPaths {
            workspace_scope_id: scope.clone(),
            rel_paths: vec!["src/main.rs".to_owned()],
            include_untracked: true,
            host_approval_receipt_id: None,
        },
        CommandRequest::RunGitStashOp {
            workspace_scope_id: scope.clone(),
            stash_op: GitStashOp::Drop {
                index: 0,
                host_approval_receipt_id: None,
            },
        },
        CommandRequest::RunGitSyncOp {
            workspace_scope_id: scope.clone(),
            sync_op: GitSyncOp::Push {
                force_with_lease: true,
                set_upstream: false,
            },
            host_approval_receipt_id: None,
        },
        CommandRequest::CreateGitCommit {
            workspace_scope_id: scope.clone(),
            message: "feat: commit with hooks".to_owned(),
            amend: false,
            skip_hooks: false,
            hook_approval_receipt_id: None,
        },
    ];

    for cmd in &native_cmds {
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-v38-native"),
            command: cmd.clone(),
        };
        let body = tauri::ipc::InvokeBody::Json(serde_json::json!({ "frame": frame }));
        assert!(
            approval::intent("hex_native_command", &body).is_ok(),
            "approval::intent must accept native git command `{cmd:?}`"
        );
    }

    // Pre-populated forged receipts MUST be rejected by approval::intent.
    let forged_cmds = [
        CommandRequest::DiscardGitWorkingPaths {
            workspace_scope_id: scope.clone(),
            rel_paths: vec!["src/main.rs".to_owned()],
            include_untracked: false,
            host_approval_receipt_id: forged.clone(),
        },
        CommandRequest::RunGitStashOp {
            workspace_scope_id: scope.clone(),
            stash_op: GitStashOp::Drop {
                index: 0,
                host_approval_receipt_id: forged.clone(),
            },
        },
        CommandRequest::RunGitSyncOp {
            workspace_scope_id: scope.clone(),
            sync_op: GitSyncOp::Push {
                force_with_lease: false,
                set_upstream: false,
            },
            host_approval_receipt_id: forged.clone(),
        },
        CommandRequest::CreateGitCommit {
            workspace_scope_id: scope.clone(),
            message: "feat: forged".to_owned(),
            amend: false,
            skip_hooks: false,
            hook_approval_receipt_id: forged,
        },
    ];
    for cmd in &forged_cmds {
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-v38-forged"),
            command: cmd.clone(),
        };
        let body = tauri::ipc::InvokeBody::Json(serde_json::json!({ "frame": frame }));
        assert!(
            matches!(approval::intent("hex_native_command", &body), Err(ref e) if e.code == ErrorCode::Unauthorized),
            "approval::intent must reject forged receipt on `{cmd:?}`"
        );
    }

    // Extended timeout buckets in bridge.rs + links.rs.
    let cf = |command| ClientFrame::Command {
        request_id: RequestId::new("req-v38-budget"),
        command,
    };
    let sync_frame = cf(CommandRequest::RunGitSyncOp {
        workspace_scope_id: scope.clone(),
        sync_op: GitSyncOp::Fetch,
        host_approval_receipt_id: None,
    });
    let draft_frame = cf(CommandRequest::DraftGitCommitIntent {
        workspace_scope_id: scope.clone(),
    });
    let commit_frame = cf(CommandRequest::CreateGitCommit {
        workspace_scope_id: scope.clone(),
        message: "feat: ok".to_owned(),
        amend: false,
        skip_hooks: true,
        hook_approval_receipt_id: None,
    });
    let switch_frame = cf(CommandRequest::SwitchGitBranch {
        session_id: sid.clone(),
        workspace_scope_id: scope.clone(),
        branch_name: "main".to_owned(),
        stash_dirty: false,
    });
    let create_branch_frame = cf(CommandRequest::CreateGitBranch {
        session_id: sid,
        workspace_scope_id: scope,
        branch_name: "feat/new".to_owned(),
        start_point: None,
        checkout: true,
    });

    assert!(bridge::execution(&sync_frame));
    assert!(bridge::execution(&draft_frame));
    assert!(bridge::execution(&commit_frame));
    assert_eq!(bridge::reply_budget(&sync_frame), Duration::from_secs(60));
    assert_eq!(bridge::reply_budget(&draft_frame), Duration::from_secs(30));
    assert_eq!(bridge::reply_budget(&commit_frame), Duration::from_secs(30));
    assert_eq!(bridge::reply_budget(&switch_frame), Duration::from_secs(15));
    assert_eq!(
        bridge::reply_budget(&create_branch_frame),
        Duration::from_secs(15)
    );
    assert_eq!(links::DROP_STAGE_LIMIT, Duration::from_secs(15));
    assert_eq!(links::DROP_COMMIT_LIMIT, Duration::from_secs(120));
    Ok(())
}

async fn accept_mock_uds(
    listener: &tokio::net::UnixListener,
    key: &[u8; 32],
) -> std::io::Result<tokio::net::UnixStream> {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut io, _) = listener.accept().await?;
    let nonce = [7u8; 32];
    io.write_all(&nonce).await?;
    let mut response = [0u8; 64];
    io.read_exact(&mut response).await?;
    let mut client_mac =
        Hmac::<Sha256>::new_from_slice(key).map_err(|_| std::io::Error::other("hmac"))?;
    client_mac.update(&nonce);
    client_mac
        .verify_slice(&response[..32])
        .map_err(|_| std::io::Error::other("client proof"))?;
    let mut proof =
        Hmac::<Sha256>::new_from_slice(key).map_err(|_| std::io::Error::other("hmac"))?;
    proof.update(b"ready");
    proof.update(&response[32..64]);
    proof.update(&nonce);
    io.write_all(&proof.finalize().into_bytes()).await?;
    Ok(io)
}

async fn read_uds_json<T: serde::de::DeserializeOwned>(
    io: &mut tokio::net::UnixStream,
) -> std::io::Result<T> {
    use tokio::io::AsyncReadExt;

    let mut len_buf = [0u8; 4];
    io.read_exact(&mut len_buf).await?;
    let n = u32::from_be_bytes(len_buf) as usize;
    let mut body = vec![0u8; n];
    io.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(std::io::Error::other)
}

async fn write_uds_json(
    io: &mut tokio::net::UnixStream,
    value: &impl serde::Serialize,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;

    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    io.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    io.write_all(&bytes).await?;
    Ok(())
}

#[tokio::test]
async fn v38_private_with_timeout_isolates_link_without_retiring_shared_peer() -> Test {
    let tmp = tempfile::tempdir()?;
    let run = tmp.path().canonicalize()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let listener = tokio::net::UnixListener::bind(&sock)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    }
    let key = wire::random().map_err(|e| format!("{e:?}"))?;
    let peer = Arc::new(wire::Peer::new(run, std::process::id(), key.clone()));

    let server = tokio::spawn(async move {
        let mut io1 = accept_mock_uds(&listener, &key).await?;
        let req1: serde_json::Value = read_uds_json(&mut io1).await?;
        if req1["ping"] != 1 {
            return Err(std::io::Error::other("expected ping 1"));
        }
        // Spawn a delayed late frame write on the timed-out connection (200ms later).
        let late_writer = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let _ = write_uds_json(&mut io1, &serde_json::json!({ "late": true })).await;
        });

        // The next private_link() MUST dial a fresh socket rather than reusing the dirty one.
        let mut io2 = accept_mock_uds(&listener, &key).await?;
        let req2: serde_json::Value = read_uds_json(&mut io2).await?;
        if req2["ping"] != 2 {
            return Err(std::io::Error::other("expected ping 2 on fresh socket"));
        }
        write_uds_json(&mut io2, &serde_json::json!({ "pong": 2 })).await?;
        let _ = late_writer.await;
        std::io::Result::Ok(())
    });

    let mut link = peer.private_link().await.map_err(|e| format!("{e:?}"))?;
    let res: Result<serde_json::Value> = link
        .private_with_timeout(
            &serde_json::json!({ "ping": 1 }),
            &|| true,
            std::time::Duration::from_millis(50),
        )
        .await;
    assert!(matches!(res, Err(ref e) if e.code == ErrorCode::BackendUnavailable));
    // Even if a caller invokes park() on an isolated/dirty lease, Lease::park must
    // refuse to return it to the idle pool (closing fd while keeping shared Peer live).
    link.park();
    assert!(
        peer.live(),
        "private_with_timeout local timeout MUST NOT retire the shared Peer"
    );

    // Wait past the 200ms delayed late frame and verify Peer stays live and next request
    // dials a fresh connection cleanly without receiving the stale late frame.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    assert!(
        peer.live(),
        "late frame on discarded isolated lease MUST NOT retire the shared Peer"
    );
    let mut next_link = peer.private_link().await.map_err(|e| format!("{e:?}"))?;
    let next_reply: serde_json::Value = next_link
        .private_with_timeout(
            &serde_json::json!({ "ping": 2 }),
            &|| true,
            std::time::Duration::from_secs(2),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(next_reply["pong"], 2);
    next_link.park();
    assert!(peer.live());
    server.await??;
    Ok(())
}

#[tokio::test]
async fn v38_destructive_git_approval_dispatch_attests_and_injects_receipt() -> Test {
    use std::sync::atomic::{AtomicBool, Ordering};

    let tmp = tempfile::tempdir()?;
    let run = tmp.path().canonicalize()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let listener = tokio::net::UnixListener::bind(&sock)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    }
    let key = wire::random().map_err(|e| format!("{e:?}"))?;
    let peer = Arc::new(wire::Peer::new(run, std::process::id(), key.clone()));
    let host = Arc::new(Host::new(
        std::path::PathBuf::new(),
        std::path::PathBuf::new(),
    ));
    host.ready.send_replace(Some(peer.clone()));
    let state = Desktop::new(host, Shortcut::default());

    let scope = WorkspaceScopeId::new(format!("git-{}", "9".repeat(64)));
    let expected_receipt = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
    let bound_summary = WorkspaceScope::GitRepo {
        scope_id: scope.clone(),
        common_dir_hash: Sha256Hex::new("a".repeat(64)),
        display_name: "demo-repo".to_owned(),
        branch: Some("main".to_owned()),
        dirty_count: 1,
    };

    let cmd = CommandRequest::DiscardGitWorkingPaths {
        workspace_scope_id: scope.clone(),
        rel_paths: vec!["src/lib.rs".to_owned()],
        include_untracked: false,
        host_approval_receipt_id: None,
    };
    let req_frame = ClientFrame::Command {
        request_id: RequestId::new("req-v38-discard"),
        command: cmd,
    };
    let body = tauri::ipc::InvokeBody::Json(serde_json::json!({ "frame": req_frame }));
    let intent = approval::intent("hex_native_command", &body).map_err(|e| format!("{e:?}"))?;

    let server_receipt = expected_receipt.clone();
    let server_scope = scope.clone();
    let server = tokio::spawn(async move {
        // Inspect and recheck both the attested binding and the live branch.
        let mut query_io = accept_mock_uds(&listener, &key).await?;
        for _ in 0..2 {
            let frame: ClientFrame = read_uds_json(&mut query_io).await?;
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::ListBoundWorkspaces,
            } = frame
            else {
                return Err(std::io::Error::other("expected ListBoundWorkspaces"));
            };
            write_uds_json(
                &mut query_io,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::BoundWorkspaces {
                        workspaces: vec![bound_summary.clone()],
                    },
                },
            )
            .await?;
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::GetGitWorkingStatus { workspace_scope_id },
            } = read_uds_json(&mut query_io).await?
            else {
                return Err(std::io::Error::other("expected GetGitWorkingStatus"));
            };
            assert_eq!(workspace_scope_id, server_scope);
            let status = serde_json::from_value(serde_json::json!({
                "workspace_scope_id":server_scope, "branch":"main", "head_oid":"a".repeat(40)
            }))?;
            write_uds_json(
                &mut query_io,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::GitWorkingStatus { status },
                },
            )
            .await?;
        }
        // 3) Private AttestHumanApproval link
        let mut private_io = accept_mock_uds(&listener, &key).await?;
        let attest_req: serde_json::Value = read_uds_json(&mut private_io).await?;
        if attest_req["AttestHumanApproval"]["kind"] != "DiscardGitWorkingPaths" {
            return Err(std::io::Error::other("unexpected attestation kind"));
        }
        write_uds_json(
            &mut private_io,
            &serde_json::json!({ "ApprovalAttested": server_receipt }),
        )
        .await?;
        // 4) Authorized Command lane carrying injected host_approval_receipt_id
        let mut cmd_io = accept_mock_uds(&listener, &key).await?;
        let cmd_frame: ClientFrame = read_uds_json(&mut cmd_io).await?;
        let ClientFrame::Command {
            request_id,
            command:
                CommandRequest::DiscardGitWorkingPaths {
                    workspace_scope_id,
                    host_approval_receipt_id,
                    ..
                },
        } = cmd_frame
        else {
            return Err(std::io::Error::other("expected DiscardGitWorkingPaths"));
        };
        if workspace_scope_id != server_scope
            || host_approval_receipt_id.as_ref() != Some(&server_receipt)
        {
            return Err(std::io::Error::other("missing injected receipt"));
        }
        write_uds_json(
            &mut cmd_io,
            &ServerFrame::CommandAck {
                request_id,
                result: CommandResponse::GitWorkingPathsDiscarded {
                    workspace_scope_id: server_scope,
                    discarded_paths: vec!["src/lib.rs".to_owned()],
                },
            },
        )
        .await?;
        std::io::Result::Ok(())
    });

    let confirmed = Arc::new(AtomicBool::new(false));
    let confirmed_flag = Arc::clone(&confirmed);
    let reply = approval::dispatch(&state, &peer, intent, || true, move |prompt| {
        confirmed_flag.store(true, Ordering::SeqCst);
        async move {
            assert!(prompt.contains("demo-repo"));
            assert!(prompt.contains("src/lib.rs"));
            Ok(())
        }
    })
    .await
    .map_err(|e| format!("{e:?}"))?;

    assert!(confirmed.load(Ordering::SeqCst));
    assert!(matches!(
        reply,
        ServerFrame::CommandAck {
            result: CommandResponse::GitWorkingPathsDiscarded { .. },
            ..
        }
    ));
    server.await??;
    Ok(())
}
