use core::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use hex_core::{
    AI_DIAG_CLUSTER_THRESHOLD, AUTO_STASH_MESSAGE, BRANCH_SWITCH_LOCK_ORDER, BranchSwitchPlan,
    BranchSwitchRequest, DiagBudgetPolicy, DiagCacheWarmth, DiagTier, DiagToolchainKind,
    DropBatchBudgetInput, FAST_TIER_BUDGET_MS, FuzzyMatcher, FuzzyRankKey,
    INCREMENTAL_COLD_BUDGET_MS, INCREMENTAL_WARM_BUDGET_MS, LOCK_LEVEL_CHECKOUT,
    LOCK_LEVEL_COMMON_DIR, LOCK_LEVEL_WORKTREE_LEASE, MAX_DIAG_BUDGET_MS,
    MAX_DROP_BATCH_TOTAL_BYTES, MAX_DROP_RECURSION_DEPTH, MAX_DROP_SINGLE_FILE_BYTES,
    MAX_DROP_TOP_LEVEL_ITEMS, MAX_DROP_TOTAL_FILES, MAX_FUZZY_QUERY_CHARS, MAX_SYMLINK_HOPS,
    MIN_DIAG_BUDGET_MS, ScmPolicyError, TextHighlightRange, TreePolicyError, WorktreeLeaseTarget,
    budget_ms, check_drop_batch_budget, cmp_fuzzy_rank, evaluate_branch_switch,
    evict_cache_entries_lru, has_ancestor_inode_cycle, next_keep_both_name, plan_multi_root_leases,
    plan_toolchain_schedule, resolve_symlink_chain, should_cluster_with_ai, tier_for,
    validate_cat_file_spec, validate_git_branch_name, validate_rename_operation,
    validate_trash_operation, validate_workspace_rel_path,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed(seed: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

fn arb_unicode_path() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            "src",
            "crates",
            "UiView",
            "foo_bar",
            "a-b.rs",
            "测试",
            "🚀app",
            "𠀀doc",
            "CamelCase",
            "index.tsx",
            "file.md",
        ]),
        1..=6,
    )
    .prop_map(|parts| parts.join("/"))
}

fn arb_toolchain() -> impl Strategy<Value = DiagToolchainKind> {
    prop::sample::select(vec![
        DiagToolchainKind::JsTsFast,
        DiagToolchainKind::PythonFast,
        DiagToolchainKind::Rust,
        DiagToolchainKind::TypeScript,
        DiagToolchainKind::PythonType,
        DiagToolchainKind::Go,
        DiagToolchainKind::Swift,
    ])
}

fn arb_warmth() -> impl Strategy<Value = DiagCacheWarmth> {
    prop::sample::select(vec![DiagCacheWarmth::Cold, DiagCacheWarmth::Warm])
}

proptest! {
    #![proptest_config(fixed(0x3801))]
    #[test]
    fn fuzzy_match_unicode_highlights_and_total_order(
        path in arb_unicode_path(),
        query in "[a-zA-Z0-9_./测🚀𠀀 -]{0,20}",
        s1 in any::<i32>(),
        s2 in any::<i32>(),
        s3 in any::<i32>(),
        b1 in any::<bool>(),
        b2 in any::<bool>(),
        b3 in any::<bool>(),
        p2 in arb_unicode_path(),
        p3 in arb_unicode_path(),
    ) {
        let mut matcher = FuzzyMatcher::with_capacity(MAX_FUZZY_QUERY_CHARS, 256);
        let mut hl_a = Vec::with_capacity(64);
        let mut hl_b = Vec::with_capacity(64);

        let r1 = matcher.match_path_into(&query, &path, &mut hl_a);
        let r2 = matcher.match_path_into(&query, &path, &mut hl_b);
        prop_assert_eq!(r1, r2);
        prop_assert_eq!(&hl_a, &hl_b);

        if r1.is_some() {
            let mut prev_end: Option<u32> = None;
            for range in &hl_a {
                prop_assert!(range.is_valid_for_text(&path), "invalid UTF-16 range {range:?} for {path}");
                if let Some(pe) = prev_end {
                    prop_assert!(range.start_utf16 > pe, "ranges must be strictly ascending & merged");
                }
                prev_end = Some(range.end_utf16);
            }
        }

        let k1 = FuzzyRankKey { score: s1, rel_path: &path, recent_boost: b1 };
        let k2 = FuzzyRankKey { score: s2, rel_path: &p2, recent_boost: b2 };
        let k3 = FuzzyRankKey { score: s3, rel_path: &p3, recent_boost: b3 };
        prop_assert_eq!(cmp_fuzzy_rank(&k1, &k1), Ordering::Equal);
        prop_assert_eq!(cmp_fuzzy_rank(&k1, &k2), cmp_fuzzy_rank(&k2, &k1).reverse());
        let o12 = cmp_fuzzy_rank(&k1, &k2);
        let o23 = cmp_fuzzy_rank(&k2, &k3);
        let o13 = cmp_fuzzy_rank(&k1, &k3);
        if o12 != Ordering::Greater && o23 != Ordering::Greater {
            prop_assert_ne!(o13, Ordering::Greater);
        }
    }
}

