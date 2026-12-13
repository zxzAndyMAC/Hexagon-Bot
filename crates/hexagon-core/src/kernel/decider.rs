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
        price_basis: Option<String>,
        evidence_json: Value,
        updated_event_ordinal: usize,
        updated_wall_ms: i64,
    },
    InsertBatchItem {
        batch_id: String,
        ordinal: i64,
        turn_id: String,
        tool_call_id: String,
        tool_name: String,
        input_json: Value,
        input_sha256: String,
        status: String,
        effect_id: Option<String>,
        result_class: Option<String>,
        result_json: Option<Value>,
        canonical_result_json: Option<Value>,
        placeholder_reason: Option<String>,
        permission_class: NarrowClass,
        writeguard_capture: Option<String>,
        created_event_ordinal: usize,
        updated_event_ordinal: usize,
    },
    UpdateBatchItem {
        batch_id: String,
        ordinal: i64,
        status: String,
        effect_id: Option<String>,
        result_class: Option<String>,
        result_json: Option<Value>,
        canonical_result_json: Option<Value>,
        placeholder_reason: Option<String>,
        updated_event_ordinal: usize,
    },
    /// R2-P3 T2：fs_read winner completion 的激活事实写入（spec §3.3.2
    /// read_activation fact）。
    InsertActivation {
        activation_id: String,
        turn_id: String,
        path_canonical: String,
        digest: Option<String>,
        byte_len: i64,
        read_attempt_id: String,
        event_ordinal: usize,
    },
    /// R2-P3 remember（spec §3.3.4）：owner 裁决带 remember_shape 或
    /// epoch import 写入 kernel 原生 rule。
    InsertPermissionRule {
        rule_id: String,
        tool: String,
        shape: String,
        effect: String,
        scope: String,
        agent_id: Option<String>,
        turn_id: Option<String>,
        provenance: String,
        wall_ms: i64,
        event_ordinal: usize,
    },
    /// 写 completion 使同 (turn,path) 旧激活失效（legacy readstate 账本
    /// 覆盖语义）。
    InvalidateActivations {
        turn_id: String,
        path_canonical: String,
        event_ordinal: usize,
    },
    InsertPermission {
        permission_id: String,
        turn_id: String,
        batch_id: String,
        ordinal: i64,
        effect_id: String,
        request_event_ordinal: usize,
        created_wall_ms: i64,
    },
    UpdatePermission {
        permission_id: String,
        state: String,
        /// NULL-able（0090 CHECK 只含 approve_once/deny）：cancelled 终态
        /// 不是 owner decision——decision 列必须 NULL 才诚实（R2-P4）。
        decision: Option<String>,
        decision_actor: String,
        scope: String,
        reason: Option<String>,
        decision_event_ordinal: usize,
        decision_wall_ms: i64,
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
    /// recovery item living row open/复活（spec §4.5）：首次 INSERT 或
    /// ON CONFLICT 复活——state 回 open、reopen_count+1、resolution 字段清零。
    /// 复活不重派 recovery_id（spec v1.2 delta）。
    UpsertRecoveryOpen {
        recovery_id: String,
        effect_id: String,
        turn_id: Option<String>,
        evidence_json: Value,
        opened_event_ordinal: usize,
        opened_wall_ms: i64,
    },
    /// R2-P4 cancel（spec §5.2）：cancel intent commit——additive 旗标列
    /// kernel_turns.cancel_intent_seq 置位（值由 writer 取 committing
    /// event seq）。一旦置位不可撤销，无清除路径。
    UpdateTurnCancelIntent {
        turn_id: String,
        updated_wall_ms: i64,
    },
    /// owner resolution 接受：row 转 resolved 并记录 resolution/seq/wall。
    ResolveRecoveryItem {
        effect_id: String,
        resolution_json: Value,
        resolved_event_ordinal: usize,
        resolved_wall_ms: i64,
    },
}

#[derive(Debug, Clone)]
pub struct DecisionBatch {
    pub receipt_status: ReceiptStatus,
    pub receipt_error_code: Option<String>,
    /// 接受态的信息性通知（词表见 cmd.rs Receipt.notice）——仅 heartbeat
    /// 反压通道使用；None=无通知。
    pub receipt_notice: Option<String>,
    pub events: Vec<NewEvent>,
    pub mutations: Vec<Mutation>,
    /// exact duplicate 不写 command row（command_id 相同撞 PK）——返回原
    /// receipt 即完整幂等语义（spec §4.3）。
    pub write_command_row: bool,
    /// exact duplicate 回显的原 receipt。
    pub echoed_receipt: Option<(String, Option<String>)>,
}

impl DecisionBatch {
    pub(crate) fn accepted(events: Vec<NewEvent>, mutations: Vec<Mutation>) -> Self {
        Self {
            receipt_status: ReceiptStatus::Accepted,
            receipt_error_code: None,
            receipt_notice: None,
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
            receipt_notice: None,
            events: Vec::new(),
            mutations: Vec::new(),
            write_command_row: true,
            echoed_receipt: None,
        }
    }

