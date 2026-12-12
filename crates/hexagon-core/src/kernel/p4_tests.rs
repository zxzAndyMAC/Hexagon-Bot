//! R1-P4 崩溃/恢复矩阵（spec §6 mandatory matrix）。
//!
//! 结构（spec §6.1）：真实 subprocess 崩溃，不用单进程模拟重启——
//! child 是本测试 binary 的 `p4_crash_child` 入口（HEXAGON_R1_CRASH_HARNESS=1
//! 门控），到达注入点后由 crash hook exit(73)；parent 用同一 SQLite
//! project copy 重启 runtime（新 incarnation），ScanRecovery 在启动时
//! 自动运行，然后按矩阵行断言。
//!
//! oracle 分级（spec §5.1/§6.1）：kernel_* durable rows 是业务事实；
//! fixture_exec.log/provider_calls.jsonl/token log 是 instrumentation，
//! 只服务断言不伪装业务事实。

use super::fixture::FixtureLayout;
use super::golden::{golden_script, wait_kernel_turn};
use super::runtime::{KernelRuntime, RuntimeConfig, ToolExecConfig};
use crate::provider::{ChatRequest, ChatResponse, ModelProvider, ScriptedProvider};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

// ---------- instrumentation：provider 消费记录（spec §6.1） ----------

/// 每次脚本消费与 terminal outcome 追加 provider_calls.jsonl——进程死亡
/// 后 parent 可读区分旧 attempt 的 pop/outcome 与新 attempt 的 pop/outcome。
struct RecordingProvider {
    inner: ScriptedProvider,
    log_path: std::path::PathBuf,
    tag: String,
    pop_count: AtomicU64,
    write_lock: Mutex<()>,
}

impl RecordingProvider {
    fn new(script: Vec<ChatResponse>, log_path: std::path::PathBuf, tag: &str) -> Arc<Self> {
        Arc::new(Self {
            inner: ScriptedProvider::new(script),
            log_path,
            tag: tag.into(),
            pop_count: AtomicU64::new(0),
            write_lock: Mutex::new(()),
        })
    }

    fn append(&self, phase: &str, detail: Value) {
        let _g = self.write_lock.lock().unwrap();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            use std::io::Write;
            let line = json!({
                "incarnation": self.tag,
                "phase": phase,
                "detail": detail,
            });
            let _ = writeln!(f, "{line}");
        }
    }

    fn pops(&self) -> u64 {
        self.pop_count.load(Ordering::SeqCst)
    }
}

impl ModelProvider for RecordingProvider {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, crate::provider::ProviderError> {
        let seq = self.pop_count.fetch_add(1, Ordering::SeqCst) + 1;
        let req_sha = crate::kernel::canon::sha256_hex(
            crate::kernel::canon::canonical_string(&json!({
                "messages": req.messages.len(),
                "tools": req.tools.len(),
            }))
            .unwrap_or_default()
            .as_bytes(),
        );
        self.append("pop", json!({"seq": seq, "request_digest": req_sha}));
        let outcome = self.inner.complete(req);
        match &outcome {
            Ok(_) => self.append("outcome", json!({"seq": seq, "status": "ok"})),
            Err(e) => self.append(
                "outcome",
                json!({"seq": seq, "status": "error", "class": format!("{e:?}")}),
            ),
        }
        outcome
    }
}

// ---------- 共享 fixture 构造 ----------

fn fixture_tool_defs() -> Vec<crate::provider::ToolDef> {
    let read: Arc<dyn crate::tools::Tool> = Arc::new(crate::tools::FsRead);
    let write: Arc<dyn crate::tools::Tool> = Arc::new(
        crate::kernel::fixture_write::FixtureWriteFile::new(std::path::PathBuf::from("/dev/null")),
    );
    vec![
        crate::provider::ToolDef {
            name: read.name().into(),
            description: read.description().into(),
            input_schema: read.input_schema(),
        },
        crate::provider::ToolDef {
            name: write.name().into(),
            description: write.description().into(),
            input_schema: write.input_schema(),
        },
    ]
}

/// crash 矩阵的 ingress（kernel-only，无 byte-parity 义务——崩溃矩阵不
/// 对照 legacy golden，spec §6.5 末段）：形状满足 SubmitTurn 窄校验即可。
fn crash_initial_request() -> Value {
    let tail = serde_json::to_string(&json!({"env":{
        "unix_time": 1_700_000_000u64,
        "round": 0,
        "max_rounds": crate::kernel::MAX_TOOL_ROUNDS,
        "python": "python3",
        "browser_verify": "unavailable",
    }}))
    .unwrap();
    json!({
        "model_slot": "default",
        "messages": [
            {"role": "system", "content": [{"type": "text", "text": "crash fixture system"}]},
            {"role": "user", "content": [{"type": "text", "text": crate::kernel::FIXTURE_INSTRUCTION}]},
            {"role": "user", "content": [{"type": "text", "text": tail}]},
        ],
        "tools": fixture_tool_defs(),
        "search_route": null,
    })
}

