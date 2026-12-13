//! R1-P5 commit latency gate（spec §7）。release workload harness——
//! 本测试只在 `R1_LATENCY_GATE=1` 显式开启时执行（spec §7.2：measure
//! gate 必须显式打开；row count 不足或 measurements.jsonl 缺失本身就是
//! gate failure）。跑法：
//!
//! ```text
//! cargo test --release -p hexagon-core kernel::p5_latency -- --test-threads=1
//! ```
//!
//! workload（spec §7.2+R2 §10.2）：文件 backed 临时项目、WAL、真实
//! rusqlite；5 warmup turns 丢弃 + 5 独立 project × 20 turns（10
//! canonical approve+10 cancel——script 对齐纪律见 project_script）；
//! 响应文本 12KB+chunked streaming(512B) 构造 checkpoint 真实样本
//! （spec §10.2 高频单列不得豁免）；heartbeat 样本用 blocking provider
//! barrier 构造不靠 sleep 凑数；ExpireLeaseScan=expire 负载下的
//! ScanRecovery（spec §5 行冻结=并入 ScanRecovery 的决议）独立 episode
//! 构造；每核心 command kind+三新 kind+aggregate 的 kernel.commit_lock
//! nearest-rank p95 <10ms。artifact 写 notes/r1-p5-latency-artifact.json。

use super::fixture::FixtureLayout;
use super::golden::golden_script;
use super::runtime::{KernelRuntime, RuntimeConfig, ToolExecConfig};
use crate::provider::{ChatRequest, ChatResponse, ModelProvider, ScriptedProvider};
use serde_json::{json, Value};
use std::sync::Arc;

// spec §10.2：R1 六 kind+CommitStreamCheckpoint（高频单列进闸不得
/// 豁免）+CancelTurn。ExpireLeaseScan 不在本表——它是 expire 负载下
/// 的 ScanRecovery（spec §5 并入决议），command 词同名不能按词分流，
/// 样本从 expire episode 专项目录采集单列单闸。
const GATE_KINDS: [&str; 8] = [
    "SubmitTurn",
    "LeaseEffect",
    "MarkEffectStarted",
    "HeartbeatEffect",
    "CompleteEffect",
    "ResolvePermission",
    "CommitStreamCheckpoint",
    "CancelTurn",
];

// ---------- blocking barrier provider（heartbeat 样本构造，spec §7.2） ----------

/// pop 在 barrier 文件出现前阻塞——worker 停在 started 态，harness 因此
/// 能确定性地对同一 attempt 打 heartbeat 链。barrier 是同步原语不是
/// sleep 凑数：heartbeat 的 commit 测量对象是 writer 真实事务。
struct BarrierProvider {
    inner: ScriptedProvider,
    barrier: std::path::PathBuf,
}

impl ModelProvider for BarrierProvider {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, crate::provider::ProviderError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !self.barrier.exists() {
            if std::time::Instant::now() > deadline {
                return Err(crate::provider::ProviderError::Deadline);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        self.inner.complete(req)
    }
}

// ---------- workload helpers ----------

pub(crate) fn open_latency_runtime(
    layout: &FixtureLayout,
    script: Vec<ChatResponse>,
    barrier: Option<std::path::PathBuf>,
) -> Arc<KernelRuntime> {
    open_latency_runtime_tuned(layout, script, barrier, 30_000, None)
}

/// 参数化变体：chunked streaming（512B 块——checkpoint size 触发器的
/// 真实多 delta 构造）+lease/heartbeat 可调（expire episode 需要短租约
/// +长心跳间隔防延展）。
pub(crate) fn open_latency_runtime_tuned(
    layout: &FixtureLayout,
    script: Vec<ChatResponse>,
    barrier: Option<std::path::PathBuf>,
    lease_duration_ms: u64,
    heartbeat_interval_ms: Option<u64>,
) -> Arc<KernelRuntime> {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let provider: Arc<dyn ModelProvider> = match barrier {
        Some(b) => Arc::new(BarrierProvider {
            inner: ScriptedProvider::new(script),
            barrier: b,
        }),
        None => Arc::new(ScriptedProvider::chunked(script, 512)),
    };
    let mut providers: std::collections::HashMap<String, Arc<dyn ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), provider);
    Arc::new(
        KernelRuntime::start(RuntimeConfig {
            project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
            db_path: db_path.clone(),
            providers,
            lease_duration_ms: lease_duration_ms as i64,
            process_incarnation: "latency-inc".into(),
            tool_exec: Some(ToolExecConfig {
                repo_root: layout.root.clone(),
                exec_log_path: layout.exec_log_path(),
                agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
            }),
            token_log_path: Some(layout.token_log_path()),
            clock: None,
            heartbeat_interval_ms,
        })
        .unwrap(),
    )
}

