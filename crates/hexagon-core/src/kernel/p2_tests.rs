//! R1-P2 验收测试（spec §9 P2）：tool batch + permission 竖切。
//!
//! 验收原文：kernel-only approve/deny happy path green；INV no
//! authorization/no execution property green。
//!
//! 等待纪律同 P1：轮询是测试观察节奏，5s 上限只是防挂死保险。

use super::fixture::FixtureLayout;
use super::runtime::{KernelRuntime, RuntimeConfig, ToolExecConfig};
use crate::provider::{ChatResponse, ContentBlock, ScriptedProvider, Usage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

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

fn narrow_tools(layout: &FixtureLayout) -> Vec<crate::provider::ToolDef> {
    crate::tools::Registry::r1_fixture_narrow(layout.exec_log_path()).defs()
}

fn initial_request(tools: &[crate::provider::ToolDef]) -> Value {
    json!({
        "model_slot": "default",
        "messages": [
            {"role":"system","content":[{"type":"text","text":"fixture system prompt"}]},
            {"role":"user","content":[{"type":"text","text":crate::kernel::FIXTURE_INSTRUCTION}]},
            {"role":"user","content":[{"type":"text","text":tail_text(0)}]},
        ],
        "tools": tools,
        "search_route": null,
    })
}

/// spec §2.1 固定脚本：第一次三 ToolUse（read/write/tail），usage 101/3；
/// 第二次 text-only final，usage 202/4。
fn golden_script() -> Vec<ChatResponse> {
    let mut batch = crate::turn::tool_response(vec![
        ("call_read_seed", "fs_read", json!({"path":"seed.txt"})),
        (
            "call_write_out",
            "fixture_write_file",
            crate::kernel::fixture_write::FixtureWriteFile::golden_input(),
        ),
        ("call_read_tail", "fs_read", json!({"path":"tail.txt"})),
    ]);
    batch.usage = Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: 101,
        completion_tokens: 3,
        ..Default::default()
    };
    let mut final_resp = crate::turn::text_response(crate::kernel::FINAL_TEXT);
    final_resp.usage = Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: 202,
        completion_tokens: 4,
        ..Default::default()
    };
    vec![batch, final_resp]
}

fn script_sha() -> String {
    crate::kernel::canon::digest_canon(&json!(["golden-v1"])).unwrap()
}

fn start_p2_runtime(layout: &FixtureLayout, provider: Arc<ScriptedProvider>) -> KernelRuntime {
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
        process_incarnation: "test-inc-p2".into(),
        tool_exec: Some(ToolExecConfig {
            repo_root: layout.root.clone(),
            exec_log_path: layout.exec_log_path(),
            agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        }),
        token_log_path: None,
        clock: None,
        heartbeat_interval_ms: None,
    })
    .unwrap()
}

fn configure(rt: &KernelRuntime, layout: &FixtureLayout, tools_sha: &str) {
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-nonce-p2".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
                "script_sha256": script_sha(),
                "tools_sha256": tools_sha,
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
        "configure must be accepted: {:?}",
        receipt.error_code
    );
}

