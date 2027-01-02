//! W32B1-CORE unit, boundary, and fixed-seed property-based invariant tests for `crates/hex-core`:
//! - `privacy_shield`: unbypassable built-in blacklist, `!pattern` anti-override, strict path
//!   hygiene, bounded zero-ReDoS `.hexignore` parser & linear-time matcher, fail-closed errors.
//! - `fts_query`: CJK 1/2/N-char + 7-locale index normalization, FTS5 query injection
//!   neutralization, and UTF-16 surrogate-safe plain-text highlight snippets.
//! - `group_tasks`: 6-state lifecycle matrix, active/total/comment quotas, optimistic revision
//!   CAS, `SecretRedactor` + `PrivacyShield` field validation, and `45 KiB` page budget.
//! - `markdown_export`: secret & host-home-prefix sanitization, safe filenames, SHA-256 digest,
//!   and lossless UTF-8 boundary chunk slicing.

use hex_core::{
    DEFAULT_SNIPPET_MAX_CHARS, ExportAttachmentSummary, ExportMessage, ExportMessageSpeaker,
    ExportToolSummary, FtsQueryError, GroupTaskCommentAuthorKind, GroupTaskCounts, GroupTaskError,
    GroupTaskErrorCategory, GroupTaskPriority, GroupTaskStatus, HexignoreError, HexignoreState,
    MAX_ACTIVE_TASKS_PER_GROUP, MAX_COMMENTS_PER_TASK, MAX_EXPORT_CHUNK_BYTES, MAX_FTS_QUERY_CHARS,
    MAX_FTS_QUERY_TOKENS, MAX_GLOBSTAR_PER_RULE, MAX_HEXIGNORE_BYTES, MAX_HEXIGNORE_LINE_BYTES,
    MAX_HEXIGNORE_RULES, MAX_PATH_SEGMENT_BYTES, MAX_REL_PATH_BYTES, MAX_SUGGESTED_FILENAME_LEN,
    MAX_TASK_COMMENT_BYTES, MAX_TASK_DONE_MEANS_BYTES, MAX_TASK_LINKED_REL_PATH_BYTES,
    MAX_TASK_LINKED_REL_PATHS, MAX_TASK_PAGE_BYTES, MAX_TASK_PAGE_LIMIT, MAX_TASK_TITLE_BYTES,
    MAX_TOTAL_TASKS_PER_GROUP, MIN_EXPORT_CHUNK_BYTES, MarkdownExportError, MarkdownExportInput,
    PrivacyBlockReason, PrivacyDecision, PrivacyShield, SanitizedFtsQuery, SecretRedactor,
    TaskPageBudget, build_highlight_snippet, check_comment_quota, check_create_quota,
    check_optimistic_rev, check_transition, is_index_noise_dir, normalize_for_fts_index,
    render_sanitized_markdown, sanitize_fts5_query, sha256, slice_markdown_chunk,
    strip_host_home_prefixes, suggested_export_filename, validate_comment_body,
    validate_done_means, validate_linked_rel_paths, validate_task_title,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed_config(offset: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(321_000u64.wrapping_add(offset)),
        failure_persistence: None,
        ..Config::default()
    }
}

/// Validates that `expr` obeys the strict quoted-phrase FTS5 grammar emitted by
/// `sanitize_fts5_query`: space-separated tokens where each token is `"<non-empty escaped>"`
/// and only the final token may carry a trailing `*` after its closing quote.
fn is_strict_fts5_quoted_expr(expr: &str) -> Result<usize, String> {
    if expr.is_empty() {
        return Err("empty match expression".to_owned());
    }
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    let mut token_count = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            return Err(format!("expected opening quote at byte {i}: {expr}"));
        }
        i += 1;
        let content_start = i;
        let mut closed = false;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                if i == content_start {
                    return Err(format!("empty quoted phrase in: {expr}"));
                }
                i += 1;
                closed = true;
                break;
            }
            i += 1;
        }
        if !closed {
            return Err(format!("unclosed quote in: {expr}"));
        }
        token_count += 1;
        if i < bytes.len() && bytes[i] == b'*' {
            i += 1;
            if i != bytes.len() {
                return Err(format!("prefix '*' allowed only on final token: {expr}"));
            }
            break;
        }
        if i < bytes.len() {
            if bytes[i] != b' ' {
                return Err(format!("expected space separator at byte {i}: {expr}"));
            }
            i += 1;
            if i == bytes.len() {
                return Err(format!("trailing space in: {expr}"));
            }
        }
    }
    Ok(token_count)
}

// ============================================================================
// Module 1: privacy_shield
// ============================================================================

