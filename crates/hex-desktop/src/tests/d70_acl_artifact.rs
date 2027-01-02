//! D70 Desktop 45/45 ACL mechanical gate & `hex-artifact://` WKWebView sandbox preview tests
//! (`INV-D70-07`, `INV-D70-08`).

use super::*;
use std::collections::BTreeSet;
use tauri::{
    Url,
    http::{Method, StatusCode, Uri, header},
};

fn parse_invoke_handler_commands(source: &str) -> Test<Vec<String>> {
    let (_, after_fn) = source
        .split_once("pub fn handler()")
        .ok_or("missing pub fn handler()")?;
    let mut commands = Vec::new();

    if let Some((_, after_gen)) = after_fn.split_once("tauri::generate_handler![") {
        let (list, _) = after_gen
            .split_once(']')
            .ok_or("unterminated generate_handler![")?;
        for ident in list.split(',') {
            let trimmed = ident.trim();
            if !trimmed.is_empty() {
                commands.push(trimmed.to_owned());
            }
        }
    }

    let (_, after_match) = after_fn
        .split_once("match name {")
        .ok_or("missing `match name {` in invoke::handler()")?;

    let bytes = after_match.as_bytes();
    let mut i = 0;
    let mut brace_depth: usize = 1;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut in_pattern = true;
    let mut expecting_body_start = false;
    let mut block_body = false;

    while i < bytes.len() && brace_depth > 0 {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'"' {
            let start = i + 1;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    break;
                }
                i += 1;
            }
            if in_pattern && brace_depth == 1 && paren_depth == 0 && bracket_depth == 0 {
                let cmd = std::str::from_utf8(&bytes[start..i])?;
                commands.push(cmd.to_owned());
            }
            i += 1;
            continue;
        }
        if b == b'\'' {
            if bytes.get(i + 1) == Some(&b'\\') {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                i += 1;
                continue;
            }
            if bytes.get(i + 2) == Some(&b'\'') {
                i += 3;
                continue;
            }
        }
        if expecting_body_start {
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            expecting_body_start = false;
            block_body = b == b'{';
        }
        if in_pattern
            && brace_depth == 1
            && paren_depth == 0
            && bracket_depth == 0
            && b == b'='
            && bytes.get(i + 1) == Some(&b'>')
        {
            in_pattern = false;
            expecting_body_start = true;
            block_body = false;
            i += 2;
            continue;
        }
        match b {
            b'{' => brace_depth += 1,
            b'}' => {
                brace_depth -= 1;
                if brace_depth == 1 && block_body && paren_depth == 0 && bracket_depth == 0 {
                    in_pattern = true;
                    block_body = false;
                }
            }
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if !in_pattern
                && !block_body
                && brace_depth == 1
                && paren_depth == 0
                && bracket_depth == 0 =>
            {
                in_pattern = true;
            }
            _ => {}
        }
        i += 1;
    }

    Ok(commands)
}

fn parse_desktop_permissions_allow(toml: &str) -> Test<Vec<String>> {
    let (_, after_key) = toml
        .split_once("commands.allow")
        .ok_or("missing commands.allow in desktop.toml")?;
    let (_, after_open) = after_key.split_once('[').ok_or("missing '['")?;
    let (inside, _) = after_open.split_once(']').ok_or("missing ']'")?;
    let mut commands = Vec::new();
    for line in inside.lines() {
        let code = line.split('#').next().unwrap_or("");
        let bytes = code.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                let start = i + 1;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                commands.push(std::str::from_utf8(&bytes[start..i])?.to_owned());
            }
            i += 1;
        }
    }
    Ok(commands)
}

#[test]
fn desktop_permissions_toml_matches_invoke_handler_exactly() -> Test {
    let invoke_list = parse_invoke_handler_commands(include_str!("../invoke.rs"))?;
    let toml_list =
        parse_desktop_permissions_allow(include_str!("../../permissions/desktop.toml"))?;

    let invoke_set: BTreeSet<String> = invoke_list.iter().cloned().collect();
    let toml_set: BTreeSet<String> = toml_list.iter().cloned().collect();

    assert_eq!(
        invoke_list.len(),
        invoke_set.len(),
        "duplicate commands in invoke::handler()"
    );
    assert_eq!(
        toml_list.len(),
        toml_set.len(),
        "duplicate commands in permissions/desktop.toml"
    );

    let missing_in_toml: Vec<_> = invoke_set.difference(&toml_set).cloned().collect();
    let extra_in_toml: Vec<_> = toml_set.difference(&invoke_set).cloned().collect();
    assert!(
        missing_in_toml.is_empty() && extra_in_toml.is_empty(),
        "ACL drift between invoke.rs and desktop.toml: missing={missing_in_toml:?}, extra={extra_in_toml:?}"
    );
    assert_eq!(invoke_set.len(), 46);
    assert_eq!(toml_set.len(), 46);
    Ok(())
}