fn submit_turn(rt: &KernelRuntime, tools: &[crate::provider::ToolDef]) {
    let receipt = rt.submit(
        super::CMD_SUBMIT_TURN,
        "client-ref-p2".into(),
        json!({
            "agent_id": crate::kernel::FIXTURE_AGENT_ID,
            "instruction": crate::kernel::FIXTURE_INSTRUCTION,
            "initial_request": initial_request(tools),
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "submit must be accepted: {:?}",
        receipt.error_code
    );
}

fn wait_turn_state(db_path: &std::path::Path, want: &str) {
    // stall 保险非同步机制（t2 衰变调查 invariant 同族升格，详见 p1 注释）。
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
            if state.as_deref() == Some(want) {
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
            panic!("turn never reached {want} (persistence stalled 10s—mechanism fault, not slowness) events={evline:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

struct FixtureRun {
    layout: FixtureLayout,
    db_path: std::path::PathBuf,
    rt: KernelRuntime,
    provider: Arc<ScriptedProvider>,
}

/// 公共前段：跑到 permission_wait 并断言中断面事实（write 未执行/未 lease）。
fn run_to_permission_wait() -> FixtureRun {
    let layout = FixtureLayout::build().unwrap();
    let provider = Arc::new(ScriptedProvider::new(golden_script()));
    let rt = start_p2_runtime(&layout, provider.clone());
    let tools = narrow_tools(&layout);
    let tools_sha = crate::kernel::canon::digest_canon(&json!(tools)).unwrap();
    configure(&rt, &layout, &tools_sha);
    submit_turn(&rt, &tools);
    let db_path = layout.root.join(".hexagon/state.db");
    wait_turn_state(&db_path, "permission_wait");

    // spec §0 硬冻结 3 + INV：write 未授权前零执行零 lease。
    assert!(
        !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
        "write must not execute before authorization"
    );
    assert!(
        !layout.exec_log_path().exists(),
        "exec log must not exist before authorization"
    );
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let write_leases: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_effect_attempts a JOIN kernel_effects e
             ON e.project_id=a.project_id AND e.effect_id=a.effect_id
             WHERE e.kind='tool' AND json_extract(e.input_json,'$.tool_name')='fixture_write_file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(write_leases, 0, "no lease before effect_authorized");
    // read effect 已成功；tail item 存在但无 effect row（INV tail not prepared）。
    let read_state: String = conn
        .query_row(
            "SELECT state FROM kernel_effects WHERE kind='tool' AND json_extract(input_json,'$.tool_name')='fs_read'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(read_state, "succeeded");
    let tail_effect_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_tool_batch_items i
             WHERE i.tool_call_id='call_read_tail' AND i.effect_id IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tail_effect_rows, 0, "tail must never have an effect row");
    FixtureRun {
        layout,
        db_path,
        rt,
        provider,
    }
}

fn pending_permission_id(db_path: &std::path::Path) -> String {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row(
        "SELECT permission_id FROM kernel_permissions ORDER BY created_wall_ms LIMIT 1",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn resolve_permission(
    rt: &KernelRuntime,
    db_path: &std::path::Path,
    decision: &str,
) -> super::cmd::Receipt {
    let permission_id = pending_permission_id(db_path);
    rt.submit(
        super::CMD_RESOLVE_PERMISSION,
        super::cmd::permission_key(&permission_id, decision),
        json!({
            "permission_id": permission_id,
            "decision": decision,
            "actor": "owner",
        }),
    )
}

/// 从 provider 第二次录制请求提取 tool-role message 的 canonical 顺序。
fn second_request_tool_results(provider: &ScriptedProvider) -> Vec<(String, String, bool)> {
    let req = &provider.recorded()[1];
    let tool_msg = req
        .messages
        .iter()
        .find(|m| matches!(m.role, crate::provider::Role::Tool))
        .expect("tool role message must exist in continuation");
    tool_msg
        .content
        .iter()
        .map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
                ..
            } => (tool_use_id.clone(), content.clone(), *is_error),
            other => panic!("tool message must only carry ToolResult blocks: {other:?}"),
        })
        .collect()
}

#[test]
fn approve_path_write_executes_once_and_feedback_ordered() {
    let run = run_to_permission_wait();
    let receipt = resolve_permission(&run.rt, &run.db_path, "approve_once");
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "approve must be accepted: {:?}",
        receipt.error_code
    );
    wait_turn_state(&run.db_path, "terminal");

    // 字节级写证据（spec §5.5 case 1）：target digest 实测一致。
    run.layout.assert_target_digest();
    // exactly once：exec log 恰好一行。
    let log = std::fs::read_to_string(run.layout.exec_log_path()).unwrap();
    assert_eq!(log.lines().count(), 1, "write must execute exactly once");
    // provider terminal call exactly 2（spec §2.1 reviewer 隔离纪律）。
    assert_eq!(run.provider.recorded().len(), 2);

    let conn = rusqlite::Connection::open(&run.db_path).unwrap();
    // INV no authorization no execution（spec §8.1）：write effect 的
    // effect_authorized event seq 必须 < lease seq < started seq。
    let (auth_seq, lease_seq, start_seq): (i64, i64, i64) = conn
        .query_row(
            "SELECT
               (SELECT seq FROM kernel_events WHERE kind='effect_authorized'),
               (SELECT seq FROM kernel_events WHERE kind='effect_lease_committed'
                 AND json_extract(payload_json,'$.effect_id') IN
                   (SELECT effect_id FROM kernel_effects WHERE kind='tool' AND json_extract(input_json,'$.tool_name')='fixture_write_file')),
               (SELECT seq FROM kernel_events WHERE kind='effect_started'
                 AND json_extract(payload_json,'$.effect_id') IN
                   (SELECT effect_id FROM kernel_effects WHERE kind='tool' AND json_extract(input_json,'$.tool_name')='fixture_write_file'))",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(auth_seq < lease_seq, "authorization must precede lease");
    assert!(lease_seq < start_seq, "lease must precede start");
    // permission exactly once：至多一个 permission_resolved。
    let resolved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='permission_resolved'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(resolved, 1);

    // canonical feedback 顺序（spec §2.1）：[read success, write success,
    // tail not_started]——第二次 model request 的 tool-role message 字节面。
    let results = second_request_tool_results(&run.provider);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].0, "call_read_seed");
    assert!(!results[0].2, "read result must not be error");
    assert!(results[0].1.contains("seed-v1"), "read success bytes");
    assert_eq!(results[1].0, "call_write_out");
    assert!(!results[1].2, "write result must not be error");
    assert_eq!(results[2].0, "call_read_tail");
    assert!(results[2].2, "tail must be error placeholder");
    assert_eq!(
        results[2].1,
        crate::turn::NOT_STARTED_PLACEHOLDER,
        "tail placeholder must reuse the legacy constant byte-exact"
    );
    // continuation 语义（spec §2.1）：permission resolution 后是新
    // continuation——round reset 0；base facts append-only。
    let req = &run.provider.recorded()[1];
    let tail = req.messages.last().expect("tail").content[0].clone();
    if let ContentBlock::Text { text, .. } = tail {
        assert!(
            text.contains("\\\"round\\\":0") || text.contains("\"round\":0"),
            "permission continuation must reset round to 0: {text}"
        );
    } else {
        panic!("tail must be text");
    }
    // turn terminal finished；final text 字节。
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns WHERE project_id='p_kernel_r1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "finished");
    let final_msg: String = conn
        .query_row(
            "SELECT content_json FROM kernel_turn_messages WHERE role='assistant' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(final_msg.contains(crate::kernel::FINAL_TEXT));
    // continuation_index 推进（spec §3.4）：第二轮 model intent 是 (1,0)。
    let ci: i64 = conn
        .query_row(
            "SELECT continuation_index FROM kernel_turns WHERE project_id='p_kernel_r1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ci, 1);
    run.rt.shutdown();
}

#[test]
fn deny_path_write_never_executes_and_feedback_ordered() {
    let run = run_to_permission_wait();
    let receipt = resolve_permission(&run.rt, &run.db_path, "deny");
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "deny must be accepted: {:?}",
        receipt.error_code
    );
    wait_turn_state(&run.db_path, "terminal");

    // deny 不创建 lease/attempt（spec §3.6 步骤 5）；write 执行零次。
    assert!(
        !run.layout
            .root
            .join(crate::kernel::WRITE_TARGET_REL)
            .exists(),
        "denied write must never execute"
    );
    assert!(
        !run.layout.exec_log_path().exists(),
        "exec log must not exist on deny path"
    );
    let conn = rusqlite::Connection::open(&run.db_path).unwrap();
    let write_attempts: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_effect_attempts a JOIN kernel_effects e
             ON e.project_id=a.project_id AND e.effect_id=a.effect_id
             WHERE json_extract(e.input_json,'$.tool_name')='fixture_write_file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(write_attempts, 0, "deny creates no lease/attempt");
    // effect terminal denied；无 effect_authorized。
    let effect_state: String = conn
        .query_row(
            "SELECT state FROM kernel_effects WHERE kind='tool' AND json_extract(input_json,'$.tool_name')='fixture_write_file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(effect_state, "denied");
    let auth: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='effect_authorized'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(auth, 0);

    // canonical feedback（spec §5.5 case 2）：[read success, write
    // resume-denied exact bytes, tail not_started]。
    assert_eq!(run.provider.recorded().len(), 2);
    let results = second_request_tool_results(&run.provider);
    assert_eq!(results.len(), 3);
    assert!(!results[0].2);
    assert_eq!(results[1].0, "call_write_out");
    assert!(results[1].2, "denied result must be error");
    assert_eq!(
        results[1].1,
        crate::turn::denied_resume_content("(owner): owner denied"),
        "denied bytes must match legacy owner-denied continuation shape"
    );
    assert_eq!(results[2].1, crate::turn::NOT_STARTED_PLACEHOLDER);
    // turn terminal finished（deny 后 continuation 正常收尾）。
    let outcome: String = conn
        .query_row(
            "SELECT terminal_outcome FROM kernel_turns WHERE project_id='p_kernel_r1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, "finished");
    run.rt.shutdown();
}

#[test]
fn duplicate_resolve_permission_is_idempotent() {
    let run = run_to_permission_wait();
    let permission_id = pending_permission_id(&run.db_path);
    let submit_dup = |rt: &KernelRuntime| {
        rt.submit(
            super::CMD_RESOLVE_PERMISSION,
            super::cmd::permission_key(&permission_id, "approve_once"),
            json!({
                "permission_id": permission_id,
                "decision": "approve_once",
                "actor": "owner",
            }),
        )
    };
    let first = submit_dup(&run.rt);
    assert_eq!(first.status, super::cmd::ReceiptStatus::Accepted);
    // exact same envelope（同 key 同 payload）→ 回显原 receipt（spec §4.3）。
    let second = submit_dup(&run.rt);
    assert_eq!(second.status, super::cmd::ReceiptStatus::Accepted);
    assert_eq!(first.command_id, second.command_id);
    wait_turn_state(&run.db_path, "terminal");
    let conn = rusqlite::Connection::open(&run.db_path).unwrap();
    // permission exactly once（spec §5.5 case 3）：至多一个 resolved event，
    // 至多一次 write。
    let resolved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='permission_resolved'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(resolved, 1);
    let log = std::fs::read_to_string(run.layout.exec_log_path()).unwrap();
    assert_eq!(log.lines().count(), 1);
    run.rt.shutdown();
}

#[test]
fn narrow_grammar_unsupported_input_never_executes() {
    // spec §5.5 case 5 的 R2-P3 演进：fixture_write_file 不同 content 仍
    // typed unsupported_in_r1；fs_read 凭据路径 `.env` 走 T1 evidence 判
    // 定→typed denied_in_r2——两者皆决策期 terminal：不 lease、不执行、
    // 不产生 owner ask。（R1 时代本测试用 other.txt 作 unsupported 用例；
    // T1 毕业后 other.txt 是合法 Allow，覆盖转移到语义更强的 deny 面。）
    let layout = FixtureLayout::build().unwrap();
    let mut batch = crate::turn::tool_response(vec![
        ("call_read_other", "fs_read", json!({"path":".env"})),
        (
            "call_write_diff",
            "fixture_write_file",
            json!({"path":"out.txt","content":"different\n","expected_sha256":"x","expected_byte_len":1}),
        ),
    ]);
    batch.usage = Usage {
        prompt_reported: true,
        completion_reported: true,
        prompt_tokens: 101,
        completion_tokens: 3,
        ..Default::default()
    };
    let final_resp = crate::turn::text_response(crate::kernel::FINAL_TEXT);
    let provider = Arc::new(ScriptedProvider::new(vec![batch, final_resp]));
    let rt = start_p2_runtime(&layout, provider.clone());
    let tools = narrow_tools(&layout);
    let tools_sha = crate::kernel::canon::digest_canon(&json!(tools)).unwrap();
    configure(&rt, &layout, &tools_sha);
    submit_turn(&rt, &tools);
    let db_path = layout.root.join(".hexagon/state.db");
    wait_turn_state(&db_path, "terminal");

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // 两个 item 都是 unsupported terminal；无 effect row、无 permission row。
    let effects: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_effects WHERE kind='tool'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(effects, 0, "unsupported input must never create an effect");
    let perms: i64 = conn
        .query_row("SELECT COUNT(*) FROM kernel_permissions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        perms, 0,
        "unsupported input must never produce an owner ask"
    );
    let statuses: Vec<String> = {
        let mut st = conn
            .prepare("SELECT status FROM kernel_tool_batch_items ORDER BY ordinal")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(statuses, vec!["denied", "unsupported"]);
    assert!(!layout.exec_log_path().exists());
    // 批仍然 close-out：turn terminal，模型收到 is_error feedback——kernel
    // 说了实话，不静默吞掉 ordinal。
    assert_eq!(provider.recorded().len(), 2);
    let results = second_request_tool_results(&provider);
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.2));
    assert!(results[0].1.contains("denied_in_r2"));
    assert!(results[1].1.contains("unsupported_in_r1"));
    rt.shutdown();
}
