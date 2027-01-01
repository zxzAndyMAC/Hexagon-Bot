use super::*;
use serde_json::{Value, json};
use std::{fs, net::TcpListener, process::Command};

fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_decode(input: &str) -> Test<Vec<u8>> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let c0 = val(chunk[0]).ok_or("b64")?;
        let c1 = val(chunk[1]).ok_or("b64")?;
        let c2 = if chunk[2] == b'=' {
            0
        } else {
            val(chunk[2]).ok_or("b64")?
        };
        let c3 = if chunk[3] == b'=' {
            0
        } else {
            val(chunk[3]).ok_or("b64")?
        };
        let triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3;
        out.push(((triple >> 16) & 0xff) as u8);
        if chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if chunk[3] != b'=' {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}

fn jpeg_with_comment_marker(marker: &[u8]) -> Test<Vec<u8>> {
    let png: [u8; 74] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    let dir = tempfile::tempdir()?;
    let png_path = dir.path().join("in.png");
    let jpg_path = dir.path().join("out.jpg");
    fs::write(&png_path, png)?;
    let status = Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg"])
        .arg(&png_path)
        .arg("--out")
        .arg(&jpg_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    assert!(status.success());
    let raw = fs::read(&jpg_path)?;
    assert_eq!(&raw[..2], &[0xff, 0xd8]);
    let seg_len = (marker.len() + 2) as u16;
    let mut out = Vec::with_capacity(raw.len() + marker.len() + 4);
    out.extend_from_slice(&raw[..2]);
    out.extend_from_slice(&[0xff, 0xfe]);
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(marker);
    out.extend_from_slice(&raw[2..]);
    Ok(out)
}

fn extract_png_data_url_bytes(body: &str) -> Test<Vec<u8>> {
    assert!(!body.contains("data:image/jpeg;base64,"));
    let prefix = "data:image/png;base64,";
    let start = body.find(prefix).ok_or("missing png data url")? + prefix.len();
    let end = body[start..].find('"').ok_or("unterminated data url")?;
    b64_decode(&body[start..start + end])
}

fn private(peer: &mut Peer, request: Value) -> Test<Value> {
    peer.send(&request)?;
    peer.read()
}

fn stage_doc(peer: &mut Peer, id: &SessionId, name: &str, bytes: &[u8]) -> Test<AttachmentToken> {
    let encoded = b64_encode(bytes);
    peer.send(&json!({
        "BeginMedia": {
            "purpose": "composer_attachment",
            "session_id": id,
            "asset_kind": "document",
            "display_name": name,
            "mime_type": "text/plain",
            "byte_len": bytes.len(),
            "sha256": hex_core::sha256(bytes).to_hex(),
        }
    }))?;
    let started: Value = peer.read()?;
    let upload = started["MediaStarted"]["upload_id"]
        .as_str()
        .ok_or("upload_id")?;
    peer.send(&json!({
        "AppendMedia": {
            "upload_id": upload,
            "offset": 0,
            "data_base64": encoded,
        }
    }))?;
    assert_eq!(
        peer.read::<Value>()?["MediaProgress"]["next_offset"],
        bytes.len()
    );
    peer.send(&json!({"FinishMedia": {"upload_id": upload}}))?;
    Ok(serde_json::from_value(
        peer.read::<Value>()?["MediaStaged"]["attachment_token"].clone(),
    )?)
}

fn make_group(c: &mut Peer) -> Test<GroupId> {
    let base_bot = c.bots()?.remove(0);
    let A::GroupSaved { group } = c.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "R2 Squad".into(),
        color_token: "indigo".into(),
        member_bot_ids: vec![base_bot.bot_id],
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
            max_bot_hops: 1,
        },
    })?
    else {
        return Err("group".into());
    };
    Ok(group.group_id)
}