#[test]
fn artifact_preview_stage_get_revoke_clear_and_lru_eviction() -> Test {
    let store = artifact_preview::ArtifactPreviewStore::default();

    let first = store
        .stage("<h1>hello</h1>".into())
        .map_err(|e| format!("{e:?}"))?;
    assert!(first.url.starts_with("hex-artifact://localhost/"));
    assert_eq!(
        first.url,
        format!("hex-artifact://localhost/{}", first.token)
    );
    assert!(store.contains_token(&first.token));
    assert_eq!(store.get(&first.token), Some(b"<h1>hello</h1>".to_vec()));

    // Revoke is idempotent for registered and unknown tokens.
    store.revoke(&first.token);
    assert!(!store.contains_token(&first.token));
    assert_eq!(store.get(&first.token), None);
    store.revoke(&first.token);
    store.revoke("nonexistent-token");

    // LRU cap of 8 evicts oldest on 9th insert.
    let mut staged = Vec::new();
    for idx in 0..=artifact_preview::MAX_ENTRIES {
        let item = store
            .stage(format!("<p>{idx}</p>"))
            .map_err(|e| format!("{e:?}"))?;
        staged.push(item);
    }
    assert!(!store.contains_token(&staged[0].token));
    assert_eq!(store.get(&staged[0].token), None);
    for (idx, item) in staged.iter().enumerate().skip(1) {
        assert!(store.contains_token(&item.token));
        assert_eq!(
            store.get(&item.token),
            Some(format!("<p>{idx}</p>").into_bytes())
        );
    }

    // Clear drops every entry.
    store.clear();
    for item in &staged {
        assert!(!store.contains_token(&item.token));
    }
    Ok(())
}

#[test]
fn artifact_preview_rejects_oversized_html() -> Test {
    let store = artifact_preview::ArtifactPreviewStore::default();
    let at_cap = "a".repeat(artifact_preview::MAX_HTML_BYTES);
    assert!(store.stage(at_cap).is_ok());

    let over_cap = "a".repeat(artifact_preview::MAX_HTML_BYTES + 1);
    let err = store
        .stage(over_cap)
        .err()
        .ok_or("expected ValidationFailed")?;
    assert_eq!(err.code, ErrorCode::ValidationFailed);
    Ok(())
}

#[test]
fn artifact_preview_build_response_headers_and_guards() -> Test {
    let store = artifact_preview::ArtifactPreviewStore::default();
    let html = "<!doctype html><script>window.ok=1</script><div>preview</div>";
    let staged = store.stage(html.into()).map_err(|e| format!("{e:?}"))?;
    let uri: Uri = staged.url.parse()?;

    // Non-GET -> 405 Method Not Allowed.
    for method in [Method::POST, Method::PUT, Method::DELETE, Method::HEAD] {
        let resp = store.build_response(&method, &uri, Some("iframe"));
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(resp.body().is_empty());
    }

    // Sec-Fetch-Dest present and != "iframe" -> 403 Forbidden.
    for dest in ["document", "script", "empty", ""] {
        let resp = store.build_response(&Method::GET, &uri, Some(dest));
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(resp.body().is_empty());
    }

    // Valid GET with Sec-Fetch-Dest: iframe (and absent Sec-Fetch-Dest) -> 200 with mandatory headers.
    for dest in [Some("iframe"), None] {
        let resp = store.build_response(&Method::GET, &uri, dest);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.body().as_slice(), html.as_bytes());
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some(artifact_preview::CONTENT_TYPE)
        );
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some(artifact_preview::SANDBOX_CSP)
        );
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some(artifact_preview::CACHE_CONTROL)
        );
        assert_eq!(
            resp.headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some(artifact_preview::X_CONTENT_TYPE_OPTIONS)
        );
    }

    // Unknown token, malformed token, wrong host, query, extra path -> 404.
    let unknown_tok = uuid::Uuid::now_v7().to_string();
    for bad_uri in [
        format!("hex-artifact://localhost/{unknown_tok}"),
        "hex-artifact://localhost/not-a-uuid".to_owned(),
        format!("hex-artifact://evil.com/{}", staged.token),
        format!("hex-artifact://localhost:8080/{}", staged.token),
        format!("hex-artifact://localhost/{}?x=1", staged.token),
        format!("hex-artifact://localhost/{}/extra", staged.token),
        format!("https://localhost/{}", staged.token),
    ] {
        let parsed: Uri = bad_uri.parse()?;
        let resp = store.build_response(&Method::GET, &parsed, Some("iframe"));
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "expected 404 for {bad_uri}"
        );
        assert!(resp.body().is_empty());
    }

    // Revoked token -> 404.
    store.revoke(&staged.token);
    let resp = store.build_response(&Method::GET, &uri, Some("iframe"));
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[test]
fn trust_allowed_rejects_artifact_and_blob_while_artifact_frame_validates_strictly() -> Test {
    let store = artifact_preview::ArtifactPreviewStore::default();
    let staged = store.stage("<svg/>".into()).map_err(|e| format!("{e:?}"))?;
    let valid_url = Url::parse(&staged.url)?;

    // Top-level trust::allowed MUST still reject hex-artifact:// and blob:.
    assert!(!trust::allowed("main", "main", &valid_url, true));
    assert!(!trust::allowed("main", "main", &valid_url, false));
    let blob_url = Url::parse("blob:tauri://localhost/01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01")?;
    assert!(!trust::allowed("main", "main", &blob_url, true));
    assert!(!trust::allowed("main", "main", &blob_url, false));

    // Registered hex-artifact://localhost/<token> passes artifact_frame_url.
    assert!(trust::artifact_frame_url(&store, &valid_url));

    // Wrong host, port, userinfo, query, fragment, extra segment, unregistered token all fail.
    let unregistered = uuid::Uuid::now_v7().to_string();
    for bad in [
        format!("hex-artifact://localhost/{unregistered}"),
        format!("hex-artifact://evil.com/{}", staged.token),
        format!("hex-artifact://127.0.0.1/{}", staged.token),
        format!("hex-artifact://user@localhost/{}", staged.token),
        format!("hex-artifact://localhost:1420/{}", staged.token),
        format!("hex-artifact://localhost/{}?foo=bar", staged.token),
        format!("hex-artifact://localhost/{}#frag", staged.token),
        format!("hex-artifact://localhost/{}/nested", staged.token),
        format!("tauri://localhost/{}", staged.token),
        format!("blob:hex-artifact://localhost/{}", staged.token),
    ] {
        let u = Url::parse(&bad)?;
        assert!(
            !trust::artifact_frame_url(&store, &u),
            "artifact_frame_url must reject {bad}"
        );
    }

    // Revoking immediately invalidates navigation allowance.
    store.revoke(&staged.token);
    assert!(!trust::artifact_frame_url(&store, &valid_url));
    Ok(())
}