    /// R2-P5b：带证据细节的 typed 拒绝——code 仍是干净 typed token，
    /// 阻塞面证据走 notice 侧信道（spec §6.2 zombie 命名义务：typed
    /// 错误必须指明阻塞行）。notice 不改变 status 语义不变。
    pub(crate) fn rejected_with(code: &str, detail: Value) -> Self {
        Self {
            receipt_status: ReceiptStatus::Rejected,
            receipt_error_code: Some(code.into()),
            receipt_notice: Some(detail.to_string()),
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
            receipt_notice: None,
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
        super::CMD_RESOLVE_PERMISSION => decide_resolve_permission(snap, project_id, cmd),
        super::CMD_SCAN_RECOVERY => decide_scan_recovery(snap, project_id, cmd),
        super::CMD_CANCEL_TURN => decide_cancel_turn(snap, project_id, cmd),
        super::CMD_RESOLVE_RECOVERY => decide_resolve_recovery(snap, project_id, cmd),
        super::CMD_COMMIT_STREAM_CHECKPOINT => {
            decide_commit_stream_checkpoint(snap, project_id, cmd)
        }
        _ => DecisionBatch::rejected("unknown_command_kind"),
    }
}

fn str_field(payload: &Value, key: &str) -> Option<String> {
    payload[key].as_str().map(str::to_string)
}

fn decide_configure(
    snap: &DeciderSnapshot,
    _project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(mode) = str_field(&cmd.payload, "mode") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    if mode != "off" && mode != "shadow_fixture" && mode != "internal_kernel" {
        return DecisionBatch::rejected("unsupported_mode");
    }
    // R2-P5a：internal_kernel 生产 mode 的 evidence 形状——与 fixture 不同源：
    // fixture 证据是写死词表的全等校验，生产证据是 resolution 参数化的
    // frozen 配置面。必填：repo_root（fs 判定根，无根不猜）、approval_mode
    // 词表、provider_kind。可选：owned_globs/pricing/legacy_rules（缺席=
    // 空集/Null 语义，与 fixture 一致）。未知 key 不拒——evidence 是
    // additive 事实面，前向兼容。
    if mode == "internal_kernel" {
        let ev = &cmd.payload["evidence"];
        let repo_root_ok = ev["repo_root"].as_str().is_some_and(|s| !s.is_empty());
        let approval_ok = matches!(
            ev["approval_mode"].as_str(),
            Some("restricted") | Some("assisted")
        );
        let provider_ok = ev["provider_kind"].as_str().is_some_and(|s| !s.is_empty());
        if !repo_root_ok || !approval_ok || !provider_ok {
            return DecisionBatch::rejected("precondition_failed");
        }
        if let Some(globs) = ev.get("owned_globs") {
            if !globs.is_null() && !globs.is_array() {
                return DecisionBatch::rejected("malformed_payload");
            }
        }
        // R2-P5b epoch（spec §6.1/§6.2）：首个 internal_kernel configure
        // 即 epoch。重入幂等（§6.5）：epoch fact 已存在=重复 configure，
        // typed 拒绝——mode flip 不走 configure（owner 直写 mode_r2），
        // runtime ScanRecovery 幂等续跑天然满足重入。
        if snap.epoch_committed {
            return DecisionBatch::rejected("epoch_already_committed");
        }
        // 静窗前置（R2-ACCEPT-1 裁决）：零 pending legacy usage 行才准
        // epoch——有则 typed 拒绝并点名阻塞行（zombie 不做 silent
        // workaround；owner 处置=跑 legacy admission 触发 recover 清扫）。
        // writer 事务内复核同判（竞态关闭，v1.7 决策输入快照同律）。
        if !snap.legacy_usage_pending.is_empty() {
            let blocking: Vec<Value> = snap
                .legacy_usage_pending
                .iter()
                .map(|(rowid, rid)| json!({"rowid": rowid, "request_id": rid}))
                .collect();
            return DecisionBatch::rejected_with(
                "epoch_quiet_window_required",
                json!({"blocking_rows": blocking}),
            );
        }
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
    // R2-P3 epoch import（spec §3.3.4）：legacy permission_rules 在 epoch
    // 一次性快照进 kernel 原生表——之后两系统有意分叉不回写。import 幂等
    // 靠 configure 的单次性（重复 configure 的 rule_id deterministic 撞
    // PK 在 writer 层失败——kernel configure 本就一次性语义）。
    let mut rule_mutations = Vec::new();
    if let Some(rules) = cmd.payload["evidence"]["legacy_rules"].as_array() {
        for (i, rule) in rules.iter().enumerate() {
            let (Some(tool), Some(shape), Some(effect)) = (
                rule["tool"].as_str(),
                rule["shape"].as_str(),
                rule["effect"].as_str(),
            ) else {
                continue;
            };
            if shape.is_empty() || !matches!(effect, "allow" | "deny") {
                continue;
            }
            let scope = rule["scope"].as_str().unwrap_or("project");
            if !matches!(scope, "project" | "activation") {
                continue;
            }
            rule_mutations.push(Mutation::InsertPermissionRule {
                rule_id: format!("epoch-import-{i}"),
                tool: tool.into(),
                shape: shape.into(),
                effect: effect.into(),
                scope: scope.into(),
                agent_id: rule["agent_id"].as_str().map(|s| s.to_string()),
                turn_id: rule["stage_run_id"].as_str().map(|s| s.to_string()),
                provenance: "epoch_import".into(),
                wall_ms: cmd.received_wall_ms,
                event_ordinal: 0,
            });
        }
    }
    // R2-P5b epoch fact（spec §6.1/§6.2）：internal_kernel 首个 configure
    // 即 epoch——kernel_epoch_committed 与 kernel_configured 同批同事务。
    // baseline 计算纯函数：输入=snapshot 聚合装载（legacy 跨读会计面），
    // 全部决策输入随 fact 载荷事实化（v1.7 放行侧同律——replay 重建
    // 测试可凭 fact 重算同结论）。
    let mut events = vec![event];
    // epoch_event_ordinal：usize::MAX=无 epoch 事件（writer seq_of 越界
    // 回 0=列语义「无 epoch」）；internal_kernel 指向批内 epoch 事件序号。
    let mut epoch_event_ordinal = usize::MAX;
    if mode == "internal_kernel" {
        let (known_sum, unknown_reserved_sum, unknown_count, pre13_count) =
            snap.legacy_usage_baseline_inputs;
        // 保守定额（spec §6.2 残余三）：price 表 max output 档名义成本；
        // 缺席=冻结绝对上限常数 100_000mc（$1——量纲裁决登记：8k output
        // tokens 名义档位的数倍，高估方向保守，假精确不如诚实定额）。
        let pricing = &cmd.payload["evidence"]["pricing"];
        let mut flat_mc: i64 = 100_000;
        // 多槽取 max——定额用途是 unknown 行的高估型保守计入，取低槽
        // 会低估消费偏向超收方向（INV-B9 不对称纪律反向）。
        if let Some(slots) = pricing["slots"].as_object() {
            let nominals: Vec<i64> = slots
                .values()
                .filter_map(|slot| {
                    let limit = slot["output_token_limit"].as_i64()?;
                    let out_price = slot["price"]["output_per_mtok_mc"].as_i64()?;
                    let nominal = limit * out_price / 1_000_000;
                    (nominal > 0).then_some(nominal)
                })
                .collect();
            if let Some(max_nominal) = nominals.into_iter().max() {
                flat_mc = max_nominal;
            }
        }
        let baseline_mc = known_sum + unknown_reserved_sum + pre13_count * flat_mc;
        epoch_event_ordinal = events.len();
        events.push(NewEvent {
            kind: super::EV_KERNEL_EPOCH_COMMITTED.into(),
            turn_id: None,
            payload: json!({
                "epoch_usage_rowid_high_water": snap.legacy_usage_high_water,
                "budget_baseline_mc": baseline_mc,
                "baseline_cost_known": unknown_count == 0,
                "unknown_count": unknown_count,
                "conservative_flat_mc": flat_mc,
                "inputs": {
                    "known_settled_sum_mc": known_sum,
                    "unknown_reserved_sum_mc": unknown_reserved_sum,
                    "pre13_zero_reserved_count": pre13_count,
                    "pending_count_at_epoch": 0,
                    "high_water": snap.legacy_usage_high_water,
                },
            }),
        });
    }
    let mut all_mutations = rule_mutations;
    all_mutations.push(Mutation::UpsertRuntimeMode {
        mode,
        updated_by: cmd.actor_id.clone(),
        updated_wall_ms: cmd.received_wall_ms,
        epoch_event_ordinal,
    });
    DecisionBatch::accepted(events, all_mutations)
}

// ---------- SubmitTurn ----------

/// spec §3.6 step 0：admission transaction 同时写 turn_admitted、resolution、
/// initial message facts **与初始 model intent**——四者同一 SQLite commit。
fn decide_submit_turn(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    // R2-P5a：internal_kernel 生产 mode 与 shadow_fixture 共用 admission
    // 管道——窄语法 shape 校验两 mode 同律，fixture 专属词表钉（max_rounds
    // 常量/硬编码 resolution 面）只在 fixture 分支生效。
    let runtime_mode = snap.runtime_mode.as_deref().unwrap_or("");
    if runtime_mode != "shadow_fixture" && runtime_mode != "internal_kernel" {
        return DecisionBatch::rejected("precondition_failed");
    }
    let fixture_mode = runtime_mode == "shadow_fixture";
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
    // round 必须 0 起步——结构性（turn 生命周期从 round 0 开始），两 mode
    // 同律。max_rounds：fixture 钉死词表常量（spec §2.1）；生产 mode 只要求
    // 正整数——真实值由宿主组装侧决定并随 env 冻结。
    let max_rounds_env = frozen_env["max_rounds"].as_i64();
    if frozen_env["round"].as_i64() != Some(0) {
        return DecisionBatch::rejected("unsupported_content");
    }
    let max_rounds_ok = if fixture_mode {
        max_rounds_env == Some(crate::kernel::MAX_TOOL_ROUNDS)
    } else {
        max_rounds_env.is_some_and(|n| n > 0)
    };
    if !max_rounds_ok {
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
    // R2 spec §3.2：price 表/output_token_limit/预算上限属 frozen
    // resolution——配置变更只影响下一 turn。来源是 configure evidence 的
    // pricing 面（snapshot pricing_config）；缺席=Null 与 legacy
    // price_unknown_continue 同语义（不编造不阻断）。
    let slot_pricing = snap.pricing_config["slots"][model_slot.as_str()].clone();
    let output_token_limit = slot_pricing["output_token_limit"].clone();
    let price = slot_pricing["price"].clone();
    let budget_cap_mc = snap.pricing_config["budget_cap_mc"].clone();
    let resolution = json!({
        "agent_id": agent_id,
        "model_slot": model_slot,
        // R2-P5a：approval/provider/owned_globs 在 fixture 保持硬编码词表
        // （spec §2.x fixture 语义不变）；生产 mode 从 configure evidence
        // 的 frozen 配置面取值——configure 缺席时 mode gate 已拒，这里
        // None 兜底与 fixture 词表同值，不编造新语义。
        "approval_mode": if fixture_mode {
            json!("restricted")
        } else {
            snap.config_approval_mode
                .as_deref()
                .map(|s| json!(s))
                .unwrap_or(json!("restricted"))
        },
        "provider_kind": if fixture_mode {
            json!("scripted")
        } else {
            snap.config_provider_kind
                .as_deref()
                .map(|s| json!(s))
                .unwrap_or(json!("scripted"))
        },
        "search_route": initial_request.get("search_route").cloned().unwrap_or(Value::Null),
        "owned_globs": if fixture_mode {
            Value::Array(vec![])
        } else {
            snap.config_owned_globs.clone().unwrap_or(Value::Array(vec![]))
        },
        "usage_mode": "no_cap_no_prices",
        "output_token_limit": output_token_limit,
        "price": price,
        "budget_cap_mc": budget_cap_mc,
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
        // max_rounds 取 env 冻结值（生产 mode 变量化；fixture 已被钉=常量，
        // 两 mode 统一走 env 值语义不变）。
        "max_rounds": max_rounds_env.unwrap_or(crate::kernel::MAX_TOOL_ROUNDS),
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

// ---------- P2：tool batch + permission 竖切 ----------

/// spec §4.3：batch_id = `kbatch_` + sha256(project_id, turn_id,
/// continuation_index, round_in_continuation, assistant_message_seq) 前 32 hex。
pub fn batch_id_of(
    project_id: &str,
    turn_id: &str,
    continuation_index: i64,
    round: i64,
    assistant_message_seq: i64,
) -> String {
    crate::kernel::canon::kernel_id(
        "kbatch_",
        &[
            json!(project_id),
            json!(turn_id),
            json!(continuation_index),
            json!(round),
            json!(assistant_message_seq),
        ],
        32,
    )
}

/// spec §4.3：permission_id = `kperm_` + sha256(project_id, turn_id, batch_id,
/// ordinal) 前 32 hex。
pub fn permission_id_of(project_id: &str, turn_id: &str, batch_id: &str, ordinal: i64) -> String {
    crate::kernel::canon::kernel_id(
        "kperm_",
        &[
            json!(project_id),
            json!(turn_id),
            json!(batch_id),
            json!(ordinal),
        ],
        32,
    )
}

/// tool effect logical identity（spec §4.3 固定 canonical 形状）。
pub fn tool_logical_identity(
    turn_id: &str,
    batch_id: &str,
    ordinal: i64,
    tool_call_id: &str,
) -> Value {
    json!({
        "kind": "tool",
        "turn_id": turn_id,
        "batch_id": batch_id,
        "ordinal": ordinal,
        "tool_call_id": tool_call_id,
    })
}

/// R1 窄权限文法（spec §3.8）：完全匹配才 allow/ask；其余一律 unsupported，
/// 不得转 owner ask，不得自动 allow。fail-closed 代价模型：false negative
/// （误拒一个理论上合法的输入）花一次 fixture 重设；false positive（误放行/
/// 误问 owner）花一次未审副作用或语义膨胀——本实现坚决偏向误拒侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NarrowClass {
    Allow,
    Ask,
    Unsupported,
    /// R2-P3 T1：builtin 路径判定命中 deny（sensitive/逃逸/仓外黑名单）——
    /// 决策期 terminal，typed denial 反馈，不 lease 不问 owner。fail-closed
    /// 含 evidence 缺失/不足（证据时代不问 owner 补证据）。
    Deny,
    /// R2-P3 T2：写目标存在但无未失效 read_activation——typed 反馈让
    /// 模型先读后写（legacy readstate NotRead/Changed 同语义位）。这不是
    /// 路径判定拒绝：路径合法，前置缺失——修好可重试。
    ActivationMissing,
    /// R2-P3 T2：writeguard capture evidence 缺失——审批无法绑定 durable
    /// manifest，fail-closed 不 lease（spec §3.3.2 缺证据不猜）。
    CaptureMissing,
}

/// class 的稳定字符串形（kernel_batch_items.permission_class 列+事件 payload）。
pub fn narrow_class_str(class: NarrowClass) -> &'static str {
    match class {
        NarrowClass::Allow => "allow",
        NarrowClass::Ask => "risk_exec_default_ask",
        NarrowClass::Unsupported => "unsupported_in_r1",
        NarrowClass::Deny => "denied_in_r2",
        NarrowClass::ActivationMissing => "activation_missing",
        NarrowClass::CaptureMissing => "capture_missing",
    }
}

pub fn narrow_class_parse(s: &str) -> Option<NarrowClass> {
    match s {
        "allow" => Some(NarrowClass::Allow),
        "risk_exec_default_ask" => Some(NarrowClass::Ask),
        "unsupported_in_r1" => Some(NarrowClass::Unsupported),
        "denied_in_r2" => Some(NarrowClass::Deny),
        "activation_missing" => Some(NarrowClass::ActivationMissing),
        "capture_missing" => Some(NarrowClass::CaptureMissing),
        _ => None,
    }
}

/// 决策期 terminal 的 class（item 永不 lease/执行，canonical result 决策期就位）。
pub fn narrow_class_decision_terminal(class: NarrowClass) -> bool {
    matches!(
        class,
        NarrowClass::Unsupported
            | NarrowClass::Deny
            | NarrowClass::ActivationMissing
            | NarrowClass::CaptureMissing
    )
}

pub fn narrow_classify(tool_name: &str, input: &Value) -> NarrowClass {
    match tool_name {
        "fs_read" => {
            // fs_read 的判定必须经 classify_fs_read_evidence（批决策期
            // evidence 回放）——无证据上下文本函数永远 fail-closed。
            NarrowClass::Unsupported
        }
        "fixture_write_file" => {
            if input == &crate::kernel::fixture_write::FixtureWriteFile::golden_input() {
                NarrowClass::Ask
            } else {
                NarrowClass::Unsupported
            }
        }
        "bash" => {
            // R2-P4 T3（spec §3.3.3）：保守子集——一律 risk_exec_default_ask，
            // 不移植 shell-like/只读启发式（classifier graduation 是未来
            // D12-proptest-gated 工作，明示保守代价=每条 bash 都花一次
            // owner 裁决）。凭据词表命中直接 Deny——legacy builtin_deny
            // 同一纯函数（tools::safety::bash_hits_credentials 单源），
            // fail-closed 不对称性：误拒花一次人工，误放行是未审凭据外泄。
            // background/持久 session 不进 kernel R2（spec 明文）→Unsupported。
            let Some(cmd) = input["cmd"].as_str() else {
                return NarrowClass::Unsupported;
            };
            if crate::tools::bash_hits_credentials(cmd) {
                return NarrowClass::Deny;
            }
            if input["background"].as_bool().unwrap_or(false) || input["session"].is_string() {
                return NarrowClass::Unsupported;
            }
            NarrowClass::Ask
        }
        _ => NarrowClass::Unsupported,
    }
}

/// R2-P3 T1 核心：fs_read 的 evidence 回放分类（spec §3.3）。
/// 判定链=legacy agent_read_path 同一纯核（tools::path_io 单实现收口），
/// I/O 全部回放自批决策携带的 IoEvidence。映射：Ok→Allow（legacy Read
/// 风险类本来自动放行，builtin deny 是唯一拒面）；Err→Deny typed；
/// evidence 缺失/损坏→Deny（fail-closed，绝不倒向 ask/allow）。
pub fn classify_fs_read_evidence(
    repo_root: &std::path::Path,
    input: &Value,
    evidence: Option<&crate::tools::path_io::IoEvidence>,
) -> NarrowClass {
    if input["path"].as_str().is_none() {
        return NarrowClass::Unsupported;
    }
    let Some(ev) = evidence else {
        return NarrowClass::Deny;
    };
    let replay = crate::tools::path_io::ReplayIo { evidence: ev };
    let raw = input["path"].as_str().unwrap_or("");
    match crate::tools::path_io::core_agent_read_path(&replay, repo_root, raw) {
        Ok(_) => NarrowClass::Allow,
        Err(_) => NarrowClass::Deny,
    }
}

/// R2-P3 T2：fs_write/fs_patch 的 evidence 回放分类。legacy 语义链：
/// builtin deny（逃逸/permission_rule/agent_policy/sensitive）→Deny；
/// ownership 越权→Deny；两关全过→Ask（WriteLocal 风险类——approval
/// mode 的 Assisted 细分是 kernel 未建模面，spec §3.3 总防线 fail-closed
/// 到 ask 绝不猜；remembered allow 的豁免在 rule 匹配层不在本函数）。
/// activation 前置缺失不是本层职责——那是 typed 反馈链（read-first
/// 是 precondition 语义不是路径判定）。
pub fn classify_fs_write_evidence(
    repo_root: &std::path::Path,
    input: &Value,
    evidence: Option<&crate::tools::path_io::IoEvidence>,
    owned_globs: &[String],
) -> NarrowClass {
    if input["path"].as_str().is_none() {
        return NarrowClass::Unsupported;
    }
    let Some(ev) = evidence else {
        return NarrowClass::Deny;
    };
    let replay = crate::tools::path_io::ReplayIo { evidence: ev };
    let raw = input["path"].as_str().unwrap_or("");
    if crate::tools::path_io::core_fs_write_builtin_deny(&replay, repo_root, raw).is_some() {
        return NarrowClass::Deny;
    }
    if crate::tools::path_io::core_write_ownership_violates(&replay, repo_root, raw, owned_globs) {
        return NarrowClass::Deny;
    }
    NarrowClass::Ask
}

/// R2-P3 remember 纯匹配（spec §3.3.4）：kernel_permission_rules 投影
/// 对 (tool,input) 的形状判定——复用 legacy `shape_matches` 同一实现
/// （glob_match+exact: 前缀语义全仓单源）。scope project 恒真、activation
/// 要求 rule.turn_id 匹配（kernel 时代 activation=turn）；agent_id 空=通配。
/// deny 优先于 allow——fail-closed 不对称性：误放行的代价是未审副作用。
/// 返回 None=无规则命中（不改变分类）。
fn kernel_rule_verdict(
    snap: &DeciderSnapshot,
    turn: &super::schema::TurnRow,
    tool_name: &str,
    input: &Value,
) -> Option<(NarrowClass, String, String)> {
    // R2-FIX-1（R2-ACCEPT-1 concern 1）：返回值携带命中规则 provenance——
    // rule-allowed 写的 effect_authorized witness 合成需要 authority
    // 出处（rule id+scope，owner 批准规则时即预授）。
    let mut allow_hit: Option<(String, String)> = None;
    for rule in &snap.permission_rules {
        if rule.tool != tool_name {
            continue;
        }
        if let Some(agent) = &rule.agent_id {
            if *agent != turn.agent_id {
                continue;
            }
        }
        let scope_ok = match rule.scope.as_str() {
            "project" => true,
            "activation" => rule.turn_id.as_deref() == Some(turn.turn_id.as_str()),
            _ => false,
        };
        if !scope_ok {
            continue;
        }
        if !crate::permissions::shape_matches(&rule.shape, tool_name, input) {
            continue;
        }
        if rule.effect == "deny" {
            return Some((NarrowClass::Deny, rule.rule_id.clone(), rule.scope.clone()));
        }
        if allow_hit.is_none() {
            allow_hit = Some((rule.rule_id.clone(), rule.scope.clone()));
        }
    }
    allow_hit.map(|(rid, scope)| (NarrowClass::Allow, rid, scope))
}

/// T2 activation 门的路径解析：replay evidence 重放 repo_path+
/// canonicalize，返回目标 canonical 字符串。None=目标不存在（新建文件
/// 豁免 activation——legacy readstate (_,None)=>Ok 语义）或 evidence
/// 不足（此时分类层已 fail-closed Deny 不会到达）。
/// 键一致性：worker 采集侧 collect_activation_evidence 用同一
/// canonicalize 全链（repo_path 输出再 canonicalize）——两侧同算法。
fn write_target_canonical(
    root: &std::path::Path,
    input: &Value,
    evidence: Option<&crate::tools::path_io::IoEvidence>,
) -> Option<String> {
    let ev = evidence?;
    let replay = crate::tools::path_io::ReplayIo { evidence: ev };
    let raw = input["path"].as_str()?;
    let resolved = crate::tools::path_io::core_repo_path(&replay, root, raw).ok()?;
    let canonical = crate::tools::path_io::PathIo::canonicalize(&replay, &resolved).ok()?;
    Some(canonical.to_string_lossy().into_owned())
}

/// canonical success result（spec §5.3 规则 8）：必须复用 legacy
/// `turn::tool_result_block` 同一实现，禁止手抄字符串后两边漂移。
pub fn canonical_success_result(tool_use_id: &str, tool_name: &str, output: &Value) -> Value {
    serde_json::to_value(crate::turn::tool_result_block(
        tool_use_id.to_string(),
        tool_name,
        output,
        None,
    ))
    .expect("tool result block serializes")
}

/// canonical error/placeholder result——shape 与 legacy `resume_error` 一致
/// （is_error=true、无 images、无 load_action；load_action serde skip）。
pub fn canonical_error_result(tool_use_id: &str, content: String) -> Value {
    serde_json::to_value(crate::provider::ContentBlock::ToolResult {
        load_action: None,
        tool_use_id: tool_use_id.into(),
        content,
        is_error: true,
        images: vec![],
    })
    .expect("tool result serializes")
}

/// unsupported typed outcome 的 canonical result（spec §5.5 case 5：typed
/// unsupported_in_r1，不 lease、不执行、不产生 owner ask）。
pub fn canonical_unsupported_result(tool_use_id: &str) -> Value {
    canonical_error_result(
        tool_use_id,
        "unsupported_in_r1: input outside kernel narrow grammar".into(),
    )
}

/// denied typed outcome 的 canonical result（R2-P3 T1）：builtin 路径判定
/// 拒绝——模型可读 denial 反馈改道合法路径，turn 继续。
pub fn canonical_deny_result(tool_use_id: &str) -> Value {
    canonical_error_result(
        tool_use_id,
        "denied_in_r2: path rejected by builtin read policy (sensitive/credential/escape)".into(),
    )
}

/// activation missing 的 typed 反馈——legacy readstate 文案同源语义
/// （builtin.rs:190 NotRead）：内核文本可 kernel-native 但指令必须同样
/// 可操作（先 fs_read 再重试）。
pub fn canonical_activation_missing_result(tool_use_id: &str) -> Value {
    canonical_error_result(
        tool_use_id,
        "activation_missing: target has not been read in this activation. Read it with fs_read first, then retry the edit.".into(),
    )
}

/// capture evidence 缺失的 typed 反馈（fail-closed——不写不猜）。
pub fn canonical_capture_missing_result(tool_use_id: &str) -> Value {
    canonical_error_result(
        tool_use_id,
        "capture_missing_in_r2: writeguard target evidence unavailable; write refused without durable manifest".into(),
    )
}

/// WriteConflict 的 typed 反馈（spec §3.3.2）：capture 后目标漂移——
/// 不执行。legacy WriteConflict 是 NotExecuted 面，kernel typed 化。
pub fn canonical_write_conflict_result(tool_use_id: &str) -> Value {
    canonical_error_result(
        tool_use_id,
        "write_conflict: target changed since approval was captured; read it again with fs_read and redo the edit against the current content.".into(),
    )
}

/// not_started tail placeholder（spec §5.3 规则 8）：复用 evaluation_resume
/// 同一常量，禁止手抄漂移。
pub fn canonical_not_started_result(tool_use_id: &str) -> Value {
    canonical_error_result(tool_use_id, crate::turn::NOT_STARTED_PLACEHOLDER.into())
}

/// 批内 item 的决策期画像。
struct BatchItemPlan {
    ordinal: i64,
    tool_call_id: String,
    tool_name: String,
    input: Value,
    class: NarrowClass,
    rule_allow: Option<(String, String)>,
}

/// tool effect intent 创建（decision/completion/deny 三处共用）：logical
/// identity、idempotency key、input/resolution digest 全部 deterministic。
#[allow(clippy::too_many_arguments)]
fn tool_effect_insert(
    project_id: &str,
    turn: &super::schema::TurnRow,
    batch_id: &str,
    item: &BatchItemPlan,
    initial_state: &str,
    wall: i64,
    event_ordinal: usize,
    writeguard_capture: Option<&str>,
) -> (String, Mutation) {
    let logical_identity =
        tool_logical_identity(&turn.turn_id, batch_id, item.ordinal, &item.tool_call_id);
    let mut effect_input = json!({
        "kind": "tool",
        "tool_name": item.tool_name,
        "tool_call_id": item.tool_call_id,
        "batch_id": batch_id,
        "ordinal": item.ordinal,
        "input": item.input,
    });
    // writeguard capture 随 effect durable——执行 worker 的 verify 比对
    // 基准与 decider 的权威重比对都读此处（spec §3.3.2 capture 入
    // permission/执行链）。
    if let Some(capture) = writeguard_capture {
        effect_input["writeguard_capture"] = Value::String(capture.to_string());
    }
    let input_sha = crate::kernel::canon::digest_canon(&effect_input).expect("input canonical");
    let effect_resolution = json!({
        "tools_sha256": turn.initial_tools_sha256,
        "resolution_sha256": turn.resolution_sha256,
    });
    let effect_resolution_sha =
        crate::kernel::canon::digest_canon(&effect_resolution).expect("canonical");
    let effect_id = effect_id_of(project_id, &turn.turn_id, &logical_identity);
    let idem_key = effect_idem_key(
        project_id,
        "tool",
        &logical_identity,
        &input_sha,
        &effect_resolution_sha,
    );
    (
        effect_id.clone(),
        Mutation::InsertEffect {
            effect_id,
            kind: "tool".into(),
            turn_id: Some(turn.turn_id.clone()),
            batch_id: Some(batch_id.into()),
            batch_ordinal: Some(item.ordinal),
            tool_call_id: Some(item.tool_call_id.clone()),
            state: initial_state.into(),
            input_json: effect_input,
            input_sha256: input_sha,
            resolution_json: effect_resolution,
            resolution_sha256: effect_resolution_sha,
            idempotency_key: idem_key,
            current_attempt_no: 0,
            created_event_ordinal: event_ordinal,
            updated_event_ordinal: event_ordinal,
            created_wall_ms: wall,
            updated_wall_ms: wall,
        },
    )
}

/// 下一个 model intent（continuation close-out 共用）。
#[allow(clippy::too_many_arguments)]
fn model_intent_insert(
    project_id: &str,
    turn: &super::schema::TurnRow,
    continuation_index: i64,
    round: i64,
    messages_through_seq: i64,
    wall: i64,
    event_ordinal: usize,
) -> (String, Mutation) {
    let logical_identity = model_logical_identity(&turn.turn_id, continuation_index, round);
    let effect_input = json!({
        "kind": "model_request",
        "continuation_index": continuation_index,
        "round_in_continuation": round,
        "messages_through_seq": messages_through_seq,
        "max_rounds": crate::kernel::MAX_TOOL_ROUNDS,
    });
    let input_sha = crate::kernel::canon::digest_canon(&effect_input).expect("input canonical");
    let effect_resolution = json!({
        "model_slot": turn.model_slot,
        "tools_sha256": turn.initial_tools_sha256,
        "resolution_sha256": turn.resolution_sha256,
    });
    let effect_resolution_sha =
        crate::kernel::canon::digest_canon(&effect_resolution).expect("canonical");
    let effect_id = effect_id_of(project_id, &turn.turn_id, &logical_identity);
    let idem_key = effect_idem_key(
        project_id,
        "model_request",
        &logical_identity,
        &input_sha,
        &effect_resolution_sha,
    );
    (
        effect_id.clone(),
        Mutation::InsertEffect {
            effect_id,
            kind: "model_request".into(),
            turn_id: Some(turn.turn_id.clone()),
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
            created_event_ordinal: event_ordinal,
            updated_event_ordinal: event_ordinal,
            created_wall_ms: wall,
            updated_wall_ms: wall,
        },
    )
}

/// spec §3.6 步骤 1：`tool_batch_decided` 创建全部 batch item rows（含 tail
/// 的 ordering/placeholder 位置），但只为当前可调度 ordinal 创建 logical
/// effect intent；permission block 之后的 tail 永远没有 effect row。
#[allow(clippy::too_many_arguments)]
fn decide_tool_batch(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
    effect: &super::schema::EffectRow,
    attempt: &super::schema::AttemptRow,
    turn: &super::schema::TurnRow,
    usage_entry_id: &str,
    usage: &Value,
    prompt_known: bool,
    completion_known: bool,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    blocks: &[Value],
    observation: &Value,
) -> DecisionBatch {
    let price = turn.resolution_json["price"].clone();
    let wall = cmd.received_wall_ms;
    let turn_id = turn.turn_id.clone();
    // 内容面窄化：只接受 text/tool_use block；opaque native/thinking/image/
    // citation 出局（spec §2.2）。
    let mut items: Vec<BatchItemPlan> = Vec::new();
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => {}
            Some("tool_use") => {
                let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) else {
                    return DecisionBatch::rejected("malformed_observation");
                };
                let input = block["input"].clone();
                if !input.is_object() {
                    return DecisionBatch::rejected("malformed_observation");
                }
                let mut rule_allow: Option<(String, String)> = None;
                // R2-P3 T1：fs_read 的判定走 evidence 回放（worker 采集
                // 随 completion 携带）；其余工具走窄文法。evidence 缺失
                // 即 fail-closed Deny——不猜不问。
                let class = if matches!(name, "fs_read" | "fs_write" | "fs_patch") {
                    let ev = observation["fs_evidence"][id].as_object().and_then(|v| {
                        serde_json::from_value::<crate::tools::path_io::IoEvidence>(Value::Object(
                            v.clone(),
                        ))
                        .ok()
                    });
                    let globs: Vec<String> = snap
                        .config_owned_globs
                        .as_ref()
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    match (&snap.config_repo_root, name) {
                        (Some(root), "fs_read") => {
                            let base = classify_fs_read_evidence(
                                std::path::Path::new(root),
                                &input,
                                ev.as_ref(),
                            );
                            if base == NarrowClass::Ask {
                                kernel_rule_verdict(snap, turn, name, &input)
                                    .map(|(c, _, _)| c)
                                    .unwrap_or(base)
                            } else {
                                base
                            }
                        }
                        (Some(root), _) => {
                            let base = classify_fs_write_evidence(
                                std::path::Path::new(root),
                                &input,
                                ev.as_ref(),
                                &globs,
                            );
                            // R2-P3 T2 activation 门（spec §3.3.2）：路径判定
                            // 通过的写目标若存在且无未失效 read_activation→
                            // typed ActivationMissing（legacy readstate 同
                            // 语义位）；目标不存在（新建）豁免——legacy
                            // readstate judge 的 (_, None)=>Ok 语义。
                            if base != NarrowClass::Ask {
                                base
                            } else {
                                let canonical = write_target_canonical(
                                    std::path::Path::new(root),
                                    &input,
                                    ev.as_ref(),
                                );
                                let gated = if let Some(canon) = canonical {
                                    let key = (turn.turn_id.clone(), canon);
                                    if !snap.activations.contains_key(&key) {
                                        NarrowClass::ActivationMissing
                                    } else {
                                        base
                                    }
                                } else {
                                    // 目标不存在（新建）豁免 activation——
                                    // legacy readstate (_,None)=>Ok 语义。
                                    base
                                };
                                if gated != NarrowClass::Ask {
                                    gated
                                } else if observation["writeguard_capture"][id].is_null() {
                                    // capture evidence 缺失=审批无法绑
                                    // durable manifest——fail-closed。
                                    NarrowClass::CaptureMissing
                                } else {
                                    // remember 规则层（spec §3.3.4）：
                                    // builtin/ownership/activation/capture
                                    // 全过后规则匹配——deny 升级、allow
                                    // 豁免 ask。规则不豁免 capture/activation
                                    // 前置（legacy capture 内联 precondition
                                    // 同语义——remembered allow 仍验写卫）。
                                    match kernel_rule_verdict(snap, turn, name, &input) {
                                        Some((cls, rid, scope)) => {
                                            if cls == NarrowClass::Allow {
                                                rule_allow = Some((rid, scope));
                                            }
                                            cls
                                        }
                                        None => gated,
                                    }
                                }
                            }
                        }
                        (None, _) => NarrowClass::Deny,
                    }
                } else {
                    let base = narrow_classify(name, &input);
                    // R2-P4 T3：非 fs 毕业面（bash）的 remember 规则层——
                    // 与写面同序：内置分类之后规则匹配，deny 升级/allow
                    // 豁免。fixture_write_file 无规则命中实务上不改行为
                    // （golden parity 面不受触）。
                    if base == NarrowClass::Ask {
                        match kernel_rule_verdict(snap, turn, name, &input) {
                            Some((cls, rid, scope)) => {
                                if cls == NarrowClass::Allow {
                                    rule_allow = Some((rid, scope));
                                }
                                cls
                            }
                            None => base,
                        }
                    } else {
                        base
                    }
                };
                items.push(BatchItemPlan {
                    ordinal: items.len() as i64,
                    tool_call_id: id.into(),
                    tool_name: name.into(),
                    input,
                    class,
                    rule_allow,
                });
            }
            _ => return DecisionBatch::rejected("unsupported_in_r1"),
        }
    }
    if items.is_empty() {
        return DecisionBatch::rejected("malformed_observation");
    }
    let assistant_seq = turn.next_message_seq;
    let batch_id = batch_id_of(
        project_id,
        &turn_id,
        turn.continuation_index,
        turn.round,
        assistant_seq,
    );
    let content_json = json!(blocks);

    // 事件序：0 model_output_observed / 1 usage_settled / 2 effect_finished /
    // 3 tool_batch_decided / 4 effect_intent_committed / 5 permission_requested。
    let mut events = vec![
        NewEvent {
            kind: super::EV_MODEL_OUTPUT_OBSERVED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "effect_id": effect.effect_id,
                "attempt_id": attempt.attempt_id,
                "outcome": "ok",
                "stop_reason": "tool_use",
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
            kind: super::EV_EFFECT_FINISHED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "effect_id": effect.effect_id,
                "attempt_id": attempt.attempt_id,
                "outcome": "succeeded",
            }),
        },
        NewEvent {
            kind: super::EV_TOOL_BATCH_DECIDED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "batch_id": batch_id,
                "items": items.iter().map(|it| json!({
                    "ordinal": it.ordinal,
                    "tool_call_id": it.tool_call_id,
                    "tool_name": it.tool_name,
                    "input": it.input,
                    "permission_class": narrow_class_str(it.class),
                })).collect::<Vec<_>>(),
            }),
        },
    ];
    // R2-FIX-1（R2-ACCEPT-1 concern 1 正确解）：rule-allowed 写直进 pending
    // 无 owner approve witness——INV-A1 lease 闸对写面统一要求 witness，
    // 故批决策期对每条 rule-allowed 写（含非 head ordinal，effect id 由
    // deterministic logical identity 可预计算）合成 effect_authorized
    // fact，authority provenance=rule id+scope（owner 批准规则时即预授，
    // reviewer 复审裁定语义）。witness 是纯事件投影无需 mutation。
    for item in &items {
        // R2-P4 T3：合成面从写面泛化到全部 rule-allowed permissioned
        // 工具——bash 的窄分类是 Ask（lease 闸必查 witness），规则豁免
        // 后唯一合法 witness 来源即规则预授。fs_read 的 Allow 非规则
        // 豁免语义（读本无授权前置）但合成 witness 无害且词表统一。
        if item.class == NarrowClass::Allow && item.rule_allow.is_some() {
            let Some((rid, scope)) = &item.rule_allow else {
                // class Allow 的写必为规则命中（分类器上限 Ask）——到达
                // 此处即实现错误，但宁可缺 witness fail-closed 不伪造出处。
                continue;
            };
            let logical_identity =
                tool_logical_identity(&turn_id, &batch_id, item.ordinal, &item.tool_call_id);
            let auth_effect_id = effect_id_of(project_id, &turn_id, &logical_identity);
            events.push(NewEvent {
                kind: super::EV_EFFECT_AUTHORIZED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": auth_effect_id,
                    "authority": "rule",
                    "rule_id": rid,
                    "scope": scope,
                    "batch_id": batch_id,
                    "ordinal": item.ordinal,
                }),
            });
        }
    }
    let mut mutations = vec![
        Mutation::InsertMessage {
            turn_id: turn_id.clone(),
            seq: assistant_seq,
            role: "assistant".into(),
            content_sha256: crate::kernel::canon::digest_canon(&content_json).expect("canonical"),
            content_json: content_json.clone(),
            origin_event_ordinal: 0,
            wall_ms: wall,
        },
        settle_usage_mutation(
            usage_entry_id,
            1,
            usage,
            prompt_known,
            completion_known,
            prompt_tokens,
            completion_tokens,
            &price,
            wall,
        )
        .0,
        Mutation::UpdateAttempt {
            attempt_id: attempt.attempt_id.clone(),
            state: "completed".into(),
            started_wall_ms: None,
            completed_wall_ms: Some(wall),
            updated_event_ordinal: 2,
        },
        Mutation::UpdateEffect {
            effect_id: effect.effect_id.clone(),
            state: "succeeded".into(),
            current_attempt_no: attempt.attempt_no,
            outcome_json: Some(json!({"outcome": "succeeded", "stop_reason": "tool_use"})),
            terminal_error_code: None,
            updated_event_ordinal: 2,
            updated_wall_ms: wall,
        },
    ];
    // 全部 batch item rows 同事务创建（含 tail 的 placeholder 位置）。
    for item in &items {
        let input_sha = crate::kernel::canon::digest_canon(&item.input).expect("canonical");
        let (status, result_class, canonical_result) = match item.class {
            NarrowClass::Unsupported => (
                "unsupported",
                Some("unsupported".to_string()),
                Some(canonical_unsupported_result(&item.tool_call_id)),
            ),
            NarrowClass::Deny => (
                "denied",
                Some("denied".to_string()),
                Some(canonical_deny_result(&item.tool_call_id)),
            ),
            // 0090 CHECK 约束词表不可 additive 扩展（SQLite 不支持改
            // CHECK，重建表违背 spec §7 additive 优先）——status 落
            // failed，typed 语义由 result_class/permission_class 承载
            // （terminal 扫描对 failed 本就闭合，语义无损）。
            NarrowClass::ActivationMissing => (
                "failed",
                Some("activation_missing".to_string()),
                Some(canonical_activation_missing_result(&item.tool_call_id)),
            ),
            NarrowClass::CaptureMissing => (
                "failed",
                Some("capture_missing".to_string()),
                Some(canonical_capture_missing_result(&item.tool_call_id)),
            ),
            _ => ("queued", None, None),
        };
        // capture 落 batch item durable（promotion 路径的唯一取处）。
        let capture = if matches!(item.tool_name.as_str(), "fs_write" | "fs_patch") {
            observation["writeguard_capture"][&item.tool_call_id]
                .as_str()
                .map(|s| s.to_string())
        } else {
            None
        };
        mutations.push(Mutation::InsertBatchItem {
            batch_id: batch_id.clone(),
            ordinal: item.ordinal,
            turn_id: turn_id.clone(),
            tool_call_id: item.tool_call_id.clone(),
            tool_name: item.tool_name.clone(),
            input_json: item.input.clone(),
            input_sha256: input_sha,
            status: status.into(),
            effect_id: None,
            result_class,
            result_json: None,
            canonical_result_json: canonical_result,
            placeholder_reason: None,
            permission_class: item.class,
            writeguard_capture: capture,
            created_event_ordinal: 3,
            updated_event_ordinal: 3,
        });
    }
    // 只为当前可调度 ordinal 创建 logical effect intent：按 ordinal 扫描，
    // 跳过 decision 期已 terminal 的 unsupported item；permission block 之后
    // 的 tail 永远没有 effect row（首个非 terminal item 即 head，其后不扫）。
    let head = items
        .iter()
        .find(|it| !narrow_class_decision_terminal(it.class));
    let mut next_ordinal = 4usize;
    let mut turn_state = "tool_batch_active";
    if let Some(head) = head {
        let needs_ask = head.class == NarrowClass::Ask;
        let initial_state = if needs_ask {
            "permission_wait"
        } else {
            "pending"
        };
        let head_capture = if matches!(head.tool_name.as_str(), "fs_write" | "fs_patch") {
            observation["writeguard_capture"][&head.tool_call_id].as_str()
        } else {
            None
        };
        let (effect_id, insert) = tool_effect_insert(
            project_id,
            turn,
            &batch_id,
            head,
            initial_state,
            wall,
            next_ordinal,
            head_capture,
        );
        events.push(NewEvent {
            kind: super::EV_EFFECT_INTENT_COMMITTED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "effect_id": effect_id,
                "kind": "tool",
                "tool_name": head.tool_name,
                "batch_id": batch_id,
                "ordinal": head.ordinal,
            }),
        });
        mutations.push(insert);
        mutations.push(Mutation::UpdateBatchItem {
            batch_id: batch_id.clone(),
            ordinal: head.ordinal,
            status: if needs_ask {
                "permission_wait".into()
            } else {
                "queued".into()
            },
            effect_id: Some(effect_id.clone()),
            result_class: None,
            result_json: None,
            canonical_result_json: None,
            placeholder_reason: None,
            updated_event_ordinal: next_ordinal,
        });
        next_ordinal += 1;
        if needs_ask {
            let permission_id = permission_id_of(project_id, &turn_id, &batch_id, head.ordinal);
            events.push(NewEvent {
                kind: super::EV_PERMISSION_REQUESTED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "permission_id": permission_id,
                    "effect_id": effect_id,
                    "batch_id": batch_id,
                    "ordinal": head.ordinal,
                    "tool_name": head.tool_name,
                    "input": head.input,
                    "permission_class": "risk_exec_default_ask",
                    "writeguard_capture": head_capture,
                }),
            });
            mutations.push(Mutation::InsertPermission {
                permission_id,
                turn_id: turn_id.clone(),
                batch_id: batch_id.clone(),
                ordinal: head.ordinal,
                effect_id,
                request_event_ordinal: next_ordinal,
                created_wall_ms: wall,
            });
            turn_state = "permission_wait";
        }
    }
    if head.is_none() {
        // 全部 item 在 decision 期 typed unsupported terminal：批无执行面，
        // 同事务立即 close-out——feedback 诚实携带每个 ordinal 的 typed
        // outcome（INV canonical ordering：placeholder 不丢、ordinal 递增）。
        // R2-P3 修正：close-out 的 canonical result 必须按决策期 class 分
        // 配——denied/unsupported 是两种 typed outcome（先前硬编码
        // unsupported 会把 deny 的面貌错标）。R1 时代 deny 不存在故无回归。
        let closeout: Vec<CloseoutItem> = items
            .iter()
            .map(|it| {
                let (result, status) = match it.class {
                    NarrowClass::Deny => (canonical_deny_result(&it.tool_call_id), "denied"),
                    NarrowClass::ActivationMissing => (
                        canonical_activation_missing_result(&it.tool_call_id),
                        "failed",
                    ),
                    NarrowClass::CaptureMissing => {
                        (canonical_capture_missing_result(&it.tool_call_id), "failed")
                    }
                    _ => (
                        canonical_unsupported_result(&it.tool_call_id),
                        "unsupported",
                    ),
                };
                CloseoutItem {
                    ordinal: it.ordinal,
                    tool_call_id: it.tool_call_id.clone(),
                    canonical_result: result,
                    status: status.into(),
                    placeholder: false,
                }
            })
            .collect();
        let (tail_events, tail_mutations, _, _) = closeout_batch_tail(
            project_id,
            turn,
            &batch_id,
            &closeout,
            false,
            wall,
            4,
            assistant_seq + 1,
        );
        events.extend(tail_events);
        mutations.extend(tail_mutations);
        let _ = snap;
        return DecisionBatch::accepted(events, mutations);
    }
    mutations.push(Mutation::UpdateTurnState {
        turn_id: turn_id.clone(),
        state: turn_state.into(),
        terminal_outcome: None,
        terminal_reason: None,
        continuation_index: turn.continuation_index,
        round: turn.round,
        next_message_seq: assistant_seq + 1,
        active_batch_id: Some(batch_id.clone()),
        updated_event_ordinal: 3,
        updated_wall_ms: wall,
    });
    let _ = snap;
    DecisionBatch::accepted(events, mutations)
}

