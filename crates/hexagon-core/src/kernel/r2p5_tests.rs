//! R2-P5a kernel 侧钉死测试：internal_kernel 生产 mode 的 configure
//! evidence 形状校验、submit admission widen（max_rounds 变量化、
//! resolution 从 frozen 配置面参数化）、mode_r2 写入侧纪律。
//!
//! 纪律（0091 migration 注释）：有效 mode = COALESCE(mode_r2, mode)——
//! 本模块同时钉写入列位（mode_r2 承重、mode 列占位 'off'）与读取语义。

use super::cmd::ReceiptStatus;
use super::fixture::FixtureLayout;
use super::runtime::{KernelRuntime, RuntimeConfig};
use crate::provider::ScriptedProvider;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn production_evidence(layout: &FixtureLayout) -> Value {
    json!({
        "repo_root": layout.root.to_string_lossy(),
        "approval_mode": "restricted",
        "provider_kind": "anthropic",
        "owned_globs": ["src/**"],
    })
}

fn production_tail_text(round: i64, max_rounds: i64) -> String {
    serde_json::to_string(&json!({"env":{
        "unix_time": 1_700_000_000u64,
        "round": round,
        "max_rounds": max_rounds,
        "python": "python3",
        "browser_verify": "unavailable",
    }}))
    .unwrap()
}

fn production_request(max_rounds: i64) -> Value {
    json!({
        "model_slot": "default",
        "messages": [
            {"role":"system","content":[{"type":"text","text":"prod system prompt"}]},
            {"role":"user","content":[{"type":"text","text":"prod instruction"}]},
            {"role":"user","content":[{"type":"text","text":production_tail_text(0, max_rounds)}]},
        ],
        "tools": [],
        "search_route": null,
    })
}

fn start_runtime(layout: &FixtureLayout) -> KernelRuntime {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    // 两响应：多 turn 测试（crash-replay 等）第二回合不被耗尽——
    // 单 turn 测试多余响应无害（不消费即不存在）。
    let provider = Arc::new(ScriptedProvider::new(vec![
        crate::turn::text_response(crate::kernel::FINAL_TEXT),
        crate::turn::text_response(crate::kernel::FINAL_TEXT),
    ]));
    let mut providers: HashMap<String, Arc<dyn crate::provider::ModelProvider>> = HashMap::new();
    providers.insert("default".into(), provider);
    KernelRuntime::start(RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path,
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: "test-inc-p5".into(),
        tool_exec: None,
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap()
}

fn configure(rt: &KernelRuntime, evidence: Value) -> super::cmd::Receipt {
    rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-p5-1".into(),
        json!({
            "mode": "internal_kernel",
            "evidence": evidence,
        }),
    )
}

#[test]
fn configure_internal_kernel_accepted_and_writes_mode_r2() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let receipt = configure(&rt, production_evidence(&layout));
    assert_eq!(
        receipt.status,
        ReceiptStatus::Accepted,
        "internal_kernel configure must be accepted: {:?}",
        receipt.error_code
    );
    // 写入侧纪律钉死：mode_r2 承真值，base mode 列是 R1 词表占位 'off'。
    let conn = rusqlite::Connection::open(layout.root.join(".hexagon/state.db")).unwrap();
    let (base_mode, mode_r2): (String, Option<String>) = conn
        .query_row(
            "SELECT mode, mode_r2 FROM kernel_runtime_modes WHERE project_id='p_kernel_r1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(mode_r2.as_deref(), Some("internal_kernel"));
    assert_eq!(
        base_mode, "off",
        "base mode column must stay R1 placeholder—writes go to mode_r2"
    );
    // 有效 mode（COALESCE 读取）= internal_kernel。
    let effective: String = conn
        .query_row(
            "SELECT COALESCE(mode_r2, mode) FROM kernel_runtime_modes WHERE project_id='p_kernel_r1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(effective, "internal_kernel");
}

#[test]
fn configure_internal_kernel_missing_required_evidence_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    for (case, ev) in [
        (
            "missing repo_root",
            json!({"approval_mode":"restricted","provider_kind":"anthropic"}),
        ),
        (
            "missing approval_mode",
            json!({"repo_root":"/x","provider_kind":"anthropic"}),
        ),
        (
            "missing provider_kind",
            json!({"repo_root":"/x","approval_mode":"restricted"}),
        ),
        (
            "approval_mode out of vocabulary",
            json!({"repo_root":"/x","approval_mode":"yolo","provider_kind":"anthropic"}),
        ),
    ] {
        let receipt = rt.submit(
            super::CMD_CONFIGURE_KERNEL,
            format!("cfg-bad-{case}"),
            json!({"mode":"internal_kernel","evidence":ev}),
        );
        assert_eq!(
            receipt.status,
            ReceiptStatus::Rejected,
            "{case} must be rejected"
        );
        assert_eq!(
            receipt.error_code.as_deref(),
            Some("precondition_failed"),
            "{case} typed rejection"
        );
    }
}