#[test]
fn tauri_conf_csp_and_invoke_args_invariants() -> Test {
    let tauri_conf = include_str!("../../tauri.conf.json");
    assert!(tauri_conf.contains("frame-src blob: hex-artifact:"));
    assert!(tauri_conf.contains("default-src 'self'"));
    assert!(!tauri_conf.contains("script-src 'unsafe-inline'"));

    let stage_ok: invoke::StageArtifactPreviewArgs =
        serde_json::from_str(r#"{"html":"<p>ok</p>"}"#)?;
    assert_eq!(stage_ok.html, "<p>ok</p>");
    assert!(
        serde_json::from_str::<invoke::StageArtifactPreviewArgs>(
            r#"{"html":"<p>ok</p>","extra":1}"#
        )
        .is_err()
    );

    let revoke_ok: invoke::RevokeArtifactPreviewArgs =
        serde_json::from_str(r#"{"token":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01"}"#)?;
    assert_eq!(revoke_ok.token, "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01");
    assert!(
        serde_json::from_str::<invoke::RevokeArtifactPreviewArgs>(
            r#"{"token":"abc","extra":true}"#
        )
        .is_err()
    );
    Ok(())
}

const FORBIDDEN_CONFIRM_TOKENS: &[&str] = &[
    "ToolApproval",
    "WorkspaceScopeId",
    "SessionPermissionMode",
    "SessionId",
    "Some(",
    "None",
    "ApprovedOnce",
    "ApprovedSession",
];

const ALL_NATIVE_LANGUAGES: [native::text::Language; 7] = [
    native::text::Language::Hans,
    native::text::Language::Hant,
    native::text::Language::En,
    native::text::Language::Ja,
    native::text::Language::Es,
    native::text::Language::Pt,
    native::text::Language::Fr,
];

fn assert_clean_confirm_body(body: &str, context: &str) {
    assert!(
        body.len() < 4096,
        "{context}: body len {} exceeded 4096 B budget",
        body.len()
    );
    for forbidden in FORBIDDEN_CONFIRM_TOKENS {
        assert!(
            !body.contains(forbidden),
            "{context}: confirmation body leaked raw token `{forbidden}`:\n{body}"
        );
    }
}

#[test]
fn d72_clean_approval_target_strips_only_valid_internal_suffixes() {
    let hex64 = "0123456789abcdef".repeat(4);
    let upper64 = "0123456789ABCDEF".repeat(4);

    assert_eq!(
        approval::review::clean_approval_target(&format!("index.html [{hex64}/3]")),
        "index.html"
    );
    assert_eq!(
        approval::review::clean_approval_target(&format!("  src/app.rs [{upper64}/42]  \n")),
        "src/app.rs"
    );
    assert_eq!(
        approval::review::clean_approval_target(&format!("cmd [arg] [{hex64}/0]")),
        "cmd [arg]"
    );

    // Non-matching suffixes and suffix-only strings remain intact.
    assert_eq!(
        approval::review::clean_approval_target("python3 -m http.server 8000"),
        "python3 -m http.server 8000"
    );
    assert_eq!(approval::review::clean_approval_target("arr[0]"), "arr[0]");
    assert_eq!(
        approval::review::clean_approval_target("foo [deadbeef/1]"),
        "foo [deadbeef/1]"
    );
    assert_eq!(
        approval::review::clean_approval_target(&format!("foo [{hex64}/abc]")),
        format!("foo [{hex64}/abc]")
    );
    assert_eq!(
        approval::review::clean_approval_target(&format!("foo [{hex64}/]")),
        format!("foo [{hex64}/]")
    );
    assert_eq!(
        approval::review::clean_approval_target(&format!("[{hex64}/1]")),
        format!("[{hex64}/1]")
    );
}

#[test]
fn d72_tool_approval_confirm_copy_is_localized_clean_and_bounded() -> Test {
    let hex64 = "a".repeat(64);
    let decision_hex = "b".repeat(64);

    for lang in ALL_NATIVE_LANGUAGES {
        let sig = lang
            .decision_hash((&decision_hex,))
            .map_err(|e| format!("{e:?}"))?;

        // 1. native_write + trailing [<64hex>/<gen>] + bound workspace + ApprovedOnce + None note
        let write_details = approval::review::tool_review_details(
            lang,
            "native_write",
            &format!("src/index.html [{hex64}/7]"),
            Some("demo-app"),
            ToolApprovalResolution::ApprovedOnce,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;
        let write_body = format!("{write_details}\n{sig}");
        assert_clean_confirm_body(&write_body, &format!("tool write {lang:?}"));
        assert!(write_body.contains(lang.tool_native_write()));
        assert!(write_body.contains("src/index.html"));
        assert!(!write_body.contains(&hex64));
        assert!(write_body.contains("demo-app"));
        assert!(write_body.contains(lang.resolution_approved_once()));
        assert!(!write_body.contains("native_write"));

        // 2. native_command + no workspace + ApprovedSession + Some(note)
        let cmd_details = approval::review::tool_review_details(
            lang,
            "native_command",
            "python3 -m http.server 8000",
            None,
            ToolApprovalResolution::ApprovedSession,
            Some("Start local preview"),
        )
        .map_err(|e| format!("{e:?}"))?;
        let cmd_body = format!("{cmd_details}\n{sig}");
        assert_clean_confirm_body(&cmd_body, &format!("tool cmd {lang:?}"));
        assert!(cmd_body.contains(lang.tool_native_command()));
        assert!(cmd_body.contains("python3 -m http.server 8000"));
        assert!(cmd_body.contains("—"));
        assert!(cmd_body.contains(lang.resolution_approved_session()));
        assert!(cmd_body.contains("Start local preview"));
        assert!(!cmd_body.contains("native_command"));

        // 3. Unknown tool falls back to raw tool_name; blank note is omitted.
        let custom_details = approval::review::tool_review_details(
            lang,
            "mcp_custom_tool",
            "resource/path",
            None,
            ToolApprovalResolution::Rejected,
            Some("   "),
        )
        .map_err(|e| format!("{e:?}"))?;
        let custom_body = format!("{custom_details}\n{sig}");
        assert_clean_confirm_body(&custom_body, &format!("tool custom {lang:?}"));
        assert!(custom_body.contains("mcp_custom_tool"));
        assert!(custom_body.contains(lang.deny()));
        let empty_note = lang.tool_note((&"",)).map_err(|e| format!("{e:?}"))?;
        assert!(!custom_body.contains(empty_note.as_str()));

        // 4. Oversized CJK target & note stay safely under 4096 B budget.
        let huge_target = "汉".repeat(3000);
        let huge_note = "注".repeat(1500);
        let bounded_details = approval::review::tool_review_details(
            lang,
            "native_command",
            &huge_target,
            Some(&"工".repeat(200)),
            ToolApprovalResolution::ApprovedSession,
            Some(&huge_note),
        )
        .map_err(|e| format!("{e:?}"))?;
        let bounded_body = format!("{bounded_details}\n{sig}");
        assert_clean_confirm_body(&bounded_body, &format!("tool bounded {lang:?}"));
    }
    Ok(())
}

#[test]
fn d72_session_permission_confirm_copy_is_localized_clean_and_bounded() -> Test {
    let decision_hex = "c".repeat(64);
    let repo_ws = WorkspaceScope::GitRepo {
        scope_id: WorkspaceScopeId::new("d".repeat(64)),
        common_dir_hash: Sha256Hex::new("e".repeat(64)),
        display_name: "kahawai".into(),
        branch: Some("main".into()),
        dirty_count: 0,
    };
    let dir_ws = WorkspaceScope::Directory {
        scope_id: WorkspaceScopeId::new("f".repeat(64)),
        dir_hash: Sha256Hex::new("1".repeat(64)),
        display_name: "scratch-dir".into(),
    };

    for lang in ALL_NATIVE_LANGUAGES {
        let sig = lang
            .decision_hash((&decision_hex,))
            .map_err(|e| format!("{e:?}"))?;

        let mut s_repo = summary(repo_ws.clone());
        s_repo.title = "Release polish".into();
        s_repo.permission_mode = SessionPermissionMode::ControlledApproval;
        let repo_details = approval::review::session_review_details(
            lang,
            &s_repo,
            SessionPermissionMode::WorkspaceAuto,
        )
        .map_err(|e| format!("{e:?}"))?;
        let repo_body = format!("{repo_details}\n{sig}");
        assert_clean_confirm_body(&repo_body, &format!("session repo {lang:?}"));
        assert!(repo_body.contains("Release polish"));
        assert!(repo_body.contains("kahawai"));
        assert!(repo_body.contains(lang.permission_controlled()));
        assert!(repo_body.contains(lang.permission_workspace_auto()));
        assert!(!repo_body.contains("WorkspaceAuto"));
        assert!(!repo_body.contains("ControlledApproval"));

        let mut s_dir = summary(dir_ws.clone());
        s_dir.title = String::new();
        s_dir.permission_mode = SessionPermissionMode::ReadOnlyPlan;
        let dir_details = approval::review::session_review_details(
            lang,
            &s_dir,
            SessionPermissionMode::FullAutonomy,
        )
        .map_err(|e| format!("{e:?}"))?;
        let dir_body = format!("{dir_details}\n{sig}");
        assert_clean_confirm_body(&dir_body, &format!("session dir {lang:?}"));
        assert!(dir_body.contains("—"));
        assert!(dir_body.contains("scratch-dir"));
        assert!(dir_body.contains(lang.permission_read_only()));
        assert!(dir_body.contains(lang.permission_full_autonomy()));
        assert!(!dir_body.contains("FullAutonomy"));
        assert!(!dir_body.contains("ReadOnlyPlan"));

        let mut s_unbound = summary(WorkspaceScope::Unbound);
        s_unbound.title = "会".repeat(2000);
        s_unbound.permission_mode = SessionPermissionMode::ControlledApproval;
        let unbound_details = approval::review::session_review_details(
            lang,
            &s_unbound,
            SessionPermissionMode::FullAutonomy,
        )
        .map_err(|e| format!("{e:?}"))?;
        let unbound_body = format!("{unbound_details}\n{sig}");
        assert_clean_confirm_body(&unbound_body, &format!("session unbound {lang:?}"));
        assert!(unbound_body.contains(lang.unbound()));
    }
    Ok(())
}

#[tokio::test]
async fn d72_dispatch_tool_and_session_confirm_copy_resolves_scope_and_preserves_digests() -> Test {
    let hex64 = "0123456789abcdef".repeat(4);
    let scope_id = WorkspaceScopeId::new("b".repeat(64));
    let bound_repo = WorkspaceScope::GitRepo {
        scope_id: scope_id.clone(),
        common_dir_hash: Sha256Hex::new("a".repeat(64)),
        display_name: "demo-app".into(),
        branch: Some("main".into()),
        dirty_count: 0,
    };

    // Case 1 & 2: ResolveToolApproval with bound workspace found vs missing (fallback to "—").
    for (workspaces, expected_ws) in [(vec![bound_repo.clone()], "demo-app"), (vec![], "—")] {
        let m = mock()?;
        let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
        host.ready.send_replace(Some(m.peer.clone()));
        let state = Desktop::new(host, Shortcut::default());

        let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
        let approval_id: ToolApprovalId = uuid::Uuid::now_v7().to_string().into();
        let entry = NeedsYouEntry {
            item_id: uuid::Uuid::now_v7().to_string().into(),
            title: "Write file".into(),
            summary: "Confirm write".into(),
            severity: NeedsYouSeverity::High,
            workspace_scope_id: Some(scope_id.clone()),
            bot_id: None,
            detail: NeedsYouDetail::ToolApproval {
                session_id: sid.clone(),
                turn_id: Some(uuid::Uuid::now_v7().to_string().into()),
                approval_id: approval_id.clone(),
                tool_name: "native_write".into(),
                target: format!("index.html [{hex64}/3]"),
                tier: AutonomyTier::L1,
                requires_host_approval_receipt: true,
            },
            requires_host_approval_receipt: true,
            rev: SafeU64::from_u32(1),
            created_at_ms: SafeU64::from_u32(1_000),
        };
        let command = CommandRequest::ResolveToolApproval {
            session_id: sid.clone(),
            approval_id: approval_id.clone(),
            resolution: ToolApprovalResolution::ApprovedOnce,
            note: None,
            host_approval_receipt_id: None,
        };
        let frame = ClientFrame::Command {
            request_id: uuid::Uuid::now_v7().to_string().into(),
            command,
        };
        let expected_hex = hex64.clone();
        let call = approval::dispatch(
            &state,
            &m.peer,
            approval::Intent::Command(Box::new(frame)),
            || true,
            |body| async move {
                assert_clean_confirm_body(&body, "dispatch tool");
                assert!(body.contains("index.html"));
                assert!(!body.contains(&expected_hex));
                assert!(body.contains(expected_ws));
                Ok(())
            },
        );
        let expected_resource = approval::digest(&entry).map_err(|e| format!("{e:?}"))?;
        let expected_decision = approval::digest(&(
            "ResolveToolApproval",
            &sid,
            &approval_id,
            ToolApprovalResolution::ApprovedOnce,
            None::<String>,
        ))
        .map_err(|e| format!("{e:?}"))?;

        let (result, server) = tokio::join!(call, async {
            let mut q = m.accept(true).await?;
            for _ in 0..2 {
                let ClientFrame::Query {
                    request_id,
                    query: QueryRequest::ListNeedsYou { .. },
                } = read(&mut q).await?
                else {
                    return Err("expected ListNeedsYou".into());
                };
                send(
                    &mut q,
                    &ServerFrame::QueryResult {
                        request_id,
                        result: QueryResponse::NeedsYouList {
                            entries: vec![entry.clone()],
                        },
                    },
                )
                .await?;
                let ClientFrame::Query {
                    request_id,
                    query: QueryRequest::ListBoundWorkspaces,
                } = read(&mut q).await?
                else {
                    return Err("expected ListBoundWorkspaces".into());
                };
                send(
                    &mut q,
                    &ServerFrame::QueryResult {
                        request_id,
                        result: QueryResponse::BoundWorkspaces {
                            workspaces: workspaces.clone(),
                        },
                    },
                )
                .await?;
            }
            let mut p = m.accept(true).await?;
            let attested: serde_json::Value =
                serde_json::from_slice(&wire::read(&mut p).await.map_err(|e| format!("{e:?}"))?)?;
            assert_eq!(
                attested,
                serde_json::json!({
                    "AttestHumanApproval": {
                        "kind": "ResolveToolApproval",
                        "target_id": approval_id,
                        "resource_digest": expected_resource,
                        "expected_rev_or_pin": "1",
                        "decision_digest": expected_decision,
                    }
                })
            );
            let receipt_id = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
            send(&mut p, &serde_json::json!({"ApprovalAttested": receipt_id})).await?;

            let mut c = m.accept(true).await?;
            let ClientFrame::Command {
                request_id,
                command:
                    CommandRequest::ResolveToolApproval {
                        host_approval_receipt_id,
                        ..
                    },
            } = read(&mut c).await?
            else {
                return Err("expected ResolveToolApproval command".into());
            };
            assert_eq!(host_approval_receipt_id, Some(receipt_id));
            send(
                &mut c,
                &ServerFrame::CommandAck {
                    request_id,
                    result: CommandResponse::ToolApprovalResolved {
                        session_id: sid.clone(),
                        approval_id: approval_id.clone(),
                        resolution: ToolApprovalResolution::ApprovedOnce,
                        resolved_at_ms: SafeU64::from_u32(2_000),
                    },
                },
            )
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(vec![q, p, c])
        });
        let _held = server?;
        assert!(result.is_ok(), "{result:?}");
    }

    // Case 3: SetSessionPermissionMode confirms with readable session/workspace/mode copy and identical digests.
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host, Shortcut::default());

    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    let mut s = summary(bound_repo);
    s.session_id = sid.clone();
    s.title = "Release prep".into();
    s.permission_mode = SessionPermissionMode::ControlledApproval;
    s.updated_at_ms = SafeU64::from_u32(5_000);
    let expected_resource =
        approval::digest(&(&s.session_id, &s.target, &s.workspace, s.permission_mode))
            .map_err(|e| format!("{e:?}"))?;
    let expected_decision = approval::digest(&(
        "SetSessionPermissionMode",
        &sid,
        SessionPermissionMode::WorkspaceAuto,
    ))
    .map_err(|e| format!("{e:?}"))?;

    let frame = ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command: CommandRequest::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::WorkspaceAuto,
            host_approval_receipt_id: None,
        },
    };
    let call = approval::dispatch(
        &state,
        &m.peer,
        approval::Intent::Command(Box::new(frame)),
        || true,
        |body| async move {
            assert_clean_confirm_body(&body, "dispatch session");
            assert!(body.contains("Release prep"));
            assert!(body.contains("demo-app"));
            assert!(!body.contains("WorkspaceAuto"));
            Ok(())
        },
    );
    let (result, server) = tokio::join!(call, async {
        let mut q = m.accept(true).await?;
        for _ in 0..2 {
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::LoadSession { limit: Some(0), .. },
            } = read(&mut q).await?
            else {
                return Err("expected LoadSession".into());
            };
            let snapshot = Box::new(CanonicalSessionSnapshot {
                summary: s.clone(),
                from_seq: SafeU64::ZERO,
                head_seq: SafeU64::from_u32(1),
                truncated: false,
                entries: vec![],
                active_turns: vec![],
                active_cua: None,
                context_usage: None,
                proposed_plans: vec![],
            });
            send(
                &mut q,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::SessionLoaded { snapshot },
                },
            )
            .await?;
        }
        let mut p = m.accept(true).await?;
        let attested: serde_json::Value =
            serde_json::from_slice(&wire::read(&mut p).await.map_err(|e| format!("{e:?}"))?)?;
        assert_eq!(
            attested,
            serde_json::json!({
                "AttestHumanApproval": {
                    "kind": "SetSessionPermissionMode",
                    "target_id": sid,
                    "resource_digest": expected_resource,
                    "expected_rev_or_pin": "5000",
                    "decision_digest": expected_decision,
                }
            })
        );
        let receipt_id = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
        send(&mut p, &serde_json::json!({"ApprovalAttested": receipt_id})).await?;

        let mut c = m.accept(true).await?;
        let ClientFrame::Command {
            request_id,
            command:
                CommandRequest::SetSessionPermissionMode {
                    host_approval_receipt_id,
                    ..
                },
        } = read(&mut c).await?
        else {
            return Err("expected SetSessionPermissionMode command".into());
        };
        assert_eq!(host_approval_receipt_id, Some(receipt_id));
        send(
            &mut c,
            &ServerFrame::CommandAck {
                request_id,
                result: CommandResponse::SessionPermissionModeUpdated {
                    session_id: sid.clone(),
                    mode: SessionPermissionMode::WorkspaceAuto,
                },
            },
        )
        .await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(vec![q, p, c])
    });
    let _held = server?;
    assert!(result.is_ok(), "{result:?}");
    Ok(())
}

