//! R2-P0 验收测试：fake clock 注入缝实证（R2 spec v1.5 §5.3 + P0 验收闸
//! 「fake clock 注入缝实证」）。
//!
//! 实证逻辑：用不可能与真实墙钟混淆的固定时刻（1970 年初）驱动整个
//! runtime——configure/scan/lease/start/complete 全部 envelope 盖章若
//! 都等于注入时刻，缝即通；任何一个事件携带真实墙钟（量级 1.7e12+）
//! 即证缝线稿漏。第二段推进时钟后提交第二个 turn，验证推进生效且
//! 全程无 sleep（deterministic 矩阵的地基）。

use super::clock::{Clock, FakeClock};
use super::fixture::FixtureLayout;
use super::runtime::{KernelRuntime, RuntimeConfig};
use crate::provider::ScriptedProvider;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

const T0: i64 = 100_000_000; // 1970-01-02——不可能与真实墙钟混淆

fn start_with_clock(
    layout: &FixtureLayout,
    provider: Arc<ScriptedProvider>,
    clock: Clock,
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
        process_incarnation: "test-inc-clock".into(),
        tool_exec: None,
        token_log_path: None,
        clock: Some(clock),
        heartbeat_interval_ms: None,
    })
    .unwrap()
}

fn evidence(layout: &FixtureLayout) -> serde_json::Value {
    json!({
        "seed_sha256": crate::kernel::SEED_SHA256,
        "tail_sha256": crate::kernel::TAIL_SHA256,
        "write_target_absent": !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
        "script_sha256": crate::kernel::canon::digest_canon(&json!(["text-only-v1"])).unwrap(),
        "tools_sha256": crate::kernel::canon::digest_canon(&json!([])).unwrap(),
        "plan_first": false,
        "approval_mode": "restricted",
        "static_config_sha256": "static-config-test-digest",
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

fn submit_turn(rt: &KernelRuntime, client_reference: &str) {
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
        "submit must be accepted: {:?}",
        receipt.error_code
    );
}

fn wait_terminal_count(db_path: &std::path::Path, want: i64) {
    // stall 保险非同步机制（t2 衰变调查 invariant 同族升格）：轮询 SQL
    // 状态证据本身即同步机制——fixed wall-clock 当行为界=把机器负载谱
    // 写进断言。10s 零持久化进展（commands/events 双见证任一前进）=
    // 真 stall 才 fail；300s 绝对上限防路径性拖堂。
    let stall_deadline = std::time::Duration::from_secs(10);
    let absolute_deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let mut last_progress = std::time::Instant::now();
    let mut witness: (i64, i64) = (0, 0);
    loop {
        if let Ok(conn) = rusqlite::Connection::open(db_path) {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM kernel_turns WHERE project_id='p_kernel_r1' AND state='terminal'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n >= want {
                return;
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
            panic!("turns never terminal (persistence stalled 10s—mechanism fault, not slowness) events={evline:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn fake_clock_stamps_every_envelope() {
    let layout = FixtureLayout::build().unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![
        crate::turn::text_response(crate::kernel::FINAL_TEXT),
        crate::turn::text_response(crate::kernel::FINAL_TEXT),
    ]));
    let fake = FakeClock::new(T0);
    let rt = start_with_clock(&layout, provider, Clock::Fake(fake.clone()));
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-clock-1".into(),
        json!({"mode":"shadow_fixture","evidence": evidence(&layout)}),
    );
    assert_eq!(receipt.status, super::cmd::ReceiptStatus::Accepted);

    submit_turn(&rt, "clock-turn-1");
    let db_path = layout.root.join(".hexagon/state.db");
    wait_terminal_count(&db_path, 1);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 第一段：时钟未推进——全部事件 wall_ms 恰为 T0；任何一个真实墙钟
    // 量级（>= 1e12）的值即证缝线稿漏。
    let max_wall: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(wall_ms),0) FROM kernel_events",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let min_wall: i64 = conn
        .query_row(
            "SELECT COALESCE(MIN(wall_ms),0) FROM kernel_events",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(min_wall, T0, "every envelope must be stamped by fake clock");
    assert_eq!(max_wall, T0, "no real wall clock may leak into facts");

    // 第二段：推进 5s 后提交第二 turn——新事件必须精确落在推进后的时刻。
    fake.advance_ms(5_000);
    submit_turn(&rt, "clock-turn-2");
    wait_terminal_count(&db_path, 2);
    let walls: Vec<i64> = {
        let mut st = conn
            .prepare("SELECT DISTINCT wall_ms FROM kernel_events ORDER BY wall_ms")
            .unwrap();
        st.query_map([], |r| r.get(0)).unwrap().flatten().collect()
    };
    assert_eq!(
        walls,
        vec![T0, T0 + 5_000],
        "clock advance must control stamping: {walls:?}"
    );
    drop(conn);
    rt.shutdown();
}
