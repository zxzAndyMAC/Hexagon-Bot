//! pure command decision（R1-SPEC §3.5）——内核正确性的最大成本中心。
//!
//! 合同（spec 原文）：
//! - 相同 snapshot + 相同 command bytes => 相同 DecisionBatch；
//! - 不读文件、不读网络、不读环境变量、不调用 provider/tool、不取当前时间、
//!   不生成随机数；
//! - 所有 id 由 canonical digest deterministic derivation；
//! - 错误是 typed outcome，不用字符串匹配驱动控制流。
//!
//! 本模块因此没有任何 `std::time`/`std::fs`/`rand` 引用——若未来跑通需要
//! 它们，说明边界错，停止重设而不是开洞（spec §9 P1 停止点原文）。

use super::cmd::{CommandEnvelope, ReceiptStatus};
use super::schema::DeciderSnapshot;
use serde_json::{json, Value};

/// batch 内事件：seq 由 SQLite AUTOINCREMENT 在事务内分配，decider 只按
/// ordinal 引用（writer 落库时解析 ordinal → 真实 seq）。
#[derive(Debug, Clone)]
pub struct NewEvent {
    pub kind: String,
    pub turn_id: Option<String>,
    pub payload: Value,
}

/// projection/outbox 变更。`event_ordinal` 字段引用本 batch 内事件序号——
/// decider 不知道 AUTOINCREMENT 结果，writer 同事务内解析（spec §3.2 步骤 5：
/// 同一事务写 events 与 projections，atomicity 由 SQLite commit 保证）。
#[derive(Debug, Clone)]
pub enum Mutation {
    UpsertRuntimeMode {
        mode: String,
        updated_by: String,
        updated_wall_ms: i64,
        epoch_event_ordinal: usize,
    },
    InsertTurn {
        turn_id: String,
        agent_id: String,
        activation_root_turn_id: String,
        state: String,
        instruction: String,
        instruction_sha256: String,
        model_slot: String,
        resolution_json: Value,
        resolution_sha256: String,
        initial_tools_json: Value,
        initial_tools_sha256: String,
        continuation_index: i64,
        round: i64,
        next_message_seq: i64,
        created_event_ordinal: usize,
        updated_event_ordinal: usize,
        created_wall_ms: i64,
        updated_wall_ms: i64,
    },
    UpdateTurnState {
        turn_id: String,
        state: String,
        terminal_outcome: Option<String>,
        terminal_reason: Option<String>,
        continuation_index: i64,
        round: i64,
        next_message_seq: i64,
        active_batch_id: Option<String>,
        updated_event_ordinal: usize,
        updated_wall_ms: i64,
    },
    InsertMessage {
        turn_id: String,
        seq: i64,
        role: String,
        content_json: Value,
        content_sha256: String,
        origin_event_ordinal: usize,
        wall_ms: i64,
    },
    InsertEffect {
        effect_id: String,
        kind: String,
        turn_id: Option<String>,
        batch_id: Option<String>,
        batch_ordinal: Option<i64>,
        tool_call_id: Option<String>,
        state: String,
        input_json: Value,
        input_sha256: String,
        resolution_json: Value,
        resolution_sha256: String,
        idempotency_key: String,
        current_attempt_no: i64,
        created_event_ordinal: usize,
        updated_event_ordinal: usize,
        created_wall_ms: i64,
        updated_wall_ms: i64,
    },
    UpdateEffect {
        effect_id: String,
        state: String,
        current_attempt_no: i64,
        outcome_json: Option<Value>,
        terminal_error_code: Option<String>,
        updated_event_ordinal: usize,
        updated_wall_ms: i64,
    },
    InsertAttempt {
        attempt_id: String,
        effect_id: String,
        attempt_no: i64,
        retry_class: String,
        worker_id: String,
        lease_incarnation: String,
        lease_token_sha256: String,
        leased_wall_ms: i64,
        lease_duration_ms: i64,
        lease_expires_wall_ms: i64,
        state: String,
        created_event_ordinal: usize,
        updated_event_ordinal: usize,
    },
    UpdateAttempt {
        attempt_id: String,
        state: String,
        started_wall_ms: Option<i64>,
        completed_wall_ms: Option<i64>,
        updated_event_ordinal: usize,
    },
    /// heartbeat 是 projection 更新规则的唯一显式例外（spec §4.5）：无 domain
    /// event，审计来源是 append-only command receipt；updated_event_seq 保持
    /// 上一个 domain event 不变——所以本 mutation 不带 event ordinal。
    UpdateAttemptHeartbeat {
        attempt_id: String,
        heartbeat_seq: i64,
        last_heartbeat_wall_ms: i64,
        lease_expires_wall_ms: i64,
    },
    InsertUsageEntry {
        usage_entry_id: String,
        turn_id: String,
        effect_id: String,
        attempt_id: String,
        state: String,
        reserved_mc: Option<i64>,
        estimated_prompt_tokens: Option<i64>,
        output_limit: Option<i64>,
        actual_model: Option<String>,
        prompt_known: bool,
        completion_known: bool,
        prompt_tokens: Option<i64>,
        completion_tokens: Option<i64>,
        cost_known: bool,
        cost_millicents: Option<i64>,
        price_basis: Option<String>,
        evidence_json: Value,
        created_event_ordinal: usize,
        updated_event_ordinal: usize,
        created_wall_ms: i64,
        updated_wall_ms: i64,
    },
    UpdateUsageEntry {
        usage_entry_id: String,
        state: String,
        actual_model: Option<String>,
        prompt_known: bool,
        completion_known: bool,
        prompt_tokens: Option<i64>,
        completion_tokens: Option<i64>,
        cost_known: bool,
        cost_millicents: Option<i64>,
        evidence_json: Value,
        updated_event_ordinal: usize,
        updated_wall_ms: i64,
    },
    InsertCheckpoint {
        turn_id: String,
        effect_id: String,
        attempt_id: String,
        checkpoint_seq: i64,
        kind: String,
        content_json: Value,
        content_sha256: String,
        byte_len: i64,
        origin_event_ordinal: usize,
        wall_ms: i64,
    },
}

