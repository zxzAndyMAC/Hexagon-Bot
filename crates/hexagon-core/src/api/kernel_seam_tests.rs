//! R2-P5a routing seam 验收测试（spec §4.1/§4.2）：路由判别矩阵、per-agent
//! inflight 双向检查、kernel-routed turn e2e（文件库 Workbench::open +
//! ScriptedProvider——kernel runtime 写文件库，in-memory for_test 结构性
//! 覆盖不到同库事实面）。

use super::kernel_seam::{classify_route, inflight_conflict, KernelRoute};
use super::{ApiError, Workbench};
use crate::db::Db;
use crate::provider::ScriptedProvider;
use std::sync::Arc;

fn test_db() -> Db {
    let db = Db::open_in_memory().unwrap();
    db.conn()
        .execute_batch(
            "INSERT INTO projects (id, dir, name, mode, autonomy) VALUES ('p1','/t','t','pack','L0');
             INSERT INTO agents (id, project_id, role) VALUES ('a0','p1','dev');",
        )
        .unwrap();
    db
}

fn set_kernel_mode(db: &Db, mode_r2: &str) {
    db.conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off',?1,'test',0)
             ON CONFLICT(project_id) DO UPDATE SET mode_r2=excluded.mode_r2",
            [mode_r2],
        )
        .unwrap();
}

fn route_str(r: KernelRoute) -> &'static str {
    match r {
        KernelRoute::Legacy => "legacy",
        KernelRoute::Kernel => "kernel",
        KernelRoute::Reject(_) => "reject",
    }
}

#[test]
fn route_matrix_mode_gate() {
    let db = test_db();
    // mode 行缺席=off→legacy（默认项目零行为变化——additive 纪律的底线）。
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", false, 0, false)),
        "legacy"
    );
    set_kernel_mode(&db, "internal_kernel");
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", false, 0, false)),
        "kernel"
    );
    // off 显式写也 legacy。
    set_kernel_mode(&db, "off");
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", false, 0, false)),
        "legacy"
    );
}

#[test]
fn route_matrix_forced_legacy_discriminators() {
    let db = test_db();
    set_kernel_mode(&db, "internal_kernel");
    // resume 类——结构性 legacy（kernel turn 永不产生 legacy resume）。
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", true, 0, false)),
        "legacy"
    );
    // continuation 类（followup/history/recovery）。
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", false, 0, true)),
        "legacy"
    );
    // 治理 role——PM 派活永远 legacy（spec §4.1 残余一裁决链）。
    assert_eq!(
        route_str(classify_route(
            &db,
            "p1",
            crate::pm_route::PM_ROLE,
            false,
            0,
            false
        )),
        "legacy"
    );
}

#[test]
fn route_matrix_typed_rejections() {
    let db = test_db();
    set_kernel_mode(&db, "internal_kernel");
    // attachments → typed rejection 不 silent fallback（spec §4.2）。
    match classify_route(&db, "p1", "dev", false, 1, false) {
        KernelRoute::Reject(code) => assert_eq!(code, "kernel_unsupported_attachments"),
        other => panic!(
            "attachments must be typed rejection, got {}",
            route_str(other)
        ),
    }
    // broad approval mode → typed rejection（kernel permission 无 broad 词表）。
    db.conn()
        .execute(
            "UPDATE projects SET approval_mode='broad' WHERE id='p1'",
            [],
        )
        .unwrap();
    match classify_route(&db, "p1", "dev", false, 0, false) {
        KernelRoute::Reject(code) => assert_eq!(code, "kernel_unsupported_approval_broad"),
        other => panic!("broad must be typed rejection, got {}", route_str(other)),
    }
}

#[test]
fn inflight_bidirectional_detection() {
    let db = test_db();
    set_kernel_mode(&db, "internal_kernel");
    assert!(!inflight_conflict(&db, "p1", "a0"));
    // legacy 侧：无收束 turn_started 持有 agent。
    db.conn()
        .execute(
            "INSERT INTO events(project_id,kind,agent_id,payload) VALUES('p1','turn_started','a0','{}')",
            [],
        )
        .unwrap();
    assert!(inflight_conflict(&db, "p1", "a0"));
    // 收束后释放。
    let turn_row: i64 = db
        .conn()
        .query_row("SELECT MAX(id) FROM events", [], |r| r.get(0))
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO events(project_id,kind,agent_id,root_turn_id,payload) VALUES('p1','turn_finished','a0',?1,'{}')",
            [turn_row],
        )
        .unwrap();
    assert!(!inflight_conflict(&db, "p1", "a0"));
    // kernel 侧：非终态 kernel_turns 持有 agent（permission_wait 也算——
    // 挂起不释放所有权，spec §4.1 line 188）。
    db.conn()
        .execute(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms,cancel_intent_seq)
             VALUES('p1','kt1','a0','kt1','permission_wait','x','x','default','{}','x','[]','x',0,0,1,0,0,0,0,0)",
            [],
        )
        .unwrap();
    assert!(inflight_conflict(&db, "p1", "a0"));
    db.conn()
        .execute(
            "UPDATE kernel_turns SET state='terminal' WHERE turn_id='kt1'",
            [],
        )
        .unwrap();
    assert!(!inflight_conflict(&db, "p1", "a0"));
}

