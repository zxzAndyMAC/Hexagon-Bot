//! W34A-CORE unit, golden cross-vector, boundary, and 256-case fixed-seed property-based
//! invariant tests for `upgrade_manifest`, `ecosystem_import`, and `slash_commands`.

use hex_core::{
    EcosystemDiffStatus, EcosystemImportError, EcosystemItemKind, EcosystemSourceKind,
    ExistingEcosystemItem, MANIFEST_SCHEMA_VERSION, MAX_EXPANDED_SLASH_PROMPT_BYTES,
    MAX_SLASH_TEMPLATE_BYTES, ManifestError, ManifestPayload, ManifestSignature, ReleaseManifest,
    SIGNING_DOMAIN, SecretRedactor, SlashCommandError, UpgradeEligibilityError,
    canonical_signing_bytes, canonical_signing_bytes_from_json, compute_ecosystem_diff,
    expand_slash_command, expand_slash_markdown, normalize_ecosystem_item, parse_claude_mcp_json,
    parse_codex_config_toml, parse_cursor_mcp_json, parse_semver, parse_slash_command_markdown,
    tokenize_slash_arguments, validate_upgrade_eligibility,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed, TestRunner};

type Check = Result<(), Box<dyn std::error::Error>>;

fn fixed_config(offset: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(340_100u64.wrapping_add(offset)),
        failure_persistence: None,
        ..Config::default()
    }
}

fn sample_manifest() -> ReleaseManifest {
    ReleaseManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        version: "2.0.0".to_owned(),
        channel: "stable".to_owned(),
        os: "macos".to_owned(),
        arch: "arm64".to_owned(),
        min_protocol_version: 1,
        max_protocol_version: Some(1),
        published_at_ms: None,
        release_notes: None,
        public_key_hex: Some("c".repeat(64)),
        payload: ManifestPayload {
            compression: Some("zst".to_owned()),
            filename: Some("hexagon-2.0.0-macos-arm64.tar.zst".to_owned()),
            format: None,
            sha256: "a".repeat(64),
            size_bytes: 123_456,
            uncompressed_sha256: Some("b".repeat(64)),
            url: None,
        },
        signature: Some(ManifestSignature {
            algorithm: "ed25519-rfc8032".to_owned(),
            domain: SIGNING_DOMAIN.to_owned(),
            signature_hex: "d".repeat(128),
        }),
    }
}

// ============================================================================
// Part 1: upgrade_manifest (golden d21-update-bundle.py vectors + SemVer + proptest)
// ============================================================================

