//! R2-P4 验收测试（spec §10.1 P4）：T3 bash 保守子集+cancel 状态机+
//! lease expiry 时钟矩阵。
//!
//! bash 面纪律（spec §3.3.3）：一律 ask（不移植 shell-like 启发式）；
//! 凭据词命中 Deny（legacy 纯函数单源）；background/持久 session
//! Unsupported typed；执行复用 legacy sandbox funnel（执行面豁免）；
//! witness 闸按 FIX-1 同型——lease 对 bash 必查 witness，rule-allowed
//! 由批决策合成（remembered bash e2e 恰为正向覆盖）。

use super::cmd::ReceiptStatus;
use super::fixture::FixtureLayout;
use crate::provider::ScriptedProvider;
use crate::provider::{ChatResponse, ToolDef, Usage};
use serde_json::{json, Value};
use std::sync::Arc;

fn usage(prompt: u64, completion: u64) -> Usage {
    Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: prompt,
        completion_tokens: completion,
        ..Default::default()
    }
}

fn bash_script(call_id: &str, input: Value) -> ChatResponse {
    let mut r = crate::turn::tool_response(vec![(call_id, "bash", input)]);
    r.usage = usage(101, 3);
    r
}

fn final_script() -> ChatResponse {
    let mut r = crate::turn::text_response(crate::kernel::FINAL_TEXT);
    r.usage = usage(202, 4);
    r
}

fn tool_defs() -> Vec<ToolDef> {
    ["fs_read", "fs_write", "fs_patch", "bash"]
        .iter()
        .map(|name| ToolDef {
            name: name.to_string(),
            description: "t3".into(),
            input_schema: json!({"type":"object","properties":{"cmd":{"type":"string"}}}),
        })
        .collect()
}

fn start(
    layout: &FixtureLayout,
    script: Vec<ChatResponse>,
) -> (
    super::runtime::KernelRuntime,
    std::path::PathBuf,
    Arc<ScriptedProvider>,
) {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let provider = Arc::new(ScriptedProvider::new(script));
    let mut providers: std::collections::HashMap<String, Arc<dyn crate::provider::ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), provider.clone());
    let rt = super::runtime::KernelRuntime::start(super::runtime::RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path: db_path.clone(),
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: "t3-inc".into(),
        tool_exec: Some(super::runtime::ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap();
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-t3".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": true,
                "script_sha256": "t3-script",
                "tools_sha256": "t3-tools",
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "t3-static",
                "repo_root": layout.root.to_string_lossy(),
            },
        }),
    );
    assert_eq!(
        receipt.status,
        ReceiptStatus::Accepted,
        "configure: {:?}",
        receipt.error_code
    );
    (rt, db_path, provider)
}

fn submit(rt: &super::runtime::KernelRuntime, cref: &str) {
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        cref.into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": {
                "model_slot": "default",
                "messages": [
                    {"role":"system","content":[{"type":"text","text":"sys"}]},
                    {"role":"user","content":[{"type":"text","text":crate::kernel::FIXTURE_INSTRUCTION}]},
                    {"role":"user","content":[{"type":"text","text":"{\"env\":{\"unix_time\":1700000000,\"round\":0,\"max_rounds\":32,\"python\":\"python3\",\"browser_verify\":\"unavailable\"}}"}]},
                ],
                "tools": tool_defs(),
                "search_route": null,
            },
        }),
    );
    assert_eq!(
        receipt.status,
        ReceiptStatus::Accepted,
        "submit: {:?}",
        receipt.error_code
    );
}

fn wait_terminal(db_path: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let conn = rusqlite::Connection::open(db_path).unwrap();
        let state: String = conn
            .query_row("SELECT state FROM kernel_turns LIMIT 1", [], |r| r.get(0))
            .unwrap_or_default();
        if state == "terminal" {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "turn never terminal (state={state})"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn wait_permission(db_path: &std::path::Path) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let conn = rusqlite::Connection::open(db_path).unwrap();
        if let Ok(id) = conn.query_row(
            "SELECT permission_id FROM kernel_permissions WHERE state='pending' LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        ) {
            return id;
        }
        if std::time::Instant::now() >= deadline {
            let conn = rusqlite::Connection::open(db_path).unwrap();
            let mut st = conn
                .prepare("SELECT kind,receipt_status,COALESCE(receipt_error_code,'-') FROM kernel_commands WHERE kind != 'ScanRecovery' ORDER BY rowid")
                .unwrap();
            let rows: Vec<String> = st
                .query_map([], |r| {
                    Ok(format!(
                        "{}:{}:{}",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?
                    ))
                })
                .unwrap()
                .flatten()
                .collect();
            let attempts: Vec<String> = conn
                .prepare("SELECT attempt_id,state,lease_incarnation,heartbeat_seq FROM kernel_effect_attempts")
                .unwrap()
                .query_map([], |r| {
                    Ok(format!(
                        "{}:{}:{}:hb{}",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?
                    ))
                })
                .unwrap()
                .flatten()
                .collect();
            eprintln!("ATTEMPTS={attempts:?}");
            let effects: Vec<String> = conn
                .prepare("SELECT effect_id,state,kind FROM kernel_effects")
                .unwrap()
                .query_map([], |r| {
                    Ok(format!(
                        "{}:{}:{}",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?
                    ))
                })
                .unwrap()
                .flatten()
                .collect();
            panic!("permission never appeared commands={rows:?} effects={effects:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn approve(rt: &super::runtime::KernelRuntime, permission_id: &str, extra: Value) {
    let mut payload = json!({
        "permission_id": permission_id,
        "decision": "approve_once",
        "actor": "owner",
    });
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            payload[k] = v.clone();
        }
    }
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(permission_id, "approve_once"),
        payload,
    );
    assert_eq!(
        receipt.status,
        ReceiptStatus::Accepted,
        "approve: {:?}",
        receipt.error_code
    );
}