/// 批内 item 终态合并视图：snapshot rows + 本事务 overlay（completing item
/// 的新结果 / deny 的 denied 结果 / tail 的 not_started）。
#[allow(dead_code)] // tool_call_id 是装配审计面（结果与 call 配对的证据），writer 不单独消费
struct CloseoutItem {
    ordinal: i64,
    tool_call_id: String,
    canonical_result: Value,
    status: String,
    placeholder: bool,
}

/// canonical feedback 装配（spec §3.6 步骤 4/5 共用面）：按 ordinal 严格
/// 递增；无 canonical terminal outcome 的 item 一律 not_started 占位，
/// 不得丢失 ordinal（INV canonical ordering）。
fn assemble_closeout(
    snap: &DeciderSnapshot,
    batch_id: &str,
    overlay: &[(i64, Value, String)], // (ordinal, canonical_result, status)
) -> Vec<CloseoutItem> {
    let mut items: Vec<&super::schema::BatchItemRow> = snap
        .batch_items
        .iter()
        .filter(|it| it.batch_id == batch_id)
        .collect();
    items.sort_by_key(|it| it.ordinal);
    items
        .into_iter()
        .map(|row| {
            if let Some((_, result, status)) = overlay.iter().find(|(o, _, _)| *o == row.ordinal) {
                return CloseoutItem {
                    ordinal: row.ordinal,
                    tool_call_id: row.tool_call_id.clone(),
                    canonical_result: result.clone(),
                    status: status.clone(),
                    placeholder: false,
                };
            }
            if let Some(result) = row.canonical_result_json.clone() {
                return CloseoutItem {
                    ordinal: row.ordinal,
                    tool_call_id: row.tool_call_id.clone(),
                    canonical_result: result,
                    status: row.status.clone(),
                    placeholder: false,
                };
            }
            // tail：从未 prepare——placeholder 复用 legacy 常量（spec §5.3）。
            CloseoutItem {
                ordinal: row.ordinal,
                tool_call_id: row.tool_call_id.clone(),
                canonical_result: canonical_not_started_result(&row.tool_call_id),
                status: "not_started".into(),
                placeholder: true,
            }
        })
        .collect()
}

/// 批 close-out 的共用尾段：tool_results_committed + tool-role base message
/// fact + 下一个 continuation model intent（spec §3.6 步骤 4/5）。
/// 返回追加的 events/mutations；caller 负责前置的 item/effect 状态 mutation。
#[allow(clippy::too_many_arguments)]
fn closeout_batch_tail(
    project_id: &str,
    turn: &super::schema::TurnRow,
    batch_id: &str,
    closeout: &[CloseoutItem],
    interrupted: bool,
    wall: i64,
    first_event_ordinal: usize,
    tool_msg_seq: i64,
) -> (Vec<NewEvent>, Vec<Mutation>, i64, i64) {
    let turn_id = turn.turn_id.clone();
    let results: Vec<Value> = closeout
        .iter()
        .map(|it| it.canonical_result.clone())
        .collect();
    let (continuation_index, round) = if interrupted {
        (turn.continuation_index + 1, 0)
    } else {
        (turn.continuation_index, turn.round + 1)
    };
    let content_json = json!(results);
    let mut events = vec![NewEvent {
        kind: super::EV_TOOL_RESULTS_COMMITTED.into(),
        turn_id: Some(turn_id.clone()),
        payload: json!({
            "batch_id": batch_id,
            "results": results,
        }),
    }];
    let mut mutations = vec![Mutation::InsertMessage {
        turn_id: turn_id.clone(),
        seq: tool_msg_seq,
        role: "tool".into(),
        content_sha256: crate::kernel::canon::digest_canon(&content_json).expect("canonical"),
        content_json,
        origin_event_ordinal: first_event_ordinal,
        wall_ms: wall,
    }];
    // R2-P4 cancel 闸（spec §5.2 tool_batch_active 行）：cancel intent 已
    // commit 的 turn，批尽不入账下轮 model intent——results 事实照落
    // （在途 completion 照常入账是 spec 原文），turn 直接 terminal
    // interrupted。「不复活」语义的唯一闸门就在本函数与
    // decide_complete_model 头部——所有 continuation 调度都过这里。
    if turn.cancel_intent_seq.is_some() {
        events.push(NewEvent {
            kind: super::EV_TURN_TERMINAL.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "turn_id": turn_id,
                "outcome": "interrupted",
                "reason": "cancelled:closeout",
            }),
        });
        mutations.push(Mutation::UpdateTurnState {
            turn_id: turn_id.clone(),
            state: "terminal".into(),
            terminal_outcome: Some("interrupted".into()),
            terminal_reason: Some("cancelled:closeout".into()),
            continuation_index: turn.continuation_index,
            round: turn.round,
            next_message_seq: tool_msg_seq + 1,
            active_batch_id: Some(batch_id.to_string()),
            updated_event_ordinal: first_event_ordinal + 1,
            updated_wall_ms: wall,
        });
        return (events, mutations, turn.continuation_index, turn.round);
    }
    let (next_effect_id, insert) = model_intent_insert(
        project_id,
        turn,
        continuation_index,
        round,
        tool_msg_seq,
        wall,
        first_event_ordinal + 1,
    );
    events.push(NewEvent {
        kind: super::EV_EFFECT_INTENT_COMMITTED.into(),
        turn_id: Some(turn_id.clone()),
        payload: json!({
            "effect_id": next_effect_id,
            "kind": "model_request",
            "continuation_index": continuation_index,
            "round_in_continuation": round,
        }),
    });
    mutations.push(insert);
    mutations.push(Mutation::UpdateTurnState {
        turn_id: turn_id.clone(),
        state: "model_effect_active".into(),
        terminal_outcome: None,
        terminal_reason: None,
        continuation_index,
        round,
        next_message_seq: tool_msg_seq + 1,
        active_batch_id: None,
        updated_event_ordinal: first_event_ordinal,
        updated_wall_ms: wall,
    });
    (events, mutations, continuation_index, round)
}