#[test]
fn d72_export_artifact_result_serializes_safe_basename_only() -> Test {
    let cancelled = invoke::ExportArtifactResult {
        saved: false,
        byte_len: SafeU64::ZERO,
        file_name: None,
    };
    let cancelled_json = serde_json::to_value(&cancelled)?;
    assert_eq!(
        cancelled_json,
        serde_json::json!({"saved": false, "byte_len": 0})
    );
    assert!(cancelled_json.get("file_name").is_none());

    let saved = invoke::ExportArtifactResult {
        saved: true,
        byte_len: SafeU64::from_u32(128),
        file_name: invoke::safe_export_file_name(std::path::Path::new(
            "/tmp/private-dir/exported-pelican.html",
        )),
    };
    assert_eq!(saved.file_name.as_deref(), Some("exported-pelican.html"));
    let saved_json = serde_json::to_value(&saved)?;
    assert_eq!(
        saved_json,
        serde_json::json!({
            "saved": true,
            "byte_len": 128,
            "file_name": "exported-pelican.html"
        })
    );
    assert!(!saved_json.to_string().contains("private-dir"));

    // Reject path separators, root/empty/parent-traversal paths.
    assert_eq!(
        invoke::safe_export_file_name(std::path::Path::new("")),
        None
    );
    assert_eq!(
        invoke::safe_export_file_name(std::path::Path::new("/")),
        None
    );
    assert_eq!(
        invoke::safe_export_file_name(std::path::Path::new("dir/..")),
        None
    );
    assert_eq!(
        invoke::safe_export_file_name(std::path::Path::new(r"nested\exported-pelican.html")),
        None
    );
    Ok(())
}