#[derive(Debug)]
pub struct DecisionBatch {
    pub receipt_status: ReceiptStatus,
    pub receipt_error_code: Option<String>,
    pub events: Vec<NewEvent>,
    pub mutations: Vec<Mutation>,
    /// exact duplicate 不写 command row（command_id 相同撞 PK）——返回原
    /// receipt 即完整幂等语义（spec §4.3）。
    pub write_command_row: bool,
    /// exact duplicate 回显的原 receipt。
    pub echoed_receipt: Option<(String, Option<String>)>,
}

impl DecisionBatch {
    fn accepted(events: Vec<NewEvent>, mutations: Vec<Mutation>) -> Self {
        Self {
            receipt_status: ReceiptStatus::Accepted,
            receipt_error_code: None,
            events,
            mutations,
            write_command_row: true,
            echoed_receipt: None,
        }
    }

    fn rejected(code: &str) -> Self {
        Self {
            receipt_status: ReceiptStatus::Rejected,
            receipt_error_code: Some(code.into()),
            events: Vec::new(),
            mutations: Vec::new(),
            write_command_row: true,
            echoed_receipt: None,
        }
    }

    fn echo(status: &str, error_code: Option<String>) -> Self {
        Self {
            receipt_status: if status == "accepted" {
                ReceiptStatus::Accepted
            } else {
                ReceiptStatus::Rejected
            },
            receipt_error_code: error_code.clone(),
            events: Vec::new(),
            mutations: Vec::new(),
            write_command_row: false,
            echoed_receipt: Some((status.into(), error_code)),
        }
    }
}

/// spec §4.3 幂等精确语义：相同 (kind,key,payload) 回显原 receipt；相同 key
/// 不同 payload 且存在 accepted winner → idempotency_payload_conflict；
/// 只有 rejected receipts 则不占 logical key，新 payload 可受理。
/// 返回 Some(echo/conflict batch) = 幂等短路；None = 继续决策。
fn idempotency_precheck(
    snap: &DeciderSnapshot,
    cmd: &CommandEnvelope,
    payload_sha: &str,
) -> Option<DecisionBatch> {
    let rows = snap
        .commands
        .get(&(cmd.kind.clone(), cmd.idempotency_key.clone()))?;
    if let Some(same) = rows.iter().find(|r| r.payload_sha256 == payload_sha) {
        return Some(DecisionBatch::echo(
            &same.receipt_status,
            same.receipt_error_code.clone(),
        ));
    }
    if rows.iter().any(|r| r.receipt_status == "accepted") {
        return Some(DecisionBatch::rejected("idempotency_payload_conflict"));
    }
    None
}

// ---------- 纯派生 helper ----------

pub fn turn_id_of(project_id: &str, submit_key: &str) -> String {
    crate::kernel::canon::kernel_id("ktr_", &[json!(project_id), json!(submit_key)], 32)
}

/// model effect logical identity（spec §4.3 固定 canonical 形状）。
pub fn model_logical_identity(turn_id: &str, continuation_index: i64, round: i64) -> Value {
    json!({
        "kind": "model_request",
        "turn_id": turn_id,
        "continuation_index": continuation_index,
        "round_in_continuation": round,
    })
}

pub fn effect_id_of(project_id: &str, turn_id: &str, logical_identity_json: &Value) -> String {
    let identity = crate::kernel::canon::canonical_string(logical_identity_json)
        .expect("identity atoms canonical");
    crate::kernel::canon::kernel_id(
        "ke_",
        &[json!(project_id), json!(turn_id), json!(identity)],
        32,
    )
}

pub fn attempt_id_of(project_id: &str, effect_id: &str, attempt_no: i64) -> String {
    crate::kernel::canon::kernel_id(
        "ka_",
        &[json!(project_id), json!(effect_id), json!(attempt_no)],
        32,
    )
}

pub fn usage_entry_id_of(project_id: &str, effect_id: &str, attempt_id: &str) -> String {
    crate::kernel::canon::kernel_id(
        "kus_",
        &[json!(project_id), json!(effect_id), json!(attempt_id)],
        32,
    )
}

/// effect idempotency key（spec §4.3）：`kidem:` + sha256(project_id, kind,
/// logical_identity_json, input_sha256, resolution_sha256) 前 48 hex。
pub fn effect_idem_key(
    project_id: &str,
    kind: &str,
    logical_identity_json: &Value,
    input_sha256: &str,
    resolution_sha256: &str,
) -> String {
    let identity = crate::kernel::canon::canonical_string(logical_identity_json)
        .expect("identity atoms canonical");
    format!(
        "kidem:{}",
        &crate::kernel::canon::kernel_digest(&[
            json!(project_id),
            json!(kind),
            json!(identity),
            json!(input_sha256),
            json!(resolution_sha256),
        ])[..48]
    )
}