proptest! {
    #![proptest_config(fixed(0x3802))]
    #[test]
    fn scm_worktree_lease_order_symlink_bounds_and_injection(
        roots in prop::collection::vec(("[a-z]{1,6}", "[a-z]{1,6}"), 1..=8),
        include_checkout in any::<bool>(),
        valid_hops in 0usize..=MAX_SYMLINK_HOPS,
        over_hops in (MAX_SYMLINK_HOPS + 1)..=55usize,
        bad_char in prop::sample::select(vec!['\n', '\r', '\0', ' ', '~', '^', ':', '?', '*', '[', '\\']),
        prefix in "[a-z]{1,6}",
        suffix in "[a-z]{1,6}",
    ) {
        let targets: Vec<WorktreeLeaseTarget> = roots
            .iter()
            .map(|(repo, wt)| WorktreeLeaseTarget {
                canonical_common_dir: format!("/repos/{repo}/.git"),
                canonical_worktree: format!("/worktrees/{repo}-{wt}"),
            })
            .collect();
        let mut reversed = targets.clone();
        reversed.reverse();
        let mut duplicated = targets.clone();
        duplicated.extend(targets.iter().cloned());

        let plan_a = plan_multi_root_leases(&targets, include_checkout);
        let plan_b = plan_multi_root_leases(&reversed, include_checkout);
        let plan_c = plan_multi_root_leases(&duplicated, include_checkout);
        prop_assert_eq!(&plan_a, &plan_b);
        prop_assert_eq!(&plan_a, &plan_c);

        for pair in plan_a.windows(2) {
            prop_assert!(
                (pair[0].lock_level, pair[0].canonical_path.as_bytes())
                    < (pair[1].lock_level, pair[1].canonical_path.as_bytes())
            );
        }
        let max_level = if include_checkout { LOCK_LEVEL_CHECKOUT } else { LOCK_LEVEL_WORKTREE_LEASE };
        prop_assert!(plan_a.iter().all(|a| a.lock_level >= LOCK_LEVEL_COMMON_DIR && a.lock_level <= max_level));

        let mut ok_links = BTreeMap::new();
        for i in 0..valid_hops {
            ok_links.insert(format!("/s/{i}"), format!("/s/{}", i + 1));
        }
        let resolved = resolve_symlink_chain("/s/0", MAX_SYMLINK_HOPS, |p| ok_links.get(p).cloned());
        prop_assert_eq!(resolved, Ok(format!("/s/{valid_hops}")));

        let mut too_many = BTreeMap::new();
        for i in 0..over_hops {
            too_many.insert(format!("/o/{i}"), format!("/o/{}", i + 1));
        }
        prop_assert_eq!(
            resolve_symlink_chain("/o/0", MAX_SYMLINK_HOPS, |p| too_many.get(p).cloned()),
            Err(ScmPolicyError::SymlinkHopLimitExceeded { max_hops: MAX_SYMLINK_HOPS })
        );

        let bad_branch = format!("{prefix}{bad_char}{suffix}");
        let dash_branch = format!("-{prefix}");
        let dotdot_branch = format!("{prefix}..{suffix}");
        let reflog_branch = format!("{prefix}@{{{suffix}}}");
        let lock_branch = format!("{prefix}.lock");
        let nl_spec = format!("HEAD:{prefix}\n{suffix}");
        let dash_spec = format!("-{prefix}:src/a.rs");
        let trav_spec = format!("HEAD:../{prefix}");
        prop_assert!(validate_git_branch_name(&bad_branch).is_err());
        prop_assert!(validate_git_branch_name(&dash_branch).is_err());
        prop_assert!(validate_git_branch_name(&dotdot_branch).is_err());
        prop_assert!(validate_git_branch_name(&reflog_branch).is_err());
        prop_assert!(validate_git_branch_name(&lock_branch).is_err());

        prop_assert!(validate_cat_file_spec(&nl_spec).is_err());
        prop_assert!(validate_cat_file_spec(&dash_spec).is_err());
        prop_assert!(validate_cat_file_spec(&trav_spec).is_err());
    }
}

