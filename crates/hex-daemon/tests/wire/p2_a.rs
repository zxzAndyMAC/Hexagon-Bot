use super::*;
use serde_json::{Value, json};

#[path = "p2_a/mounted.rs"]
mod mounted;

fn private(peer: &mut Peer, request: Value) -> Test<Value> {
    peer.send(&request)?;
    peer.read()
}

fn document(id: &SessionId) -> Value {
    json!({"BeginMedia":{"purpose":"composer_attachment","session_id":id,
        "asset_kind":"document","display_name":"valid.txt","mime_type":"text/plain",
        "byte_len":2,"sha256":hex_core::sha256(b"ok").to_hex()}})
}

#[test]
fn upload_is_connection_bound_and_finish_issues_a_single_ticket() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let sid = p.direct()?;
    let begin = document(&sid);
    let reply = private(&mut p, begin.clone())?;
    let id = reply["MediaStarted"]["upload_id"]
        .as_str()
        .ok_or("missing MediaStarted")?;
    let append = json!({"AppendMedia":{"upload_id":id,"offset":0,"data_base64":"b2s="}});
    assert_eq!(private(&mut d.client()?, append.clone())?, "Rejected");
    assert_eq!(
        private(&mut p, append.clone())?,
        json!({"MediaProgress":{"upload_id":id,"next_offset":2}})
    );
    assert_eq!(private(&mut p, append)?, "Rejected");
    let finish = json!({"FinishMedia":{"upload_id":id}});
    let reply = private(&mut p, finish.clone())?;
    let staged = &reply["MediaStaged"];
    assert!(
        staged["attachment_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(matches!(staged["ttl_secs"].as_u64(), Some(1..=300)));
    for key in ["purpose", "asset_kind", "sha256", "byte_len"] {
        assert_eq!(staged[key], begin["BeginMedia"][key]);
    }
    assert_eq!(private(&mut p, finish)?, "Rejected");
    d.stop()
}

#[test]
fn target_requires_the_current_binding_and_pins_regular_files_and_directories() -> Test {
    use std::os::unix::fs::{MetadataExt, symlink};
    let h = home()?;
    let root = project(&h)?;
    let folder = root.join("docs");
    std::fs::create_dir(&folder)?;
    let note = folder.join("note");
    std::fs::write(&note, b"text")?;
    symlink(&folder, root.join("alias"))?;
    symlink(&note, folder.join("symlink"))?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let id = p.direct()?;
    let workspace = p.bind(&root)?;
    let scope = workspace.scope_id().ok_or("scope")?.clone();
    let target = |path: &str| json!({"ResolveWorkspaceTarget":{"session_id":id,"scope_id":scope,"rel_path":path}});
    assert_eq!(private(&mut p, target("docs/note"))?, "Rejected");
    p.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    for path in ["docs/note", "docs"] {
        let file = root.join(path);
        let m = file.metadata()?;
        assert_eq!(
            private(&mut d.client()?, target(path))?,
            json!({"WorkspaceTargetResolved":{
            "canonical_path":file.canonicalize()?,"dev":m.dev(),"ino":m.ino(),"is_dir":m.is_dir()}})
        );
    }
    for path in [
        "alias/note",
        "docs/symlink",
        "../docs",
        "/docs",
        "docs//note",
    ] {
        assert_eq!(private(&mut p, target(path))?, "Rejected");
    }
    std::fs::hard_link(&note, folder.join("hardlink"))?;
    for path in ["docs/hardlink", "docs/note"] {
        assert_eq!(private(&mut p, target(path))?, "Rejected");
    }
    for name in [".env.local", ".Git", ".ssh", "x.pem", "a:b", "a\u{200b}b"] {
        std::fs::write(folder.join(name), b"text")?;
        assert_eq!(
            private(&mut p, target(&format!("docs/{name}")))?,
            "Rejected"
        );
    }
    p.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    p.bind(&root)?;
    assert_eq!(private(&mut p, target("docs"))?, "Rejected");
    d.stop()
}

#[test]
fn mode_receipt_burns_on_a_different_decision_and_on_revision_drift() -> Test {
    use SessionPermissionMode::*;
    use p2_b::{attest, digest};
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let id = p.direct()?;
    let approve = |s: &SessionSummary| {
        let kind = "SetSessionPermissionMode";
        attest(
            &mut d.client()?,
            kind,
            id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(&id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&(kind, &id, WorkspaceAuto))?,
        )
    };
    let set = |mode, ticket| C::SetSessionPermissionMode {
        session_id: id.clone(),
        mode,
        host_approval_receipt_id: Some(ticket),
    };
    let s = p.load(&id)?.summary;
    let ticket = approve(&s)?;
    assert_eq!(
        p.call(set(FullAutonomy, ticket.clone()))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        p.call(set(WorkspaceAuto, ticket))?,
        Err(ErrorCode::Unauthorized)
    );
    let old = approve(&s)?;
    p.cmd(C::SetSessionPermissionMode {
        session_id: id.clone(),
        mode: ReadOnlyPlan,
        host_approval_receipt_id: None,
    })?;
    assert_eq!(
        p.call(set(WorkspaceAuto, old))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(approve(&s).is_err());
    let ticket = approve(&p.load(&id)?.summary)?;
    p.cmd(set(WorkspaceAuto, ticket))?;
    assert_eq!(p.load(&id)?.summary.permission_mode, WorkspaceAuto);
    d.stop()
}

#[test]
fn abort_disconnect_and_restart_release_the_actual_parts() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let begin = document(&p.direct()?);
    let staging = h.path().join(".hexagon/v2/staging");
    let count = || -> Test<usize> { Ok(std::fs::read_dir(&staging)?.count()) };
    let mut uploads = Vec::new();
    for _ in 0..8 {
        let reply = private(&mut p, begin.clone())?;
        uploads.push(
            reply["MediaStarted"]["upload_id"]
                .as_str()
                .ok_or("upload")?
                .to_owned(),
        );
    }
    assert_eq!(count()?, 8);
    assert_eq!(private(&mut d.client()?, begin.clone())?, "Rejected");
    let abort = json!({"AbortMedia":{"upload_id":uploads[0]}});
    assert_eq!(private(&mut d.client()?, abort.clone())?, "Rejected");
    assert_eq!(private(&mut p, abort.clone())?, "Ok");
    assert_eq!(count()?, 7);
    assert_eq!(private(&mut p, abort)?, "Rejected");
    drop(p);
    let start = Instant::now();
    while count()? != 0 {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "unreleased upload"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut p = d.client()?;
    let reply = private(&mut p, begin)?;
    assert!(reply["MediaStarted"]["upload_id"].is_string());
    drop(d);
    assert_eq!(count()?, 1);
    let d = Daemon::launch(h.path(), false)?;
    d.client()?.epoch()?;
    assert_eq!(count()?, 0);
    d.stop()
}

#[test]
fn media_limits_are_checked_before_allocation_and_after_decoding() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let sid = p.direct()?;
    let mut begin = document(&sid);
    for (purpose, kind, session, limit) in [
        ("avatar_upload", "image", None, 2 * 1024 * 1024),
        ("composer_attachment", "image", Some(&sid), 20 * 1024 * 1024),
        (
            "composer_attachment",
            "document",
            Some(&sid),
            10 * 1024 * 1024,
        ),
        ("composer_attachment", "folder", Some(&sid), 32768),
    ] {
        let mut frame = begin.clone();
        let body = &mut frame["BeginMedia"];
        body["purpose"] = json!(purpose);
        body["asset_kind"] = json!(kind);
        body["session_id"] = json!(session);
        body["byte_len"] = json!(limit + 1);
        assert_eq!(private(&mut p, frame.clone())?, "Rejected");
        frame["BeginMedia"]["byte_len"] = json!(limit);
        let reply = private(&mut p, frame.clone())?;
        let id = reply["MediaStarted"]["upload_id"]
            .as_str()
            .ok_or("missing slot")?;
        assert_eq!(
            private(&mut p, json!({"AbortMedia":{"upload_id":id}}))?,
            "Ok"
        );
        frame["BeginMedia"]["session_id"] = if session.is_none() {
            json!(sid)
        } else {
            Value::Null
        };
        assert_eq!(private(&mut p, frame)?, "Rejected");
    }
    assert_eq!(
        private(&mut p, document(&SessionId::new("missing")))?,
        "Rejected"
    );
    begin["BeginMedia"]["byte_len"] = json!(32769);
    let reply = private(&mut p, begin)?;
    let id = &reply["MediaStarted"]["upload_id"];
    let append = |data: &str| json!({"AppendMedia":{"upload_id":id,"offset":0,"data_base64":data}});
    for bad in ["", "AAAA=", "AB==", &"A".repeat(43692)] {
        assert_eq!(private(&mut p, append(bad))?, "Rejected");
    }
    let request = append(&("A".repeat(43691) + "="));
    assert!(serde_json::to_vec(&request)?.len() + 4 <= 52 * 1024);
    assert_eq!(
        private(&mut p, request)?["MediaProgress"]["next_offset"],
        32768
    );
    assert_eq!(
        private(
            &mut p,
            json!({"AppendMedia":{"upload_id":id,"offset":32768,"data_base64":"AA=="}})
        )?["MediaProgress"]["next_offset"],
        32769
    );
    assert_eq!(
        private(&mut p, json!({"FinishMedia":{"upload_id":id}}))?,
        "Rejected"
    );
    d.stop()
}

#[test]
fn changing_any_decision_bit_consumes_the_ticket_without_changing_settings() -> Test {
    use proptest::test_runner::{Config, RngSeed, TestCaseError, TestRunner};
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let R::AppSettings { settings } = p.query(Q::GetAppSettings)? else {
        return Err("settings".into());
    };
    let kind = "UpdateAppSettings";
    let patch = AppSettingsPatch {
        require_hook_sha256_verification: Some(false),
        ..Default::default()
    };
    let resource = p2_b::digest(&settings)?;
    let decision = p2_b::digest(&(kind, &patch))?;
    let command = |receipt| C::UpdateAppSettings {
        patch: patch.clone(),
        host_approval_receipt_id: Some(receipt),
    };
    let peer = std::cell::RefCell::new(p);
    let mut runner = TestRunner::new(Config {
        cases: 32,
        rng_seed: RngSeed::Fixed(0xa277_2026),
        failure_persistence: None,
        ..Config::default()
    });
    runner.run(&(0..256usize), |bit| {
        let mut bytes = *decision.as_bytes();
        bytes[bit / 8] ^= 1 << (bit % 8);
        let mut peer = peer.borrow_mut();
        let ticket = p2_b::attest(
            &mut peer,
            kind,
            "global_app_settings",
            resource.to_hex(),
            resource,
            hex_core::ContentDigest::from_bytes(bytes),
        )
        .map_err(|e| TestCaseError::fail(e.to_string()))?;
        for _ in 0..2 {
            assert_eq!(
                peer.call(command(ticket.clone()))
                    .map_err(|e| TestCaseError::fail(e.to_string()))?,
                Err(ErrorCode::Unauthorized)
            );
        }
        Ok(())
    })?;
    let mut p = peer.into_inner();
    assert_eq!(p.query(Q::GetAppSettings)?, R::AppSettings { settings });
    let ticket = p2_b::attest(
        &mut d.client()?,
        kind,
        "global_app_settings",
        resource.to_hex(),
        resource,
        decision,
    )?;
    p.cmd(command(ticket))?;
    d.stop()
}

#[test]
fn mcp_approval_does_not_follow_a_rebound_path_or_a_new_daemon_epoch() -> Test {
    use p2_b::{attest, digest};
    let h = home()?;
    let root = project(&h)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let binding = p.bind(&root)?;
    let scope = binding.scope_id().ok_or("scope")?.clone();
    let transport = McpServerTransportSpec::StreamableHttp {
        endpoint_url: "https://docs.example.invalid/mcp".into(),
    };
    let spec = (
        "manual",
        &transport,
        Some(&scope),
        false,
        None::<SafeU64>,
        None::<SafeU64>,
        Vec::<SecretRefDescriptor>::new(),
    );
    let kind = "AddMcpServer";
    let resource = digest(&spec)?;
    let issue = |peer: &mut Peer| {
        attest(
            peer,
            kind,
            &resource.to_hex(),
            scope.to_string(),
            resource,
            digest(&(kind, &spec))?,
        )
    };
    let add = |ticket| C::AddMcpServer {
        name: "manual".into(),
        transport: transport.clone(),
        workspace_scope_id: Some(scope.clone()),
        shared_across_sessions: false,
        idle_timeout_ms: None,
        max_rss_bytes: None,
        secret_refs: vec![],
        host_approval_receipt_id: Some(ticket),
    };
    let old = issue(&mut p)?;
    p.cmd(C::UnbindWorkspace {
        workspace_scope_id: scope.clone(),
    })?;
    assert!(issue(&mut p).is_err());
    assert_eq!(p.bind(&root)?, binding);
    assert_eq!(p.call(add(old))?, Err(ErrorCode::Unauthorized));
    let previous = issue(&mut p)?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    assert_eq!(p.call(add(previous))?, Err(ErrorCode::Unauthorized));
    let ticket = issue(&mut d.client()?)?;
    assert!(matches!(p.cmd(add(ticket))?, A::McpServerAdded { .. }));
    d.stop()
}

#[test]
fn folder_snapshot_is_validated_even_when_the_host_digest_matches() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let session = p.direct()?;
    for (text, encoded, accepted) in [
        (
            r#"{"entries":[],"folder_truncated":false}"#,
            "eyJlbnRyaWVzIjpbXSwiZm9sZGVyX3RydW5jYXRlZCI6ZmFsc2V9",
            true,
        ),
        (
            r#"{"entries":[{"path":".env","kind":"file"}],"folder_truncated":false}"#,
            "eyJlbnRyaWVzIjpbeyJwYXRoIjoiLmVudiIsImtpbmQiOiJmaWxlIn1dLCJmb2xkZXJfdHJ1bmNhdGVkIjpmYWxzZX0=",
            false,
        ),
    ] {
        let reply = private(
            &mut p,
            json!({"BeginMedia":{"purpose":"composer_attachment","session_id":session,
            "asset_kind":"folder","display_name":"docs","mime_type":"application/json",
            "byte_len":text.len(),"sha256":hex_core::sha256(text.as_bytes()).to_hex()}}),
        )?;
        let id = &reply["MediaStarted"]["upload_id"];
        let progress = private(
            &mut p,
            json!({"AppendMedia":{"upload_id":id,"offset":0,"data_base64":encoded}}),
        )?;
        assert_eq!(progress["MediaProgress"]["next_offset"], text.len());
        let reply = private(&mut p, json!({"FinishMedia":{"upload_id":id}}))?;
        if accepted {
            assert_eq!(reply["MediaStaged"]["asset_kind"], "folder");
        } else {
            assert_eq!(reply, "Rejected");
        }
    }
    d.stop()
}

#[path = "p2_a/mcp.rs"]
mod mcp;

#[path = "p2_a/dispatch.rs"]
mod dispatch;