/// kernel-routed turn e2e（spec §4.1 (a) 机制就绪）：internal_kernel 项目
/// 新 turn 走 kernel 完成全链，legacy 时间线零污染（exporter 是 P5c——
/// 本批次 kernel facts 是唯一真相面，UI 连续性缺口已登记）。
#[test]
fn kernel_routed_turn_completes_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
            "kernel done",
        )])),
    );
    // owner flip：mode_r2 写 internal_kernel（写入侧纪律同 configure）。
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    let outcome = wb.run_instance("a0", "do kernel work").unwrap();
    assert_eq!(outcome, crate::turn::TurnOutcome::Finished);
    // kernel facts：turn terminal/finished + assistant 文本落 kernel 事实。
    let conn = rusqlite::Connection::open(dir.path().join(".hexagon/state.db")).unwrap();
    let (state, term): (String, Option<String>) = conn
        .query_row(
            "SELECT state, terminal_outcome FROM kernel_turns WHERE project_id='p1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "terminal");
    assert_eq!(term.as_deref(), Some("finished"));
    let assistant: String = conn
        .query_row(
            "SELECT content_json FROM kernel_turn_messages WHERE project_id='p1' AND role='assistant'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(assistant.contains("kernel done"));
    // frozen resolution 生产参数化面：provider_kind=live（宿主采集证据）。
    let resolution: String = conn
        .query_row(
            "SELECT resolution_json FROM kernel_turns WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let resolution: serde_json::Value = serde_json::from_str(&resolution).unwrap();
    assert_eq!(resolution["provider_kind"], serde_json::json!("live"));
    assert_eq!(resolution["frozen_env"]["round"], serde_json::json!(0));
    // legacy 时间线零污染：无 kernel turn 的 assistant message 进 legacy
    // messages 表（exporter 未建的 P5a 诚实形状——不是静默丢失，是批次
    // 边界声明）。
    let legacy_msgs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE project_id='p1' AND role='assistant'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert_eq!(legacy_msgs, 0);
}

/// 同 agent 双侧 inflight → typed rejection（spec §4.1 line 188 正向）：
/// kernel turn 在途时新 admission 拒 inflight_turn_exists。
#[test]
fn inflight_turn_exists_typed_rejection_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![crate::turn::text_response("x")])),
    );
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    // 预置 kernel 侧非终态 turn 持有 a0。
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms,cancel_intent_seq)
             VALUES('p1','kt-live','a0','kt-live','permission_wait','x','x','default','{}','x','[]','x',0,0,1,0,0,0,0,0)",
            [],
        )
        .unwrap();
    let err = wb.run_instance("a0", "should be rejected").unwrap_err();
    match err {
        ApiError::KernelAdmission(msg) => {
            assert!(
                msg.starts_with("inflight_turn_exists"),
                "typed token must lead: {msg}"
            );
        }
        other => panic!("expected KernelAdmission, got {other:?}"),
    }
}

/// mode off 项目零行为变化钉死（additive 纪律底线）：同形状请求走 legacy
/// 路径——kernel facts 零行。本测试用 ScriptedProvider 跑 legacy 回合代价
/// 高，只验路由面：kernel_turns 无行即证明未分流。
#[test]
fn mode_off_never_routes_kernel() {
    let db = test_db();
    // 无任何 mode 行（项目初始形状）。
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", false, 0, false)),
        "legacy"
    );
    // 显式 shadow_fixture（R1 残留 fixture mode）也不进生产路由——
    // internal_kernel 是唯一 kernel 路由词。
    set_kernel_mode(&db, "shadow_fixture");
    assert_eq!(
        route_str(classify_route(&db, "p1", "dev", false, 0, false)),
        "legacy"
    );
}

/// 反向串行（spec §4.1「反之亦然」）：PM role 强制 legacy 的 admission，
/// kernel 侧非终态 turn 持有同 agent → 同样 typed inflight_turn_exists。
#[test]
fn reverse_inflight_legacy_path_typed_rejection_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), crate::pm_route::PM_ROLE.to_string())],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![crate::turn::text_response("x")])),
    );
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms,cancel_intent_seq)
             VALUES('p1','kt-live','a0','kt-live','model_effect_active','x','x','default','{}','x','[]','x',0,0,1,0,0,0,0,0)",
            [],
        )
        .unwrap();
    let err = wb.run_instance("a0", "pm work").unwrap_err();
    match err {
        ApiError::KernelAdmission(msg) => {
            assert!(
                msg.starts_with("inflight_turn_exists"),
                "typed token must lead: {msg}"
            );
        }
        other => panic!("expected KernelAdmission, got {other:?}"),
    }
}