/// dynamic tail 形状校验+剥离（spec §3.3）：末位 user 必须 parse 为含
/// `env.unix_time` 的 JSON object。返回剥离后的 env object（unix_time 冻结前
/// 原始形状——materialization 时每 attempt 重派生 unix_time，spec §3.3）。
/// 不能 parse 或形状不符 = 不是 dynamic tail，不得按此豁免（spec §5.3.7）。
pub fn strip_dynamic_tail(text: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(text).ok()?;
    let env = v.get("env")?.as_object()?;
    env.get("unix_time")?.as_u64()?;
    env.get("round")?.as_u64()?;
    env.get("max_rounds")?.as_u64()?;
    // R1 fixture：repository_evidence/evidence_contract 必须缺席（spec §3.3）。
    if v.get("repository_evidence").is_some() || v.get("evidence_contract").is_some() {
        return None;
    }
    Some(Value::Object(env.clone()))
}

/// per-attempt materialization（spec §3.3）：frozen env shape + 该 attempt
/// lease commit 的 materialize_wall_ms 派生 unix_time=floor(ms/1000)；round
/// 随 continuation 重置。输出形状与 legacy `with_dynamic_tail` 逐字节同构
/// （serde_json compact serialization，key 序由 canon 同规则保证）——
/// R1 只在 fixture 稳定宿主下主张 parity（spec §3.3 末段）。
pub fn materialize_tail_text(
    frozen_env: &Value,
    round: i64,
    max_rounds: i64,
    materialize_wall_ms: i64,
) -> String {
    let mut env = frozen_env.as_object().cloned().unwrap_or_default();
    env.insert(
        "unix_time".into(),
        json!(materialize_wall_ms.div_euclid(1000)),
    );
    env.insert("round".into(), json!(round));
    env.insert("max_rounds".into(), json!(max_rounds));
    // legacy tail 形状是 {"env": {...}} compact 序列化（turn/prompt.rs
    // with_dynamic_tail 的 tail.to_string()）。key 序两边同为 byte order。
    serde_json::to_string(&json!({ "env": Value::Object(env) })).expect("tail atoms serialize")
}

// ---------- decide 主入口 ----------

pub fn decide(snap: &DeciderSnapshot, project_id: &str, cmd: &CommandEnvelope) -> DecisionBatch {
    let payload_sha = cmd.payload_sha256();
    if let Some(batch) = idempotency_precheck(snap, cmd, &payload_sha) {
        return batch;
    }
    match cmd.kind.as_str() {
        super::CMD_CONFIGURE_KERNEL => decide_configure(snap, project_id, cmd),
        super::CMD_SUBMIT_TURN => decide_submit_turn(snap, project_id, cmd),
        super::CMD_LEASE_EFFECT => decide_lease(snap, project_id, cmd),
        super::CMD_MARK_EFFECT_STARTED => decide_mark_started(snap, project_id, cmd),
        super::CMD_HEARTBEAT_EFFECT => decide_heartbeat(snap, project_id, cmd),
        super::CMD_COMPLETE_EFFECT => decide_complete(snap, project_id, cmd),
        // P2/P4 面：typed 拒绝是 fail-closed 正确形态，不是缺实现。
        super::CMD_RESOLVE_PERMISSION | super::CMD_SCAN_RECOVERY | super::CMD_RESOLVE_RECOVERY => {
            DecisionBatch::rejected("unsupported_in_r1_p1")
        }
        _ => DecisionBatch::rejected("unknown_command_kind"),
    }
}

fn str_field(payload: &Value, key: &str) -> Option<String> {
    payload[key].as_str().map(str::to_string)
}

fn decide_configure(
    _snap: &DeciderSnapshot,
    _project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(mode) = str_field(&cmd.payload, "mode") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    if mode != "off" && mode != "shadow_fixture" {
        return DecisionBatch::rejected("unsupported_mode");
    }
    if mode == "shadow_fixture" {
        // spec §2.5：decider 只对 snapshot 与 payload 做纯验证——evidence
        // 缺失或 digest 不符就 rejected，不得降级猜。seed/tail sha 是 spec
        // 全局常量，pure comparison 合法。
        let ev = &cmd.payload["evidence"];
        let need = |key: &str| -> bool { !ev[key].is_null() };
        for key in [
            "seed_sha256",
            "tail_sha256",
            "write_target_absent",
            "script_sha256",
            "tools_sha256",
            "plan_first",
            "approval_mode",
            "static_config_sha256",
        ] {
            if !need(key) {
                return DecisionBatch::rejected("precondition_failed");
            }
        }
        if ev["seed_sha256"].as_str() != Some(crate::kernel::SEED_SHA256)
            || ev["tail_sha256"].as_str() != Some(crate::kernel::TAIL_SHA256)
            || ev["write_target_absent"].as_bool() != Some(true)
            || ev["plan_first"].as_bool() != Some(false)
            || ev["approval_mode"].as_str() != Some("restricted")
        {
            return DecisionBatch::rejected("precondition_failed");
        }
    }
    let event = NewEvent {
        kind: super::EV_KERNEL_CONFIGURED.into(),
        turn_id: None,
        payload: json!({
            "mode": mode,
            "evidence": cmd.payload["evidence"].clone(),
        }),
    };
    DecisionBatch::accepted(
        vec![event],
        vec![Mutation::UpsertRuntimeMode {
            mode,
            updated_by: cmd.actor_id.clone(),
            updated_wall_ms: cmd.received_wall_ms,
            epoch_event_ordinal: 0,
        }],
    )
}

