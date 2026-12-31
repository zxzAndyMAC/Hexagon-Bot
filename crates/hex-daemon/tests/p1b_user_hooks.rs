//! Exercise the public, production evaluator after a cold daemon store open.
use hex_core::SessionPermissionMode;
use hex_daemon::{
    hooks::{HookEvalRequest, HookPreToolVerdict as Verdict, global_evaluator, run_ade_pre_tool},
    store::Store,
};
use hex_protocol::*;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn request() -> HookEvalRequest {
    HookEvalRequest {
        session_id: "test".into(),
        workspace_scope_id: None,
        workspace_path: None,
        permission_mode: SessionPermissionMode::ReadOnlyPlan,
        tool_name: "read_file".into(),
        target_path: Some("src/lib.rs".into()),
        input_json: r#"{"rel_path":"src/lib.rs"}"#.into(),
    }
}

fn run(script: &str, failure: &str, timeout: u32) -> Test<Verdict> {
    let home = tempfile::tempdir()?;
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700))?;
    let executable = home.path().join("hook");
    fs::write(&executable, format!("#!/bin/sh\n{script}\n"))?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    // Keep interpreter startup separate from first execution of a new file on external volumes.
    let spec = json!({"hook_id":"test","scope":{"kind":"user_global"},"event":"pre_tool_use",
        "tool_matcher_glob":"read_*","path_matcher_glob":"src/*.rs","command":"/bin/sh","args":[executable],
        "timeout_ms":timeout,"on_failure":failure,"enabled":true})
    .to_string();
    let store = Store::open(home.path())?;
    let policy = failure.to_owned();
    store.actor().write(move |db| {
        db.execute(
            "INSERT INTO user_hooks(hook_id,scope,event,on_failure,timeout_ms,spec_json)
            VALUES ('test','user_global','pre_tool_use',?1,?2,?3)",
            rusqlite::params![policy, timeout, spec],
        )?;
        Ok(())
    })?;
    drop(store);
    let store = Store::open(home.path())?;
    let evaluator = global_evaluator();
    assert!(evaluator.has_hooks());
    let req = request();
    let verdict = evaluator.evaluate_pre_tool(&store, &req)?;
    if matches!(verdict, Verdict::RewriteInput { .. }) {
        // No ApprovalBroker at the ADE seam. An unreviewed replacement must never escape.
        assert!(
            run_ade_pre_tool(
                &store,
                &req.session_id,
                &WorkspaceScopeId::new(""),
                home.path(),
                req.permission_mode,
                &req.tool_name,
                json!({"rel_path":"src/lib.rs"})
            )
            .is_err()
        );
    }
    Ok(verdict)
}

#[test]
fn hook_process_matrix() -> Test {
    if std::env::var_os("P1B_DEPTH_CASE").is_some() {
        assert!(!matches!(
            run("exit 0", "fail_open", 1000),
            Ok(Verdict::Allow)
        ));
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    let empty = Store::open(temp.path())?;
    assert!(!global_evaluator().has_hooks());
    let req = request();
    assert_eq!(
        global_evaluator().evaluate_pre_tool(&empty, &req)?,
        Verdict::Allow
    );
    let allow = r#"echo '{"decision":"allow"}'"#;
    let deny = format!("{allow}\necho 'Authorization: Bearer secret-value' >&2\nexit 2");
    let Verdict::Deny { reason } = run(&deny, "fail_open", 1000)? else {
        return Err("exit 2 bypass".into());
    };
    assert!(reason.len() <= 2048 && !reason.contains("secret-value"));
    assert!(matches!(
        run("exec 1>&- 2>&-\nsleep 0.08\nexit 2", "fail_open", 1500)?,
        Verdict::Deny { .. }
    ));
    for (script, closed) in [
        (allow, false),
        ("echo hello", false),
        ("exit 0", false),
        ("echo '{'", true),
        ("exit 17", true),
        ("echo '{}'", true),
    ] {
        for policy in ["fail_open", "fail_closed"] {
            assert_eq!(
                matches!(run(script, policy, 1000)?, Verdict::Deny { .. }),
                closed && policy == "fail_closed"
            );
        }
    }
    assert!(matches!(
        run(r#"echo '{"decision":"ask"}'"#, "fail_closed", 1000)?,
        Verdict::Ask { .. }
    ));
    assert!(matches!(
        run(
            r#"echo '{"decision":"allow","updatedInput":{"rel_path":"src/new.rs"}}'"#,
            "fail_closed",
            1000
        )?,
        Verdict::RewriteInput { .. }
    ));
    let mark = temp.path().join("orphan");
    let started = Instant::now();
    assert!(matches!(
        run(
            &format!("(sleep 1; touch '{}') & wait", mark.display()),
            "fail_closed",
            100
        )?,
        Verdict::Deny { .. }
    ));
    assert!(started.elapsed() < Duration::from_secs(3));
    for depth in ["1", "42", "invalid"] {
        assert!(
            Command::new(std::env::current_exe()?)
                .args(["--exact", "hook_process_matrix"])
                .env("P1B_DEPTH_CASE", "1")
                .env("HEX_HOOK_DEPTH", depth)
                .status()?
                .success()
        );
    }
    std::thread::sleep(Duration::from_millis(1100));
    assert!(!mark.exists());
    pinned_object_and_paths()?;
    Ok(())
}

fn pinned_object_and_paths() -> Test {
    let home = tempfile::tempdir()?;
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700))?;
    let path = home.path().join("pin");
    let original = "#!/bin/sh\nexit 2\n";
    fs::write(&path, original)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let spec=json!({"hook_id":"pin","scope":{"kind":"user_global"},"event":"pre_tool_use","enabled":true,"on_failure":"fail_closed","timeout_ms":500,
    "command":path,"expected_digest":hex_core::sha256(original.as_bytes()).to_hex(),"tool_matcher_glob":"*","path_matcher_glob":"src/*.rs"}).to_string();
    let store = Store::open(home.path())?;
    store.actor().write(move|db|{
        db.execute("INSERT INTO user_hooks(hook_id,scope,event,on_failure,timeout_ms,spec_json) VALUES('pin','user_global','pre_tool_use','fail_closed',500,?)",[spec])?;
        Ok(())
    })?;
    drop(store);
    let store = Store::open(home.path())?;
    let eval = global_evaluator();
    assert!(matches!(
        eval.evaluate_pre_tool(&store, &request())?,
        Verdict::Deny { .. }
    ));
    fs::remove_file(&path)?;
    nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let result = eval.evaluate_pre_tool(&store, &request());
        let _ = tx.send(matches!(result, Err(_) | Ok(Verdict::Deny { .. })));
        store
    });
    let result = rx.recv_timeout(Duration::from_secs(2));
    if result.is_err() {
        use std::os::unix::fs::OpenOptionsExt;
        let _ = fs::OpenOptions::new()
            .write(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&path);
    }
    let store = thread.join().map_err(|_| "hook thread")?;
    fs::remove_file(&path)?;
    fs::write(&path, original)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let mut req = request();
    req.target_path = None;
    for args in [
        json!({"input":{"file_path":"src/lib.rs"}}),
        json!({"arguments":{"rel_path":"x","path":"src/lib.rs"}}),
    ] {
        req.input_json = args.to_string();
        assert!(
            matches!(
                global_evaluator().evaluate_pre_tool(&store, &req)?,
                Verdict::Deny { .. }
            ),
            "unmatched {args}, FIFO {result:?}"
        );
    }
    assert_eq!(result, Ok(true));
    Ok(())
}