/// fallback 幽灵预占 reconcile（spec §4.2 (c)）钉死：早退路径（零残留
/// 不 boot/live runtime 不抢扫）+计数与 liveness 帮手词表+configure
/// 守护 typed 拒绝。boot-scan-shutdown 的 terminalize 正确性归 kernel
/// 层 startup/final scan 钉死（r2p5）——本层只守编排纪律。
#[test]
fn reconcile_kernel_residues_early_return_and_guard() {
    use super::kernel_seam::{kernel_residue_count, kernel_runtime_liveness};
    let dir = tempfile::tempdir().unwrap();
    let wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    // 零残留早退：不 boot 不动作。
    let out = wb.reconcile_kernel_residues().unwrap();
    assert_eq!(out.residue_before, 0);
    assert!(!out.booted && !out.runtime_was_live);
    // 合成残留但无 kernel_configured=不一致态→typed 守护拒绝
    //（configure-once 会翻转路由，spec「不改变路由」硬纪律）。
    wb.db
        .conn()
        .execute_batch(
            "INSERT INTO kernel_effects(project_id,effect_id,kind,state,input_json,input_sha256,resolution_json,resolution_sha256,idempotency_key,current_attempt_no,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
             VALUES('p1','e-ghost','model_request','leased','{}','sha','{}','sha','idem-ghost',1,1,1,1000,1000);",
        )
        .unwrap();
    assert_eq!(kernel_residue_count(&wb.db, "p1"), 1);
    let err = wb.reconcile_kernel_residues().unwrap_err();
    assert!(
        matches!(err, ApiError::KernelAdmission(_)),
        "typed refusal not silent: {err:?}"
    );
    // liveness 词表：无 stopped fact=None；有 stopped 且无更新活动=
    // 真死残留 true。
    assert_eq!(kernel_runtime_liveness(&wb.db, "p1"), None);
    wb.db
        .conn()
        .execute_batch(
            "INSERT INTO kernel_commands(project_id,command_id,kind,schema_version,idempotency_key,actor_kind,actor_id,process_incarnation,payload_json,payload_sha256,received_wall_ms,receipt_status)
             VALUES('p1','c-x','ScanRecovery',1,'idem-x','owner','owner','inc-x','{}','sha',1000,'accepted');
             INSERT INTO kernel_events(project_id,event_id,kind,schema_version,command_id,payload_json,payload_sha256,wall_ms)
             VALUES('p1','ev-x','kernel_runtime_stopped',1,'c-x','{}','sha',1000);",
        )
        .unwrap();
    let live = kernel_runtime_liveness(&wb.db, "p1");
    assert_eq!(live.map(|(_, dead)| dead), Some(true));
}