fn open_runtime(
    layout: &FixtureLayout,
    script: Vec<ChatResponse>,
    incarnation: &str,
    token_log: bool,
) -> (KernelRuntime, Arc<RecordingProvider>) {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let provider = RecordingProvider::new(script, layout.provider_log_path(), incarnation);
    let mut providers: std::collections::HashMap<String, Arc<dyn ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), provider.clone());
    let rt = KernelRuntime::start(RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path: db_path.clone(),
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: incarnation.into(),
        tool_exec: Some(ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: if token_log {
            Some(layout.token_log_path())
        } else {
            None
        },
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap();
    (rt, provider)
}

fn configure_and_submit(rt: &KernelRuntime, layout: &FixtureLayout, tag: &str) {
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        format!("cfg-{tag}"),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": true,
                "script_sha256": "crash-script",
                "tools_sha256": "crash-tools",
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "crash-static",
                "repo_root": layout.root.to_string_lossy(),
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "configure: {:?}",
        receipt.error_code
    );
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        format!("turn-{tag}"),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": crash_initial_request(),
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit: {:?}",
        receipt.error_code
    );
}

// ---------- db 轮询断言（barrier 式状态等待，非 sleep 模拟） ----------

fn wait_sql<F: Fn(&rusqlite::Connection) -> bool>(db_path: &std::path::Path, what: &str, pred: F) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        if let Ok(conn) = rusqlite::Connection::open(db_path) {
            if pred(&conn) {
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never reached: {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn count_where(conn: &rusqlite::Connection, table: &str, cond: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE {cond}"),
        [],
        |r| r.get(0),
    )
    .unwrap_or(-1)
}

fn effect_row(conn: &rusqlite::Connection, kind_filter: &str) -> Option<(String, String, i64)> {
    conn.query_row(
        &format!(
            "SELECT effect_id,state,current_attempt_no FROM kernel_effects WHERE project_id='p_kernel_r1' AND {kind_filter} LIMIT 1"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .ok()
}

// ---------- crash child（spec §6.1 subprocess 模式） ----------

/// 子进程入口：HEXAGON_R1_CRASH_HARNESS=1 时才行动，否则立即返回——
/// parent 测试进程内本用例是无操作占位。
///
/// 编排 env：
/// - R1_FIXTURE_ROOT：fixture 目录（parent 已建 seed/tail）
/// - R1CRASH_FILE：hook 武装文件路径
/// - R1CRASH_ARM_HOOK：若设置，child 在 turn 达 permission_wait 时把该
///   hook 名写入武装文件（write 类注入点的 arming barrier）；未设置则
///   parent 在 spawn 前预武装（model/首批注入点）。
/// - R1_APPROVE=1：child 在 permission pending 出现时自动 approve_once。
#[test]
fn p4_crash_child() {
    if std::env::var("HEXAGON_R1_CRASH_HARNESS").ok().as_deref() != Some("1") {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var("R1_FIXTURE_ROOT").expect("root"));
    let layout = FixtureLayout::attach(root);
    let db_path = layout.root.join(".hexagon/state.db");
    let token_log = std::env::var("R1_TOKEN_LOG").ok().as_deref() == Some("1");
    let (rt, _provider) = open_runtime(&layout, golden_script(), "crash-child", token_log);
    let rt = Arc::new(rt);
    // arming+approval 严格定序（单编排线程——两线程竞态会让 approve
    // 抢在 arm 前到达 writer，注入点永远不触发，child 挂死被 parent
    // kill 产生误导性失败证据）：permission pending 出现 → 先写武装
    // 文件 → 再 submit resolution。permission_wait 即「read 已完成」
    // 的结构性证据，write 类注入点在此之后武装是确定性 barrier。
    {
        let db = db_path.clone();
        let rt = rt.clone();
        let arm_hook = std::env::var("R1CRASH_ARM_HOOK").ok();
        let approve = std::env::var("R1_APPROVE").ok().as_deref() == Some("1");
        let crash_file = std::env::var("R1CRASH_FILE").expect("crash file");
        std::thread::spawn(move || {
            wait_sql(&db, "permission pending", |conn| {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM kernel_permissions WHERE project_id='p_kernel_r1' AND state='pending')",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                    == 1
            });
            if let Some(hook) = arm_hook {
                std::fs::write(&crash_file, hook).expect("arm write");
            }
            if !approve {
                return;
            }
            let conn = rusqlite::Connection::open(&db).unwrap();
            let pid: String = conn
                .query_row(
                    "SELECT permission_id FROM kernel_permissions WHERE project_id='p_kernel_r1' AND state='pending' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            rt.submit(
                super::CMD_RESOLVE_PERMISSION,
                super::cmd::permission_key(&pid, "approve_once"),
                json!({
                    "permission_id": pid,
                    "decision": "approve_once",
                    "actor": "owner",
                }),
            );
        });
    }
    configure_and_submit(&rt, &layout, "child");
    // park：crash hook 在 writer/worker 线程触发 exit(73)。若 hook 从未
    // 武装，child 最终由 parent kill——marker 缺失即「没走到点位」证据。
    loop {
        std::thread::park();
    }
}

// ---------- parent harness ----------

struct ChildOutcome {
    stdout: String,
    exit_code: Option<i32>,
}

/// spawn crash child 并等其退出（bounded）。返回 stdout 与 exit code。
fn run_crash_child(
    layout: &FixtureLayout,
    pre_armed_hook: Option<&str>,
    arm_hook: Option<&str>,
    approve: bool,
) -> ChildOutcome {
    let crash_file = layout.crash_file_path();
    let _ = std::fs::remove_file(&crash_file);
    if let Some(hook) = pre_armed_hook {
        std::fs::write(&crash_file, hook).unwrap();
    }
    let exe = std::env::current_exe().unwrap();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("kernel::p4_tests::p4_crash_child")
        .arg("--exact")
        .arg("--test-threads=1")
        .arg("--nocapture")
        .env("HEXAGON_R1_CRASH_HARNESS", "1")
        .env("R1_FIXTURE_ROOT", &layout.root)
        .env("R1CRASH_FILE", &crash_file)
        .env("R1_TOKEN_LOG", "1");
    if let Some(hook) = arm_hook {
        cmd.env("R1CRASH_ARM_HOOK", hook);
    }
    if approve {
        cmd.env("R1_APPROVE", "1");
    }
    cmd.stdout(std::process::Stdio::piped());
    let child = cmd.spawn().expect("spawn crash child");
    // bounded wait：防挂死保险（spec §6.1）——正常路径 child 在 hook 处
    // exit(73) 只需秒级；20s 上限是保险不是同步机制。
    let output = wait_with_timeout(child, std::time::Duration::from_secs(20));
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    ChildOutcome {
        stdout,
        exit_code: output.status.code(),
    }
}

fn wait_with_timeout(
    mut child: std::process::Child,
    dur: std::time::Duration,
) -> std::process::Output {
    use std::io::Read;
    let deadline = std::time::Instant::now() + dur;
    let mut stdout_pipe = child.stdout.take().unwrap();
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            return std::process::Output {
                status: child.wait().unwrap(),
                stdout: buf,
                stderr: Vec::new(),
            };
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            return std::process::Output {
                status: child.wait().unwrap(),
                stdout: buf,
                stderr: Vec::new(),
            };
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn assert_crashed_at(outcome: &ChildOutcome, hook: &str) {
    assert_eq!(
        outcome.exit_code,
        Some(super::crash_hooks::CRASH_EXIT_CODE),
        "child must exit 73 at crash point; stdout: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains(&format!("R1CRASH_MARKER:{hook}")),
        "marker for {hook} must be present; stdout: {}",
        outcome.stdout
    );
}

fn read_jsonl(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

// ---------- mandatory matrix（spec §6.2） ----------

/// 共享重启流：parent 新 incarnation 重启 runtime——ScanRecovery 在启动
/// 时自动运行（spec §6.5）。返回 runtime/provider/conn 三件套。
fn restart(
    layout: &FixtureLayout,
    script: Vec<ChatResponse>,
    incarnation: &str,
) -> (KernelRuntime, Arc<RecordingProvider>, rusqlite::Connection) {
    let (rt, provider) = open_runtime(layout, script, incarnation, true);
    let conn = rusqlite::Connection::open(layout.root.join(".hexagon/state.db")).unwrap();
    (rt, provider, conn)
}

fn final_response() -> ChatResponse {
    golden_script().pop().unwrap()
}

fn batch_response() -> ChatResponse {
    golden_script().remove(0)
}

fn write_effect(conn: &rusqlite::Connection) -> (String, String, i64) {
    effect_row(
        conn,
        "kind='tool' AND json_extract(input_json,'$.tool_name')='fixture_write_file'",
    )
    .expect("write effect exists")
}

fn read_effect(conn: &rusqlite::Connection) -> (String, String, i64) {
    effect_row(conn, "kind='tool' AND json_extract(input_json,'$.tool_name')='fs_read' AND json_extract(input_json,'$.input.path')='seed.txt'")
        .expect("read effect exists")
}

fn first_model_effect(conn: &rusqlite::Connection) -> (String, String, i64) {
    conn.query_row(
        "SELECT effect_id,state,current_attempt_no FROM kernel_effects WHERE project_id='p_kernel_r1' AND kind='model_request' ORDER BY created_event_seq LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .expect("model effect exists")
}

fn approve_pending(rt: &KernelRuntime, conn: &rusqlite::Connection) {
    let pid: String = conn
        .query_row(
            "SELECT permission_id FROM kernel_permissions WHERE project_id='p_kernel_r1' AND state='pending' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("pending permission");
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&pid, "approve_once"),
        json!({"permission_id": pid, "decision": "approve_once", "actor": "owner"}),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "approve: {:?}",
        receipt.error_code
    );
}

fn exec_log_write_count(layout: &FixtureLayout) -> usize {
    std::fs::read_to_string(layout.exec_log_path())
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("fixture_write_file") || l.contains("out.txt"))
        .count()
}

fn drive_to_terminal(rt: &KernelRuntime, layout: &FixtureLayout) {
    wait_kernel_turn(&layout.root.join(".hexagon/state.db"), "permission_wait");
    let conn = rusqlite::Connection::open(layout.root.join(".hexagon/state.db")).unwrap();
    approve_pending(rt, &conn);
    drop(conn);
    wait_kernel_turn(&layout.root.join(".hexagon/state.db"), "terminal");
}

/// MISS-REC-REV1-01-P0-APPROVE：read committed、write permission pending、
/// tail 未启动后 process exit（spec §6.2 行 1）。
#[test]
fn miss_rec_rev1_01_p0_approve() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        Some(super::crash_hooks::AFTER_PERMISSION_COMMIT),
        None,
        false,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_PERMISSION_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    // crash 后 durable 面：read succeeded、write permission pending、tail 未启动。
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        assert_eq!(read_effect(&conn).1, "succeeded");
        assert_eq!(write_effect(&conn).1, "permission_wait");
        assert_eq!(
            count_where(&conn, "kernel_permissions", "state='pending'"),
            1,
            "write permission still the same logical card"
        );
    }
    let (rt, provider, conn) = restart(&layout, vec![final_response()], "restart-p0a");
    // ScanRecovery：无 leased/running——零分类事件。
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='effect_outcome_classified'"),
        0,
        "nothing to classify: permission_wait is not leased/running"
    );
    // read 不重跑：read effect 仍 succeeded 且 attempt_no 停在 1。
    assert_eq!(read_effect(&conn).1, "succeeded");
    assert_eq!(read_effect(&conn).2, 1, "read must not re-run");
    // write permission 仍同一 logical card/effect——approve 驱动完成。
    approve_pending(&rt, &conn);
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    // write exactly once + tail not_started 占位 + canonical feedback 顺序。
    assert_eq!(
        exec_log_write_count(&layout),
        1,
        "write must execute exactly once"
    );
    layout.assert_target_digest();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let feedback: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='tool_results_committed' ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let feedback: Value = serde_json::from_str(&feedback).unwrap();
    let results = feedback["results"].as_array().unwrap();
    assert_eq!(results.len(), 3, "feedback carries all three ordinals");
    assert_eq!(results[0]["is_error"], json!(false), "read success");
    assert_eq!(results[1]["is_error"], json!(false), "write success");
    assert!(
        results[2]["content"]
            .as_str()
            .unwrap()
            .contains("did not prepare"),
        "tail keeps not_started placeholder"
    );
    // 第二次 model request 不盲重放第一份 response：parent 只 pop 一次
    // （final response），provider log 总计两行 pop（child 1 + parent 1）。
    let pops: Vec<Value> = read_jsonl(&layout.provider_log_path())
        .into_iter()
        .filter(|l| l["phase"] == "pop")
        .collect();
    assert_eq!(
        pops.len(),
        2,
        "exactly two model pops across both incarnations"
    );
    assert_eq!(provider.pops(), 1, "restart pops exactly the continuation");
}

/// MISS-REC-REV1-01-P0-DENY：同点位，重启后 deny（spec §6.2 行 2）。
#[test]
fn miss_rec_rev1_01_p0_deny() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        Some(super::crash_hooks::AFTER_PERMISSION_COMMIT),
        None,
        false,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_PERMISSION_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-p0d");
    let pid: String = conn
        .query_row(
            "SELECT permission_id FROM kernel_permissions WHERE state='pending' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&pid, "deny"),
        json!({"permission_id": pid, "decision": "deny", "actor": "owner"}),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    // write 执行 0 次；canonical resume-denied exact bytes 在原位置。
    assert!(
        !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
        "denied write must never execute"
    );
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let feedback: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='tool_results_committed' ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let feedback: Value = serde_json::from_str(&feedback).unwrap();
    let results = feedback["results"].as_array().unwrap();
    assert_eq!(results[1]["is_error"], json!(true));
    assert_eq!(
        results[1]["content"].as_str().unwrap(),
        crate::turn::denied_resume_content("(owner): owner denied"),
        "resume-denied exact bytes at ordinal 1"
    );
    assert!(
        results[2]["content"]
            .as_str()
            .unwrap()
            .contains("did not prepare"),
        "tail not_started placeholder in place"
    );
}

/// MISS-REC-REV1-01-P1-APPROVE：approve fact 已 commit、effect 未 lease/
/// dispatch 时 exit（spec §6.2 行 3）。
#[test]
fn miss_rec_rev1_01_p1_approve() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::AFTER_AUTHORIZATION_COMMIT),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_AUTHORIZATION_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // approve fact committed；write effect pending 但无任何 lease attempt。
        assert_eq!(write_effect(&conn).1, "pending");
        let (eid, _, _) = write_effect(&conn);
        assert_eq!(
            count_where(
                &conn,
                "kernel_effect_attempts",
                &format!("effect_id='{eid}'")
            ),
            0,
            "effect never leased before crash"
        );
    }
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-p1a");
    // 不重问 permission：permission row 已 approved，扫描不产生新卡。
    assert_eq!(
        count_where(&conn, "kernel_permissions", "state='approved'"),
        1
    );
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    // effect 按原 resolution/idempotency dispatch exactly once。
    assert_eq!(exec_log_write_count(&layout), 1);
    layout.assert_target_digest();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (eid, state, _) = write_effect(&conn);
    assert_eq!(state, "succeeded");
    assert_eq!(
        count_where(
            &conn,
            "kernel_effect_attempts",
            &format!("effect_id='{eid}' AND state='completed'")
        ),
        1,
        "exactly one completing attempt"
    );
}

