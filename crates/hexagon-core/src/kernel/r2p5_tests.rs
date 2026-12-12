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
    let provider = Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
        crate::kernel::FINAL_TEXT,
    )]));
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