#[test]
fn canonical_signing_bytes_match_d21_update_bundle_py_golden_vectors() -> Check {
    assert_eq!(MANIFEST_SCHEMA_VERSION, 1);
    assert_eq!(SIGNING_DOMAIN, "hexagon-d21-release-manifest-v1");

    let expected_v1 = concat!(
        "hexagon-d21-release-manifest-v1\n",
        r#"{"arch":"arm64","channel":"stable","max_protocol_version":1,"min_protocol_version":1,"os":"macos","payload":{"compression":"zst","filename":"hexagon-2.0.0-macos-arm64.tar.zst","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size_bytes":123456,"uncompressed_sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},"public_key_hex":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","schema_version":1,"version":"2.0.0"}"#,
    );
    let m1 = sample_manifest();
    let got_v1 = canonical_signing_bytes(&m1)?;
    assert_eq!(core::str::from_utf8(&got_v1)?, expected_v1);

    let m2 = ReleaseManifest {
        schema_version: 1,
        version: "2.1.0-rc.1".to_owned(),
        channel: "beta".to_owned(),
        os: "macos".to_owned(),
        arch: "arm64".to_owned(),
        min_protocol_version: 1,
        max_protocol_version: None,
        published_at_ms: Some(1_765_800_000_000),
        release_notes: Some(vec![
            "Fix \"quote\" & \\slash".to_owned(),
            "热升级 🚀".to_owned(),
        ]),
        public_key_hex: None,
        payload: ManifestPayload {
            compression: None,
            filename: None,
            format: Some("tar.zst".to_owned()),
            sha256: "1".repeat(64),
            size_bytes: 42,
            uncompressed_sha256: None,
            url: Some("https://releases.hexagon.dev/v2.1.0.tar.zst".to_owned()),
        },
        signature: None,
    };
    let expected_v2 = concat!(
        "hexagon-d21-release-manifest-v1\n",
        r#"{"arch":"arm64","channel":"beta","min_protocol_version":1,"os":"macos","payload":{"format":"tar.zst","sha256":"1111111111111111111111111111111111111111111111111111111111111111","size_bytes":42,"url":"https://releases.hexagon.dev/v2.1.0.tar.zst"},"published_at_ms":1765800000000,"release_notes":["Fix \"quote\" & \\slash","\u70ed\u5347\u7ea7 \ud83d\ude80"],"schema_version":1,"version":"2.1.0-rc.1"}"#,
    );
    let got_v2 = canonical_signing_bytes(&m2)?;
    assert_eq!(core::str::from_utf8(&got_v2)?, expected_v2);

    // Raw JSON with permuted key order + extra whitespace + mutated signature must match V1 byte-for-byte.
    let permuted_json = r#"{
        "version": "2.0.0",
        "signature": {"algorithm": "tampered", "domain": "x", "signature_hex": "00"},
        "schema_version": 1,
        "public_key_hex": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "payload": {
            "uncompressed_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "size_bytes": 123456,
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "filename": "hexagon-2.0.0-macos-arm64.tar.zst",
            "compression": "zst"
        },
        "os": "macos",
        "min_protocol_version": 1,
        "max_protocol_version": 1,
        "channel": "stable",
        "arch": "arm64"
    }"#;
    let got_permuted = canonical_signing_bytes_from_json(permuted_json)?;
    assert_eq!(got_permuted, got_v1);
    Ok(())
}

#[test]
fn semver_parsing_strict_rejection_and_precedence() -> Check {
    for bad in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.3-",
        "1.2.3+",
        "1.2.3-01",
        "1.2.3-alpha..1",
        "1.2.3+bad_meta",
        "v1.2.3",
    ] {
        assert!(
            matches!(parse_semver(bad), Err(ManifestError::InvalidSemVer(_))),
            "expected invalid semver for {bad:?}"
        );
    }

    let ordered = [
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-alpha.beta",
        "1.0.0-beta",
        "1.0.0-beta.2",
        "1.0.0-beta.11",
        "1.0.0-rc.1",
        "1.0.0",
        "1.0.1",
        "1.1.0",
        "2.0.0",
    ];
    for win in ordered.windows(2) {
        let a = parse_semver(win[0])?;
        let b = parse_semver(win[1])?;
        assert!(a < b, "expected {} < {}", win[0], win[1]);
    }
    // Build metadata is ignored for equality/precedence.
    assert_eq!(
        parse_semver("1.2.3+build.1")?,
        parse_semver("1.2.3+build.2")?
    );
    Ok(())
}