fn latency_tool_defs() -> Vec<crate::provider::ToolDef> {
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

pub(crate) fn initial_request() -> Value {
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
            {"role":"system","content":[{"type":"text","text":"fixture system prompt"}]},
            {"role":"user","content":[{"type":"text","text":crate::kernel::FIXTURE_INSTRUCTION}]},
            {"role":"user","content":[{"type":"text","text":tail}]},
        ],
        "tools": latency_tool_defs(),
        "search_route": null,
    })
}

/// 一个 project 的 script：approve 段=golden 单 turn 对（batch+final）
/// 倍增；cancel 段=纯 batch 响应（cancel 在 permission_wait 终局，
/// final 模型调用永不发生——混排会让 final 文本错位进下一 turn 的
/// batch 槽，对齐纪律是 script 构造的第一约束）。响应文本 padding 到
/// ~12KB：配合 chunked streaming 每 final 触发 3+ 次 size checkpoint
/// （spec §10.2 checkpoint 高频真实样本构造，不是 DIRECT INSERT 伪造）。
fn project_script(approve_turns: usize, cancel_turns: usize) -> Vec<ChatResponse> {
    fn padded(pair: Vec<ChatResponse>) -> Vec<ChatResponse> {
        pair.into_iter()
            .map(|mut r| {
                for block in r.content.iter_mut() {
                    if let crate::provider::ContentBlock::Text { text, .. } = block {
                        while text.len() < 12_000 {
                            text.push_str(" checkpoint-workload-padding-segment-0123456789abcdef");
                        }
                    }
                }
                r
            })
            .collect()
    }
    let mut out = Vec::new();
    for _ in 0..approve_turns {
        out.extend(padded(golden_script()));
    }
    for _ in 0..cancel_turns {
        let pair = golden_script();
        out.extend(padded(vec![pair[0].clone()]));
    }
    out
}

pub(crate) fn configure(rt: &KernelRuntime, tag: &str, base_evidence: Value) {
    // precondition_evidence 只覆盖文件面——补齐窄校验要求的静态键
    // （与 p4 crash harness 同一形状）。
    let mut evidence = base_evidence;
    evidence["script_sha256"] = json!("latency-script");
    evidence["tools_sha256"] = json!("latency-tools");
    evidence["plan_first"] = json!(false);
    evidence["approval_mode"] = json!("restricted");
    evidence["static_config_sha256"] = json!("latency-static");
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        format!("cfg-{tag}"),
        json!({"mode": "shadow_fixture", "evidence": evidence}),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "configure: {:?}",
        receipt.error_code
    );
}

/// 一个 canonical approve turn：submit → permission_wait → approve →
/// terminal。全部 SQL 条件同步，零 wall-clock 时序假设。
/// load test 专用等待：30s deadline——golden 的 5s 是单 turn 冒烟窗，
/// workload 下机器可能有正当排队（这不是 sleep 凑数：等待的是 SQL
/// 状态证据，deadline 只是防挂死保险）。
fn wait_turn_load(db_path: &std::path::Path, turn_id: &str, want: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Ok(conn) = rusqlite::Connection::open(db_path) {
            // 必须按 turn_id 精确——同 project 多 turn 串行，EXISTS 语义
            // 会让前一 turn 的 terminal 冒充当前 turn 的目标态。
            let found: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM kernel_turns WHERE project_id='p_kernel_r1' AND turn_id=?1 AND state=?2)",
                    rusqlite::params![turn_id, want],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                    == 1;
            if found {
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "kernel turn {turn_id} never reached {want}"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn drive_approve_turn(rt: &KernelRuntime, db_path: &std::path::Path, n: usize) {
    let submit_key = format!("lat-turn-{n}");
    let turn_id = super::decider::turn_id_of(crate::kernel::FIXTURE_PROJECT_ID, &submit_key);
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        submit_key,
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": initial_request(),
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit turn {n}: {:?}",
        receipt.error_code
    );
    wait_turn_load(db_path, &turn_id, "permission_wait");
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let pid: String = conn
        .query_row(
            "SELECT permission_id FROM kernel_permissions WHERE project_id='p_kernel_r1' AND state='pending' ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("pending permission");
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&pid, "approve_once"),
        json!({"permission_id": pid, "decision": "approve_once", "actor": "owner"}),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);
    drop(conn);
    wait_turn_load(db_path, &turn_id, "terminal");
}

