use super::*;
use hex_daemon::assets::{EntryKind, FolderContextManifest, FolderEntry, FolderSnapshotInput};
use std::fs;

#[test]
fn w32b1_workspace_instructions_discovery_dedup_truncation_and_live_injection() -> Test {
    use serde_json::json;
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(&work)?;
    let agents_body = "Follow strict Rust module discipline.";
    fs::write(work.join("AGENTS.md"), agents_body)?;
    // Duplicate of AGENTS.md -> Deduplicated
    fs::write(work.join("CLAUDE.md"), agents_body)?;
    // Oversized > 32 KiB -> Truncated on UTF-8 boundary
    let oversized = "规则说明\n".repeat(4_000);
    assert!(oversized.len() > 32_768);
    fs::write(work.join(".cursorrules"), &oversized)?;

    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let sid = live::configure(&mut c, &list)?;

    // Unbound session returns clean empty policy with built-in shield active.
    let R::WorkspaceContextPolicy { policy: unbound } = c.query(Q::GetWorkspaceContextPolicy {
        session_id: sid.clone(),
    })?
    else {
        return Err("unbound".into());
    };
    assert_eq!(unbound.workspace_scope_id, None);
    assert!(unbound.builtin_shield_active);
    assert!(unbound.instruction_files.is_empty());

    let baseline_rules = c
        .load(&sid)?
        .context_usage
        .and_then(|u| u.breakdown)
        .ok_or("breakdown")?
        .system_rules
        .get();

    let ws = c.bind(&work)?;
    c.cmd(C::BindWorkspace {
        session_id: sid.clone(),
        workspace: ws,
    })?;

    let R::WorkspaceContextPolicy { policy } = c.query(Q::GetWorkspaceContextPolicy {
        session_id: sid.clone(),
    })?
    else {
        return Err("policy".into());
    };
    assert!(policy.builtin_shield_active);
    assert_eq!(policy.hexignore_status, HexignoreStatus::Absent);
    assert_eq!(policy.instruction_files.len(), 3);
    assert_eq!(policy.instruction_files[0].rel_path, "AGENTS.md");
    assert_eq!(
        policy.instruction_files[0].status,
        InstructionFileStatus::Loaded
    );
    assert_eq!(policy.instruction_files[1].rel_path, "CLAUDE.md");
    assert_eq!(
        policy.instruction_files[1].status,
        InstructionFileStatus::Deduplicated
    );
    assert_eq!(policy.instruction_files[2].rel_path, ".cursorrules");
    assert_eq!(
        policy.instruction_files[2].status,
        InstructionFileStatus::Truncated
    );
    assert!(policy.total_instruction_tokens.get() > 0);
    // Zero absolute host paths in snapshot.
    assert!(!serde_json::to_string(&policy)?.contains(&work.to_string_lossy().to_string()));

    // ContextBreakdown.system_rules accounts for discovered instruction tokens.
    let bound_rules = c
        .load(&sid)?
        .context_usage
        .and_then(|u| u.breakdown)
        .ok_or("bound_breakdown")?
        .system_rules
        .get();
    assert!(bound_rules > baseline_rules);

    // Replace .cursorrules with secret to verify BlockedSecretRedaction + clean live injection of AGENTS.md.
    fs::write(
        work.join(".cursorrules"),
        "api_key = sk-test-secret-0123456789",
    )?;
    let R::WorkspaceContextPolicy { policy: redacted } = c.query(Q::GetWorkspaceContextPolicy {
        session_id: sid.clone(),
    })?
    else {
        return Err("redacted".into());
    };
    assert_eq!(
        redacted.instruction_files[2].status,
        InstructionFileStatus::BlockedSecretRedaction
    );

    // Verify live turn injects <workspace_instructions source="AGENTS.md"> into prompt.
    let mut p = d.client()?;
    p.sub("instr", timeline(&sid), None)?;
    c.chat(&sid, "Confirm instructions")?;
    let (mut io, body) = live::accept_body(&server)?;
    assert!(body.contains("workspace_instructions"));
    assert!(body.contains("AGENTS.md"));
    assert!(body.contains("Follow strict Rust module discipline."));
    assert!(!body.contains("sk-test-secret"));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"Confirmed."}))?;
    live::done(&mut io)?;
    assert!(matches!(
        p.turn("instr", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}

#[test]
fn w32b1_three_path_hexignore_privacy_shield_and_fail_closed() -> Test {
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(work.join("src"))?;
    let work = fs::canonicalize(&work)?;
    fs::create_dir_all(work.join("private"))?;
    fs::create_dir_all(work.join("keys"))?;
    fs::write(work.join("src/ok.rs"), "pub fn ok() {}\n")?;
    fs::write(work.join("private/secret.txt"), "top secret\n")?;
    fs::write(work.join(".env"), "DB_PASS=123\n")?;
    fs::write(work.join("keys/prod.pem"), "cert\n")?;
    fs::write(work.join("AGENTS.md"), "Keep code clean.")?;
    fs::write(work.join("CLAUDE.md"), "Ignored instruction.")?;
    // Negating built-in blacklist (!.env, !keys/prod.pem) MUST NOT bypass built-in shield!
    fs::write(
        work.join(".hexignore"),
        "private/\nCLAUDE.md\n!.env\n!keys/prod.pem\n",
    )?;

    // Path 2: FolderContextManifest::index & from_snapshot honor .hexignore + built-in shield.
    let indexed = FolderContextManifest::index(&work)?;
    assert!(indexed.tree.iter().any(|e| e == "src/ok.rs"));
    assert!(!indexed.tree.iter().any(|e| e.contains("private")));
    assert!(!indexed.tree.iter().any(|e| e.contains(".env")));
    assert!(!indexed.tree.iter().any(|e| e.contains("prod.pem")));
    let snap_bytes = serde_json::to_vec(&FolderSnapshotInput {
        entries: vec![
            FolderEntry {
                path: "src".into(),
                kind: EntryKind::Directory,
            },
            FolderEntry {
                path: "src/ok.rs".into(),
                kind: EntryKind::File,
            },
            FolderEntry {
                path: "private".into(),
                kind: EntryKind::Directory,
            },
            FolderEntry {
                path: "private/secret.txt".into(),
                kind: EntryKind::File,
            },
        ],
        folder_truncated: false,
        hexignore_utf8: Some("private/\n".into()),
    })?;
    let snap_manifest = FolderContextManifest::from_snapshot(&snap_bytes)?;
    assert_eq!(snap_manifest.tree, vec!["src/", "src/ok.rs"]);

    // Path 1 & Path 3 via daemon UDS.
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let ws = c.bind(&work)?;
    let scope = ws.scope_id().ok_or("scope")?.clone();
    let sid = c.direct()?;
    c.cmd(C::BindWorkspace {
        session_id: sid.clone(),
        workspace: ws,
    })?;

    let R::WorkspaceContextPolicy { policy } = c.query(Q::GetWorkspaceContextPolicy {
        session_id: sid.clone(),
    })?
    else {
        return Err("policy".into());
    };
    assert_eq!(
        policy.hexignore_status,
        HexignoreStatus::Active { rule_count: 4 }
    );
    assert_eq!(
        policy.instruction_files[0].status,
        InstructionFileStatus::Loaded
    );
    assert_eq!(
        policy.instruction_files[1].status,
        InstructionFileStatus::IgnoredByHexignore
    );
    assert!(policy.shielded_entry_count.get() >= 3);

    // Path 3: IDE ListWorkspaceFiles / ReadWorkspaceFile / WriteWorkspaceFile.
    let R::WorkspaceFiles { entries, .. } = c.query(Q::ListWorkspaceFiles {
        session_id: sid.clone(),
        scope_id: scope.clone(),
        rel_dir: None,
        max_entries: Some(64),
    })?
    else {
        return Err("list".into());
    };
    assert!(entries.iter().any(|e| e.rel_path == "src"));
    assert!(!entries.iter().any(|e| e.rel_path == ".env"));
    assert!(!entries.iter().any(|e| e.rel_path == "private"));
    assert_eq!(
        c.ask(Q::ListWorkspaceFiles {
            session_id: sid.clone(),
            scope_id: scope.clone(),
            rel_dir: Some("private".into()),
            max_entries: Some(16),
        })?,
        Err(ErrorCode::Unauthorized)
    );
    for blocked in [".env", "keys/prod.pem", "private/secret.txt"] {
        assert_eq!(
            c.ask(Q::ReadWorkspaceFile {
                session_id: sid.clone(),
                scope_id: scope.clone(),
                rel_path: blocked.into(),
                max_bytes: None,
            })?,
            Err(ErrorCode::Unauthorized)
        );
    }
    // Writing invalid .hexignore rejected before touching disk.
    assert_eq!(
        c.call(C::WriteWorkspaceFile {
            session_id: sid.clone(),
            scope_id: scope.clone(),
            rel_path: ".hexignore".into(),
            content_utf8: "/**/**/**/**/**\n".into(),
            expected_sha256: None,
        })?,
        Err(ErrorCode::ValidationFailed)
    );

    // Broken .hexignore (invalid UTF-8) -> fail-closed across ALL 3 paths!
    fs::write(work.join(".hexignore"), [0xff, 0xfe, 0xfd])?;
    assert!(FolderContextManifest::index(&work).is_err());
    let R::WorkspaceContextPolicy { policy: broken } = c.query(Q::GetWorkspaceContextPolicy {
        session_id: sid.clone(),
    })?
    else {
        return Err("broken".into());
    };
    assert!(matches!(
        broken.hexignore_status,
        HexignoreStatus::Error { .. }
    ));
    assert_eq!(broken.total_instruction_tokens.get(), 0);
    assert_eq!(
        c.ask(Q::ListWorkspaceFiles {
            session_id: sid.clone(),
            scope_id: scope.clone(),
            rel_dir: None,
            max_entries: Some(16),
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        c.ask(Q::ReadWorkspaceFile {
            session_id: sid.clone(),
            scope_id: scope.clone(),
            rel_path: "src/ok.rs".into(),
            max_bytes: None,
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        c.call(C::WriteWorkspaceFile {
            session_id: sid.clone(),
            scope_id: scope.clone(),
            rel_path: "src/ok.rs".into(),
            content_utf8: "pub fn blocked() {}\n".into(),
            expected_sha256: None,
        })?,
        Err(ErrorCode::Unauthorized)
    );
    // Repairing .hexignore via valid IDE write unblocks workspace cleanly.
    fs::remove_file(work.join(".hexignore"))?;
    c.cmd(C::WriteWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope.clone(),
        rel_path: ".hexignore".into(),
        content_utf8: "private/\n".into(),
        expected_sha256: None,
    })?;
    let R::WorkspaceFileContent { file } = c.query(Q::ReadWorkspaceFile {
        session_id: sid,
        scope_id: scope,
        rel_path: "src/ok.rs".into(),
        max_bytes: None,
    })?
    else {
        return Err("repaired".into());
    };
    assert!(file.content_utf8.contains("pub fn ok"));
    d.stop()
}
