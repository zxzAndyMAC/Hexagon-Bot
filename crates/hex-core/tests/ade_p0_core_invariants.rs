use hex_core::{
    SessionPermissionMode::*, condenser::SummaryContext as Frame,
    scm_worktree::reclaim_status_allows, *,
};
use hex_core::{
    condenser::*, gitignore_matcher::*, patch_engine::*, plan_anchor::*, shell_env_policy::*,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};
use std::collections::BTreeSet;

fn failure(error: impl std::fmt::Debug) -> TestCaseError {
    TestCaseError::fail(format!("{error:?}"))
}

fn fixed(seed: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(fixed(0xa201))]
    #[test]
    fn env_rebuild(name in "[a-zA-Z_0-9]{1,30}", n in any::<u32>()) {
        let dir = format!("/sdk/{n}/bin");
        let marker = format!("canary-{n}");
        let marked = format!("/cache/{marker}");
        let path = format!("::.:relative:/unknown:{dir}:/bad/../bin::{marked}:/bin:{dir}:");
        let key = format!("{name}_KEY");
        let mut redactor = SecretRedactor::new();
        redactor.register_canary(marker.clone());
        let mut input = vec![
            ("CARGO_HOME", "/cache/cargo"), ("RUSTUP_HOME", "/cache/rustup"),
            ("GOPATH", "/go:/cache/go"), ("GOMODCACHE", "/go/pkg/mod"),
            ("NVM_DIR", "/cache/nvm"), ("VOLTA_HOME", "/cache/volta"),
            ("PYENV_ROOT", "/tools/py"), ("VIRTUAL_ENV", "/tools/venv"),
            ("LANG", "en_US.UTF-8"), ("LC_ALL", "C"),
        ];
        let allowed = input.clone();
        input.extend([
            ("PATH", path.as_str()), ("DOCKER_HOST", "unix:///run/docker.sock"),
            ("HOME", "/inherited"), ("BASH_ENV", "/injected"),
            ("LANG", "sk-test12345"), ("LC_ALL", marker.as_str()),
            ("CARGO_HOME", marked.as_str()), ("NVM_DIR", "/tmp/password=bad"),
            ("VIRTUAL_ENV", "/tmp/ghp_1234567"),
        ]);
        for key in [key.as_str(), "X_TOKEN", "X_PASSWORD", "X_SECRET", "AWS_X", "GH_TOKEN",
            "OPENAI_X", "ANTHROPIC_X", "VOLC_X", "DEEPSEEK_X", "SSH_AUTH_SOCK", "KEYCHAIN"] {
            input.push((key, "/synthetic"));
        }
        let policy = ShellEnvPolicy {
            trusted_path_dirs: &[".", "relative", "/bad/../bin", &marked, &dir, "/bin"],
            approved_values: &input,
            approved_docker_host: None,
            redactor: &redactor,
        };
        let env = policy.rebuild(&input).map_err(failure)?;
        prop_assert_eq!(env.len(), allowed.len() + 1);
        prop_assert_eq!(env["PATH"].as_str(), format!("{}:/bin", dir), "trusted path");
        prop_assert!(allowed.iter().all(|&(k, v)| env[k] == v));
        prop_assert!(env.values().all(|v| !v.contains(&marker)));
        prop_assert!(policy.rebuild(&[("PATH", ":/unknown:.")]).is_err());
    }
}

proptest! {
    #![proptest_config(fixed(0xa202))]
    #[test]
    fn ignore_privacy_boundary(folder in "[a-z]{1,8}", leaf in "[a-z]{1,8}", is_dir in any::<bool>()) {
        let shield = PrivacyShield::from_hexignore("private/\n*.sealed\n!.env").map_err(failure)?;
        let git = GitignoreMatcher::parse("*\n!**\n/cache/\n!cache/keep\n**/*.tmp\n!**/ok.tmp")
            .map_err(failure)?;
        for suffix in [".env", ".ENV.local", ".git/config", ".ssh/id_rsa", "private/x",
            "x.sealed", "../x", "a//b", "a\\b", "a/./b", "x.pem"] {
            prop_assert!(!git.allows(&shield, &format!("d-{folder}/{suffix}"), is_dir), "privacy");
        }
        let path = format!("d-{folder}/x-{leaf}");
        prop_assert!(git.allows(&shield, &path, is_dir));
        prop_assert!(!git.allows(&shield, &format!("{path}.tmp"), false), "ignored");
        prop_assert!(git.allows(&shield, &format!("{path}/ok.tmp"), false), "reopened");
        prop_assert!(!git.allows(&shield, "cache/keep", false));
        prop_assert!(!git.allows(&PrivacyShield::fail_closed("invalid"), &path, is_dir));
    }
}