fn scalar<T: rusqlite::types::FromSql>(conn: &rusqlite::Connection, sql: &str) -> T {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn t3_bash_deny_credential_hits() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![
        bash_script("call_b1", json!({"cmd": "cat .env"})),
        final_script(),
    ];
    let (rt, db_path, _p) = start(&layout, script);
    submit(&rt, "t3-deny-cred");
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // `cat .env` 命中凭据词表（legacy bash_hits_credentials 同词表）——
    // typed denied，无 permission 不问 owner。
    assert_eq!(
        scalar::<String>(
            &conn,
            "SELECT result_class FROM kernel_tool_batch_items WHERE tool_name='bash' LIMIT 1"
        ),
        "denied"
    );
    assert_eq!(
        scalar::<i64>(&conn, "SELECT COUNT(*) FROM kernel_permissions"),
        0,
        "credential deny must not ask owner"
    );
    // 不执行：没有 effect intent 落库。
    assert_eq!(
        scalar::<i64>(
            &conn,
            "SELECT COUNT(*) FROM kernel_effects WHERE kind='tool'"
        ),
        0,
        "denied bash must never produce an effect"
    );
    rt.shutdown();
}

#[test]
fn t3_bash_background_and_session_unsupported() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![
        bash_script("call_bg", json!({"cmd": "echo x", "background": true})),
        bash_script("call_ss", json!({"cmd": "echo x", "session": "s1"})),
        final_script(),
    ];
    let (rt, db_path, _p) = start(&layout, script);
    submit(&rt, "t3-unsupported");
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // spec §3.3.3：background/持久 session 不进 kernel R2——typed
    // unsupported 反馈，不问 owner 不执行。
    assert_eq!(
        scalar::<i64>(
            &conn,
            "SELECT COUNT(*) FROM kernel_tool_batch_items WHERE tool_name='bash' AND status='unsupported'"
        ),
        2,
        "both background and session forms must be typed unsupported"
    );
    assert_eq!(
        scalar::<i64>(&conn, "SELECT COUNT(*) FROM kernel_permissions"),
        0
    );
    rt.shutdown();
}

#[test]
fn t3_bash_ask_approve_executes_canonical_output() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![
        bash_script("call_e", json!({"cmd": "echo hello-kernel-bash"})),
        final_script(),
    ];
    let (rt, db_path, _p) = start(&layout, script);
    submit(&rt, "t3-e2e");
    let pid = wait_permission(&db_path);
    approve(&rt, &pid, Value::Null);
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let result: String = scalar(
        &conn,
        "SELECT canonical_result_json FROM kernel_tool_batch_items WHERE tool_name='bash' LIMIT 1",
    );
    let result: Value = serde_json::from_str(&result).unwrap();
    // F3 冻结点实证：canonical observation 逐键镜像 legacy run_oneshot
    // 词表——exit_code/timed_out/stdout/stderr 在场且形状正确。外层是
    // 模型可见 tool_result 信封（fs 族同型），content 串化 JSON 承载
    // run_oneshot 输出本体。
    let content: Value = serde_json::from_str(result["content"].as_str().unwrap_or("{}"))
        .unwrap_or_else(|_| panic!("content must be stringified json: {result}"));
    assert!(
        content["stdout"]
            .as_str()
            .unwrap_or("")
            .contains("hello-kernel-bash"),
        "stdout must reach canonical result: {result}"
    );
    assert_eq!(content["exit_code"].as_i64(), Some(0));
    assert!(content.get("timed_out").is_some(), "timed_out key missing");
    assert!(content.get("stderr").is_some(), "stderr key missing");
    // 授权 witness 在案（owner approve 来源）。
    assert_eq!(
        scalar::<i64>(
            &conn,
            "SELECT COUNT(*) FROM kernel_events WHERE kind='effect_authorized'"
        ),
        1
    );
    rt.shutdown();
}

#[test]
fn t3_bash_remembered_allow_skips_second_permission() {
    let layout = FixtureLayout::build().unwrap();
    // 两轮同形 bash——第二轮命中 remember 规则豁免 ask。
    let mk = |id: &str| bash_script(id, json!({"cmd": "echo kernel-remember"}));
    let script = vec![mk("call_r1"), mk("call_r2"), final_script()];
    let (rt, db_path, _p) = start(&layout, script);
    submit(&rt, "t3-remember");
    let pid = wait_permission(&db_path);
    // approve 携 remember_shape——legacy 形状词表：exact:<cmd>。
    approve(
        &rt,
        &pid,
        json!({"remember_shape": "exact:echo kernel-remember", "remember_scope": "project"}),
    );
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 全程恰一张 permission（第二轮 remembered 豁免二次 ask）。
    assert_eq!(
        scalar::<i64>(&conn, "SELECT COUNT(*) FROM kernel_permissions"),
        1,
        "remembered bash must not re-ask"
    );
    // 两条 bash 都执行成功（rule-allowed 的合成 witness 链路正向覆盖——
    // 缺 witness 时 lease 闸 fail-closed 第二条永不执行）。
    assert_eq!(
        scalar::<i64>(
            &conn,
            "SELECT COUNT(*) FROM kernel_tool_batch_items WHERE tool_name='bash' AND status='succeeded'"
        ),
        2,
        "both bash items must execute (synthesized witness present)"
    );
    // 合成 witness 的 authority provenance=rule 在案。
    let rule_witnesses: i64 = scalar(
        &conn,
        "SELECT COUNT(*) FROM kernel_events WHERE kind='effect_authorized' AND json_extract(payload_json,'$.authority')='rule'",
    );
    assert!(
        rule_witnesses >= 1,
        "rule-sourced witness must be synthesized for the remembered bash"
    );
    rt.shutdown();
}