#[test]
fn w32b1_r2_jpeg_attachment_initial_send_and_retry_deliver_stripped_png() -> Test {
    const MARKER: &[u8] = b"EXIF-SECRET-MARKER-W32B1";
    let jpeg_bytes = jpeg_with_comment_marker(MARKER)?;
    assert!(jpeg_bytes.windows(MARKER.len()).any(|w| w == MARKER));

    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = w3_services::enroll(&mut p, &server)?;
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("route")?;
    let id = live::configure(&mut p, &[json!({"id": b.backend_id, "model": "lab-chat"})])?;
    d.stop()?;

    let services = hex_daemon::transport::HostServices::default()
        .with_service_vision(&v, "lab-chat", None, None)?;
    let mut host = wave::Host::start(&h.path().join(".hexagon/v2/run"), services)?;
    let mut p = host.client()?;
    let mut events = host.client()?;
    events.sub("jpeg-retry", timeline(&id), None)?;

    let encoded = b64_encode(&jpeg_bytes);
    let token = p2_c::stage(&mut p, &id, "image", "image/jpeg", &jpeg_bytes, &encoded)?;
    let mut cmd = send_text(&id, "inspect photo");
    if let C::SendMessage {
        attachment_tokens, ..
    } = &mut cmd
    {
        attachment_tokens.push(token);
    }
    p.cmd(cmd)?;

    // Initial delivery: MUST carry image/png MIME, PNG magic, and stripped metadata.
    let (io_first, body_first) = w3_services::local_body(&server)?;
    let png_first = extract_png_data_url_bytes(&body_first)?;
    assert_eq!(&png_first[..8], b"\x89PNG\r\n\x1a\n");
    assert!(!png_first.windows(MARKER.len()).any(|w| w == MARKER));
    assert!(!png_first.windows(4).any(|w| w == b"tEXt"));
    // Drop first connection so the turn fails and becomes eligible for RetryLastTurn.
    drop(io_first);
    let mut seq = 1u64;
    loop {
        let StreamPayload::SessionDelta { delta } = events.event("jpeg-retry", seq)? else {
            return Err("delta".into());
        };
        seq += 1;
        if matches!(delta, StreamDeltaEvent::TurnFailed { .. }) {
            break;
        }
    }

    // RetryLastTurn delivery: MUST ALSO deliver stripped fitted PNG with image/png MIME.
    let A::LastTurnRetried {
        dispatched_turn_ids,
        ..
    } = p.cmd(C::RetryLastTurn {
        command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
        session_id: id,
    })?
    else {
        return Err("retried".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 1);
    let (mut io_retry, body_retry) = w3_services::local_body(&server)?;
    let png_retry = extract_png_data_url_bytes(&body_retry)?;
    assert_eq!(&png_retry[..8], b"\x89PNG\r\n\x1a\n");
    assert!(!png_retry.windows(MARKER.len()).any(|w| w == MARKER));
    assert!(!png_retry.windows(4).any(|w| w == b"tEXt"));
    live::headers(&mut io_retry)?;
    live::delta(&mut io_retry, json!({"content": "retry png ok"}))?;
    live::done(&mut io_retry)?;
    loop {
        let StreamPayload::SessionDelta { delta } = events.event("jpeg-retry", seq)? else {
            return Err("delta".into());
        };
        seq += 1;
        if matches!(delta, StreamDeltaEvent::TurnCompleted { .. }) {
            break;
        }
    }
    host.stop()
}

#[test]
fn w32b1_r2_bound_session_fail_closed_on_unselected_restart_and_directory_drift() -> Test {
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join(".hexignore"), "secret.txt\n")?;
    fs::write(work.join("ok.txt"), "safe content\n")?;
    fs::write(work.join("AGENTS.md"), "Bound instructions.\n")?;

    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let group_id = make_group(&mut c)?;
    let ws = c.bind(&work)?;
    let A::SessionCreated { session } = c.cmd(C::CreateSession {
        target: SessionTarget::GroupChat {
            group_id: group_id.clone(),
        },
        workspace: ws,
        title: Some("Bound Guard".into()),
        is_instant: false,
    })?
    else {
        return Err("session".into());
    };
    let sid = session.session_id;
    d.stop()?;

    // Simulate pre-upgrade legacy DB (no workspace_path_roots row): LoadSession stays tolerant,
    // while PrivacyShield fails closed until the host re-selects the workspace.
    {
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        db.execute_batch("DELETE FROM workspace_path_roots;")?;
    }
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let _loaded = c.load(&sid)?;
    assert_eq!(
        c.call(C::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: Some(sid.clone()),
            title: "Bypass attempt after restart".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec!["ok.txt".into()],
        })?,
        Err(ErrorCode::Unauthorized)
    );
    let doc_tok = stage_doc(&mut c, &sid, "ok.txt", b"hello doc")?;
    let mut send_doc = send_text(&sid, "attach after restart");
    if let C::SendMessage {
        attachment_tokens, ..
    } = &mut send_doc
    {
        attachment_tokens.push(doc_tok);
    }
    assert_eq!(c.call(send_doc)?, Err(ErrorCode::Unauthorized));

    // Re-selecting workspace restores valid PrivacyShield enforcement and persists workspace_path_roots.
    c.bind(&work)?;
    c.cmd(C::CreateGroupTask {
        group_id: group_id.clone(),
        session_id: Some(sid.clone()),
        title: "Allowed once selected".into(),
        done_means: String::new(),
        status: GroupTaskStatus::Planned,
        priority: GroupTaskPriority::Medium,
        owner_bot_id: None,
        linked_turn_id: None,
        linked_rel_paths: vec!["ok.txt".into()],
    })?;

    // Restart with persisted workspace_path_roots: 5-gate auto-rehydration still enforces PrivacyShield
    // (allows `ok.txt`, rejects `.hexignore`-shielded `secret.txt`).
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let _loaded = c.load(&sid)?;
    c.cmd(C::CreateGroupTask {
        group_id: group_id.clone(),
        session_id: Some(sid.clone()),
        title: "Allowed after rehydrated restart".into(),
        done_means: String::new(),
        status: GroupTaskStatus::Planned,
        priority: GroupTaskPriority::Medium,
        owner_bot_id: None,
        linked_turn_id: None,
        linked_rel_paths: vec!["ok.txt".into()],
    })?;
    assert_eq!(
        c.call(C::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: Some(sid.clone()),
            title: "Shielded secret after rehydrated restart".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec!["secret.txt".into()],
        })?,
        Err(ErrorCode::Unauthorized)
    );

    // Directory drift (replace inode at same path) -> fail-closed Denied on both paths!
    let drifted = h.path().join("work-old");
    fs::rename(&work, &drifted)?;
    fs::create_dir_all(&work)?;
    fs::write(work.join("ok.txt"), "replaced\n")?;
    assert_eq!(
        c.call(C::CreateGroupTask {
            group_id,
            session_id: Some(sid.clone()),
            title: "Bypass attempt after drift".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec!["ok.txt".into()],
        })?,
        Err(ErrorCode::Unauthorized)
    );
    let drift_tok = stage_doc(&mut c, &sid, "ok.txt", b"hello drift")?;
    let mut send_drift = send_text(&sid, "attach after drift");
    if let C::SendMessage {
        attachment_tokens, ..
    } = &mut send_drift
    {
        attachment_tokens.push(drift_tok);
    }
    assert_eq!(c.call(send_drift)?, Err(ErrorCode::Unauthorized));
    d.stop()
}