#[test]
fn submit_internal_kernel_variable_max_rounds_and_frozen_resolution() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let receipt = configure(&rt, production_evidence(&layout));
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    // 生产 mode：max_rounds=7（非 fixture 常量）必须放行——值随 env 冻结。
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-1".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "prod instruction",
            "initial_request": production_request(7),
        }),
    );
    assert_eq!(
        receipt.status,
        ReceiptStatus::Accepted,
        "production submit must be accepted: {:?}",
        receipt.error_code
    );
    // frozen resolution 从 configure evidence 参数化——不是 fixture 硬编码。
    let conn = rusqlite::Connection::open(layout.root.join(".hexagon/state.db")).unwrap();
    let resolution: String = conn
        .query_row(
            "SELECT resolution_json FROM kernel_turns WHERE project_id='p_kernel_r1' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let resolution: Value = serde_json::from_str(&resolution).unwrap();
    assert_eq!(resolution["approval_mode"], json!("restricted"));
    assert_eq!(resolution["provider_kind"], json!("anthropic"));
    assert_eq!(resolution["owned_globs"], json!(["src/**"]));
    assert_eq!(resolution["frozen_env"]["max_rounds"], json!(7));
}

#[test]
fn submit_internal_kernel_round_nonzero_still_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    // round 非 0 是结构性拒绝——两 mode 同律（turn 生命周期从 round 0 开始）。
    let mut req = production_request(7);
    req["messages"][2]["content"][0]["text"] = json!(production_tail_text(1, 7));
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-bad-round".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "x",
            "initial_request": req,
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("unsupported_content"));
}

#[test]
fn submit_internal_kernel_missing_max_rounds_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    // max_rounds 缺席=unsupported_content——生产 mode 不猜默认值（R2 无
    // 隐式默认原则：组装侧必须显式给值并随 env 冻结）。
    let tail = serde_json::to_string(&json!({"env":{
        "unix_time": 1_700_000_000u64,
        "round": 0,
    }}))
    .unwrap();
    let mut req = production_request(7);
    req["messages"][2]["content"][0]["text"] = json!(tail);
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-no-maxrounds".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "x",
            "initial_request": req,
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("unsupported_content"));
}

#[test]
fn submit_internal_kernel_before_configure_rejected() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    // mode 行不存在=未配置——与 fixture 同律 precondition_failed。
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-unconfigured".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "x",
            "initial_request": production_request(7),
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Rejected);
    assert_eq!(receipt.error_code.as_deref(), Some("precondition_failed"));
}

// ---------- R2-P5b epoch（spec §6）----------

static USAGE_ROW_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn insert_usage_row(
    db_path: &std::path::Path,
    cost_known: i64,
    cost_mc: i64,
    reserved: i64,
    state: &str,
) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute(
        "INSERT INTO usage(project_id,record_kind,request_id,request_state,cost_known,cost_millicents,reserved_mc,prompt_tokens,completion_tokens)
         VALUES('p_kernel_r1','request',?1,?2,?3,?4,?5,0,0)",
        rusqlite::params![
            format!(
                "r-{}-{}",
                cost_known,
                USAGE_ROW_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            ),
            state,
            cost_known,
            cost_mc,
            reserved
        ],
    )
    .unwrap();
}

