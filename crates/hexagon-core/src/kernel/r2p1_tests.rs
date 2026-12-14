//! R2-P1 验收测试（spec §10.1 P1）：真实 provider substrate——worker 经
//! 真 HttpProvider 真 HTTP/SSE 打 cassette mock server（被测面含 codec/
//! 折叠器/错误分类全链）；stream checkpoint 触发器；WithUsage/partial
//! 分类；in-turn transport retry；MIDSTREAM-DEATH/CRASH-MIDSTREAM 矩阵行。
//!
//! 等待纪律继承 R1：轮询间隔是测试观察节奏不是语义依赖；5s 上限防挂死。

use super::cassette::{Cassette, CassetteServer};
use super::fixture::FixtureLayout;
use super::runtime::{KernelRuntime, RuntimeConfig};
use crate::credentials::CredentialStore;
use crate::provider::{HttpProvider, ProviderKind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ---------- cassette 构造 ----------

/// anthropic 文本 cassette：text 按 chunks 分段 delta——帧序即 wire 序。
pub(crate) fn anthropic_cassette(
    text_chunks: &[&str],
    input_tokens: i64,
    output_tokens: i64,
) -> String {
    let mut frames = vec![
        json!({"event":"message_start","data":{"type":"message_start","message":{"usage":{"input_tokens":input_tokens}}}}),
        json!({"event":"content_block_start","data":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}),
    ];
    for chunk in text_chunks {
        frames.push(json!({"event":"content_block_delta","data":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":chunk}}}));
    }
    frames
        .push(json!({"event":"content_block_stop","data":{"type":"content_block_stop","index":0}}));
    frames.push(json!({"event":"message_delta","data":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":output_tokens}}}));
    frames.push(json!({"event":"message_stop","data":{"type":"message_stop"}}));
    serde_json::to_string(&json!({
        "version": "hexagon.r2-cassette/v1",
        "protocol": "anthropic",
        "frames": frames,
    }))
    .unwrap()
}

/// 截断变体：wire 字节流在 fraction 处切断（mid-stream death 注入）。
pub(crate) fn truncated(cassette_src: &str, num: usize, denom: usize) -> String {
    let full = Cassette::parse(cassette_src).unwrap();
    let wire_len = full.wire_bytes().len();
    let mut v: Value = serde_json::from_str(cassette_src).unwrap();
    v["truncate_after_bytes"] = json!(wire_len * num / denom);
    serde_json::to_string(&v).unwrap()
}

/// cassette fingerprint pin 单一实现（spec §8.1/QA-B1）：pin=下方字面量
/// 常量；比对对象=`Cassette::parse(src).fingerprint()`（canonical digest+
/// 协议版本——覆盖帧序/字节块/截断点全部 wire 语义；codec 版本由 harness
/// 拼接在 cassette.rs 注释）。**fail-fast 消费点=矩阵行测试的 cassette
/// 构造点本体**——漂移即 panic 先于任何证据生成，不得用漂移 cassette
/// 跑出「绿」再事后归因（与 golden case4 同族纪律：静默通过是比红灯
/// 更坏的结局）。pin 漂移=改 cassette 者必须同时重证全部矩阵行结论。
fn parse_pinned(src: &str, pin: &str, label: &str) -> Cassette {
    let c = Cassette::parse(src).unwrap();
    assert_eq!(
        c.fingerprint(),
        pin,
        "cassette fingerprint drifted ({label}) — harness must fail fast, got {}",
        c.fingerprint()
    );
    c
}

/// 矩阵行 canonical cassette pins（probe 实证锚定值，改动必红）。
const PIN_FULL_21_7: &str =
    "wire-v1:ff3e9170360726332b324b4787ae53db8c38487e008a9467afe88ba0d148c5b0";
const PIN_TRUNC_2_5_OF_FULL: &str =
    "wire-v1:5320ff6ef62b8454d83fd2b7d203118b72b3750f27f23ff17d49589d613571b0";
const PIN_CKPT_21_900: &str =
    "wire-v1:1128bf31c9306d8230b6b1e43c8d74652cfef8d969bf22b0dac122f62e248193";

// ---------- runtime 构造 ----------

pub(crate) fn cassette_provider(server: &CassetteServer) -> Arc<HttpProvider> {
    let creds = Arc::new(crate::credentials::MemoryStore::default());
    creds.set("k", "test-key").unwrap();
    Arc::new(HttpProvider::new(
        ProviderKind::Anthropic,
        server.base_url.clone(),
        "claude-test".into(),
        "k".into(),
        creds,
        crate::provider::ModelMeta::default(),
    ))
}

pub(crate) fn start_runtime(
    layout: &FixtureLayout,
    provider: Arc<dyn crate::provider::ModelProvider>,
    incarnation: &str,
) -> KernelRuntime {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let mut providers: HashMap<String, Arc<dyn crate::provider::ModelProvider>> = HashMap::new();
    providers.insert("default".into(), provider);
    KernelRuntime::start(RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path,
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: incarnation.into(),
        tool_exec: None,
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap()
}

pub(crate) fn configure(rt: &KernelRuntime, layout: &FixtureLayout) {
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-r2p1".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
                "script_sha256": crate::kernel::canon::digest_canon(&json!(["r2p1-cassette"])).unwrap(),
                "tools_sha256": crate::kernel::canon::digest_canon(&json!([])).unwrap(),
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "static-config-test-digest",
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
}

fn tail_text(round: i64) -> String {
    serde_json::to_string(&json!({"env":{
        "unix_time": 1_700_000_000u64,
        "round": round,
        "max_rounds": crate::kernel::MAX_TOOL_ROUNDS,
        "python": "python3",
        "browser_verify": "unavailable",
    }}))
    .unwrap()
}

pub(crate) fn submit_turn(rt: &KernelRuntime, client_reference: &str) {
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        client_reference.into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": {
                "model_slot": "default",
                "messages": [
                    {"role":"system","content":[{"type":"text","text":"fixture system prompt"}]},
                    {"role":"user","content":[{"type":"text","text":crate::kernel::FIXTURE_INSTRUCTION}]},
                    {"role":"user","content":[{"type":"text","text":tail_text(0)}]},
                ],
                "tools": [],
                "search_route": null,
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit: {:?}",
        receipt.error_code
    );
}

pub(crate) fn wait_turn_terminal(db_path: &std::path::Path) -> (String, String) {
    // stall 保险非同步机制（t2 衰变调查 invariant 同族升格，详见 p1 注释）。
    let stall_deadline = std::time::Duration::from_secs(10);
    let absolute_deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let mut last_progress = std::time::Instant::now();
    let mut witness: (i64, i64) = (0, 0);
    loop {
        if let Ok(conn) = rusqlite::Connection::open(db_path) {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT state,COALESCE(terminal_outcome,'') FROM kernel_turns WHERE project_id='p_kernel_r1' ORDER BY created_event_seq DESC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            if let Some((state, outcome)) = row {
                if state == "terminal" {
                    return (state, outcome);
                }
            }
            let cmd: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(rowid),0) FROM kernel_commands",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let ev: i64 = conn
                .query_row("SELECT COALESCE(MAX(seq),0) FROM kernel_events", [], |r| {
                    r.get(0)
                })
                .unwrap_or(0);
            if (cmd, ev) != witness {
                witness = (cmd, ev);
                last_progress = std::time::Instant::now();
            }
        }
        if last_progress.elapsed() >= stall_deadline
            || std::time::Instant::now() >= absolute_deadline
        {
            // 事件 wall_ms 时间线（stall 保险模板件4：forensic 通道常设化——
            // 异步链 panic 缺它则调查退化成一个一个猜，t2 实证）。
            let evline = rusqlite::Connection::open(db_path)
                .ok()
                .map(|c| {
                    let mut st = c
                        .prepare("SELECT seq,kind,wall_ms FROM kernel_events ORDER BY seq")
                        .unwrap();
                    st.query_map([], |r| {
                        Ok(format!(
                            "#{}:{}@{}",
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?
                        ))
                    })
                    .unwrap()
                    .flatten()
                    .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            panic!("turn never terminal (persistence stalled 10s—mechanism fault, not slowness) events={evline:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

pub(crate) fn count_where(conn: &rusqlite::Connection, table: &str, cond: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE {cond}"),
        [],
        |r| r.get(0),
    )
    .unwrap()
}

// ---------- 验收用例 ----------

/// P1 验收核心：text-only turn 经真 HTTP/SSE 全链对 cassette 绿——
/// worker/adapter/codec/折叠器/usage settle/checkpoint 全在被测面内。
#[test]
fn text_only_turn_real_wire_full_chain() {
    let layout = FixtureLayout::build().unwrap();
    let cassette = parse_pinned(
        &anthropic_cassette(&["你好", "世界"], 21, 7),
        PIN_FULL_21_7,
        "text_only full cassette",
    );
    let server = CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p1-full");
    configure(&rt, &layout);
    submit_turn(&rt, "r2p1-turn-1");
    let db_path = layout.root.join(".hexagon/state.db");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "finished");

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // assistant 文本经真 codec 折叠而来。
    let assistant: String = conn
        .query_row(
            "SELECT content_json FROM kernel_turn_messages WHERE role='assistant' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(assistant.contains("你好"), "{assistant}");
    assert!(assistant.contains("世界"), "{assistant}");
    // usage：真数字 settle（input 21/output 7 来自 cassette 声明）。
    let (prompt, completion): (i64, i64) = conn
        .query_row(
            "SELECT prompt_tokens,completion_tokens FROM kernel_usage_entries WHERE state='settled'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((prompt, completion), (21, 7));
    // 终态 checkpoint 必落。
    assert_eq!(
        count_where(&conn, "kernel_stream_checkpoints", "kind='terminal_output'"),
        1
    );
    // 请求面取证：真 HTTP 请求打了 cassette server 的 anthropic 路径。
    let recorded = server.recorded();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].path.ends_with("/v1/messages"));
    drop(conn);
    rt.shutdown();
}

/// R2C-MIDSTREAM-DEATH（spec §9）：cassette 声明 mid-stream reset——
/// worker 活着目击 transport death：failed 分类+usage settle 正确
/// （message_start 的 input_tokens 已解析→prompt known；output 从未
/// 到达→completion NULL+known=false 不编造成有也不清零）；in-turn
/// retry 仅限 transport 且窗口有界——第二盘 cassette 完整，attempt 2
/// 成功，turn finished；两 attempt 独立 reservation 独立 settle。
#[test]
fn midstream_death_retries_with_usage_settled_per_attempt() {
    let layout = FixtureLayout::build().unwrap();
    let full_src = anthropic_cassette(&["你好", "世界"], 21, 7);
    // 截断在 40%——message_start 已解析（usage evidence 在场）但流死于中段。
    let truncated_src = truncated(&full_src, 2, 5);
    let c1 = parse_pinned(
        &truncated_src,
        PIN_TRUNC_2_5_OF_FULL,
        "midstream truncated cassette",
    );
    let c2 = parse_pinned(&full_src, PIN_FULL_21_7, "midstream full cassette");
    let server = CassetteServer::start(vec![c1, c2]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p1-midstream");
    configure(&rt, &layout);
    submit_turn(&rt, "r2p1-turn-retry");
    let db_path = layout.root.join(".hexagon/state.db");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "finished");

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 两 attempt：1=completed(失败目击) 2=completed(成功)；attempt 2 的
    // retry_class=in_turn_transport_retry（0092 additive 列 COALESCE 读取）。
    let attempts: Vec<(i64, String, String)> = {
        let mut st = conn
            .prepare("SELECT attempt_no,state,COALESCE(retry_class_r2,retry_class) FROM kernel_effect_attempts ORDER BY attempt_no")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        attempts.len(),
        2,
        "in-turn retry must produce attempt 2: {attempts:?}"
    );
    assert_eq!(attempts[1].2, "in_turn_transport_retry");
    // retry 事实链在场。
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='effect_retry_committed'"),
        1
    );
    // usage 独立入账：两行 settled——attempt1 prompt known(21) completion
    // NULL 未知；attempt2 双 known。
    let rows: Vec<(Option<i64>, Option<i64>)> = {
        let mut st = conn
            .prepare("SELECT prompt_tokens,completion_tokens FROM kernel_usage_entries WHERE state='settled' ORDER BY rowid")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        rows.len(),
        2,
        "each attempt settles independently: {rows:?}"
    );
    assert_eq!(
        rows[0],
        (Some(21), None),
        "partial: prompt known, completion NULL not zero"
    );
    assert_eq!(rows[1], (Some(21), Some(7)));
    // 两个连接打了 server（retry 真实发生第二次 HTTP 请求）。
    assert_eq!(server.recorded().len(), 2);
    drop(conn);
    rt.shutdown();
}

/// in-turn retry 边界：非 transport failure code 一律 terminal（spec
/// §3.1.4）——HTTP 400（request_rejected）不得触发重派。
#[test]
fn non_transport_error_never_retries() {
    let layout = FixtureLayout::build().unwrap();
    let cassette_src = serde_json::to_string(&json!({
        "version": "hexagon.r2-cassette/v1",
        "protocol": "anthropic",
        "sse": false,
        "status": 400,
        "json_body": {"type":"error","error":{"type":"invalid_request_error","message":"bad"}},
    }))
    .unwrap();
    let cassette = Cassette::parse(&cassette_src).unwrap();
    let server = CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p1-no-retry");
    configure(&rt, &layout);
    submit_turn(&rt, "r2p1-turn-no-retry");
    let db_path = layout.root.join(".hexagon/state.db");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "failed");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    assert_eq!(
        count_where(&conn, "kernel_effect_attempts", "1=1"),
        1,
        "non-transport must never retry"
    );
    assert_eq!(
        count_where(&conn, "kernel_events", "kind='effect_retry_committed'"),
        0
    );
    assert_eq!(server.recorded().len(), 1);
    drop(conn);
    rt.shutdown();
}

/// checkpoint 触发器+终态续序（spec §5.1）：>4KB 文本触发 size 中间段；
/// 终态 checkpoint 严格 max+1（单调无洞 PK 纪律）。
#[test]
fn intermediate_checkpoints_fire_and_terminal_continues_seq() {
    let layout = FixtureLayout::build().unwrap();
    // ~8.1KB utf-8 文本分两段 delta——size 触发器（4KB）必至少 fire 一次。
    let c1: String = "字".repeat(1350);
    let c2: String = "字".repeat(1350);
    let cassette = parse_pinned(
        &anthropic_cassette(&[&c1, &c2], 21, 900),
        PIN_CKPT_21_900,
        "checkpoint 21/900 cassette",
    );
    let server = CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p1-ckpt");
    configure(&rt, &layout);
    submit_turn(&rt, "r2p1-turn-ckpt");
    let db_path = layout.root.join(".hexagon/state.db");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "finished");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let checkpoints: Vec<(i64, String)> = {
        let mut st = conn
            .prepare(
                "SELECT checkpoint_seq,kind FROM kernel_stream_checkpoints ORDER BY checkpoint_seq",
            )
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    // 至少一个 intermediate（4KB 触发）+terminal 续序无洞。
    assert!(
        checkpoints.iter().any(|(_, k)| k == "intermediate"),
        "size trigger must fire for >4KB text: {checkpoints:?}"
    );
    assert_eq!(checkpoints.last().unwrap().1, "terminal_output");
    for (i, (seq, _)) in checkpoints.iter().enumerate() {
        assert_eq!(
            *seq, i as i64,
            "checkpoint seq must be gapless: {checkpoints:?}"
        );
    }
    drop(conn);
    rt.shutdown();
}

// ---------- R2C-CRASH-MIDSTREAM：subprocess 真死亡 ----------

/// 子进程入口：stream 中段死于首个 checkpoint 落账后（pre-armed hook——
/// 确定性论证见 crash_hooks.rs）。cassette/server/runtime 全在 child 内。
#[test]
fn r2p1_crash_child() {
    if std::env::var("R2P1_CRASH_CHILD").ok().as_deref() != Some("1") {
        return;
    }
    let root = std::path::PathBuf::from(std::env::var("R2_FIXTURE_ROOT").expect("root"));
    let layout = FixtureLayout::attach(root);
    let big: String = "字".repeat(2700);
    let c1: String = big.chars().take(1350).collect();
    let c2: String = big.chars().skip(1350).collect();
    let cassette = parse_pinned(
        &anthropic_cassette(&[&c1, &c2], 21, 900),
        PIN_CKPT_21_900,
        "checkpoint 21/900 cassette",
    );
    let server = CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "crash-midstream-child");
    configure(&rt, &layout);
    submit_turn(&rt, "r2p1-crash-turn");
    // child 在 worker sink 内 checkpoint 落账后 exit(73)——主线程只需
    // 等待（死亡发生在 worker 线程的 hook）。bounded 保险。
    std::thread::sleep(std::time::Duration::from_secs(15));
}

/// R2C-CRASH-MIDSTREAM（spec §9）：进程死于 stream 中段（已落 n 条
/// checkpoint）→ 重启 ScanRecovery 分类 outcome_unknown、不自动重发、
/// checkpoints 可取证展示、owner retry/abandon 语义同 R1（recovery
/// living row 在场）。
#[test]
fn crash_midstream_outcome_unknown_checkpoints_preserved() {
    if std::env::var("R2P1_CRASH_CHILD").ok().as_deref() == Some("1") {
        return; // child 路径不跑 parent 逻辑
    }
    let layout = FixtureLayout::build().unwrap();
    let crash_file = layout.crash_file_path();
    let _ = std::fs::remove_file(&crash_file);
    // pre-arm：首个 checkpoint commit 即死——武装先于 runtime 启动无竞态。
    std::fs::write(&crash_file, super::crash_hooks::WORKER_AFTER_CHECKPOINT).unwrap();

    let exe = std::env::current_exe().unwrap();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("kernel::r2p1_tests::r2p1_crash_child")
        .arg("--exact")
        .arg("--test-threads=1")
        .arg("--nocapture")
        .env("HEXAGON_R1_CRASH_HARNESS", "1")
        .env("R2P1_CRASH_CHILD", "1")
        .env("R2_FIXTURE_ROOT", &layout.root)
        .env("R1CRASH_FILE", &crash_file);
    cmd.stdout(std::process::Stdio::piped());
    let child = cmd.spawn().expect("spawn crash child");
    let output = {
        use std::io::Read;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut child = child;
        let mut pipe = child.stdout.take().unwrap();
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                break std::process::Output {
                    status: child.wait().unwrap(),
                    stdout: buf,
                    stderr: Vec::new(),
                };
            }
            assert!(std::time::Instant::now() < deadline, "crash child hung");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert_eq!(
        output.status.code(),
        Some(super::crash_hooks::CRASH_EXIT_CODE),
        "child must die at checkpoint hook: {stdout}"
    );
    assert!(
        stdout.contains("R1CRASH_MARKER:worker_after_checkpoint_midstream"),
        "death must be at midstream checkpoint: {stdout}"
    );

    // 重启（同 fixture 新 incarnation）——startup ScanRecovery 分类。
    let provider = Arc::new(crate::provider::ScriptedProvider::new(vec![]));
    let rt = start_runtime(&layout, provider, "restart-midstream");
    let db_path = layout.root.join(".hexagon/state.db");
    // scan 在 runtime start 内同步完成——直接读事实。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let outcome_classified = count_where(
        &conn,
        "kernel_events",
        "kind='effect_outcome_classified' AND json_extract(payload_json,'$.classification')='outcome_unknown'",
    );
    assert_eq!(
        outcome_classified, 1,
        "started-no-winner must classify outcome_unknown"
    );
    // 不自动重发：attempts 仍只有 1 个（crash recovery 盲重放禁止）。
    assert_eq!(count_where(&conn, "kernel_effect_attempts", "1=1"), 1);
    // recovery living row 在场（owner retry/abandon 决策面）。
    assert_eq!(
        count_where(&conn, "kernel_recovery_items", "state='open'"),
        1,
        "recovery living row must await owner decision"
    );
    // checkpoints 可取证展示：至少 1 条 intermediate 已 durable。
    let intermediate = count_where(&conn, "kernel_stream_checkpoints", "kind='intermediate'");
    assert!(intermediate >= 1, "partial checkpoints must survive crash");
    // R2-FIX-2（R2-ACCEPT-1 concern 2 矩阵断言堵盲区）：outcome_unknown
    // 后 usage entry 终态必须非 reserved——scan 分类同事务 explicit
    // unknown settle。修复前此 entry 永久 reserved（幽灵预占实现版）
    // 且矩阵从不断言 usage 状态，泄漏完全不可见。
    assert_eq!(
        count_where(&conn, "kernel_usage_entries", "state='reserved'"),
        0,
        "outcome_unknown must not leave ghost reservation"
    );
    let settled_unknown = count_where(
        &conn,
        "kernel_usage_entries",
        "state='settled' AND cost_known=0 AND cost_millicents IS NULL",
    );
    assert_eq!(
        settled_unknown, 1,
        "scan must settle explicit unknown (cost NULL not fabricated)"
    );
    assert_eq!(
        count_where(
            &conn,
            "kernel_events",
            "kind='usage_settled' AND json_extract(payload_json,'$.settle_reason')='outcome_unknown_scan'",
        ),
        1,
        "usage_settled event must carry scan provenance"
    );
    drop(conn);
    rt.shutdown();
}