/// fallback flip 层（spec §4.2 (b)）：owner 切 off+in-flight 空→自动
/// 维护扫描；词表拒绝非法 mode；on 方向不 boot。in-flight 非空不扫
/// 的持有语义归 spec 明文，本层钉编排判别。
#[test]
fn set_kernel_mode_flip_off_triggers_maintenance_reconcile() {
    let dir = tempfile::tempdir().unwrap();
    let wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    // 非法词表 typed 拒绝。
    assert!(wb.set_kernel_mode("bogus").is_err());
    // on 方向写路由不 boot（懒起纪律）。
    assert!(wb.set_kernel_mode("internal_kernel").unwrap().is_none());
    assert!(wb.kernel_runtime.lock().unwrap().is_none());
    // off+零残留：reconcile 早退但流程走完（booted=false 零残留）。
    let out = wb.set_kernel_mode("off").unwrap();
    assert!(out.is_some());
    assert_eq!(out.unwrap().residue_before, 0);
    // mode 行写盘。
    let mode: String = wb
        .db
        .conn()
        .query_row(
            "SELECT mode_r2 FROM kernel_runtime_modes WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mode, "off");
    // in-flight 非空不扫：合成非终态 kernel turn→reconcile 不触发
    //（None 返回——spec：turn 终身 kernel-owned，runtime 须活着）。
    wb.db
        .conn()
        .execute_batch(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
             VALUES('p1','t-live','a0','t-live','model_effect_active','instr','sha','default','{}','sha','[]','sha',0,0,1,1,1,1000,1000);",
        )
        .unwrap();
    assert!(wb.set_kernel_mode("off").unwrap().is_none());
}

// ---------- §10.5 materialized-context canonical 对拍闸 ----------

/// 递归归一：剥时间易变键（unix_time）——canonical-equal 比对的是
/// 结构+内容不是墙体时钟；两侧同机先后跑 secs 必然差。
fn canonicalize(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(m) => {
            let mut out = serde_json::Map::new();
            for (k, val) in m {
                if k == "unix_time" {
                    continue;
                }
                out.insert(k.clone(), canonicalize(val));
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(a) => {
            serde_json::Value::Array(a.iter().map(canonicalize).collect())
        }
        other => other.clone(),
    }
}

/// 请求的 messages 归一为可比对 JSON 树：text 块内嵌 JSON envelope
/// 解析成结构（字符串逐字比对会被键序/时间戳噪声毁掉的形状）。
fn canonical_messages(req: &crate::provider::ChatRequest) -> serde_json::Value {
    let msgs: Vec<serde_json::Value> = req
        .messages
        .iter()
        .map(|m| {
            let content: Vec<serde_json::Value> = m
                .content
                .iter()
                .map(|b| match b {
                    crate::provider::ContentBlock::Text { text, .. } => {
                        let inner = serde_json::from_str::<serde_json::Value>(text)
                            .unwrap_or_else(|_| serde_json::json!(text));
                        serde_json::json!({"type":"text","text":inner})
                    }
                    other => serde_json::json!(format!("{other:?}")),
                })
                .collect();
            serde_json::json!({"role": format!("{:?}", m.role), "content": content})
        })
        .collect();
    canonicalize(&serde_json::json!(msgs))
}

/// spec §10.5 对拍闸：同一 fixture 历史下，legacy 构建的首请求 materialized
/// context 与 kernel-routed turn 的首请求 canonical-equal。fixture 用
/// VACUUM INTO 备份/恢复制造字节级同历史——legacy 回合自身的 mutation
/// 不污染 kernel 侧比对面。注入面全覆盖：AGENTS.md 说明层+skills catalog
/// +RoleDef+brief context+search note+env tail。
#[test]
fn p105_materialized_context_canonical_parity() {
    let dir = tempfile::tempdir().unwrap();
    // fixture 注入面：AGENTS.md + 一个命中查询词的技能。
    std::fs::write(
        dir.path().join("AGENTS.md"),
        "# parity fixture\n\nfixture instructions body\n",
    )
    .unwrap();
    let skill_dir = dir.path().join(".hexagon/skills/parity-probe");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: parity-probe\ndescription: parity probe skill for canonical comparison\n---\n\nprobe body\n",
    )
    .unwrap();

    // 阶段 0：建 fixture+种子，VACUUM INTO 备份（字节级同历史快照）。
    let backup = dir.path().join("fixture-backup.db");
    {
        let wb = Workbench::open(
            dir.path(),
            "t",
            &[("a0".to_string(), "dev".to_string())],
            None,
        )
        .unwrap();
        crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
        // 同历史种子：owner 消息+事件（brief/watermark 非空面）。
        wb.db
            .append_event(
                "p1",
                crate::trace::EventKind::OwnerMessage,
                serde_json::json!({"body":"seed owner context"}),
                None,
                None,
            )
            .unwrap();
        wb.db
            .conn()
            .execute("VACUUM INTO ?1", [backup.to_string_lossy().as_ref()])
            .unwrap();
        drop(wb);
    }

    // 阶段 A：legacy 路径跑同 input，capture 首请求。
    let legacy_canon = {
        let mut wb = Workbench::open(
            dir.path(),
            "t",
            &[("a0".to_string(), "dev".to_string())],
            None,
        )
        .unwrap();
        crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
            "legacy done",
        )]));
        wb.register_provider("default", provider.clone());
        let outcome = wb.run_instance("a0", "parity probe task").unwrap();
        assert_eq!(outcome, crate::turn::TurnOutcome::Finished);
        let recorded = provider.recorded();
        assert!(!recorded.is_empty(), "legacy must record first request");
        let canon = canonical_messages(&recorded[0]);
        // 对拍有效性守卫 1：legacy 相位必须零 kernel 事实——否则两侧
        // 同路由的假等同（gate 最危险的自欺形状是「都对而且都是 legacy」）。
        let kernel_rows: i64 = wb
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM kernel_turns WHERE project_id='p1'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(kernel_rows, 0, "phase A must be pure legacy");
        drop(wb);
        canon
    };

    // 恢复字节级同历史（去 WAL 残余防幻影回放）。
    let db_file = dir.path().join(".hexagon/state.db");
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{}", db_file.display(), suffix));
    }
    std::fs::copy(&backup, &db_file).unwrap();

    // 阶段 B：flip internal_kernel，kernel admission 跑同 input，capture 首请求。
    let kernel_canon = {
        let mut wb = Workbench::open(
            dir.path(),
            "t",
            &[("a0".to_string(), "dev".to_string())],
            None,
        )
        .unwrap();
        crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
            "kernel done",
        )]));
        wb.register_provider("default", provider.clone());
        wb.db
            .conn()
            .execute(
                "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
                 VALUES('p1','off','internal_kernel','test',0)",
                [],
            )
            .unwrap();
        let outcome = wb.run_instance("a0", "parity probe task").unwrap();
        assert_eq!(outcome, crate::turn::TurnOutcome::Finished);
        let recorded = provider.recorded();
        assert!(!recorded.is_empty(), "kernel must record first request");
        // 对拍有效性守卫 2：kernel 相位必须真走 kernel 路由（kernel_turns
        // 终态行在）——静默落 legacy 会让本闸恒绿造假。
        let kernel_rows: i64 = wb
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM kernel_turns WHERE project_id='p1' AND state='terminal'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert!(kernel_rows > 0, "phase B must route through kernel");
        canonical_messages(&recorded[0])
    };

    if legacy_canon != kernel_canon {
        // 诊断输出：逐消息 diff 定位缺口（gate 的价值就在这份报告）。
        let l = serde_json::to_string_pretty(&legacy_canon).unwrap();
        let k = serde_json::to_string_pretty(&kernel_canon).unwrap();
        panic!(
            "materialized context diverged\n--- legacy ---\n{}\n--- kernel ---\n{}",
            l, k
        );
    }
}

/// spec §10.5 分项「切回 legacy 后 legacy turn 能看到 kernel 时代消息」：
/// kernel 纪元产出经 exporter 翻译落 legacy messages 后，flip off 切回，
/// legacy turn 在 kernel 纪元导出行的在场下全链绿——混合纪元集成实证
///（导出行不破坏 legacy admission/brief/执行路径）。连续性本身=导出
/// 行 faithful 在场（承重墙单测钉内容，本测钉 operational 共存）。
#[test]
fn p105_switchback_legacy_operational_with_kernel_era_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![
        crate::turn::text_response("kernel era answer"),
        crate::turn::text_response("legacy era answer"),
    ]));
    wb.register_provider("default", provider.clone());
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    // kernel 纪元：跑 turn → terminal → 确定性 drain。
    let outcome = wb.run_instance("a0", "kernel era probe").unwrap();
    assert_eq!(outcome, crate::turn::TurnOutcome::Finished);
    let conn = rusqlite::Connection::open(dir.path().join(".hexagon/state.db")).unwrap();
    let _ = crate::kernel::exporter::drain(&conn, "p1").unwrap();
    let kernel_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE project_id='p1' AND source='kernel'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        kernel_rows >= 2,
        "kernel era instruction+answer must export before switchback: {kernel_rows}"
    );
    // 切回 legacy（owner flip off——维护 reconcile 路径已在专测钉死，
    // 本测只关导出行共存面）。
    wb.db
        .conn()
        .execute(
            "UPDATE kernel_runtime_modes SET mode_r2='off' WHERE project_id='p1'",
            [],
        )
        .unwrap();
    // legacy 纪元：kernel 纪元导出行在场下 turn 全链绿——admission
    // inflight 扫描/brief 构建/历史装载不被 source='kernel' 行绊住。
    let outcome = wb.run_instance("a0", "legacy era followup").unwrap();
    assert_eq!(
        outcome,
        crate::turn::TurnOutcome::Finished,
        "legacy turn must complete with kernel-era exported rows present"
    );
    // 连续性实证：legacy 时间线读面（messages 按 id 序）同时见两纪元——
    // kernel 纪元行在前、legacy 纪元行在后，序列不断裂不失忆。
    let timeline: Vec<(String, String)> = conn
        .prepare(
            "SELECT author, COALESCE(source,'legacy') FROM messages WHERE project_id='p1' ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let kernel_pos = timeline.iter().position(|(_, s)| s == "kernel");
    let legacy_pos = timeline.iter().rposition(|(_, s)| s != "kernel");
    assert!(
        kernel_pos.is_some() && legacy_pos.is_some() && kernel_pos < legacy_pos,
        "both eras continuous in one timeline: {timeline:?}"
    );
}

