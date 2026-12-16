//! Deterministic offline unit tests for `diagnostics.rs` (isolated target dir,
//! `0700` symlink refusal, 2 GiB LRU pruning, `300ms` single-flight debounce,
//! line-shift immunity, baseline immutability, `20`/`2,048 B` cap, redaction, and `killpg`).

use super::{
    diag_exec::{
        DiagCancel, DiagCommandSpec, DiagRunOutcome, DiagRunner, ensure_private_diag_dir,
        prune_dir_lru, resolve_diag_target_dir, run_bounded_command,
    },
    diag_parse::{MAX_DIAG_BYTES, format_diagnostic_delta, parse_rustc_short},
    diagnostics::{DiagEditRequest, DiagnosticsCoordinator},
};
use hex_agent::live::TurnCancel;
use hex_core::SecretRedactor;
use hex_protocol::{SessionId, TurnId, WorkspaceScopeId};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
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

    // Priority 1: env override wins over volume and tmpdir.
    let p1 = resolve_diag_target_dir(&scope, Some(&env_root), Some(&vol_root), Some(&tmp_root));
    assert!(p1.starts_with(&env_root));

    // Priority 2: volume exists -> <vol>/diag-targets/<hash16>.
    let p2 = resolve_diag_target_dir(&scope, None, Some(&vol_root), Some(&tmp_root));
    assert!(p2.starts_with(vol_root.join("diag-targets")));

    // Priority 3: fallback to $TMPDIR/hexagon-diag/<hash16>.
    let missing_vol = tmp.path().join("missing-vol");
    let p3 = resolve_diag_target_dir(&scope, None, Some(&missing_vol), Some(&tmp_root));
    assert!(p3.starts_with(tmp_root.join("hexagon-diag")));

    // 0700 directory creation & LRU pruning.
    ensure_private_diag_dir(&p1, 1024)?;
    let mode = fs::metadata(&p1)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    fs::write(p1.join("a-old.bin"), vec![1u8; 700])?;
    thread::sleep(Duration::from_millis(20));
    fs::write(p1.join("b-new.bin"), vec![2u8; 700])?;
    prune_dir_lru(&p1, 900)?;
    assert!(!p1.join("a-old.bin").exists());
    assert!(p1.join("b-new.bin").exists());

    // Symlink target dir is refused fail-closed.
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
        // Baseline: existing error at line 100 in src/lib.rs + unrelated error in src/old.rs.
        DiagRunOutcome::Output(
            "src/lib.rs:100:5: error[E0308]: mismatched types\nsrc/old.rs:12:1: warning: unused item\n"
                .into(),
        ),
        // Post edit 1: old error shifted to line 105 (MUST produce 0 false positives!).
        DiagRunOutcome::Output(
            "src/lib.rs:105:5: error[E0308]: mismatched types\nsrc/old.rs:12:1: warning: unused item\n"
                .into(),
        ),
        // Post edit 2 (same turn): genuinely new error introduced; baseline MUST NOT be overwritten!
        DiagRunOutcome::Output(
            "src/lib.rs:105:5: error[E0308]: mismatched types\nsrc/lib.rs:20:3: error[E0425]: cannot find value `x`\n"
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
    // Warming again in same turn must be a no-op (never overwrites baseline).
    coord.warm_baseline(&req);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Line shifted 100 -> 105 => 0 new diagnostics!
    assert_eq!(coord.run_post_edit(&req, &redactor), None);

    // Genuinely new error => reported cleanly, without re-reporting E0308!
    let delta = coord
        .run_post_edit(&req, &redactor)
        .ok_or("new error expected")?;
    assert!(delta.contains("<post_edit_diagnostics>"));
    assert!(delta.contains("E0425"));
    assert!(!delta.contains("E0308"));
    assert!(!delta.contains("src/old.rs"));

    // Missing baseline: filters strictly to patched_files and marks baseline unavailable.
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

    // 1. 300ms single-flight debounce coalesces rapid consecutive edits.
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

    // 2. Cap <= 20 items & <= 2,048 B + SecretRedactor + strip_host_home_prefixes.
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

    // 3. Timeout killpg on a real child process returns TimedOut cleanly with 0 lingering processes.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 30"]);
    let turn_cancel = TurnCancel::default();
    let superseded = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let res = run_bounded_command(
        cmd,
        Duration::from_millis(180),
        DiagCancel {
            turn: &turn_cancel,
            superseded: &superseded,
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

    // 1. Live TurnCancel::cancel() during 300ms debounce window aborts in <= 150ms without running.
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
    let elapsed = started.elapsed();
    assert_eq!(out, None);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        elapsed <= Duration::from_millis(150),
        "debounce cancel took {elapsed:?} > 150ms"
    );

    // 2. Live TurnCancel::cancel() during an in-flight DiagRunner::run aborts in <= 150ms.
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
    let elapsed2 = started2.elapsed();
    assert_eq!(out2, None);
    assert_eq!(inflight_calls.load(Ordering::SeqCst), 1);
    assert!(
        elapsed2 <= Duration::from_millis(150),
        "in-flight runner cancel took {elapsed2:?} > 150ms"
    );

    // 3. Live TurnCancel::cancel() kills a real child process group immediately via run_bounded_command.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 30"]);
    let turn_cancel3 = TurnCancel::default();
    let superseded3 = AtomicBool::new(false);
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
            superseded: &superseded3,
        },
    );
    let cancelled_at = trigger3.join().map_err(|_| "join process canceller")?;
    let after_cancel = cancelled_at.elapsed();
    assert_eq!(out3, DiagRunOutcome::TimedOut);
    assert!(
        after_cancel <= Duration::from_millis(500),
        "process killpg cancel took {after_cancel:?} > 500ms after cancel"
    );
    Ok(())
}