/// tool completion winner（spec §3.6 步骤 2/4）：winner transaction 才创建
/// 下一个 ordinal 的 intent；批尽则 close-out（feedback + tool message +
/// next model intent 同事务）。
fn decide_complete_tool(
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
    let Some(batch_id) = effect.batch_id.clone() else {
        return DecisionBatch::rejected("malformed_observation");
    };
    let Some(ordinal) = effect.batch_ordinal else {
        return DecisionBatch::rejected("malformed_observation");
    };
    let tool_call_id = effect.tool_call_id.clone().unwrap_or_default();
    let tool_name = effect.input_json["tool_name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let status = observation["status"].as_str().unwrap_or("");
    // R2-P3 T2 WriteConflict 权威判定（spec §3.3.2）：decider 独立重比
    // 对 durable capture（effect input）vs verify evidence（completion
    // observation）——worker 侧的执行闸比对只是第一道，本层是裁决。
    // 不一致/缺 evidence/或 worker 已报 write_conflict，三面合一 typed
    // WriteConflict 终局不掩码。
    let is_write_tool = matches!(tool_name.as_str(), "fs_write" | "fs_patch");
    let write_conflict = if is_write_tool {
        let capture = effect.input_json["writeguard_capture"]
            .as_str()
            .unwrap_or("");
        let verify = observation["writeguard_verify"].as_str().unwrap_or("");
        capture.is_empty()
            || verify.is_empty()
            || capture != verify
            || observation["error_class"].as_str() == Some("write_conflict")
    } else {
        false
    };
    let succeeded = status == "ok" && !write_conflict;
    let canonical_result = if write_conflict {
        canonical_write_conflict_result(&tool_call_id)
    } else if succeeded {
        canonical_success_result(&tool_call_id, &tool_name, &observation["output"])
    } else {
        let error_class = observation["error_class"].as_str().unwrap_or("unknown");
        canonical_error_result(&tool_call_id, format!("error: {error_class}"))
    };
    let item_status = if succeeded { "succeeded" } else { "failed" };
    // 事件序：0 effect_finished / 1 effect_intent_committed? / 2 permission_requested?
    // close-out 时：0 effect_finished / 1 tool_results_committed / 2 intent。
    let mut events = vec![NewEvent {
        kind: super::EV_EFFECT_FINISHED.into(),
        turn_id: Some(turn_id.clone()),
        payload: json!({
            "effect_id": effect.effect_id,
            "attempt_id": attempt.attempt_id,
            "outcome": if succeeded { "succeeded" } else { "failed" },
        }),
    }];
    let mut mutations = vec![
        Mutation::UpdateAttempt {
            attempt_id: attempt.attempt_id.clone(),
            state: "completed".into(),
            started_wall_ms: None,
            completed_wall_ms: Some(wall),
            updated_event_ordinal: 0,
        },
        Mutation::UpdateEffect {
            effect_id: effect.effect_id.clone(),
            state: if succeeded {
                "succeeded".into()
            } else {
                "failed".into()
            },
            current_attempt_no: attempt.attempt_no,
            outcome_json: Some(json!({
                "outcome": if succeeded { "succeeded" } else { "failed" },
            })),
            terminal_error_code: if succeeded {
                None
            } else if write_conflict {
                Some("write_conflict".into())
            } else {
                Some("tool_error".into())
            },
            updated_event_ordinal: 0,
            updated_wall_ms: wall,
        },
        Mutation::UpdateBatchItem {
            batch_id: batch_id.clone(),
            ordinal,
            status: item_status.into(),
            effect_id: None,
            result_class: Some(if succeeded {
                "success".into()
            } else {
                "error".into()
            }),
            result_json: Some(observation.clone()),
            canonical_result_json: Some(canonical_result.clone()),
            placeholder_reason: None,
            updated_event_ordinal: 0,
        },
    ];
    // R2-P3 T2 activation facts（spec §3.3.2）：fs_read winner completion
    // →激活写入；fs_write/fs_patch winner completion→旧激活失效+写后
    // digest 刷新激活（legacy exec 后 reads.record 重戳语义——连续写不需
    // 重读，因为写者 byte-exact 知道结果）。evidence 缺失即不写激活——
    // 后续写 activation 门 fail-closed，保守方向正确。
    if succeeded && tool_name == "fs_read" {
        if let (Some(path), Some(len)) = (
            observation["read_activation"]["path_canonical"].as_str(),
            observation["read_activation"]["byte_len"].as_i64(),
        ) {
            mutations.push(Mutation::InsertActivation {
                activation_id: format!("act-{}", attempt.attempt_id),
                turn_id: turn_id.clone(),
                path_canonical: path.to_string(),
                digest: observation["read_activation"]["digest"]
                    .as_str()
                    .map(|s| s.to_string()),
                byte_len: len,
                read_attempt_id: attempt.attempt_id.clone(),
                event_ordinal: 0,
            });
        }
    }
    if succeeded && matches!(tool_name.as_str(), "fs_write" | "fs_patch") {
        if let (Some(path), Some(len)) = (
            observation["write_refresh"]["path_canonical"].as_str(),
            observation["write_refresh"]["byte_len"].as_i64(),
        ) {
            mutations.push(Mutation::InvalidateActivations {
                turn_id: turn_id.clone(),
                path_canonical: path.to_string(),
                event_ordinal: 0,
            });
            mutations.push(Mutation::InsertActivation {
                activation_id: format!("act-{}", attempt.attempt_id),
                turn_id: turn_id.clone(),
                path_canonical: path.to_string(),
                digest: observation["write_refresh"]["digest"]
                    .as_str()
                    .map(|s| s.to_string()),
                byte_len: len,
                read_attempt_id: attempt.attempt_id.clone(),
                event_ordinal: 0,
            });
        }
    }
    // 严格 ordinal 串行（spec §3.6）：扫描下一个非 terminal ordinal——
    // permission block 之后的 tail 永远不再调度（scan 规则见批决策）。
    let batch_permissioned = snap
        .permissions
        .values()
        .any(|p| p.batch_id == batch_id && p.turn_id == turn_id);
    let mut batch_rows: Vec<&super::schema::BatchItemRow> = snap
        .batch_items
        .iter()
        .filter(|it| it.batch_id == batch_id)
        .collect();
    batch_rows.sort_by_key(|it| it.ordinal);
    let terminal = |st: &str| {
        matches!(
            st,
            "succeeded"
                | "failed"
                | "denied"
                | "not_started"
                | "unsupported"
                | "activation_missing"
                | "capture_missing"
        )
    };
    let mut next_head: Option<(i64, String, String, Value)> = None;
    for row in &batch_rows {
        if row.ordinal == ordinal {
            continue; // 本 item 刚 terminal，overlay 尚未入 snapshot。
        }
        if terminal(&row.status) {
            continue;
        }
        // permission block 之后的 tail：本 batch 存在 permission row 且该
        // row ordinal 在本 item 之前 → 永不调度（spec §3.6 冻结语义）。
        let blocked_by_permission = snap
            .permissions
            .values()
            .any(|p| p.batch_id == batch_id && p.turn_id == turn_id && p.ordinal < row.ordinal);
        if blocked_by_permission {
            continue;
        }
        let input = row.input_json.clone();
        next_head = Some((
            row.ordinal,
            row.tool_call_id.clone(),
            row.tool_name.clone(),
            input,
        ));
        break;
    }
    if let Some((head_ordinal, head_call, head_name, head_input)) = next_head {
        // R2-P3：class 唯一权威是批决策期落库的 permission_class（0093）——
        // fs 判定依赖 completion 期 evidence，promotion 时点无证据可重放。
        let class = snap
            .batch_items
            .iter()
            .find(|r| r.batch_id == batch_id && r.ordinal == head_ordinal)
            .and_then(|r| r.permission_class.as_deref())
            .and_then(narrow_class_parse);
        let Some(class) = class else {
            return DecisionBatch::rejected("precondition_failed");
        };
        if narrow_class_decision_terminal(class) {
            // decision-terminal 在批决策期已终局，不会出现在扫描里——到达
            // 此处即实现错误信号，fail-closed 拒绝而非静默吞掉。
            return DecisionBatch::rejected("unsupported_in_r1");
        }
        let plan = BatchItemPlan {
            ordinal: head_ordinal,
            tool_call_id: head_call,
            tool_name: head_name.clone(),
            input: head_input.clone(),
            class,
            rule_allow: None,
        };
        let needs_ask = class == NarrowClass::Ask;
        let initial_state = if needs_ask {
            "permission_wait"
        } else {
            "pending"
        };
        let promote_capture = snap
            .batch_items
            .iter()
            .find(|r| r.batch_id == batch_id && r.ordinal == head_ordinal)
            .and_then(|r| r.writeguard_capture.as_deref());
        let (new_effect_id, insert) = tool_effect_insert(
            project_id,
            turn,
            &batch_id,
            &plan,
            initial_state,
            wall,
            1,
            promote_capture,
        );
        events.push(NewEvent {
            kind: super::EV_EFFECT_INTENT_COMMITTED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "effect_id": new_effect_id,
                "kind": "tool",
                "tool_name": head_name,
                "batch_id": batch_id,
                "ordinal": head_ordinal,
            }),
        });
        mutations.push(insert);
        mutations.push(Mutation::UpdateBatchItem {
            batch_id: batch_id.clone(),
            ordinal: head_ordinal,
            status: if needs_ask {
                "permission_wait".into()
            } else {
                "queued".into()
            },
            effect_id: Some(new_effect_id.clone()),
            result_class: None,
            result_json: None,
            canonical_result_json: None,
            placeholder_reason: None,
            updated_event_ordinal: 1,
        });
        let mut turn_state = "tool_batch_active";
        if needs_ask {
            let permission_id = permission_id_of(project_id, &turn_id, &batch_id, head_ordinal);
            events.push(NewEvent {
                kind: super::EV_PERMISSION_REQUESTED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "permission_id": permission_id,
                    "effect_id": new_effect_id,
                    "batch_id": batch_id,
                    "ordinal": head_ordinal,
                    "tool_name": head_name,
                    "input": head_input,
                    "permission_class": "risk_exec_default_ask",
                    "writeguard_capture": promote_capture,
                }),
            });
            mutations.push(Mutation::InsertPermission {
                permission_id,
                turn_id: turn_id.clone(),
                batch_id: batch_id.clone(),
                ordinal: head_ordinal,
                effect_id: new_effect_id,
                request_event_ordinal: 2,
                created_wall_ms: wall,
            });
            turn_state = "permission_wait";
        }
        mutations.push(Mutation::UpdateTurnState {
            turn_id: turn_id.clone(),
            state: turn_state.into(),
            terminal_outcome: None,
            terminal_reason: None,
            continuation_index: turn.continuation_index,
            round: turn.round,
            next_message_seq: turn.next_message_seq,
            active_batch_id: turn.active_batch_id.clone(),
            updated_event_ordinal: 1,
            updated_wall_ms: wall,
        });
        return DecisionBatch::accepted(events, mutations);
    }
    // 批尽——close-out（spec §3.6 步骤 4）：feedback + tool message + next
    // model intent 同事务；permission 中断过的批 continuation+1/round=0。
    let overlay = [(ordinal, canonical_result.clone(), item_status.to_string())];
    let closeout = assemble_closeout(snap, &batch_id, &overlay);
    // tail placeholder mutation（permission 中断路径才有 tail）。
    for it in &closeout {
        if it.placeholder {
            mutations.push(Mutation::UpdateBatchItem {
                batch_id: batch_id.clone(),
                ordinal: it.ordinal,
                status: "not_started".into(),
                effect_id: None,
                result_class: Some("not_started".into()),
                result_json: None,
                canonical_result_json: Some(it.canonical_result.clone()),
                placeholder_reason: Some("permission_interrupt_tail".into()),
                updated_event_ordinal: 1,
            });
        }
    }
    let (tail_events, tail_mutations, _, _) = closeout_batch_tail(
        project_id,
        turn,
        &batch_id,
        &closeout,
        batch_permissioned,
        wall,
        1,
        turn.next_message_seq,
    );
    events.extend(tail_events);
    mutations.extend(tail_mutations);
    DecisionBatch::accepted(events, mutations)
}

// ---------- ResolvePermission ----------

/// spec §3.6 步骤 3/5 + §3.8 窄文法：approve_once 写 durable
/// `effect_authorized` 并把 write effect 置回可 lease（它不执行 write，
/// 也不提前补 tail placeholder）；deny 同事务写 denied canonical result、
/// tail not_started、完整 feedback 与下一个 continuation model intent。
fn decide_resolve_permission(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(permission_id) = str_field(&cmd.payload, "permission_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(decision) = str_field(&cmd.payload, "decision") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    if decision != "approve_once" && decision != "deny" {
        // project_shared 等宽 scope 不在窄文法（spec §3.8）；remember 走
        // approve_once+remember_shape+remember_scope 载荷组合（R2-P3
        // spec §3.3.4）。
        return DecisionBatch::rejected("scope_unsupported");
    }
    // R2-P3 remember：approve 携带 remember_shape 即写 kernel 原生 rule。
    // 校验纯函数化——shape 非空+scope 词表；不满足即 reject 不猜。
    let remember = cmd.payload["remember_shape"]
        .as_str()
        .map(|s| s.to_string());
    let remember_scope = cmd.payload["remember_scope"].as_str().unwrap_or("project");
    if let Some(shape) = &remember {
        if decision != "approve_once"
            || shape.is_empty()
            || !matches!(remember_scope, "project" | "activation")
        {
            return DecisionBatch::rejected("malformed_payload");
        }
    }
    if cmd.payload["reason"]
        .as_str()
        .is_some_and(|r| !r.is_empty())
    {
        // owner 自定义 reason 的文案合成不在 R1 窄文法内——fail-closed，
        // 不得猜一个 drift 的形状（spec §5.3 byte-exact 纪律）。
        return DecisionBatch::rejected("unsupported_in_r1");
    }
    let Some(perm) = snap.permissions.get(&permission_id) else {
        return DecisionBatch::rejected("unknown_permission");
    };
    if perm.state != "pending" {
        return DecisionBatch::rejected("already_decided");
    }
    let Some(effect) = snap.effects.get(&perm.effect_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    if effect.state != "permission_wait" {
        return DecisionBatch::rejected("stale_effect");
    }
    let turn_id = perm.turn_id.clone();
    let Some(turn) = snap.turns.get(&turn_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    if turn.state != "permission_wait" {
        return DecisionBatch::rejected("stale_effect");
    }
    let wall = cmd.received_wall_ms;
    let actor = cmd
        .payload
        .get("actor")
        .and_then(Value::as_str)
        .unwrap_or("owner")
        .to_string();
    if decision == "approve_once" {
        // 事件序：0 permission_resolved / 1 effect_authorized。
        let events = vec![
            NewEvent {
                kind: super::EV_PERMISSION_RESOLVED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "permission_id": permission_id,
                    "decision": "approve_once",
                    "actor": actor,
                    "ordinal": perm.ordinal,
                }),
            },
            NewEvent {
                kind: super::EV_EFFECT_AUTHORIZED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": perm.effect_id,
                    "permission_id": permission_id,
                    "scope": "once",
                }),
            },
        ];
        let mut mutations = vec![
            Mutation::UpdatePermission {
                permission_id: permission_id.clone(),
                state: "approved".into(),
                decision: Some("approve_once".into()),
                decision_actor: actor,
                scope: "once".into(),
                reason: None,
                decision_event_ordinal: 0,
                decision_wall_ms: wall,
            },
            Mutation::UpdateEffect {
                effect_id: perm.effect_id.clone(),
                state: "pending".into(),
                current_attempt_no: effect.current_attempt_no,
                outcome_json: None,
                terminal_error_code: None,
                updated_event_ordinal: 1,
                updated_wall_ms: wall,
            },
            Mutation::UpdateBatchItem {
                batch_id: perm.batch_id.clone(),
                ordinal: perm.ordinal,
                status: "queued".into(),
                effect_id: None,
                result_class: None,
                result_json: None,
                canonical_result_json: None,
                placeholder_reason: None,
                updated_event_ordinal: 1,
            },
            Mutation::UpdateTurnState {
                turn_id: turn_id.clone(),
                state: "tool_batch_active".into(),
                terminal_outcome: None,
                terminal_reason: None,
                continuation_index: turn.continuation_index,
                round: turn.round,
                next_message_seq: turn.next_message_seq,
                active_batch_id: turn.active_batch_id.clone(),
                updated_event_ordinal: 1,
                updated_wall_ms: wall,
            },
        ];
        // R2-P3 remember（spec §3.3.4）：approve 携带 remember_shape →
        // kernel 原生 rule 同事务写入。rule_id deterministic（permission
        // 派生）；scope activation 在 kernel 时代=本 turn（窄文法无跨
        // role 激活树）；deny 决策不携 shape（malformed 已前置拒绝）。
        if let Some(shape) = &remember {
            let tool_name = effect.input_json["tool_name"]
                .as_str()
                .unwrap_or("")
                .to_string();
            mutations.push(Mutation::InsertPermissionRule {
                rule_id: format!("rule-{permission_id}"),
                tool: tool_name,
                shape: shape.clone(),
                effect: "allow".into(),
                scope: remember_scope.into(),
                agent_id: None,
                turn_id: if remember_scope == "activation" {
                    Some(turn_id.clone())
                } else {
                    None
                },
                provenance: "owner_remember".into(),
                wall_ms: wall,
                event_ordinal: 0,
            });
        }
        return DecisionBatch::accepted(events, mutations);
    }
    // deny（spec §3.6 步骤 5）：denied canonical resume-denied result + tail
    // not_started + 完整 tool_results_committed + tool-role base fact + 下一
    // 个 continuation model intent，同一 transaction；deny 不创建 lease。
    // 事件序：0 permission_resolved / 1 effect_denied / 2 tool_results_committed
    // / 3 intent。reason 复刻 legacy owner-denied 形状（actions.rs 出处：
    // "(owner): owner denied"，无 DENIED_GUIDANCE——后者只属于 live turn
    // 即时 denial 分支，spec §5.3.2）。
    let tool_call_id = effect.tool_call_id.clone().unwrap_or_default();
    let denied_content = crate::turn::denied_resume_content("(owner): owner denied");
    let denied_result = canonical_error_result(&tool_call_id, denied_content);
    let overlay = [(perm.ordinal, denied_result.clone(), "denied".to_string())];
    let closeout = assemble_closeout(snap, &perm.batch_id, &overlay);
    let mut events = vec![
        NewEvent {
            kind: super::EV_PERMISSION_RESOLVED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "permission_id": permission_id,
                "decision": "deny",
                "actor": actor,
                "ordinal": perm.ordinal,
            }),
        },
        NewEvent {
            kind: super::EV_EFFECT_DENIED.into(),
            turn_id: Some(turn_id.clone()),
            payload: json!({
                "effect_id": perm.effect_id,
                "permission_id": permission_id,
                "ordinal": perm.ordinal,
            }),
        },
    ];
    let mut mutations = vec![
        Mutation::UpdatePermission {
            permission_id: permission_id.clone(),
            state: "denied".into(),
            decision: Some("deny".into()),
            decision_actor: actor,
            scope: "once".into(),
            reason: None,
            decision_event_ordinal: 0,
            decision_wall_ms: wall,
        },
        Mutation::UpdateEffect {
            effect_id: perm.effect_id.clone(),
            state: "denied".into(),
            current_attempt_no: effect.current_attempt_no,
            outcome_json: Some(json!({"outcome": "denied"})),
            terminal_error_code: Some("owner_denied".into()),
            updated_event_ordinal: 1,
            updated_wall_ms: wall,
        },
        Mutation::UpdateBatchItem {
            batch_id: perm.batch_id.clone(),
            ordinal: perm.ordinal,
            status: "denied".into(),
            effect_id: None,
            result_class: Some("denied".into()),
            result_json: None,
            canonical_result_json: Some(denied_result),
            placeholder_reason: None,
            updated_event_ordinal: 1,
        },
    ];
    for it in &closeout {
        if it.placeholder {
            mutations.push(Mutation::UpdateBatchItem {
                batch_id: perm.batch_id.clone(),
                ordinal: it.ordinal,
                status: "not_started".into(),
                effect_id: None,
                result_class: Some("not_started".into()),
                result_json: None,
                canonical_result_json: Some(it.canonical_result.clone()),
                placeholder_reason: Some("permission_interrupt_tail".into()),
                updated_event_ordinal: 2,
            });
        }
    }
    let (tail_events, tail_mutations, _, _) = closeout_batch_tail(
        project_id,
        turn,
        &perm.batch_id,
        &closeout,
        true,
        wall,
        2,
        turn.next_message_seq,
    );
    events.extend(tail_events);
    mutations.extend(tail_mutations);
    DecisionBatch::accepted(events, mutations)
}