/// cancel turn（spec §10.2 受测 kind）：submit → permission_wait 挂起
/// →CancelTurn→terminal。挂起态取消是 cancel 状态机最有信息量的路径
/// （permwait writes 是 walkthrough 考点），且 SQL 条件同步零时序假设。
fn drive_cancel_turn(rt: &KernelRuntime, db_path: &std::path::Path, n: usize) {
    let submit_key = format!("lat-cancel-{n}");
    let turn_id = super::decider::turn_id_of(crate::kernel::FIXTURE_PROJECT_ID, &submit_key);
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        submit_key,
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": initial_request(),
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit cancel-turn {n}: {:?}",
        receipt.error_code
    );
    wait_turn_load(db_path, &turn_id, "permission_wait");
    let receipt = rt.submit(
        super::CMD_CANCEL_TURN,
        format!("lat-cancel-cmd-{n}"),
        json!({"turn_id": turn_id, "reason": "latency_workload"}),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "cancel turn {n}: {:?}",
        receipt.error_code
    );
    wait_turn_load(db_path, &turn_id, "terminal");
}

/// heartbeat episode：barrier provider 把 model worker 停在 started 态，
/// harness 对同一 attempt 打 count 个严格 seq+1 heartbeat，然后放行。
fn heartbeat_episode(project_tag: usize, count: usize) {
    let layout = FixtureLayout::build_internal_tmp().unwrap();
    let barrier = layout.instrumentation.join("hb_barrier");
    let rt = open_latency_runtime(&layout, project_script(1, 0), Some(barrier.clone()));
    configure(
        &rt,
        &format!("hb{project_tag}"),
        layout.precondition_evidence(),
    );
    let db_path = layout.root.join(".hexagon/state.db");
    let hb_key = format!("hb-turn-{project_tag}");
    let hb_turn = super::decider::turn_id_of(crate::kernel::FIXTURE_PROJECT_ID, &hb_key);
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        hb_key,
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": initial_request(),
        }),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);
    // 等 model effect started + token 出现在 instrumentation log。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let (effect_id, attempt_id, token_sha) = loop {
        if let Ok(conn) = rusqlite::Connection::open(&db_path) {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT a.effect_id,a.attempt_id FROM kernel_effect_attempts a JOIN kernel_effects e ON e.effect_id=a.effect_id WHERE e.project_id='p_kernel_r1' AND e.kind='model_request' AND a.state='started' LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            if let Some((eid, aid)) = row {
                if let Ok(log) = std::fs::read_to_string(layout.token_log_path()) {
                    let token = log.lines().find_map(|l| {
                        let v: Value = serde_json::from_str(l).ok()?;
                        if v["effect_id"].as_str() == Some(eid.as_str()) {
                            v["token"].as_str().map(str::to_string)
                        } else {
                            None
                        }
                    });
                    if let Some(token) = token {
                        break (eid, aid, crate::kernel::canon::sha256_hex(token.as_bytes()));
                    }
                }
            }
        }
        if std::time::Instant::now() > deadline {
            panic!("heartbeat episode never reached started state");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    for seq in 1..=count {
        let receipt = rt.submit(
            super::CMD_HEARTBEAT_EFFECT,
            format!("hb-{project_tag}-{seq}"),
            json!({
                "effect_id": effect_id,
                "attempt_id": attempt_id,
                "lease_token_sha256": token_sha,
                "heartbeat_seq": seq,
            }),
        );
        assert_eq!(
            receipt.status,
            super::cmd::ReceiptStatus::Accepted,
            "heartbeat {seq}: {:?}",
            receipt.error_code
        );
    }
    // 放行让项目收尾（turn 走完，不给后续项目留债务）。
    std::fs::write(&barrier, b"go").unwrap();
    wait_turn_load(&db_path, &hb_turn, "permission_wait");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let pid: String = conn
        .query_row(
            "SELECT permission_id FROM kernel_permissions WHERE project_id='p_kernel_r1' AND state='pending' ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&pid, "approve_once"),
        json!({"permission_id": pid, "decision": "approve_once", "actor": "owner"}),
    );
    drop(conn);
    wait_turn_load(&db_path, &hb_turn, "terminal");
    rt.shutdown();
}

