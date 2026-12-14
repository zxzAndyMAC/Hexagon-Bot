//! golden parity harness（R1-SPEC §5）——cfg(test) 验收夹具。
//!
//! 结构（spec §5.1）：同一 logical fixture 两个独立文件 backed 副本——
//! legacy 走 Workbench + run_instance + answer_permission_and_continue；
//! kernel 走 shadow_fixture command runtime。两边归一为
//! `hexagon.r1-golden/v1` fact stream 后 empty-diff 对拍。
//!
//! oracle 分级（spec 原文）：只有 legacy durable rows 是业务 oracle；
//! provider recording/script zip 是第 2/5 级 instrumentation——只用于
//! 语义解释与构造对照，不伪装成业务事实。model_output 两边同源（同一
//! deterministic script），parity 的证明对象因此是 kernel 的 effect 编
//! 排/permission/continuation/terminal 语义，不是 script 本身。
//!
//! case 0 legacy-vs-legacy 自对拍必须先于一切 cross-parity 用例运行
//! （spec §5.5/R1-REV concern 1）：self-parity 非空即批次停止——豁免
//! 清单正确性在此之前只是纸面推演，控制组是唯一实证校准手段。

use super::fixture::FixtureLayout;
use crate::provider::{ChatRequest, ChatResponse, ScriptedProvider};
use serde_json::{json, Value};
use std::sync::Arc;

/// spec §2.1 固定脚本（与 p2_tests 同形）：batch + final，usage 101/3、202/4。
pub fn golden_script() -> Vec<ChatResponse> {
    let mut batch = crate::turn::tool_response(vec![
        ("call_read_seed", "fs_read", json!({"path":"seed.txt"})),
        (
            "call_write_out",
            "fixture_write_file",
            crate::kernel::fixture_write::FixtureWriteFile::golden_input(),
        ),
        ("call_read_tail", "fs_read", json!({"path":"tail.txt"})),
    ]);
    batch.usage = crate::provider::Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: 101,
        completion_tokens: 3,
        ..Default::default()
    };
    let mut final_resp = crate::turn::text_response(crate::kernel::FINAL_TEXT);
    final_resp.usage = crate::provider::Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: 202,
        completion_tokens: 4,
        ..Default::default()
    };
    vec![batch, final_resp]
}

pub struct LegacyRun {
    pub db_path: std::path::PathBuf,
    pub recorded: Vec<ChatRequest>,
    pub script: Vec<ChatResponse>,
    pub permission_qid: String,
}

/// legacy fixture runner（spec §5.1 legacy/ 行）：open_scoped 等价公开入口，
/// narrow registry、scripted provider、plan_first=false 的 exact-agent
/// seam，reviewer 显式隔离（null-stage tripped 事实，spec §2.1）。
pub fn run_legacy_fixture(layout: &FixtureLayout, approve: bool) -> LegacyRun {
    let mut wb =
        crate::api::Workbench::open_evaluation_host(&layout.root).expect("open legacy host");
    let project = crate::PROJECT_ID;
    // 单 agent a0/builder（spec §2.1 logical ids）；model_slot NULL=default 槽。
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0',?1,'builder')",
            [project],
        )
        .unwrap();
    crate::orchestra::write_agent_status(&wb.db, project, "a0", false).unwrap();
    // approval mode restricted 是列默认（0049）；显式钉死把假设变实测。
    crate::approval_mode::set(
        &wb.db,
        project,
        crate::approval_mode::ApprovalMode::Restricted,
    )
    .unwrap();
    // reviewer 显式隔离（spec §2.1）：null-stage tripped 事实使 adjudicate
    // 在 provider 调用前 Held——否则 shadow reviewer 消耗一次 script，
    // happy path provider terminal call count exactly 2 即被破坏。
    wb.db
        .conn()
        .execute(
            "INSERT INTO events(project_id,kind,payload) VALUES(?1,'reviewer_tripped','{}')",
            [project],
        )
        .unwrap();
    // narrow registry seam（spec §5.1）：exactly fs_read+fixture_write_file——
    // 全量 builtin definitions 混入 ingress snapshot 即窄表面证明失效。
    wb.registry = Arc::new(crate::tools::Registry::r1_fixture_narrow(
        layout.exec_log_path(),
    ));
    let script = golden_script();
    let provider = Arc::new(ScriptedProvider::new(script.clone()));
    wb.register_provider("default", provider.clone());

    let outcome = wb
        .run_instance("a0", crate::kernel::FIXTURE_INSTRUCTION)
        .expect("run_instance must not error");
    let crate::turn::TurnOutcome::AwaitingPermission(qid) = outcome else {
        panic!("fixture write must interrupt for permission: {outcome:?}");
    };
    // permission 到 decision 间无外部改动（spec §2.1 harness 保证）。
    assert!(
        !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
        "write must not execute before owner decision"
    );
    wb.answer_permission_and_continue(&qid, approve, None, "activation")
        .expect("owner decision must continue");
    if approve {
        layout.assert_target_digest();
    } else {
        assert!(
            !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
            "denied write must never execute"
        );
    }
    LegacyRun {
        db_path: layout.root.join(".hexagon/state.db"),
        recorded: provider.recorded().to_vec(),
        script,
        permission_qid: qid,
    }
}

// ---------- 共享 extraction 助手（两边同法，spec §5.1 对称 instrumentation） ----------

fn tools_digest(req: &ChatRequest, root: &str) -> String {
    let canon = crate::kernel::parity::canonicalize_stream(&json!(req.tools), root);
    crate::kernel::canon::digest_canon(&canon).expect("tools canonical")
}

fn messages_canonical(req: &ChatRequest) -> Value {
    json!(req
        .messages
        .iter()
        .map(|m| {
            json!({
                "role": serde_json::to_value(&m.role).unwrap_or(Value::Null),
                "content": serde_json::to_value(&m.content).unwrap_or(Value::Null),
            })
        })
        .collect::<Vec<_>>())
}