fn epoch_fact(db_path: &std::path::Path) -> Value {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='kernel_epoch_committed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&payload).unwrap()
}

#[test]
fn epoch_fact_committed_with_high_water_and_baseline() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    // 历史面：两行 known settled（实额计）+一行 unknown 有 reserved
    //（按 reservation 计，INV-B9 不对称）+一行 pre-13 zero-reserved
    // unknown（按保守定额计——无 pricing evidence 时冻结常数 100_000）。
    insert_usage_row(&db_path, 1, 500, 0, "settled");
    insert_usage_row(&db_path, 1, 300, 0, "settled");
    insert_usage_row(&db_path, 0, 0, 700, "outcome_unknown");
    insert_usage_row(&db_path, 0, 0, 0, "outcome_unknown");
    let receipt = configure(&rt, production_evidence(&layout));
    assert_eq!(
        receipt.status,
        ReceiptStatus::Accepted,
        "configure: {:?}",
        receipt.error_code
    );
    let fact = epoch_fact(&db_path);
    assert!(fact["epoch_usage_rowid_high_water"].as_i64().unwrap() >= 4);
    // baseline=500+300+700+1*100_000=101_500。
    assert_eq!(fact["budget_baseline_mc"], json!(101_500));
    assert_eq!(fact["baseline_cost_known"], json!(false));
    assert_eq!(fact["unknown_count"], json!(2));
    assert_eq!(fact["conservative_flat_mc"], json!(100_000));
    // v1.7 决策输入事实化：inputs 快照随 fact——replay 可重建同结论。
    assert_eq!(fact["inputs"]["known_settled_sum_mc"], json!(800));
    assert_eq!(fact["inputs"]["unknown_reserved_sum_mc"], json!(700));
    assert_eq!(fact["inputs"]["pre13_zero_reserved_count"], json!(1));
}

#[test]
fn epoch_all_known_baseline_cost_known_true() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    insert_usage_row(&db_path, 1, 900, 0, "settled");
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    let fact = epoch_fact(&db_path);
    assert_eq!(fact["budget_baseline_mc"], json!(900));
    assert_eq!(fact["baseline_cost_known"], json!(true));
}

#[test]
fn epoch_quiet_window_blocks_on_pending_rows() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    // pending 行=真实模型 HTTP 在飞——静窗未开 typed 拒绝并点名阻塞行。
    insert_usage_row(&db_path, 0, 0, 400, "pending");
    let receipt = configure(&rt, production_evidence(&layout));
    assert_eq!(receipt.status, ReceiptStatus::Rejected);
    assert_eq!(
        receipt.error_code.as_deref(),
        Some("epoch_quiet_window_required")
    );
    let notice = receipt.notice.unwrap_or_default();
    assert!(
        notice.contains("blocking_rows"),
        "zombie 必须命名阻塞行: {notice}"
    );
    // 拒绝不产生半 import：无 epoch fact、无 configure fact。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let epoch_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='kernel_epoch_committed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(epoch_count, 0);
}

/// image-only 在飞行的端到端静窗阻塞（walkthrough 受试者键外发现
/// 核验修复的集成面）：image 行在 legacy admission union（usage.rs:265）
/// 同型属会计面——decider snapshot 全覆盖语义的行为端证据。writer
/// 竞态窗镜像的函数级钉死在 writer.rs 单元测试。
#[test]
fn epoch_quiet_window_blocks_on_image_dispatches() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    // 只插 image 在飞行（无 usage pending）——静窗必须未开。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO image_dispatches(project_id,event,request_id,timing_key,proposal,model) VALUES('p_kernel_r1','gen','r1','tk-1','{}','m')",
        [],
    )
    .unwrap();
    drop(conn);
    let receipt = configure(&rt, production_evidence(&layout));
    assert_eq!(receipt.status, ReceiptStatus::Rejected);
    assert_eq!(
        receipt.error_code.as_deref(),
        Some("epoch_quiet_window_required"),
        "image-only in-flight must close quiet window: {:?}",
        receipt.error_code
    );
    // 拒绝不产生半 import。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let epoch_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='kernel_epoch_committed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(epoch_count, 0);
    rt.shutdown();
}