#[test]
fn t3_bash_sandbox_write_escape_blocked() {
    // sandbox funnel 复用实证（spec §10 P4 验收行）：seatbelt 写仓外失败。
    // 若 funnel 缺失/退化，逃逸文件会被真写出——本断言即失败。
    let layout = FixtureLayout::build().unwrap();
    let escape = layout
        .root
        .parent()
        .unwrap()
        .join(format!("escape-proof-{}", std::process::id()));
    let _ = std::fs::remove_file(&escape);
    let cmd = format!("touch {}", escape.display());
    let script = vec![bash_script("call_x", json!({"cmd": cmd})), final_script()];
    let (rt, db_path, _p) = start(&layout, script);
    submit(&rt, "t3-sandbox");
    let pid = wait_permission(&db_path);
    approve(&rt, &pid, Value::Null);
    wait_terminal(&db_path);
    assert!(
        !escape.exists(),
        "sandbox funnel must block writes outside repo (seatbelt)"
    );
    rt.shutdown();
}

#[test]
fn t3_bash_deny_decision_terminal_no_execution() {
    // owner deny：permission resolved deny → effect terminal 不执行。
    let layout = FixtureLayout::build().unwrap();
    let marker = layout.root.join("bash-deny-marker");
    let cmd = format!("touch {}", marker.display());
    let script = vec![bash_script("call_d", json!({"cmd": cmd})), final_script()];
    let (rt, db_path, _p) = start(&layout, script);
    submit(&rt, "t3-deny-owner");
    let pid = wait_permission(&db_path);
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&pid, "deny"),
        json!({"permission_id": pid, "decision": "deny", "actor": "owner"}),
    );
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    wait_terminal(&db_path);
    assert!(!marker.exists(), "owner-denied bash must never execute");
    rt.shutdown();
}

// ---------- lease expiry 时钟矩阵（spec §5.3 mandatory，F1 并入 scan） ----------
// 纯 decider 粒度：snapshot 直构+scan envelope 控 scan_wall——矩阵测的是
// 分类表的时钟语义正确性，runtime 周期驱动只是触发器不是被测面。

use super::schema::{AttemptRow, DeciderSnapshot, EffectRow, TurnRow};

fn scan_env(wall: i64, incarnation: &str, key_seq: i64) -> super::cmd::CommandEnvelope {
    super::cmd::CommandEnvelope::new(
        super::CMD_SCAN_RECOVERY,
        format!("scan-test-{key_seq}"),
        json!({}),
        wall,
    )
    .with_incarnation(incarnation)
}

/// 单 effect+attempt 的最小快照。effect_kind 控制 usage 面（model_request
/// 才有 reservation 语义），本矩阵用 tool 面聚类时钟逻辑。
// 测试 fixture 构造器参数即矩阵维度——仓库惯例（tools/mod.rs 同型）
// 用 allow 不引入包装结构噪音。
#[allow(clippy::too_many_arguments)]
fn expiry_snap(
    effect_state: &str,
    attempt_state: &str,
    leased_wall: i64,
    duration: i64,
    expires: i64,
    hb_seq: i64,
    hb_wall: i64,
    started: Option<i64>,
    incarnation: &str,
) -> DeciderSnapshot {
    let mut snap = DeciderSnapshot::default();
    snap.effects.insert(
        "ke_x".into(),
        EffectRow {
            effect_id: "ke_x".into(),
            kind: "tool".into(),
            turn_id: Some("kt_x".into()),
            batch_id: None,
            batch_ordinal: None,
            tool_call_id: None,
            state: effect_state.into(),
            input_json: json!({"tool_name":"bash","input":{"cmd":"echo x"}}),
            resolution_json: json!({}),
            idempotency_key: "k".into(),
            current_attempt_no: 1,
        },
    );
    snap.attempts.insert(
        "ka_x".into(),
        AttemptRow {
            attempt_id: "ka_x".into(),
            effect_id: "ke_x".into(),
            attempt_no: 1,
            retry_class: "initial".into(),
            worker_id: "w".into(),
            lease_incarnation: incarnation.into(),
            lease_token_sha256: "tok".into(),
            leased_wall_ms: leased_wall,
            lease_duration_ms: duration,
            lease_expires_wall_ms: expires,
            heartbeat_seq: hb_seq,
            last_heartbeat_wall_ms: hb_wall,
            started_wall_ms: started,
            completed_wall_ms: None,
            state: attempt_state.into(),
        },
    );
    snap
}

/// attempt_id_of 与效果 id 的 deterministic 派生对齐——scan 内部按键查找。
fn snap_keyed(snap: &mut DeciderSnapshot) {
    let aid = super::decider::attempt_id_of("p_kernel_r1", "ke_x", 1);
    let row = snap.attempts.remove("ka_x").unwrap();
    snap.attempts.insert(aid, row);
}