// ---------- CancelTurn（R2-P4，spec §5.2） ----------

/// cancel 纯状态机五态矩阵（spec §5.2 原文实现，无 legacy oracle 不声称
/// parity——kernel-mode 新语义）。核心不变量：cancel intent 一旦 commit，
/// 后续任何 completion winner 不得把 turn 复活为 succeeded——前向转移
/// 闸在 decide_complete_model/decide_complete_tool 读 cancel_intent_seq。
///
/// cancelling 建模为 additive 旗标列不是 state 词表成员（0090 CHECK
/// 不可 additive 扩展——OBS-T2-1 同型）：生命状态（in-flight 工作怎么
/// 收尾）与取消意图（不许前向转移）是正交事实，列方案机械上更真。
fn decide_cancel_turn(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(turn_id) = str_field(&cmd.payload, "turn_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(turn) = snap.turns.get(&turn_id) else {
        return DecisionBatch::rejected("unknown_turn");
    };
    let wall = cmd.received_wall_ms;
    let reason = cmd.payload["reason"].as_str().unwrap_or("owner_cancel");
    // terminal/已 cancelling：幂等回显（command idempotency 纪律——
    // cancel 多按一次不产生新事实）。
    if turn.state == "terminal" || turn.cancel_intent_seq.is_some() {
        return DecisionBatch::accepted(Vec::new(), Vec::new());
    }
    let intent_event = || NewEvent {
        kind: super::EV_TURN_CANCEL_COMMITTED.into(),
        turn_id: Some(turn_id.clone()),
        payload: json!({
            "turn_id": turn_id,
            "reason": reason,
            "actor": cmd.payload["actor"].as_str().unwrap_or("owner"),
        }),
    };
    let _ = project_id;
    match turn.state.as_str() {
        "model_effect_active" => {
            // intent+旗标置位——in-flight model effect 由 worker 反压
            // （StreamSink false→Interrupted completion）或 lease expiry
            // 收紧路径收尾；completion 到达时 complete_model 闸统一
            // terminal interrupted（自然完成也不得复活）。
            DecisionBatch::accepted(
                vec![intent_event()],
                vec![Mutation::UpdateTurnCancelIntent {
                    turn_id: turn_id.clone(),
                    updated_wall_ms: wall,
                }],
            )
        }
        "permission_wait" => {
            // 直接 terminal interrupted；pending permission 置 cancelled
            // 不再可决；permission_wait 的 effect 未 started→cancelled
            // 终态（词表 0090 已含）；batch 全部未决 item→not_started。
            let Some(perm) = snap
                .permissions
                .values()
                .find(|p| p.turn_id == turn_id && p.state == "pending")
            else {
                return DecisionBatch::rejected("precondition_failed");
            };
            let mut events = vec![intent_event()];
            events.push(NewEvent {
                kind: super::EV_TURN_TERMINAL.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "turn_id": turn_id,
                    "outcome": "interrupted",
                    "reason": format!("cancelled:{reason}"),
                }),
            });
            let mut mutations = vec![
                Mutation::UpdateTurnCancelIntent {
                    turn_id: turn_id.clone(),
                    updated_wall_ms: wall,
                },
                Mutation::UpdatePermission {
                    permission_id: perm.permission_id.clone(),
                    state: "cancelled".into(),
                    decision: None,
                    decision_actor: "owner".into(),
                    scope: String::new(),
                    reason: Some(format!("cancelled:{reason}")),
                    decision_event_ordinal: 1,
                    decision_wall_ms: wall,
                },
                Mutation::UpdateEffect {
                    effect_id: perm.effect_id.clone(),
                    state: "cancelled".into(),
                    current_attempt_no: 0,
                    outcome_json: Some(json!({"outcome": "cancelled"})),
                    terminal_error_code: Some("cancelled".into()),
                    updated_event_ordinal: 1,
                    updated_wall_ms: wall,
                },
                Mutation::UpdateTurnState {
                    turn_id: turn_id.clone(),
                    state: "terminal".into(),
                    terminal_outcome: Some("interrupted".into()),
                    terminal_reason: Some(format!("cancelled:{reason}")),
                    continuation_index: turn.continuation_index,
                    round: turn.round,
                    next_message_seq: turn.next_message_seq,
                    active_batch_id: turn.active_batch_id.clone(),
                    updated_event_ordinal: 1,
                    updated_wall_ms: wall,
                },
            ];
            // 批内未终局 item 全部 not_started（spec：未 started 的全部
            // not_started——tail 本就没 prepare 无占位需求）。
            for row in snap
                .batch_items
                .iter()
                .filter(|r| r.turn_id == turn_id)
                .collect::<Vec<_>>()
            {
                if matches!(
                    row.status.as_str(),
                    "queued" | "permission_wait" | "leased" | "running" | "pending"
                ) {
                    mutations.push(Mutation::UpdateBatchItem {
                        batch_id: row.batch_id.clone(),
                        ordinal: row.ordinal,
                        status: "not_started".into(),
                        effect_id: None,
                        result_class: Some("not_started".into()),
                        result_json: None,
                        canonical_result_json: None,
                        placeholder_reason: Some("cancelled".into()),
                        updated_event_ordinal: 1,
                    });
                }
            }
            DecisionBatch::accepted(events, mutations)
        }
        "tool_batch_active" => {
            // intent+旗标；未 started 的 effect 直接 cancelled 终态（不
            // lease 不执行——dispatcher 只派 pending，cancelled 终态结构性
            // 不可 lease）；在途 leased/running 跑完照常入账，closeout 闸
            // 负责全 terminal 后 interrupted 不发下轮 model intent。
            let mut mutations = vec![Mutation::UpdateTurnCancelIntent {
                turn_id: turn_id.clone(),
                updated_wall_ms: wall,
            }];
            for effect in snap.effects.values() {
                if effect.turn_id.as_deref() != Some(turn_id.as_str()) {
                    continue;
                }
                if effect.kind == "tool"
                    && matches!(effect.state.as_str(), "pending" | "permission_wait")
                {
                    mutations.push(Mutation::UpdateEffect {
                        effect_id: effect.effect_id.clone(),
                        state: "cancelled".into(),
                        current_attempt_no: effect.current_attempt_no,
                        outcome_json: Some(json!({"outcome": "cancelled"})),
                        terminal_error_code: Some("cancelled".into()),
                        updated_event_ordinal: 0,
                        updated_wall_ms: wall,
                    });
                }
            }
            for row in snap
                .batch_items
                .iter()
                .filter(|r| r.turn_id == turn_id)
                .collect::<Vec<_>>()
            {
                if matches!(row.status.as_str(), "queued" | "permission_wait") {
                    mutations.push(Mutation::UpdateBatchItem {
                        batch_id: row.batch_id.clone(),
                        ordinal: row.ordinal,
                        status: "not_started".into(),
                        effect_id: None,
                        result_class: Some("not_started".into()),
                        result_json: None,
                        canonical_result_json: None,
                        placeholder_reason: Some("cancelled".into()),
                        updated_event_ordinal: 0,
                    });
                }
            }
            DecisionBatch::accepted(vec![intent_event()], mutations)
        }
        "recovery_wait" => {
            // 直接 terminal；open recovery item resolved(cancelled)——
            // owner 不再需要决策。
            let mut events = vec![intent_event()];
            events.push(NewEvent {
                kind: super::EV_TURN_TERMINAL.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "turn_id": turn_id,
                    "outcome": "interrupted",
                    "reason": format!("cancelled:{reason}"),
                }),
            });
            let mut mutations = vec![
                Mutation::UpdateTurnCancelIntent {
                    turn_id: turn_id.clone(),
                    updated_wall_ms: wall,
                },
                Mutation::UpdateTurnState {
                    turn_id: turn_id.clone(),
                    state: "terminal".into(),
                    terminal_outcome: Some("interrupted".into()),
                    terminal_reason: Some(format!("cancelled:{reason}")),
                    continuation_index: turn.continuation_index,
                    round: turn.round,
                    next_message_seq: turn.next_message_seq,
                    active_batch_id: turn.active_batch_id.clone(),
                    updated_event_ordinal: 1,
                    updated_wall_ms: wall,
                },
            ];
            for item in snap.recovery.values() {
                let item_turn = snap
                    .effects
                    .get(&item.effect_id)
                    .and_then(|e| e.turn_id.clone());
                if item_turn.as_deref() == Some(turn_id.as_str()) && item.state == "open" {
                    mutations.push(Mutation::ResolveRecoveryItem {
                        effect_id: item.effect_id.clone(),
                        resolution_json: json!({"decision": "cancelled", "reason": reason}),
                        resolved_event_ordinal: 1,
                        resolved_wall_ms: wall,
                    });
                }
            }
            DecisionBatch::accepted(events, mutations)
        }
        _ => DecisionBatch::rejected("precondition_failed"),
    }
}

/// R2-ACCEPT-2 前置 1：scan tightening terminalize 的 batch item 终态
/// 化。缺此投影永久不一致——turn terminal 而 item 挂 queued/running，
/// 且 closeout 的「全 item 终局才推进」不变量意外承担了阻断承重
/// （正确性靠巧合非设计）。终态纪律与 CancelTurn 同型：未 started
/// not_started；在途（running）行按 scan 分类诚实落 failed——
/// outcome_unknown 的副作用真相是不知道，item 不洗白。
fn tightening_terminalize_batch_items(
    snap: &DeciderSnapshot,
    turn_id: &str,
    expired_effect_id: &str,
    event_ordinal: usize,
    out: &mut Vec<Mutation>,
) {
    for row in snap
        .batch_items
        .iter()
        .filter(|r| r.turn_id == turn_id)
        .collect::<Vec<_>>()
    {
        let terminal = matches!(
            row.status.as_str(),
            "succeeded" | "failed" | "denied" | "not_started" | "unsupported"
        );
        if terminal {
            continue;
        }
        let is_expired = row.effect_id.as_deref() == Some(expired_effect_id);
        let (status, result_class) = if is_expired {
            ("failed", "outcome_unknown")
        } else {
            ("not_started", "not_started")
        };
        out.push(Mutation::UpdateBatchItem {
            batch_id: row.batch_id.clone(),
            ordinal: row.ordinal,
            status: status.into(),
            effect_id: None,
            result_class: Some(result_class.into()),
            result_json: None,
            canonical_result_json: None,
            placeholder_reason: Some("cancelled:lease_expiry".into()),
            updated_event_ordinal: event_ordinal,
        });
    }
}

// ---------- ScanRecovery / ResolveRecovery（P4，spec §6.5） ----------

/// recovery_id deterministic derivation（spec v1.2：仅首建派生，复活不重派）。
pub fn recovery_id_of(project_id: &str, effect_id: &str) -> String {
    crate::kernel::canon::kernel_id("krec_", &[json!(project_id), json!(effect_id)], 32)
}

/// R2-P4 F2 冻结值（notes/r2p4-freeze-points.md）：cancelling 态 in-flight
/// effect 的 heartbeat 收紧超时=10s（spec §5.2 建议区间 10-15s 取下限）。
/// 进 cancelling 后有效 expiry 收紧为 min(lease_expires, 心跳基底+10s)——
/// 心跳基底=last_heartbeat（曾心跳）或 leased_wall（从未心跳）。
pub const CANCELLING_HEARTBEAT_TIMEOUT_MS: i64 = 10_000;

/// spec §6.5 deterministic 分类表——扫描只在 runtime startup 运行，永不
/// supersede 当前 process_incarnation 的 attempt（spec §3.6）。全部
/// 分类写入在同一个 command transaction（spec §6.3 纪律 a：扫描中途
/// 崩溃在结构上等于扫描未发生，不存在半扫描态）。
///
/// 分类确定性：effects 按 effect_id 字典序遍历——相同 snapshot 必出
/// 相同事件序（pure decider 合同）。
fn decide_scan_recovery(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let incarnation = cmd.process_incarnation.clone();
    if incarnation.is_empty() {
        return DecisionBatch::rejected("malformed_payload");
    }
    let wall = cmd.received_wall_ms;
    let mut effects: Vec<&super::schema::EffectRow> = snap.effects.values().collect();
    effects.sort_by(|a, b| a.effect_id.cmp(&b.effect_id));
    let mut events: Vec<NewEvent> = Vec::new();
    let mut mutations: Vec<Mutation> = Vec::new();
    for effect in effects {
        if effect.state != "leased" && effect.state != "running" {
            // pending 无 lease attempt：可重新 dispatch——这不是 retry，
            // 副作用从未 lease（spec §6.5 行 1），dispatcher 自然拾起，
            // 扫描不写任何事实。
            continue;
        }
        let attempt_id = attempt_id_of(project_id, &effect.effect_id, effect.current_attempt_no);
        let Some(attempt) = snap.attempts.get(&attempt_id) else {
            continue;
        };
        // R2-P4 lease expiry 矩阵（spec §5.3，F1：ExpireLeaseScan 并入
        // 本扫描循环——单扫描器无分类竞态面）：
        // - 跨 incarnation（startup/重启路径）：attempt 所属进程已死，
        //   按 witness 分类表全量分类（既有语义不变）。
        // - 同 incarnation（live 周期扫描）：只有 lease 过期才分类——
        //   未过期的心跳窗内 attempt 不动（spec §5.3 分类表行 3）。
        //   过期+无 start witness→supersede+redispatch；过期+started→
        //   outcome_unknown 不 retry。判定只比较 scan 时刻快照：
        //   lease_expires 由 heartbeat 延展维护，回拨墙钟最多造成
        //   不 expire（保守正确），前跳过早 expire 由 start-witness
        //   保底不盲重放。
        let same_incarnation = attempt.lease_incarnation == incarnation;
        // cancelling 收紧（F2）：turn 在 cancelling 态时 in-flight effect
        // 不等原 lease 全长——有效 expiry 收紧。
        let tightening = effect
            .turn_id
            .as_ref()
            .and_then(|tid| snap.turns.get(tid))
            .is_some_and(|t| t.cancel_intent_seq.is_some());
        let effective_expiry = if tightening {
            let hb_base = if attempt.heartbeat_seq > 0 {
                attempt.last_heartbeat_wall_ms
            } else {
                attempt.leased_wall_ms
            };
            attempt
                .lease_expires_wall_ms
                .min(hb_base + CANCELLING_HEARTBEAT_TIMEOUT_MS)
        } else {
            attempt.lease_expires_wall_ms
        };
        // 过期边界：scan_wall 严格大于 expires 才算过期——恰在 expires
        // 时刻 lease 仍有效（与 heartbeat 延展 max 语义对齐）。
        let expired = wall > effective_expiry;
        if same_incarnation && !expired {
            continue;
        }
        match attempt.state.as_str() {
            "leased" => {
                // start witness 缺席 + worker 契约（start ack 前无 I/O）=
                // 结构性 not-started 证明，不是猜测（spec §6.5 行 2）。
                // supersede + 回 pending 允许新 lease；model reservation
                // 必须在同一 recovery transaction 写 usage_voided——void
                // 是新事实不是改写（R1C-C2-MODEL mandatory 行）。
                let base = events.len();
                events.push(NewEvent {
                    kind: super::EV_EFFECT_OUTCOME_CLASSIFIED.into(),
                    turn_id: effect.turn_id.clone(),
                    payload: json!({
                        "effect_id": effect.effect_id,
                        "attempt_id": attempt.attempt_id,
                        "classification": "not_started_redispatch",
                        "evidence": "start_witness_absent",
                    }),
                });
                mutations.push(Mutation::UpdateAttempt {
                    attempt_id: attempt.attempt_id.clone(),
                    state: "superseded".into(),
                    started_wall_ms: None,
                    completed_wall_ms: None,
                    updated_event_ordinal: base,
                });
                if tightening {
                    // spec §5.2 model_effect_active 行：cancelling 态的
                    // expiry 分类后 terminal interrupted——redispatch 被
                    // cancel intent 否决（再 lease 即违背「不得复活」），
                    // 未 start 无副作用故 effect cancelled 终态诚实。
                    mutations.push(Mutation::UpdateEffect {
                        effect_id: effect.effect_id.clone(),
                        state: "cancelled".into(),
                        current_attempt_no: effect.current_attempt_no,
                        outcome_json: Some(json!({"outcome": "cancelled"})),
                        terminal_error_code: Some("cancelled".into()),
                        updated_event_ordinal: base,
                        updated_wall_ms: wall,
                    });
                    if let Some(tid) = effect.turn_id.clone() {
                        if let Some(turn) = snap.turns.get(&tid) {
                            if turn.state != "terminal" {
                                events.push(NewEvent {
                                    kind: super::EV_TURN_TERMINAL.into(),
                                    turn_id: Some(tid.clone()),
                                    payload: json!({
                                        "turn_id": tid,
                                        "outcome": "interrupted",
                                        "reason": "cancelled:lease_expiry",
                                    }),
                                });
                                let ord = events.len() - 1;
                                mutations.push(Mutation::UpdateTurnState {
                                    turn_id: tid.clone(),
                                    state: "terminal".into(),
                                    terminal_outcome: Some("interrupted".into()),
                                    terminal_reason: Some("cancelled:lease_expiry".into()),
                                    continuation_index: turn.continuation_index,
                                    round: turn.round,
                                    next_message_seq: turn.next_message_seq,
                                    active_batch_id: turn.active_batch_id.clone(),
                                    updated_event_ordinal: ord,
                                    updated_wall_ms: wall,
                                });
                                tightening_terminalize_batch_items(
                                    snap,
                                    &tid,
                                    &effect.effect_id,
                                    ord,
                                    &mut mutations,
                                );
                            }
                        }
                    }
                } else {
                    mutations.push(Mutation::UpdateEffect {
                        effect_id: effect.effect_id.clone(),
                        state: "pending".into(),
                        current_attempt_no: effect.current_attempt_no,
                        outcome_json: None,
                        terminal_error_code: None,
                        updated_event_ordinal: base,
                        updated_wall_ms: wall,
                    });
                }
                if effect.kind == "model_request" {
                    let usage_entry_id =
                        usage_entry_id_of(project_id, &effect.effect_id, &attempt.attempt_id);
                    let has_reserved = snap
                        .usage
                        .iter()
                        .any(|u| u.usage_entry_id == usage_entry_id && u.state == "reserved");
                    if has_reserved {
                        events.push(NewEvent {
                            kind: super::EV_USAGE_VOIDED.into(),
                            turn_id: effect.turn_id.clone(),
                            payload: json!({
                                "usage_entry_id": usage_entry_id,
                                "effect_id": effect.effect_id,
                                "attempt_id": attempt.attempt_id,
                                "reason": "not_started_redispatch",
                            }),
                        });
                        let void_ordinal = events.len() - 1;
                        mutations.push(Mutation::UpdateUsageEntry {
                            usage_entry_id,
                            state: "voided".into(),
                            actual_model: None,
                            prompt_known: false,
                            completion_known: false,
                            prompt_tokens: None,
                            completion_tokens: None,
                            cost_known: false,
                            cost_millicents: None,
                            price_basis: None,
                            evidence_json: json!({"void": "not_started_redispatch"}),
                            updated_event_ordinal: void_ordinal,
                            updated_wall_ms: wall,
                        });
                    }
                }
            }
            "started" => {
                // start witness 在、winner completion 缺席 = outcome_unknown。
                // process death/lease expiry/timeout 都不是副作用未发生的
                // 证据（spec §6.4）——不自动 retry、不 continuation。
                let base = events.len();
                let recovery_id = recovery_id_of(project_id, &effect.effect_id);
                events.push(NewEvent {
                    kind: super::EV_EFFECT_OUTCOME_CLASSIFIED.into(),
                    turn_id: effect.turn_id.clone(),
                    payload: json!({
                        "effect_id": effect.effect_id,
                        "attempt_id": attempt.attempt_id,
                        "classification": "outcome_unknown",
                        "evidence": "start_witness_present_no_winner_completion",
                    }),
                });
                events.push(NewEvent {
                    kind: super::EV_RECOVERY_REQUIRED.into(),
                    turn_id: effect.turn_id.clone(),
                    payload: json!({
                        "recovery_id": recovery_id,
                        "effect_id": effect.effect_id,
                        "attempt_id": attempt.attempt_id,
                        "kind": effect.kind,
                        "required_action": "owner_resolution_required",
                    }),
                });
                mutations.push(Mutation::UpdateEffect {
                    effect_id: effect.effect_id.clone(),
                    state: "outcome_unknown".into(),
                    current_attempt_no: effect.current_attempt_no,
                    outcome_json: None,
                    terminal_error_code: None,
                    updated_event_ordinal: base,
                    updated_wall_ms: wall,
                });
                if tightening {
                    // spec §5.2：cancelling 态的 expiry 分类后 terminal
                    // interrupted——owner 已经做了 cancel 这个决定，不再
                    // 需要 recovery 决策。effect 保持 outcome_unknown
                    // 终态 honest（不洗白为 cancelled——副作用真相是
                    // 不知道）；usage explicit unknown settle 下方照常。
                    events.retain(|e| {
                        !(e.kind == super::EV_RECOVERY_REQUIRED
                            && e.payload["effect_id"].as_str() == Some(effect.effect_id.as_str()))
                    });
                    if let Some(tid) = effect.turn_id.clone() {
                        if let Some(turn) = snap.turns.get(&tid) {
                            if turn.state != "terminal" {
                                events.push(NewEvent {
                                    kind: super::EV_TURN_TERMINAL.into(),
                                    turn_id: Some(tid.clone()),
                                    payload: json!({
                                        "turn_id": tid,
                                        "outcome": "interrupted",
                                        "reason": "cancelled:lease_expiry_outcome_unknown",
                                    }),
                                });
                                let ord = events.len() - 1;
                                mutations.push(Mutation::UpdateTurnState {
                                    turn_id: tid.clone(),
                                    state: "terminal".into(),
                                    terminal_outcome: Some("interrupted".into()),
                                    terminal_reason: Some(
                                        "cancelled:lease_expiry_outcome_unknown".into(),
                                    ),
                                    continuation_index: turn.continuation_index,
                                    round: turn.round,
                                    next_message_seq: turn.next_message_seq,
                                    active_batch_id: turn.active_batch_id.clone(),
                                    updated_event_ordinal: ord,
                                    updated_wall_ms: wall,
                                });
                                tightening_terminalize_batch_items(
                                    snap,
                                    &tid,
                                    &effect.effect_id,
                                    ord,
                                    &mut mutations,
                                );
                            }
                        }
                    }
                } else {
                    mutations.push(Mutation::UpsertRecoveryOpen {
                        recovery_id,
                        effect_id: effect.effect_id.clone(),
                        turn_id: effect.turn_id.clone(),
                        evidence_json: json!({
                            "classification": "outcome_unknown",
                            "attempt_id": attempt.attempt_id,
                            "attempt_no": attempt.attempt_no,
                            "lease_incarnation": attempt.lease_incarnation,
                            "started_wall_ms": attempt.started_wall_ms,
                        }),
                        opened_event_ordinal: base + 1,
                        opened_wall_ms: wall,
                    });
                }
                // R2-FIX-2（R2-ACCEPT-1 concern 2）：outcome_unknown 的 model
                // reservation 同事务写 usage_settled explicit unknown——
                // worker 死透时 completion 永不到达，loser settle 路径救不
                // 了，entry 永久 reserved 即幽灵预占实现版（spec §4.1 裁决
                // 要 terminalize 的对象；r2-p2-live-unknown-adjudication.md
                // 明文 crash outcome_unknown 属 explicit-unknown settle
                // 路径）。void 不可——start witness 在，副作用可能已发生；
                // unknown 方向不编造 token/cost，budget_uncertain 强制可见。
                if effect.kind == "model_request" {
                    let usage_entry_id =
                        usage_entry_id_of(project_id, &effect.effect_id, &attempt.attempt_id);
                    let has_reserved = snap
                        .usage
                        .iter()
                        .any(|u| u.usage_entry_id == usage_entry_id && u.state == "reserved");
                    if has_reserved {
                        events.push(NewEvent {
                            kind: super::EV_USAGE_SETTLED.into(),
                            turn_id: effect.turn_id.clone(),
                            payload: json!({
                                "usage_entry_id": usage_entry_id,
                                "effect_id": effect.effect_id,
                                "attempt_id": attempt.attempt_id,
                                "prompt_known": false,
                                "completion_known": false,
                                "budget_uncertain": true,
                                "settle_reason": "outcome_unknown_scan",
                            }),
                        });
                        let settle_ordinal = events.len() - 1;
                        mutations.push(Mutation::UpdateUsageEntry {
                            usage_entry_id,
                            state: "settled".into(),
                            actual_model: None,
                            prompt_known: false,
                            completion_known: false,
                            prompt_tokens: None,
                            completion_tokens: None,
                            cost_known: false,
                            cost_millicents: None,
                            price_basis: None,
                            evidence_json: json!({
                                "explicit_unknown": true,
                                "budget_uncertain": true,
                                "settle_reason": "outcome_unknown_scan",
                                "start_witness": "present",
                            }),
                            updated_event_ordinal: settle_ordinal,
                            updated_wall_ms: wall,
                        });
                    }
                }
            }
            // completed/expired/superseded/rejected/abandoned 都已有终态
            // 事实——扫描不重分类（spec §6.5 行 4 同精神）。
            _ => {}
        }
    }
    // spec §4.2 幽灵预占自然层：final 终扫写 kernel_runtime_stopped
    // fact——runtime 死活的最强证据形态，会计展示面区分活跃/残留
    // 的依据。终扫的分类事件与 stopped fact 同 batch 同事务：残骸
    // terminalize 与死亡证明原子——重启扫描永远不会把已终扫的
    // 残留再当幽灵（分类后无 leased/running 行剩存）。
    if cmd.payload.get("final").and_then(|v| v.as_bool()) == Some(true) {
        events.push(NewEvent {
            kind: super::EV_KERNEL_RUNTIME_STOPPED.into(),
            turn_id: None,
            payload: json!({
                "process_incarnation": incarnation,
                "classified_effects": mutations.len(),
            }),
        });
    }
    DecisionBatch::accepted(events, mutations)
}

