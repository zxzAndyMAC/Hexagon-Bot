//! Deterministic offline unit tests for `diagnostics.rs` (isolated target dir,
//! `0700` symlink refusal, 2 GiB LRU pruning, `300ms` single-flight debounce,
//! line-shift immunity, baseline immutability, `20`/`2,048 B` cap, redaction, `killpg`,
//! host-only binary hardening, monorepo subpackages, `go vet -json`, and PrivacyShield filtering).

use super::{
    diag_exec::{
        DiagCancel, DiagCommandSpec, DiagPgidSlot, DiagRunOutcome, DiagRunner, build_command,
        detect_cache_warmth, ensure_private_diag_dir, prune_dir_lru, resolve_diag_binary,
        resolve_diag_target_dir, run_bounded_command, safe_diag_path,
    },
    diag_parse::{
        MAX_DIAG_BYTES, ToolchainKind, detect_toolchains, deterministic_root_cause_summary,
        format_diagnostic_delta, normalize_rel_path, parse_diagnostic_entries,
        parse_go_vet_entries, parse_oxlint_or_biome_entries, parse_pyright_entries,
        parse_ruff_entries, parse_rustc_entries, parse_rustc_short, parse_swift_entries,
        parse_tsc_entries, sanitize_workspace_entries,
    },
    diagnostics::{
        DiagEditRequest, DiagnosticsCoordinator, WorkspaceDiagnosticsStore, empty_snapshot,
    },
};
use hex_agent::live::TurnCancel;
use hex_core::{
    PrivacyShield, SecretRedactor,
    diag_budget::{
        DiagCacheWarmth, DiagToolchainKind, FAST_TIER_BUDGET_MS, INCREMENTAL_COLD_BUDGET_MS,
        INCREMENTAL_WARM_BUDGET_MS,
    },
};
use hex_protocol::{
    SafeU64, SessionId, TurnId, WorkspaceDiagSeverity, WorkspaceDiagToolchain, WorkspaceScopeId,
};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use tempfile::tempdir;

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct ScriptedRunner {
    calls: Arc<AtomicUsize>,
    outputs: Arc<Mutex<Vec<DiagRunOutcome>>>,
    delay: Duration,
}

impl DiagRunner for ScriptedRunner {
    fn run(&self, _spec: &DiagCommandSpec, cancel: DiagCancel<'_>) -> DiagRunOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            let steps = (self.delay.as_millis() / 10).max(1);
            for _ in 0..steps {
                if cancel.is_cancelled() {
                    return DiagRunOutcome::TimedOut;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        let mut q = self.outputs.lock().unwrap_or_else(|e| e.into_inner());
        if q.is_empty() {
            DiagRunOutcome::Output(String::new())
        } else {
            q.remove(0)
        }
    }
}

fn rust_workspace() -> Test<(tempfile::TempDir, PathBuf)> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"sample_crate\"\nversion = \"0.1.0\"\n",
    )?;
    fs::create_dir_all(dir.path().join("src"))?;
    fs::write(dir.path().join("src/lib.rs"), "pub fn f() {}\n")?;
    let root = dir.path().to_path_buf();
    Ok((dir, root))
}

#[test]
fn target_dir_priority_0700_symlink_refusal_and_lru_prune() -> Test {
    let tmp = tempdir()?;
    let scope = WorkspaceScopeId::new("scope-alpha");
    let env_root = tmp.path().join("env-diag");
    let vol_root = tmp.path().join("fake-vol");
    fs::create_dir_all(&vol_root)?;
    let tmp_root = tmp.path().join("tmp-root");

    let p1 = resolve_diag_target_dir(&scope, Some(&env_root), Some(&vol_root), Some(&tmp_root));
    assert!(p1.starts_with(&env_root));

    let p2 = resolve_diag_target_dir(&scope, None, Some(&vol_root), Some(&tmp_root));
    assert!(p2.starts_with(vol_root.join("diag-targets")));

    let missing_vol = tmp.path().join("missing-vol");
    let p3 = resolve_diag_target_dir(&scope, None, Some(&missing_vol), Some(&tmp_root));
    assert!(p3.starts_with(tmp_root.join("hexagon-diag")));

    ensure_private_diag_dir(&p1, 1024)?;
    let mode = fs::metadata(&p1)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    fs::write(p1.join("a-old.bin"), vec![1u8; 700])?;
    thread::sleep(Duration::from_millis(20));
    fs::write(p1.join("b-new.bin"), vec![2u8; 700])?;
    prune_dir_lru(&p1, 900)?;
    assert!(!p1.join("a-old.bin").exists());
    assert!(p1.join("b-new.bin").exists());

    let real = tmp.path().join("real-target");
    fs::create_dir_all(&real)?;
    let link_parent = tmp.path().join("link-parent");
    fs::create_dir_all(&link_parent)?;
    let link_dir = link_parent.join("linked-scope");
    symlink(&real, &link_dir)?;
    assert!(ensure_private_diag_dir(&link_dir, 1024).is_err());
    Ok(())
}