fn classified(batch: &super::decider::DecisionBatch) -> Option<String> {
    batch
        .events
        .iter()
        .find(|e| e.kind == super::EV_EFFECT_OUTCOME_CLASSIFIED)
        .and_then(|e| e.payload["classification"].as_str().map(str::to_string))
}

#[test]
fn clock_matrix_a_expiry_precision_and_heartbeat_extension() {
    use super::decider::decide;
    // 行 a1：lease T=1000+30000 到期 31000——scan 恰在 31000 不 expire
    // （严格大于才算过期，与 heartbeat max 延展语义对齐）。
    let mut snap = expiry_snap(
        "leased", "leased", 1000, 30000, 31000, 0, 0, None, "inc-live",
    );
    snap_keyed(&mut snap);
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31000, "inc-live", 1));
    assert!(
        classified(&batch).is_none(),
        "at exact expiry lease still valid"
    );
    // 行 a2：31001 即过期——leased 无 start witness → not_started_redispatch。
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31001, "inc-live", 2));
    assert_eq!(
        classified(&batch).as_deref(),
        Some("not_started_redispatch")
    );
    // 行 a3：heartbeat 于 26000 延展至 56000——scan 31001 不动。
    let mut snap = expiry_snap(
        "leased", "leased", 1000, 30000, 56000, 1, 26000, None, "inc-live",
    );
    snap_keyed(&mut snap);
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31001, "inc-live", 3));
    assert!(
        classified(&batch).is_none(),
        "heartbeat extension must prevent expiry"
    );
    // 行 a4：心跳断续后——scan 56001 精确分类。
    let batch = decide(&snap, "p_kernel_r1", &scan_env(56001, "inc-live", 4));
    assert_eq!(
        classified(&batch).as_deref(),
        Some("not_started_redispatch")
    );
}

#[test]
fn clock_matrix_a_started_expiry_is_outcome_unknown_never_retry() {
    use super::decider::decide;
    // started+expired → outcome_unknown（start witness 保底：副作用可能
    // 已发生，绝不 supersede 重派——spec §5.3 分类表行 2）。
    let mut snap = expiry_snap(
        "running",
        "started",
        1000,
        30000,
        31000,
        0,
        0,
        Some(2000),
        "inc-live",
    );
    snap_keyed(&mut snap);
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31001, "inc-live", 10));
    assert_eq!(classified(&batch).as_deref(), Some("outcome_unknown"));
    // effect 置 outcome_unknown 非 pending（无盲重放面）。
    let eff = batch
        .mutations
        .iter()
        .find_map(|m| match m {
            super::decider::Mutation::UpdateEffect { state, .. } => Some(state.clone()),
            _ => None,
        })
        .unwrap_or_default();
    assert_eq!(eff, "outcome_unknown");
}

#[test]
fn clock_matrix_b_wall_clock_skew_monotone_robust() {
    use super::decider::decide;
    // 行 b1：墙钟回跳——scan_wall 小于 lease 墙钟时刻最多造成不 expire
    // （保守向正确：宁可不分类不可误分类）。lease 31000 到期，scan 墙钟
    // 回拨到 5000——即便真实经过远超 30s 也不 expire。
    let mut snap = expiry_snap(
        "leased", "leased", 1000, 30000, 31000, 0, 0, None, "inc-live",
    );
    snap_keyed(&mut snap);
    let batch = decide(&snap, "p_kernel_r1", &scan_env(5000, "inc-live", 20));
    assert!(
        classified(&batch).is_none(),
        "backward jump must be conservative (no expiry)"
    );
    // 行 b2：墙钟前跳（NTP 校正/休眠恢复）——scan 999999 过早 expire，
    // 但 started witness 保底分类 outcome_unknown 而非重派。
    let mut snap = expiry_snap(
        "running",
        "started",
        1000,
        30000,
        31000,
        2,
        20000,
        Some(2000),
        "inc-live",
    );
    snap_keyed(&mut snap);
    let batch = decide(&snap, "p_kernel_r1", &scan_env(999999, "inc-live", 21));
    assert_eq!(classified(&batch).as_deref(), Some("outcome_unknown"));
}

#[test]
fn clock_matrix_c_expiry_completion_race_loser_explicit() {
    use super::decider::decide;
    // 行 c：expiry 分类（superseded）后到达的 completion——同 generation
    // token 但 attempt 已非 leased/started：typed rejected 零 mutation
    // （loser explicit fact，version 复核语义）。
    let mut snap = expiry_snap(
        "leased",
        "superseded",
        1000,
        30000,
        31000,
        0,
        0,
        None,
        "inc-live",
    );
    snap_keyed(&mut snap);
    let aid = super::decider::attempt_id_of("p_kernel_r1", "ke_x", 1);
    let mut env = super::cmd::CommandEnvelope::new(
        super::CMD_COMPLETE_EFFECT,
        format!("complete-test-{aid}"),
        json!({
            "effect_id": "ke_x",
            "attempt_id": aid,
            "lease_token_sha256": "tok",
            "observation": {"status":"ok","output":{}},
        }),
        32000,
    );
    env.process_incarnation = "inc-live".into();
    let batch = decide(&snap, "p_kernel_r1", &env);
    assert_eq!(
        batch.receipt_status,
        super::cmd::ReceiptStatus::Rejected,
        "post-expiry completion must be typed loser"
    );
    assert!(
        batch.mutations.is_empty(),
        "loser must not mutate winner-classified state"
    );
}