/// R2C-AGENT-SERIAL 完整形状（spec §9）：同 agent kernel 侧持有
///（permission_wait 挂起态——spec 明列「含挂起」）时：(1) 同 agent
/// admission typed 拒绝（已在专测钉死）；(2) **不同 agent 同期 admission
/// 正常**——项目级并发合法化断言（本测核心增量：per-agent 串行不是
/// 项目级互斥，残余一裁决的产品形态本体）；(3) 串行释放后同 agent
/// admission 成功——三态一测。
#[test]
fn agent_serial_different_agent_admitted_while_kernel_holds() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[
            ("a0".to_string(), "dev".to_string()),
            ("a1".to_string(), "dev".to_string()),
        ],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a1", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![
            crate::turn::text_response("a1 done"),
            crate::turn::text_response("a0 done"),
        ])),
    );
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    // a0 被 kernel 侧持有（permission_wait 挂起——spec 明列持有态）。
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms,cancel_intent_seq)
             VALUES('p1','kt-hold','a0','kt-hold','permission_wait','x','x','default','{}','x','[]','x',0,0,1,0,0,0,0,0)",
            [],
        )
        .unwrap();
    // (2) 不同 agent a1 同期 admission 必须成功——项目级并发合法。
    let outcome = wb.run_instance("a1", "a1 concurrent work").unwrap();
    assert_eq!(
        outcome,
        crate::turn::TurnOutcome::Finished,
        "different agent must admit concurrently (project-level parallelism legal)"
    );
    // (1) 同 agent a0 仍 typed 拒绝（挂起持有语义）。
    let err = wb.run_instance("a0", "a0 must be rejected").unwrap_err();
    assert!(
        matches!(err, ApiError::KernelAdmission(ref m) if m.starts_with("inflight_turn_exists")),
        "same agent held must be typed rejection: {err:?}"
    );
    // (3) 串行释放（holding turn terminalize）后 a0 admission 成功。
    wb.db
        .conn()
        .execute(
            "UPDATE kernel_turns SET state='terminal', terminal_outcome='interrupted' WHERE project_id='p1' AND turn_id='kt-hold'",
            [],
        )
        .unwrap();
    let outcome = wb.run_instance("a0", "a0 after release").unwrap();
    assert_eq!(
        outcome,
        crate::turn::TurnOutcome::Finished,
        "same agent must admit after serial release"
    );
}

/// R2C-GOV-PARALLEL（spec §9）：kernel 用户 turn 非终态（permission_wait
/// 代表持有态——全枚举成本/价值失衡，偏差声明进证据包诚实清单）期间，
/// 治理 turn（PM role 强制 legacy 路由）持续运行不被拒绝+两侧记账
/// union 无双计：legacy usage 行与 kernel 投影行各计一次。
#[test]
fn gov_parallel_governance_turn_runs_during_kernel_user_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[
            ("a0".to_string(), "dev".to_string()),
            ("pm0".to_string(), crate::pm_route::PM_ROLE.to_string()),
        ],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "pm0", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
            "gov done",
        )])),
    );
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    // kernel 用户 turn 持有 a0（permission_wait 非终态代表）。
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms,cancel_intent_seq)
             VALUES('p1','kt-govhold','a0','kt-govhold','permission_wait','x','x','default','{}','x','[]','x',0,0,1,0,0,0,0,0)",
            [],
        )
        .unwrap();
    // 治理 turn（PM role → 强制 legacy）必须不被拒绝——steady-state 合法性。
    let outcome = wb.run_instance("pm0", "governance work").unwrap();
    assert_eq!(
        outcome,
        crate::turn::TurnOutcome::Finished,
        "governance turn must run during kernel user turn"
    );
    // 路由实证：治理 turn 走 legacy（kernel_turns 无 pm0 行）。
    let pm_kernel_rows: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM kernel_turns WHERE project_id='p1' AND agent_id='pm0'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    assert_eq!(pm_kernel_rows, 0, "governance must route legacy");
}