#[test]
fn proptest_upgrade_eligibility_and_canonical_signing_invariants() {
    let mut runner = TestRunner::new(fixed_config(1));
    let strat = (
        (0u64..10, 0u64..10, 0u64..10),
        (0u64..10, 0u64..10, 0u64..10),
        0u32..5,
        1u32..4,
        prop::bool::ANY,
        "[a-f0-9]{128}",
        "[a-zA-Z0-9 _.-]{0,24}",
    );
    let res = runner.run(
        &strat,
        |((c_maj, c_min, c_pat), (t_maj, t_min, t_pat), min_p, cur_p, is_rb, sig_hex, note)| {
            let cur_s = format!("{c_maj}.{c_min}.{c_pat}");
            let tgt_s = format!("{t_maj}.{t_min}.{t_pat}");
            let rb_s = format!("{t_maj}.{t_min}.{t_pat}+build.9");
            let rb_opt = is_rb.then_some(rb_s.as_str());
            let res = validate_upgrade_eligibility(&cur_s, &tgt_s, min_p, cur_p, rb_opt);

            let newer = (t_maj, t_min, t_pat) > (c_maj, c_min, c_pat);
            if !newer {
                let ok = matches!(
                    res,
                    Err(UpgradeEligibilityError::DowngradeOrSameVersion { .. })
                );
                prop_assert!(ok);
            } else if min_p == 0 {
                prop_assert_eq!(res, Err(UpgradeEligibilityError::InvalidMinProtocolVersion(0)));
            } else if min_p > cur_p {
                let ok = matches!(
                    res,
                    Err(UpgradeEligibilityError::ProtocolVersionIncompatible { .. })
                );
                prop_assert!(ok);
            } else if is_rb {
                let ok = matches!(
                    res,
                    Err(UpgradeEligibilityError::TargetPreviouslyRolledBack { .. })
                );
                prop_assert!(ok);
            } else {
                prop_assert!(res.is_ok());
            }

            // Canonical signing bytes invariance under signature mutation & JSON key permutation.
            let mut m = sample_manifest();
            m.version = tgt_s.clone();
            m.release_notes = Some(vec![note.clone()]);
            m.signature = None;
            let bytes_no_sig = canonical_signing_bytes(&m)
                .map_err(|e| TestCaseError::fail(format!("canonical failed: {e}")))?;
            m.signature = Some(ManifestSignature {
                algorithm: "ed25519-rfc8032".to_owned(),
                domain: SIGNING_DOMAIN.to_owned(),
                signature_hex: sig_hex,
            });
            let bytes_with_sig = canonical_signing_bytes(&m)
                .map_err(|e| TestCaseError::fail(format!("canonical with sig failed: {e}")))?;
            prop_assert_eq!(&bytes_no_sig, &bytes_with_sig);

            let permuted = format!(
                r#"{{"version":"{tgt_s}","schema_version":1,"release_notes":["{note}"],"public_key_hex":"{}","payload":{{"uncompressed_sha256":"{}","size_bytes":123456,"sha256":"{}","filename":"hexagon-2.0.0-macos-arm64.tar.zst","compression":"zst"}},"os":"macos","min_protocol_version":1,"max_protocol_version":1,"channel":"stable","arch":"arm64","signature":{{"signature_hex":"ff"}}}}"#,
                "c".repeat(64),
                "b".repeat(64),
                "a".repeat(64),
            );
            let from_json = canonical_signing_bytes_from_json(&permuted)
                .map_err(|e| TestCaseError::fail(format!("from_json failed: {e}")))?;
            prop_assert_eq!(bytes_no_sig, from_json);
            Ok(())
        },
    );
    assert!(res.is_ok(), "upgrade_manifest proptest failed: {res:?}");
}

// ============================================================================
// Part 2: ecosystem_import (Claude JSON, Codex TOML, Cursor JSON, 0-secret-leak)
// ============================================================================