#[test]
fn clock_matrix_cancelling_tightening_10s() {
    use super::decider::decide;
    // F2 冻结值实证：turn 置 cancelling 后不等原 lease 全长——lease
    // 81000 远未到期，但 heartbeat 基底 21000+10s 收紧后 scan 31001
    // 即分类。
    let mut snap = expiry_snap(
        "running",
        "started",
        1000,
        80000,
        81000,
        3,
        21000,
        Some(2000),
        "inc-live",
    );
    snap_keyed(&mut snap);
    snap.turns.insert(
        "kt_x".into(),
        TurnRow {
            turn_id: "kt_x".into(),
            agent_id: "a".into(),
            state: "tool_batch_active".into(),
            instruction: "i".into(),
            model_slot: "default".into(),
            resolution_json: json!({}),
            resolution_sha256: "r".into(),
            initial_tools_json: json!([]),
            initial_tools_sha256: "t".into(),
            continuation_index: 0,
            round: 0,
            next_message_seq: 0,
            active_batch_id: None,
            terminal_outcome: None,
            cancel_intent_seq: Some(7),
        },
    );
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31001, "inc-live", 30));
    assert_eq!(
        classified(&batch).as_deref(),
        Some("outcome_unknown"),
        "cancelling tightening must expire at hb+10s not full lease"
    );
    // 对照：非 cancelling 同参数 scan 不动。
    snap.turns.get_mut("kt_x").unwrap().cancel_intent_seq = None;
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31001, "inc-live", 31));
    assert!(
        classified(&batch).is_none(),
        "without cancelling no tightening"
    );
}

// ---------- Piece B：cancel 五态状态机（spec §5.2） ----------

/// 门控滴流 provider：stream 先出首个 delta，然后等 gate 打开；打开后
/// 按 drip_ms 逐块出剩余。deterministic cancel 竞态的唯一诚实构造——
/// 测试代码与 worker 线程的真实并行不伪造。
struct GateProvider {
    resp: std::sync::Mutex<Option<ChatResponse>>,
    gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    drip_ms: u64,
    chunk: usize,
    calls: std::sync::Mutex<usize>,
}