proptest! {
    #![proptest_config(fixed(0x3803))]
    #[test]
    fn diag_budget_bounds_schedule_order_and_lru(
        kind in arb_toolchain(),
        warmth in arb_warmth(),
        override_ms in prop::option::of(any::<u64>()),
        detected in prop::collection::vec(arb_toolchain(), 0..=14),
        entries in prop::collection::vec(("[a-z]{1,6}", 0u64..10_000, 0u64..1_000), 0..=16),
        max_bytes in 0u64..20_000,
    ) {
        let ms = budget_ms(kind, warmth, override_ms);
        prop_assert!((MIN_DIAG_BUDGET_MS..=MAX_DIAG_BUDGET_MS).contains(&ms));
        let policy_ms = DiagBudgetPolicy::default().budget_ms_for(kind, warmth, override_ms);
        prop_assert_eq!(ms, policy_ms);

        let sched = plan_toolchain_schedule(&detected, warmth);
        let mut rev = detected.clone();
        rev.reverse();
        prop_assert_eq!(&sched, &plan_toolchain_schedule(&rev, warmth));
        let unique_kinds: BTreeSet<_> = sched.iter().map(|s| s.kind).collect();
        prop_assert_eq!(unique_kinds.len(), sched.len());
        let mut seen_incremental = false;
        for run in &sched {
            prop_assert_eq!(run.tier, tier_for(run.kind));
            if run.tier == DiagTier::Incremental {
                seen_incremental = true;
            } else {
                prop_assert!(!seen_incremental, "Fast tier must precede Incremental tier");
            }
            prop_assert!((MIN_DIAG_BUDGET_MS..=MAX_DIAG_BUDGET_MS).contains(&run.timeout_ms));
        }

        // Deduplicate keys so remaining-byte check maps uniquely by key.
        let mut dedup = BTreeMap::new();
        for (k, sz, ts) in entries {
            dedup.entry(k).or_insert((sz, ts));
        }
        let unique_entries: Vec<(String, u64, u64)> =
            dedup.into_iter().map(|(k, (sz, ts))| (k, sz, ts)).collect();
        let evicted = evict_cache_entries_lru(&unique_entries, max_bytes);
        let evicted_set: BTreeSet<&str> = evicted.iter().map(String::as_str).collect();
        let remaining: u128 = unique_entries
            .iter()
            .filter(|(k, _, _)| !evicted_set.contains(k.as_str()))
            .map(|(_, sz, _)| u128::from(*sz))
            .sum();
        prop_assert!(remaining <= u128::from(max_bytes));
    }
}

proptest! {
    #![proptest_config(fixed(0x3804))]
    #[test]
    fn workspace_tree_policy_paths_renames_and_keep_both(
        base in prop::sample::select(vec![
            "report.md", ".gitignore", "v1.0", "archive.tar.gz", "报告🚀.txt", "doc (1).md",
            "UPPER.RS", "noext",
        ]),
        is_dir in any::<bool>(),
        occupied_count in 0usize..=8,
        dir_a in "[a-z]{1,6}",
        dir_b in "[a-z]{1,6}",
    ) {
        let mut existing = BTreeSet::new();
        existing.insert(base.to_ascii_lowercase());
        for i in 1..=occupied_count {
            if let Ok(prev) = next_keep_both_name(base, is_dir, |cand| existing.contains(&cand.to_ascii_lowercase())) {
                prop_assert!(validate_workspace_rel_path(&prev, false).is_ok());
                prop_assert!(prev.len() <= 255);
                prop_assert!(!prev.eq_ignore_ascii_case(".git"));
                prop_assert!(!existing.contains(&prev.to_ascii_lowercase()));
                existing.insert(prev.to_ascii_lowercase());
            } else {
                prop_assert!(false, "next_keep_both_name must succeed for small collision sets");
            }
            let _ = i;
        }

        let parent = format!("{dir_a}/{dir_b}");
        let child = format!("{dir_a}/{dir_b}/nested");
        let apfs_child = format!("{}/{}/nested", dir_a.to_ascii_uppercase(), dir_b);
        prop_assert_eq!(validate_rename_operation(&parent, &parent), Err(TreePolicyError::IdenticalRenameTarget));
        prop_assert_eq!(validate_rename_operation(&parent, &child), Err(TreePolicyError::RenameIntoDescendant));
        prop_assert_eq!(validate_rename_operation(&parent, &apfs_child), Err(TreePolicyError::RenameIntoDescendant));

        for forbidden in [".git", ".GIT", ".Git/config", "sub/.gIt/HEAD", "../escape", "/abs/path", "a\\b", "C:drive"] {
            prop_assert!(validate_workspace_rel_path(forbidden, false).is_err());
            prop_assert!(validate_trash_operation(forbidden).is_err());
        }
    }
}