#[test]
fn privacy_shield_blocks_all_builtin_high_risk_classes_and_allows_hexignore() {
    let shield = PrivacyShield::absent();
    assert_eq!(shield.state(), &HexignoreState::Absent);
    assert_eq!(shield.rule_count(), 0);

    let high_risk_paths = [
        // High-risk directories (root, nested, mixed case)
        (".git", true),
        (".GIT/config", false),
        ("sub/.hg/dirstate", false),
        ("a/b/.svn/entries", false),
        (".hexagon/state.db", false),
        ("a/.ssh/id_ed25519", false),
        (".gnupg/secring.gpg", false),
        ("cfg/.aws/credentials", false),
        (".kube/config", false),
        (".docker/config.json", false),
        (".azure/accessTokens.json", false),
        (".gcloud/application_default_credentials.json", false),
        (".1password/agent.sock", false),
        // Exact filenames
        (".env", false),
        ("sub/.ENV", false),
        (".npmrc", false),
        (".netrc", false),
        (".pypirc", false),
        (".yarnrc", false),
        (".yarnrc.yml", false),
        (".git-credentials", false),
        (".pgpass", false),
        (".my.cnf", false),
        ("credentials.json", false),
        ("ops/service-account.json", false),
        ("secrets.yaml", false),
        ("secrets.yml", false),
        ("secrets.json", false),
        ("config/master.key", false),
        ("config/credentials.yml.enc", false),
        ("infra/terraform.tfstate", false),
        ("infra/terraform.tfstate.backup", false),
        // Prefixes
        ("sub/.env.local", false),
        (".env.production", false),
        (".hex-write-tmp123", false),
        ("keys/id_rsa", false),
        ("keys/id_rsa.pub", false),
        ("keys/id_ed25519_work", false),
        ("keys/id_ecdsa", false),
        ("keys/id_dsa", false),
        // Suffixes
        ("certs/server.pem", false),
        ("certs/SERVER.PEM", false),
        ("certs/private.key", false),
        ("certs/bundle.p12", false),
        ("certs/bundle.pfx", false),
        ("certs/trust.jks", false),
        ("certs/app.keystore", false),
        ("vault/keepass.kdbx", false),
        ("vpn/corp.ovpn", false),
        ("ssh/putty.ppk", false),
        ("enc/data.age", false),
        ("enc/data.gpg", false),
        ("enc/data.asc", false),
    ];

    for (path, is_dir) in high_risk_paths {
        assert_eq!(
            shield.evaluate(path, is_dir),
            PrivacyDecision::Blocked(PrivacyBlockReason::BuiltinBlacklist),
            "expected built-in blacklist block for `{path}`"
        );
    }

    assert_eq!(
        shield.evaluate(".hexignore", false),
        PrivacyDecision::Allowed
    );
    assert_eq!(
        shield.evaluate("src/main.rs", false),
        PrivacyDecision::Allowed
    );
    assert_eq!(shield.evaluate("docs", true), PrivacyDecision::Allowed);
}

#[test]
fn privacy_shield_negation_can_never_override_builtin_blacklist() -> Result<(), HexignoreError> {
    let rules = "\
!.env
!.env.*
!.ssh/**
!**/*.pem
!*.key
!.git/config
!credentials.json
!id_rsa
!terraform.tfstate
";
    let shield = PrivacyShield::from_hexignore(rules)?;
    assert_eq!(shield.state(), &HexignoreState::Active { rule_count: 9 });

    for path in [
        ".env",
        "sub/.env.local",
        ".ssh/config",
        "a/.ssh/id_ed25519",
        "certs/root.pem",
        "tls/app.key",
        ".git/config",
        "credentials.json",
        "id_rsa",
        "terraform.tfstate",
    ] {
        assert_eq!(
            shield.evaluate(path, false),
            PrivacyDecision::Blocked(PrivacyBlockReason::BuiltinBlacklist),
            "negation must NEVER bypass built-in blacklist for `{path}`"
        );
    }
    assert_eq!(
        shield.evaluate("src/lib.rs", false),
        PrivacyDecision::Allowed
    );
    Ok(())
}

