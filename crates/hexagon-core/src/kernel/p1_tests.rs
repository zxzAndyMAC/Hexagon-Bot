//! R1-P1 验收测试（spec §9 P1）：text-only scripted turn 完成；duplicate
//! SubmitTurn 幂等；pure decider unit/proptest；无 tools。
//!
//! 等待纪律（spec §8.3 反向登记/R0-A 杠杆）：轮询间隔是测试观察节奏不是
//! 生产 wait——in-process runtime 每相位都在毫秒级完成；5s 上限只是
//! 防挂死保险，不是语义依赖。

use super::fixture::FixtureLayout;
use super::runtime::{KernelRuntime, RuntimeConfig};
use crate::provider::{ContentBlock, ScriptedProvider};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn evidence(layout: &FixtureLayout, script_sha: &str, tools_sha: &str) -> Value {
    json!({
        "seed_sha256": crate::kernel::SEED_SHA256,
        "tail_sha256": crate::kernel::TAIL_SHA256,
        "write_target_absent": !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
        "script_sha256": script_sha,
        "tools_sha256": tools_sha,
        "plan_first": false,
        "approval_mode": "restricted",
        "static_config_sha256": "static-config-test-digest",
                "repo_root": layout.root.to_string_lossy(),
    })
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

fn initial_request() -> Value {
    json!({
        "model_slot": "default",
        "messages": [
            {"role":"system","content":[{"type":"text","text":"fixture system prompt"}]},
            {"role":"user","content":[{"type":"text","text":crate::kernel::FIXTURE_INSTRUCTION}]},
            {"role":"user","content":[{"type":"text","text":tail_text(0)}]},
        ],
        "tools": [],
        "search_route": null,
    })
}

fn script_sha() -> String {
    crate::kernel::canon::digest_canon(&json!(["text-only-v1"])).unwrap()
}

fn tools_sha() -> String {
    crate::kernel::canon::digest_canon(&json!([])).unwrap()
}

fn start_fixture_runtime(layout: &FixtureLayout, provider: Arc<ScriptedProvider>) -> KernelRuntime {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    // 迁移到最新（0090 在内）——runtime 不自己迁移，schema 由 harness 备好。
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
        process_incarnation: "test-inc-1".into(),
        tool_exec: None,
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap()
}

fn configure(rt: &KernelRuntime, layout: &FixtureLayout) {
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-nonce-1".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": evidence(layout, &script_sha(), &tools_sha()),
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "configure must be accepted: {:?}",
        receipt.error_code
    );
}

fn submit(rt: &KernelRuntime, client_reference: &str) -> super::cmd::Receipt {
    rt.submit(
        super::CMD_SUBMIT_TURN,
        client_reference.into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": initial_request(),
        }),
    )
}