fn card(title: &str) -> PlanCard<'_> {
    PlanCard {
        version: PlanVersion {
            scope_id: "ws",
            session_id: "session",
            plan_id: "p1",
            revision: Revision::initial(),
        },
        approved: true,
        title,
        steps: vec![PlanStep {
            step_id: "1",
            summary: "run checks",
            completed: false,
            evidence: None,
        }],
    }
}

const SUMMARY: &str = r#"{"goal":"ship","approved_plan_ref":"p1","architecture_decisions":["pure"],"touched_files":["src/lib.rs"],"verified_tests":["unit"],"open_issues":[]}"#;

fn validate<'a>(json: &'a str, a: Frame, b: Frame) -> Result<&'a str, SummaryError> {
    validate_summary(json, a, b, &PrivacyShield::absent(), &SecretRedactor::new())
}
proptest! {
    #![proptest_config(fixed(0xa203))]
    #[test]
    fn plan_and_compaction(n in 1usize..1100, seq in any::<u64>()) {
        let goal = "测🚀".repeat(n);
        let mut plan = card(&goal);
        let version = plan.version;
        let old = plan.anchor(version, 2048).map_err(failure)?;
        let captured = SummaryContext {
            scope_id: "ws", session_id: "session", bot_id: "bot", workspace_generation: 1,
            through_seq: Seq::new(seq), masked_through_seq: None, anchor: Some(&old),
        };
        let text = old.text().to_owned();
        prop_assert!(text.starts_with("[approved plan p1 v1 0/1]\nGoal: 测"));
        prop_assert!(text.len() <= 2048);
        prop_assert!(text.len() >= goal.len().min(2045));
        prop_assert!(matches!(plan.anchor(version, text.len()-1), Err(PlanError::InsufficientBudget)));
        let json = SUMMARY.replace("ship", &goal);
        let expected = if json.len() <= 4096 { Ok(json.as_str()) } else { Err(SummaryError::TooLarge) };
        prop_assert_eq!(validate(&json, captured, captured), expected);
        prop_assert_eq!(plan.update_step(version, "1", true, "  "), Err(PlanError::InvalidEvidence));
        prop_assert_eq!(plan.update_step(version, "1", true, "exit 0"), Ok(true));
        prop_assert_eq!(plan.update_step(version, "1", true, "exit 0"), Err(PlanError::Stale));
        prop_assert_eq!(plan.update_step(plan.version, "1", true, "exit 0"), Ok(false));
        prop_assert_eq!(plan.version.revision.get(), 2);
        let new = plan.anchor(plan.version, 2048).map_err(failure)?;
        let live = SummaryContext { anchor: Some(&new), ..captured };
        prop_assert!(new.text().starts_with("[approved plan p1 v2 1/1]"));
        prop_assert_eq!(validate(SUMMARY, captured, live), Err(SummaryError::Stale));
        for _ in 0..3 {
            prop_assert_eq!(validate(SUMMARY, live, live), Ok(SUMMARY));
            let same = plan.anchor(plan.version, 2048).map_err(failure)?;
            prop_assert_eq!(same.text(), new.text());
        }
        prop_assert_eq!(old.text(), text);
    }
}

fn batch<'a>(
    files: &[PatchFile<'a>],
    id: Option<ContentDigest>,
) -> Result<PreparedBatch<'a>, BatchError> {
    let shield = PrivacyShield::absent();
    preflight_patch_batch(WorkspaceAuto, &shield, &SecretRedactor::new(), files, id)
}

fn create(path: &str) -> PatchFile<'_> {
    PatchFile {
        path,
        op: PatchOp::Create("new"),
        current: None,
        approval: PatchApproval::None,
    }
}