#[test]
fn fuzzy_match_zero_alloc_scoring_and_surrogate_pairs() {
    let mut matcher = FuzzyMatcher::with_capacity(MAX_FUZZY_QUERY_CHARS, 256);
    let mut hl = Vec::with_capacity(64);
    let initial_cap = hl.capacity();

    let emoji_path = "src/🚀_ui/𠀀_App.tsx";
    let score = matcher.match_path_into("🚀app", emoji_path, &mut hl);
    assert!(score.is_some());
    assert_eq!(hl.capacity(), initial_cap);
    assert!(hl.iter().all(|r| r.is_valid_for_text(emoji_path)));
    assert_eq!(
        hl[0],
        TextHighlightRange {
            start_utf16: 4,
            end_utf16: 6
        }
    );

    assert_eq!(matcher.match_path_into("   ", emoji_path, &mut hl), Some(0));
    assert!(hl.is_empty());

    let overlong = "a".repeat(MAX_FUZZY_QUERY_CHARS + 1);
    assert_eq!(
        matcher.match_path_into(&overlong, "a".repeat(200).as_str(), &mut hl),
        None
    );

    let base_hit = matcher.match_path("app", "dir/sub/app.rs").map(|r| r.score);
    let dir_hit = matcher
        .match_path("app", "app/sub/other.rs")
        .map(|r| r.score);
    assert!(base_hit > dir_hit);

    let camel_hit = matcher
        .match_path("fm", "src/fuzzyMatch.rs")
        .map(|r| r.score);
    let mid_hit = matcher.match_path("fm", "src/xfxmx.rs").map(|r| r.score);
    assert!(camel_hit > mid_hit);
}

#[test]
fn scm_branch_switch_symlink_cycle_and_cat_file_regressions() {
    let mut cycle = BTreeMap::new();
    cycle.insert("/a".to_owned(), "/b".to_owned());
    cycle.insert("/b".to_owned(), "/a".to_owned());
    assert_eq!(
        resolve_symlink_chain("/a", MAX_SYMLINK_HOPS, |p| cycle.get(p).cloned()),
        Err(ScmPolicyError::SymlinkCycleDetected)
    );

    let valid_sha1 = "0123456789abcdef0123456789abcdef01234567";
    let valid_sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert!(validate_cat_file_spec(valid_sha1).is_ok());
    assert!(validate_cat_file_spec(valid_sha256).is_ok());
    assert!(validate_cat_file_spec("HEAD:crates/hex-core/src/lib.rs").is_ok());
    assert!(validate_cat_file_spec("v38/core-combined:README.md").is_ok());
    assert!(validate_cat_file_spec("deadbeef").is_err());

    let req = BranchSwitchRequest {
        branch_name: "v38/core-combined".to_owned(),
        stash_dirty: false,
        has_active_turn: false,
        has_pending_write_batch: false,
    };
    assert_eq!(
        evaluate_branch_switch(&req),
        Ok(BranchSwitchPlan::SwitchNonForce {
            branch: "v38/core-combined".to_owned(),
            requires_checkout_lock_order: BRANCH_SWITCH_LOCK_ORDER,
        })
    );
    assert_eq!(
        BRANCH_SWITCH_LOCK_ORDER,
        [
            LOCK_LEVEL_COMMON_DIR,
            LOCK_LEVEL_WORKTREE_LEASE,
            LOCK_LEVEL_CHECKOUT
        ]
    );

    let stash_req = BranchSwitchRequest {
        stash_dirty: true,
        ..req.clone()
    };
    assert_eq!(
        evaluate_branch_switch(&stash_req),
        Ok(BranchSwitchPlan::AutoStashThenSwitch {
            branch: "v38/core-combined".to_owned(),
            stash_message: AUTO_STASH_MESSAGE,
            requires_checkout_lock_order: BRANCH_SWITCH_LOCK_ORDER,
        })
    );
    assert_eq!(
        evaluate_branch_switch(&BranchSwitchRequest {
            has_active_turn: true,
            ..req.clone()
        }),
        Err(ScmPolicyError::ActiveTurnConflict)
    );
    assert_eq!(
        evaluate_branch_switch(&BranchSwitchRequest {
            has_pending_write_batch: true,
            ..req
        }),
        Err(ScmPolicyError::ActiveTurnConflict)
    );
}