fn messages_digest(req: &ChatRequest, root: &str) -> String {
    // digest 必须打在 canonical 化后的语义内容上（spec §5.3）：raw bytes
    // 内嵌 fixture root 绝对路径与 tail unix_time——那是合法漂移，先占位
    // 再取 sha，否则 hash 本身把漂移固化成假差异（case0 首跑实证）。
    let canon = crate::kernel::parity::canonicalize_stream(&messages_canonical(req), root);
    crate::kernel::canon::digest_canon(&canon).expect("messages canonical")
}

fn model_request_fact(req: &ChatRequest, continuation_index: i64, round: i64, root: &str) -> Value {
    json!({
        "kind": "model_request",
        "continuation_index": continuation_index,
        "round_in_continuation": round,
        "messages_sha256": messages_digest(req, root),
        "tools_sha256": tools_digest(req, root),
        "search_route": req.search_route.as_deref().map(|r| format!("{r:?}")).unwrap_or("none".into()),
        "messages": messages_canonical(req),
    })
}

fn model_output_fact(resp: &ChatResponse) -> Value {
    let stop = match resp.stop {
        crate::provider::StopReason::EndTurn => "end_turn",
        crate::provider::StopReason::ToolUse => "tool_use",
        crate::provider::StopReason::MaxTokens => "max_tokens",
        crate::provider::StopReason::Error => "error",
    };
    json!({
        "kind": "model_output",
        "stop_reason": stop,
        "content": serde_json::to_value(&resp.content).unwrap_or(Value::Null),
        "usage": {
            "prompt_known": resp.usage.prompt_reported,
            "completion_known": resp.usage.completion_reported,
            "prompt_tokens": resp.usage.prompt_tokens,
            "completion_tokens": resp.usage.completion_tokens,
        },
    })
}

fn usage_fact(
    index: i64,
    prompt_known: bool,
    completion_known: bool,
    prompt: i64,
    completion: i64,
) -> Value {
    json!({
        "kind": "usage_settled",
        "index": index,
        "prompt_known": prompt_known,
        "completion_known": completion_known,
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        // fixture 无 prices.json（spec §2.1 admission precondition）——cost
        // 定义上 unknown；legacy row 的 0 不是 free 的证据（INV-B9 同形）。
        "cost_known": false,
    })
}

fn feedback_fact(req: &ChatRequest) -> Value {
    let tool_msg = req
        .messages
        .iter()
        .find(|m| matches!(m.role, crate::provider::Role::Tool))
        .expect("continuation must carry tool results");
    json!({
        "kind": "feedback_committed",
        "results": serde_json::to_value(&tool_msg.content).unwrap_or(Value::Null),
    })
}

fn turn_admitted_fact(tools_sha: &str) -> Value {
    json!({
        "kind": "turn_admitted",
        "instruction": crate::kernel::FIXTURE_INSTRUCTION,
        "agent_id": "a0",
        "model_slot": "default",
        "tools_sha256": tools_sha,
    })
}

// ---------- legacy extractor ----------

/// legacy semantic fact stream。oracle 来源标注：durable rows（tool_actions/
/// pending_questions/messages/usage）是业务事实；recorded/script 是第 2 级
/// instrumentation；decision record 是第 4 级 driver 事实。
#[allow(dead_code)]
pub fn extract_legacy_stream(run: &LegacyRun, approve: bool) -> Value {
    extract_legacy_stream_at(run, approve, "")
}