/// MISS-REC-PERM-TX：ResolvePermission transaction commit 前 exit——
/// 无半授权（spec §6.2 行 4）。
#[test]
fn miss_rec_perm_tx() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::INSIDE_PERMISSION_TX),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::INSIDE_PERMISSION_TX);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // rollback 完整性：permission 仍 pending、无 effect_authorized、无 lease。
        assert_eq!(
            count_where(&conn, "kernel_permissions", "state='pending'"),
            1,
            "no half-authorization: permission still pending"
        );
        assert_eq!(
            count_where(&conn, "kernel_events", "kind='effect_authorized'"),
            0,
            "no half-authorization: authorized event absent"
        );
        assert_eq!(
            count_where(&conn, "kernel_events", "kind='permission_resolved'"),
            0,
            "crashed resolution left no event"
        );
    }
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-permtx");
    // 随后重新 approve 可成功且 exactly once。
    approve_pending(&rt, &conn);
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    assert_eq!(exec_log_write_count(&layout), 1);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='permission_resolved'"),
        1,
        "exactly one committed resolution"
    );
}

/// R1C-C1-WRITE：write effect intent/authorization committed、lease 未
/// commit（spec §6.2 行 5）——物理点位与 P1 同，断言面是重新 lease
/// exactly once。
#[test]
fn r1c_c1_write() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::AFTER_AUTHORIZATION_COMMIT),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_AUTHORIZATION_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-c1w");
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (eid, _, _) = write_effect(&conn);
    // 可重新 lease 且执行 exactly once：lease events 与 write 执行各一。
    assert_eq!(
        count_where(
            &conn,
            "kernel_events",
            &format!("kind='effect_lease_committed' AND json_extract(payload_json,'$.effect_id')='{eid}'")
        ),
        1,
        "exactly one lease for the write effect"
    );
    assert_eq!(exec_log_write_count(&layout), 1);
}