#[test]
fn d74_map_confirm_answer_distinguishes_focus_loss_from_proof_failure() -> Test {
    assert_eq!(
        native::text::Language::En.focus_lost_cancelled(),
        "Confirmation cancelled because Hexagon lost focus. Keep Hexagon active and retry."
    );
    assert_eq!(
        native::text::Language::Hans.focus_lost_cancelled(),
        "窗口失去焦点，本次确认已取消。请保持 Hexagon 在前台后重试。"
    );

    for lang in ALL_NATIVE_LANGUAGES {
        let focus_msg = lang.focus_lost_cancelled();
        assert!(
            !focus_msg.trim().is_empty(),
            "focus_lost_cancelled must be non-empty for {lang:?}"
        );
        assert!(
            !focus_msg.contains("{{") && !focus_msg.contains("}}"),
            "focus_lost_cancelled has unexpanded placeholder for {lang:?}: {focus_msg}"
        );
        assert!(
            !focus_msg.contains("Untrusted daemon endpoint or proof"),
            "focus_lost_cancelled must not misreport proof error for {lang:?}"
        );

        let focus_err = native::map_confirm_answer(-2, lang)
            .err()
            .ok_or("expected Err for answer == -2")?;
        assert_eq!(focus_err.code, ErrorCode::UserCancelled);
        assert_eq!(focus_err.message, focus_msg);
        assert!(
            !focus_err
                .message
                .contains("Untrusted daemon endpoint or proof")
        );

        let cancel_err = native::map_confirm_answer(0, lang)
            .err()
            .ok_or("expected Err for answer == 0")?;
        assert_eq!(cancel_err.code, ErrorCode::UserCancelled);
        assert_eq!(cancel_err.message, lang.cancelled());

        // Negative control: invariant/buffer failure (-1) and out-of-range answers remain denied().
        assert_eq!(native::map_confirm_answer(-1, lang), Err(denied()));
        assert_eq!(native::map_confirm_answer(-3, lang), Err(denied()));
        assert_eq!(native::map_confirm_answer(4097, lang), Err(denied()));

        assert_eq!(native::map_confirm_answer(1, lang), Ok(1));
        assert_eq!(native::map_confirm_answer(64, lang), Ok(64));
    }
    Ok(())
}