#[test]
fn epoch_reentry_typed_rejection() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    // 重入（不同 idempotency key）→ typed epoch_already_committed——
    // mode flip 不走 configure，重复 configure 是病理调用形状（§6.5）。
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-p5-reentry".into(),
        json!({
            "mode": "internal_kernel",
            "evidence": production_evidence(&layout),
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Rejected);
    assert_eq!(
        receipt.error_code.as_deref(),
        Some("epoch_already_committed")
    );
}

#[test]
fn epoch_rules_imported_via_production_configure() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    let mut ev = production_evidence(&layout);
    ev["legacy_rules"] = json!([
        {"tool":"fs_write","shape":"src/*","effect":"allow","scope":"project"},
        {"tool":"bash","shape":"cargo *","effect":"deny","scope":"project"}
    ]);
    assert_eq!(configure(&rt, ev).status, ReceiptStatus::Accepted);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_permission_rules WHERE provenance='epoch_import'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn epoch_messages_imported_as_normalized_projection() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    // 会话历史：两条 owner/agent 消息——epoch 时 normalized projection
    // 进 kernel_legacy_messages（spec §6.2：不是伪造事件）。
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO messages(project_id,author,body,tokens) VALUES('p_kernel_r1','owner','first instruction','[]')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages(project_id,author,body,tokens) VALUES('p_kernel_r1','agent-x','working on it','[]')",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let mut st = conn
        .prepare(
            "SELECT author,body,provenance,epoch_event_seq FROM kernel_legacy_messages WHERE project_id='p_kernel_r1' ORDER BY import_seq",
        )
        .unwrap();
    let rows: Vec<(String, String, String, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "owner");
    assert_eq!(rows[0].1, "first instruction");
    assert_eq!(rows[1].0, "agent-x");
    for (_, _, prov, seq) in &rows {
        assert_eq!(prov, "epoch_import");
        assert!(*seq > 0);
    }
}

fn production_evidence_with_pricing(layout: &FixtureLayout, cap_mc: i64) -> Value {
    json!({
        "repo_root": layout.root.to_string_lossy(),
        "approval_mode": "restricted",
        "provider_kind": "anthropic",
        "owned_globs": ["src/**"],
        "pricing": {
            "slots": {
                "default": {
                    "output_token_limit": 1000,
                    "price": {
                        "prompt_per_1k_mc": 1,
                        "completion_per_1k_mc": 1,
                    },
                },
            },
            "budget_cap_mc": cap_mc,
        },
    })
}

fn wait_terminal_outcome(db_path: &std::path::Path) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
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
                    return outcome;
                }
            }
        }
        assert!(std::time::Instant::now() < deadline, "turn never terminal");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// 双记分治 waterline（spec §6.2/§3.2）：baseline 一次性计入+
/// 水下行从 live union 排除——双计则本测试的 cap 窗口必然误拒。
#[test]
fn waterline_baseline_counted_once_not_double() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    // 历史消费 1000mc known settled——epoch 后 baseline=1000。
    insert_usage_row(&db_path, 1, 1000, 0, "settled");
    // cap=1100：正确数学 spent=1000+小 reservation 放行；双计
    // spent=2000 必拒。cap 窗口 1100∈(1000+ε, 2000) 判别双计。
    let receipt = configure(&rt, production_evidence_with_pricing(&layout, 1100));
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-waterline".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "hi",
            "initial_request": production_request(1),
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    let outcome = wait_terminal_outcome(&db_path);
    assert_eq!(
        outcome, "finished",
        "double-count would falsely reject at cap 1100 with baseline 1000"
    );
    // R2C-ADMIT-SNAPSHOT replay 重建钉死：仅凭事实流（kernel_events
    // 载荷，无 live 表）重建 admission 输入并重判——必须与 pass 结论
    // 一致。basis=writer_in_tx（权威复核补丁后）非 decider_snapshot。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='usage_reserved' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: Value = serde_json::from_str(&payload).unwrap();
    let proj = &v["admission_projection"];
    assert_eq!(proj["basis"], json!("writer_in_tx"));
    let spent = proj["spent_mc"].as_i64().unwrap();
    let in_flight = proj["in_flight_mc"].as_i64().unwrap();
    let needed = proj["needed_mc"].as_i64().unwrap();
    let cap = proj["cap_mc"].as_i64().unwrap();
    // baseline 1000 计入 spent 一次——双计则 spent>=2000。
    assert_eq!(spent, 1000, "baseline counted exactly once");
    assert_eq!(cap, 1100);
    // 重建重判：同一纯函数同输入必同结论（pass）。
    assert!(super::usage_pure::admission_fits(
        &super::usage_pure::BudgetProjection {
            spent_mc: spent,
            in_flight_mc: in_flight,
        },
        needed,
        Some(cap),
    ));
    rt.shutdown();
}