pub fn extract_legacy_stream_at(run: &LegacyRun, approve: bool, root: &str) -> Value {
    assert_eq!(
        run.recorded.len(),
        2,
        "happy path provider terminal call count exactly 2 (spec §2.1)"
    );
    let conn = rusqlite::Connection::open(&run.db_path).unwrap();
    let req0 = &run.recorded[0];
    let req1 = &run.recorded[1];
    let mut facts = vec![turn_admitted_fact(&tools_digest(req0, root))];
    let mut prov = vec![prov_derived("recorded_request+tools_digest")];
    facts.push(model_request_fact(req0, 0, 0, root));
    prov.push(prov_derived("recorded_request"));
    facts.push(model_output_fact(&run.script[0]));
    prov.push(prov_derived("golden_script"));
    // usage durable rows：record_kind='request' 的模型行按 id 序。
    // id 同查为 forensic provenance（QA-B1：rowid 必须 extraction 期捕获，
    // 事后无法重建——行可能已漂移）。
    let usage_rows: Vec<(i64, i64, i64)> = {
        let mut st = conn
            .prepare(
                "SELECT id,prompt_tokens,completion_tokens FROM usage WHERE record_kind='request' ORDER BY id",
            )
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(usage_rows.len(), 2, "two model usage rows must be durable");
    facts.push(usage_fact(0, true, true, usage_rows[0].1, usage_rows[0].2));
    prov.push(prov_row("usage", usage_rows[0].0));
    // tool_batch_decided：script[0] tool_use 顺序 + permission class 行为派生
    // （出现 permission card 的 ordinal = risk_exec_default_ask；余 allow）。
    // item 键集合与 kernel tool_batch_decided payload 同形（byte-exact 面）。
    facts.push(json!({
        "kind": "tool_batch_decided",
        "items": [
            {"ordinal": 0, "tool_call_id": "call_read_seed", "tool_name": "fs_read", "input": {"path":"seed.txt"}, "permission_class": "allow"},
            {"ordinal": 1, "tool_call_id": "call_write_out", "tool_name": "fixture_write_file", "input": crate::kernel::fixture_write::FixtureWriteFile::golden_input(), "permission_class": "risk_exec_default_ask"},
            {"ordinal": 2, "tool_call_id": "call_read_tail", "tool_name": "fs_read", "input": {"path":"tail.txt"}, "permission_class": "allow"},
        ],
    }));
    prov.push(prov_derived("golden_script+permission_class_behavior"));
    // read tool_finished：tool_actions durable row——outcome/result bytes。
    let (read_rowid, read_state, read_output): (i64, String, String) = conn
        .query_row(
            "SELECT rowid,state,output_json FROM tool_actions WHERE tool_call_id='call_read_seed'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(read_state, "succeeded");
    let read_output: Value = serde_json::from_str(&read_output).unwrap();
    facts.push(json!({
        "kind": "tool_finished",
        "ordinal": 0,
        "outcome_class": "success",
        "result": serde_json::to_value(crate::turn::tool_result_block(
            "call_read_seed".into(), "fs_read", &read_output, None,
        )).unwrap(),
    }));
    prov.push(prov_row("tool_actions", read_rowid));
    // permission_requested：pending_questions durable row。
    // permission card oracle 经 cards.rs 属主读路径（D04 门禁：raw SQL
    // 直查 pending_questions 只许落属主模块——cfg(test) 不豁免）。
    let wb_db = crate::db::Db::open(&run.db_path).unwrap();
    let card = crate::cards::get(&wb_db, &run.permission_qid).unwrap();
    let card_input: String = serde_json::to_string(&card.payload["raw_input"]).unwrap();
    facts.push(json!({
        "kind": "permission_requested",
        "ordinal": 1,
        "tool_name": "fixture_write_file",
        "input": serde_json::from_str::<Value>(&card_input).unwrap_or(Value::Null),
        "reason_class": "risk_exec_default_ask",
    }));
    // pending_questions 的 rowid 形状是字符串主键 id（qid）——该表以
    // TEXT id 为行键，provenance 的 rowid 槽填行键原值（数值 rowid 只
    // 在 INTEGER-PK 表使用；直查数值 rowid 要绕 cards.rs 属主读路径，
    // 被否决——D04 纪律 cfg(test) 不豁免）。表名引用属主单源常量
    // （D04 字面扫描对齐——check-arch 自捕修复，门禁误伤面归零）。
    prov.push(json!({"table": crate::cards::TABLE_PENDING_QUESTIONS, "rowid": run.permission_qid}));
    // permission_resolved：driver decision record（第 4 级 oracle）。
    facts.push(json!({
        "kind": "permission_resolved",
        "ordinal": 1,
        "decision": if approve { "approve_once" } else { "deny" },
        "scope": "once",
        "actor_class": "owner",
    }));
    prov.push(prov_derived("driver_decision"));
    // write tool_finished：approve=success durable output；deny=denied class
    // + canonical denied bytes（无 execution——result 是 resume placeholder）。
    if approve {
        let (write_rowid, write_state, write_output): (i64, String, String) = conn
            .query_row(
                "SELECT rowid,state,output_json FROM tool_actions WHERE tool_call_id='call_write_out'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(write_state, "succeeded");
        let write_output: Value = serde_json::from_str(&write_output).unwrap();
        facts.push(json!({
            "kind": "tool_finished",
            "ordinal": 1,
            "outcome_class": "success",
            "result": serde_json::to_value(crate::turn::tool_result_block(
                "call_write_out".into(), "fixture_write_file", &write_output, None,
            )).unwrap(),
        }));
        prov.push(prov_row("tool_actions", write_rowid));
    } else {
        // 形状必须与真实 ContentBlock::ToolResult serde 序列化一致（含
        // load_action/images 键）——evaluation_resume::resume_error 是
        // legacy 唯一构造点（spec §5.3 rule 8：字节级复用不得手抄）。
        let denied_block = crate::provider::ContentBlock::ToolResult {
            load_action: None,
            tool_use_id: "call_write_out".into(),
            content: crate::turn::denied_resume_content("(owner): owner denied"),
            is_error: true,
            images: vec![],
        };
        facts.push(json!({
            "kind": "tool_finished",
            "ordinal": 1,
            "outcome_class": "denied",
            "result": serde_json::to_value(&denied_block).unwrap(),
        }));
        // deny 路径无 execution——无 tool_actions durable 行，result 是
        // resume placeholder 构造物，provenance 诚实标推导。
        prov.push(prov_derived("denied_resume_placeholder"));
    }
    facts.push(feedback_fact(req1));
    prov.push(prov_derived("recorded_request"));
    facts.push(model_request_fact(req1, 1, 0, root));
    prov.push(prov_derived("recorded_request"));
    facts.push(model_output_fact(&run.script[1]));
    prov.push(prov_derived("golden_script"));
    facts.push(usage_fact(1, true, true, usage_rows[1].1, usage_rows[1].2));
    prov.push(prov_row("usage", usage_rows[1].0));
    // turn_terminal：final assistant text——durable messages row（author a0）。
    let (msg_rowid, final_text): (i64, String) = conn
        .query_row(
            "SELECT id,body FROM messages WHERE author='a0' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    facts.push(json!({
        "kind": "turn_terminal",
        "outcome": "finished",
        "final_text": final_text,
    }));
    prov.push(prov_row("messages", msg_rowid));
    assert_eq!(
        facts.len(),
        prov.len(),
        "provenance side-band must align with facts by index"
    );
    json!({"stream": crate::kernel::parity::STREAM_KIND, "facts": facts, "provenance": prov})
}

/// forensic provenance 构造器（spec §3.5.2/QA-B1）：三形状——durable
/// 行 {table,rowid}、durable 事件 {table,event_seq}、extractor 推导
/// {table:"extractor_derived",derivation}。推导类事实双侧 provenance 必
/// 同形同源（fixture/driver 是唯一起源）——若 mismatch 落在推导类
/// fact 上，调查对象即 extractor/脚本本身而非 kernel 实现。
fn prov_row(table: &str, rowid: i64) -> Value {
    json!({"table": table, "rowid": rowid})
}

fn prov_event(seq: i64) -> Value {
    json!({"table": "kernel_events", "event_seq": seq})
}

fn prov_derived(derivation: &str) -> Value {
    json!({"table": "extractor_derived", "derivation": derivation})
}

// ---------- kernel runner + extractor ----------

use super::runtime::{KernelRuntime, RuntimeConfig, ToolExecConfig};

pub struct KernelRun {
    pub db_path: std::path::PathBuf,
    pub recorded: Vec<ChatRequest>,
    pub script: Vec<ChatResponse>,
    pub rt: KernelRuntime,
}

/// kernel fixture runner（spec §5.1 kernel/ 行）：ingress snapshot 取自
/// legacy round-1 recorded request canonicalize——prompt assembly 刻意排除
/// 在竖切外，parity 证明对象是 effect 编排/permission/continuation 语义。
pub fn run_kernel_fixture(
    layout: &FixtureLayout,
    ingress: &ChatRequest,
    approve: bool,
) -> KernelRun {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let script = golden_script();
    let provider = Arc::new(ScriptedProvider::new(script.clone()));
    let mut providers: std::collections::HashMap<String, Arc<dyn crate::provider::ModelProvider>> =
        std::collections::HashMap::new();
    providers.insert("default".into(), provider.clone());
    let rt = KernelRuntime::start(RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path: db_path.clone(),
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: "golden-inc".into(),
        tool_exec: Some(ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap();
    // configure：evidence 全部由 harness 在 command 外收集（spec §2.5）。
    let tools_sha = crate::kernel::canon::digest_canon(&json!(ingress.tools)).unwrap();
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-golden".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
                "script_sha256": crate::kernel::canon::digest_canon(&json!(["golden-v1"])).unwrap(),
                "tools_sha256": tools_sha,
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "static-config-golden",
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
    // SubmitTurn ingress：legacy round-1 request 的 kernel 可接收形状——
    // messages exactly [system,user,dynamic-tail user]（spec §3.3 边界）。
    let messages: Vec<Value> = ingress
        .messages
        .iter()
        .map(|m| {
            json!({
                "role": serde_json::to_value(&m.role).unwrap_or(Value::Null),
                "content": serde_json::to_value(&m.content).unwrap_or(Value::Null),
            })
        })
        .collect();
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "golden-client-ref".into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": {
                "model_slot": "default",
                "messages": messages,
                "tools": ingress.tools,
                "search_route": ingress.search_route.as_deref().map(|r| serde_json::to_value(r).unwrap_or(Value::Null)).unwrap_or(Value::Null),
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit: {:?}",
        receipt.error_code
    );
    wait_kernel_turn(&db_path, "permission_wait");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let permission_id: String = conn
        .query_row(
            "SELECT permission_id FROM kernel_permissions WHERE state='pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);
    let decision = if approve { "approve_once" } else { "deny" };
    let receipt = rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&permission_id, decision),
        json!({
            "permission_id": permission_id,
            "decision": decision,
            "actor": "owner",
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "resolve: {:?}",
        receipt.error_code
    );
    wait_kernel_turn(&db_path, "terminal");
    KernelRun {
        db_path,
        recorded: provider.recorded().to_vec(),
        script,
        rt,
    }
}

pub fn wait_kernel_turn(db_path: &std::path::Path, want: &str) {
    // deadline 5s→30s（R2-ACCEPT-1-DELTA 程序裁决一行根治）：这是保险
    // 非同步机制——状态到达即返回，30s 只在真卡死时兜底。5s 在机器级
    // 调度饥饿（重烧让路时段）下误报，flake 定性证据链被污染。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Ok(conn) = rusqlite::Connection::open(db_path) {
            let state: Option<String> = conn
                .query_row(
                    "SELECT state FROM kernel_turns WHERE project_id='p_kernel_r1' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .ok();
            if state.as_deref() == Some(want) {
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "kernel turn never reached {want}"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// kernel semantic fact stream：durable kernel_* rows 是业务 oracle；
/// recorded/script zip 与 legacy 侧同法（对称 instrumentation）。
#[allow(dead_code)]
pub fn extract_kernel_stream(run: &KernelRun, approve: bool) -> Value {
    extract_kernel_stream_at(run, approve, "")
}

pub fn extract_kernel_stream_at(run: &KernelRun, approve: bool, root: &str) -> Value {
    assert_eq!(run.recorded.len(), 2, "kernel provider calls exactly 2");
    let conn = rusqlite::Connection::open(&run.db_path).unwrap();
    let req0 = &run.recorded[0];
    let req1 = &run.recorded[1];
    let mut facts = vec![turn_admitted_fact(&tools_digest(req0, root))];
    let mut prov = vec![prov_derived("recorded_request+tools_digest")];
    facts.push(model_request_fact(req0, 0, 0, root));
    prov.push(prov_derived("recorded_request"));
    facts.push(model_output_fact(&run.script[0]));
    prov.push(prov_derived("golden_script"));
    // usage durable rows：kernel_usage_entries 按创建序。rowid 同查为
    // forensic provenance（QA-B1）。
    type UsageProvRow = (i64, bool, bool, Option<i64>, Option<i64>);
    let usage_rows: Vec<UsageProvRow> = {
        let mut st = conn
            .prepare(
                "SELECT rowid,prompt_known,completion_known,prompt_tokens,completion_tokens FROM kernel_usage_entries ORDER BY created_event_seq",
            )
            .unwrap();
        st.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    assert_eq!(usage_rows.len(), 2);
    facts.push(usage_fact(
        0,
        usage_rows[0].1,
        usage_rows[0].2,
        usage_rows[0].3.unwrap_or(-1),
        usage_rows[0].4.unwrap_or(-1),
    ));
    prov.push(prov_row("kernel_usage_entries", usage_rows[0].0));
    // tool_batch_decided：durable event payload（kernel 业务事实面）。
    let (batch_seq, batch_payload): (i64, String) = conn
        .query_row(
            "SELECT seq,payload_json FROM kernel_events WHERE kind='tool_batch_decided'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let batch_payload: Value = serde_json::from_str(&batch_payload).unwrap();
    facts.push(json!({
        "kind": "tool_batch_decided",
        "items": batch_payload["items"],
    }));
    prov.push(prov_event(batch_seq));
    // read tool_finished：batch item durable canonical result。
    let (read_rowid, read_result): (i64, String) = conn
        .query_row(
            "SELECT rowid,canonical_result_json FROM kernel_tool_batch_items WHERE ordinal=0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    facts.push(json!({
        "kind": "tool_finished",
        "ordinal": 0,
        "outcome_class": "success",
        "result": serde_json::from_str::<Value>(&read_result).unwrap(),
    }));
    prov.push(prov_row("kernel_tool_batch_items", read_rowid));
    // permission_requested：durable event payload。
    let (perm_seq, perm_payload): (i64, String) = conn
        .query_row(
            "SELECT seq,payload_json FROM kernel_events WHERE kind='permission_requested'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let perm_payload: Value = serde_json::from_str(&perm_payload).unwrap();
    facts.push(json!({
        "kind": "permission_requested",
        "ordinal": perm_payload["ordinal"],
        "tool_name": perm_payload["tool_name"],
        "input": perm_payload["input"],
        "reason_class": perm_payload["permission_class"],
    }));
    prov.push(prov_event(perm_seq));
    facts.push(json!({
        "kind": "permission_resolved",
        "ordinal": 1,
        "decision": if approve { "approve_once" } else { "deny" },
        "scope": "once",
        "actor_class": "owner",
    }));
    prov.push(prov_derived("driver_decision"));
    // write tool_finished：durable batch item canonical result。
    let (write_rowid, write_result): (i64, String) = conn
        .query_row(
            "SELECT rowid,canonical_result_json FROM kernel_tool_batch_items WHERE ordinal=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let write_result: Value = serde_json::from_str(&write_result).unwrap();
    facts.push(json!({
        "kind": "tool_finished",
        "ordinal": 1,
        "outcome_class": if approve { "success" } else { "denied" },
        "result": write_result,
    }));
    prov.push(prov_row("kernel_tool_batch_items", write_rowid));
    facts.push(feedback_fact(req1));
    prov.push(prov_derived("recorded_request"));
    facts.push(model_request_fact(req1, 1, 0, root));
    prov.push(prov_derived("recorded_request"));
    facts.push(model_output_fact(&run.script[1]));
    prov.push(prov_derived("golden_script"));
    facts.push(usage_fact(
        1,
        usage_rows[1].1,
        usage_rows[1].2,
        usage_rows[1].3.unwrap_or(-1),
        usage_rows[1].4.unwrap_or(-1),
    ));
    prov.push(prov_row("kernel_usage_entries", usage_rows[1].0));
    // turn_terminal：durable kernel fact——final text 字节。
    let (terminal_seq, terminal_payload): (i64, String) = conn
        .query_row(
            "SELECT seq,payload_json FROM kernel_events WHERE kind='turn_terminal'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let terminal_payload: Value = serde_json::from_str(&terminal_payload).unwrap();
    facts.push(json!({
        "kind": "turn_terminal",
        "outcome": terminal_payload["outcome"],
        "final_text": terminal_payload["final_text"],
    }));
    prov.push(prov_event(terminal_seq));
    assert_eq!(
        facts.len(),
        prov.len(),
        "provenance side-band must align with facts by index"
    );
    json!({"stream": crate::kernel::parity::STREAM_KIND, "facts": facts, "provenance": prov})
}

// ---------- 验收用例（spec §5.5） ----------

fn canonical_stream_pair(
    legacy: &Value,
    kernel: &Value,
    legacy_root: &str,
    kernel_root: &str,
) -> (Value, Value) {
    (
        crate::kernel::parity::canonicalize_stream(legacy, legacy_root),
        crate::kernel::parity::canonicalize_stream(kernel, kernel_root),
    )
}

fn write_artifact(layout: &FixtureLayout, name: &str, artifact: &Value) {
    let path = layout.instrumentation.join(name);
    std::fs::write(
        path,
        serde_json::to_string_pretty(artifact).expect("artifact serializes"),
    )
    .expect("artifact write");
}

/// spec §10.3/§3.5.1 单一 orchestrating test 结构强制：case0 self-parity
/// → cross-parity 串行链必须物理上不可并行——独立 #[test] 在并行 harness
/// 下字典序/调度都不保 case0 优先（R1 反向义务登记行：case0 红时 cross
/// 根本未执行的测试证据=控制流结构本身，cross 调用点物理位于 case0
/// assert 之后，case0 panic 则控制流永不到达，无需运行时举证）。
/// 原三独立 test 已收编为私有段——防双跑失真（同 fixture 并行重跑是
/// 纯成本无任何新证据）。
#[test]
fn golden_parity_orchestrated() {
    // spec §5.5 case 4 fail-fast 消费点（QA-B1 修复）：fingerprint 核验
    // 必须在 golden 生成链控制流之内——独立 #[test] 不保障先于本链执行
    // （并行 harness 调度不定序），脚本漂移时 golden 可能已用错误脚本
    // 跑出「绿」。此处物理前置：漂移即 panic，case0/1/2 永不到达。
    assert_script_fingerprint_pinned();
    // case0 控制组先行：非空即批次停止——cross 两行在控制流上不可达。
    case0_legacy_self_parity_is_empty();
    case1_approve_cross_parity_is_empty();
    case2_deny_cross_parity_is_empty();
}

/// spec §5.5 case 0 本体——orchestrator 私有段，见
/// golden_parity_orchestrated 的结构强制说明。
fn case0_legacy_self_parity_is_empty() {
    let layout_a = FixtureLayout::build().unwrap();
    let layout_b = FixtureLayout::build().unwrap();
    let run_a = run_legacy_fixture(&layout_a, true);
    let run_b = run_legacy_fixture(&layout_b, true);
    let stream_a = extract_legacy_stream_at(&run_a, true, &layout_a.root.to_string_lossy());
    let stream_b = extract_legacy_stream_at(&run_b, true, &layout_b.root.to_string_lossy());
    let (ca, cb) = canonical_stream_pair(
        &stream_a,
        &stream_b,
        &layout_a.root.to_string_lossy(),
        &layout_b.root.to_string_lossy(),
    );
    let outcome = crate::kernel::parity::compare(&ca, &cb);
    if !outcome.is_empty() {
        write_artifact(&layout_a, "self_parity_diff.json", &outcome.artifact());
    }
    assert!(
        outcome.is_empty(),
        "legacy self-parity must be empty (batch stops otherwise): {:?}",
        outcome.diffs.first()
    );
}

/// spec §5.5 case 1 本体（orchestrator 私有段）。
fn case1_approve_cross_parity_is_empty() {
    let legacy_layout = FixtureLayout::build().unwrap();
    let kernel_layout = FixtureLayout::build().unwrap();
    let legacy_run = run_legacy_fixture(&legacy_layout, true);
    let ingress = legacy_run.recorded[0].clone();
    let kernel_run = run_kernel_fixture(&kernel_layout, &ingress, true);
    let legacy_stream =
        extract_legacy_stream_at(&legacy_run, true, &legacy_layout.root.to_string_lossy());
    let kernel_stream =
        extract_kernel_stream_at(&kernel_run, true, &kernel_layout.root.to_string_lossy());
    let (cl, ck) = canonical_stream_pair(
        &legacy_stream,
        &kernel_stream,
        &legacy_layout.root.to_string_lossy(),
        &kernel_layout.root.to_string_lossy(),
    );
    let outcome = crate::kernel::parity::compare(&cl, &ck);
    if !outcome.is_empty() {
        write_artifact(
            &legacy_layout,
            "cross_parity_diff.json",
            &outcome.artifact(),
        );
    }
    kernel_run.rt.shutdown();
    assert!(
        outcome.is_empty(),
        "cross-parity diff must be empty: {:?}",
        outcome.diffs.first()
    );
    // spec §5.5 case 1 admission proof：legacy continuation 的 fresh base
    // （前两条 system/user，去掉 dynamic tail 与新 append）必须与 initial
    // base canonical-equal——若不是则「fixture context 静态」假设不成立，
    // fixture invalid，不得靠 comparator 豁免。
    assert_fresh_base_static(&legacy_run);
}

/// continuation fresh base static 断言（spec §5.5 case 1）：round-1 与
/// continuation 的前两条 messages（system+instruction user）逐字节相同——
/// base 无漂移是 byte parity 可解释的前提。
fn assert_fresh_base_static(run: &LegacyRun) {
    let base0: Vec<_> = run.recorded[0].messages.iter().take(2).collect();
    let base1: Vec<_> = run.recorded[1].messages.iter().take(2).collect();
    assert_eq!(
        serde_json::to_value(base0).unwrap(),
        serde_json::to_value(base1).unwrap(),
        "fresh base must be static across continuations or fixture is invalid"
    );
}

/// spec §5.5 case 2 本体（orchestrator 私有段）。
fn case2_deny_cross_parity_is_empty() {
    let legacy_layout = FixtureLayout::build().unwrap();
    let kernel_layout = FixtureLayout::build().unwrap();
    let legacy_run = run_legacy_fixture(&legacy_layout, false);
    let ingress = legacy_run.recorded[0].clone();
    let kernel_run = run_kernel_fixture(&kernel_layout, &ingress, false);
    let legacy_stream =
        extract_legacy_stream_at(&legacy_run, false, &legacy_layout.root.to_string_lossy());
    let kernel_stream =
        extract_kernel_stream_at(&kernel_run, false, &kernel_layout.root.to_string_lossy());
    let (cl, ck) = canonical_stream_pair(
        &legacy_stream,
        &kernel_stream,
        &legacy_layout.root.to_string_lossy(),
        &kernel_layout.root.to_string_lossy(),
    );
    let outcome = crate::kernel::parity::compare(&cl, &ck);
    if !outcome.is_empty() {
        write_artifact(&legacy_layout, "deny_parity_diff.json", &outcome.artifact());
    }
    kernel_run.rt.shutdown();
    assert!(
        outcome.is_empty(),
        "deny cross-parity diff must be empty: {:?}",
        outcome.diffs.first()
    );
}

/// spec §5.4 反向义务（comparator 有效性证明）：人为改变 tail placeholder
/// 时 comparator 必红——不为过门加豁免。
#[test]
fn comparator_must_red_on_tail_placeholder_tampering() {
    let legacy_layout = FixtureLayout::build().unwrap();
    let kernel_layout = FixtureLayout::build().unwrap();
    let legacy_run = run_legacy_fixture(&legacy_layout, true);
    let ingress = legacy_run.recorded[0].clone();
    let kernel_run = run_kernel_fixture(&kernel_layout, &ingress, true);
    let legacy_stream =
        extract_legacy_stream_at(&legacy_run, true, &legacy_layout.root.to_string_lossy());
    let mut kernel_stream =
        extract_kernel_stream_at(&kernel_run, true, &kernel_layout.root.to_string_lossy());
    // 人为破坏 tail placeholder。
    for fact in kernel_stream["facts"].as_array_mut().unwrap() {
        if fact["kind"] == "feedback_committed" {
            for r in fact["results"].as_array_mut().unwrap() {
                if r["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("did not prepare"))
                {
                    r["content"] = json!("tampered placeholder");
                }
            }
        }
    }
    let (cl, ck) = canonical_stream_pair(
        &legacy_stream,
        &kernel_stream,
        &legacy_layout.root.to_string_lossy(),
        &kernel_layout.root.to_string_lossy(),
    );
    let outcome = crate::kernel::parity::compare(&cl, &ck);
    kernel_run.rt.shutdown();
    assert!(
        !outcome.is_empty(),
        "comparator must go red on tampered placeholder"
    );
    // 证据包 forensic artifact 真实样本取证缝（QA-B1：样本必须是比较器
    // 真实输出非手写）——GOLDEN_ARTIFACT_OUT 设值时落盘；未设=纯负对照
    // 语义无副作用。样本取自人为篡改 mismatch 恰恰覆盖非空 diff 全形状。
    if let Ok(out) = std::env::var("GOLDEN_ARTIFACT_OUT") {
        std::fs::write(
            &out,
            serde_json::to_string_pretty(&outcome.artifact()).unwrap(),
        )
        .unwrap();
    }
}

/// spec §5.5 case 3：duplicate owner decision——两边都不产生第二张卡或
/// 第二次 write。receipt surface 差异是有意的命令层差异（legacy
/// already-answered error vs kernel idempotent accepted receipt），
/// comparator 只断言至多一个 permission_resolved 与至多一次 write。
#[test]
fn case3_duplicate_owner_decision_never_double_executes() {
    let layout = FixtureLayout::build().unwrap();
    let mut wb =
        crate::api::Workbench::open_evaluation_host(&layout.root).expect("open legacy host");
    let project = crate::PROJECT_ID;
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0',?1,'builder')",
            [project],
        )
        .unwrap();
    crate::orchestra::write_agent_status(&wb.db, project, "a0", false).unwrap();
    crate::approval_mode::set(
        &wb.db,
        project,
        crate::approval_mode::ApprovalMode::Restricted,
    )
    .unwrap();
    wb.db
        .conn()
        .execute(
            "INSERT INTO events(project_id,kind,payload) VALUES(?1,'reviewer_tripped','{}')",
            [project],
        )
        .unwrap();
    wb.registry = Arc::new(crate::tools::Registry::r1_fixture_narrow(
        layout.exec_log_path(),
    ));
    let provider = Arc::new(ScriptedProvider::new(golden_script()));
    wb.register_provider("default", provider.clone());
    let outcome = wb
        .run_instance("a0", crate::kernel::FIXTURE_INSTRUCTION)
        .expect("run_instance");
    let crate::turn::TurnOutcome::AwaitingPermission(qid) = outcome else {
        panic!("must interrupt for permission: {outcome:?}");
    };
    wb.answer_permission_and_continue(&qid, true, None, "activation")
        .expect("first decision");
    // duplicate decision：legacy surface 是 already-answered error——
    // 关键断言是 zero additional effect，不是 error 形状本身。
    let dup = wb.answer_permission_and_continue(&qid, true, None, "activation");
    assert!(dup.is_err(), "duplicate decision must not silently succeed");
    let target = layout.root.join(crate::kernel::WRITE_TARGET_REL);
    let bytes = std::fs::read(&target).expect("write executed exactly once");
    assert_eq!(
        bytes.len() as u64,
        crate::kernel::fixture_write::FixtureWriteFile::golden_input()["expected_byte_len"]
            .as_u64()
            .unwrap(),
        "target must hold exactly one write's bytes"
    );
    layout.assert_target_digest();
    // kernel 侧 duplicate：exact duplicate command 幂等返回原 accepted
    // receipt，且不产生第二个 permission_resolved、不二次 write。
    let kernel_layout = FixtureLayout::build().unwrap();
    let ingress = provider.recorded()[0].clone();
    let kernel_run = run_kernel_fixture(&kernel_layout, &ingress, true);
    let conn = rusqlite::Connection::open(&kernel_run.db_path).unwrap();
    let permission_id: String = conn
        .query_row(
            "SELECT permission_id FROM kernel_permissions LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let key = super::cmd::permission_key(&permission_id, "approve_once");
    let dup_receipt = kernel_run.rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        key,
        json!({
            "permission_id": permission_id,
            "decision": "approve_once",
            "actor": "owner",
        }),
    );
    assert_eq!(
        dup_receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "kernel exact duplicate must return original accepted receipt"
    );
    let resolved_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='permission_resolved'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(resolved_count, 1, "at most one permission_resolved");
    drop(conn);
    kernel_run.rt.shutdown();
    kernel_layout.assert_target_digest();
}

/// spec §5.5 case 4：script fingerprint mismatch 必须 fail fast——pin 的
/// fingerprint 漂移即 harness 红灯，不得用错误脚本生成「绿」golden。
#[test]
fn case4_script_fingerprint_is_pinned() {
    assert_script_fingerprint_pinned();
}

/// fingerprint pin/比对对象单一实现（QA-B1：pin 与比对对象明确化）。
/// pin = golden_script_fingerprint() 字面量；比对对象 = golden_script()
/// 全量语义字段的手工 canonical 形状（content blocks/stop/usage flags+
/// counters——ChatResponse 无 Serialize，serde_json::to_value 直打会丢
/// 枚举判别面）。两侧任一漂移即 panic；消费点见 orchestrated 首段。
fn assert_script_fingerprint_pinned() {
    let script = golden_script();
    let fp = crate::kernel::canon::digest_canon(&json!(script
        .iter()
        .map(|r| json!({
            "content": serde_json::to_value(&r.content).unwrap(),
            "stop": format!("{:?}", r.stop),
            "usage": {
                "prompt_reported": r.usage.prompt_reported,
                "completion_reported": r.usage.completion_reported,
                "prompt_tokens": r.usage.prompt_tokens,
                "completion_tokens": r.usage.completion_tokens,
            },
        }))
        .collect::<Vec<_>>()))
    .unwrap();
    assert_eq!(
        fp,
        golden_script_fingerprint(),
        "script fingerprint drifted — harness must fail fast, got {fp}"
    );
}

/// pinned golden script fingerprint（spec §5.5 case 4）。漂移 = 改脚本者
/// 必须同时重证全部 parity 结论；静默通过是比红灯更坏的结局。
fn golden_script_fingerprint() -> String {
    "80283cc4f8e6510b59471efbf31479150b9a238c0c257a58e31a27355fe3f9e2".into()
}

/// diff artifact forensic schema 机检（spec §3.5.2 六项合同，QA 封口
/// B1 修复件）：人为 mismatch 必须产出 v1 schema artifact——顶层 schema
/// id+first_mismatch_ordinal，每 diff 六字段（index/kind/json_path/
/// legacy_value/kernel_value/双侧 provenance）齐备非空。历史教训：本
/// selfcheck 曾钉 §10.3 五字段面而 §3.5.2 forensic 六项从未机检——
/// 合同面钉错等于没有机检，QA 验收时才暴露。现钉严格侧六项；若架构师
/// 裁决 §3.5.2 收窄，收窄动作必须显式改本测试而非静默放过。
#[test]
fn diff_artifact_schema_selfcheck() {
    use serde_json::json;
    // 人为构造三类 mismatch：kind 序漂移/值差异/行数不齐——覆盖 diff
    // 产出全部三条路径。provenance side-band 随流携带（三行三 prov），
    // 验证 join-by-index 与缺失行（index 越界）的哨兵路径。
    let legacy = json!({"stream": crate::kernel::parity::STREAM_KIND, "facts": [
        {"kind":"alpha","v":1},
        {"kind":"beta","v":"legacy"},
        {"kind":"gamma","v":3},
    ], "provenance": [
        {"table":"usage","rowid":11},
        {"table":"tool_actions","rowid":22},
        {"table":"messages","rowid":33},
    ]});
    let kernel = json!({"stream": crate::kernel::parity::STREAM_KIND, "facts": [
        {"kind":"alpha","v":1},
        {"kind":"beta","v":"kernel"},
    ], "provenance": [
        {"table":"kernel_usage_entries","rowid":7},
        {"table":"kernel_events","event_seq":42},
    ]});
    let outcome = crate::kernel::parity::compare(&legacy, &kernel);
    assert!(
        !outcome.is_empty(),
        "artificial mismatch must produce diffs"
    );
    let artifact = outcome.artifact();
    // 顶层 forensic 键面+schema id（v1 字面量钉死——bump schema 必须
    // 显式改本测试）。
    assert_eq!(
        artifact["schema"],
        json!(crate::kernel::parity::DIFF_ARTIFACT_SCHEMA),
        "artifact must carry pinned schema id"
    );
    assert_eq!(
        artifact["schema"],
        json!("hexagon.r2-golden-diff/v1"),
        "schema id literal drift — bump must be deliberate"
    );
    for key in [
        "stream",
        "verdict",
        "legacy_fact_count",
        "kernel_fact_count",
        "first_mismatch_ordinal",
        "diffs",
    ] {
        assert!(
            artifact.get(key).is_some(),
            "artifact missing top-level key {key}: {artifact}"
        );
    }
    assert_eq!(artifact["verdict"], json!("nonempty"));
    let diffs = artifact["diffs"].as_array().unwrap();
    assert!(!diffs.is_empty());
    // first_mismatch_ordinal 显式语义：等于首 diff 的 fact index。
    assert_eq!(
        artifact["first_mismatch_ordinal"].as_u64().unwrap() as usize,
        diffs[0]["index"].as_u64().unwrap() as usize,
        "first_mismatch_ordinal must equal first diff index"
    );
    for (i, d) in diffs.iter().enumerate() {
        // §3.5.2 六项合同字段逐钉。
        for field in [
            "index",
            "kind",
            "json_path",
            "legacy_value",
            "kernel_value",
            "legacy_provenance",
            "kernel_provenance",
        ] {
            let v = d.get(field);
            assert!(v.is_some(), "diff[{i}] missing field {field}: {d}");
            let v = v.unwrap();
            assert_ne!(v, &serde_json::Value::Null, "diff[{i}].{field} null: {d}");
            if let Some(st) = v.as_str() {
                assert!(!st.is_empty(), "diff[{i}].{field} empty string");
            }
        }
        // provenance 对象形状机检：table 非空串 + rowid/event_seq/
        // derivation 至少一键在场（三形状合同见 parity.rs artifact 注释）。
        for side in ["legacy_provenance", "kernel_provenance"] {
            let prov = &d[side];
            let table = prov["table"].as_str().unwrap_or("");
            assert!(!table.is_empty(), "diff[{i}].{side}.table empty: {prov}");
            let has_key = prov.get("rowid").is_some()
                || prov.get("event_seq").is_some()
                || prov.get("derivation").is_some();
            assert!(has_key, "diff[{i}].{side} lacks row locator: {prov}");
        }
    }
    // join-by-index 实证：beta 行（index 1）双侧 provenance 来自流内
    // side-band 原值。
    let beta = diffs
        .iter()
        .find(|d| d["kind"] == json!("beta"))
        .expect("beta value diff present");
    assert_eq!(
        beta["legacy_provenance"],
        json!({"table":"tool_actions","rowid":22})
    );
    assert_eq!(
        beta["kernel_provenance"],
        json!({"table":"kernel_events","event_seq":42})
    );
    // 缺失行（index 2 gamma 仅 legacy 有）kernel 侧 provenance 越界——
    // 显式哨兵非 null（歧义 null 是 forensic 退化成猜的通道）。
    let len_diff = diffs
        .iter()
        .find(|d| d["kind"] == json!("stream_length"))
        .expect("stream_length diff present");
    assert_eq!(
        len_diff["kernel_provenance"]["table"],
        json!("<absent:no-provenance>"),
        "out-of-range provenance must be explicit sentinel"
    );
    assert_eq!(
        len_diff["legacy_provenance"],
        json!({"table":"messages","rowid":33}),
        "in-range provenance must join by diff index"
    );
}