#[tokio::test]
async fn d74_optional_scope_name_propagates_transport_errors_and_rejects_duplicates() -> Test {
    let scope_id = WorkspaceScopeId::new("a".repeat(64));
    let other_scope_id = WorkspaceScopeId::new("b".repeat(64));
    let repo = WorkspaceScope::GitRepo {
        scope_id: scope_id.clone(),
        common_dir_hash: Sha256Hex::new("c".repeat(64)),
        display_name: "demo-app".into(),
        branch: Some("main".into()),
        dirty_count: 0,
    };
    let other_repo = WorkspaceScope::GitRepo {
        scope_id: other_scope_id,
        common_dir_hash: Sha256Hex::new("d".repeat(64)),
        display_name: "other-app".into(),
        branch: Some("main".into()),
        dirty_count: 0,
    };

    // (a) Missing scope_id returns Ok(None) (and positive control: single match returns Some).
    for (workspaces, expected) in [
        (vec![repo.clone()], Ok(Some("demo-app".to_owned()))),
        (vec![other_repo], Ok(None)),
        (vec![], Ok(None)),
        // (c) Duplicate scope_id preserves fail-closed denied().
        (vec![repo.clone(), repo.clone()], Err(denied())),
    ] {
        let m = mock()?;
        let call = approval::review::optional_scope_name(&m.peer, &scope_id);
        let (result, server) = tokio::join!(call, async {
            let mut q = m.accept(true).await?;
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::ListBoundWorkspaces,
            } = read(&mut q).await?
            else {
                return Err("expected ListBoundWorkspaces".into());
            };
            send(
                &mut q,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::BoundWorkspaces { workspaces },
                },
            )
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(q)
        });
        let _held = server?;
        assert_eq!(result, expected);
    }

    // (b) Transient transport failure propagates Err instead of silently folding into Ok(None).
    let m = mock()?;
    let call = approval::review::optional_scope_name(&m.peer, &scope_id);
    let (result, server) = tokio::join!(call, async {
        let mut q = m.accept(true).await?;
        let ClientFrame::Query {
            query: QueryRequest::ListBoundWorkspaces,
            ..
        } = read(&mut q).await?
        else {
            return Err("expected ListBoundWorkspaces".into());
        };
        drop(q);
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });
    server?;
    assert_eq!(result, Err(unavailable()));
    Ok(())
}