/// 反方向钉死：baseline 真超 cap 时 admission 必拒——waterline 不是
/// 免检通道（保守方向一刀切，spec §6.2）。
#[test]
fn waterline_baseline_over_cap_rejects() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    let db_path = layout.root.join(".hexagon/state.db");
    insert_usage_row(&db_path, 1, 1000, 0, "settled");
    // cap=900 < baseline 1000——admission 必拒 typed terminal。
    let receipt = configure(&rt, production_evidence_with_pricing(&layout, 900));
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-overcap".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "hi",
            "initial_request": production_request(1),
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    let outcome = wait_terminal_outcome(&db_path);
    assert_eq!(outcome, "failed");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let err: String = conn
        .query_row(
            "SELECT terminal_error_code FROM kernel_effects WHERE kind='model_request' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(err, "budget_unavailable");
    // rejection 侧同律：effect_finished 事实携带 union 输入快照，
    // replay 重建必重判同结论（拒）。
    let payload: String = conn
        .query_row(
            "SELECT payload_json FROM kernel_events WHERE kind='effect_finished' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: Value = serde_json::from_str(&payload).unwrap();
    let proj = &v["projection"];
    let fits = super::usage_pure::admission_fits(
        &super::usage_pure::BudgetProjection {
            spent_mc: proj["spent_mc"].as_i64().unwrap(),
            in_flight_mc: proj["in_flight_mc"].as_i64().unwrap(),
        },
        proj["needed_mc"].as_i64().unwrap(),
        proj["cap_mc"].as_i64(),
    );
    assert!(!fits, "rejection inputs must replay to rejection");
    rt.shutdown();
}

// ---------- R2-P5c exporter（spec §4.3）----------

/// 承重墙钉死：kernel turn 的 owner instruction 与最终 assistant 文本
/// 翻译成 legacy messages 行（source='kernel' 标记+因果键幂等）——
/// 切回 legacy 后上下文连续性依赖此形状。幂等重放不双写。
#[test]
fn exporter_translates_turn_messages_with_source_marking() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "prod-turn-export".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "export me",
            "initial_request": production_request(1),
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    let db_path = layout.root.join(".hexagon/state.db");
    let outcome = wait_terminal_outcome(&db_path);
    assert_eq!(outcome, "finished");
    // 确定性 drain（不依赖异步 wiring 时序）+幂等重放两轮。
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 异步 wiring（dispatcher notice 循环）可能已先行 drain——两轮
    // 手动 drain 证幂等终态，不断言首轮计数（时序竞争无意义）。
    let _ = super::exporter::drain(&conn, "p_kernel_r1").unwrap();
    let n2 = super::exporter::drain(&conn, "p_kernel_r1").unwrap();
    let rows: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT author, body, COALESCE(source,'') FROM messages WHERE project_id='p_kernel_r1' ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2, "instruction+final answer, no dup: {rows:?}");
    assert_eq!(rows[0].0, "owner");
    assert_eq!(rows[0].1, "export me");
    assert_eq!(rows[1].0, "agent-prod");
    assert!(
        rows[1].1.contains(crate::kernel::FINAL_TEXT),
        "final assistant text must materialize: {:?}",
        rows[1].1
    );
    for (_, _, source) in &rows {
        assert_eq!(
            source, "kernel",
            "source marking is the filterable discipline"
        );
    }
    // 幂等：第二轮 drain 零新增（translated 行全部已盖章+因果键去重）。
    assert_eq!(n2, 0);
    // usage 翻译面：settled 行落 legacy usage 展示表（source='kernel'
    // +幂等键=request_id）；会计防双计——排除谓词下 legacy 侧 SUM=0
    //（会计真身只在 kernel_usage_entries，spec §4.1）。
    let usage_rows: Vec<(String, String)> = conn
        .prepare(
            "SELECT COALESCE(request_state,''), COALESCE(source,'') FROM usage WHERE project_id='p_kernel_r1'",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(usage_rows.len(), 1, "settled translation exactly once");
    assert_eq!(usage_rows[0].1, "kernel");
    assert!(
        usage_rows[0].0 == "settled" || usage_rows[0].0 == "outcome_unknown",
        "state vocabulary honest: {}",
        usage_rows[0].0
    );
    let legacy_only_sum: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(cost_millicents),0) FROM usage WHERE project_id='p_kernel_r1' AND (source IS NULL OR source!='kernel')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(legacy_only_sum, 0, "accounting exclusion—no double count");
    // events 翻译面（exporter-4）：turn 生命周期上 UI 时间线——
    // turn_started+turn_finished 各一行、source='kernel'、export_key
    // 因果键在场、幂等无重复。无工具回合无 tool_* 行=诚实无对应物。
    let ev_rows: Vec<(String, String)> = conn
        .prepare(
            "SELECT kind, COALESCE(source,'') FROM events WHERE project_id='p_kernel_r1' AND source='kernel' ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let kinds: Vec<&str> = ev_rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["turn_started", "turn_finished"],
        "turn lifecycle exactly once, in causal order: {kinds:?}"
    );
    let keyed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM events WHERE project_id='p_kernel_r1' AND source='kernel' AND json_extract(payload,'$.export_key') IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(keyed, 2, "every translated event carries causal key");
    rt.shutdown();
}