impl GateProvider {
    fn new(resp: ChatResponse, drip_ms: u64, chunk: usize) -> Arc<Self> {
        Arc::new(Self {
            resp: std::sync::Mutex::new(Some(resp)),
            gate: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            drip_ms,
            chunk,
            calls: std::sync::Mutex::new(0),
        })
    }
    fn open(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}

impl crate::provider::ModelProvider for GateProvider {
    fn complete(
        &self,
        _req: &crate::provider::ChatRequest,
    ) -> Result<ChatResponse, crate::provider::ProviderError> {
        Err(crate::provider::ProviderError::ScriptExhausted)
    }
    fn stream(
        &self,
        _req: &crate::provider::ChatRequest,
        sink: &mut crate::provider::StreamSink<'_>,
    ) -> Result<ChatResponse, crate::provider::ProviderError> {
        *self.calls.lock().unwrap() += 1;
        let resp = self
            .resp
            .lock()
            .unwrap()
            .take()
            .ok_or(crate::provider::ProviderError::ScriptExhausted)?;
        let text = resp
            .content
            .iter()
            .filter_map(|b| {
                if let crate::provider::ContentBlock::Text { text, .. } = b {
                    Some(text.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("");
        let chars: Vec<char> = text.chars().collect();
        let mut pos = 0usize;
        let mut first = true;
        while pos < chars.len() {
            if !first {
                // 等 gate：关闭期间 worker 的反压旗有机会先到——两方
                // 都是真机制不伪造时序。
                let mut open = self.gate.0.lock().unwrap();
                while !*open {
                    open = self.gate.1.wait(open).unwrap();
                }
                drop(open);
                if self.drip_ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(self.drip_ms));
                }
            }
            first = false;
            let end = (pos + self.chunk).min(chars.len());
            let piece: String = chars[pos..end].iter().collect();
            pos = end;
            if !sink(&crate::provider::StreamDelta::Text(piece)) {
                return Err(crate::provider::ProviderError::WithUsage(
                    Box::new(crate::provider::ProviderError::Interrupted),
                    resp.usage.clone(),
                ));
            }
        }
        Ok(resp)
    }
}

fn cancel(rt: &super::runtime::KernelRuntime, key: &str, turn_id: &str) -> super::cmd::Receipt {
    rt.submit(
        super::CMD_CANCEL_TURN,
        key.into(),
        json!({"turn_id": turn_id, "reason": "test_cancel"}),
    )
}

fn turn_id_of(db_path: &std::path::Path) -> String {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row("SELECT turn_id FROM kernel_turns LIMIT 1", [], |r| r.get(0))
        .unwrap()
}

fn wait_cancel_committed(db_path: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let conn = rusqlite::Connection::open(db_path).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM kernel_turns WHERE cancel_intent_seq IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if n > 0 {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "cancel intent never committed"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn text_resp(text: &str) -> ChatResponse {
    let mut r = crate::turn::text_response(text);
    r.usage = usage(300, 50);
    r
}

/// spec §5.2 核心语义：cancel intent commit 后自然完成的 winner 不得
/// 复活 turn——终局 interrupted 不是 finished，无 continuation。
/// heartbeat 默认 2s 节奏：gate 打开后流即刻完成，notice 来不及置旗，
/// 本测例隔离的是 decider 闸本身（反压路径由下一测例覆盖）。
#[test]
fn cancel_model_effect_active_winner_never_revives() {
    let layout = FixtureLayout::build().unwrap();
    // GateProvider 替代 ScriptedProvider——构造 runtime 需要手动装配。
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let long_text = "x".repeat(4000);
    let gate_prov = GateProvider::new(text_resp(&long_text), 0, 100);
    let mut providers: std::collections::HashMap<String, Arc<dyn crate::provider::ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), gate_prov.clone());
    let rt = super::runtime::KernelRuntime::start(super::runtime::RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path: db_path.clone(),
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: "cancel-w1".into(),
        tool_exec: Some(super::runtime::ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap();
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-cancel-1".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": true,
                "script_sha256": "c1",
                "tools_sha256": "c1",
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "c1",
                "repo_root": layout.root.to_string_lossy(),
            },
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    submit(&rt, "sub-cancel-1");
    // 等 effect started（流式进行中——gate 关闭，worker 阻塞在第二块前）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM kernel_effect_attempts WHERE state='started'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if n > 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never started");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let tid = turn_id_of(&db_path);
    let r = cancel(&rt, "cancel-1", &tid);
    assert_eq!(
        r.status,
        ReceiptStatus::Accepted,
        "cancel: {:?}",
        r.error_code
    );
    wait_cancel_committed(&db_path);
    // 现在放行——natural completion 全体流向 decider：winner 不得复活。
    gate_prov.open();
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (outcome, reason): (String, String) = conn
        .query_row(
            "SELECT terminal_outcome,terminal_reason FROM kernel_turns LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(outcome, "interrupted", "winner 不得复活为 finished");
    assert!(
        reason.starts_with("cancelled:"),
        "reason 应 typed cancelled，实际 {reason}"
    );
    // usage 照 settle（spec 原文）——natural completion 的 token 是真实
    // 计费事实不因取消消失。
    let settled: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_usage_entries WHERE state='settled'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert!(settled > 0, "usage 必须 settle");
    // 无 continuation：effect 唯一（无第二轮 model intent）。
    let effects: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_effects", [], |r| r.get(0))
        .unwrap();
    assert_eq!(effects, 1, "cancel 后不得调度新 effect");
    rt.shutdown();
}

/// spec §5.2 反压路径：heartbeat notice→sink false→Interrupted 作
/// completion observation 回灌。heartbeat 100ms+滴流 30ms/块——cancel
/// 后的第二次心跳携带 notice，流在天然结束前被叫停。
#[test]
fn cancel_model_effect_active_backpressure_interrupted() {
    let layout = FixtureLayout::build().unwrap();
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    // 大文本+慢滴流：天然完成需 ~120 块×30ms=3.6s，notice 回路 ~200ms
    // 内闭合——反压先于自然终态，deterministic 不靠运气。
    let long_text = "y".repeat(12000);
    let gate_prov = GateProvider::new(text_resp(&long_text), 30, 100);
    gate_prov.open();
    let mut providers: std::collections::HashMap<String, Arc<dyn crate::provider::ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), gate_prov.clone());
    let rt = super::runtime::KernelRuntime::start(super::runtime::RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path: db_path.clone(),
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: "cancel-bp".into(),
        tool_exec: Some(super::runtime::ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: Some(100),
    })
    .unwrap();
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-cancel-bp".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": true,
                "script_sha256": "cbp",
                "tools_sha256": "cbp",
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "cbp",
                "repo_root": layout.root.to_string_lossy(),
            },
        }),
    );
    assert_eq!(receipt.status, ReceiptStatus::Accepted);
    submit(&rt, "sub-cancel-bp");
    // 流一开始即 cancel——不等 started，反压语义不依赖启动后时长。
    std::thread::sleep(std::time::Duration::from_millis(300));
    let tid = turn_id_of(&db_path);
    let r = cancel(&rt, "cancel-bp-1", &tid);
    assert_eq!(
        r.status,
        ReceiptStatus::Accepted,
        "cancel: {:?}",
        r.error_code
    );
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "interrupted");
    // 反压证据：CompleteEffect observation 自报 interrupted（不是自然
    // 完成的 ok 后由闸改写）——两路径在 payload 层可区分。
    let interrupted_compl: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_commands WHERE kind='CompleteEffect' AND payload_json LIKE '%interrupted%'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert!(
        interrupted_compl > 0,
        "worker 应观察 Interrupted 回灌（反压闭环证据）"
    );
    rt.shutdown();
}

/// permission_wait 行（spec §5.2）：cancel 直接 terminal；permission
/// cancelled 不再可决；未 started effect cancelled；item not_started。
#[test]
fn cancel_permission_wait_direct_terminal() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![bash_script("c1", json!({"cmd":"echo hi"})), final_script()];
    let (rt, db_path, _provider) = start(&layout, script);
    submit(&rt, "sub-cancel-pw");
    let pid = wait_permission(&db_path);
    let tid = turn_id_of(&db_path);
    let r = cancel(&rt, "cancel-pw-1", &tid);
    assert_eq!(
        r.status,
        ReceiptStatus::Accepted,
        "cancel rejected: {:?}",
        r.error_code
    );
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "interrupted");
    let perm_state: String = conn
        .query_row(
            "SELECT state FROM kernel_permissions WHERE permission_id=?1",
            [&pid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        perm_state, "cancelled",
        "pending permission 须 cancelled 终态"
    );
    let effect_state: String = conn
        .query_row(
            "SELECT state FROM kernel_effects WHERE kind='tool' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(effect_state, "cancelled");
    let ns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_tool_batch_items WHERE status='not_started'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert!(ns > 0, "未终局 item 须 not_started");
    // 不再可决：cancelled 后的 approve 必须 typed rejected。
    let r2 = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        "resolve-after-cancel".into(),
        json!({"permission_id": pid, "decision": "approve", "scope": "once"}),
    );
    assert_eq!(
        r2.status,
        ReceiptStatus::Rejected,
        "cancelled permission 不得可决"
    );
    drop(conn);
    rt.shutdown();
}

