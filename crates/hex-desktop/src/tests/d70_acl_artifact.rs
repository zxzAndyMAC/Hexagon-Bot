//! D70 Desktop 43/43 ACL mechanical gate & `hex-artifact://` WKWebView sandbox preview tests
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
    assert_eq!(invoke_set.len(), 43);
    assert_eq!(toml_set.len(), 43);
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