/// R1C-C2-WRITE：lease committed、MarkEffectStarted ack 未 commit 时
/// exit（spec §6.2 行 6）。
#[test]
fn r1c_c2_write() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::AFTER_LEASE_COMMIT),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_LEASE_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        assert_eq!(write_effect(&conn).1, "leased");
        let (weid, _, _) = write_effect(&conn);
        assert_eq!(
            count_where(
                &conn,
                "kernel_events",
                &format!(
                    "kind='effect_started' AND json_extract(payload_json,'$.effect_id')='{weid}'"
                )
            ),
            0,
            "no start witness for the write attempt"
        );
    }
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-c2w");
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 安全 supersede/re-lease（start witness 缺席 + worker 契约）：retry
    // fact 可见，执行 exactly once。
    let classified: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='effect_outcome_classified' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("supersede classification fact visible");
    assert!(classified.contains("not_started_redispatch"));
    let (eid, state, _) = write_effect(&conn);
    assert_eq!(state, "succeeded");
    assert_eq!(
        count_where(
            &conn,
            "kernel_effect_attempts",
            &format!("effect_id='{eid}' AND state='superseded'")
        ),
        1,
        "old attempt superseded"
    );
    let retry_class: String = conn
        .query_row(
            &format!(
                "SELECT retry_class FROM kernel_effect_attempts WHERE effect_id='{eid}' AND state='completed'"
            ),
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(retry_class, "not_started_redispatch");
    assert_eq!(
        exec_log_write_count(&layout),
        1,
        "write executes exactly once"
    );
}