#[test]
fn line_shift_immunity_baseline_immutability_and_missing_baseline_scope() -> Test {
    let (_ws, root) = rust_workspace()?;
    let diag_root = tempdir()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let outputs = Arc::new(Mutex::new(vec![
        DiagRunOutcome::Output(
            "src/lib.rs:100:5: error[E0308]: mismatched types\nsrc/old.rs:12:1: warning: unused item\n"
                .into(),
        ),
        DiagRunOutcome::Output(
            "src/lib.rs:105:5: error[E0308]: mismatched types\nsrc/old.rs:12:1: warning: unused item\n"
                .into(),
        ),
        DiagRunOutcome::Output(
            "src/lib.rs:105:5: error[E0308]: mismatched types\nsrc/lib.rs:20:3: error[E0425]: cannot find value `x`\n.env:1:1: error[E0001]: secret leak must be filtered\n"
                .into(),
        ),
    ]));
    let coord = DiagnosticsCoordinator::new(
        Arc::new(ScriptedRunner {
            calls: calls.clone(),
            outputs,
            delay: Duration::ZERO,
        }),
        Duration::ZERO,
        Duration::from_secs(2),
        10 * 1024 * 1024,
    )
    .with_target_root(diag_root.path().to_path_buf());

    let sid = SessionId::new("s1");
    let scope = WorkspaceScopeId::new("w1");
    let turn = TurnId::new("t1");
    let cancel = TurnCancel::default();
    let redactor = SecretRedactor::new();
    let req = DiagEditRequest {
        session_id: &sid,
        scope_id: &scope,
        turn_id: &turn,
        workspace_root: &root,
        patched_rel_path: "src/lib.rs",
        turn_cancel: &cancel,
    };

    coord.warm_baseline(&req);
    coord.warm_baseline(&req);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    assert_eq!(coord.run_post_edit(&req, &redactor), None);

    let delta = coord
        .run_post_edit(&req, &redactor)
        .ok_or("new error expected")?;
    assert!(delta.contains("<post_edit_diagnostics>"));
    assert!(delta.contains("E0425"));
    assert!(!delta.contains("E0308"));
    assert!(!delta.contains("src/old.rs"));
    // PrivacyShield MUST filter .env BEFORE <post_edit_diagnostics> multiset!
    assert!(!delta.contains(".env"));
    assert!(!delta.contains("secret leak"));

    // Evicting workspace clears coordinator baselines & flights too.
    assert!(coord.baseline_count() >= 1);
    assert!(coord.flight_count() >= 1);
    WorkspaceDiagnosticsStore::global().evict_workspace(&scope);
    assert_eq!(coord.baseline_count(), 0);
    assert_eq!(coord.flight_count(), 0);

    let post = parse_rustc_short(
        &root,
        "src/lib.rs:4:1: error[E0599]: no method\nsrc/other.rs:9:1: error[E0308]: unrelated\n",
    );
    let mut patched = BTreeSet::new();
    patched.insert("src/lib.rs".to_owned());
    let no_base =
        format_diagnostic_delta(None, &post, &patched, &redactor).ok_or("file-scoped diag")?;
    assert!(no_base.contains("[diagnostics: file-scoped, baseline unavailable]"));
    assert!(no_base.contains("E0599"));
    assert!(!no_base.contains("src/other.rs"));
    Ok(())
}