/// ExpireLeaseScan episode（spec §10.2）：spec §5 行冻结=expire 分类
/// 并入 ScanRecovery——受测 kind 本体是「expire 负载下的 scan commit」。
/// 真实构造非 SQL 伪造：短租约(150ms)+长心跳间隔(60s 防延展)+barrier
/// worker 停 started 态→lease 真过期→scan 做真 outcome_unknown 分类。
/// 残余随迭代累积=scan 成本含真实扫描面增长。每 episode 10 迭代。
fn expire_scan_episode(project_tag: usize, iterations: usize) {
    let layout = FixtureLayout::build_internal_tmp().unwrap();
    let barrier = layout.instrumentation.join("exp_barrier");
    let rt = open_latency_runtime_tuned(
        &layout,
        project_script(1, 0),
        Some(barrier.clone()),
        150,
        Some(60_000),
    );
    configure(
        &rt,
        &format!("exp{project_tag}"),
        layout.precondition_evidence(),
    );
    let db_path = layout.root.join(".hexagon/state.db");
    for iter in 0..iterations {
        let key = format!("exp{project_tag}-turn-{iter}");
        let receipt = rt.submit(
            super::CMD_SUBMIT_TURN,
            key,
            json!({
                "agent_id": crate::kernel::FIXTURE_AGENT_ID,
                "instruction": crate::kernel::FIXTURE_INSTRUCTION,
                "initial_request": initial_request(),
            }),
        );
        assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);
        // 等 attempt started（barrier 内阻塞）。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Ok(conn) = rusqlite::Connection::open(&db_path) {
                let n: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM kernel_effect_attempts WHERE project_id='p_kernel_r1' AND state='started'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if n > iter as i64 {
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "expire episode attempt never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // 租约真过期：lease 150ms+margin。墙钟等待是 workload 构造
        // （非断言同步）——scan 的 expire 分类条件是时间事实不是状态。
        std::thread::sleep(std::time::Duration::from_millis(250));
        let receipt = rt.submit(
            super::CMD_SCAN_RECOVERY,
            format!("exp{project_tag}-scan-{iter}"),
            json!({}),
        );
        assert_eq!(
            receipt.status,
            super::cmd::ReceiptStatus::Accepted,
            "expire scan {iter}: {:?}",
            receipt.error_code
        );
    }
    // 收尾：放行 barrier 让 worker 退出，不给 shutdown 留债务。
    std::fs::write(&barrier, b"go").unwrap();
    rt.shutdown();
}

// ---------- 分析 ----------

fn nearest_rank(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.max(1) - 1]
}