proptest! {
    #![proptest_config(fixed(0xa204))]
    #[test]
    fn mixed_batch(count in 3usize..=16, slot in 0usize..16, n in any::<u16>()) {
        let paths: Vec<_> = (0..count).map(|i| format!("src/{n}-{i}.rs")).collect();
        let hunks = [PatchHunk {
            old_start_hint: None, old_lines: vec!["old".into()], new_lines: vec!["next".into()],
            anchor_hashes: vec![],
        }];
        let mut files: Vec<_> = paths.iter().map(|path| create(path)).collect();
        files[1].op = PatchOp::Modify { base: "old\r\n", hunks: &hunks };
        files[1].current = Some("old\r\n");
        files[2].op = PatchOp::Delete { base: "remove" };
        files[2].current = Some("remove");
        files[2].approval = PatchApproval::Human;
        let mut bad = files.clone();
        bad[slot % count].current = Some("external");
        let before: Vec<_> = bad.iter().map(|f| f.current).collect();
        let mut published = Vec::new();
        let result = batch(&bad, None).map(|ready| published.extend(ready.changes));
        prop_assert_eq!(result, Err(BatchError::Conflict));
        prop_assert!(published.is_empty());
        prop_assert_eq!(bad.iter().map(|f| f.current).collect::<Vec<_>>(), before);
        bad = files.clone();
        bad[1].op = PatchOp::Modify { base: "other", hunks: &hunks };
        bad[1].current = Some("other");
        prop_assert!(matches!(batch(&bad, None), Err(BatchError::Hunk { .. })), "missing context");
        let ready = batch(&files, None).map_err(failure)?;
        prop_assert_eq!(ready.changes.len(), count);
        for (i, change) in ready.changes.iter().enumerate() {
            let after = match i { 1 => Some("next\r\n"), 2 => None, _ => Some("new") };
            prop_assert_eq!(change.path, paths[i].as_str());
            prop_assert_eq!(change.content.as_deref(), after);
            prop_assert_eq!(change.baseline, files[i].current.map(|s| sha256(s.as_bytes())));
            files[i].current = after;
        }
        prop_assert!(matches!(batch(&files, None), Err(BatchError::Conflict)));
        prop_assert_eq!(batch(&files, Some(sha256(b"unrelated"))).err(), Some(BatchError::Conflict));
        let retry = batch(&files, Some(ready.receipt)).map_err(failure)?;
        prop_assert!(retry.changes.is_empty());
        prop_assert_eq!(retry.receipt, ready.receipt);
        files[slot % count].current = Some("external");
        prop_assert!(matches!(batch(&files, Some(ready.receipt)), Err(BatchError::Conflict)));
    }
}

proptest! {
    #![proptest_config(fixed(0xa205))]
    #[test]
    fn reclaim_ignored_only(dir in prop::sample::select(vec![
        "node_modules", "target", ".next", ".nuxt", "dist", "build", ".venv",
        "__pycache__", ".pytest_cache", ".turbo", ".vite"]), n in any::<u16>(), leaf in "[a-z]{1,8}") {
        let ok = format!("pkg/{dir}/out/{n}.bin");
        let env = format!("pkg/{dir}/{leaf}/.env.local");
        let source = format!("src/{leaf}.rs");
        let collision = format!("{dir}-backup/{n}.bin");
        let proofs = BTreeSet::from([ok.as_str(), env.as_str(), source.as_str(), collision.as_str()]);
        let shield = PrivacyShield::absent();
        let status = format!("!! {ok}\n");
        prop_assert!(reclaim_status_allows(&status, &proofs, &shield));
        prop_assert!(!reclaim_status_allows(&status, &BTreeSet::new(), &shield));
        let allowed = |code: &str, path: &str| {
            reclaim_status_allows(&format!("{status}{code} {path}\n"), &proofs, &shield)
        };
        prop_assert!([&env, &source, &collision].iter().all(|p| !allowed("!!", p)));
        prop_assert!(!allowed("??", &source));
        for code in ["??", " M", "M ", "A ", "UU", " D", "?? ", "!!?"] {
            prop_assert!(!allowed(code, &ok));
        }
    }
}