/// exporter lag 崩溃重放剧本（spec §10.5 验收行 R2C-EXPORTER-LAG）。
///
/// 复审捕获修正（批次封盘条件项，test-only）：初版是 vacuous green——
/// rt.shutdown() 的 exporter 终扫+200ms drain 循环使 lag 态在两条路径
/// 上都不可存活，「崩溃」时 turn2 早已被确定性翻译；且真正 mid-drain
/// 崩溃窗（逐行 INSERT 与 cursor UPDATE 两句 autocommit 之间）的
/// 已翻译未标记态从未被构造——三面幂等键从未被击发一次。本版按复审
/// 处方构造精确同构态：drain 完成后把 outbox 全行 cursor 回退 NULL
///（translations 保留+cursor 回退=崩溃于首个 cursor 更新前的精确
/// mid-drain 状态），重 drain 必须击发三面幂等键（insert-once 存在性
/// 检查命中既有行跳过）而零双写。shutdown 先于操作——join 后排斥
/// 异步 drain 线程竞争，操作面确定性。
#[test]
fn exporter_crash_replay_recovers_lag_exactly_once() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    let db_path = layout.root.join(".hexagon/state.db");
    let r1 = rt.submit(
        super::CMD_SUBMIT_TURN,
        "crash-turn-1".into(),
        json!({
            "agent_id": "agent-prod",
            "instruction": "before crash",
            "initial_request": production_request(1),
        }),
    );
    assert_eq!(r1.status, ReceiptStatus::Accepted);
    assert_eq!(wait_terminal_outcome(&db_path), "finished");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let _ = super::exporter::drain(&conn, "p_kernel_r1").unwrap();
    // 基线计数：三面翻译行（messages/events/usage）——崩溃后必须逐字
    // 保持，任何增长=幂等键未击发的双写。
    let count = |conn: &rusqlite::Connection, sql: &str| -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    let msg_sql =
        "SELECT COUNT(*) FROM messages WHERE project_id='p_kernel_r1' AND source='kernel'";
    let ev_sql = "SELECT COUNT(*) FROM events WHERE project_id='p_kernel_r1' AND source='kernel'";
    let usage_sql = "SELECT COUNT(*) FROM usage WHERE project_id='p_kernel_r1' AND source='kernel'";
    let base_msgs = count(&conn, msg_sql);
    let base_evs = count(&conn, ev_sql);
    let base_usage = count(&conn, usage_sql);
    assert!(
        base_msgs >= 2 && base_evs >= 2 && base_usage >= 1,
        "fixture must exercise all three translation surfaces: {base_msgs}/{base_evs}/{base_usage}"
    );
    // shutdown join 后排斥异步 drain 竞争——操作面确定性前提。
    rt.shutdown();
    // 构造精确 mid-drain 同构态：translations 全部保留+cursor 全行回退
    // ——崩溃于首个 cursor UPDATE 前的状态。重 drain 重新尝试每一行，
    // 幂等键三面全部击发。
    let rolled = conn
        .execute(
            "UPDATE kernel_export_outbox SET translated_wall_ms=NULL WHERE project_id='p_kernel_r1'",
            [],
        )
        .unwrap();
    assert!(
        rolled >= 3,
        "rollback must cover multi-row outbox: {rolled}"
    );
    let retranslated = super::exporter::drain(&conn, "p_kernel_r1").unwrap();
    assert_eq!(
        retranslated, rolled,
        "every rolled-back row re-attempted (attempt count, not insert count)"
    );
    // exactly-once 崩溃不变量：三面计数与基线逐字相等——幂等键全部
    // 击发命中，零双写。
    assert_eq!(count(&conn, msg_sql), base_msgs, "messages no dup");
    assert_eq!(count(&conn, ev_sql), base_evs, "events no dup");
    assert_eq!(count(&conn, usage_sql), base_usage, "usage no dup");
    // 恢复后重放=cursor 已重盖章，no-op。
    let replay = super::exporter::drain(&conn, "p_kernel_r1").unwrap();
    assert_eq!(replay, 0, "post-recovery replay must be a no-op");
    // 因果内容抽查：instruction 行逐字一行。
    let instructions: Vec<String> = conn
        .prepare(
            "SELECT body FROM messages WHERE project_id='p_kernel_r1' AND author='owner' AND source='kernel'",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(instructions, vec!["before crash"], "{instructions:?}");
}