/// R1C-C2-MODEL：model effect lease committed（usage reservation 已同事务
/// 写入）、start ack 未 commit 时 exit（spec §6.2 行 7——usage_voided
/// 唯一崩溃倒逼，不得降级）。
#[test]
fn r1c_c2_model() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        Some(super::crash_hooks::AFTER_LEASE_COMMIT),
        None,
        false,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_LEASE_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        assert_eq!(first_model_effect(&conn).1, "leased");
        assert_eq!(
            count_where(&conn, "kernel_usage_entries", "state='reserved'"),
            1,
            "reservation committed with lease"
        );
    }
    let (rt, provider, conn) = restart(
        &layout,
        vec![batch_response(), final_response()],
        "restart-c2m",
    );
    // supersede+re-lease+usage_voided 同一 recovery transaction：原
    // reservation fact 不擦除（void 是新事实）。
    let voided: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='usage_voided' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("usage_voided fact must exist");
    assert!(voided.contains("not_started_redispatch"));
    // 时序无关断言（2026-12-11 R2 修：原断言数全部 usage_reserved==1，
    // 依赖「断言赶在 dispatcher 重派 lease 之前」的竞态窗口——重派新
    // attempt 的 reservation 是 spec 正确行为，并行度变化可使其提前
    // 落账造成假红。真正要证的是原 reservation fact 未擦除：按 voided
    // payload 里的原 attempt_id 定点查它自己的 reservation 仍在）。
    let voided_attempt: String = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.attempt_id') FROM kernel_events WHERE kind='usage_voided' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let original_reservation: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='usage_reserved' AND json_extract(payload_json,'$.attempt_id')=?1",
            [&voided_attempt],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        original_reservation, 1,
        "original reservation fact not erased"
    );
    assert_eq!(
        count_where(&conn, "kernel_usage_entries", "state='voided'"),
        1,
        "original entry voided"
    );
    drop(conn);
    // 完成全流（approve write）验证：retry 新 attempt 新建 reservation。
    drive_to_terminal(&rt, &layout);
    rt.shutdown();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert_eq!(
        count_where(&conn, "kernel_usage_entries", "state='settled'"),
        2,
        "retry attempt creates its own reservation which settles"
    );
    // provider call count 不增加于崩溃前（child 零 pop）；restart 恰两次。
    let pops: Vec<Value> = read_jsonl(&layout.provider_log_path())
        .into_iter()
        .filter(|l| l["phase"] == "pop")
        .collect();
    assert_eq!(pops.len(), 2);
    assert_eq!(provider.pops(), 2, "batch + final in restart");
}