/// spec §6.5 ResolveRecovery 三 decision。pure command：不在 decider 内
/// 读文件/调 reconcile——evidence 由 harness/owner 在 command 外收集
/// 作为 payload 提交，decider 只做纯验证（spec 原文纪律）。
fn decide_resolve_recovery(
    snap: &DeciderSnapshot,
    project_id: &str,
    cmd: &CommandEnvelope,
) -> DecisionBatch {
    let Some(effect_id) = str_field(&cmd.payload, "effect_id") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(decision) = str_field(&cmd.payload, "decision") else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let Some(effect) = snap.effects.get(&effect_id) else {
        return DecisionBatch::rejected("unknown_recovery");
    };
    let Some(item) = snap.recovery.get(&effect_id) else {
        return DecisionBatch::rejected("unknown_recovery");
    };
    if item.state != "open" || effect.state != "outcome_unknown" {
        return DecisionBatch::rejected("unknown_recovery");
    }
    let reason = cmd.payload["reason"].as_str().unwrap_or("").to_string();
    // abandon/retry 的 reason 必填非空（spec §6.5：与 legacy owner
    // resolution 纪律一致）；confirm_observed 可省略。
    if decision != "confirm_observed" && reason.is_empty() {
        return DecisionBatch::rejected("missing_reason");
    }
    let wall = cmd.received_wall_ms;
    let recovery_id = item.recovery_id.clone();
    let resolution_json = json!({
        "decision": decision,
        "reason": reason,
        "evidence": cmd.payload["evidence"].clone(),
        "actor": cmd.payload["actor"].as_str().unwrap_or("owner"),
    });
    match decision.as_str() {
        "confirm_observed" => {
            // 只接受 fixture_write_file tool effect（spec §6.5 表：
            // model_request 的 confirm 是 unsupported）。
            if effect.kind != "tool"
                || effect.input_json["tool_name"].as_str() != Some("fixture_write_file")
            {
                return DecisionBatch::rejected("unsupported_retry");
            }
            // evidence 纯验证：sha256/byte_len 与 frozen input 完全一致——
            // mismatch/missing/unreadable 都不是 success（spec §6.4）。
            let frozen = &effect.input_json["input"];
            let ev = &cmd.payload["evidence"];
            if ev["sha256"].as_str() != frozen["expected_sha256"].as_str()
                || ev["byte_len"].as_u64() != frozen["expected_byte_len"].as_u64()
                || ev["sha256"].as_str().is_none()
            {
                return DecisionBatch::rejected("evidence_mismatch");
            }
            let turn_id = effect.turn_id.clone().unwrap_or_default();
            let Some(turn) = snap.turns.get(&turn_id) else {
                return DecisionBatch::rejected("stale_effect");
            };
            let Some(batch_id) = effect.batch_id.clone() else {
                return DecisionBatch::rejected("malformed_observation");
            };
            let Some(ordinal) = effect.batch_ordinal else {
                return DecisionBatch::rejected("malformed_observation");
            };
            let tool_call_id = effect.tool_call_id.clone().unwrap_or_default();
            // deterministic success output shape 重建（spec §6.5：result
            // 由 fixture 的 deterministic success output shape 重建，
            // event lineage 标明 recovered_confirmed——recovery lineage
            // 留在 events，不拼进 success result 伪装 legacy 形状）。
            let success_output = json!({
                "written": frozen["path"].as_str().unwrap_or(""),
                "bytes": frozen["expected_byte_len"].as_u64().unwrap_or(0),
                "sha256": frozen["expected_sha256"].as_str().unwrap_or(""),
            });
            let canonical_result =
                canonical_success_result(&tool_call_id, "fixture_write_file", &success_output);
            let overlay = [(ordinal, canonical_result.clone(), "succeeded".to_string())];
            let closeout = assemble_closeout(snap, &batch_id, &overlay);
            // 事件序：0 recovery_resolved / 1 effect_finished(recovered_confirmed)
            // / 2 tool_results_committed / 3 intent。
            let mut events = vec![
                NewEvent {
                    kind: super::EV_RECOVERY_RESOLVED.into(),
                    turn_id: Some(turn_id.clone()),
                    payload: json!({
                        "recovery_id": recovery_id,
                        "effect_id": effect_id,
                        "decision": "confirm_observed",
                        "evidence": cmd.payload["evidence"].clone(),
                    }),
                },
                NewEvent {
                    kind: super::EV_EFFECT_FINISHED.into(),
                    turn_id: Some(turn_id.clone()),
                    payload: json!({
                        "effect_id": effect_id,
                        "outcome": "succeeded",
                        "recovered_confirmed": true,
                    }),
                },
            ];
            let mut mutations = vec![
                Mutation::ResolveRecoveryItem {
                    effect_id: effect_id.clone(),
                    resolution_json: resolution_json.clone(),
                    resolved_event_ordinal: 0,
                    resolved_wall_ms: wall,
                },
                Mutation::UpdateEffect {
                    effect_id: effect_id.clone(),
                    state: "succeeded".into(),
                    current_attempt_no: effect.current_attempt_no,
                    outcome_json: Some(json!({"outcome":"succeeded","recovered_confirmed":true})),
                    terminal_error_code: None,
                    updated_event_ordinal: 1,
                    updated_wall_ms: wall,
                },
                Mutation::UpdateBatchItem {
                    batch_id: batch_id.clone(),
                    ordinal,
                    status: "succeeded".into(),
                    effect_id: None,
                    result_class: Some("success".into()),
                    result_json: Some(
                        json!({"status":"ok","output":success_output,"recovered_confirmed":true}),
                    ),
                    canonical_result_json: Some(canonical_result),
                    placeholder_reason: None,
                    updated_event_ordinal: 1,
                },
            ];
            for it in &closeout {
                if it.placeholder {
                    mutations.push(Mutation::UpdateBatchItem {
                        batch_id: batch_id.clone(),
                        ordinal: it.ordinal,
                        status: "not_started".into(),
                        effect_id: None,
                        result_class: Some("not_started".into()),
                        result_json: None,
                        canonical_result_json: Some(it.canonical_result.clone()),
                        placeholder_reason: Some("permission_interrupt_tail".into()),
                        updated_event_ordinal: 2,
                    });
                }
            }
            let batch_permissioned = snap
                .permissions
                .values()
                .any(|p| p.batch_id == batch_id && p.turn_id == turn_id);
            let (tail_events, tail_mutations, _, _) = closeout_batch_tail(
                project_id,
                turn,
                &batch_id,
                &closeout,
                batch_permissioned,
                wall,
                2,
                turn.next_message_seq,
            );
            events.extend(tail_events);
            mutations.extend(tail_mutations);
            DecisionBatch::accepted(events, mutations)
        }
        "retry_same_resolution" => {
            // 至多一次（spec §6.5）：再次 unknown 后只能 abandon/confirm——
            // living row 复活过（reopen_count>=1）即禁第二次 retry。
            if item.reopen_count >= 1 {
                return DecisionBatch::rejected("unsupported_retry");
            }
            // effect 回 pending：dispatcher 按原 resolution/idempotency key
            // 重新 lease（attempt_no+1，retry_class 由 lease 派生
            // same_resolution_retry）；新 attempt 不得伪装原 attempt——
            // 序次由 append-only events 与 attempt_no 唯一区分。
            let events = vec![NewEvent {
                kind: super::EV_RECOVERY_RESOLVED.into(),
                turn_id: effect.turn_id.clone(),
                payload: json!({
                    "recovery_id": recovery_id,
                    "effect_id": effect_id,
                    "decision": "retry_same_resolution",
                    "reason": reason,
                }),
            }];
            DecisionBatch::accepted(
                events,
                vec![
                    Mutation::ResolveRecoveryItem {
                        effect_id: effect_id.clone(),
                        resolution_json: resolution_json.clone(),
                        resolved_event_ordinal: 0,
                        resolved_wall_ms: wall,
                    },
                    Mutation::UpdateEffect {
                        effect_id: effect_id.clone(),
                        state: "pending".into(),
                        current_attempt_no: effect.current_attempt_no,
                        outcome_json: None,
                        terminal_error_code: None,
                        updated_event_ordinal: 0,
                        updated_wall_ms: wall,
                    },
                ],
            )
        }
        "abandon" => {
            let turn_id = effect.turn_id.clone().unwrap_or_default();
            let Some(turn) = snap.turns.get(&turn_id) else {
                return DecisionBatch::rejected("stale_effect");
            };
            if effect.kind == "model_request" {
                // model abandon（spec §6.5 表）：turn terminal interrupted/
                // abandoned——不得凭空补 assistant output，也不得把 unknown
                // 当空回复继续。
                let events = vec![
                    NewEvent {
                        kind: super::EV_RECOVERY_RESOLVED.into(),
                        turn_id: Some(turn_id.clone()),
                        payload: json!({
                            "recovery_id": recovery_id,
                            "effect_id": effect_id,
                            "decision": "abandon",
                            "reason": reason,
                        }),
                    },
                    NewEvent {
                        kind: super::EV_EFFECT_RETIRED.into(),
                        turn_id: Some(turn_id.clone()),
                        payload: json!({
                            "effect_id": effect_id,
                            "outcome": "abandoned",
                        }),
                    },
                    NewEvent {
                        kind: super::EV_TURN_TERMINAL.into(),
                        turn_id: Some(turn_id.clone()),
                        payload: json!({
                            "outcome": "abandoned",
                            "reason": "owner_abandoned_recovery",
                            "final_text": Value::Null,
                        }),
                    },
                ];
                return DecisionBatch::accepted(
                    events,
                    vec![
                        Mutation::ResolveRecoveryItem {
                            effect_id: effect_id.clone(),
                            resolution_json: resolution_json.clone(),
                            resolved_event_ordinal: 0,
                            resolved_wall_ms: wall,
                        },
                        Mutation::UpdateEffect {
                            effect_id: effect_id.clone(),
                            state: "abandoned".into(),
                            current_attempt_no: effect.current_attempt_no,
                            outcome_json: Some(json!({"outcome":"abandoned"})),
                            terminal_error_code: Some("owner_abandoned".into()),
                            updated_event_ordinal: 1,
                            updated_wall_ms: wall,
                        },
                        Mutation::UpdateTurnState {
                            turn_id: turn_id.clone(),
                            state: "terminal".into(),
                            terminal_outcome: Some("abandoned".into()),
                            terminal_reason: Some("owner_abandoned_recovery".into()),
                            continuation_index: turn.continuation_index,
                            round: turn.round,
                            next_message_seq: turn.next_message_seq,
                            active_batch_id: turn.active_batch_id.clone(),
                            updated_event_ordinal: 2,
                            updated_wall_ms: wall,
                        },
                    ],
                );
            }
            // tool abandon（spec §6.5）：canonical result 是 is_error=true
            // 的固定模板——不得说成功，也不得要求 replay；随后 continuation
            // 可继续，tail 仍 not_started 占位。
            let Some(batch_id) = effect.batch_id.clone() else {
                return DecisionBatch::rejected("malformed_observation");
            };
            let Some(ordinal) = effect.batch_ordinal else {
                return DecisionBatch::rejected("malformed_observation");
            };
            let tool_call_id = effect.tool_call_id.clone().unwrap_or_default();
            let abandoned_content = format!(
                "The owner abandoned this action (reason: {reason}). The original effect remains unknown: do not replay it or assume it succeeded."
            );
            let abandoned_result = canonical_error_result(&tool_call_id, abandoned_content);
            let overlay = [(ordinal, abandoned_result.clone(), "failed".to_string())];
            let closeout = assemble_closeout(snap, &batch_id, &overlay);
            // 事件序：0 recovery_resolved / 1 effect_retired / 2 tool_results
            // / 3 intent。batch item 状态词表无 abandoned——用 failed 承载
            // 执行面终态，result_class=abandoned 承载语义区分（DDL CHECK
            // 约束是词表边界，注释存档出处）。
            let mut events = vec![
                NewEvent {
                    kind: super::EV_RECOVERY_RESOLVED.into(),
                    turn_id: Some(turn_id.clone()),
                    payload: json!({
                        "recovery_id": recovery_id,
                        "effect_id": effect_id,
                        "decision": "abandon",
                        "reason": reason,
                    }),
                },
                NewEvent {
                    kind: super::EV_EFFECT_RETIRED.into(),
                    turn_id: Some(turn_id.clone()),
                    payload: json!({
                        "effect_id": effect_id,
                        "outcome": "abandoned",
                        "ordinal": ordinal,
                    }),
                },
            ];
            let mut mutations = vec![
                Mutation::ResolveRecoveryItem {
                    effect_id: effect_id.clone(),
                    resolution_json: resolution_json.clone(),
                    resolved_event_ordinal: 0,
                    resolved_wall_ms: wall,
                },
                Mutation::UpdateEffect {
                    effect_id: effect_id.clone(),
                    state: "abandoned".into(),
                    current_attempt_no: effect.current_attempt_no,
                    outcome_json: Some(json!({"outcome":"abandoned"})),
                    terminal_error_code: Some("owner_abandoned".into()),
                    updated_event_ordinal: 1,
                    updated_wall_ms: wall,
                },
                Mutation::UpdateBatchItem {
                    batch_id: batch_id.clone(),
                    ordinal,
                    status: "failed".into(),
                    effect_id: None,
                    result_class: Some("abandoned".into()),
                    result_json: None,
                    canonical_result_json: Some(abandoned_result),
                    placeholder_reason: None,
                    updated_event_ordinal: 1,
                },
            ];
            for it in &closeout {
                if it.placeholder {
                    mutations.push(Mutation::UpdateBatchItem {
                        batch_id: batch_id.clone(),
                        ordinal: it.ordinal,
                        status: "not_started".into(),
                        effect_id: None,
                        result_class: Some("not_started".into()),
                        result_json: None,
                        canonical_result_json: Some(it.canonical_result.clone()),
                        placeholder_reason: Some("permission_interrupt_tail".into()),
                        updated_event_ordinal: 2,
                    });
                }
            }
            let batch_permissioned = snap
                .permissions
                .values()
                .any(|p| p.batch_id == batch_id && p.turn_id == turn_id);
            let (tail_events, tail_mutations, _, _) = closeout_batch_tail(
                project_id,
                turn,
                &batch_id,
                &closeout,
                batch_permissioned,
                wall,
                2,
                turn.next_message_seq,
            );
            events.extend(tail_events);
            mutations.extend(tail_mutations);
            DecisionBatch::accepted(events, mutations)
        }
        _ => DecisionBatch::rejected("unsupported_retry"),
    }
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
        "permission_wait" => return DecisionBatch::rejected("permission_unresolved"),
        "succeeded" | "failed" | "denied" | "abandoned" | "retired" | "cancelled" => {
            return DecisionBatch::rejected("terminal_effect")
        }
        _ => return DecisionBatch::rejected("stale_effect"),
    }
    // INV-A1 显式授权 witness（R2 spec v1.5 §3.5.3 裁决：升实现不降措辞）。
    // 中央安全不变量必须在最后一道闸自我执行，不靠状态机上游不变式的
    // 传递论证——状态机不变式是证据，闸本身是执行，两者事故半径不同
    // （上游一个 bug 在隐含方案下直接击穿授权前置，显式 witness 方案下
    // 被本闸接住 fail-closed）。核验逻辑：
    //   1. effect 是否 permissioned 由本质分类决定（narrow_classify 重算
    //      input 的 Ask 类别），不读状态、不读 permission row——状态与
    //      行都可被上游 bug 绕过，分类是纯函数无法绕过。
    //   2. permissioned effect 必须存在 durable effect_authorized witness
    //      （seq < lease seq 由 snapshot 装载边界结构性保证，见 schema.rs
    //      authorized_effects 注释）。缺席即 fail-closed typed rejection，
    //      哪怕 effect.state 已是 pending（攻击面：绕过状态机的伪造
    //      mutation 使 state=pending 但 witness 从未写入）。
    // model effect 与 Allow 类 tool effect 无需 witness（无授权前置语义）。
    // R2-FIX-1（R2-ACCEPT-1 concern 1）：fs_write/fs_patch 真实毕业面统一
    // 要求 witness——两条合法来源：owner approve（approve_once 写入）或
    // 批决策期 rule-allowed 合成（authority=rule id+scope）。此前闸按
    // narrow_classify==Ask 判定而写面落 Unsupported 臂，结构性从不触发
    // （复审机验 decider.rs:927-945）。kind 判别是词表纯函数闸纯度不破。
    let requires_witness = effect.kind == "tool" && {
        let tool_name = effect.input_json["tool_name"].as_str().unwrap_or("");
        let input = &effect.input_json["input"];
        matches!(tool_name, "fs_write" | "fs_patch")
            || narrow_classify(tool_name, input) == NarrowClass::Ask
    };
    if requires_witness && !snap.authorized_effects.contains_key(&effect_id) {
        return DecisionBatch::rejected("missing_authorization_witness");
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
    // retry_class deterministic 派生（spec §6.5/DDL 词表）：owner
    // retry_same_resolution 的 resolution 还在 living row 上 →
    // same_resolution_retry；上一 attempt 被 scan supersede（无 start
    // witness 的 not-started 重派）→ not_started_redispatch；余 initial。
    // 序次历史在 append-only events——本派生只读 projection 当前态，
    // 与事件流一致因为复活清零 resolution 与 attempt 状态转换同事务。
    let retry_class = if snap.recovery.get(&effect_id).is_some_and(|r| {
        r.state == "resolved"
            && r.resolution_json
                .as_ref()
                .and_then(|j| j["decision"].as_str().map(str::to_string))
                .as_deref()
                == Some("retry_same_resolution")
    }) {
        "same_resolution_retry"
    } else if effect.current_attempt_no >= 1 {
        let prev_id = attempt_id_of(project_id, &effect_id, effect.current_attempt_no);
        if snap
            .attempts
            .get(&prev_id)
            .is_some_and(|a| a.state == "superseded")
        {
            "not_started_redispatch"
        } else if snap
            .attempts
            .get(&prev_id)
            .is_some_and(|a| a.state == "completed")
        {
            // spec §3.1.4：前置 attempt completed（worker 活着目击的失败）
            // 而 effect 重新 pending——唯一合法路径是 in-turn transport
            // retry（成功 completion effect 必 terminal 不可能再 lease；
            // owner recovery retry 已被上行 same_resolution_retry 捕获）。
            "in_turn_transport_retry"
        } else {
            "initial"
        }
    } else {
        "initial"
    };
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
            retry_class: retry_class.into(),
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
    // spec §3.9+§3.2.1：model effect 的 usage reservation 与 attempt
    // 同事务创建。R2 起是真估计（不再是 R1 骨架）：tiktoken cl100k 对
    // canonical request input 编码——与 legacy usage.rs:705-722 同一
    // 算法（usage_pure.rs 出处注释，byte-equal parity 依据）。
    let mut events = events;
    if effect.kind == "model_request" {
        let turn_id = effect.turn_id.clone().unwrap_or_default();
        let usage_entry_id = usage_entry_id_of(project_id, &effect_id, &attempt_id);
        let resolution = snap
            .turns
            .get(&turn_id)
            .map(|t| t.resolution_json.clone())
            .unwrap_or(Value::Null);
        let price = resolution["price"].clone();
        let output_limit = resolution["output_token_limit"].as_i64();

        // canonical input 重建：snapshot 消息（seq<=through_seq）+frozen
        // tail（materialize_wall_ms=本 lease 盖章时刻——worker 物化用同
        // 一值，估计对象与实发对象字节一致）。typed struct 序列化保持
        // byte-equal parity（usage_pure.rs 注释）。
        let estimate = estimate_model_request_tokens(snap, effect, &turn_id, &resolution, wall);
        let has_price =
            price["prompt_per_1k_mc"].is_i64() && price["completion_per_1k_mc"].is_i64();
        // legacy 分支语义逐字对齐：price+output_limit 齐才算估计与成本；
        // 缺任一 → reserved_mc=0/estimated NULL（legacy usage.rs:706）。
        let (estimated_prompt, completion_bound, reserved_mc, price_basis) =
            if has_price && output_limit.is_some() {
                let est_prompt = estimate as i64;
                let comp = output_limit.unwrap_or(0);
                let cost = super::usage_pure::cost_for(
                    price["prompt_per_1k_mc"].as_i64().unwrap_or(0),
                    price["completion_per_1k_mc"].as_i64().unwrap_or(0),
                    est_prompt.max(0) as u64,
                    comp.max(0) as u64,
                )
                .unwrap_or(i64::MAX);
                (
                    Some(est_prompt),
                    Some(comp),
                    cost,
                    Some(
                        json!({
                            "model_slot": resolution["model_slot"].as_str().unwrap_or("default"),
                            "prompt_per_1k_mc": price["prompt_per_1k_mc"],
                            "completion_per_1k_mc": price["completion_per_1k_mc"],
                        })
                        .to_string(),
                    ),
                )
            } else {
                (None, None, 0, None)
            };

        // ---- budget admission（spec §3.2.2）----
        // decider fast path 从 snapshot 算投影；writer 权威复核在 BEGIN
        // IMMEDIATE 事务内重读 live union（kernel-only 世界单写者串行
        // 使两者等价；跨 runtime union 复核随 P5 路由落地——此处结构
        // 已就位：同一纯函数 admission_fits 两路供数）。
        // 超预算=effect 不 lease，turn terminal(failed,budget_unavailable)
        // ——与 legacy 请求边界即时拒绝的分歧点 spec 已明示（kernel 是
        // admission 决策）。仅 estimated_prompt present 才查（legacy 同）。
        // union 合计只算一次——admission 判定与 pass 侧快照同源
        //（分离计算是 INV-MINE 静默发散族的典型温床）。
        let mut union_spent: i64 = snap
            .legacy_above_water
            .0
            .saturating_add(snap.epoch_baseline_mc);
        let mut union_in_flight: i64 = snap.legacy_above_water.1;
        for u in &snap.usage {
            if u.state == "settled" {
                union_spent = union_spent.saturating_add(u.cost_millicents.unwrap_or(0));
            } else if u.state == "reserved" {
                union_in_flight = union_in_flight.saturating_add(u.reserved_mc.unwrap_or(0));
            }
        }
        if let (Some(_), Some(cap)) = (estimated_prompt, resolution["budget_cap_mc"].as_i64()) {
            let spent = union_spent;
            let in_flight = union_in_flight;
            let projection = super::usage_pure::BudgetProjection {
                spent_mc: spent,
                in_flight_mc: in_flight,
            };
            if !super::usage_pure::admission_fits(&projection, reserved_mc, Some(cap)) {
                let counters = snap
                    .turns
                    .get(&turn_id)
                    .map(|t| (t.continuation_index, t.round, t.next_message_seq))
                    .unwrap_or((0, 0, 0));
                let (events, mutations) = budget_rejection_batch(
                    counters,
                    &turn_id,
                    &effect_id,
                    effect.current_attempt_no,
                    spent,
                    in_flight,
                    reserved_mc,
                    cap,
                    wall,
                );
                return DecisionBatch::accepted(events, mutations);
            }
        }

        // R2C-ADMIT-SNAPSHOT（spec v1.7 批次末追加，§307 行）：pass 侧
        // 同律——union 决策输入随事实落账，仅凭事实流可重建 admission
        // 输入重判同结论。decider fast-path 数字为 snapshot 视图；writer
        // 事务内权威复核后若 live union 漂移则以复核数字打补丁（writer
        // 是权威——legacy 行可跨 runtime 并行变动，snapshot 天然滞后）。
        // cap 缺席=admission 未运行，projection 为 Null 不编造。
        let admission_projection = if let (Some(_), Some(cap)) =
            (estimated_prompt, resolution["budget_cap_mc"].as_i64())
        {
            json!({
                "spent_mc": union_spent,
                "in_flight_mc": union_in_flight,
                "needed_mc": reserved_mc,
                "cap_mc": cap,
                "basis": "decider_snapshot",
            })
        } else {
            Value::Null
        };
        events.push(NewEvent {
            kind: super::EV_USAGE_RESERVED.into(),
            turn_id: effect.turn_id.clone(),
            payload: json!({
                "usage_entry_id": usage_entry_id,
                "effect_id": effect_id,
                "attempt_id": attempt_id,
                "estimated_prompt_tokens": estimated_prompt,
                "reserved_mc": reserved_mc,
                "admission_projection": admission_projection,
            }),
        });
        let usage_ordinal = events.len() - 1;
        mutations.push(Mutation::InsertUsageEntry {
            usage_entry_id,
            turn_id,
            effect_id: effect_id.clone(),
            attempt_id: attempt_id.clone(),
            state: "reserved".into(),
            reserved_mc: Some(reserved_mc),
            estimated_prompt_tokens: estimated_prompt,
            output_limit: completion_bound,
            actual_model: None,
            prompt_known: false,
            completion_known: false,
            prompt_tokens: None,
            completion_tokens: None,
            cost_known: false,
            cost_millicents: None,
            price_basis,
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
    // R2-ACCEPT-2 前置 3 裁决（公开推理链，复审者 delta 核验）：
    // leased 态 heartbeat 拒收 typed protocol_violation。裁决链：
    // (1) worker 协议次序实证——MarkEffectStarted 的 receipt ack 是
    //     spawn heartbeat 线程的前置（runtime.rs run() 控制流），故
    //     合法 heartbeat 在因果上必然晚于 start witness 落库，到达时
    //     attempt 必为 started；leased 态 heartbeat 在正确实现下不可达。
    // (2) 若接受：卡 start 前的病态 worker（调度饥饿/协议违规）可凭
    //     heartbeat 无限延展 lease——expiry 作为「worker 可能死了」
    //     的唯一证据通道被失效，scan 永不分类，与幽灵预占同族。
    // (3) 拒收方向 fail-closed：合法 worker 零影响（不可达路径）；
    //     病态 worker 的 lease 按原长到期走 not_started_redispatch
    //     分类（start witness 缺席+worker 契约=结构性证明），语义完整。
    // (4) 被否决替代：接受但不延展——接受本身谎称协议面正常，且
    //     heartbeat_seq 推进会污染 seq 严格性取证；拒收的 typed
    //     rejection 把协议违规显式化进命令账本正是取证义务。
    if attempt.state == "leased" {
        return DecisionBatch::rejected("protocol_violation");
    }
    if attempt.state != "started" {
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
    // R2-P4 cancel 反压（spec §5.2）：turn 已 commit cancel intent 时
    // heartbeat 照常用接受（liveness 事实不变），但 receipt 附
    // turn_cancelling 通知——worker 侧唯一反压通道（StreamSink false）
    // 的信号源。通知本身不改任何账本语义。
    let cancelling = snap
        .effects
        .get(&attempt.effect_id)
        .and_then(|e| e.turn_id.as_ref())
        .and_then(|t| snap.turns.get(t))
        .is_some_and(|t| t.cancel_intent_seq.is_some());
    let mut batch = DecisionBatch::accepted(
        Vec::new(),
        vec![Mutation::UpdateAttemptHeartbeat {
            attempt_id,
            heartbeat_seq: seq,
            last_heartbeat_wall_ms: cmd.received_wall_ms,
            lease_expires_wall_ms: new_expiry,
        }],
    );
    if cancelling {
        batch.receipt_notice = Some("turn_cancelling".into());
    }
    batch
}

// ---------- CompleteEffect ----------

/// CommitStreamCheckpoint（R2 spec v1.5 §5.1）：worker 是 checkpoint
/// 唯一来源。coarse 段是业务事实必须落 event+row（heartbeat 式例外
/// 不适用）。decider 纯校验三项：身份（同 completion 纪律）、attempt
/// 在飞、seq 严格 max+1（单调无洞）——内容不校验语义（worker 观察
/// 证据，decider 不猜字节含义），只落定 canonical 形状。
///
/// 拒码：stale_completion（身份不符）/effect_not_inflight。
fn decide_commit_stream_checkpoint(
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
    let Some(checkpoint_seq) = cmd.payload["checkpoint_seq"].as_i64() else {
        return DecisionBatch::rejected("malformed_payload");
    };
    let content = &cmd.payload["content"];
    if content.is_null() || !content.is_object() {
        return DecisionBatch::rejected("malformed_payload");
    }
    let Some(attempt) = snap.attempts.get(&attempt_id) else {
        return DecisionBatch::rejected("stale_attempt");
    };
    if attempt.effect_id != effect_id
        || attempt.lease_token_sha256 != lease_token_sha256
        || attempt.lease_incarnation != cmd.process_incarnation
    {
        return DecisionBatch::rejected("stale_attempt");
    }
    // 只有 started 在飞 attempt 可推进 checkpoint——completed/终态后迟到
    // 的 checkpoint 是 worker 乱序证据，typed rejected 不污染单调段序。
    if attempt.state != "started" {
        return DecisionBatch::rejected("stale_attempt");
    }
    let Some(effect) = snap.effects.get(&effect_id) else {
        return DecisionBatch::rejected("stale_effect");
    };
    if attempt.attempt_no != effect.current_attempt_no || effect.state != "running" {
        return DecisionBatch::rejected("stale_effect");
    }
    // seq 单调无洞：必须恰为 max+1（worker 本地计数器崩溃重放可能漂，
    // durable max 是唯一权威——重发/乱序在此 fail-closed）。
    let next_seq = snap
        .checkpoint_max_seq
        .get(&attempt_id)
        .map(|m| m + 1)
        .unwrap_or(0);
    if checkpoint_seq != next_seq {
        return DecisionBatch::rejected("checkpoint_seq_gap");
    }
    let wall = cmd.received_wall_ms;
    let content_sha = crate::kernel::canon::digest_canon(content).expect("canonical");
    let byte_len = content["text"]
        .as_str()
        .map(|t| t.len() as i64)
        .unwrap_or(0)
        + content["thinking"]
            .as_str()
            .map(|t| t.len() as i64)
            .unwrap_or(0);
    let turn_id = effect.turn_id.clone().unwrap_or_default();
    let events = vec![NewEvent {
        kind: super::EV_STREAM_CHECKPOINT_COMMITTED.into(),
        turn_id: effect.turn_id.clone(),
        payload: json!({
            "effect_id": effect_id,
            "attempt_id": attempt_id,
            "checkpoint_seq": checkpoint_seq,
            "kind": "intermediate",
            "trigger": cmd.payload["trigger"].as_str().unwrap_or("unknown"),
        }),
    }];
    DecisionBatch::accepted(
        events,
        vec![Mutation::InsertCheckpoint {
            turn_id,
            effect_id,
            attempt_id,
            checkpoint_seq,
            kind: "intermediate".into(),
            content_json: content.clone(),
            content_sha256: content_sha,
            byte_len,
            origin_event_ordinal: 0,
            wall_ms: wall,
        }],
    )
}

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
    // completion loser 防护（R1C-STALE-COMPLETION mandatory 行）：
    // ①完成中的 attempt 必须是 effect 当前 attempt——旧 attempt 在
    //   supersede/reclassification/retry 后到达的 completion 是 loser，
    //   否则它会覆盖新 attempt 的在飞工作成双 winner（本检查加入前
    //   此路径可通行，matrix 行正是为逼出它）；
    // ②effect 必须 running。loser 不得静默丢弃：typed rejected receipt
    //   + effect_completion_rejected 显式事实面（spec §4.6 词表），
    //   状态不被旧 completion 覆盖——无 mutation。
    if attempt.attempt_no != effect.current_attempt_no || effect.state != "running" {
        // R2-FIX-1 note(b)（R2-ACCEPT-1 note 1）：rejection payload 无条件
        // 附 usage evidence 取证摘要——scan 已 settle 后迟到的带证据
        // completion 不再入账（单 settle 纪律正确）但证据连取证面都不留
        // 是灭失；附摘要一行 mutation 不改语义。
        let loser_usage_evidence = {
            let u = &cmd.payload["observation"]["usage"];
            if u.is_object() {
                json!({
                    "prompt_reported": u["prompt_reported"].as_bool().unwrap_or(false),
                    "completion_reported": u["completion_reported"].as_bool().unwrap_or(false),
                    "prompt_tokens": u["prompt_tokens"].as_i64(),
                    "completion_tokens": u["completion_tokens"].as_i64(),
                })
            } else {
                Value::Null
            }
        };
        let mut events = vec![NewEvent {
            kind: super::EV_EFFECT_COMPLETION_REJECTED.into(),
            turn_id: effect.turn_id.clone(),
            payload: json!({
                "effect_id": effect_id,
                "attempt_id": attempt_id,
                "reason": if attempt.attempt_no != effect.current_attempt_no {
                    "stale_attempt_generation"
                } else {
                    "effect_not_running"
                },
                "usage_evidence": loser_usage_evidence,
            }),
        }];
        let mut mutations = Vec::new();
        // loser 的钱（R2 spec v1.5 §3.2.3 R2-REV-DELTA 残余二裁决）：
        // loser completion 携带的 usage evidence 照常 settle 入账——
        // settle 是金钱事实不是胜负名次，completion_rejected 只约束状态
        // 机面不约束会计面；不入账=真实消费退出预算投影=超收方向。
        // 纪律：同一 attempt 至多一次 settle（entry 仍 reserved 才补账；
        // retry 批已 settle 的不再覆盖——winner/loser 互斥由单 winner
        // 不变量保证，双重入账结构性不可能）。零证据 loser 同样 settle
        // explicit unknown——reservation 必须释放，否则成自造幽灵预占。
        if effect.kind == "model_request" {
            let loser_entry = usage_entry_id_of(project_id, &effect_id, &attempt_id);
            let still_reserved = snap
                .usage
                .iter()
                .any(|u| u.usage_entry_id == loser_entry && u.state == "reserved");
            if still_reserved {
                let obs = &cmd.payload["observation"];
                let usage = &obs["usage"];
                let pk = usage["prompt_reported"].as_bool().unwrap_or(false);
                let ck = usage["completion_reported"].as_bool().unwrap_or(false);
                let pt = if pk {
                    usage["prompt_tokens"].as_i64()
                } else {
                    None
                };
                let ct = if ck {
                    usage["completion_tokens"].as_i64()
                } else {
                    None
                };
                let price = effect_turn_price(snap, effect);
                events.push(NewEvent {
                    kind: super::EV_USAGE_SETTLED.into(),
                    turn_id: effect.turn_id.clone(),
                    payload: json!({
                        "usage_entry_id": loser_entry,
                        "prompt_known": pk,
                        "completion_known": ck,
                        "budget_uncertain": !pk && !ck,
                        "loser": true,
                        "lineage_attempt_id": attempt_id,
                    }),
                });
                let ordinal = events.len() - 1;
                let (m, _) = settle_usage_mutation(
                    &loser_entry,
                    ordinal,
                    usage,
                    pk,
                    ck,
                    pt,
                    ct,
                    &price,
                    cmd.received_wall_ms,
                );
                mutations.push(m);
            }
        }
        let mut batch = DecisionBatch::rejected("stale_completion");
        batch.events = events;
        batch.mutations = mutations;
        return batch;
    }
    let observation = &cmd.payload["observation"];
    if observation.is_null() || !observation.is_object() {
        return DecisionBatch::rejected("malformed_observation");
    }
    if effect.kind == "model_request" {
        decide_complete_model(snap, project_id, cmd, effect, attempt, observation)
    } else {
        decide_complete_tool(snap, project_id, cmd, effect, attempt, observation)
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
    // frozen resolution 的 price 表（spec §3.2.3：settle 用冻结价格不随
    // 配置漂移——turn 存续期 price 变更只影响下一 turn）。
    let price = turn.resolution_json["price"].clone();

    // R2-P4 cancel 闸（spec §5.2 核心语义）：cancel intent commit 后任何
    // completion winner——包括自然成功——不得把 turn 复活为 succeeded/
    // continuation。usage 照 settle（spec 原文「usage 仍 settle」：
    // _provider 真实计费事实不因取消而消失）；effect 落 interrupted 终
    // 局；turn terminal interrupted。worker 反压路径（sink false →
    // Interrupted completion）殊途同归到本闸——失败路径的 interrupted
    // 分支与这里语义重叠但后者覆盖「winner 比 cancel 晚到的自然完成」。
    if turn.cancel_intent_seq.is_some() {
        let events = vec![
            NewEvent {
                kind: super::EV_MODEL_OUTPUT_OBSERVED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": "interrupted",
                    "superseded_status": status,
                }),
            },
            NewEvent {
                kind: super::EV_USAGE_SETTLED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "usage_entry_id": usage_entry_id,
                    "prompt_known": prompt_known,
                    "completion_known": completion_known,
                    "budget_uncertain": !prompt_known && !completion_known,
                }),
            },
            NewEvent {
                kind: super::EV_EFFECT_FINISHED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": "interrupted",
                }),
            },
            NewEvent {
                kind: super::EV_TURN_TERMINAL.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "turn_id": turn_id,
                    "outcome": "interrupted",
                    "reason": "cancelled:model_completion",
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
                    &price,
                    wall,
                )
                .0,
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
                    outcome_json: Some(json!({"outcome": "interrupted"})),
                    terminal_error_code: Some("interrupted".into()),
                    updated_event_ordinal: 2,
                    updated_wall_ms: wall,
                },
                Mutation::UpdateTurnState {
                    turn_id: turn_id.clone(),
                    state: "terminal".into(),
                    terminal_outcome: Some("interrupted".into()),
                    terminal_reason: Some("cancelled:model_completion".into()),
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

    if status != "ok" {
        // failure_code 词表 1:1 继承 legacy model_failure.rs（spec §3.1.2
        // 纪律：内核不新造同义词）；error_class 是 R1 遗留粗糙派生，仅作
        // 兼容读取兜底。
        let failure_code = observation["failure_code"]
            .as_str()
            .or_else(|| observation["error_class"].as_str())
            .unwrap_or("provider_error");
        let error_class = failure_code;

        // ---- in-turn transport retry（spec §3.1.4）----
        // 仅 failure_code=transport 触发（legacy retryable() 等价——
        // cause() 透传使 WithUsage(Transport) 同词，N6 语义自动成立）；
        // 窗口自首个 attempt lease 起算（leased_wall_ms durable），常数
        // 随 frozen resolution（缺省 60s=legacy 上界）。窗内 → 同 logical
        // effect attempt_no+1 重派：usage 独立 settle（每 attempt 独立
        // reservation 独立计费事实，账本诚实优先于省钱幻觉）、effect 回
        // pending、turn 保持 model_effect_active。非 retry 语义：crash
        // recovery 盲重放仍禁——本路径只在 worker 活着目击时成立。
        if failure_code == "transport" {
            let window_ms = turn.resolution_json["model_retry_window_ms"]
                .as_i64()
                .unwrap_or(60_000);
            let first_attempt_id = attempt_id_of(project_id, &effect.effect_id, 1);
            let window_start = snap
                .attempts
                .get(&first_attempt_id)
                .map(|a| a.leased_wall_ms);
            let elapsed = window_start.map(|ws| wall - ws);
            if elapsed.is_some_and(|e| e >= 0 && e < window_ms) {
                let events = vec![
                    NewEvent {
                        kind: super::EV_MODEL_OUTPUT_OBSERVED.into(),
                        turn_id: Some(turn_id.clone()),
                        payload: json!({
                            "effect_id": effect.effect_id,
                            "attempt_id": attempt.attempt_id,
                            "outcome": "error",
                            "failure_code": failure_code,
                            "bytes_observed": observation["bytes_observed"].as_bool().unwrap_or(false),
                        }),
                    },
                    NewEvent {
                        kind: super::EV_USAGE_SETTLED.into(),
                        turn_id: Some(turn_id.clone()),
                        payload: json!({
                            "usage_entry_id": usage_entry_id,
                            "prompt_known": prompt_known,
                            "completion_known": completion_known,
                            "budget_uncertain": !prompt_known && !completion_known,
                        }),
                    },
                    NewEvent {
                        kind: super::EV_EFFECT_RETRY_COMMITTED.into(),
                        turn_id: Some(turn_id.clone()),
                        payload: json!({
                            "effect_id": effect.effect_id,
                            "failed_attempt_id": attempt.attempt_id,
                            "failed_attempt_no": attempt.attempt_no,
                            "next_attempt_no": attempt.attempt_no + 1,
                            "failure_code": failure_code,
                            "retry_window_ms": window_ms,
                            "elapsed_ms": elapsed.unwrap_or(0),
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
                            &price,
                            wall,
                        )
                        .0,
                        Mutation::UpdateAttempt {
                            attempt_id: attempt.attempt_id.clone(),
                            state: "completed".into(),
                            started_wall_ms: None,
                            completed_wall_ms: Some(wall),
                            updated_event_ordinal: 2,
                        },
                        Mutation::UpdateEffect {
                            effect_id: effect.effect_id.clone(),
                            state: "pending".into(),
                            current_attempt_no: attempt.attempt_no,
                            outcome_json: None,
                            terminal_error_code: None,
                            updated_event_ordinal: 2,
                            updated_wall_ms: wall,
                        },
                    ],
                );
            }
        }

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
                    "budget_uncertain": !prompt_known && !completion_known,
                }),
            },
            NewEvent {
                kind: super::EV_EFFECT_FINISHED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "outcome": if failure_code == "interrupted" {
                        "interrupted"
                    } else {
                        "failed"
                    },
                }),
            },
            NewEvent {
                kind: super::EV_TURN_TERMINAL.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "turn_id": turn_id,
                    "outcome": if failure_code == "interrupted" {
                        "interrupted"
                    } else {
                        "failed"
                    },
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
                    &price,
                    wall,
                )
                .0,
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
        // 终态 checkpoint seq 严格续中间段（R2 spec §5.1：单调无洞
        // 段序 PK (attempt,seq)——硬编码 0 在已有中间段时撞主键，
        // 该缺陷在 R2 中间段落地前隐性）。
        let terminal_ckpt_seq = snap
            .checkpoint_max_seq
            .get(&attempt.attempt_id)
            .map(|m| m + 1)
            .unwrap_or(0);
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
                    "budget_uncertain": !prompt_known && !completion_known,
                }),
            },
            NewEvent {
                kind: super::EV_STREAM_CHECKPOINT_COMMITTED.into(),
                turn_id: Some(turn_id.clone()),
                payload: json!({
                    "effect_id": effect.effect_id,
                    "attempt_id": attempt.attempt_id,
                    "checkpoint_seq": terminal_ckpt_seq,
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
                    &price,
                    wall,
                )
                .0,
                Mutation::InsertCheckpoint {
                    turn_id: turn_id.clone(),
                    effect_id: effect.effect_id.clone(),
                    attempt_id: attempt.attempt_id.clone(),
                    checkpoint_seq: terminal_ckpt_seq,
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
    if stop == "tool_use" {
        return decide_tool_batch(
            snap,
            project_id,
            cmd,
            effect,
            attempt,
            turn,
            &usage_entry_id,
            usage,
            prompt_known,
            completion_known,
            prompt_tokens,
            completion_tokens,
            &blocks,
            observation,
        );
    }
    // max_tokens/error-stop 等形状不在 R1 窄语义内：typed terminal，不伪造
    // 成功也不盲重试（spec §2.2 opaque 出局纪律）。
    DecisionBatch::rejected("unsupported_in_r1")
}

/// budget admission 拒绝批共享构造器（spec §3.2.2）——decide_lease
/// fast path 与 writer BEGIN IMMEDIATE 权威复核共用同一纯函数，
/// 两路产出逐字节同一批 facts（复核 diverge 时不得发明第二种形状）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn budget_rejection_batch(
    turn_counters: (i64, i64, i64),
    turn_id: &str,
    effect_id: &str,
    current_attempt_no: i64,
    spent: i64,
    in_flight: i64,
    needed: i64,
    cap: i64,
    wall: i64,
) -> (Vec<NewEvent>, Vec<Mutation>) {
    let events = vec![
        NewEvent {
            kind: super::EV_EFFECT_FINISHED.into(),
            turn_id: Some(turn_id.into()),
            payload: json!({
                "effect_id": effect_id,
                "outcome": "failed",
                "terminal_error_code": "budget_unavailable",
                "admission": true,
                "projection": {
                    "spent_mc": spent,
                    "in_flight_mc": in_flight,
                    "needed_mc": needed,
                    "cap_mc": cap,
                },
            }),
        },
        NewEvent {
            kind: super::EV_TURN_TERMINAL.into(),
            turn_id: Some(turn_id.into()),
            payload: json!({
                "turn_id": turn_id,
                "outcome": "failed",
                "reason": "budget_unavailable",
            }),
        },
    ];
    let mutations = vec![
        Mutation::UpdateEffect {
            effect_id: effect_id.into(),
            state: "failed".into(),
            current_attempt_no,
            outcome_json: None,
            terminal_error_code: Some("budget_unavailable".into()),
            updated_event_ordinal: 0,
            updated_wall_ms: wall,
        },
        Mutation::UpdateTurnState {
            turn_id: turn_id.into(),
            state: "terminal".into(),
            terminal_outcome: Some("failed".into()),
            terminal_reason: Some("budget_unavailable".into()),
            continuation_index: turn_counters.0,
            round: turn_counters.1,
            next_message_seq: turn_counters.2,
            active_batch_id: None,
            updated_event_ordinal: 1,
            updated_wall_ms: wall,
        },
    ];
    (events, mutations)
}

/// lease 时刻重建 canonical request input 并 tiktoken 编码（spec §3.2.1
/// 「estimated_prompt_tokens 现在是真估计」）。估计对象必须与 worker
/// 实发对象逐字节同一：snapshot 消息+同 wall 物化的 tail+ frozen tools
/// ——worker 物化用的 materialize_wall_ms 正是本 lease 的盖章时刻。
/// 任何输入缺失（孤儿 effect/消息空洞/tools 反序列化失败）退化为
/// 尾巴+既有消息的 best-effort 估计——估计精度降级不是 correctness
/// 问题（reservation 是上界语义），但绝不 panic。
fn estimate_model_request_tokens(
    snap: &DeciderSnapshot,
    effect: &super::schema::EffectRow,
    turn_id: &str,
    resolution: &Value,
    wall: i64,
) -> u64 {
    let through_seq = effect.input_json["messages_through_seq"]
        .as_i64()
        .unwrap_or(0);
    let round = effect.input_json["round_in_continuation"]
        .as_i64()
        .unwrap_or(0);
    let max_rounds = effect.input_json["max_rounds"]
        .as_i64()
        .unwrap_or(crate::kernel::MAX_TOOL_ROUNDS);
    let frozen_env = resolution["frozen_env"].clone();
    let mut messages: Vec<crate::provider::Message> = Vec::new();
    if let Some(rows) = snap.messages.get(turn_id) {
        for row in rows.iter().filter(|r| r.seq <= through_seq) {
            let role = match row.role.as_str() {
                "system" => crate::provider::Role::System,
                "user" => crate::provider::Role::User,
                "assistant" => crate::provider::Role::Assistant,
                "tool" => crate::provider::Role::Tool,
                _ => continue,
            };
            if let Ok(content) = serde_json::from_value::<Vec<crate::provider::ContentBlock>>(
                row.content_json.clone(),
            ) {
                messages.push(crate::provider::Message { role, content });
            }
        }
    }
    let tail_text = materialize_tail_text(&frozen_env, round, max_rounds, wall);
    messages.push(crate::provider::Message {
        role: crate::provider::Role::User,
        content: vec![crate::provider::ContentBlock::Text {
            text: tail_text,
            citations: None,
        }],
    });
    let tools: Vec<crate::provider::ToolDef> = snap
        .turns
        .get(turn_id)
        .and_then(|t| serde_json::from_value(t.initial_tools_json.clone()).ok())
        .unwrap_or_default();
    match super::usage_pure::reservation_input_bytes(&messages, &tools) {
        Ok(input) => super::usage_pure::estimate_prompt_tokens(&input),
        Err(_) => 0,
    }
}

/// loser/边缘路径取 turn frozen price 的辅助——effect 无 turn（孤儿）
/// 时退 Null（cost unknown 方向，不编造）。
fn effect_turn_price(snap: &DeciderSnapshot, effect: &super::schema::EffectRow) -> Value {
    effect
        .turn_id
        .as_ref()
        .and_then(|tid| snap.turns.get(tid))
        .map(|t| t.resolution_json["price"].clone())
        .unwrap_or(Value::Null)
}

/// proptest 接缝（r2p2_tests::settle_props）——纯函数本体的 pub 壳，
/// 不改变任何行为。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn settle_usage_mutation_pub_for_test(
    usage_entry_id: &str,
    updated_event_ordinal: usize,
    usage: &Value,
    prompt_known: bool,
    completion_known: bool,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    price: &Value,
    wall: i64,
) -> (Mutation, bool) {
    settle_usage_mutation(
        usage_entry_id,
        updated_event_ordinal,
        usage,
        prompt_known,
        completion_known,
        prompt_tokens,
        completion_tokens,
        price,
        wall,
    )
}