#[test]
fn d75_modal_guard_raii_nested_and_early_return_restores_zero() {
    let tx = Arc::new(tokio::sync::watch::channel(0usize).0);
    let mut rx = tx.subscribe();
    assert_eq!(*rx.borrow_and_update(), 0);

    let g1 = native::ModalGuard::enter_on(Arc::clone(&tx));
    assert_eq!(*rx.borrow_and_update(), 1);
    let g2 = native::ModalGuard::enter_on(Arc::clone(&tx));
    assert_eq!(*rx.borrow_and_update(), 2);
    drop(g2);
    assert_eq!(*rx.borrow_and_update(), 1);
    drop(g1);
    assert_eq!(*rx.borrow_and_update(), 0);

    fn early_abort(
        tx: &Arc<tokio::sync::watch::Sender<usize>>,
        rx: &mut tokio::sync::watch::Receiver<usize>,
    ) -> std::result::Result<(), &'static str> {
        let _guard = native::ModalGuard::enter_on(Arc::clone(tx));
        assert_eq!(*rx.borrow_and_update(), 1);
        Err("aborted")
    }
    assert_eq!(early_abort(&tx, &mut rx), Err("aborted"));
    assert_eq!(*rx.borrow_and_update(), 0);

    let mut global_rx = native::modal_depth();
    let before = *global_rx.borrow_and_update();
    let global_guard = native::enter_modal();
    assert_eq!(*global_rx.borrow_and_update(), before + 1);
    drop(global_guard);
    assert_eq!(*global_rx.borrow_and_update(), before);
}