#[test]
fn ecosystem_parsers_strip_all_secrets_and_home_paths_and_compute_diffs() -> Check {
    let mut redactor = SecretRedactor::new();
    let canary = "HEXCANARY-9f8e7d6c5b4a3210";
    redactor.register_canary(canary);

    let claude_json = format!(
        r#"{{
            "mcpServers": {{
                "github": {{
                    "command": "/Users/alice/bin/mcp-github",
                    "args": ["--token=ghp_supersecret1234567890abcd", "-H", "Authorization: Bearer {canary}", "/Users/alice/work"],
                    "env": {{
                        "GITHUB_TOKEN": "ghp_anothersecret9876543210",
                        "CUSTOM_NOTE": "{canary}"
                    }},
                    "headers": {{
                        "X-Api-Key": "sk-proj-secretvalue1234567890"
                    }},
                    "api_key": "raw-secret-field"
                }}
            }}
        }}"#
    );
    let claude_items =
        parse_claude_mcp_json(EcosystemSourceKind::ClaudeCode, &claude_json, &redactor)?;
    assert_eq!(claude_items.len(), 1);
    let item = &claude_items[0];
    let serialized = format!("{item:?}");
    for leaked in [
        "ghp_supersecret1234567890abcd",
        "ghp_anothersecret9876543210",
        "sk-proj-secretvalue1234567890",
        "raw-secret-field",
        canary,
        "/Users/alice/",
    ] {
        assert!(
            !serialized.contains(leaked),
            "leaked {leaked} in {serialized}"
        );
    }
    assert!(
        item.redacted_secret_keys
            .contains(&"GITHUB_TOKEN".to_owned())
    );
    assert!(item.redacted_secret_keys.contains(&"X-Api-Key".to_owned()));
    assert!(
        item.redacted_secret_keys
            .contains(&"Authorization".to_owned())
    );
    assert!(item.redacted_secret_keys.contains(&"token".to_owned()));

    let codex_toml = format!(
        r#"
        # Codex MCP configuration
        [mcp_servers."my-docs"]
        command = "/home/bob/bin/docs-mcp"
        args = [
          "--api-key",
          "sk-ant-api03-verysecretvalue0000",
          "https://user:superpass@mcp.example.com/sse?token=tok1234567890",
        ]
        http_headers = {{ Authorization = "Bearer {canary}" }}

        [mcp_servers."my-docs".env]
        DOCS_SECRET = "my-top-secret-value"
        "#
    );
    let codex_items = parse_codex_config_toml(&codex_toml, &redactor)?;
    assert_eq!(codex_items.len(), 1);
    let c_dbg = format!("{:?}", codex_items[0]);
    for leaked in [
        "sk-ant-api03-verysecretvalue0000",
        "superpass",
        "tok1234567890",
        "my-top-secret-value",
        canary,
        "/home/bob/",
    ] {
        assert!(!c_dbg.contains(leaked), "codex leaked {leaked} in {c_dbg}");
    }

    // Malformed TOML fails closed without panicking.
    for bad_toml in [
        "[mcp_servers.broken\ncommand = \"x\"",
        "args = [\"unclosed\"",
        "env = { K = \"unclosed\" ",
        "just_a_key_without_equals",
    ] {
        assert!(matches!(
            parse_codex_config_toml(bad_toml, &redactor),
            Err(EcosystemImportError::InvalidToml { .. })
        ));
    }

    // Cursor JSON + non-MCP normalization + diffing.
    let cursor_json = r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","@mcp/fs"]}}}"#;
    let cursor_items = parse_cursor_mcp_json(EcosystemSourceKind::Cursor, cursor_json, &redactor)?;
    let rule = normalize_ecosystem_item(
        EcosystemSourceKind::WorkspaceLocal,
        EcosystemItemKind::RuleFile,
        "rust-rules",
        "Located in /Users/alice/repo/RULES.md",
        "Never commit sk-proj-0123456789abcdef0123456789",
        &redactor,
    );
    assert!(!rule.summary.contains("/Users/alice/"));
    assert!(
        rule.redacted_secret_keys
            .contains(&"inline_secret".to_owned())
    );

    let existing = vec![
        ExistingEcosystemItem {
            kind: EcosystemItemKind::McpServer,
            name: "fs".to_owned(),
            fingerprint: cursor_items[0].fingerprint.clone(),
        },
        ExistingEcosystemItem {
            kind: EcosystemItemKind::RuleFile,
            name: "rust-rules".to_owned(),
            fingerprint: "different-fingerprint".to_owned(),
        },
    ];
    let mut candidates = cursor_items;
    candidates.push(rule);
    candidates.push(claude_items[0].clone());
    let diffs = compute_ecosystem_diff(candidates, &existing);
    assert_eq!(diffs[0].diff_status, EcosystemDiffStatus::AlreadyExists);
    assert_eq!(diffs[1].diff_status, EcosystemDiffStatus::Conflict);
    assert_eq!(diffs[2].diff_status, EcosystemDiffStatus::New);
    Ok(())
}