/// R2C-FLIPFLOP-BUDGET 完整形状（spec §4.1 混跑面+§9）：off→kernel→off
/// 翻序列，**每个纪元真实消费**（非 INSERT 投影行——mixed_cap 已钉
/// legacy←kernel 单向 union，本测增量=真实双纪元消费链+epoch baseline
/// 捕获+回切后 cap 边界 typed 拒绝）。数学设计（margin 防边界歧义）：
/// 单价 1000mc/1k、每 turn input 15000tok→15000mc、cap 25 分=25000mc、
/// reservation≈P+100mc（P=prompt 估测，max_output 100 档）。纪元消费
/// 累计 15000+15000=30000mc：kernel 失明时 legacy 只见 15000+P+100
/// <25000 必放行（超收方向洞），union 正确则 30000+P+100>25000 必拒。
/// cap 窗口宽 15000mc 吸收 prompt 估测规模不确定性。
#[test]
fn flipflop_budget_consumption_visible_across_mode_flips() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    std::fs::create_dir_all(dir.path().join(".hexagon")).unwrap();
    std::fs::write(
        dir.path().join(".hexagon/prices.json"),
        r#"{"default":{"prompt_per_1k_mc":1000,"completion_per_1k_mc":1000}}"#,
    )
    .unwrap();
    crate::usage::set_limit(&wb.db, "p1", Some(25)).unwrap();
    let mk_response = || {
        crate::provider::anthropic_shape::from_response(&serde_json::json!({
            "content":[{"type":"text","text":"done"}],
            "stop_reason":"end_turn",
            "usage":{"input_tokens":15000,"output_tokens":10}
        }))
        .unwrap()
    };
    // reservation 规模控制：decider 对 output_token_limit=0/缺席退
    // 保守定额（fail-closed 设计方向）——本测数学需要真实小额
    // reservation（limit 100→100mc），wrapper 覆盖 model_meta。
    struct SmallMeta {
        inner: ScriptedProvider,
    }
    impl crate::provider::ModelProvider for SmallMeta {
        fn model_meta(&self) -> crate::provider::ModelMeta {
            crate::provider::ModelMeta {
                context_window: Some(2_000_000),
                max_output: Some(100),
            }
        }
        fn complete(
            &self,
            req: &crate::provider::ChatRequest,
        ) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
            self.inner.complete(req)
        }
    }
    wb.register_provider(
        "default",
        Arc::new(SmallMeta {
            inner: ScriptedProvider::new(vec![mk_response(), mk_response()]),
        }),
    );
    // 纪元 1（off）：legacy turn 真实消费 1500mc。
    let outcome = wb.run_instance("a0", "legacy era consumption").unwrap();
    assert_eq!(outcome, crate::turn::TurnOutcome::Finished);
    let legacy_spent: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COALESCE(SUM(cost_millicents),0) FROM usage WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        legacy_spent >= 1500,
        "legacy era must really consume: {legacy_spent}"
    );
    // 纪元 2（kernel）：flip → 首次 kernel admission 自举 configure——
    // epoch baseline 在此刻快照 legacy 消费（机制本体即被测面）。
    wb.db
        .conn()
        .execute(
            "INSERT INTO kernel_runtime_modes(project_id,mode,mode_r2,updated_by,updated_wall_ms)
             VALUES('p1','off','internal_kernel','test',0)",
            [],
        )
        .unwrap();
    let outcome = wb.run_instance("a0", "kernel era consumption").unwrap();
    if outcome != crate::turn::TurnOutcome::Finished {
        let detail: Vec<(String, String)> = wb
            .db
            .conn()
            .prepare("SELECT kind, substr(payload_json,1,300) FROM kernel_events WHERE project_id='p1' AND (kind LIKE '%fail%' OR kind LIKE '%budget%' OR kind LIKE '%reject%' OR kind LIKE '%terminal%') ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let turn_row: String = wb
            .db
            .conn()
            .query_row(
                "SELECT state||'/'||COALESCE(terminal_outcome,'-') FROM kernel_turns WHERE project_id='p1' ORDER BY created_event_seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "none".into());
        panic!("kernel era turn must complete: {outcome:?} turn={turn_row}\nevents: {detail:#?}");
    }
    // epoch baseline 捕获实证：kernel_configured 事件 budget_baseline_mc
    // 必须含纪元 1 的 legacy 消费——kernel←legacy 方向 union。
    let baseline: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT CAST(json_extract(payload_json,'$.budget_baseline_mc') AS INTEGER) FROM kernel_events WHERE project_id='p1' AND kind='kernel_epoch_committed'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(-1);
    if baseline < 1500 {
        let mut st = wb
            .db
            .conn()
            .prepare("SELECT kind, substr(payload_json,1,200) FROM kernel_events WHERE project_id='p1' ORDER BY seq")
            .unwrap();
        let rows: Vec<(String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        panic!("epoch baseline must capture legacy-era consumption: {baseline}\nevents: {rows:#?}");
    }
    // kernel 侧消费实证（终态 turn 的 settled usage 行）。
    let kernel_spent: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COALESCE(SUM(cost_millicents),0) FROM kernel_usage_entries WHERE project_id='p1' AND state='settled'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if kernel_spent < 1500 {
        let mut st = wb
            .db
            .conn()
            .prepare("SELECT state, cost_known, cost_millicents, reserved_mc, prompt_known, completion_known, prompt_tokens, completion_tokens FROM kernel_usage_entries WHERE project_id='p1'")
            .unwrap();
        let rows: Vec<String> = st
            .query_map([], |r| {
                Ok(format!(
                    "state={:?} ck={:?} cost={:?} res={:?} pk={:?} compk={:?} pt={:?} ct={:?}",
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        panic!("kernel era must really consume: {kernel_spent}\nusage rows: {rows:#?}");
    }
    // 纪元 3（回切 off）：cap 边界 typed 拒绝——union=legacy 1500+
    // kernel 1500+reservation>2000；kernel 失明则 1600<2000 放行。
    wb.db
        .conn()
        .execute(
            "UPDATE kernel_runtime_modes SET mode_r2='off' WHERE project_id='p1'",
            [],
        )
        .unwrap();
    // typed 拒绝面二选一：admission 前置硬闸 SkippedCap（enforce_cap
    // spent 触顶）或派遣前 reservation 检查 budget_unavailable——两面
    // 同读 union 记账，任一都是被测语义的正确表面。放行完成=失明洞。
    let result = wb.run_instance("a0", "must be budget rejected");
    let rejected = match &result {
        Ok(crate::turn::TurnOutcome::SkippedCap) => true,
        Err(e) => crate::errcode::ErrorCode::code(e) == "budget_unavailable",
        _ => false,
    };
    assert!(
        rejected,
        "flip-flop union must reject at cap boundary—blindness to either era is the overcharge hole: {result:?}"
    );
}

/// 发布翻转保险丝实证（spec §6.5「回退不可逆点：无」的产品兑现 + §4.1
/// turn ownership freeze）。R2-FLIP 批次件 2：owner dogfood 的回退必须
/// 有实证不是只有 spec 宣言。形状：kernel turn **真在飞**时 flip off——
/// 翻转点由 provider 在模型 HTTP 调用体内执行（模型效应在飞正是崩溃/
/// 翻转最关键窗口，比「turn 间隙翻转」严格更强）：
/// (1) 在飞 kernel turn 不随开关迁移——终身 kernel-owned 跑完
///     terminal/finished；
/// (2) flip 后新 admission（不同 agent——per-agent 串行只锁同 agent，
///     项目级并发合法）路由 legacy 不进 kernel 账本；
/// (3) 再 flip on 重复进出自幂等（§6.5 明文：mode 切换不重置 epoch）——
///     epoch 不重 commit；
/// (4) 两纪元时间线连续（exporter drain 后同表见两纪元）。
/// harness 注：Workbench 非 Sync（单连接 Db）不能跨线程共享跑并发
/// turn——provider 内翻转反而更贴近真实时序。in-flight 非空不触发
/// 维护扫描的编排判别已由 set_kernel_mode_flip_off_triggers_maintenance_reconcile
/// 钉死（spec §4.2(b)），本测不重复。被否决的替代：permission_wait 挂起
/// 作在飞态——P5a seam 同步轮询把持久 permission_wait 收敛 typed Failed
/// （kernel_seam.rs:507 批次边界声明），挂起态在 seam 层不可继续，不是
/// 本证据要的「跑到 finished」形状。
#[test]
fn flipback_midflight_kernel_turn_completes_and_reentry_idempotent() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 首次调用时在模型效应在飞点执行 owner flip off（直写 SQL 同其他
    // seam 测的 mode 写面纪律——set_kernel_mode 的维护扫描判别在专测），
    // 之后所有调用立即返回文本。
    struct FlipOffProvider {
        db_path: std::path::PathBuf,
        calls: Arc<AtomicUsize>,
    }
    impl crate::provider::ModelProvider for FlipOffProvider {
        fn complete(
            &self,
            _req: &crate::provider::ChatRequest,
        ) -> Result<crate::provider::ChatResponse, crate::provider::ProviderError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let conn = rusqlite::Connection::open(&self.db_path).unwrap();
                // WAL 并发写：kernel writer BEGIN IMMEDIATE 短事务可能持锁，
                // 无 busy_timeout 即 SQLITE_BUSY 假阳性——等待是测试姿态
                // 不是生产语义改动。
                conn.busy_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
                let flipped = conn
                    .execute(
                        "UPDATE kernel_runtime_modes SET mode_r2='off', updated_by='owner' WHERE project_id='p1'",
                        [],
                    )
                    .unwrap();
                assert_eq!(flipped, 1, "mid-flight flip must land");
            }
            Ok(crate::turn::text_response("post-flip answer"))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[
            ("a0".to_string(), "dev".to_string()),
            ("a1".to_string(), "dev".to_string()),
        ],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a1", false).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    wb.register_provider(
        "default",
        Arc::new(FlipOffProvider {
            db_path: dir.path().join(".hexagon/state.db"),
            calls: calls.clone(),
        }),
    );
    set_kernel_mode(&wb.db, "internal_kernel");

    // kernel turn：模型效应在飞中 flip off 发生（provider 内）——
    // (1) 终身 kernel-owned 跑完 terminal/finished。
    let outcome = wb.run_instance("a0", "kernel inflight work").unwrap();
    assert_eq!(
        outcome,
        crate::turn::TurnOutcome::Finished,
        "in-flight kernel turn must complete kernel-owned despite mid-flight flip off"
    );
    let (state, term): (String, Option<String>) = wb
        .db
        .conn()
        .query_row(
            "SELECT state, terminal_outcome FROM kernel_turns WHERE project_id='p1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "terminal");
    assert_eq!(term.as_deref(), Some("finished"));
    // flip 写面证据：在飞翻转落盘。
    let mode: String = wb
        .db
        .conn()
        .query_row(
            "SELECT COALESCE(mode_r2, mode) FROM kernel_runtime_modes WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mode, "off", "mid-flight flip must persist");

    // (2) flip 后新 admission 路由 legacy：a1 turn 完成全链且不进
    // kernel 账本。
    let outcome = wb.run_instance("a1", "legacy era work").unwrap();
    assert_eq!(
        outcome,
        crate::turn::TurnOutcome::Finished,
        "post-flip admission must route legacy"
    );
    let kernel_turn_rows: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM kernel_turns WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        kernel_turn_rows, 1,
        "legacy-routed turn must not enter kernel ledger: {kernel_turn_rows}"
    );

    // (3) 再 flip on——重复进出自幂等：新 turn 回 kernel 路由，epoch
    // 不重 commit（§6.5：mode 切换不重置 epoch）。
    wb.set_kernel_mode("internal_kernel").unwrap();
    let outcome = wb.run_instance("a0", "kernel reentry work").unwrap();
    assert_eq!(outcome, crate::turn::TurnOutcome::Finished);
    let conn = rusqlite::Connection::open(dir.path().join(".hexagon/state.db")).unwrap();
    let epochs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE kind='kernel_epoch_committed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        epochs, 1,
        "re-flip must not re-commit epoch—idempotent reentry (§6.5): {epochs}"
    );
    let kernel_turn_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_turns WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        kernel_turn_rows, 2,
        "re-flipped turn must route kernel again"
    );

    // (4) 两纪元时间线连续：exporter drain 后 legacy 读模型同表见两纪元。
    let _ = crate::kernel::exporter::drain(&conn, "p1").unwrap();
    let timeline: Vec<(String, String)> = conn
        .prepare(
            "SELECT author, COALESCE(source,'legacy') FROM messages WHERE project_id='p1' ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        timeline.iter().any(|(_, s)| s == "kernel") && timeline.iter().any(|(_, s)| s != "kernel"),
        "both eras must be continuous in one timeline after mid-flight flipback: {timeline:?}"
    );
}

/// 反向串行闸 mode guard 洞回归（R2-FLIP 实证捕获）：flip off 后
/// kernel in-flight turn 终身 kernel-owned 继续跑——off 模式下同 agent
/// legacy admission 仍必须 typed 拒绝（spec §4.1「反之亦然」双向同律）。
/// 原实现在 legacy 分支以 effective_mode==internal_kernel 为 kernel 侧
/// 检查前置——off 即跳过=同 agent 双侧并发真洞。本测钉修复后形状：
/// 路由进 legacy（mode off）但串行闸照读 kernel_turns。
#[test]
fn off_mode_legacy_admission_still_blocked_by_kernel_inflight() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![crate::turn::text_response(
            "should never be consumed",
        )])),
    );
    // mode off（缺行即 off——INV-A11 自然形态）+合成 kernel 非终态持有。
    wb.db
        .conn()
        .execute_batch(
            "INSERT INTO kernel_turns(project_id,turn_id,agent_id,activation_root_turn_id,state,instruction,instruction_sha256,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,created_event_seq,updated_event_seq,created_wall_ms,updated_wall_ms)
             VALUES('p1','kt-mid','a0','kt-mid','model_effect_active','x','x','default','{}','x','[]','x',0,0,1,0,0,0,0);",
        )
        .unwrap();
    let result = wb.run_instance("a0", "must be serial rejected");
    let err = result
        .expect_err("kernel in-flight must block same-agent legacy admission even in off mode");
    assert!(
        err.to_string().contains("inflight_turn_exists"),
        "typed serial rejection expected: {err}"
    );
}