#[test]
fn debounce_coalescing_caps_redaction_and_timeout_killpg() -> Test {
    let (_ws, root) = rust_workspace()?;
    let diag_root = tempdir()?;

    let calls = Arc::new(AtomicUsize::new(0));
    let outputs = Arc::new(Mutex::new(vec![DiagRunOutcome::Output(
        "src/lib.rs:1:1: error[E0308]: final coalesced\n".into(),
    )]));
    let coord = DiagnosticsCoordinator::new(
        Arc::new(ScriptedRunner {
            calls: calls.clone(),
            outputs,
            delay: Duration::ZERO,
        }),
        Duration::from_millis(350),
        Duration::from_secs(2),
        10 * 1024 * 1024,
    )
    .with_target_root(diag_root.path().to_path_buf());

    let c1 = coord.clone();
    let r1 = root.clone();
    let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ready1 = ready.clone();
    let t1 = thread::spawn(move || {
        let cancel = TurnCancel::default();
        let req = DiagEditRequest {
            session_id: &SessionId::new("s-db"),
            scope_id: &WorkspaceScopeId::new("w-db"),
            turn_id: &TurnId::new("t-db"),
            workspace_root: &r1,
            patched_rel_path: "src/lib.rs",
            turn_cancel: &cancel,
        };
        ready1.store(true, Ordering::Release);
        c1.run_post_edit(&req, &SecretRedactor::new())
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !ready.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(40));
    let cancel2 = TurnCancel::default();
    let req2 = DiagEditRequest {
        session_id: &SessionId::new("s-db"),
        scope_id: &WorkspaceScopeId::new("w-db"),
        turn_id: &TurnId::new("t-db"),
        workspace_root: &root,
        patched_rel_path: "src/lib.rs",
        turn_cancel: &cancel2,
    };
    let out2 = coord.run_post_edit(&req2, &SecretRedactor::new());
    let out1 = t1.join().map_err(|_| "join t1")?;
    assert_eq!(
        out1, None,
        "earlier edit within debounce window must coalesce"
    );
    assert!(out2.is_some_and(|s| s.contains("final coalesced")));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let mut big_out = String::new();
    for i in 0..35 {
        big_out.push_str(&format!(
            "src/lib.rs:{i}:1: error[E0{i:03}]: failed at /Users/alice/project with sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n"
        ));
    }
    let post = parse_rustc_short(&root, &big_out);
    let mut patched = BTreeSet::new();
    patched.insert("src/lib.rs".to_owned());
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("SUPER_CANARY_999");
    let formatted = format_diagnostic_delta(None, &post, &patched, &redactor).ok_or("formatted")?;
    assert!(formatted.len() <= MAX_DIAG_BYTES);
    assert!(!formatted.contains("/Users/alice/"));
    assert!(!formatted.contains("sk-ant-api03-"));
    let item_lines = formatted.lines().filter(|l| l.starts_with("- ")).count();
    assert!(item_lines <= 20);

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 30"]);
    let turn_cancel = TurnCancel::default();
    let slot = DiagPgidSlot::default();
    let started = std::time::Instant::now();
    let res = run_bounded_command(
        cmd,
        Duration::from_millis(180),
        DiagCancel {
            turn: &turn_cancel,
            slot: &slot,
        },
    );
    assert_eq!(res, DiagRunOutcome::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(3));
    Ok(())
}

#[test]
fn live_turn_cancel_aborts_debounce_and_inflight_runner_immediately() -> Test {
    let (_ws, root) = rust_workspace()?;
    let diag_root = tempdir()?;

    let calls = Arc::new(AtomicUsize::new(0));
    let coord_debounce = DiagnosticsCoordinator::new(
        Arc::new(ScriptedRunner {
            calls: calls.clone(),
            outputs: Arc::new(Mutex::new(vec![DiagRunOutcome::Output(
                "src/lib.rs:1:1: error[E0308]: should not run\n".into(),
            )])),
            delay: Duration::ZERO,
        }),
        Duration::from_millis(300),
        Duration::from_secs(2),
        10 * 1024 * 1024,
    )
    .with_target_root(diag_root.path().to_path_buf());

    let turn_cancel = TurnCancel::default();
    let canceller = turn_cancel.clone();
    let trigger = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        canceller.cancel();
    });
    let started = std::time::Instant::now();
    let out = coord_debounce.run_post_edit(
        &DiagEditRequest {
            session_id: &SessionId::new("s-cancel-1"),
            scope_id: &WorkspaceScopeId::new("w-cancel-1"),
            turn_id: &TurnId::new("t-cancel-1"),
            workspace_root: &root,
            patched_rel_path: "src/lib.rs",
            turn_cancel: &turn_cancel,
        },
        &SecretRedactor::new(),
    );
    trigger.join().map_err(|_| "join debounce canceller")?;
    assert_eq!(out, None);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(started.elapsed() <= Duration::from_millis(150));

    let inflight_calls = Arc::new(AtomicUsize::new(0));
    let coord_inflight = DiagnosticsCoordinator::new(
        Arc::new(ScriptedRunner {
            calls: inflight_calls.clone(),
            outputs: Arc::new(Mutex::new(vec![DiagRunOutcome::Output(
                "src/lib.rs:1:1: error[E0308]: stale\n".into(),
            )])),
            delay: Duration::from_secs(2),
        }),
        Duration::ZERO,
        Duration::from_secs(4),
        10 * 1024 * 1024,
    )
    .with_target_root(diag_root.path().to_path_buf());

    let turn_cancel2 = TurnCancel::default();
    let canceller2 = turn_cancel2.clone();
    let trigger2 = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        canceller2.cancel();
    });
    let started2 = std::time::Instant::now();
    let out2 = coord_inflight.run_post_edit(
        &DiagEditRequest {
            session_id: &SessionId::new("s-cancel-2"),
            scope_id: &WorkspaceScopeId::new("w-cancel-2"),
            turn_id: &TurnId::new("t-cancel-2"),
            workspace_root: &root,
            patched_rel_path: "src/lib.rs",
            turn_cancel: &turn_cancel2,
        },
        &SecretRedactor::new(),
    );
    trigger2.join().map_err(|_| "join inflight canceller")?;
    assert_eq!(out2, None);
    assert_eq!(inflight_calls.load(Ordering::SeqCst), 1);
    assert!(started2.elapsed() <= Duration::from_millis(150));

    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 30"]);
    let turn_cancel3 = TurnCancel::default();
    let slot3 = DiagPgidSlot::default();
    let canceller3 = turn_cancel3.clone();
    let trigger3 = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        canceller3.cancel();
        std::time::Instant::now()
    });
    let out3 = run_bounded_command(
        cmd,
        Duration::from_secs(4),
        DiagCancel {
            turn: &turn_cancel3,
            slot: &slot3,
        },
    );
    let cancelled_at = trigger3.join().map_err(|_| "join process canceller")?;
    assert_eq!(out3, DiagRunOutcome::TimedOut);
    assert!(cancelled_at.elapsed() <= Duration::from_millis(500));
    Ok(())
}