/// R1C-C5-WRITE confirm 路径：start witness committed、fixture write bytes
/// 已写、CompleteEffect 未 commit（spec §6.2 行 8）。
#[test]
fn r1c_c5_write_confirm_observed() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::WORKER_AFTER_IO),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::WORKER_AFTER_IO);
    let db_path = layout.root.join(".hexagon/state.db");
    // bytes 已写但 completion 未 commit——执行证据与事实面分裂正是
    // outcome_unknown 的存在理由（spec §6.4：process death 不是副作用
    // 未发生的证据）。
    layout.assert_target_digest();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        assert_eq!(write_effect(&conn).1, "running");
    }
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-c5w");
    // outcome_unknown + recovery item open；不得自动重试、不得当成功
    // continuation。
    assert_eq!(write_effect(&conn).1, "outcome_unknown");
    assert_eq!(
        count_where(&conn, "kernel_recovery_items", "state='open'"),
        1,
        "recovery item opened"
    );
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='tool_results_committed'"),
        0,
        "no continuation while unknown"
    );
    // owner confirm_observed：evidence sha256/byte_len 与 frozen input
    // 完全一致（harness 在 command 外收集 evidence，spec §6.5）。
    let bytes = std::fs::read(layout.root.join(crate::kernel::WRITE_TARGET_REL)).unwrap();
    let evidence = json!({
        "sha256": crate::kernel::canon::sha256_hex(&bytes),
        "byte_len": bytes.len() as u64,
    });
    let (eid, _, _) = write_effect(&conn);
    let receipt = rt.submit(
        super::CMD_RESOLVE_RECOVERY,
        format!("recovery:{eid}:confirm"),
        json!({
            "effect_id": eid,
            "decision": "confirm_observed",
            "evidence": evidence,
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "confirm: {:?}",
        receipt.error_code
    );
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert_eq!(write_effect(&conn).1, "succeeded");
    // 未二次执行：write 还是 child 那一次。
    assert_eq!(
        exec_log_write_count(&layout),
        1,
        "confirm must not re-execute"
    );
    // lineage 标明 recovered_confirmed。
    assert_eq!(
        count_where(
            &conn,
            "kernel_events",
            "kind='effect_finished' AND json_extract(payload_json,'$.recovered_confirmed')=1"
        ),
        1,
        "recovered_confirmed lineage visible"
    );
    // continuation 诚实推进：feedback 有 write success + tail placeholder。
    let feedback: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='tool_results_committed' ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let feedback: Value = serde_json::from_str(&feedback).unwrap();
    assert_eq!(feedback["results"][1]["is_error"], json!(false));
    assert_eq!(
        count_where(&conn, "kernel_recovery_items", "state='resolved'"),
        1
    );
}

/// R1C-C5-WRITE evidence mismatch 路径：mismatch 必须 reject，保持
/// unknown（spec §6.2 行 8/§6.5）。
#[test]
fn r1c_c5_write_evidence_mismatch_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::WORKER_AFTER_IO),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::WORKER_AFTER_IO);
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-c5m");
    let (eid, _, _) = write_effect(&conn);
    let receipt = rt.submit(
        super::CMD_RESOLVE_RECOVERY,
        format!("recovery:{eid}:confirm"),
        json!({
            "effect_id": eid,
            "decision": "confirm_observed",
            "evidence": {"sha256": "0000000000000000000000000000000000000000000000000000000000000000", "byte_len": 17},
        }),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("evidence_mismatch"));
    // 保持 unknown/open——不得部分接受。
    assert_eq!(write_effect(&conn).1, "outcome_unknown");
    assert_eq!(
        count_where(&conn, "kernel_recovery_items", "state='open'"),
        1
    );
    rt.shutdown();
}