#[test]
fn docker_requires_separate_clean_endpoint() -> Result<(), NoTrustedPath> {
    for (endpoint, allowed) in [
        ("tcp://localhost:2375", true),
        ("unix:///run/docker.sock", true),
        ("unix:///home/dev/.docker/run/docker.sock", true),
        ("ssh://user:pass@host", false),
        ("tcp://host:2375?auth=x", false),
        ("unix:///private/../run/socket", false),
    ] {
        let input = [("PATH", "/bin"), ("DOCKER_HOST", endpoint), ("LANG", "C")];
        let policy = ShellEnvPolicy {
            trusted_path_dirs: &["/bin"],
            approved_values: &[],
            approved_docker_host: Some(endpoint),
            redactor: &SecretRedactor::new(),
        };
        let env = policy.rebuild(&input)?;
        let host = env.get("DOCKER_HOST").map(String::as_str);
        assert_eq!(host, allowed.then_some(endpoint));
        assert!(!env.contains_key("LANG"));
    }
    Ok(())
}

#[test]
fn git_patterns_and_directory_boundaries() -> Result<(), GitignoreError> {
    let git = GitignoreMatcher::parse(
        "# comment\n/root/\nobj/**\n!obj/keep\na/**/z?.[ch]\n\\!x\nlogs/\n!logs/\nlogs/*.tmp",
    )?;
    let shield = PrivacyShield::absent();
    for path in "/abs root/a obj/x a/z1.c a/b/c/z2.h !x logs/a.tmp".split_whitespace() {
        assert!(!git.allows(&shield, path, false), "{path}");
    }
    for path in "root obj/keep sub/root/a obj2/x a/z1.rs logs/a".split_whitespace() {
        assert!(git.allows(&shield, path, false), "{path}");
    }
    assert!(!git.allows(&shield, "root", true));
    assert!(GitignoreMatcher::parse("[").is_err());
    Ok(())
}

#[test]
fn anchor_rejects_bad_identity_evidence_and_revision() {
    use PlanError::*;
    let mut plan = card("ship");
    let v = plan.version;
    let mut wrong = [v; 3];
    wrong[0].scope_id = "other";
    wrong[1].session_id = "other";
    wrong[2].plan_id = "other";
    for version in wrong {
        assert_eq!(plan.anchor(version, 2048).err(), Some(Stale));
    }
    plan.approved = false;
    assert!(matches!(plan.anchor(v, 2048), Err(Unapproved)));
    plan.approved = true;
    assert_eq!(plan.update_step(v, "2", true, "ok"), Err(Invalid));
    plan.steps.push(plan.steps[0]);
    assert!(matches!(plan.anchor(v, 2048), Err(Invalid)));
    plan.steps.truncate(1);
    plan.version.revision = Revision::new(u64::MAX);
    let max = plan.version;
    assert_eq!(plan.update_step(max, "1", true, "ok"), Err(Stale));
    assert!(!plan.steps[0].completed);
    plan.steps[0].completed = true;
    assert_eq!(plan.anchor(plan.version, 2048).err(), Some(InvalidEvidence));
}

#[test]
fn six_fields_and_serialized_byte_limit() {
    let ctx = SummaryContext {
        scope_id: "ws",
        session_id: "s",
        bot_id: "b",
        workspace_generation: 1,
        through_seq: Seq::new(1),
        masked_through_seq: None,
        anchor: None,
    };
    let json = SUMMARY.replace("p1", "");
    let padding = "x".repeat(4096 - json.len() - 1);
    let exact = json.replace("ship", &format!("测\\n{padding}"));
    assert_eq!(exact.len(), 4096);
    assert_eq!(validate(&exact, ctx, ctx), Ok(exact.as_str()));
    let excess = format!("{exact} ");
    assert_eq!(validate(&excess, ctx, ctx), Err(SummaryError::TooLarge));
    for bad in [
        json.replace("goal", "objective"),
        json.replace("ship", " "),
        json.replace("[]", "[true]"),
        json.replace("[\"unit\"]", "\"unit\""),
        json.replace("src/lib.rs", ".env"),
        json.replace("ship", "sk-\\u0074est1234"),
        json.replace('{', "{\"goal\":\"other\","),
        json.replace('{', "{\"extra\":0,"),
        json.replace(",\"open_issues\":[]", ""),
        SUMMARY.to_owned(),
    ] {
        assert!(validate(&bad, ctx, ctx).is_err());
    }
    let mut newer = ctx;
    newer.through_seq = Seq::new(2);
    assert_eq!(validate(&json, ctx, newer), Err(SummaryError::Stale));
}