/// R2 spec §3.2.3 settle 优先链：terminal response.usage > WithUsage
/// evidence > unknown。cost 计算走 frozen resolution 的 price 表——
/// price 缺席或 overflow 时 cost_known=false/NULL 不编造（INV-B9）。
/// explicit-unknown（prompt/completion 双 unknown=usage 证据零到场）
/// 强制 budget_uncertain 标记进 evidence 与事件 payload——live unknown
/// 计零的代价必须在审查面可见（notes/r2-p2-live-unknown-adjudication.md
/// 裁决行，delta3 advisory 落地）。
#[allow(clippy::too_many_arguments)]
fn settle_usage_mutation(
    usage_entry_id: &str,
    updated_event_ordinal: usize,
    usage: &Value,
    prompt_known: bool,
    completion_known: bool,
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    price: &Value,
    wall: i64,
) -> (Mutation, bool) {
    let budget_uncertain = !prompt_known && !completion_known;
    let cost = if prompt_known || completion_known {
        let ppk = price["prompt_per_1k_mc"].as_i64();
        let cpk = price["completion_per_1k_mc"].as_i64();
        match (ppk, cpk) {
            (Some(ppk), Some(cpk)) => super::usage_pure::cost_for(
                ppk,
                cpk,
                prompt_tokens.unwrap_or(0).max(0) as u64,
                completion_tokens.unwrap_or(0).max(0) as u64,
            ),
            _ => None,
        }
    } else {
        None
    };
    // cost 可算仅当 price 在场且 token 双 known（partial 未知部分使
    // 总额不可知——unknown 方向不坍缩，cost_known=false）。
    let cost_known = cost.is_some() && prompt_known && completion_known;
    let price_basis = if price.is_object() && price["prompt_per_1k_mc"].is_i64() {
        Some(price.to_string())
    } else {
        None
    };
    (
        Mutation::UpdateUsageEntry {
            usage_entry_id: usage_entry_id.into(),
            state: "settled".into(),
            actual_model: usage["observed_model"].as_str().map(str::to_string),
            prompt_known,
            completion_known,
            prompt_tokens,
            completion_tokens,
            cost_known,
            cost_millicents: if cost_known { cost } else { None },
            price_basis,
            evidence_json: json!({
                "provider_usage": usage,
                "budget_uncertain": budget_uncertain,
            }),
            updated_event_ordinal,
            updated_wall_ms: wall,
        },
        budget_uncertain,
    )
}