/// 轮询等 turn 终态：观察节奏是测试节奏；上限只是防挂死保险。
fn wait_turn_state(db_path: &std::path::Path, want: &str) -> String {
    // stall 保险非同步机制（t2 衰变调查 invariant 同族升格）：轮询 SQL
    // 状态证据本身即同步机制——fixed wall-clock 当行为界=把机器负载谱
    // 写进断言。10s 零持久化进展（commands/events 双见证）=真 stall。
    let stall_deadline = std::time::Duration::from_secs(10);
    let absolute_deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let mut last_progress = std::time::Instant::now();
    let mut witness: (i64, i64) = (0, 0);
    loop {
        if let Ok(conn) = rusqlite::Connection::open(db_path) {
            let state: Option<String> = conn
                .query_row(
                    "SELECT state FROM kernel_turns WHERE project_id='p_kernel_r1' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .ok();
            if let Some(state) = state {
                if state == want {
                    return state;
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
            panic!("turn never reached {want} (persistence stalled 10s—mechanism fault, not slowness) events={evline:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn text_only_turn_completes_end_to_end() {
    let layout = FixtureLayout::build().unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
        crate::kernel::FINAL_TEXT,
    )]));
    let rt = start_fixture_runtime(&layout, provider.clone());
    configure(&rt, &layout);
    let receipt = submit(&rt, "client-ref-1");
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit must be accepted: {:?}",
        receipt.error_code
    );
    let db_path = layout.root.join(".hexagon/state.db");
    assert_eq!(wait_turn_state(&db_path, "terminal"), "terminal");

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 事实链断言：terminal outcome + final text + assistant base fact。
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns WHERE project_id='p_kernel_r1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "finished");
    let assistant: String = conn
        .query_row(
            "SELECT content_json FROM kernel_turn_messages WHERE project_id='p_kernel_r1' AND role='assistant'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(assistant.contains(crate::kernel::FINAL_TEXT));
    // spec §5.1 reviewer 纪律同形：provider terminal call exactly 1（P1 单请求）。
    assert_eq!(provider.recorded().len(), 1);
    // usage：reserved+settled 同一 row；unknown flags false 时 tokens NULL（INV-B5/B9）。
    let usage_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_usage_entries", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(usage_rows, 1);
    let usage_state: String = conn
        .query_row("SELECT state FROM kernel_usage_entries", [], |r| r.get(0))
        .unwrap();
    assert_eq!(usage_state, "settled");
    // 词表事件全在场：admission/intent/lease/started/output/usage/checkpoint/finished/terminal。
    for kind in [
        "kernel_configured",
        "turn_admitted",
        "effect_intent_committed",
        "effect_lease_committed",
        "effect_started",
        "model_output_observed",
        "usage_reserved",
        "usage_settled",
        "stream_checkpoint_committed",
        "effect_finished",
        "turn_terminal",
    ] {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM kernel_events WHERE kind=?1",
                [kind],
                |r| r.get(0),
            )
            .unwrap();
        assert!(n >= 1, "event {kind} missing");
    }
    // 粗 checkpoint（spec §3.10）：terminal completion 一条；token delta 永不落库。
    let checkpoints: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_stream_checkpoints", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(checkpoints, 1);
    // materialize 请求形状：base 2 + tail 1 = 3 messages；tail unix_time 按
    // materialize_wall_ms 重派生（不是 ingress 的 1_700_000_000）。
    let req = &provider.recorded()[0];
    assert_eq!(req.messages.len(), 3);
    let tail = req.messages[2].content[0].clone();
    if let ContentBlock::Text { text, .. } = tail {
        assert!(
            !text.contains("1700000000"),
            "tail unix_time must be re-derived per attempt"
        );
        assert!(text.contains("\\\"round\\\":0") || text.contains("\"round\":0"));
    } else {
        panic!("tail must be a text block");
    }
    rt.shutdown();
}

#[test]
fn duplicate_submit_turn_returns_original_receipt_without_second_turn() {
    let layout = FixtureLayout::build().unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![
        crate::turn::text_response(crate::kernel::FINAL_TEXT),
        crate::turn::text_response(crate::kernel::FINAL_TEXT),
    ]));
    let rt = start_fixture_runtime(&layout, provider);
    configure(&rt, &layout);
    let first = submit(&rt, "client-ref-dup");
    assert_eq!(first.status, super::cmd::ReceiptStatus::Accepted);
    let second = submit(&rt, "client-ref-dup");
    // spec §4.3：重复提交返回原 receipt，不新建 turn。
    assert_eq!(second.status, super::cmd::ReceiptStatus::Accepted);
    assert_eq!(first.command_id, second.command_id);
    let db_path = layout.root.join(".hexagon/state.db");
    wait_turn_state(&db_path, "terminal");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let turns: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_turns", [], |r| r.get(0))
        .unwrap();
    assert_eq!(turns, 1);
    // 重复 exact payload 不写第二个 command row（command_id 相同撞 PK——
    // 幂等语义结构性成立）。
    let submit_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_commands WHERE kind='SubmitTurn'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(submit_rows, 1);
    rt.shutdown();
}

#[test]
fn submit_rejected_when_not_configured() {
    let layout = FixtureLayout::build().unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![crate::turn::text_response("x")]));
    let rt = start_fixture_runtime(&layout, provider);
    // row absent = off（INV-A11）：未 configure 即 submit 必须拒。
    let receipt = submit(&rt, "client-ref-early");
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("precondition_failed"));
    rt.shutdown();
}

#[test]
fn malformed_ingress_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![crate::turn::text_response("x")]));
    let rt = start_fixture_runtime(&layout, provider);
    configure(&rt, &layout);
    // steering/attachment/extra history 混入 = unsupported（spec §3.3）。
    let mut bad = initial_request();
    bad["messages"].as_array_mut().unwrap().insert(
        1,
        json!({"role":"user","content":[{"type":"text","text":"steering"}]}),
    );
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "client-ref-bad".into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": bad,
        }),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("unsupported_content"));
    rt.shutdown();
}