#[test]
fn pinned_scope_recency_and_stable_tie_at_token_cap() {
    let mut ids = DeterministicIdGen::new(100, 1);
    let user = MemoryScope::UserPreference;
    let bot = MemoryScope::BotExperience(BotId::generate(&mut ids));
    let group = MemoryScope::GroupConvention(GroupId::generate(&mut ids));
    let ws = MemoryScope::Workspace(WorkspaceScopeId::from_digest(sha256(b"ws")));
    let item = |id, scope, pinned, ms, tokens| MemoryCandidate {
        id,
        scope,
        pinned,
        updated_at: TimestampMs::new(ms),
        tokens,
    };
    let mut inputs = vec![
        item("u", user, false, 5, 1),
        item("b", bot, false, 4, 1),
        item("w2", ws, false, 1, 1),
        item("g", group, false, 3, 1),
        item("w1", ws, false, 1, 1),
        item("p", user, true, 0, 2043),
        item("w3", ws, false, 2, 1),
    ];
    let selected = select_memories(inputs.clone());
    inputs.reverse();
    assert_eq!(selected, select_memories(inputs));
    assert_eq!(selected.iter().map(|m| m.tokens).sum::<u32>(), 2048);
    let names: Vec<_> = selected.iter().map(|m| m.id).collect();
    assert_eq!(names, ["p", "w3", "w1", "w2", "g", "b"]);
    for n in [0, 2049, u32::MAX] {
        assert!(select_memories(vec![item("x", user, true, 1, n)]).is_empty());
    }
}

#[test]
fn protected_receipts_survive_actual_masking() {
    use ObservationKind::*;
    let mut entries = std::array::from_fn::<_, 11, _>(|i| MaskCandidate {
        seq: Seq::new(i as u64 + 1),
        tool_name: "check".into(),
        target_label: "src".into(),
        raw_text: "x".repeat(2048),
        spool_ref: None,
        retain_across_windows: false,
    });
    entries[0].retain_observation(HumanDiffComment);
    entries[1].retain_observation(KeyFailureDiagnostic);
    entries[2].retain_observation(ApprovedPlanReceipt);
    entries[3].retain_observation(HumanDecision);
    for entry in &mut entries {
        entry.retain_observation(Ordinary);
    }
    let report = mask_batch(&entries, 90, 100, None);
    assert_eq!(report.masked_count, 1);
    assert!(report.entries[4].was_masked);
    for (after, before) in report.entries.iter().zip(&entries).take(4) {
        assert_eq!(after.text, before.raw_text);
    }
}

#[test]
fn patch_denials_and_batch_bounds() -> Result<(), hex_core::HexignoreError> {
    let one = create("src/a");
    assert!(batch(&[one], None).is_ok());
    for bad in [&[][..], &[one; 17][..]] {
        assert_eq!(batch(bad, None).err(), Some(BatchError::FileCount));
    }
    for path in "src/a src/A src/a/b .git/x .hexignore ../a /a .env".split_whitespace() {
        assert!(batch(&[one, create(path)], None).is_err());
    }
    let shield = PrivacyShield::from_hexignore("private/")?;
    let redactor = SecretRedactor::new();
    let check = |mode, f| preflight_patch_batch(mode, &shield, &redactor, &[f], None).err();
    let hidden = check(FullAutonomy, create("private/x"));
    assert!(matches!(hidden, Some(BatchError::Privacy(_))));
    let denied = Some(BatchError::Permission);
    assert_eq!(check(ControlledApproval, one), denied);
    let mut file = one;
    file.approval = PatchApproval::Human;
    assert_eq!(check(ReadOnlyPlan, file), denied);
    file.op = PatchOp::Delete { base: "data" };
    file.current = Some("data");
    file.approval = PatchApproval::Scoped;
    assert_eq!(check(FullAutonomy, file), denied);
    Ok(())
}

#[test]
fn malformed_and_sensitive_ignored_entries_fail_closed() {
    let shield = PrivacyShield::absent();
    assert!(reclaim_status_allows("", &BTreeSet::new(), &shield));
    let allows =
        |path: &str| reclaim_status_allows(&format!("!! {path}"), &BTreeSet::from([path]), &shield);
    assert!(allows("target/") && allows("node_modules/pkg/out.js"));
    for path in "target target// target/../x target/.env target/a/.npmrc target/x.pem \
                 dist/credentials.txt misc/a \"target/file\""
        .split_whitespace()
    {
        assert!(!allows(path), "{path}");
    }
    assert!(!allows("target/x\r"));
}
