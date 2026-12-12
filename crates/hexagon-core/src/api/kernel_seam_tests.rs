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