fn measure_lines(dir: &std::path::Path) -> Vec<Value> {
    // 递归读全部 *.jsonl——阶段轮转后每 project/episode 一个子目录
    // （单文件 512KB 截断会砍前段行，workload 必须分目录保持每本
    // 账册低于截断阈值；同步追加写保证行即写即落）。
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&d) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "jsonl") {
                    if let Ok(content) = std::fs::read_to_string(&p) {
                        for line in content.lines() {
                            if let Ok(v) = serde_json::from_str::<Value>(line) {
                                out.push(v);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn kv_command(row: &Value) -> Option<String> {
    row["kv"].as_array().and_then(|kv| {
        kv.iter().find_map(|pair| {
            if pair[0].as_str() == Some("command") {
                pair[1].as_str().map(str::to_string)
            } else {
                None
            }
        })
    })
}

#[test]
fn r1p5_commit_latency_gate() {
    if std::env::var("R1_LATENCY_GATE").ok().as_deref() != Some("1") {
        eprintln!("R1_LATENCY_GATE not set — gate skipped (spec §7.2: 必须显式打开)");
        return;
    }
    // measure 闸：log level Debug 是同一把真相（measure.rs 模块头）。
    log::set_max_level(log::LevelFilter::Debug);
    let artifact_root = std::path::PathBuf::from(
        std::env::var("R1_LATENCY_ARTIFACT_DIR").unwrap_or_else(|_| "/tmp/r1-p5-latency".into()),
    );
    let _ = std::fs::remove_dir_all(&artifact_root);
    std::fs::create_dir_all(&artifact_root).unwrap();
    // 阶段目录轮转（2026-12-11 实证修正：单账册超 512KB 触发尾部
    // 截断，前 38 个 measured turn 的行被截掉导致样本短缺——轮转后
    // 每本账册远低于阈值，且不再需要 watermark hack）。目录必须先建：
    // measure append 的 open 在父目录缺席时静默丢弃（release 首跑零行
    // 实证）。
    fn rotate(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        crate::measure::set_dir_for_test(dir);
    }
    rotate(&artifact_root.join("warmup"));

    // warmup（spec §7.2：至少 5 turns 丢弃——独立目录即结构性丢弃）。
    {
        let layout = FixtureLayout::build_internal_tmp().unwrap();
        let rt = open_latency_runtime(&layout, project_script(5, 0), None);
        configure(&rt, "warm", layout.precondition_evidence());
        let db_path = layout.root.join(".hexagon/state.db");
        for n in 0..5 {
            // 同 project 连续 turn 是合法 workload（turn 之间无共享
            // effect）；script 按 turn 数倍增（每 turn 消费两条）。
            drive_approve_turn(&rt, &db_path, n);
        }
        rt.shutdown();
    }

    // measured：5 独立 project × 20 turns（spec 建议形状）。
    let mut wal_bytes_total = 0u64;
    let mut db_bytes_total = 0u64;
    let mut row_counts = json!({});
    let mut payload_bytes = 0u64;
    let mut checkpoint_log_frames = 0u64;
    let mut checkpointed_frames = 0u64;
    for project in 0..5 {
        rotate(&artifact_root.join(format!("proj{project}")));
        let layout = FixtureLayout::build_internal_tmp().unwrap();
        let rt = open_latency_runtime(&layout, project_script(10, 10), None);
        configure(&rt, &format!("p{project}"), layout.precondition_evidence());
        let db_path = layout.root.join(".hexagon/state.db");
        // spec §10.2 workload：10 approve+10 cancel——cancel 样本是
        // 真实状态机驱动（permission_wait 挂起态取消），非命令重放。
        for n in 0..10 {
            drive_approve_turn(&rt, &db_path, project * 100 + n);
        }
        for n in 10..20 {
            drive_cancel_turn(&rt, &db_path, project * 100 + n);
        }
        // WAL/写放大面在 shutdown checkpoint 前采样（spec §7.2 同步报告）。
        let wal = db_path.parent().unwrap().join("state.db-wal");
        if let Ok(meta) = std::fs::metadata(&wal) {
            wal_bytes_total += meta.len();
        }
        if let Ok(meta) = std::fs::metadata(&db_path) {
            db_bytes_total += meta.len();
        }
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        for table in [
            "kernel_commands",
            "kernel_events",
            "kernel_effects",
            "kernel_effect_attempts",
        ] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap_or(0);
            row_counts[table] = json!(count);
        }
        let pb: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(payload_json)),0) FROM kernel_commands",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        payload_bytes += pb as u64;
        // checkpoint count（spec §7.2 同步报告）：PASSIVE checkpoint 返回
        // (busy, log_frames, checkpointed_frames)——workload 结束后采样，
        // 不污染测量区间。
        if let Ok((log_frames, ckpt_frames)) =
            conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            })
        {
            checkpoint_log_frames += log_frames as u64;
            checkpointed_frames += ckpt_frames as u64;
        }
        drop(conn);
        rt.shutdown();
    }

    // heartbeat 样本：5 episodes × 12 beats = 60 样本（blocking barrier
    // 构造，spec §7.2）。heartbeat 在 measured watermark 之后入账。
    rotate(&artifact_root.join("heartbeats"));
    for project in 0..5 {
        heartbeat_episode(project, 12);
    }

    // ExpireLeaseScan 样本：5 episodes × 10 scans（spec §10.2 受测
    // kind——expire 负载真实构造，独立目录采集防 ScanRecovery 词
    // 与 startup/shutdown scan 混流）。
    rotate(&artifact_root.join("expire_scans"));
    for project in 0..5 {
        expire_scan_episode(project, 10);
    }

    // ---- 分析（spec §7.2+R2 §10.2 gate + 行数不足即失败） ----
    let mut rows = Vec::new();
    for phase in ["proj0", "proj1", "proj2", "proj3", "proj4", "heartbeats"] {
        rows.extend(measure_lines(&artifact_root.join(phase)));
    }
    // ExpireLeaseScan 样本独立采集：expire episodes 目录内全部
    // ScanRecovery commit 行（startup scan 噪声占比 1/11/episode——
    // nearest-rank 高位分位不受底部快样本污染，report 诚实声明）。
    let expire_rows = measure_lines(&artifact_root.join("expire_scans"));
    let mut per_kind: std::collections::HashMap<String, Vec<f64>> =
        std::collections::HashMap::new();
    let mut scan_rows = 0usize;
    for row in rows.iter() {
        if row["kind"].as_str() != Some(crate::measure::KIND_KERNEL) {
            continue;
        }
        if row["name"].as_str() == Some("kernel.recovery_scan") {
            scan_rows += 1;
            continue;
        }
        if row["name"].as_str() != Some("kernel.commit_lock") {
            continue;
        }
        let Some(cmd) = kv_command(row) else { continue };
        if cmd == "ScanRecovery" {
            scan_rows += 1;
            continue; // spec §7.1：scan 不进普通 p95 gate
        }
        if cmd == "ConfigureKernel" {
            continue; // configure 是一次性 admission，不在核心 kind 词表
        }
        if let Some(dur) = row["dur_ms"].as_f64() {
            per_kind.entry(cmd).or_default().push(dur);
        }
    }
    let mut report =
        json!({"machine": machine_info(), "spans": {}, "scan_rows_excluded": scan_rows});
    let mut failures = Vec::new();
    let mut aggregate: Vec<f64> = Vec::new();
    for kind in GATE_KINDS {
        let mut samples = per_kind.remove(kind).unwrap_or_default();
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if samples.len() < 50 {
            failures.push(format!(
                "{kind}: row count {} < 50 (gate failure per spec §7.2)",
                samples.len()
            ));
        }
        aggregate.extend_from_slice(&samples);
        let p50 = nearest_rank(&samples, 50.0);
        let p95 = nearest_rank(&samples, 95.0);
        let p99 = nearest_rank(&samples, 99.0);
        let max = samples.last().copied().unwrap_or(f64::NAN);
        if p95 >= 10.0 {
            failures.push(format!("{kind}: commit_lock p95 {p95:.3}ms >= 10ms"));
        }
        report["spans"][kind] = json!({
            "count": samples.len(),
            "p50_ms": p50, "p95_ms": p95, "p99_ms": p99, "max_ms": max,
        });
    }
    // ExpireLeaseScan 闸（spec §10.2 新增受测 kind）：expire 负载下
    // 的 ScanRecovery——p95<10ms 同标准入闸，无「scan 一次性」豁免
    // （R1 豁免的是 startup scan 一次性面；expire 分类是 steady-state
    // 恢复路径成本，spec 明列受测）。
    let mut expire_samples: Vec<f64> = expire_rows
        .iter()
        .filter(|row| {
            row["kind"].as_str() == Some(crate::measure::KIND_KERNEL)
                && row["name"].as_str() == Some("kernel.commit_lock")
                && kv_command(row).as_deref() == Some("ScanRecovery")
        })
        .filter_map(|row| row["dur_ms"].as_f64())
        .collect();
    expire_samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if expire_samples.len() < 50 {
        failures.push(format!(
            "ExpireLeaseScan: row count {} < 50 (gate failure per spec §7.2)",
            expire_samples.len()
        ));
    }
    let exp_p95 = nearest_rank(&expire_samples, 95.0);
    if exp_p95 >= 10.0 {
        failures.push(format!(
            "ExpireLeaseScan: commit_lock p95 {exp_p95:.3}ms >= 10ms"
        ));
    }
    report["spans"]["ExpireLeaseScan"] = json!({
        "count": expire_samples.len(),
        "p50_ms": nearest_rank(&expire_samples, 50.0),
        "p95_ms": exp_p95,
        "p99_ms": nearest_rank(&expire_samples, 99.0),
        "max_ms": expire_samples.last().copied().unwrap_or(f64::NAN),
        "note": "expire workload ScanRecovery; startup scan noise 1/11 per episode sits at distribution bottom, p95 unaffected",
    });
    // streaming aggregate（spec §10.2 单列）：checkpoint 在 streaming
    // workload 下的 aggregate 影响——count/time 占比实证，不得用
    // 「高频所以不算」豁免。
    let ckpt_samples = per_kind_removed_checkpoint_samples(rows.iter());
    let total_rows: usize = rows
        .iter()
        .filter(|row| {
            row["kind"].as_str() == Some(crate::measure::KIND_KERNEL)
                && row["name"].as_str() == Some("kernel.commit_lock")
        })
        .count();
    let ckpt_count = ckpt_samples.len();
    let ckpt_time: f64 = ckpt_samples.iter().sum();
    let total_time: f64 = rows
        .iter()
        .filter(|row| {
            row["kind"].as_str() == Some(crate::measure::KIND_KERNEL)
                && row["name"].as_str() == Some("kernel.commit_lock")
        })
        .filter_map(|row| row["dur_ms"].as_f64())
        .sum();
    report["streaming_aggregate"] = json!({
        "checkpoint_commit_count": ckpt_count,
        "total_commit_count": total_rows,
        "checkpoint_count_share": if total_rows > 0 { ckpt_count as f64 / total_rows as f64 } else { 0.0 },
        "checkpoint_time_ms_total": ckpt_time,
        "commit_time_ms_total": total_time,
        "checkpoint_time_share": if total_time > 0.0 { ckpt_time / total_time } else { 0.0 },
        "note": "checkpoint kind enters the gate itself (no high-frequency exemption); this section reports its aggregate footprint under streaming workload",
    });
    aggregate.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let agg_p95 = nearest_rank(&aggregate, 95.0);
    if agg_p95 >= 10.0 {
        failures.push(format!("aggregate: commit_lock p95 {agg_p95:.3}ms >= 10ms"));
    }
    report["spans"]["aggregate"] = json!({
        "count": aggregate.len(),
        "p50_ms": nearest_rank(&aggregate, 50.0),
        "p95_ms": agg_p95,
        "p99_ms": nearest_rank(&aggregate, 99.0),
        "max_ms": aggregate.last().copied().unwrap_or(f64::NAN),
    });
    report["write_amplification"] = json!({
        "wal_bytes_total": wal_bytes_total,
        "db_bytes_total": db_bytes_total,
        "command_payload_bytes_total": payload_bytes,
        "wal_checkpoint_log_frames": checkpoint_log_frames,
        "wal_checkpointed_frames": checkpointed_frames,
        "row_counts_final_project": row_counts,
    });
    report["gate"] = json!({
        "criterion": "kernel.commit_lock nearest-rank p95 < 10ms per core kind + aggregate",
        "failures": failures,
        "pass": failures.is_empty(),
    });
    let artifact_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../notes");
    std::fs::create_dir_all(&artifact_dir).ok();
    let artifact_path = artifact_dir.join("r1-p5-latency-artifact.json");
    std::fs::write(
        &artifact_path,
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
    eprintln!(
        "artifact: {} — gate {}",
        artifact_path.display(),
        if report["gate"]["pass"] == json!(true) {
            "PASS"
        } else {
            "FAIL"
        }
    );
    assert!(
        report["gate"]["pass"] == json!(true),
        "latency gate failures: {}",
        serde_json::to_string_pretty(&report["gate"]["failures"]).unwrap()
    );
}

/// streaming aggregate 用 checkpoint 样本重取（per_kind 按 kind 分流
/// 后原 rows 仍在——独立扫描不改主分析面）。
fn per_kind_removed_checkpoint_samples<'a>(rows: impl Iterator<Item = &'a Value>) -> Vec<f64> {
    rows.filter(|row| {
        row["kind"].as_str() == Some(crate::measure::KIND_KERNEL)
            && row["name"].as_str() == Some("kernel.commit_lock")
            && kv_command(row).as_deref() == Some("CommitStreamCheckpoint")
    })
    .filter_map(|row| row["dur_ms"].as_f64())
    .collect()
}

fn machine_info() -> Value {
    let sysctl = |key: &str| -> String {
        std::process::Command::new("sysctl")
            .args(["-n", key])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let sw = std::process::Command::new("sw_vers")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default()
        .replace('\n', "; ");
    json!({
        "cpu": sysctl("machdep.cpu.brand_string"),
        "model": sysctl("hw.model"),
        "os": sw,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
    })
}