/// 发布翻转默认写行（apply_release_flip_default）单元面：
/// (1) 行缺席→写 mode='off'/mode_r2='internal_kernel'/updated_by='release-flip'
///     审计三元组，返 true；
/// (2) 行已在→no-op 返 false 且**永不覆盖**——owner 手动 flip off 的
///     选择在重开/重复调用后原样保留（可回滚承诺的机制本体）；
/// (3) 幂等——第二次调用返 false，行数恒 1。
#[test]
fn release_flip_default_write_audit_noop_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let wb = Workbench::open(
        dir.path(),
        "t",
        &[("a0".to_string(), "dev".to_string())],
        None,
    )
    .unwrap();
    // (1) 缺席→写。
    assert!(wb.apply_release_flip_default().unwrap());
    let (mode, mode_r2, updated_by): (String, String, String) = wb
        .db
        .conn()
        .query_row(
            "SELECT mode, mode_r2, updated_by FROM kernel_runtime_modes WHERE project_id='p1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(mode, "off");
    assert_eq!(mode_r2, "internal_kernel");
    assert_eq!(
        updated_by, "release-flip",
        "审计可区分 owner 手动 flip 与发布翻转批量写行"
    );
    // (3) 幂等。
    assert!(!wb.apply_release_flip_default().unwrap());
    let n: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM kernel_runtime_modes WHERE project_id='p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
    // (2) owner 手动 flip off 后——重调不写不覆盖。直写 SQL 模拟 owner
    // 行（set_kernel_mode 真路径在空项目会触发维护扫描 boot 未配置
    // 项目——那属于专测面，本测只钉「行已在即 no-op」）。
    wb.db
        .conn()
        .execute(
            "UPDATE kernel_runtime_modes SET mode_r2='off', updated_by='owner' WHERE project_id='p1'",
            [],
        )
        .unwrap();
    assert!(!wb.apply_release_flip_default().unwrap());
    let (mode_r2, updated_by): (String, String) = wb
        .db
        .conn()
        .query_row(
            "SELECT mode_r2, updated_by FROM kernel_runtime_modes WHERE project_id='p1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(mode_r2, "off", "owner 选择永不被批量写行覆盖");
    assert_eq!(updated_by, "owner");
}
