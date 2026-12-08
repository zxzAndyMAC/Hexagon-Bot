//! I01 / W5: exercise the real command dispatcher with an isolated OS ledger.
//! The normal test runs the scenario itself. A UI smoke can drive the same
//! fixture on stdin so each retry reads the current file through actual IPC.
use super::*;
use std::io::{BufRead, Write};
use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets};

const NAME: &str = "diagnostic_read_tests::stale_read_recovers_through_project_ipc";

#[test]
fn stale_read_recovers_through_project_ipc() {
    // diag::set_dir configures the whole process. Keep this test's injected
    // sink private even when other command tests are running concurrently.
    let interactive = std::env::var_os("HEXAGON_TEST_DIAG_STDIO").is_some();
    if !interactive && std::env::var_os("HEXAGON_TEST_DIAG_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env("HEXAGON_TEST_DIAG_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let wb = Workbench::open_evaluation_host(&root).unwrap();
    let control = open_control_at_generation(root.to_str().unwrap(), &wb, 1).unwrap();
    let identity = control.identity();
    let logs = root.join("test-logs");
    std::fs::create_dir(&logs).unwrap();
    hexagon_core::diag::set_dir(&logs);
    log::set_max_level(log::LevelFilter::Warn);
    let scope = control.diagnostic_scope();
    let note = |code| {
        hexagon_core::diag::note_scoped(
            Some(&scope),
            hexagon_core::diag::CLASS_REJECT,
            true,
            Some(PROJECT_ID),
            None,
            None,
            None,
            "read_fixture",
            code,
            std::time::Instant::now(),
        )
    };
    note("before_read_failure");
    let log = logs.join("diagnostics.jsonl");
    let saved = logs.join("saved.jsonl");
    let fail = || {
        std::fs::rename(&log, &saved).unwrap();
        std::fs::create_dir(&log).unwrap();
    };
    let restore = || {
        std::fs::remove_dir(&log).unwrap();
        std::fs::rename(&saved, &log).unwrap();
        note("after_read_retry");
    };
    let app = mock_builder()
        .manage(AppState {
            wb: Mutex::new(Some(wb)),
            conn: Mutex::new(Some(control)),
        })
        .invoke_handler(tauri::generate_handler![diagnostic_records])
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let arguments = || serde_json::json!({"project":PROJECT_ID,"class":null,"_project":identity});
    let read = |body: Value| {
        get_ipc_response(
            &window,
            tauri::webview::InvokeRequest {
                cmd: "diagnostic_records".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: tauri::ipc::InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.into(),
            },
        )
        .map(|body| body.deserialize::<serde_json::Value>().unwrap())
    };
    if interactive {
        let send = |v: Value| {
            println!("DIAG {v}");
            std::io::stdout().flush().unwrap();
        };
        send(serde_json::json!({"ready":identity}));
        for command in std::io::stdin().lock().lines().map_while(Result::ok) {
            match command.as_str() {
                body if body.starts_with('{') => {
                    send(serde_json::to_value(read(serde_json::from_str(body).unwrap())).unwrap())
                }
                "fail" => {
                    fail();
                    send(Value::Null);
                }
                "restore" => {
                    restore();
                    send(Value::Null);
                }
                "close" => break,
                _ => panic!("unknown diagnostic test command"),
            }
        }
    } else {
        assert_eq!(
            read(arguments()).unwrap()["records"][0]["code"],
            "before_read_failure"
        );
        fail();
        let error = read(arguments()).unwrap_err();
        assert!(error["message"]
            .as_str()
            .unwrap()
            .contains("diagnostic log unavailable"));
        restore();
        let result = read(arguments()).unwrap();
        assert_eq!(result["records"][0]["code"], "after_read_retry");
        assert_eq!(result["records"].as_array().unwrap().len(), 2);
    }
}