#[test]
fn diag_budget_and_tree_policy_exact_boundaries() -> Result<(), TreePolicyError> {
    assert_eq!(
        budget_ms(DiagToolchainKind::JsTsFast, DiagCacheWarmth::Cold, None),
        FAST_TIER_BUDGET_MS
    );
    assert_eq!(
        budget_ms(DiagToolchainKind::Rust, DiagCacheWarmth::Cold, None),
        INCREMENTAL_COLD_BUDGET_MS
    );
    assert_eq!(
        budget_ms(DiagToolchainKind::Rust, DiagCacheWarmth::Warm, None),
        INCREMENTAL_WARM_BUDGET_MS
    );
    assert!(!should_cluster_with_ai(AI_DIAG_CLUSTER_THRESHOLD - 1));
    assert!(should_cluster_with_ai(AI_DIAG_CLUSTER_THRESHOLD));

    assert_eq!(validate_workspace_rel_path("", true)?, "");
    assert_eq!(
        validate_workspace_rel_path("", false),
        Err(TreePolicyError::EmptyPath)
    );
    assert_eq!(
        validate_trash_operation(""),
        Err(TreePolicyError::RootTrashForbidden)
    );
    assert_eq!(
        validate_trash_operation("."),
        Err(TreePolicyError::RootTrashForbidden)
    );
    assert!(validate_rename_operation("dir", "dir2").is_ok());
    for ch in ['\0', '\n', '\u{200B}', '\u{202E}', '\u{2066}', '\u{FEFF}'] {
        assert_eq!(
            validate_workspace_rel_path(&format!("src/a{ch}b.rs"), false),
            Err(TreePolicyError::ForbiddenCharacter)
        );
    }

    assert!(has_ancestor_inode_cycle(
        (1, 42),
        &[(1, 10), (1, 42), (1, 99)]
    ));
    assert!(!has_ancestor_inode_cycle((1, 42), &[(1, 10), (2, 42)]));

    let ok_budget = DropBatchBudgetInput {
        top_level_items: MAX_DROP_TOP_LEVEL_ITEMS,
        max_depth: MAX_DROP_RECURSION_DEPTH,
        total_files: MAX_DROP_TOTAL_FILES,
        max_single_file_bytes: MAX_DROP_SINGLE_FILE_BYTES,
        total_bytes: MAX_DROP_BATCH_TOTAL_BYTES,
    };
    assert!(check_drop_batch_budget(&ok_budget).is_ok());
    assert_eq!(
        check_drop_batch_budget(&DropBatchBudgetInput {
            top_level_items: MAX_DROP_TOP_LEVEL_ITEMS + 1,
            ..ok_budget
        }),
        Err(TreePolicyError::DropTopLevelLimitExceeded)
    );
    assert_eq!(
        check_drop_batch_budget(&DropBatchBudgetInput {
            max_depth: MAX_DROP_RECURSION_DEPTH + 1,
            ..ok_budget
        }),
        Err(TreePolicyError::DropDepthLimitExceeded)
    );
    assert_eq!(
        check_drop_batch_budget(&DropBatchBudgetInput {
            total_files: MAX_DROP_TOTAL_FILES + 1,
            ..ok_budget
        }),
        Err(TreePolicyError::DropFileCountLimitExceeded)
    );
    assert_eq!(
        check_drop_batch_budget(&DropBatchBudgetInput {
            max_single_file_bytes: MAX_DROP_SINGLE_FILE_BYTES + 1,
            ..ok_budget
        }),
        Err(TreePolicyError::DropSingleFileTooLarge)
    );
    assert_eq!(
        check_drop_batch_budget(&DropBatchBudgetInput {
            total_bytes: MAX_DROP_BATCH_TOTAL_BYTES + 1,
            ..ok_budget
        }),
        Err(TreePolicyError::DropBatchTotalTooLarge)
    );

    // UTF-8 multibyte truncation boundary near 255 bytes must never panic or exceed 255 bytes.
    let long_cjk = format!("{}.md", "测".repeat(84)); // 252 + 3 = 255 bytes
    let renamed = next_keep_both_name(&long_cjk, false, |_| false)?;
    assert!(renamed.len() <= 255);
    assert!(renamed.ends_with(" (1).md"));
    assert_eq!(next_keep_both_name("v1.0", true, |_| false)?, "v1.0 (1)");
    assert_eq!(
        next_keep_both_name(".gitignore", false, |_| false)?,
        ".gitignore (1)"
    );
    assert_eq!(
        next_keep_both_name("report.md", false, |c| c
            .eq_ignore_ascii_case("report (1).md"))?,
        "report (2).md"
    );
    Ok(())
}