/// R1C-C3-MODEL：model effect started、scripted response 已 pop、
/// completion 未 commit（spec §6.2 行 9）。
#[test]
fn r1c_c3_model() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        Some(super::crash_hooks::WORKER_AFTER_IO),
        None,
        false,
    );
    assert_crashed_at(&outcome, super::crash_hooks::WORKER_AFTER_IO);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        assert_eq!(first_model_effect(&conn).1, "running");
    }
    // child 已 pop 一次（batch response 消费但 completion 未 commit）。
    let child_pops: Vec<Value> = read_jsonl(&layout.provider_log_path())
        .into_iter()
        .filter(|l| l["phase"] == "pop")
        .collect();
    assert_eq!(child_pops.len(), 1, "script popped once before crash");
    // 重启脚本（spec §6.1）：为 retry 的 logical model request 准备明确的
    // duplicate/retry response（内容可与被中断 response 相同，但是作为
    // 新 attempt 的独立物理响应），然后排 canonical continuation。
    let (rt, provider, conn) = restart(
        &layout,
        vec![batch_response(), final_response()],
        "restart-c3m",
    );
    // outcome_unknown；provider call count 不增加；不得自动重发。
    assert_eq!(first_model_effect(&conn).1, "outcome_unknown");
    assert_eq!(provider.pops(), 0, "no automatic re-emission");
    let (eid, _, _) = first_model_effect(&conn);
    // owner 显式 retry_same_resolution。
    let receipt = rt.submit(
        super::CMD_RESOLVE_RECOVERY,
        format!("recovery:{eid}:retry"),
        json!({
            "effect_id": eid,
            "decision": "retry_same_resolution",
            "reason": "owner accepts re-emission cost",
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "retry: {:?}",
        receipt.error_code
    );
    drop(conn);
    drive_to_terminal(&rt, &layout);
    rt.shutdown();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 新 attempt lineage 可见、不伪装原 attempt：attempt_no=2 +
    // retry_class=same_resolution_retry + 独立 attempt_id。
    let (eid, state, current) = first_model_effect(&conn);
    assert_eq!(state, "succeeded");
    assert_eq!(current, 2, "retry is a new attempt number");
    let retry_class: String = conn
        .query_row(
            &format!("SELECT retry_class FROM kernel_effect_attempts WHERE effect_id='{eid}' AND attempt_no=2"),
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(retry_class, "same_resolution_retry");
    // provider 调用次数只因 owner decision 增加：restart 恰两次 pop
    // （retry batch + continuation final）。
    assert_eq!(provider.pops(), 2);
}

/// R1C-STALE-COMPLETION：旧 attempt completion 在新 attempt/
/// reclassification 后到达（spec §6.2 行 10）。
#[test]
fn r1c_stale_completion_loser_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::WORKER_AFTER_IO),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::WORKER_AFTER_IO);
    let db_path = layout.root.join(".hexagon/state.db");
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-stale");
    let (eid, _, _) = write_effect(&conn);
    // owner retry：attempt 2 重新执行并完成。
    let receipt = rt.submit(
        super::CMD_RESOLVE_RECOVERY,
        format!("recovery:{eid}:retry"),
        json!({
            "effect_id": eid,
            "decision": "retry_same_resolution",
            "reason": "owner accepts duplicate risk",
        }),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    // 此时伪造 attempt 1 的迟到 completion——正确 generation token 从
    // instrumentation token log 重建（spec §6.1： harness 可读日志证据）。
    let tokens = read_jsonl(&layout.token_log_path());
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let attempt1: String = conn
        .query_row(
            &format!("SELECT attempt_id FROM kernel_effect_attempts WHERE effect_id='{eid}' AND attempt_no=1"),
            [],
            |r| r.get(0),
        )
        .unwrap();
    let token = tokens
        .iter()
        .find(|t| t["effect_id"] == json!(eid) && t["attempt_no"] == json!(1))
        .and_then(|t| t["token"].as_str().map(str::to_string))
        .expect("attempt 1 token in instrumentation log");
    let token_sha = crate::kernel::canon::sha256_hex(token.as_bytes());
    let before_events = count_where(&conn, "kernel_events", "1=1");
    // 僵尸 worker 出示自己的合法 credential：原 incarnation + 真 token。
    // token 验证身份、状态机验证时效——reclassification/retry 后它必须
    // 是 explicit loser（spec §6.2 行 10）。
    let receipt = rt.submit_as(
        "crash-child",
        super::CMD_COMPLETE_EFFECT,
        format!("forged-stale-{attempt1}"),
        json!({
            "effect_id": eid,
            "attempt_id": attempt1,
            "lease_token_sha256": token_sha,
            "observation": {"status": "ok", "output": {"written": "out.txt", "bytes": 17, "sha256": crate::kernel::WRITE_SHA256}},
        }),
    );
    // loser receipt explicit rejected（spec §6.2）；状态不被覆盖。
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("stale_completion"));
    assert_eq!(write_effect(&conn).1, "succeeded", "state not overwritten");
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='effect_completion_rejected'"),
        1,
        "explicit loser fact recorded"
    );
    // 不存在双 winner：write effect 的 effect_finished succeeded 恰一条。
    assert_eq!(
        count_where(
            &conn,
            "kernel_events",
            &format!(
                "kind='effect_finished' AND json_extract(payload_json,'$.outcome')='succeeded' AND json_extract(payload_json,'$.effect_id')='{eid}'"
            )
        ),
        1,
        "no double winner for the write effect"
    );
    // 伪造的 completion 除 loser event 外不产生新事实。
    let after_events = count_where(&conn, "kernel_events", "1=1");
    assert_eq!(after_events - before_events, 1, "only the loser event");
    rt.shutdown();
    // write 执行两次是 owner retry 的显式代价（不是 bug）：attempt 1 在
    // child 写了一次，attempt 2 重写一次——retry_same_resolution 语义即
    // owner 承担重复风险（spec §6.5 表）。
    assert_eq!(exec_log_write_count(&layout), 2);
}