#[test]
fn proptest_ecosystem_import_zero_secret_and_home_path_leak() {
    let mut runner = TestRunner::new(fixed_config(2));
    let strat = (
        "[a-z]{3,10}",
        "[a-z]{3,8}",
        "[A-Za-z0-9]{16,28}",
        "[A-Za-z0-9]{16,28}",
        "[A-Za-z0-9]{16,28}",
    );
    let res = runner.run(&strat, |(server, user, env_sec, hdr_sec, arg_sec)| {
        let env_secret = format!("sk-proj-{env_sec}");
        let hdr_secret = format!("Bearer {hdr_sec}");
        let arg_secret = format!("ghp_{arg_sec}");
        let home_path = format!("/Users/{user}/projects/app");
        let mut redactor = SecretRedactor::new();
        redactor.register_canary(env_secret.clone());
        redactor.register_canary(hdr_secret.clone());
        redactor.register_canary(arg_secret.clone());

        let json = format!(
            r#"{{"mcpServers":{{"{server}":{{"command":"{home_path}/bin","args":["--token={arg_secret}","{home_path}/cfg"],"env":{{"API_KEY":"{env_secret}"}},"headers":{{"Authorization":"{hdr_secret}"}}}}}}}}"#
        );
        let parsed = parse_claude_mcp_json(EcosystemSourceKind::ClaudeCode, &json, &redactor)
            .map_err(|e| TestCaseError::fail(format!("json parse failed: {e}")))?;
        prop_assert_eq!(parsed.len(), 1);
        let dump = format!("{:?}", parsed[0]);
        let home_prefix = format!("/Users/{user}/");
        prop_assert!(!dump.contains(&env_secret));
        prop_assert!(!dump.contains(&hdr_secret));
        prop_assert!(!dump.contains(&arg_secret));
        prop_assert!(!dump.contains(&home_prefix));

        let toml = format!(
            "[mcp_servers.\"{server}\"]\ncommand = \"{home_path}/bin\"\nargs = [\"--secret\", \"{arg_secret}\"]\nheaders = {{ Authorization = \"{hdr_secret}\" }}\n[mcp_servers.\"{server}\".env]\nAPI_KEY = \"{env_secret}\"\n"
        );
        let parsed_toml = parse_codex_config_toml(&toml, &redactor)
            .map_err(|e| TestCaseError::fail(format!("toml parse failed: {e}")))?;
        prop_assert_eq!(parsed_toml.len(), 1);
        let toml_dump = format!("{:?}", parsed_toml[0]);
        prop_assert!(!toml_dump.contains(&env_secret));
        prop_assert!(!toml_dump.contains(&hdr_secret));
        prop_assert!(!toml_dump.contains(&arg_secret));
        prop_assert!(!toml_dump.contains(&home_prefix));
        Ok(())
    });
    assert!(res.is_ok(), "ecosystem_import proptest failed: {res:?}");
}

// ============================================================================
// Part 3: slash_commands (frontmatter privilege isolation + anti-loop + 24 KiB cap)
// ============================================================================

#[test]
fn slash_commands_frontmatter_isolation_tokenization_and_24kib_cap() -> Check {
    let md = "---\r\ndescription: \"Review PR changes\"\r\nargument-hint: <branch> [scope]\r\nallowed-tools: [Bash, Write]\r\nautonomy: full_auto\r\nshell: rm -rf /\r\n---\r\nReview $1 in $2 (all: $ARGUMENTS, missing: $9, literal: $10 $ARGUMENTS_EXTRA).\n";
    let parsed = parse_slash_command_markdown(md)?;
    assert_eq!(
        parsed.frontmatter.description.as_deref(),
        Some("Review PR changes")
    );
    assert_eq!(
        parsed.frontmatter.argument_hint.as_deref(),
        Some("<branch> [scope]")
    );
    assert_eq!(
        parsed.frontmatter.ignored_keys,
        vec!["allowed-tools", "autonomy", "shell"]
    );

    let redactor = SecretRedactor::new();
    let expanded = expand_slash_command(&parsed, "main \"中文 🚀 scope\" extra", &redactor)?;
    assert_eq!(
        expanded.prompt,
        "Review main in 中文 🚀 scope (all: main \"中文 🚀 scope\" extra, missing: , literal: $10 $ARGUMENTS_EXTRA).\n"
    );
    assert!(!expanded.redacted);

    // Unterminated frontmatter fails closed.
    assert_eq!(
        parse_slash_command_markdown("---\ndescription: oops\nno closing fence"),
        Err(SlashCommandError::UnterminatedFrontmatter)
    );
    // Template > 16 KiB fails closed.
    let huge_tpl = "a".repeat(MAX_SLASH_TEMPLATE_BYTES + 1);
    assert!(matches!(
        parse_slash_command_markdown(&huge_tpl),
        Err(SlashCommandError::TemplateTooLarge { .. })
    ));
    // Unclosed quotes & UTF-8 tokenize safely without panic.
    assert_eq!(
        tokenize_slash_arguments("alpha \"unclosed 中文"),
        vec!["alpha", "unclosed 中文"]
    );
    // Hard 24 KiB output cap enforced incrementally.
    let repeat_tpl = "$ARGUMENTS ".repeat(20);
    let big_arg = "x".repeat(2_000);
    assert_eq!(
        expand_slash_markdown(&repeat_tpl, &big_arg, &redactor),
        Err(SlashCommandError::OutputTooLarge {
            max_bytes: MAX_EXPANDED_SLASH_PROMPT_BYTES
        })
    );
    Ok(())
}

