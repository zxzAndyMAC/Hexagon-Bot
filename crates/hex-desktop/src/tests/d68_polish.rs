//! D68 Demo v3.7.4 desktop polish regression tests (`INV-D68-01`, `INV-D68-03`, `INV-D68-04`).
use super::*;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> std::io::Result<Self> {
        let dir = PathBuf::from(format!(
            "/private/tmp/hx-d68-{tag}-{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn v3_reply_allows_file_link_excerpt_and_blocks_real_secrets() {
    let session = SessionId::new("sess-d68");
    let make_ref = |author: &str, excerpt: &str| ReplyReference {
        target_session_id: session.clone(),
        target_seq: 1.into(),
        author_display: author.into(),
        excerpt: excerpt.into(),
    };

    assert!(v3::reply(
        &session,
        &make_ref(
            "Hexagon",
            "Plan: [implementation_plan.md](file:///tmp/example/.gemini/antigravity/implementation_plan.md)",
        ),
    ));
    assert!(v3::reply(
        &session,
        &make_ref("User", "[my%20plan.md](file:///tmp/a%2fb%5cc%25d.md)"),
    ));

    // Real secrets remain fail-closed in excerpt.
    for secret in [
        "key sk-live1234567890",
        "token ghp_abcdef1234567890",
        "Authorization: Bearer abc123",
        "Bearer synthetic-token",
        "-----BEGIN PRIVATE KEY-----",
        "api_key=synthetic",
        "password=synthetic",
        "secret=synthetic",
        "token=synthetic",
    ] {
        assert!(
            !v3::reply(&session, &make_ref("Hexagon", secret)),
            "v3::reply must reject secret excerpt: {secret}"
        );
    }

    // Author display keeps strict non_secret (blocks file:).
    assert!(!v3::reply(&session, &make_ref("file:///tmp/evil", "hello"),));
}

#[test]
fn workspace_non_secret_vs_non_secret_text_boundary() {
    for prose_uri in [
        "see file:///tmp/implementation_plan.md",
        "encoded %2f path",
        "encoded %5c path",
        "encoded %25 percent",
    ] {
        assert!(
            !workspace::non_secret(prose_uri),
            "workspace::non_secret must still reject `{prose_uri}`"
        );
        assert!(
            workspace::non_secret_text(prose_uri),
            "workspace::non_secret_text must allow `{prose_uri}`"
        );
    }

    for secret in [
        "sk-1234567890",
        "ghp_1234567890",
        "github_pat_123456",
        "xoxb-123456",
        "xoxp-123456",
        "Bearer token-value",
        "Authorization: Basic abc",
        "api_key=1",
        "api-key: 1",
        "api key 1",
        "apikey=1",
        "token=1",
        "password=1",
        "secret=1",
        "-----BEGIN RSA PRIVATE KEY-----",
    ] {
        assert!(
            !workspace::non_secret(secret),
            "non_secret allowed {secret}"
        );
        assert!(
            !workspace::non_secret_text(secret),
            "non_secret_text allowed {secret}"
        );
    }
}

#[test]
fn local_preview_reads_valid_files_and_file_urls() -> Test {
    let dir = TempDirGuard::new("ok")?;
    let plan = dir.path().join("implementation_plan.md");
    let body = "# Plan\nSee [spec](file:///tmp/example/spec.md) for details.\n";
    std::fs::write(&plan, body)?;

    let read_ok = |p: &str| {
        local_preview::read_local_preview_file(dir.path(), p).map_err(|e| format!("{e:?}"))
    };

    let res = read_ok(plan.to_str().ok_or("utf8")?)?;
    assert_eq!(res.file_name, "implementation_plan.md");
    assert_eq!(res.display_path, plan.to_string_lossy());
    assert_eq!(res.content_utf8, body);
    assert_eq!(res.byte_len.get(), body.len() as u64);

    // Percent-encoded file:// URL and file://localhost URL with #L12 fragment.
    let spaced = dir.path().join("my plan.md");
    std::fs::write(&spaced, "spaced content")?;
    let encoded_url = format!("file://{}/my%20plan.md#L12", dir.path().display());
    let res2 = read_ok(&encoded_url)?;
    assert_eq!(res2.file_name, "my plan.md");
    assert_eq!(res2.content_utf8, "spaced content");

    let localhost_url = format!("file://localhost{}/my%20plan.md", dir.path().display());
    let res3 = read_ok(&localhost_url)?;
    assert_eq!(res3.content_utf8, "spaced content");

    // macOS /tmp -> /private/tmp canonical parent resolution works.
    if let Some(rel_under_tmp) = plan.to_str().and_then(|s| s.strip_prefix("/private")) {
        let res4 = read_ok(rel_under_tmp)?;
        assert_eq!(res4.content_utf8, body);
        assert!(res4.display_path.starts_with("/private/tmp/"));
    }

    // Exact 512 KiB boundary is accepted.
    let exact = dir.path().join("exact.txt");
    let max_text = "a".repeat(local_preview::MAX_PREVIEW_BYTES);
    std::fs::write(&exact, &max_text)?;
    let res5 = read_ok(exact.to_str().ok_or("utf8")?)?;
    assert_eq!(res5.byte_len.get(), local_preview::MAX_PREVIEW_BYTES as u64);
    Ok(())
}

#[test]
fn local_preview_maps_missing_file_to_not_found() -> Test {
    let dir = TempDirGuard::new("nf")?;
    let missing = dir.path().join("does_not_exist.md");
    let err = local_preview::read_local_preview_file(dir.path(), missing.to_str().ok_or("utf8")?)
        .err()
        .ok_or("expected NotFound")?;
    assert_eq!(err.code, ErrorCode::NotFound);

    let missing_dir = dir.path().join("no_such_dir/plan.md");
    let err2 =
        local_preview::read_local_preview_file(dir.path(), missing_dir.to_str().ok_or("utf8")?)
            .err()
            .ok_or("expected NotFound for missing parent")?;
    assert_eq!(err2.code, ErrorCode::NotFound);
    Ok(())
}

#[test]
fn local_preview_enforces_all_security_redlines() -> Test {
    let dir = TempDirGuard::new("sec")?;
    let real = dir.path().join("real.md");
    std::fs::write(&real, "# Real doc")?;

    let outside = TempDirGuard::new("outside")?;
    for rel in [
        "note.md",
        ".gemini/antigravity/implementation_plan.md",
        "Library/plan.md",
        ".config/doc.md",
    ] {
        let file = outside.path().join(rel);
        std::fs::create_dir_all(file.parent().ok_or("parent")?)?;
        std::fs::write(&file, "private")?;
        assert!(
            local_preview::read_local_preview_file(dir.path(), file.to_str().ok_or("utf8")?)
                .is_err()
        );
    }

    // 1. Symlink file rejected (O_NOFOLLOW).
    let link = dir.path().join("link.md");
    symlink(&real, &link)?;
    assert!(
        local_preview::read_local_preview_file(dir.path(), link.to_str().ok_or("utf8")?).is_err()
    );

    // 2. Executable file rejected (mode & 0o111 != 0).
    let exec_md = dir.path().join("exec.md");
    std::fs::write(&exec_md, "# Exec")?;
    std::fs::set_permissions(&exec_md, std::fs::Permissions::from_mode(0o755))?;
    assert!(
        local_preview::read_local_preview_file(dir.path(), exec_md.to_str().ok_or("utf8")?)
            .is_err()
    );

    // 3. Directory masquerading as .md rejected.
    let dir_md = dir.path().join("folder.md");
    std::fs::create_dir(&dir_md)?;
    assert!(
        local_preview::read_local_preview_file(dir.path(), dir_md.to_str().ok_or("utf8")?).is_err()
    );

    // 4. Disallowed extensions (.sh, .app, .command, .pkg, .dmg, no ext) rejected.
    for name in [
        "run.sh",
        "Bundle.app",
        "go.command",
        "a.pkg",
        "b.dmg",
        "README",
    ] {
        let p = dir.path().join(name);
        std::fs::write(&p, "echo hi")?;
        assert!(
            local_preview::read_local_preview_file(dir.path(), p.to_str().ok_or("utf8")?).is_err(),
            "disallowed extension must fail: {name}"
        );
    }

    // 5. Sensitive credential paths & filenames rejected (even with allowed extension).
    for rel in [
        ".env",
        ".env.local",
        ".env.txt",
        ".ssh/id_rsa",
        ".ssh/note.md",
        ".aws/credentials",
        ".gnupg/info.txt",
        ".kube/config.yaml",
        ".docker/config.json",
        "Keychains/info.txt",
        "Cookies/data.txt",
        ".npmrc",
        ".netrc",
        ".pypirc",
        ".git-credentials",
        "auth.json",
        "credentials.json",
        "id_rsa.txt",
        "id_ed25519.txt",
        "secret.pem",
        "server.key",
        "bundle.p12",
        "cert.pfx",
        "vault.kdbx",
        "wallet.json",
    ] {
        let p = dir.path().join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&p, "safe-looking text")?;
        assert!(
            local_preview::read_local_preview_file(dir.path(), p.to_str().ok_or("utf8")?).is_err(),
            "sensitive path must fail: {rel}"
        );
    }

    // 6. Symlinked parent directory resolving into blacklisted `.ssh` is rejected.
    let alias_dir = dir.path().join("safe_alias");
    symlink(dir.path().join(".ssh"), &alias_dir)?;
    let via_alias = alias_dir.join("note.md");
    assert!(
        local_preview::read_local_preview_file(dir.path(), via_alias.to_str().ok_or("utf8")?)
            .is_err()
    );

    // 7. Oversized (> 512 KiB) rejected with ValidationFailed.
    let big = dir.path().join("big.md");
    std::fs::write(&big, "a".repeat(local_preview::MAX_PREVIEW_BYTES + 1))?;
    let big_err = local_preview::read_local_preview_file(dir.path(), big.to_str().ok_or("utf8")?)
        .err()
        .ok_or("expected oversized error")?;
    assert_eq!(big_err.code, ErrorCode::ValidationFailed);

    // 8. Invalid UTF-8 rejected with ValidationFailed.
    let bad_utf8 = dir.path().join("bad.txt");
    std::fs::write(&bad_utf8, [0xff_u8, 0xfe, 0xfd])?;
    let utf8_err =
        local_preview::read_local_preview_file(dir.path(), bad_utf8.to_str().ok_or("utf8")?)
            .err()
            .ok_or("expected utf8 error")?;
    assert_eq!(utf8_err.code, ErrorCode::ValidationFailed);

    // 9. Secret content inside .md rejected with SecretRedactionBlocked.
    for (idx, content) in [
        "token: sk-secret1234567890",
        "header: Bearer live_secret",
        "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
    ]
    .iter()
    .enumerate()
    {
        let p = dir.path().join(format!("leak_{idx}.md"));
        std::fs::write(&p, content)?;
        let err = local_preview::read_local_preview_file(dir.path(), p.to_str().ok_or("utf8")?)
            .err()
            .ok_or("expected secret rejection")?;
        assert_eq!(err.code, ErrorCode::SecretRedactionBlocked);
    }

    // 10. Traversal, relative path, remote file:// authority, NUL/control bytes rejected.
    let bad_inputs = [
        format!("{}/../real.md", dir.path().display()),
        format!("file://{}/%2e%2e/real.md", dir.path().display()),
        "relative/plan.md".to_owned(),
        format!("file://evil.com{}/real.md", dir.path().display()),
        format!("file://{}/real.md%00.txt", dir.path().display()),
        format!("{}/real.md\0", dir.path().display()),
        format!("{}/real\n.md", dir.path().display()),
        "https://example.com/plan.md".to_owned(),
    ];
    for input in &bad_inputs {
        assert!(
            local_preview::read_local_preview_file(dir.path(), input).is_err(),
            "malformed input must fail: {input:?}"
        );
    }
    Ok(())
}

#[test]
fn desktop_capabilities_and_permissions_include_d68_entries() -> Test {
    let cap: serde_json::Value =
        serde_json::from_str(include_str!("../../capabilities/default.json"))?;
    let perms = cap
        .get("permissions")
        .and_then(serde_json::Value::as_array)
        .ok_or("permissions array")?;
    assert!(
        perms
            .iter()
            .any(|v| v.as_str() == Some("core:window:allow-internal-toggle-maximize"))
    );
    assert!(
        perms
            .iter()
            .any(|v| v.as_str() == Some("core:window:allow-start-dragging"))
    );

    let toml = include_str!("../../permissions/desktop.toml");
    assert!(toml.contains("\"hex_read_local_preview_file\""));

    let parsed: invoke::ReadLocalPreviewFileArgs =
        serde_json::from_str(r#"{"path":"/private/tmp/plan.md"}"#)?;
    assert_eq!(parsed.path, "/private/tmp/plan.md");
    assert!(
        serde_json::from_str::<invoke::ReadLocalPreviewFileArgs>(
            r#"{"path":"/private/tmp/plan.md","extra":true}"#
        )
        .is_err()
    );
    Ok(())
}