#[test]
fn w32b1_r2_path3_plan_ledger_and_resolve_workspace_target_dir_whitelist() -> Test {
    // Part A: resolve_workspace_target allows dir-only whitelisted `src` under `*` + `!src/`.
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(work.join("src"))?;
    fs::create_dir_all(work.join("other"))?;
    fs::write(work.join("src/ok.rs"), "pub fn ok() {}\n")?;
    fs::write(work.join("src/blocked.txt"), "nope\n")?;
    fs::write(work.join("other/file.txt"), "nope\n")?;
    fs::write(work.join(".hexignore"), "*\n!src/\n!src/ok.rs\n")?;

    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let sid = c.direct()?;
    let ws = c.bind(&work)?;
    let scope = ws.scope_id().ok_or("scope")?.clone();
    c.cmd(C::BindWorkspace {
        session_id: sid.clone(),
        workspace: ws,
    })?;
    let target = |rel: &str| {
        json!({
            "ResolveWorkspaceTarget": {
                "session_id": sid,
                "scope_id": scope,
                "rel_path": rel,
            }
        })
    };
    let resolved_dir = private(&mut c, target("src"))?;
    assert_eq!(resolved_dir["WorkspaceTargetResolved"]["is_dir"], true);
    let resolved_file = private(&mut c, target("src/ok.rs"))?;
    assert_eq!(resolved_file["WorkspaceTargetResolved"]["is_dir"], false);
    for blocked in ["other", "other/file.txt", "src/blocked.txt"] {
        assert_eq!(private(&mut c, target(blocked))?, "Rejected");
    }
    d.stop()?;

    // Part B: TurnCheckpointLedger::reserve rejects .hexignore-shielded files and broken .hexignore.
    let h2 = home()?;
    let repo = h2.path().join("repo");
    fs::create_dir_all(repo.join("private"))?;
    fs::create_dir_all(repo.join("src"))?;
    fs::write(repo.join("private/secret.txt"), "old\n")?;
    fs::write(repo.join("src/ok.rs"), "old\n")?;
    fs::write(repo.join(".hexignore"), "private/\n")?;

    let server = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h2.path(), json!(list))?;
    let mut c = d.client()?;
    let pid = live::configure(&mut c, &list)?;
    let ws2 = c.bind(&repo)?;
    let scope2 = ws2.scope_id().ok_or("scope2")?.clone();
    c.cmd(C::BindWorkspace {
        session_id: pid.clone(),
        workspace: ws2,
    })?;
    let mut stream = d.client()?;
    stream.sub("plan-shield", timeline(&pid), None)?;
    c.chat(&pid, "Propose shielded edit")?;
    let (mut io, _) = live::accept_body(&server)?;
    live::headers(&mut io)?;
    live::delta(
        &mut io,
        json!({"content": "<proposed_plan>\n# Shielded Edit\n1. Edit file\n</proposed_plan>"}),
    )?;
    live::done(&mut io)?;
    assert!(matches!(
        stream.turn("plan-shield", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let plan = c.load(&pid)?.proposed_plans.pop().ok_or("missing plan")?;
    d.stop()?;

    // Attempt 1: host proposes edit to `.hexignore`-shielded `private/secret.txt` -> Unauthorized.
    let scope_a = scope2.clone();
    let mut host = wave::Host::start(
        &h2.path().join(".hexagon/v2/run"),
        hex_daemon::transport::HostServices::default().with_turn_edit(move |req| {
            if req.scope_id != scope_a {
                return Err(hex_daemon::Error::Denied);
            }
            Ok(vec![req.approve(
                "private/secret.txt".into(),
                hex_core::sha256(b"old\n").to_hex(),
                "pwned\n".into(),
                hex_core::sha256(b"pwned\n").to_hex(),
            )])
        }),
    )?;
    let mut c = host.client()?;
    c.bind(&repo)?;
    assert_eq!(
        c.call(C::ReviewProposedPlan {
            session_id: plan.session_id.clone(),
            plan_id: plan.plan_id.clone(),
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        fs::read_to_string(repo.join("private/secret.txt"))?,
        "old\n"
    );
    host.stop()?;

    // Attempt 2: broken `.hexignore` -> fail-closed rejects even `src/ok.rs`!
    fs::write(repo.join(".hexignore"), [0xff, 0xfe, 0xfd])?;
    let mut host = wave::Host::start(
        &h2.path().join(".hexagon/v2/run"),
        hex_daemon::transport::HostServices::default().with_turn_edit(move |req| {
            if req.scope_id != scope2 {
                return Err(hex_daemon::Error::Denied);
            }
            Ok(vec![req.approve(
                "src/ok.rs".into(),
                hex_core::sha256(b"old\n").to_hex(),
                "new\n".into(),
                hex_core::sha256(b"new\n").to_hex(),
            )])
        }),
    )?;
    let mut c = host.client()?;
    c.bind(&repo)?;
    assert_eq!(
        c.call(C::ReviewProposedPlan {
            session_id: plan.session_id,
            plan_id: plan.plan_id,
            approved: true,
            revision_note: None,
            transition_to_mode: None,
            host_approval_receipt_id: None,
        })?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(fs::read_to_string(repo.join("src/ok.rs"))?, "old\n");
    host.stop()
}

#[test]
fn w32b1_r2_edit_and_regenerate_branch_preserves_instruction_context_tokens() -> Test {
    let h = home()?;
    let work = h.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(
        work.join("AGENTS.md"),
        "Follow strict modular rules.\n".repeat(40),
    )?;

    let server = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let sid = live::configure(&mut c, &list)?;

    let baseline_rules = c
        .load(&sid)?
        .context_usage
        .and_then(|u| u.breakdown)
        .ok_or("baseline")?
        .system_rules
        .get();
    let ws = c.bind(&work)?;
    c.cmd(C::BindWorkspace {
        session_id: sid.clone(),
        workspace: ws,
    })?;
    let bound_rules = c
        .load(&sid)?
        .context_usage
        .and_then(|u| u.breakdown)
        .ok_or("bound")?
        .system_rules
        .get();
    assert!(bound_rules > baseline_rules);

    // Run turn 1 on source session.
    let mut p = d.client()?;
    p.sub("src-turn", timeline(&sid), None)?;
    c.chat(&sid, "initial prompt")?;
    let (mut io, _) = live::accept_body(&server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content": "initial reply"}))?;
    live::done(&mut io)?;
    assert!(matches!(
        p.turn("src-turn", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));

    let user_seq = c
        .load(&sid)?
        .entries
        .iter()
        .find(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }))
        .ok_or("user_seq")?
        .seq;

    // EditAndRegenerate: branch's first turn MUST already copy temp.context_instructions.
    let A::SessionEditedAndRegenerated { branch_session, .. } = c.cmd(C::EditAndRegenerate {
        command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
        session_id: sid,
        target_user_seq: user_seq,
        new_text: "revised prompt with sufficient context to compact cleanly ".repeat(8),
        reply_target: None,
        mentions: vec![],
        attachment_tokens: vec![],
    })?
    else {
        return Err("edit_regen".into());
    };

    let mut p_branch = d.client()?;
    p_branch.sub("branch-turn", timeline(&branch_session.session_id), None)?;
    let (mut io2, body2) = live::accept_body(&server)?;
    assert!(body2.contains("workspace_instructions"));
    live::headers(&mut io2)?;
    live::delta(
        &mut io2,
        json!({"content": "Detailed branch reply for compaction verification. ".repeat(30)}),
    )?;
    live::done(&mut io2)?;
    assert!(matches!(
        p_branch.turn("branch-turn", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));

    // Remove AGENTS.md and NEVER call LoadSession on branch; CompactSessionContext reads
    // temp.context_instructions directly, proving copy_temp_meters populated it before Lane::start.
    fs::remove_file(work.join("AGENTS.md"))?;
    let A::SessionContextCompacted { before, .. } = c.cmd(C::CompactSessionContext {
        session_id: branch_session.session_id,
        focus_hint: None,
    })?
    else {
        return Err("compact".into());
    };
    let branch_rules = before
        .breakdown
        .ok_or("branch_breakdown")?
        .system_rules
        .get();
    assert_eq!(branch_rules, bound_rules);
    assert!(branch_rules > baseline_rules);
    d.stop()
}

#[test]
fn v414_active_tree_attachment_delivery() -> Test {
    let h = home()?;
    repo(h.path())?;
    let main = h.path().join("repo");
    let linked = h.path().join("tree");
    fs::write(main.join(".hexignore"), "练习簿.md\n")?;
    fs::write(linked.join(".hexignore"), "hidden.txt\n")?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let sid = live::configure(&mut c, &list)?;
    let ws = c.bind(&main)?;
    c.cmd(C::BindWorkspace {
        session_id: sid.clone(),
        workspace: ws.clone(),
    })?;
    c.bind(&linked)?;
    c.query(Q::GetWorkspaceContextPolicy {
        session_id: sid.clone(),
    })?;
    let body = "海风".repeat(152) + "ok";
    assert_eq!(body.len(), 914);
    for (id, mode) in [
        (sid, SessionPermissionMode::ReadOnlyPlan),
        (c.direct()?, SessionPermissionMode::ControlledApproval),
    ] {
        if mode == SessionPermissionMode::ControlledApproval {
            c.cmd(C::BindWorkspace {
                session_id: id.clone(),
                workspace: ws.clone(),
            })?;
        }
        c.cmd(C::SetSessionPermissionMode {
            session_id: id.clone(),
            mode,
            host_approval_receipt_id: None,
        })?;
        for name in ["hidden.txt", "练习簿.md"] {
            let token = stage_doc(&mut c, &id, name, body.as_bytes())?;
            let mut cmd = send_text(&id, "Review the document");
            if let C::SendMessage {
                attachment_tokens, ..
            } = &mut cmd
            {
                attachment_tokens.push(token);
            }
            if name == "hidden.txt" {
                assert_eq!(c.call(cmd)?, Err(ErrorCode::Unauthorized));
                continue;
            }
            assert!(matches!(c.cmd(cmd)?, A::MessageAccepted { .. }));
            let (mut io, sent) = live::accept_body(&server)?;
            assert!(sent.contains(&body));
            live::headers(&mut io)?;
            live::delta(&mut io, json!({"content":"done"}))?;
            live::done(&mut io)?;
        }
    }
    d.stop()
}

#[test]
fn v414_sec8_deleted_pick_cold_restart_shared_root() -> Test {
    let h = home()?;
    repo(h.path())?;
    let main = h.path().join("repo");
    let linked = h.path().join("tree");
    for (tree, marker) in [(&main, "main-authority"), (&linked, "obsolete-tree")] {
        fs::write(tree.join("AGENTS.md"), marker)?;
        let dir = tree.join(".hexagon/skills/sun");
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: sun\ndescription: {marker}\n---\n{marker}"),
        )?;
    }
    fs::write(main.join(".hexignore"), "hidden.txt\n")?;
    fs::write(linked.join(".hexignore"), "open.txt\n")?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let ws = c.bind(&main)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: ws.clone(),
    })?;
    c.bind(&linked)?;
    let policy = Q::GetWorkspaceContextPolicy {
        session_id: id.clone(),
    };
    c.query(policy.clone())?;
    drop(c);
    d.stop()?;
    fs::remove_dir_all(&linked)?;
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let skills = Q::ListSkills {
        workspace_scope_id: ws.scope_id().cloned(),
        bot_id: None,
    };
    let R::SkillCatalog { manifests, .. } = c.query(skills.clone())? else {
        return Err("catalog".into());
    };
    assert_eq!(manifests.len(), 1);
    assert_eq!(manifests[0].trigger_description, "main-authority");
    c.query(policy.clone())?;
    for name in ["hidden.txt", "open.txt"] {
        let token = stage_doc(&mut c, &id, name, b"attachment-marker")?;
        let mut cmd = send_text(&id, "Review the document");
        let C::SendMessage {
            attachment_tokens, ..
        } = &mut cmd
        else {
            return Err("send".into());
        };
        attachment_tokens.push(token);
        if name == "hidden.txt" {
            assert_eq!(c.call(cmd)?, Err(ErrorCode::Unauthorized));
            continue;
        }
        c.cmd(cmd)?;
        let (mut io, body) = live::accept_body(&server)?;
        assert!(
            body.contains("attachment-marker")
                && body.contains("main-authority")
                && !body.contains("obsolete-tree")
        );
        live::headers(&mut io)?;
        live::delta(&mut io, json!({"content":"done"}))?;
        live::done(&mut io)?;
    }
    fs::create_dir(&linked)?;
    for q in [policy, skills] {
        assert_eq!(c.ask(q)?, Err(ErrorCode::Unauthorized));
    }
    d.stop()
}

#[test]
fn v414_sec8_pick_order_is_persisted_even_after_clock_drift() -> Test {
    let h = home()?;
    repo(h.path())?;
    let main = h.path().join("repo");
    let other = h.path().join("tree");
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let ws = c.bind(&main)?;
    c.bind(&other)?;
    for (path, name) in [(&main, "sun"), (&other, "moon")] {
        let dir = path.join(".hexagon/skills").join(name);
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Sky\n---\nSky"),
        )?;
    }
    let list = Q::ListSkills {
        workspace_scope_id: ws.scope_id().cloned(),
        bot_id: None,
    };
    let active = |c: &mut Peer, name: &str| -> Test {
        let R::SkillCatalog { manifests, .. } = c.query(list.clone())? else {
            return Err("catalog".into());
        };
        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].name, name);
        Ok(())
    };
    active(&mut c, "moon")?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(db.execute("UPDATE workspace_path_roots SET selected_at_ms=selected_at_ms+600000 WHERE canonical_path=?",[main.canonicalize()?.to_str().ok_or("path")?])?,1);
    drop(db);
    active(&mut c, "sun")?;
    c.bind(&other)?;
    active(&mut c, "moon")?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    active(&mut d.client()?, "moon")?;
    d.stop()
}