/// terminal 行：幂等——turn 已 terminal 后 cancel accepted 且零新事实。
#[test]
fn cancel_terminal_idempotent() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![final_script()];
    let (rt, db_path, _provider) = start(&layout, script);
    submit(&rt, "sub-cancel-term");
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let before: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_events", [], |r| r.get(0))
        .unwrap();
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "finished", "前置：turn 应自然完成");
    drop(conn);
    let tid = turn_id_of(&db_path);
    let r = cancel(&rt, "cancel-term-1", &tid);
    assert_eq!(r.status, ReceiptStatus::Accepted, "幂等回显仍 accepted");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let after: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before, after, "幂等路径零新事件");
    let nulls: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_turns WHERE cancel_intent_seq IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(nulls, 1, "幂等路径不置 cancel 旗标");
    drop(conn);
    rt.shutdown();
}

/// tool_batch_active 行（spec §5.2）：在途 effect 跑完照常入账（results
/// committed），但不发下轮 model intent——批尽即 terminal interrupted。
#[test]
fn cancel_tool_batch_active_closeout_terminal() {
    let layout = FixtureLayout::build().unwrap();
    let script = vec![
        bash_script("c1", json!({"cmd":"echo done"})),
        final_script(),
    ];
    let (rt, db_path, provider) = start(&layout, script);
    submit(&rt, "sub-cancel-tb");
    let pid = wait_permission(&db_path);
    approve(&rt, &pid, json!({}));
    // 等 tool started（lease+exec 中）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM kernel_effect_attempts WHERE state='started'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if n > 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "tool never started");
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let tid = turn_id_of(&db_path);
    let r = cancel(&rt, "cancel-tb-1", &tid);
    // echo 极快——cancel 可能落在 completion 之后（turn 已 closeout 或
    // 甚至 terminal）。两时序都合法：本测例断的是「closeout 闸存在且
    // 方向正确」，时序敏感性用结果分路断言吸收。
    assert_eq!(r.status, ReceiptStatus::Accepted);
    wait_terminal(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let model_calls = provider.recorded().len();
    let cancel_won: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_turns WHERE cancel_intent_seq IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    if cancel_won > 0 {
        // cancel 在 closeout 前 commit：turn 必 interrupted 且无第二轮
        // model intent——results 入账与否取决于 completion 先后但闸的
        // 终态方向唯一。
        assert_eq!(outcome, "interrupted");
        assert_eq!(model_calls, 1, "cancel 后不得调度下轮 model intent");
    } else {
        // completion 全胜（echo 太快 cancel 未竞上）：turn finished——
        // 本测例时序未命中，mnemonic 记录但不断言失败（矩阵覆盖靠闸
        // 单测补位——closeout 闸在 winner_never_revives 与 decider
        // 层已被断言）。
        assert_eq!(outcome, "finished");
        eprintln!("cancel-tb: completion won race, gate assertions skipped");
    }
    drop(conn);
    rt.shutdown();
}

/// recovery_wait 行（decider 层纯状态机覆盖，spec §5.2）：open item
/// resolved(cancelled)+turn terminal——runtime 构造 recovery_wait 需要
/// outcome_unknown 全链（时钟矩阵已覆盖 scan 侧），本测例锁 cancel
/// 的 decider 分支语义。
#[test]
fn cancel_recovery_wait_decider_matrix() {
    let mut snap = expiry_snap(
        "leased",
        "started",
        1000,
        30_000,
        31_000,
        1,
        1000,
        Some(1000),
        "inc-a",
    );
    snap_keyed(&mut snap);
    // turn 置 recovery_wait+open recovery item。
    snap.turns.insert(
        "kt_x".into(),
        TurnRow {
            turn_id: "kt_x".into(),
            agent_id: "a".into(),
            state: "recovery_wait".into(),
            instruction: "i".into(),
            model_slot: "default".into(),
            resolution_json: json!({}),
            resolution_sha256: "s".into(),
            initial_tools_json: json!([]),
            initial_tools_sha256: "t".into(),
            continuation_index: 0,
            round: 0,
            next_message_seq: 3,
            active_batch_id: None,
            terminal_outcome: None,
            cancel_intent_seq: None,
        },
    );
    snap.recovery.insert(
        "ke_x".into(),
        super::schema::RecoveryRow {
            recovery_id: "kr_x".into(),
            effect_id: "ke_x".into(),
            state: "open".into(),
            opened_event_seq: 5,
            reopen_count: 0,
            resolution_json: None,
        },
    );
    let env = super::cmd::CommandEnvelope::new(
        super::CMD_CANCEL_TURN,
        "cancel-rw-test".into(),
        json!({"turn_id": "kt_x", "reason": "matrix"}),
        5000,
    );
    let batch = super::decider::decide(&snap, "p_kernel_r1", &env);
    assert_eq!(
        batch.receipt_status,
        ReceiptStatus::Accepted,
        "recovery_wait cancel: {:?}",
        batch.receipt_error_code
    );
    let has_terminal = batch
        .mutations
        .iter()
        .any(|m| matches!(m, super::decider::Mutation::UpdateTurnState { state, terminal_outcome, .. } if state == "terminal" && terminal_outcome.as_deref() == Some("interrupted")));
    assert!(has_terminal, "turn 须 terminal interrupted");
    let has_resolve = batch
        .mutations
        .iter()
        .any(|m| matches!(m, super::decider::Mutation::ResolveRecoveryItem { resolution_json, .. } if resolution_json["decision"].as_str() == Some("cancelled")));
    assert!(has_resolve, "open recovery 须 resolved(cancelled)");
    let has_intent_event = batch
        .events
        .iter()
        .any(|e| e.kind == super::EV_TURN_CANCEL_COMMITTED);
    assert!(has_intent_event, "cancel intent fact 必落");
}

// ---------- R2-ACCEPT-2 三前置钉死 ----------

/// 前置 3：leased 态 heartbeat 拒收 typed protocol_violation——卡 start
/// 前的病态 worker 不得凭心跳无限延展 lease（裁决链见 decide_heartbeat
/// 注释）。started 态不受影响仍接受。
#[test]
fn heartbeat_leased_state_rejected_protocol_violation() {
    use super::decider::decide;
    let mut snap = expiry_snap(
        "leased", "leased", 1000, 30_000, 31_000, 0, 0, None, "inc-hb",
    );
    snap_keyed(&mut snap);
    let aid = super::decider::attempt_id_of("p_kernel_r1", "ke_x", 1);
    let env = super::cmd::CommandEnvelope::new(
        super::CMD_HEARTBEAT_EFFECT,
        "hb-leased-test".into(),
        json!({
            "effect_id": "ke_x",
            "attempt_id": aid,
            "lease_token_sha256": "tok",
            "heartbeat_seq": 1,
        }),
        5000,
    )
    .with_incarnation("inc-hb");
    let batch = decide(&snap, "p_kernel_r1", &env);
    assert_eq!(batch.receipt_status, ReceiptStatus::Rejected);
    assert_eq!(
        batch.receipt_error_code.as_deref(),
        Some("protocol_violation"),
        "leased heartbeat 须 typed protocol_violation 拒收"
    );
    // 对照：started 态同 seq 接受（协议面回归保护）。
    snap.attempts.get_mut(&aid).unwrap().state = "started".into();
    let batch = decide(&snap, "p_kernel_r1", &env);
    assert_eq!(
        batch.receipt_status,
        ReceiptStatus::Accepted,
        "started heartbeat 须照常接受: {:?}",
        batch.receipt_error_code
    );
}

/// 前置 1：scan tightening terminalize 同事务终态化 batch item——
/// 在途 item failed(outcome_unknown)、未 started item not_started，
/// 投影不留永久悬挂（closeout 阻断不得靠巧合承重）。
#[test]
fn scan_tightening_terminalizes_batch_items() {
    use super::decider::decide;
    let mut snap = expiry_snap(
        "running",
        "started",
        1000,
        80_000,
        81_000,
        3,
        21_000,
        Some(2000),
        "inc-ti",
    );
    snap_keyed(&mut snap);
    snap.turns.insert(
        "kt_x".into(),
        TurnRow {
            turn_id: "kt_x".into(),
            agent_id: "a".into(),
            state: "tool_batch_active".into(),
            instruction: "i".into(),
            model_slot: "default".into(),
            resolution_json: json!({}),
            resolution_sha256: "r".into(),
            initial_tools_json: json!([]),
            initial_tools_sha256: "t".into(),
            continuation_index: 0,
            round: 0,
            next_message_seq: 3,
            active_batch_id: Some("kb_x".into()),
            terminal_outcome: None,
            cancel_intent_seq: Some(7),
        },
    );
    // 两 item：ordinal 0=在途（绑 ke_x）、ordinal 1=queued 未启动。
    for (ordinal, status, eid) in [
        (0i64, "running", Some("ke_x".to_string())),
        (1i64, "queued", None),
    ] {
        snap.batch_items.push(super::schema::BatchItemRow {
            batch_id: "kb_x".into(),
            ordinal,
            turn_id: "kt_x".into(),
            tool_call_id: format!("tc_{ordinal}"),
            tool_name: "bash".into(),
            input_json: json!({}),
            status: status.into(),
            effect_id: eid,
            canonical_result_json: None,
            permission_class: None,
            writeguard_capture: None,
        });
    }
    // scan 在 hb_base 21000+10s 收紧后过期（lease 全长 81s 远未到）。
    let batch = decide(&snap, "p_kernel_r1", &scan_env(31_001, "inc-ti", 40));
    assert_eq!(batch.receipt_status, ReceiptStatus::Accepted);
    let item_updates: Vec<_> = batch
        .mutations
        .iter()
        .filter_map(|m| match m {
            super::decider::Mutation::UpdateBatchItem {
                ordinal,
                status,
                result_class,
                ..
            } => Some((*ordinal, status.clone(), result_class.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        item_updates.len(),
        2,
        "两 item 都须终态化: {item_updates:?}"
    );
    let o0 = item_updates.iter().find(|(o, _, _)| *o == 0).unwrap();
    assert_eq!(o0.1, "failed", "在途 item 须 failed 不洗白");
    assert_eq!(
        o0.2.as_deref(),
        Some("outcome_unknown"),
        "在途 item 真相是 outcome_unknown"
    );
    let o1 = item_updates.iter().find(|(o, _, _)| *o == 1).unwrap();
    assert_eq!(o1.1, "not_started", "未启动 item 须 not_started");
}