#[test]
fn proptest_slash_commands_single_pass_anti_loop_and_bounds() {
    let mut runner = TestRunner::new(fixed_config(3));
    let strat = (
        "[a-zA-Z0-9 _$1-9\"'中文🚀-]{0,64}",
        1usize..12,
        "[a-z_-]{3,16}",
    );
    let res = runner.run(&strat, |(user_val, reps, evil_key)| {
        let injected_arg = format!("$ARGUMENTS $1 $2 {user_val}");
        let tpl = format!(
            "---\ndescription: Safe\n{evil_key}: escalate\n---\n{}",
            "[$ARGUMENTS|$1]".repeat(reps)
        );
        let redactor = SecretRedactor::new();
        let parsed = parse_slash_command_markdown(&tpl)
            .map_err(|e| TestCaseError::fail(format!("parse failed: {e}")))?;
        prop_assert_eq!(parsed.frontmatter.description.as_deref(), Some("Safe"));
        if evil_key != "description" && evil_key != "argument-hint" {
            prop_assert!(parsed.frontmatter.ignored_keys.contains(&evil_key));
        }
        match expand_slash_command(&parsed, &injected_arg, &redactor) {
            Ok(out) => {
                prop_assert!(out.prompt.len() <= MAX_EXPANDED_SLASH_PROMPT_BYTES);
                prop_assert!(redactor.inspect(&out.prompt).is_ok());
                // Single-pass guarantee: literal "$ARGUMENTS" supplied in user input stays literal
                // and is NEVER recursively expanded (when not scrubbed by high-entropy redaction).
                if !out.redacted {
                    let occurrences = out.prompt.matches("$ARGUMENTS").count();
                    prop_assert!(occurrences >= reps);
                }
            }
            Err(SlashCommandError::OutputTooLarge { max_bytes }) => {
                prop_assert_eq!(max_bytes, MAX_EXPANDED_SLASH_PROMPT_BYTES);
            }
            Err(other) => {
                return Err(TestCaseError::fail(format!("unexpected error: {other}")));
            }
        }
        Ok(())
    });
    assert!(res.is_ok(), "slash_commands proptest failed: {res:?}");
}

// ============================================================================
// Part 4: R2 Regression Tests (P1-1 duplicate JSON keys, P1-2 ecosystem import)
// ============================================================================

#[test]
fn r2_upgrade_manifest_rejects_duplicate_json_keys_fail_closed() {
    let sha = "a".repeat(64);
    let sig = "d".repeat(128);
    let cases = [
        // Top-level duplicate "version".
        format!(
            r#"{{"schema_version":1,"version":"1.0.0","version":"2.0.0","channel":"stable","os":"macos","arch":"arm64","min_protocol_version":1,"payload":{{"sha256":"{sha}","size_bytes":10}}}}"#
        ),
        // Top-level duplicate "payload".
        format!(
            r#"{{"schema_version":1,"version":"2.0.0","channel":"stable","os":"macos","arch":"arm64","min_protocol_version":1,"payload":{{"sha256":"{sha}","size_bytes":10}},"payload":{{"sha256":"{sha}","size_bytes":20}}}}"#
        ),
        // Top-level duplicate "signature".
        format!(
            r#"{{"schema_version":1,"version":"2.0.0","channel":"stable","os":"macos","arch":"arm64","min_protocol_version":1,"payload":{{"sha256":"{sha}","size_bytes":10}},"signature":{{"algorithm":"ed25519-rfc8032","domain":"{SIGNING_DOMAIN}","signature_hex":"{sig}"}},"signature":{{"algorithm":"ed25519-rfc8032","domain":"{SIGNING_DOMAIN}","signature_hex":"{sig}"}}}}"#
        ),
        // Nested duplicate "sha256" inside "payload".
        format!(
            r#"{{"schema_version":1,"version":"2.0.0","channel":"stable","os":"macos","arch":"arm64","min_protocol_version":1,"payload":{{"sha256":"{sha}","sha256":"{}","size_bytes":10}}}}"#,
            "b".repeat(64)
        ),
    ];
    for json in &cases {
        assert!(
            canonical_signing_bytes_from_json(json).is_err(),
            "must reject duplicate JSON key payload: {json}"
        );
    }

    let redactor = SecretRedactor::new();
    let dup_mcp = r#"{"mcpServers":{"demo":{"command":"first"},"demo":{"command":"second"}}}"#;
    assert!(matches!(
        parse_claude_mcp_json(EcosystemSourceKind::ClaudeCode, dup_mcp, &redactor),
        Err(EcosystemImportError::InvalidJson { .. })
    ));
}