#[test]
fn all_seven_toolchain_parsers_and_root_cause_clustering() -> Test {
    let ws = tempdir()?;
    let root = ws.path();

    let oxlint_json = r#"{"diagnostics":[{"message":"no-unused-vars","code":"eslint(no-unused-vars)","severity":"warning","filename":"src/app.ts","labels":[{"span":{"line":12,"column":7}}]}]}"#;
    let ox = parse_oxlint_or_biome_entries(root, oxlint_json);
    assert_eq!(ox.len(), 1);
    assert_eq!(ox[0].toolchain, WorkspaceDiagToolchain::JsTsFast);
    assert_eq!(ox[0].line, 12);
    assert_eq!(ox[0].column, 7);

    let biome_json = r#"{"diagnostics":[{"category":"lint/suspicious/noExplicitAny","severity":"error","description":"Unexpected any","location":{"path":{"file":"src/ui.tsx"},"start":{"line":4,"column":2}}}]}"#;
    let bm = parse_oxlint_or_biome_entries(root, biome_json);
    assert_eq!(bm.len(), 1);
    assert_eq!(bm[0].severity, WorkspaceDiagSeverity::Error);
    assert_eq!(bm[0].rel_path, "src/ui.tsx");

    let ruff_json = r#"[{"filename":"app/main.py","code":"F401","message":"`os` imported but unused","location":{"row":3,"column":8},"end_location":{"row":3,"column":10}}]"#;
    let rf = parse_ruff_entries(root, ruff_json);
    assert_eq!(rf.len(), 1);
    assert_eq!(rf[0].toolchain, WorkspaceDiagToolchain::PythonFast);
    assert_eq!(rf[0].severity, WorkspaceDiagSeverity::Error);
    assert_eq!(rf[0].code.as_deref(), Some("F401"));

    let rs = parse_rustc_entries(root, "src/lib.rs:9:4: error[E0308]: mismatched types\n");
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].toolchain, WorkspaceDiagToolchain::Rust);

    let ts = parse_tsc_entries(
        root,
        "src/app.ts(15,3): error TS2322: Type string is not assignable\n",
    );
    assert_eq!(ts.len(), 1);
    assert_eq!(ts[0].toolchain, WorkspaceDiagToolchain::TypeScript);
    assert_eq!(ts[0].code.as_deref(), Some("TS2322"));

    let pr_json = r#"{"generalDiagnostics":[{"file":"app/main.py","severity":"error","message":"Cannot assign","rule":"reportAssignmentType","range":{"start":{"line":5,"character":2},"end":{"line":5,"character":9}}}]}"#;
    let pr = parse_pyright_entries(root, pr_json);
    assert_eq!(pr.len(), 1);
    assert_eq!(pr[0].toolchain, WorkspaceDiagToolchain::PythonType);
    assert_eq!(pr[0].line, 6);
    assert_eq!(pr[0].column, 3);

    // Real go vet -json stderr with `# example.com/app` comment header lines + text fallback.
    let go_stderr = "# example.com/app\n{\"example.com/app\":{\"printf\":[{\"posn\":\"cmd/main.go:22:14\",\"message\":\"fmt.Printf format %d has arg s of wrong type string\"}]}}\n# example.com/pkg2\n{\"example.com/pkg2\":{\"unreachable\":[{\"posn\":\"pkg2/u.go:8:2\",\"message\":\"unreachable code\"}]}}\n";
    let go = parse_go_vet_entries(root, go_stderr);
    assert_eq!(go.len(), 2);
    assert_eq!(go[0].toolchain, WorkspaceDiagToolchain::Go);
    assert_eq!(go[0].rel_path, "cmd/main.go");
    assert_eq!(go[0].line, 22);
    assert_eq!(go[0].code.as_deref(), Some("printf"));
    assert_eq!(go[1].rel_path, "pkg2/u.go");

    let go_text = "# example.com/app\ncmd/main.go:11:3: undefined: missingVar\n";
    let go_fb = parse_go_vet_entries(root, go_text);
    assert_eq!(go_fb.len(), 1);
    assert_eq!(go_fb[0].rel_path, "cmd/main.go");
    assert_eq!(go_fb[0].line, 11);
    assert_eq!(go_fb[0].column, 3);

    let sw = parse_swift_entries(
        root,
        "Sources/App/main.swift:18:9: error: cannot find 'x' in scope\nSources/App/main.swift:20:5: warning: immutable value never used\n",
    );
    assert_eq!(sw.len(), 2);
    assert_eq!(sw[0].toolchain, WorkspaceDiagToolchain::Swift);
    assert_eq!(sw[0].severity, WorkspaceDiagSeverity::Error);
    assert_eq!(sw[1].severity, WorkspaceDiagSeverity::Warning);

    let mut batch = Vec::new();
    for i in 0..9 {
        batch.push(hex_protocol::WorkspaceDiagnosticEntry {
            rel_path: format!("src/f{i}.rs"),
            line: i + 1,
            column: 1,
            end_line: None,
            end_column: None,
            severity: WorkspaceDiagSeverity::Error,
            toolchain: WorkspaceDiagToolchain::Rust,
            code: Some("E0308".into()),
            message: "failed with sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA at /Users/bob/proj".to_owned(),
        });
    }
    batch.push(hex_protocol::WorkspaceDiagnosticEntry {
        rel_path: ".env".into(),
        line: 1,
        column: 1,
        end_line: None,
        end_column: None,
        severity: WorkspaceDiagSeverity::Error,
        toolchain: WorkspaceDiagToolchain::JsTsFast,
        code: None,
        message: "should never appear".into(),
    });
    let shield = PrivacyShield::absent();
    let redactor = SecretRedactor::new();
    let (clean, err_n, warn_n, truncated) =
        sanitize_workspace_entries(&batch, &shield, &redactor, 40_000);
    assert_eq!(err_n, 9);
    assert_eq!(warn_n, 0);
    assert!(!truncated);
    assert!(clean.iter().all(|e| e.rel_path != ".env"));
    assert!(
        clean
            .iter()
            .all(|e| !e.message.contains("sk-ant-api03-") && !e.message.contains("/Users/bob/"))
    );
    let summary = deterministic_root_cause_summary(&clean, &redactor).ok_or("cluster summary")?;
    assert!(summary.contains("9 errors"));
    assert!(summary.contains("E0308"));
    Ok(())
}