/// fallback 幽灵预占自然层（spec §4.2 三层触发 (a)）：runtime shutdown
/// 强制终扫+kernel_runtime_stopped fact——runtime 死活最强证据形态，
/// 会计展示面区分活跃/残留的依据。钉死：fact 在场、incarnation 正确、
/// 幂等（同 key 重 submit 不双写）、终扫与分类同事务原子。
#[test]
fn runtime_shutdown_writes_kernel_runtime_stopped_fact() {
    let layout = FixtureLayout::build().unwrap();
    let rt = start_runtime(&layout);
    assert_eq!(
        configure(&rt, production_evidence(&layout)).status,
        ReceiptStatus::Accepted
    );
    rt.shutdown();
    let db_path = layout.root.join(".hexagon/state.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let rows: Vec<(String, String)> = conn
        .prepare(
            "SELECT kind, json_extract(payload_json,'$.process_incarnation') FROM kernel_events WHERE project_id='p_kernel_r1' AND kind='kernel_runtime_stopped'",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get::<_,Option<String>>(1)?.unwrap_or_default())))
        .unwrap()
        .collect::<Result<_,_>>()
        .unwrap();
    assert_eq!(rows.len(), 1, "stopped fact exactly once: {rows:?}");
    assert_eq!(rows[0].1, rt.process_incarnation);
    // 幂等纪律说明：final key 按 incarnation 确定性派生——同 incarnation
    // 任何重 submit 走 exact-duplicate 拒绝（机具已在他处钉死），新
    // incarnation 的 boot/reconcile 扫描用新 key 是正确语义（每次死亡
    // 各写各的死亡证明）。
}