/// R1C-C7-TX-ATOMIC rollback 变体：completion transaction commit 前
/// exit——事件与投影都不存在（spec §6.2 行 11a）。
#[test]
fn r1c_c7_tx_atomic_rollback() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::INSIDE_COMPLETION_TX),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::INSIDE_COMPLETION_TX);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // 无半投影：write 的 effect_finished/tool_results/continuation
        // 全缺席；batch item 无 canonical result；effect 仍 running。
        assert_eq!(write_effect(&conn).1, "running");
        assert_eq!(
            count_where(&conn, "kernel_events", "kind='tool_results_committed'"),
            0
        );
        let null_result: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM kernel_tool_batch_items WHERE canonical_result_json IS NOT NULL AND ordinal=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(null_result, 0, "no half projection on batch item");
    }
    // 重启后 outcome_unknown（bytes 已写、winner 缺席）——confirm 收尾。
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-c7tx");
    assert_eq!(write_effect(&conn).1, "outcome_unknown");
    let bytes = std::fs::read(layout.root.join(crate::kernel::WRITE_TARGET_REL)).unwrap();
    let (eid, _, _) = write_effect(&conn);
    let receipt = rt.submit(
        super::CMD_RESOLVE_RECOVERY,
        format!("recovery:{eid}:confirm"),
        json!({
            "effect_id": eid,
            "decision": "confirm_observed",
            "evidence": {
                "sha256": crate::kernel::canon::sha256_hex(&bytes),
                "byte_len": bytes.len() as u64,
            },
        }),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);
    drop(conn);
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
}

/// R1C-C7-TX-ATOMIC commit-visible 变体：completion commit 后 postcommit
/// 前 exit——facts 完整可见，dispatcher 可继续（spec §6.2 行 11b）。
#[test]
fn r1c_c7_commit_visible_continues() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::AFTER_COMPLETION_COMMIT),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_COMPLETION_COMMIT);
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // completion facts 完整：write succeeded、feedback committed、
        // continuation intent 已存在。
        assert_eq!(write_effect(&conn).1, "succeeded");
        assert_eq!(
            count_where(&conn, "kernel_events", "kind='tool_results_committed'"),
            1
        );
    }
    let (rt, provider, conn) = restart(&layout, vec![final_response()], "restart-c7cv");
    // 不重分类（spec §6.5 行 4）：projection 已随 commit 可见。
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='effect_outcome_classified'"),
        0,
        "no reclassification after committed completion"
    );
    drop(conn);
    // dispatcher 从 outbox/turn state 继续：continuation intent lease →
    // final pop → terminal。
    wait_kernel_turn(&db_path, "terminal");
    rt.shutdown();
    assert_eq!(provider.pops(), 1, "continuation consumed exactly once");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let terminal: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='turn_terminal' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(terminal.contains("finished"));
}

/// spec §6.3 结构纪律 (a)：同 process_incarnation 重扫幂等返回——
/// 扫描命令 exact duplicate 不产生重复分类。
#[test]
fn scan_recovery_same_incarnation_idempotent() {
    let layout = FixtureLayout::build().unwrap();
    let outcome = run_crash_child(
        &layout,
        None,
        Some(super::crash_hooks::AFTER_LEASE_COMMIT),
        true,
    );
    assert_crashed_at(&outcome, super::crash_hooks::AFTER_LEASE_COMMIT);
    let (rt, _provider, conn) = restart(&layout, vec![final_response()], "restart-idem");
    let classified_before = count_where(&conn, "kernel_events", "kind='effect_outcome_classified'");
    assert_eq!(classified_before, 1, "first scan classifies the dead lease");
    // 同 incarnation 重扫：exact duplicate 幂等返回原 receipt，零新事件。
    let receipt = rt.submit(
        super::CMD_SCAN_RECOVERY,
        super::cmd::scan_key(crate::kernel::FIXTURE_PROJECT_ID, "restart-idem"),
        json!({
            "process_incarnation": "restart-idem",
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "rescan rejected: {:?}",
        receipt.error_code
    );
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='effect_outcome_classified'"),
        classified_before,
        "same-incarnation rescan is a no-op"
    );
    rt.shutdown();
}