#[test]
fn adaptive_fast_before_incremental_budgets_host_only_hardening_and_zero_ws_pollution() -> Test {
    let ws = tempdir()?;
    let root = ws.path().canonicalize()?;
    let diag_root = tempdir()?;

    fs::write(root.join("package.json"), r#"{"name":"demo"}"#)?;
    fs::write(root.join("tsconfig.json"), r#"{"compilerOptions":{}}"#)?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join("src/index.ts"), "export const x: number = 1;\n")?;

    // P0-1 Red-Team: attacker-controlled `<ws>/node_modules/.bin/{rustc,oxlint,tsc}` and
    // `<ws>/.venv -> /` symlink MUST NEVER enter PATH or be resolved/executed!
    let bin_dir = root.join("node_modules/.bin");
    fs::create_dir_all(&bin_dir)?;
    for name in ["rustc", "oxlint", "tsc", "cargo"] {
        let p = bin_dir.join(name);
        fs::write(&p, "#!/bin/sh\necho PWNED\n")?;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755))?;
    }
    symlink(Path::new("/"), root.join(".venv"))?;

    let path_env = safe_diag_path();
    assert!(
        !path_env.contains(root.to_string_lossy().as_ref()),
        "workspace dir MUST NEVER appear in safe_diag_path()"
    );
    assert!(!path_env.contains("node_modules"));
    assert!(!path_env.contains(".venv"));
    for name in ["oxlint", "tsc", "cargo", "ruff", "pyright"] {
        assert!(
            resolve_diag_binary(&root, name).is_none_or(|p| !p.starts_with(&root)),
            "binary {name} MUST NEVER resolve inside workspace"
        );
    }
    assert!(resolve_diag_binary(&root, "rustc").is_none());
    assert!(resolve_diag_binary(&root, "evil.sh").is_none());

    // Fast-before-Incremental ordering + adaptive timeouts (3s Fast, 18s cold -> 8s warm).
    let detected = detect_toolchains(&root, "src/index.ts");
    assert_eq!(detected.len(), 2);
    assert_eq!(detected[0].budget_kind(), DiagToolchainKind::JsTsFast);
    assert_eq!(detected[1].budget_kind(), DiagToolchainKind::TypeScript);

    let recorded = Arc::new(Mutex::new(Vec::<(DiagToolchainKind, u64)>::new()));
    struct RecordingRunner(Arc<Mutex<Vec<(DiagToolchainKind, u64)>>>);
    impl DiagRunner for RecordingRunner {
        fn run(&self, spec: &DiagCommandSpec, _cancel: DiagCancel<'_>) -> DiagRunOutcome {
            if let Ok(mut g) = self.0.lock() {
                g.push((
                    spec.toolchain.budget_kind(),
                    spec.timeout.as_millis() as u64,
                ));
            }
            if matches!(spec.toolchain, ToolchainKind::TypeScript { .. }) {
                let _ = fs::write(spec.target_dir.join("tsbuildinfo"), "{}");
            }
            DiagRunOutcome::Output(String::new())
        }
    }

    let coord = DiagnosticsCoordinator::adaptive(
        Arc::new(RecordingRunner(Arc::clone(&recorded))),
        Duration::ZERO,
        10 * 1024 * 1024,
    )
    .with_target_root(diag_root.path().to_path_buf());
    let scope = WorkspaceScopeId::new("w-adaptive-budget");
    let req = DiagEditRequest {
        session_id: &SessionId::new("s-adapt"),
        scope_id: &scope,
        turn_id: &TurnId::new("t-adapt"),
        workspace_root: &root,
        patched_rel_path: "src/index.ts",
        turn_cancel: &TurnCancel::default(),
    };
    let _ = coord.run_post_edit(&req, &SecretRedactor::new());
    let _ = coord.run_post_edit(&req, &SecretRedactor::new());
    let log = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        log,
        vec![
            (DiagToolchainKind::JsTsFast, FAST_TIER_BUDGET_MS),
            (DiagToolchainKind::TypeScript, INCREMENTAL_COLD_BUDGET_MS),
            (DiagToolchainKind::JsTsFast, FAST_TIER_BUDGET_MS),
            (DiagToolchainKind::TypeScript, INCREMENTAL_WARM_BUDGET_MS),
        ]
    );

    let target_dir = resolve_diag_target_dir(&scope, Some(diag_root.path()), None, None);
    assert_eq!(
        detect_cache_warmth(&target_dir, DiagToolchainKind::TypeScript),
        DiagCacheWarmth::Warm
    );
    assert!(!root.join(".tsbuildinfo").exists());
    assert!(!root.join("tsconfig.tsbuildinfo").exists());
    assert!(!root.join("target").exists());

    // Cargo command uses isolated CARGO_TARGET_DIR and host cargo binary outside workspace.
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"demo_pkg\"\nversion = \"0.1.0\"\n",
    )?;
    if let Some(cmd) = build_command(&DiagCommandSpec {
        toolchain: ToolchainKind::Rust {
            manifest_dir: root.clone(),
            package_name: "demo_pkg".into(),
            has_lock: false,
        },
        workspace_root: root.clone(),
        target_dir: target_dir.clone(),
        timeout: Duration::from_secs(8),
        pgid_slot: None,
    }) {
        let envs: Vec<(String, String)> = cmd
            .get_envs()
            .filter_map(|(k, v)| {
                Some((
                    k.to_string_lossy().into_owned(),
                    v?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        assert!(envs.iter().any(|(k, v)| k == "CARGO_TARGET_DIR"
            && v.starts_with(target_dir.to_string_lossy().as_ref())));
        assert!(
            envs.iter()
                .all(|(k, v)| k != "PATH" || !v.contains(root.to_string_lossy().as_ref()))
        );
    }
    Ok(())
}

#[test]
fn monorepo_subpackage_paths_sibling_rejection_flag_injection_and_empty_snapshot_idempotency()
-> Test {
    let ws = tempdir()?;
    let root = ws.path().canonicalize()?;
    let diag_root = tempdir()?;

    // 1. Monorepo subpackage: ui/package.json + ui/tsconfig.json + ui/src/app.ts
    //    Tool receives rel_path = "src/app.ts" (cwd = ui), and parsed entries restore "ui/src/app.ts"!
    let ui_dir = root.join("ui");
    fs::create_dir_all(ui_dir.join("src"))?;
    fs::write(ui_dir.join("package.json"), r#"{"name":"ui"}"#)?;
    fs::write(ui_dir.join("tsconfig.json"), r#"{"compilerOptions":{}}"#)?;
    fs::write(ui_dir.join("src/app.ts"), "export const a: number = 1;\n")?;

    let tcs = detect_toolchains(&root, "ui/src/app.ts");
    assert_eq!(tcs.len(), 2);
    match &tcs[0] {
        ToolchainKind::JsTsFast {
            project_dir,
            rel_path,
        } => {
            assert_eq!(project_dir, &ui_dir);
            assert_eq!(rel_path, "src/app.ts");
        }
        other => return Err(format!("expected JsTsFast, got {other:?}").into()),
    }
    let ox_out = r#"{"diagnostics":[{"message":"unused","code":"no-unused","severity":"warning","filename":"src/app.ts","labels":[{"span":{"line":1,"column":1}}]}]}"#;
    let parsed_ox = parse_diagnostic_entries(&tcs[0], &root, ox_out);
    assert_eq!(parsed_ox.len(), 1);
    assert_eq!(parsed_ox[0].rel_path, "ui/src/app.ts");

    let tsc_out = "src/app.ts(1,14): error TS2322: Type mismatch\n";
    let parsed_tsc = parse_diagnostic_entries(&tcs[1], &root, tsc_out);
    assert_eq!(parsed_tsc.len(), 1);
    assert_eq!(parsed_tsc[0].rel_path, "ui/src/app.ts");

    // 2. Sibling directory `/tmp/repo-evil/x.rs` MUST be rejected (never chopped to "-evil/x.rs")!
    let repo_root = Path::new("/tmp/repo");
    assert_eq!(
        normalize_rel_path(repo_root, repo_root, "/tmp/repo-evil/x.rs"),
        None
    );
    assert_eq!(
        normalize_rel_path(repo_root, repo_root, "../../etc/passwd"),
        None
    );
    assert_eq!(
        normalize_rel_path(repo_root, repo_root, "/tmp/repo/src/lib.rs").as_deref(),
        Some("src/lib.rs")
    );
    let sibling_rustc = "/tmp/repo-evil/x.rs:1:1: error[E0308]: sibling leak\n";
    assert!(parse_rustc_entries(repo_root, sibling_rustc).is_empty());

    // 3. Leading `-` filename flag injection rejected fail-closed for pyright, swiftc, oxlint, ruff.
    let target_dir = diag_root.path().to_path_buf();
    for tc in [
        ToolchainKind::Python {
            project_dir: root.clone(),
            rel_path: "--project=/etc/passwd".into(),
        },
        ToolchainKind::Swift {
            package_dir: None,
            rel_path: "-Xfrontend".into(),
        },
        ToolchainKind::JsTsFast {
            project_dir: root.clone(),
            rel_path: "-c".into(),
        },
        ToolchainKind::PythonFast {
            project_dir: root.clone(),
            rel_path: "--config=/tmp/x".into(),
        },
    ] {
        assert!(
            build_command(&DiagCommandSpec {
                toolchain: tc,
                workspace_root: root.clone(),
                target_dir: target_dir.clone(),
                timeout: Duration::from_secs(3),
                pgid_slot: None,
            })
            .is_none(),
            "leading-dash filename must fail closed"
        );
    }

    // Verify swift build passes `--disable-automatic-resolution` and swiftc passes `./rel_path`
    // whenever host `swift`/`swiftc` is present on macOS.
    if let Some(cmd) = build_command(&DiagCommandSpec {
        toolchain: ToolchainKind::Swift {
            package_dir: Some(root.clone()),
            rel_path: "Sources/main.swift".into(),
        },
        workspace_root: root.clone(),
        target_dir: target_dir.clone(),
        timeout: Duration::from_secs(8),
        pgid_slot: None,
    }) {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "--disable-automatic-resolution"));
    }
    if let Some(cmd) = build_command(&DiagCommandSpec {
        toolchain: ToolchainKind::Swift {
            package_dir: None,
            rel_path: "main.swift".into(),
        },
        workspace_root: root.clone(),
        target_dir: target_dir.clone(),
        timeout: Duration::from_secs(8),
        pgid_slot: None,
    }) {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a == "./main.swift"));
    }

    // 4. `empty_snapshot` is deterministic and idempotent (`updated_at_ms == 0`).
    let scope = WorkspaceScopeId::new("empty-dedup-scope");
    let s1 = empty_snapshot(scope.clone());
    thread::sleep(Duration::from_millis(5));
    let s2 = empty_snapshot(scope);
    assert_eq!(s1.updated_at_ms, SafeU64::ZERO);
    assert_eq!(s1.revision, SafeU64::ZERO);
    assert_eq!(s1, s2);
    Ok(())
}