// ---------- SubmitTurn ----------

/// spec §3.6 step 0：admission transaction 同时写 turn_admitted、resolution、
/// initial message facts **与初始 model intent**——四者同一 SQLite commit。
fn decide_submit_turn(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    if snap.runtime_mode.as_deref() != Some("shadow_fixture") {
        return DecisionBatch::rejected("precondition_failed");
    }
    let Some(agent_id) = str_field(&cmd.payload, "agent_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(instruction) = str_field(&cmd.payload, "instruction") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let initial_request = &cmd.payload["initial_request"];
    let messages = match initial_request["messages"].as_array() {
        Some(m) => m,
        None => return DecisionBatch::rejected("unsupported_content"),
    };
    // ingress snapshot 边界（spec §3.3）：shape exactly [system, user,
    // dynamic-tail user]；steering/reminder/planning/hook/attachment/extra
    // history 出现即 unsupported。
    if messages.len() != 3
        || messages[0]["role"].as_str() != Some("system")
        || messages[1]["role"].as_str() != Some("user")
        || messages[2]["role"].as_str() != Some("user")
    {
        return DecisionBatch::rejected("unsupported_content");
    }
    let tail_text = messages[2]["content"].as_array().and_then(|blocks| {
        if blocks.len() == 1 && blocks[0]["type"].as_str() == Some("text") {
            blocks[0]["text"].as_str()
        } else {
            None
        }
    });
    let frozen_env = match tail_text.and_then(strip_dynamic_tail) {
        Some(env) => env,
        None => return DecisionBatch::rejected("unsupported_content"),
    };
    // round 必须 0 起步、max_rounds 固定 fixture 词表（spec §2.1）。
    if frozen_env["round"].as_i64() != Some(0)
        || frozen_env["max_rounds"].as_i64() != Some(crate::kernel::MAX_TOOL_ROUNDS)
    {
        return DecisionBatch::rejected("unsupported_content");
    }
    // 内容面窄化（spec §2.2）：opaque native/thinking/image/citation block 出局。
    for msg in &messages[..2] {
        let Some(blocks) = msg["content"].as_array() else {
            return DecisionBatch::rejected("unsupported_content");
        };
        for block in blocks {
            if block["type"].as_str() != Some("text") {
                return DecisionBatch::rejected("unsupported_content");
            }
            if block.get("citations").is_some_and(|c| !c.is_null()) {
                return DecisionBatch::rejected("unsupported_content");
            }
        }
    }
    let model_slot = initial_request["model_slot"]
        .as_str()
        .unwrap_or("default")
        .to_string();
    let tools = initial_request["tools"].clone();
    let turn_id = turn_id_of(project_id, &cmd.idempotency_key);
    if snap.turns.contains_key(&turn_id) {
        // 幂等 precheck 已按 command key 覆盖 exact duplicate；turn 撞 id
        // 只可能是同 client_reference 不同 payload 的残留——typed 拒绝。
        return DecisionBatch::rejected("duplicate");
    }
    let instruction_sha = crate::kernel::canon::sha256_hex(instruction.as_bytes());
    let tools_sha = crate::kernel::canon::digest_canon(&tools).unwrap_or_default();
    // turn resolution freeze（spec §3.7）：之后所有 effect 用 frozen
    // resolution，不随项目配置漂移。binding_resolution_id 初始为空。
    let resolution = json!({
        "agent_id": agent_id,
        "model_slot": model_slot,
        "approval_mode": "restricted",
        "provider_kind": "scripted",
        "search_route": initial_request.get("search_route").cloned().unwrap_or(Value::Null),
        "owned_globs": Value::Array(vec![]),
        "usage_mode": "no_cap_no_prices",
        "frozen_env": frozen_env,
        "binding_resolution_id": Value::Null,
    });
    let resolution_sha =
        crate::kernel::canon::digest_canon(&resolution).expect("resolution canonical");

    let logical_identity = model_logical_identity(&turn_id, 0, 0);
    let effect_input = json!({
        "kind": "model_request",
        "continuation_index": 0,
        "round_in_continuation": 0,
        "messages_through_seq": 1,
        "max_rounds": crate::kernel::MAX_TOOL_ROUNDS,
    });
    let input_sha = crate::kernel::canon::digest_canon(&effect_input).expect("input canonical");
    let effect_resolution = json!({
        "model_slot": model_slot,
        "tools_sha256": tools_sha,
        "resolution_sha256": resolution_sha,
    });
    let effect_resolution_sha =
        crate::kernel::canon::digest_canon(&effect_resolution).expect("canonical");
    let effect_id = effect_id_of(project_id, &turn_id, &logical_identity);
    let idem_key = effect_idem_key(
        project_id,
        "model_request",
        &logical_identity,
        &input_sha,
        &effect_resolution_sha,
    );

    let wall = cmd.received_wall_ms;
    let events = vec![
        NewEvent {
            kind: super::EV_TURN_ADMITTED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "turn_id": turn_id,
                "agent_id": agent_id,
                "instruction_sha256": instruction_sha,
                "model_slot": model_slot,
            }),
        },
        NewEvent {
            kind: super::EV_EFFECT_INTENT_COMMITTED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "effect_id": effect_id,
                "kind": "model_request",
                "continuation_index": 0,
                "round_in_continuation": 0,
            }),
        },
    ];
    let base0 = json!({
        "role": "system",
        "content": messages[0]["content"].clone(),
    });
    let base1 = json!({
        "role": "user",
        "content": messages[1]["content"].clone(),
    });
    let mutations = vec![
        Mutation::InsertTurn {
            turn_id: turn_id.clone(),
            agent_id: agent_id.clone(),
            activation_root_turn_id: turn_id.clone(),
            state: "model_effect_active".into(),
            instruction: instruction.clone(),
            instruction_sha256: instruction_sha,
            model_slot,
            resolution_json: resolution,
            resolution_sha256: resolution_sha,
            initial_tools_json: tools,
            initial_tools_sha256: tools_sha,
            continuation_index: 0,
            round: 0,
            next_message_seq: 2,
            created_event_ordinal: 0,
            updated_event_ordinal: 0,
            created_wall_ms: wall,
            updated_wall_ms: wall,
        },
        Mutation::InsertMessage {
            turn_id: turn_id.clone(),
            seq: 0,
            role: "system".into(),
            content_sha256: crate::kernel::canon::digest_canon(&messages[0]["content"])
                .expect("content canonical"),
            content_json: messages[0]["content"].clone(),
            origin_event_ordinal: 0,
            wall_ms: wall,
        },
        Mutation::InsertMessage {
            turn_id: turn_id.clone(),
            seq: 1,
            role: "user".into(),
            content_sha256: crate::kernel::canon::digest_canon(&messages[1]["content"])
                .expect("content canonical"),
            content_json: messages[1]["content"].clone(),
            origin_event_ordinal: 0,
            wall_ms: wall,
        },
        Mutation::InsertEffect {
            effect_id: effect_id.clone(),
            kind: "model_request".into(),
            turn_id: Some(turn_id.clone()),
            batch_id: None,
            batch_ordinal: None,
            tool_call_id: None,
            state: "pending".into(),
            input_json: effect_input,
            input_sha256: input_sha,
            resolution_json: effect_resolution,
            resolution_sha256: effect_resolution_sha,
            idempotency_key: idem_key,
            current_attempt_no: 0,
            created_event_ordinal: 1,
            updated_event_ordinal: 1,
            created_wall_ms: wall,
            updated_wall_ms: wall,
        },
    ];
    let _ = (base0, base1);
    DecisionBatch::accepted(events, mutations)
}