#[test]
fn privacy_shield_hexignore_semantics_escaping_and_noise_dirs() -> Result<(), HexignoreError> {
    let rules = "\
# Comment line

*.log
!important.log
/root_only.txt
docs/*.tmp
logs/
!logs/still_ignored.txt
gen/**
!gen/keep.txt
\\#hash.txt
\\!bang.txt
a/**/z.rs
**/cache
";
    let shield = PrivacyShield::from_hexignore(rules)?;
    assert_eq!(shield.rule_count(), 12);

    // Unanchored wildcard + negation
    assert_eq!(
        shield.evaluate("debug.log", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("sub/debug.log", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("important.log", false),
        PrivacyDecision::Allowed
    );
    assert_eq!(
        shield.evaluate("sub/important.log", false),
        PrivacyDecision::Allowed
    );

    // Anchored leading / internal slash
    assert_eq!(
        shield.evaluate("root_only.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("sub/root_only.txt", false),
        PrivacyDecision::Allowed
    );
    assert_eq!(
        shield.evaluate("docs/a.tmp", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("sub/docs/a.tmp", false),
        PrivacyDecision::Allowed
    );

    // dir_only + ancestor directory blocking
    assert_eq!(shield.evaluate("logs", false), PrivacyDecision::Allowed);
    assert_eq!(
        shield.evaluate("logs", true),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("logs/still_ignored.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );

    // Trailing /** matches contents, allowing negation of child file
    assert_eq!(shield.evaluate("gen", true), PrivacyDecision::Allowed);
    assert_eq!(
        shield.evaluate("gen/out.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("gen/keep.txt", false),
        PrivacyDecision::Allowed
    );

    // Escaped literal # and !
    assert_eq!(
        shield.evaluate("#hash.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("!bang.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );

    // Middle & leading globstars
    assert_eq!(
        shield.evaluate("a/z.rs", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("a/x/y/z.rs", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("cache", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        shield.evaluate("x/y/cache", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );

    // Unignoring an ancestor dir allows explicit child unignore
    let unignore_dir = PrivacyShield::from_hexignore("logs/\n!logs/\nlogs/*\n!logs/keep.txt\n")?;
    assert_eq!(
        unignore_dir.evaluate("logs", true),
        PrivacyDecision::Allowed
    );
    assert_eq!(
        unignore_dir.evaluate("logs/drop.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule)
    );
    assert_eq!(
        unignore_dir.evaluate("logs/keep.txt", false),
        PrivacyDecision::Allowed
    );

    // Index noise directories
    for noise in [
        "node_modules",
        "NODE_MODULES",
        "target",
        "dist",
        "build",
        ".next",
        "__pycache__",
        ".DS_Store",
        "Thumbs.db",
    ] {
        assert!(is_index_noise_dir(noise), "expected noise dir `{noise}`");
    }
    assert!(!is_index_noise_dir("src"));
    assert!(!is_index_noise_dir(".env"));
    Ok(())
}

#[test]
fn privacy_shield_hygiene_secret_in_path_limits_and_fail_closed() {
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("HEX-CANARY-999");
    let shield = PrivacyShield::absent().with_redactor(redactor);

    // Path hygiene failures
    let over_seg = "a".repeat(MAX_PATH_SEGMENT_BYTES + 1);
    let over_path = format!(
        "{}/{}/{}/{}/{}",
        "a".repeat(250),
        "b".repeat(250),
        "c".repeat(250),
        "d".repeat(250),
        "e".repeat(30)
    );
    assert!(over_path.len() > MAX_REL_PATH_BYTES);
    for invalid in [
        "",
        "/abs/path",
        "trailing/",
        "a//b",
        ".",
        "..",
        "a/../b",
        "a/./b",
        "win\\path",
        "drive:file",
        "null\0byte",
        "ctrl\x07bell",
        "zw\u{200b}space",
        "bidi\u{202e}txt",
        "iso\u{2066}txt",
        "bom\u{feff}txt",
        over_seg.as_str(),
        over_path.as_str(),
    ] {
        assert_eq!(
            shield.evaluate(invalid, false),
            PrivacyDecision::Blocked(PrivacyBlockReason::InvalidPath),
            "expected InvalidPath for `{invalid:?}`"
        );
    }

    // Secret in path
    assert_eq!(
        shield.evaluate("docs/sk-ant-1234567890.txt", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::SecretInPath)
    );
    assert_eq!(
        shield.evaluate("notes/HEX-CANARY-999.md", false),
        PrivacyDecision::Blocked(PrivacyBlockReason::SecretInPath)
    );

    // Parse limit rejections
    let huge = "a\n".repeat(MAX_HEXIGNORE_BYTES / 2 + 1);
    assert!(matches!(
        PrivacyShield::from_hexignore(&huge),
        Err(HexignoreError::FileTooLarge { .. })
    ));
    assert!(matches!(
        PrivacyShield::from_hexignore_bytes(&[0xff, 0xfe]),
        Err(HexignoreError::InvalidUtf8)
    ));
    let too_many_rules = (0..=MAX_HEXIGNORE_RULES)
        .map(|i| format!("f{i}.tmp"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(matches!(
        PrivacyShield::from_hexignore(&too_many_rules),
        Err(HexignoreError::TooManyRules { .. })
    ));
    let long_line = "a".repeat(MAX_HEXIGNORE_LINE_BYTES + 1);
    assert!(matches!(
        PrivacyShield::from_hexignore(&long_line),
        Err(HexignoreError::LineTooLong { line_number: 1, .. })
    ));
    assert!(matches!(
        PrivacyShield::from_hexignore("ok\nfoo\0bar"),
        Err(HexignoreError::DisallowedCharacter { line_number: 2 })
    ));
    assert!(matches!(
        PrivacyShield::from_hexignore("foo\u{202e}bar"),
        Err(HexignoreError::DisallowedCharacter { line_number: 1 })
    ));
    assert!(matches!(
        PrivacyShield::from_hexignore("!"),
        Err(HexignoreError::EmptyPattern { line_number: 1 })
    ));
    assert!(matches!(
        PrivacyShield::from_hexignore("/"),
        Err(HexignoreError::EmptyPattern { line_number: 1 })
    ));
    assert!(matches!(
        PrivacyShield::from_hexignore("a//b"),
        Err(HexignoreError::EmptyPattern { line_number: 1 })
    ));
    let too_many_globstars = "**/**/**/**/**";
    assert!(matches!(
        PrivacyShield::from_hexignore(too_many_globstars),
        Err(HexignoreError::TooManyGlobstars {
            line_number: 1,
            max_globstars: MAX_GLOBSTAR_PER_RULE,
            actual_globstars: 5,
        })
    ));

    // Fail-closed error shield blocks everything
    let broken = PrivacyShield::fail_closed("symlink rejected");
    assert!(matches!(broken.state(), HexignoreState::Error { .. }));
    for p in ["README.md", "src/lib.rs", ".env", "../bad"] {
        assert_eq!(
            broken.evaluate(p, false),
            PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreBroken)
        );
    }
}

#[test]
fn privacy_shield_proptest_bounded_redos_free_and_unbypassable() {
    let mut runner = proptest::test_runner::TestRunner::new(fixed_config(1));
    let rule_strat = prop::collection::vec(
        prop_oneof![
            Just("**/a/**/b/**/c/**/d".to_owned()),
            Just("*a*b*c*d*e*f*g*h*".to_owned()),
            Just("!.env".to_owned()),
            Just("!.ssh/**".to_owned()),
            Just("!**/*.pem".to_owned()),
            "[a-z*?]{1,12}/[a-z*?]{1,12}".prop_map(|s| s),
        ],
        1..=64,
    );
    let path_strat = prop::collection::vec("[a-z0-9_.-]{1,16}", 1..=24);
    let strategy = (rule_strat, path_strat, any::<bool>());

    let res = runner.run(&strategy, |(rules, segs, is_dir)| {
        let content = rules.join("\n");
        let parsed = PrivacyShield::from_hexignore(&content);
        if let Ok(shield) = parsed {
            let rel = segs.join("/");
            if rel.len() <= MAX_REL_PATH_BYTES {
                let _ = shield.evaluate(&rel, is_dir);
            }
            // Built-in secrets remain unconditionally blocked even under adversarial rules
            for forbidden in [".env", "x/.ssh/id_rsa", "dir/cert.pem", "a/master.key"] {
                prop_assert_eq!(
                    shield.evaluate(forbidden, false),
                    PrivacyDecision::Blocked(PrivacyBlockReason::BuiltinBlacklist)
                );
            }
        }
        Ok(())
    });
    assert!(res.is_ok(), "privacy_shield proptest failed: {res:?}");
}

// ============================================================================
// Module 2: fts_query
// ============================================================================

#[test]
fn fts_query_cjk_multilingual_normalization_and_sanitization() -> Result<(), FtsQueryError> {
    assert_eq!(normalize_for_fts_index("权限"), "权 限");
    assert_eq!(normalize_for_fts_index("Rust权限管理"), "Rust 权 限 管 理");
    assert_eq!(
        normalize_for_fts_index("日本語テスト 한글"),
        "日 本 語 テ ス ト 한 글"
    );
    assert_eq!(
        normalize_for_fts_index("café résumé naïve ação"),
        "café résumé naïve ação"
    );

    // 1-char and 2-char CJK
    assert_eq!(
        sanitize_fts5_query("权")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"权\"".to_owned(),
            highlight_terms: vec!["权".to_owned()],
        }
    );
    assert_eq!(
        sanitize_fts5_query("权限")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"权 限\"".to_owned(),
            highlight_terms: vec!["权限".to_owned()],
        }
    );
    assert_eq!(
        sanitize_fts5_query("Rust权限")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"Rust 权 限\"".to_owned(),
            highlight_terms: vec!["Rust权限".to_owned()],
        }
    );

    // Prefix * ONLY on final pure-ASCII alphanumeric token of len >= 2
    assert_eq!(
        sanitize_fts5_query("hello world")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"hello\" \"world\"*".to_owned(),
            highlight_terms: vec!["hello".to_owned(), "world".to_owned()],
        }
    );
    assert_eq!(
        sanitize_fts5_query("a")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"a\"".to_owned(),
            highlight_terms: vec!["a".to_owned()],
        }
    );
    assert_eq!(
        sanitize_fts5_query("foo:bar")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"foo:bar\"".to_owned(),
            highlight_terms: vec!["foo:bar".to_owned()],
        }
    );
    assert_eq!(
        sanitize_fts5_query("NOT secret")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"NOT\" \"secret\"*".to_owned(),
            highlight_terms: vec!["NOT".to_owned(), "secret".to_owned()],
        }
    );
    assert_eq!(
        sanitize_fts5_query("a NEAR/2 (b OR c)")?,
        SanitizedFtsQuery::Match {
            fts_match_expr: "\"a\" \"NEAR/2\" \"(b\" \"OR\" \"c)\"".to_owned(),
            highlight_terms: vec![
                "a".to_owned(),
                "NEAR/2".to_owned(),
                "b".to_owned(),
                "OR".to_owned(),
                "c".to_owned(),
            ],
        }
    );

    // Pure punctuation / whitespace / control collapses to Empty
    for empty in ["", "   \t\n  ", "\"\"\"", ":::", "***", "()", "---", "^+-"] {
        assert_eq!(sanitize_fts5_query(empty)?, SanitizedFtsQuery::Empty);
    }

    // Token cap (12) and length cap (256)
    let twenty_tokens = (1..=20)
        .map(|i| format!("t{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let SanitizedFtsQuery::Match {
        fts_match_expr,
        highlight_terms,
    } = sanitize_fts5_query(&twenty_tokens)?
    else {
        return Err(FtsQueryError::QueryTooLong {
            max_chars: MAX_FTS_QUERY_CHARS,
            actual_chars: 0,
        });
    };
    assert_eq!(highlight_terms.len(), MAX_FTS_QUERY_TOKENS);
    assert_eq!(
        is_strict_fts5_quoted_expr(&fts_match_expr),
        Ok(MAX_FTS_QUERY_TOKENS)
    );

    let too_long = "x".repeat(MAX_FTS_QUERY_CHARS + 1);
    assert_eq!(
        sanitize_fts5_query(&too_long),
        Err(FtsQueryError::QueryTooLong {
            max_chars: MAX_FTS_QUERY_CHARS,
            actual_chars: MAX_FTS_QUERY_CHARS + 1,
        })
    );
    Ok(())
}

#[test]
fn fts_query_proptest_fuzz_never_panics_and_emits_valid_syntax() {
    let mut runner = proptest::test_runner::TestRunner::new(fixed_config(2));
    let strategy = prop_oneof![
        ".{0,300}",
        "[a-zA-Z0-9 \"':*^()+\\-\\n\\t\x00权限日本語한글🚀]{0,280}",
    ];
    let res = runner.run(&strategy, |raw| {
        let char_count = raw.chars().count();
        match sanitize_fts5_query(&raw) {
            Err(FtsQueryError::QueryTooLong {
                max_chars,
                actual_chars,
            }) => {
                prop_assert_eq!(max_chars, MAX_FTS_QUERY_CHARS);
                prop_assert_eq!(actual_chars, char_count);
                prop_assert!(char_count > MAX_FTS_QUERY_CHARS);
            }
            Ok(SanitizedFtsQuery::Empty) => {
                prop_assert!(char_count <= MAX_FTS_QUERY_CHARS);
            }
            Ok(SanitizedFtsQuery::Match {
                fts_match_expr,
                highlight_terms,
            }) => {
                prop_assert!(char_count <= MAX_FTS_QUERY_CHARS);
                prop_assert!(highlight_terms.len() <= MAX_FTS_QUERY_TOKENS);
                let parsed = is_strict_fts5_quoted_expr(&fts_match_expr);
                prop_assert!(
                    parsed.is_ok(),
                    "invalid FTS5 expr `{fts_match_expr}`: {parsed:?}"
                );
                if let Ok(tok_count) = parsed {
                    prop_assert!((1..=MAX_FTS_QUERY_TOKENS).contains(&tok_count));
                }
            }
        }
        Ok(())
    });
    assert!(res.is_ok(), "fts_query sanitize proptest failed: {res:?}");
}

#[test]
fn fts_highlight_snippet_utf16_emoji_turkish_and_centering() {
    // Emoji surrogate pairs before match
    let text = "🚀👨‍👩‍👧‍👦 hello 权限 world";
    let (snippet, ranges) = build_highlight_snippet(text, "权限", DEFAULT_SNIPPET_MAX_CHARS);
    assert_eq!(snippet, text);
    assert_eq!(ranges.len(), 1);
    let r = ranges[0];
    assert!(r.is_valid_for_text(&snippet));
    let utf16: Vec<u16> = snippet.encode_utf16().collect();
    let sliced = String::from_utf16(&utf16[r.start_utf16 as usize..r.end_utf16 as usize]).ok();
    assert_eq!(sliced.as_deref(), Some("权限"));

    // Turkish dotted capital I ('İ' -> 2 lowercase chars) and German 'ß'
    let tricky = "İSTANBUL Straße 权限";
    let (sn2, r2) = build_highlight_snippet(tricky, "stan straße", 80);
    assert_eq!(sn2, tricky);
    assert_eq!(r2.len(), 2);
    for rng in r2 {
        assert!(rng.is_valid_for_text(&sn2));
    }

    // Centering long content within max_chars
    let long_doc = format!("{} TARGET_TOKEN {}", "a".repeat(300), "b".repeat(300));
    let (sn3, r3) = build_highlight_snippet(&long_doc, "target_token", 40);
    assert!(sn3.chars().count() <= 40);
    assert!(sn3.contains("TARGET_TOKEN"));
    assert_eq!(r3.len(), 1);
    assert!(r3[0].is_valid_for_text(&sn3));
    assert!(!sn3.contains("<mark>"));

    // Edge budgets: 0, 1, 2
    assert_eq!(
        build_highlight_snippet("hello", "hello", 0),
        (String::new(), Vec::new())
    );
    let (sn_one, r_one) = build_highlight_snippet("abcdef", "d", 1);
    assert_eq!(sn_one, "d");
    assert_eq!(r_one.len(), 1);
    assert!(r_one[0].is_valid_for_text(&sn_one));
}

#[test]
fn fts_highlight_snippet_proptest_utf16_ranges_always_valid_and_disjoint() {
    let mut runner = proptest::test_runner::TestRunner::new(fixed_config(3));
    let strategy = (
        "[a-zA-Z0-9 İß权限日本語한글🚀😀\n\t]{0,320}",
        "[a-zA-Z0-9 İß权限日本語한글 ]{0,40}",
        0usize..=DEFAULT_SNIPPET_MAX_CHARS,
    );
    let res = runner.run(&strategy, |(content, query, max_chars)| {
        let (snippet, ranges) = build_highlight_snippet(&content, &query, max_chars);
        prop_assert!(snippet.chars().count() <= max_chars);
        let utf16: Vec<u16> = snippet.encode_utf16().collect();
        let mut prev_end = 0u32;
        for r in ranges {
            prop_assert!(r.is_valid_for_text(&snippet));
            prop_assert!(r.start_utf16 < r.end_utf16);
            prop_assert!(r.end_utf16 as usize <= utf16.len());
            prop_assert!(r.start_utf16 >= prev_end);
            let slice_utf8 =
                String::from_utf16(&utf16[r.start_utf16 as usize..r.end_utf16 as usize]);
            prop_assert!(
                slice_utf8.is_ok(),
                "UTF-16 highlight split a surrogate pair"
            );
            prev_end = r.end_utf16;
        }
        Ok(())
    });
    assert!(res.is_ok(), "fts highlight proptest failed: {res:?}");
}

// ============================================================================
// Module 3: group_tasks
// ============================================================================

#[test]
fn group_tasks_status_matrix_quotas_and_optimistic_rev() {
    use GroupTaskStatus::{Cancelled, Done, InProgress, NeedsYou, Planned, Waiting};
    assert_eq!(GroupTaskStatus::default(), Planned);
    assert_eq!(GroupTaskPriority::default(), GroupTaskPriority::Medium);
    let _authors = [
        GroupTaskCommentAuthorKind::User,
        GroupTaskCommentAuthorKind::Bot,
        GroupTaskCommentAuthorKind::System,
    ];

    let all = [Planned, InProgress, Waiting, NeedsYou, Done, Cancelled];
    for from in all {
        assert_eq!(from.is_active(), !from.is_closed());
        for to in all {
            let expected = match from {
                Planned | InProgress | Waiting | NeedsYou => true,
                Done => matches!(to, Done | Planned | InProgress),
                Cancelled => matches!(to, Cancelled | Planned | InProgress),
            };
            assert_eq!(from.can_transition_to(to), expected, "{from:?} -> {to:?}");
        }
    }

    // Create quota boundaries
    assert!(
        check_create_quota(
            GroupTaskCounts {
                active_tasks: 127,
                total_tasks: 499
            },
            Planned,
        )
        .is_ok()
    );
    assert_eq!(
        check_create_quota(
            GroupTaskCounts {
                active_tasks: 128,
                total_tasks: 499
            },
            Planned,
        ),
        Err(GroupTaskError::ActiveTaskQuotaExhausted {
            max_active: MAX_ACTIVE_TASKS_PER_GROUP,
        })
    );
    // Creating an already-closed task still succeeds when active == 128 if total < 500
    assert!(
        check_create_quota(
            GroupTaskCounts {
                active_tasks: 128,
                total_tasks: 499
            },
            Done,
        )
        .is_ok()
    );
    assert_eq!(
        check_create_quota(
            GroupTaskCounts {
                active_tasks: 0,
                total_tasks: 500
            },
            Done,
        ),
        Err(GroupTaskError::TotalTaskQuotaExhausted {
            max_total: MAX_TOTAL_TASKS_PER_GROUP,
        })
    );

    // Reopen enforces active quota
    assert_eq!(
        check_transition(
            Done,
            InProgress,
            GroupTaskCounts {
                active_tasks: 128,
                total_tasks: 200
            },
        ),
        Err(GroupTaskError::ActiveTaskQuotaExhausted {
            max_active: MAX_ACTIVE_TASKS_PER_GROUP,
        })
    );
    assert!(
        check_transition(
            Done,
            Planned,
            GroupTaskCounts {
                active_tasks: 127,
                total_tasks: 200
            },
        )
        .is_ok()
    );
    assert_eq!(
        check_transition(Done, Cancelled, GroupTaskCounts::default())
            .err()
            .map(|e| e.category()),
        Some(GroupTaskErrorCategory::Conflict)
    );
    assert_eq!(
        check_transition(Cancelled, NeedsYou, GroupTaskCounts::default())
            .err()
            .map(|e| e.category()),
        Some(GroupTaskErrorCategory::Conflict)
    );

    // Comment quota boundaries
    assert!(check_comment_quota(MAX_COMMENTS_PER_TASK - 1).is_ok());
    assert_eq!(
        check_comment_quota(MAX_COMMENTS_PER_TASK),
        Err(GroupTaskError::CommentQuotaExhausted {
            max_comments: MAX_COMMENTS_PER_TASK,
        })
    );

    // Optimistic revision checks
    assert_eq!(check_optimistic_rev(1, 1), Ok(2));
    assert_eq!(
        check_optimistic_rev(0, 0),
        Err(GroupTaskError::InvalidRevision { current_rev: 0 })
    );
    assert_eq!(
        check_optimistic_rev(3, 2),
        Err(GroupTaskError::RevisionConflict {
            expected_rev: 2,
            current_rev: 3,
        })
    );
    assert_eq!(
        check_optimistic_rev(u64::MAX, u64::MAX),
        Err(GroupTaskError::RevisionOverflow)
    );
}

#[test]
fn group_tasks_validators_secret_shield_and_page_budget() -> Result<(), HexignoreError> {
    let redactor = SecretRedactor::new();
    let shield = PrivacyShield::from_hexignore("ignored/*.txt\n")?;

    // Title
    assert!(validate_task_title(&"a".repeat(MAX_TASK_TITLE_BYTES), &redactor).is_ok());
    assert_eq!(
        validate_task_title("   ", &redactor),
        Err(GroupTaskError::EmptyTitle)
    );
    assert!(matches!(
        validate_task_title(&"a".repeat(MAX_TASK_TITLE_BYTES + 1), &redactor),
        Err(GroupTaskError::TitleTooLong { .. })
    ));
    assert!(matches!(
        validate_task_title("bad\ntitle", &redactor),
        Err(GroupTaskError::DisallowedCharacter { field: "title" })
    ));
    assert_eq!(
        validate_task_title("use sk-ant-1234567890", &redactor)
            .err()
            .map(|e| e.category()),
        Some(GroupTaskErrorCategory::SecretRedactionBlocked)
    );

    // done_means (empty allowed, multiline allowed, NUL/bidi rejected)
    assert!(validate_done_means("", &redactor).is_ok());
    assert!(validate_done_means("line1\n\tline2", &redactor).is_ok());
    assert!(validate_done_means(&"x".repeat(MAX_TASK_DONE_MEANS_BYTES), &redactor).is_ok());
    assert!(matches!(
        validate_done_means(&"x".repeat(MAX_TASK_DONE_MEANS_BYTES + 1), &redactor),
        Err(GroupTaskError::DoneMeansTooLong { .. })
    ));
    assert!(matches!(
        validate_done_means("ok\u{202e}bad", &redactor),
        Err(GroupTaskError::DisallowedCharacter {
            field: "done_means"
        })
    ));

    // comment_body
    assert!(validate_comment_body("hi\nnext", &redactor).is_ok());
    assert!(validate_comment_body(&"c".repeat(MAX_TASK_COMMENT_BYTES), &redactor).is_ok());
    assert_eq!(
        validate_comment_body(" \n\t ", &redactor),
        Err(GroupTaskError::EmptyComment)
    );
    assert!(matches!(
        validate_comment_body(&"c".repeat(MAX_TASK_COMMENT_BYTES + 1), &redactor),
        Err(GroupTaskError::CommentTooLong { .. })
    ));

    // linked_rel_paths
    let sixteen: Vec<String> = (0..MAX_TASK_LINKED_REL_PATHS)
        .map(|i| format!("src/f{i}.rs"))
        .collect();
    assert!(validate_linked_rel_paths(&sixteen, &shield).is_ok());
    let mut seventeen = sixteen;
    seventeen.push("src/extra.rs".to_owned());
    assert!(matches!(
        validate_linked_rel_paths(&seventeen, &shield),
        Err(GroupTaskError::TooManyLinkedPaths { .. })
    ));
    let long_path = vec!["a".repeat(MAX_TASK_LINKED_REL_PATH_BYTES + 1)];
    assert!(matches!(
        validate_linked_rel_paths(&long_path, &shield),
        Err(GroupTaskError::LinkedPathTooLong { index: 0, .. })
    ));
    assert_eq!(
        validate_linked_rel_paths(&["src/a.rs".to_owned(), "src/a.rs".to_owned()], &shield),
        Err(GroupTaskError::DuplicateLinkedPath { index: 1 })
    );
    assert_eq!(
        validate_linked_rel_paths(&[".env".to_owned()], &shield)
            .err()
            .map(|e| e.category()),
        Some(GroupTaskErrorCategory::PrivacyShieldBlocked)
    );
    assert_eq!(
        validate_linked_rel_paths(&["ignored/a.txt".to_owned()], &shield)
            .err()
            .map(|e| e.category()),
        Some(GroupTaskErrorCategory::PrivacyShieldBlocked)
    );
    assert_eq!(
        validate_linked_rel_paths(&["../escape.rs".to_owned()], &shield)
            .err()
            .map(|e| e.category()),
        Some(GroupTaskErrorCategory::InvalidArgument)
    );

    // TaskPageBudget clamping and latching
    let mut budget = TaskPageBudget::new(Some(0), 100_000);
    assert_eq!(budget.max_items(), 1);
    assert_eq!(budget.max_bytes(), MAX_TASK_PAGE_BYTES);
    assert!(budget.try_accept(100));
    assert!(!budget.try_accept(100));
    assert!(budget.has_more());
    assert_eq!(budget.accepted_count(), 1);

    let mut big_limit = TaskPageBudget::new(Some(999), MAX_TASK_PAGE_BYTES);
    assert_eq!(big_limit.max_items(), MAX_TASK_PAGE_LIMIT as usize);
    assert!(big_limit.try_accept(30_000));
    assert!(!big_limit.try_accept(20_000));
    assert!(big_limit.has_more());
    // Once latched, even a tiny item is rejected to preserve ordering
    assert!(!big_limit.try_accept(1));
    Ok(())
}

#[test]
fn group_tasks_proptest_page_budget_and_quota_invariants() {
    let mut runner = proptest::test_runner::TestRunner::new(fixed_config(4));
    let strategy = (
        prop::option::of(0u32..200u32),
        0usize..100_000usize,
        prop::collection::vec(0usize..60_000usize, 0..80),
    );
    let res = runner.run(&strategy, |(limit, max_bytes, item_sizes)| {
        let mut budget = TaskPageBudget::new(limit, max_bytes);
        prop_assert!((1..=MAX_TASK_PAGE_LIMIT as usize).contains(&budget.max_items()));
        prop_assert!(budget.max_bytes() <= MAX_TASK_PAGE_BYTES);
        let mut latched = false;
        for size in item_sizes {
            let accepted = budget.try_accept(size);
            if latched {
                prop_assert!(!accepted);
            }
            if !accepted {
                latched = true;
                prop_assert!(budget.has_more());
            }
            prop_assert!(budget.accepted_count() <= budget.max_items());
            prop_assert!(budget.used_bytes() <= budget.max_bytes());
        }
        Ok(())
    });
    assert!(res.is_ok(), "group_tasks proptest failed: {res:?}");
}

// ============================================================================
// Module 4: markdown_export
// ============================================================================

#[test]
fn markdown_export_redaction_home_prefix_stripping_and_filenames() {
    // Host home prefix stripping across POSIX, Windows, URL, and Unicode
    assert_eq!(
        strip_host_home_prefixes("/Users/alice\n/home/bob"),
        "<home>\n<home>"
    );
    assert_eq!(
        strip_host_home_prefixes("Open /Users/alice/repo/src/lib.rs and /home/bob/文档/a.md"),
        "Open <home>/repo/src/lib.rs and <home>/文档/a.md"
    );
    assert_eq!(
        strip_host_home_prefixes(r"Win C:\Users\alice\work\f.rs and d:\users\bob\x.txt"),
        r"Win <home>/work\f.rs and <home>/x.txt"
    );
    assert_eq!(
        strip_host_home_prefixes("file:///Users/alice/notes.md"),
        "file://<home>/notes.md"
    );

    // Suggested filenames
    assert_eq!(
        suggested_export_filename("Review: W3.2B-1 Core!"),
        "review-w3-2b-1-core.md"
    );
    assert_eq!(suggested_export_filename("../..///\0"), "session-export.md");
    let very_long = suggested_export_filename(&"a".repeat(200));
    assert!(very_long.len() <= MAX_SUGGESTED_FILENAME_LEN);
    assert!(very_long.ends_with(".md"));

    // Sanitized render with secrets + multiline PEM + tool summary toggle
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("CANARY-EXPORT-777");
    let input = MarkdownExportInput {
        session_title: "Debug /Users/andy/app with sk-ant-secret12345678".to_owned(),
        workspace_display_name: Some("hexagon".to_owned()),
        include_tool_summaries: false,
        messages: vec![ExportMessage {
            seq: 1,
            speaker: ExportMessageSpeaker::User,
            speaker_name: "Alice".to_owned(),
            timestamp_label: "2026-12-15 09:00".to_owned(),
            text: "Check /home/andy/secret and ghp_abcdefghijklmnopqrstuvwxyz1234\n\
                       Authorization: Bearer super_secret_token_99999\n\
                       -----BEGIN RSA PRIVATE KEY-----\n\
                       MIIEpAIBAAKCAQEA1234567890abcdef\n\
                       -----END RSA PRIVATE KEY-----\n\
                       AKIAIOSFODNN7EXAMPLE CANARY-EXPORT-777\n\
                       Normal footer line."
                .to_owned(),
            attachments: vec![ExportAttachmentSummary {
                display_name: "spec.md".to_owned(),
                kind_label: "markdown".to_owned(),
            }],
            tool_summaries: vec![ExportToolSummary {
                tool_name: "shell".to_owned(),
                summary: "ran cargo test\non /Users/andy/repo".to_owned(),
            }],
        }],
    };

    let without_tools = render_sanitized_markdown(&input, &redactor);
    assert!(redactor.inspect(&without_tools.markdown).is_ok());
    assert_eq!(
        without_tools.total_bytes as usize,
        without_tools.markdown.len()
    );
    assert_eq!(
        without_tools.content_sha256,
        sha256(without_tools.markdown.as_bytes()).to_hex()
    );
    assert!(!without_tools.markdown.contains("/Users/andy/"));
    assert!(!without_tools.markdown.contains("/home/andy/"));
    assert!(!without_tools.markdown.contains("sk-ant-"));
    assert!(!without_tools.markdown.contains("ghp_"));
    assert!(!without_tools.markdown.contains("PRIVATE KEY"));
    assert!(!without_tools.markdown.contains("CANARY-EXPORT-777"));
    assert!(!without_tools.markdown.contains("- Tool ("));
    assert!(without_tools.markdown.contains("- Workspace: hexagon"));
    assert!(
        without_tools
            .markdown
            .contains("- Attachment: spec.md (markdown)")
    );
    assert!(without_tools.markdown.contains("Normal footer line."));

    let mut with_tools_input = input;
    with_tools_input.include_tool_summaries = true;
    let with_tools = render_sanitized_markdown(&with_tools_input, &redactor);
    assert!(redactor.inspect(&with_tools.markdown).is_ok());
    assert!(
        with_tools
            .markdown
            .contains("- Tool (shell): ran cargo test on <home>/repo")
    );
}

#[test]
fn markdown_export_chunk_boundary_errors() -> Result<(), MarkdownExportError> {
    // max_bytes < 4 rejected
    for bad in 0..MIN_EXPORT_CHUNK_BYTES as u64 {
        assert_eq!(
            slice_markdown_chunk("hello", 0, Some(bad)),
            Err(MarkdownExportError::InvalidMaxBytes {
                min_bytes: MIN_EXPORT_CHUNK_BYTES,
                actual_bytes: bad,
            })
        );
    }

    // Empty markdown
    let empty_slice = slice_markdown_chunk("", 0, None)?;
    assert!(empty_slice.done);
    assert_eq!(empty_slice.next_offset, None);
    assert_eq!(empty_slice.total_bytes, 0);
    assert_eq!(
        slice_markdown_chunk("", 1, None),
        Err(MarkdownExportError::OffsetOutOfRange {
            offset: 1,
            total_bytes: 0,
        })
    );

    // Mid-UTF-8 offset rejected
    let utf8_doc = "权🚀";
    assert_eq!(
        slice_markdown_chunk(utf8_doc, 1, Some(4)),
        Err(MarkdownExportError::InvalidUtf8Boundary { offset: 1 })
    );
    assert_eq!(
        slice_markdown_chunk(utf8_doc, utf8_doc.len() as u64, Some(4)),
        Err(MarkdownExportError::OffsetOutOfRange {
            offset: utf8_doc.len() as u64,
            total_bytes: utf8_doc.len() as u64,
        })
    );

    // Oversized max_bytes clamps cleanly to MAX_EXPORT_CHUNK_BYTES
    let big_doc = "x".repeat(MAX_EXPORT_CHUNK_BYTES + 100);
    let first = slice_markdown_chunk(&big_doc, 0, Some(1_000_000))?;
    assert_eq!(first.markdown_chunk.len(), MAX_EXPORT_CHUNK_BYTES);
    assert_eq!(first.next_offset, Some(MAX_EXPORT_CHUNK_BYTES as u64));
    assert!(!first.done);
    Ok(())
}

#[test]
fn markdown_export_proptest_lossless_utf8_chunk_reassembly_and_redaction() {
    let mut runner = proptest::test_runner::TestRunner::new(fixed_config(5));
    let strategy = (
        "[a-zA-Z0-9 权限日本語한글🚀😀\n/Users/alice/x]{0,160}",
        prop::collection::vec("[a-zA-Z0-9 权限日本語한글🚀😀\n]{0,120}", 0..=4),
        (MIN_EXPORT_CHUNK_BYTES as u64)..=(MAX_EXPORT_CHUNK_BYTES as u64),
    );
    let redactor = SecretRedactor::new();
    let res = runner.run(&strategy, |(title, bodies, max_bytes)| {
        let input = MarkdownExportInput {
            session_title: title,
            workspace_display_name: Some("ws-demo".to_owned()),
            include_tool_summaries: false,
            messages: bodies
                .into_iter()
                .enumerate()
                .map(|(idx, text)| ExportMessage {
                    seq: (idx + 1) as u64,
                    speaker: ExportMessageSpeaker::Assistant,
                    speaker_name: "Bot".to_owned(),
                    timestamp_label: String::new(),
                    text,
                    attachments: Vec::new(),
                    tool_summaries: Vec::new(),
                })
                .collect(),
        };
        let rendered = render_sanitized_markdown(&input, &redactor);
        prop_assert!(redactor.inspect(&rendered.markdown).is_ok());
        prop_assert!(rendered.suggested_filename.len() <= MAX_SUGGESTED_FILENAME_LEN);
        prop_assert!(rendered.suggested_filename.ends_with(".md"));

        let mut offset = 0u64;
        let mut reassembled = String::new();
        loop {
            let chunk = slice_markdown_chunk(&rendered.markdown, offset, Some(max_bytes));
            prop_assert!(chunk.is_ok(), "unexpected chunk error: {chunk:?}");
            let Ok(slice) = chunk else {
                break;
            };
            prop_assert_eq!(slice.offset, offset);
            prop_assert_eq!(slice.total_bytes, rendered.total_bytes);
            if !rendered.markdown.is_empty() {
                prop_assert!(!slice.markdown_chunk.is_empty());
            }
            prop_assert!(slice.markdown_chunk.len() as u64 <= max_bytes);
            reassembled.push_str(&slice.markdown_chunk);
            if slice.done {
                prop_assert_eq!(slice.next_offset, None);
                break;
            }
            let Some(next) = slice.next_offset else {
                prop_assert!(false, "non-done chunk missing next_offset");
                break;
            };
            prop_assert!(next > offset);
            offset = next;
        }
        prop_assert_eq!(&reassembled, &rendered.markdown);
        prop_assert_eq!(
            sha256(reassembled.as_bytes()).to_hex(),
            rendered.content_sha256
        );
        Ok(())
    });
    assert!(res.is_ok(), "markdown_export proptest failed: {res:?}");
}