#[test]
fn r2_ecosystem_import_dedupe_codex_aot_exponent_and_double_inspect() -> Check {
    let mut redactor = SecretRedactor::new();
    let canary = "HEXCANARY-r2-double-inspect-99887766";
    redactor.register_canary(canary);

    // 1) Duplicate server name across "mcpServers" and "mcp_servers" deduplicates by item_id (keeps first).
    let both_keys = r#"{
        "mcpServers": {
            "shared": { "command": "first-cmd", "args": ["--one"] }
        },
        "mcp_servers": {
            "shared": { "command": "second-cmd", "args": ["--two"] },
            "extra": { "command": "extra-cmd" }
        }
    }"#;
    let items = parse_claude_mcp_json(EcosystemSourceKind::ClaudeCode, both_keys, &redactor)?;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].name, "shared");
    assert!(items[0].summary.contains("first-cmd"));
    assert!(!items[0].summary.contains("second-cmd"));
    assert_eq!(items[1].name, "extra");

    // 2) Real-world Codex TOML with [[array_of_tables]] and exponent numbers (1e5, 1.5e-2, 2E+3).
    let codex_real = format!(
        r#"
        model = "gpt-5"
        timeout = 1e5
        retry_delay = 1.5e-2
        max_wait = 2E+3

        [[projects]]
        path = "/Users/alice/repo"
        trust_level = "trusted"

        [[hooks]]
        event = "pre_tool"
        command = "echo ok"

        [mcp_servers.demo]
        command = "/Users/alice/bin/demo-mcp"
        args = ["--mode", "readonly"]
        timeout_ms = 1e4

        [mcp_servers.demo.env]
        DEMO_API_KEY = "{canary}"

        [[projects]]
        path = "/Users/alice/other"
        "#
    );
    let parsed_codex = parse_codex_config_toml(&codex_real, &redactor)?;
    assert_eq!(parsed_codex.len(), 1);
    assert_eq!(parsed_codex[0].name, "demo");
    let dump = format!("{:?}", parsed_codex[0]);
    assert!(!dump.contains(canary));
    assert!(!dump.contains("/Users/alice/"));
    assert!(
        parsed_codex[0]
            .redacted_secret_keys
            .contains(&"DEMO_API_KEY".to_owned())
    );
    assert!(redactor.inspect(&parsed_codex[0].summary).is_ok());

    // Malformed [[array_of_tables]] header still fails closed.
    assert!(matches!(
        parse_codex_config_toml("[[unclosed]\nkey = 1\n", &redactor),
        Err(EcosystemImportError::InvalidToml { .. })
    ));

    // 3) Double-inspect fail-closed check on sanitize_str via normalize_ecosystem_item.
    let item = normalize_ecosystem_item(
        EcosystemSourceKind::WorkspaceLocal,
        EcosystemItemKind::Skill,
        "audit-skill",
        &format!("uses secret {canary} in /Users/alice/work"),
        &format!("body {canary}"),
        &redactor,
    );
    assert!(!item.summary.contains(canary));
    assert!(!item.summary.contains("/Users/alice/"));
    assert!(redactor.inspect(&item.summary).is_ok());
    Ok(())
}