// ---------- LeaseEffect ----------

fn decide_lease(snap: &DeciderSnapshot, project_id: &str, cmd: &CommandEnvelope) -> DecisionBatch {
    let Some(effect_id) = str_field(&cmd.payload, "effect_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(worker_id) = str_field(&cmd.payload, "worker_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(lease_token_sha256) = str_field(&cmd.payload, "lease_token_sha256") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let lease_duration_ms = cmd.payload["lease_duration_ms"].as_i64().unwrap_or(0);
    if lease_duration_ms <= 0 {
        return DecisionBatch::rejected("malformed_payload");
    }
    let Some(effect) = snap.effects.get(&effect_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    match effect.state.as_str() {
        "pending" => {}
        "succeeded" | "failed" | "denied" | "abandoned" | "retired" | "cancelled" => {
            return DecisionBatch::rejected("terminal_effect")
        }
        _ => return DecisionBatch::rejected("stale_effect"),
    }
    // permission block（spec §3.6 步骤 2/INV-A1）：无 durable effect_authorized
    // 不得 lease。permission_wait 状态本身已是结构性拦截；此处双保险。
    if effect.state == "permission_wait" {
        return DecisionBatch::rejected("permission_unresolved");
    }
    let attempt_no = effect.current_attempt_no + 1;
    if cmd.payload["attempt_no"].as_i64() != Some(attempt_no) {
        return DecisionBatch::rejected("stale_effect");
    }
    // turn 终态不得再 lease 任何 effect（spec §3.4 terminal 行）。
    if let Some(tid) = &effect.turn_id {
        if let Some(turn) = snap.turns.get(tid) {
            if turn.state == "terminal" {
                return DecisionBatch::rejected("terminal_effect");
            }
        }
    }
    let attempt_id = attempt_id_of(project_id, &effect_id, attempt_no);
    let wall = cmd.received_wall_ms;
    let events = vec![NewEvent {
        kind: super::EV_EFFECT_LEASE_COMMITTED.into(),
        turn_id: effect.turn_id.clone(),
        payload: json!({
            "effect_id": effect_id,
            "attempt_id": attempt_id,
            "attempt_no": attempt_no,
            // materialize_wall_ms（spec §3.3）：lease transaction deterministic
            // 盖章并持久化——崩溃重放同一 attempt 不得重新观察时间/环境。
            "materialize_wall_ms": wall,
        }),
    }];
    let mut mutations = vec![
        Mutation::InsertAttempt {
            attempt_id: attempt_id.clone(),
            effect_id: effect_id.clone(),
            attempt_no,
            retry_class: "initial".into(),
            worker_id,
            lease_incarnation: cmd.process_incarnation.clone(),
            lease_token_sha256,
            leased_wall_ms: wall,
            lease_duration_ms,
            lease_expires_wall_ms: wall + lease_duration_ms,
            state: "leased".into(),
            created_event_ordinal: 0,
            updated_event_ordinal: 0,
        },
        Mutation::UpdateEffect {
            effect_id: effect_id.clone(),
            state: "leased".into(),
            current_attempt_no: attempt_no,
            outcome_json: None,
            terminal_error_code: None,
            updated_event_ordinal: 0,
            updated_wall_ms: wall,
        },
    ];
    // spec §3.9：model effect 的 usage reservation 与 attempt 同事务创建；
    // cost unknown 时 cost_millicents=NULL 绝不写 0；estimated_prompt_tokens
    // 允许 NULL 不得编造成 0。tool effect 不创建 usage row。
    let mut events = events;
    if effect.kind == "model_request" {
        let turn_id = effect.turn_id.clone().unwrap_or_default();
        let usage_entry_id = usage_entry_id_of(project_id, &effect_id, &attempt_id);
        events.push(NewEvent {
            kind: super::EV_USAGE_RESERVED.into(),
            turn_id: effect.turn_id.clone(),
            payload: json!({
                "usage_entry_id": usage_entry_id,
                "effect_id": effect_id,
                "attempt_id": attempt_id,
            }),
        });
        let usage_ordinal = events.len() - 1;
        mutations.push(Mutation::InsertUsageEntry {
            usage_entry_id,
            turn_id,
            effect_id: effect_id.clone(),
            attempt_id: attempt_id.clone(),
            state: "reserved".into(),
            reserved_mc: None,
            estimated_prompt_tokens: None,
            output_limit: None,
            actual_model: None,
            prompt_known: false,
            completion_known: false,
            prompt_tokens: None,
            completion_tokens: None,
            cost_known: false,
            cost_millicents: None,
            price_basis: None,
            evidence_json: json!({"reservation": "lease_transaction"}),
            created_event_ordinal: usage_ordinal,
            updated_event_ordinal: usage_ordinal,
            created_wall_ms: wall,
            updated_wall_ms: wall,
        });
    }
    DecisionBatch::accepted(events, mutations)
}

// ---------- MarkEffectStarted ----------

fn decide_mark_started(
    snap: &DeciderSnapshot,
    _project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(effect_id) = str_field(&cmd.payload, "effect_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(attempt_id) = str_field(&cmd.payload, "attempt_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(lease_token_sha256) = str_field(&cmd.payload, "lease_token_sha256") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(attempt) = snap.attempts.get(&attempt_id) else {
        return DecisionBatch::rejected("missing_lease");
    };
    if attempt.effect_id != effect_id {
        return DecisionBatch::rejected("stale_attempt");
    }
    // start witness 只在 lease generation 匹配时生效（spec §3.6）：token 或
    // incarnation 不符 = typed loser。
    if attempt.lease_token_sha256 != lease_token_sha256
        || attempt.lease_incarnation != cmd.process_incarnation
    {
        return DecisionBatch::rejected("stale_attempt");
    }
    match attempt.state.as_str() {
        "leased" => {}
        "started" => return DecisionBatch::rejected("already_started"),
        _ => return DecisionBatch::rejected("stale_attempt"),
    }
    let Some(effect) = snap.effects.get(&effect_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    if effect.state != "leased" {
        return DecisionBatch::rejected("stale_effect");
    }
    let wall = cmd.received_wall_ms;
    let events = vec![NewEvent {
        kind: super::EV_EFFECT_STARTED.into(),
        turn_id: effect.turn_id.clone(),
        payload: json!({
            "effect_id": effect_id,
            "attempt_id": attempt_id,
        }),
    }];
    DecisionBatch::accepted(
        events,
        vec![
            Mutation::UpdateAttempt {
                attempt_id: attempt_id.clone(),
                state: "started".into(),
                started_wall_ms: Some(wall),
                completed_wall_ms: None,
                updated_event_ordinal: 0,
            },
            Mutation::UpdateEffect {
                effect_id: effect_id.clone(),
                state: "running".into(),
                current_attempt_no: attempt.attempt_no,
                outcome_json: None,
                terminal_error_code: None,
                updated_event_ordinal: 0,
                updated_wall_ms: wall,
            },
        ],
    )
}

// ---------- HeartbeatEffect ----------

fn decide_heartbeat(
    snap: &DeciderSnapshot,
    _project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(effect_id) = str_field(&cmd.payload, "effect_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(attempt_id) = str_field(&cmd.payload, "attempt_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(lease_token_sha256) = str_field(&cmd.payload, "lease_token_sha256") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let seq = cmd.payload["heartbeat_seq"].as_i64().unwrap_or(0);
    let Some(attempt) = snap.attempts.get(&attempt_id) else {
        return DecisionBatch::rejected("stale_attempt");
    };
    if attempt.effect_id != effect_id
        || attempt.lease_token_sha256 != lease_token_sha256
        || attempt.lease_incarnation != cmd.process_incarnation
    {
        return DecisionBatch::rejected("stale_attempt");
    }
    if attempt.state != "started" && attempt.state != "leased" {
        return DecisionBatch::rejected("expired_lease");
    }
    // spec §3.6：seq 从 1 开始按 attempt 严格 +1；gap/reorder 是 typed
    // rejection；重复同 seq 已被幂等 precheck 短路（同 key 同 payload）。
    if seq != attempt.heartbeat_seq + 1 {
        return DecisionBatch::rejected("heartbeat_gap");
    }
    // spec §3.6：延展为 max(existing, received + lease_duration)。heartbeat
    // 永不授权、永不完成、永不清除 outcome_unknown——无 events。
    let new_expiry = attempt
        .lease_expires_wall_ms
        .max(cmd.received_wall_ms + attempt.lease_duration_ms);
    DecisionBatch::accepted(
        Vec::new(),
        vec![Mutation::UpdateAttemptHeartbeat {
            attempt_id,
            heartbeat_seq: seq,
            last_heartbeat_wall_ms: cmd.received_wall_ms,
            lease_expires_wall_ms: new_expiry,
        }],
    )
}

// ---------- CompleteEffect ----------

fn decide_complete(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(effect_id) = str_field(&cmd.payload, "effect_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(attempt_id) = str_field(&cmd.payload, "attempt_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(lease_token_sha256) = str_field(&cmd.payload, "lease_token_sha256") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(attempt) = snap.attempts.get(&attempt_id) else {
        return DecisionBatch::rejected("stale_attempt");
    };
    if attempt.effect_id != effect_id
        || attempt.lease_token_sha256 != lease_token_sha256
        || attempt.lease_incarnation != cmd.process_incarnation
    {
        return DecisionBatch::rejected("stale_attempt");
    }
    match attempt.state.as_str() {
        "started" => {}
        "completed" => return DecisionBatch::rejected("duplicate_completion"),
        _ => return DecisionBatch::rejected("stale_attempt"),
    }
    let Some(effect) = snap.effects.get(&effect_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    if effect.state != "running" {
        // completion loser 不得静默丢弃（spec §3.6）：typed rejection 即
        // explicit rejected receipt；effect_completion_rejected fact 的
        // 显式事件面在 P4 stale-completion 矩阵补全。
        return DecisionBatch::rejected("stale_effect");
    }
    let observation = &cmd.payload["observation"];
    if observation.is_null() || !observation.is_object() {
        return DecisionBatch::rejected("malformed_observation");
    }
    if effect.kind == "model_request" {
        decide_complete_model(snap, project_id, cmd, effect, attempt, observation)
    } else {
        // tool completion 属 P2 面；P1 typed 拒绝。
        DecisionBatch::rejected("unsupported_in_r1_p1")
    }
}

/// model completion winner（spec §3.6 步骤 6）：先把 assistant output 追加为
/// base message fact；final text 的 terminal transaction 同样如此。
fn decide_complete_model(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
    effect: &super::schema::EffectRow,
    attempt: &super::schema::AttemptRow,
    observation: &Value,
) -> DecisionBatch {
    let wall = cmd.received_wall_ms;
    let turn_id = effect.turn_id.clone().unwrap_or_default();
    let Some(turn) = snap.turns.get(&turn_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    let status = observation["status"].as_str().unwrap_or("");
    let usage = &observation["usage"];
    let prompt_known = usage["prompt_reported"].as_bool().unwrap_or(false);
    let completion_known = usage["completion_reported"].as_bool().unwrap_or(false);
    let prompt_tokens = if prompt_known {
        usage["prompt_tokens"].as_i64()
    } else {
        None
    };
    let completion_tokens = if completion_known {
        usage["completion_tokens"].as_i64()
    } else {
        None
    };
    let usage_entry_id = usage_entry_id_of(project_id, &effect.effect_id, &attempt.attempt_id);

    if status != "ok" {
        // provider error（含 interrupted）：R1 窄语义——error-with-usage 照常
        // settle；turn terminal failed。outcome_unknown 的恢复分类属 P4；
        // worker observation 只报告观察事实，decider 决定分类（spec §3.6）。
        let error_class = observation["error_class"].as_str().unwrap_or("unknown");
        let events = vec![
            NewEvent {
                kind: super::EV_MODEL_OUTPUT_OBSERVED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": "error",
                    "error_class": error_class,
                }),
            },
            NewEvent {
                kind: super::EV_USAGE_SETTLED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "usage_entry_id": usage_entry_id,
                    "prompt_known": prompt_known,
                    "completion_known": completion_known,
                }),
            },
            NewEvent {
                kind: super::EV_EFFECT_FINISHED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": "failed",
                }),
            },
            NewEvent {
                kind: super::EV_TURN_TERMINAL.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "turn_id": turn_id,
                    "outcome": "failed",
                    "reason": format!("model_error:{error_class}"),
                }),
            },
        ];
        return DecisionBatch::accepted(
            events,
            vec![
                settle_usage_mutation(
                    &usage_entry_id,
                    1,
                    usage,
                    prompt_known,
                    completion_known,
                    prompt_tokens,
                    completion_tokens,
                    wall,
                ),
                Mutation::UpdateAttempt {
                    attempt_id: attempt.attempt_id.clone(),
                    state: "completed".into(),
                    started_wall_ms: None,
                    completed_wall_ms: Some(wall),
                    updated_event_ordinal: 2,
                },
                Mutation::UpdateEffect {
                    effect_id: effect.effect_id.clone(),
                    state: "failed".into(),
                    current_attempt_no: attempt.attempt_no,
                    outcome_json: Some(json!({"outcome": "failed", "error_class": error_class})),
                    terminal_error_code: Some(format!("model_error:{error_class}")),
                    updated_event_ordinal: 2,
                    updated_wall_ms: wall,
                },
                Mutation::UpdateTurnState {
                    turn_id: turn_id.clone(),
                    state: "terminal".into(),
                    terminal_outcome: Some("failed".into()),
                    terminal_reason: Some(format!("model_error:{error_class}")),
                    continuation_index: turn.continuation_index,
                    round: turn.round,
                    next_message_seq: turn.next_message_seq,
                    active_batch_id: turn.active_batch_id.clone(),
                    updated_event_ordinal: 3,
                    updated_wall_ms: wall,
                },
            ],
        );
    }

    let stop = observation["stop_reason"].as_str().unwrap_or("");
    let content = observation["content"].clone();
    let blocks = content.as_array().cloned().unwrap_or_default();
    let text_only = blocks.iter().all(|b| b["type"].as_str() == Some("text"));
    let final_text: String = blocks
        .iter()
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("");

    if stop == "end_turn" && text_only {
        // happy path（spec §2.1 语义路径末段）：assistant base fact →
        // usage settle → terminal coarse checkpoint → effect finished →
        // turn terminal，同一 transaction。
        let content_json = json!(blocks);
        let content_sha = crate::kernel::canon::digest_canon(&content_json).expect("canonical");
        let checkpoint_content = json!({
            "kind": "terminal_output",
            "text": final_text,
        });
        let checkpoint_sha =
            crate::kernel::canon::digest_canon(&checkpoint_content).expect("canonical");
        let events = vec![
            NewEvent {
                kind: super::EV_MODEL_OUTPUT_OBSERVED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": "ok",
                    "stop_reason": "end_turn",
                    "content": content_json,
                    "usage": usage,
                }),
            },
            NewEvent {
                kind: super::EV_USAGE_SETTLED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "usage_entry_id": usage_entry_id,
                    "prompt_known": prompt_known,
                    "completion_known": completion_known,
                }),
            },
            NewEvent {
                kind: super::EV_STREAM_CHECKPOINT_COMMITTED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "checkpoint_seq": 0,
                    "kind": "terminal_output",
                }),
            },
            NewEvent {
                kind: super::EV_EFFECT_FINISHED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": "succeeded",
                }),
            },
            NewEvent {
                kind: super::EV_TURN_TERMINAL.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "turn_id": turn_id,
                    "outcome": "finished",
                    "final_text": final_text,
                }),
            },
        ];
        return DecisionBatch::accepted(
            events,
            vec![
                Mutation::InsertMessage {
                    turn_id: turn_id.clone(),
                    seq: turn.next_message_seq,
                    role: "assistant".into(),
                    content_json: content_json.clone(),
                    content_sha256: content_sha,
                    origin_event_ordinal: 0,
                    wall_ms: wall,
                },
                settle_usage_mutation(
                    &usage_entry_id,
                    1,
                    usage,
                    prompt_known,
                    completion_known,
                    prompt_tokens,
                    completion_tokens,
                    wall,
                ),
                Mutation::InsertCheckpoint {
                    turn_id: turn_id.clone(),
                    effect_id: effect.effect_id.clone(),
                    attempt_id: attempt.attempt_id.clone(),
                    checkpoint_seq: 0,
                    kind: "terminal_output".into(),
                    byte_len: final_text.len() as i64,
                    content_json: checkpoint_content,
                    content_sha256: checkpoint_sha,
                    origin_event_ordinal: 2,
                    wall_ms: wall,
                },
                Mutation::UpdateAttempt {
                    attempt_id: attempt.attempt_id.clone(),
                    state: "completed".into(),
                    started_wall_ms: None,
                    completed_wall_ms: Some(wall),
                    updated_event_ordinal: 3,
                },
                Mutation::UpdateEffect {
                    effect_id: effect.effect_id.clone(),
                    state: "succeeded".into(),
                    current_attempt_no: attempt.attempt_no,
                    outcome_json: Some(json!({
                        "outcome": "succeeded",
                        "stop_reason": "end_turn",
                        "text_sha256": crate::kernel::canon::sha256_hex(final_text.as_bytes()),
                    })),
                    terminal_error_code: None,
                    updated_event_ordinal: 3,
                    updated_wall_ms: wall,
                },
                Mutation::UpdateTurnState {
                    turn_id: turn_id.clone(),
                    state: "terminal".into(),
                    terminal_outcome: Some("finished".into()),
                    terminal_reason: None,
                    continuation_index: turn.continuation_index,
                    round: turn.round,
                    next_message_seq: turn.next_message_seq + 1,
                    active_batch_id: turn.active_batch_id.clone(),
                    updated_event_ordinal: 4,
                    updated_wall_ms: wall,
                },
            ],
        );
    }
    // tool_use 批路径属 P2；P1 内 typed terminal（不伪造成功也不盲重试）。
    DecisionBatch::rejected("unsupported_in_r1_p1")
}

/// usage settle mutation（spec §3.9 窄语义）：token unknown 用 NULL + known
/// flags；cost unknown 同理，绝不写 0。
#[allow(clippy::too_many_arguments)]
fn settle_usage_mutation(
    usage_entry_id: &str,
    updated_event_ordinal: usize,
    usage: &Value,
    prompt_known: bool,
    completion_known: bool,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    wall: i64,
) -> Mutation {
    Mutation::UpdateUsageEntry {
        usage_entry_id: usage_entry_id.into(),
        state: "settled".into(),
        actual_model: usage["observed_model"].as_str().map(str::to_string),
        prompt_known,
        completion_known,
        prompt_tokens,
        completion_tokens,
        cost_known: false,
        cost_millicents: None,
        evidence_json: json!({
            "provider_usage": usage,
        }),
        updated_event_ordinal,
        updated_wall_ms: wall,
    }
}