#[tokio::test]
async fn d75_wait_receipt_pauses_during_modal_then_succeeds_or_times_out() -> Test {
    let limit = Duration::from_millis(120);

    // (a) Active modal held 300ms (> 120ms limit) pauses timer; post-modal receipt succeeds.
    let resume_succeeds = async {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let (receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        let guard = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
        let started = Instant::now();
        let driver = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(guard);
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = receipt_tx.send(true).await;
        });
        let ok =
            streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit).await;
        let elapsed = started.elapsed();
        driver.await?;
        assert!(ok, "receipt arriving within post-modal limit must succeed");
        assert!(
            elapsed >= Duration::from_millis(280),
            "timer must remain paused during 300ms modal, got {elapsed:?}"
        );
        Test::Ok(())
    };

    // (b) Active modal held 300ms (> 120ms limit) then dropped without receipt times out after limit.
    let resume_times_out = async {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let (_receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        let guard = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
        let started = Instant::now();
        let driver = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(guard);
        });
        let ok =
            streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit).await;
        let elapsed = started.elapsed();
        driver.await?;
        assert!(!ok, "missing receipt must time out after modal closes");
        assert!(
            elapsed >= Duration::from_millis(390),
            "timeout must wait for 300ms modal plus 120ms post-modal limit, got {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "timeout must not stall after modal closes, got {elapsed:?}"
        );
        Test::Ok(())
    };

    // (c) Repeated modal entries (0 -> 1 -> 0 -> 1 -> 0) pause cleanly each time.
    let repeated_modals = async {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let (receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        let driver = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let g1 = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
            tokio::time::sleep(Duration::from_millis(180)).await;
            drop(g1);
            tokio::time::sleep(Duration::from_millis(40)).await;
            let g2 = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
            tokio::time::sleep(Duration::from_millis(180)).await;
            drop(g2);
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = receipt_tx.send(true).await;
        });
        let ok =
            streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit).await;
        driver.await?;
        assert!(ok, "repeated modal entries must pause timer cleanly");
        Test::Ok(())
    };

    // (d) Immediate receipt while modal depth > 0 completes without waiting for modal dismissal.
    let immediate_during_modal = async {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let _guard = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
        let (receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        receipt_tx
            .send(true)
            .await
            .map_err(|_| "send immediate receipt")?;
        let ok = timeout(
            Duration::from_millis(100),
            streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit),
        )
        .await?;
        assert!(ok);
        Test::Ok(())
    };

    let (a, b, c, d) = tokio::join!(
        resume_succeeds,
        resume_times_out,
        repeated_modals,
        immediate_during_modal
    );
    a?;
    b?;
    c?;
    d?;
    Ok(())
}

#[tokio::test]
async fn d75_wait_receipt_modal_pause_interrupts_immediately_on_peer_document_and_cancel() -> Test {
    let limit = Duration::from_millis(120);
    let interrupt_budget = Duration::from_millis(250);

    // 1. peer.ended() interrupts immediately while modal depth > 0.
    {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let _guard = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
        let (_receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        let peer = Arc::new(Peer::new(
            PathBuf::new(),
            0,
            zeroize::Zeroizing::new([0; 32]),
        ));
        let ender = Arc::clone(&peer);
        let trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            ender.end(wire::End::Lost);
        });
        let interrupted = timeout(interrupt_budget, async {
            tokio::select! {
                biased;
                end = peer.ended() => Some(end),
                _ = streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit) => None,
            }
        })
        .await?;
        trigger.await?;
        assert_eq!(interrupted, Some(wire::End::Lost));
    }

    // 2. document.changed() interrupts immediately while modal depth > 0.
    {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let _guard = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
        let (_receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        let streams = Arc::new(streams::Streams::default());
        let mut document = streams
            .document(streams.page())
            .map_err(|e| format!("{e:?}"))?;
        let nav = Arc::clone(&streams);
        let trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            nav.navigate();
        });
        let interrupted = timeout(interrupt_budget, async {
            tokio::select! {
                biased;
                res = document.changed() => res.is_ok(),
                _ = streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit) => false,
            }
        })
        .await?;
        trigger.await?;
        assert!(interrupted);
    }

    // 3. cancel signal interrupts immediately while modal depth > 0.
    {
        let modal_tx = Arc::new(tokio::sync::watch::channel(0usize).0);
        let mut modal_rx = modal_tx.subscribe();
        let _guard = native::ModalGuard::enter_on(Arc::clone(&modal_tx));
        let (_receipt_tx, mut receipt_rx) = tokio::sync::mpsc::channel(1);
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = cancel_tx.send(());
        });
        let interrupted = timeout(interrupt_budget, async {
            tokio::select! {
                biased;
                res = cancel_rx => res.is_ok(),
                _ = streams::wait_receipt_with_modal_pause(&mut receipt_rx, &mut modal_rx, limit) => false,
            }
        })
        .await?;
        trigger.await?;
        assert!(interrupted);
    }

    Ok(())
}

#[test]
fn d75_resolve_tool_approval_reply_budget_is_15s() {
    let frame = ClientFrame::Command {
        request_id: RequestId::new("req-d75-approval"),
        command: CommandRequest::ResolveToolApproval {
            session_id: SessionId::new("s-d75"),
            approval_id: ToolApprovalId::new("ap-d75"),
            resolution: ToolApprovalResolution::ApprovedOnce,
            note: None,
            host_approval_receipt_id: None,
        },
    };
    assert_eq!(bridge::reply_budget(&frame), Duration::from_secs(15));
    assert!(!bridge::execution(&frame));
}

#[test]
fn inv_v415_sec2_04_main_window_denies_webview_downloads() -> Test {
    let config: tauri::Config = serde_json::from_str(include_str!("../../tauri.conf.json"))?;
    assert_eq!(config.app.windows.len(), 1);
    let main = &config.app.windows[0];
    assert_eq!(main.label, "main");
    assert!(!main.create);
    let setup = include_str!("../main.rs")
        .split_once("app.manage(state);")
        .ok_or("missing state")?
        .1;
    assert!(setup.contains("WebviewWindowBuilder::from_config"));
    assert!(setup.contains(".on_download(|_, _| false)"));
    Ok(())
}

#[test]
fn inv_v415_sec2_05_large_markdown_is_atomic_and_private() -> Test {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let dest = dir.path().canonicalize()?.join("lecture.md");
    let text = "## Lecture\n\n".repeat(16 * 1024);
    let len =
        invoke::write_artifact_atomic_0600(&dest, text.as_bytes()).map_err(|_| "export failed")?;
    assert_eq!(len.get(), text.len() as u64);
    assert_eq!(
        Sha256::digest(std::fs::read(&dest)?),
        Sha256::digest(text.as_bytes())
    );
    assert_eq!(
        std::fs::metadata(&dest)?.permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}
