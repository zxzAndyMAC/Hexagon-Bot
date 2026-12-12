//! kernel 表只读 snapshot loader（R1-SPEC §3.1：不得绕过 writer 写入——
//! 本模块只有 SELECT，没有任何写路径）。snapshot 是 pure decider 的唯一
//! 事实输入；writer 在写锁外构造它（spec §3.2 步骤 1）。

use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct TurnRow {
    pub turn_id: String,
    pub agent_id: String,
    pub state: String,
    pub instruction: String,
    pub model_slot: String,
    pub resolution_json: Value,
    pub resolution_sha256: String,
    pub initial_tools_json: Value,
    pub initial_tools_sha256: String,
    pub continuation_index: i64,
    pub round: i64,
    pub next_message_seq: i64,
    pub active_batch_id: Option<String>,
    pub terminal_outcome: Option<String>,
    /// R2-P4 cancel（spec §5.2）：cancel intent commit 即事实，正交于
    /// 生命周期的 additive 列（0090 CHECK 不含 cancelling 词——0095
    ///  additive 列承载，OBS-T2-1 同型先例）。Some(seq)=已 commit。
    pub cancel_intent_seq: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct MessageRow {
    pub turn_id: String,
    pub seq: i64,
    pub role: String,
    pub content_json: Value,
}

#[derive(Debug, Clone)]
pub struct EffectRow {
    pub effect_id: String,
    pub kind: String,
    pub turn_id: Option<String>,
    pub batch_id: Option<String>,
    pub batch_ordinal: Option<i64>,
    pub tool_call_id: Option<String>,
    pub state: String,
    pub input_json: Value,
    pub resolution_json: Value,
    pub idempotency_key: String,
    pub current_attempt_no: i64,
}

#[derive(Debug, Clone)]
pub struct AttemptRow {
    pub attempt_id: String,
    pub effect_id: String,
    pub attempt_no: i64,
    pub retry_class: String, // 有效类（COALESCE(retry_class_r2, retry_class) 已折叠）
    pub worker_id: String,
    pub lease_incarnation: String,
    pub lease_token_sha256: String,
    pub leased_wall_ms: i64,
    pub lease_duration_ms: i64,
    pub lease_expires_wall_ms: i64,
    pub heartbeat_seq: i64,
    /// R2-P4：cancelling 收紧（F2）与 expiry 矩阵的心跳证据面——列在
    /// 表/写入侧早已存在，snapshot 装载此前未读（实现遗漏非设计）。
    pub last_heartbeat_wall_ms: i64,
    pub started_wall_ms: Option<i64>,
    pub completed_wall_ms: Option<i64>,
    pub state: String,
}

#[derive(Debug, Clone)]
pub struct PermissionRow {
    pub permission_id: String,
    pub turn_id: String,
    pub batch_id: String,
    pub ordinal: i64,
    pub effect_id: String,
    pub state: String,
    pub decision: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UsageRow {
    pub usage_entry_id: String,
    pub effect_id: String,
    pub attempt_id: String,
    pub state: String,
    /// budget 投影输入（spec §3.2.2）：settled 行的实际成本与 reserved
    /// 行的预占——admission fast path 从 snapshot 算，writer 复核从
    /// live union 重读。
    pub cost_millicents: Option<i64>,
    pub reserved_mc: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct RecoveryRow {
    pub recovery_id: String,
    pub effect_id: String,
    pub state: String,
    pub opened_event_seq: i64,
    pub reopen_count: i64,
    /// living row resolved 态的最近 resolution（retry→再 unknown 复活时清零，
    /// spec §4.5）——lease 的 retry_class 派生只认 resolved+retry decision。
    pub resolution_json: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct BatchItemRow {
    pub batch_id: String,
    pub ordinal: i64,
    pub turn_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub input_json: Value,
    pub status: String,
    pub effect_id: Option<String>,
    pub canonical_result_json: Option<Value>,
    /// 批决策期的 permission class（R2-P3 0093）：证据时代 class 不可在
    /// promotion 重算——本字段是唯一权威。0093 前的行（R1 时代影子库）
    /// 为 None，promotion 对 None fail-closed。
    pub permission_class: Option<String>,
    /// writeguard capture manifest（byte-exact JSON string，0094）——批
    /// 决策期落库，promotion 路径创建 effect 时嵌入 input（spec §3.3.2
    /// capture evidence 进 permission_requested/执行链）。
    pub writeguard_capture: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CommandRow {
    pub command_id: String,
    pub kind: String,
    pub idempotency_key: String,
    pub payload_sha256: String,
    pub receipt_status: String,
    pub receipt_error_code: Option<String>,
}

/// pure decider 的唯一事实输入（spec §3.5）。clone 自只读查询——decider
/// 永远不碰 Connection。
#[derive(Debug, Default)]
pub struct DeciderSnapshot {
    pub max_event_seq: i64,
    pub runtime_mode: Option<String>,
    /// 最近一次 kernel_configured 的 evidence["pricing"]（R2 spec §3.2：
    /// price 表/output_token_limit/budget_cap 属项目配置事实，turn
    /// admission 时冻结进 resolution——本字段是其 snapshot 来源）。
    /// 缺席=Null（无 price 无 cap——legacy price_unknown_continue 同语义）。
    pub pricing_config: serde_json::Value,
    /// R2-P3 T1：configure evidence 冻结的项目根——fs 路径判定的 replay
    /// 必须复用采集侧同一路径字符串（evidence key 是路径字符串）。
    /// 缺席=fs_read 全 fail-closed Deny（无根不猜）。
    pub config_repo_root: Option<String>,
    /// R2-P3 T2：configure evidence 冻结的 ownership globs——写面判定
    /// 的 glob 匹配输入。缺席=None=空集语义（legacy：空 globs 不越权）。
    pub config_owned_globs: Option<serde_json::Value>,
    /// R2-P5a：internal_kernel 生产 mode 的 frozen approval/provider 面——
    /// submit resolution 的参数化来源（fixture mode 硬编码词表不变；
    /// 生产 mode 从 configure evidence 冻结，不随项目配置漂移）。
    /// 缺席=None——生产 submit 在 configure 缺席时本就被 mode gate 拒绝，
    /// None 只是防御性兜底语义。
    pub config_approval_mode: Option<String>,
    pub config_provider_kind: Option<String>,
    /// R2-P5b epoch（spec §6.2）：静窗前置的 snapshot 面——legacy usage
    /// pending 行清单（rowid+request_id）。会计面只读跨读（spec §4.1
    /// 显式扩展同 budget union）。空=静窗开。
    pub legacy_usage_pending: Vec<(i64, String)>,
    /// epoch high water 输入：usage 表 max rowid（rowid 对 append-mostly
    /// 单调，settle 原地 UPDATE 不影响创建序——v1.6 delta 核验闭环）。
    /// 空表=0。
    pub legacy_usage_high_water: i64,
    /// baseline 计算输入聚合（spec §6.2 修订规则）：(known settle 实额
    /// 合计, unknown 行 reserved 合计, unknown 行数, pre-13 零 reserved
    /// unknown 行数)。聚合在 SQL 层完成——决策输入的 fact 化由 epoch
    /// fact 载荷承担（v1.7 放行侧同律）。
    pub legacy_usage_baseline_inputs: (i64, i64, i64, i64),
    /// epoch 重入幂等面（§6.5）：kernel_epoch_committed fact 是否已存在。
    pub epoch_committed: bool,
    /// 双记分治 waterline（spec §6.2/§3.2）：已 commit epoch 的 high
    /// water 与 baseline——union 投影的 legacy 侧只计 rowid 严格大于
    /// high water 的行（水下行已被 baseline 一次性保守计入，再计=
    /// 双计洞），baseline 本身计入 spent 一次。无 epoch=0/0 退化
    /// 为全量 legacy 计数（pre-epoch kernel-only 世界语义）。
    pub epoch_high_water: i64,
    pub epoch_baseline_mc: i64,
    /// 水上 legacy 聚合（post-epoch legacy-routed turn 的 usage 行——
    /// runtime-owned turn 仍写 legacy 表，rowid 天然高于 high water）：
    /// (非 pending 实额+reserved 合计, pending reserved 合计)。
    /// 聚合 SQL 侧完成同 baseline inputs 纪律。
    pub legacy_above_water: (i64, i64),
    pub turns: HashMap<String, TurnRow>,
    pub messages: HashMap<String, Vec<MessageRow>>, // turn_id -> ordered by seq
    pub effects: HashMap<String, EffectRow>,
    pub attempts: HashMap<String, AttemptRow>,
    pub permissions: HashMap<String, PermissionRow>,
    pub usage: Vec<UsageRow>,
    pub recovery: HashMap<String, RecoveryRow>, // effect_id -> living row
    pub batch_items: Vec<BatchItemRow>,
    /// (kind, idempotency_key) -> receipts（幂等裁决面，spec §4.3 精确语义）
    pub commands: HashMap<(String, String), Vec<CommandRow>>,
    /// attempt_id -> 已落 checkpoint 的最大 seq（CommitStreamCheckpoint
    /// 的 seq 校验面：worker 提交必须是 max+1——单调无洞的 coarse 段序）。
    pub checkpoint_max_seq: std::collections::HashMap<String, i64>,
    /// effect_id -> 授权 witness 事件的 seq（INV-A1 显式 witness，R2-IMPL
    /// 实现侧修正：lease decider 独立核验 durable effect_authorized fact
    /// 存在，不靠状态机传递论证——见 R2 spec v1.5 §3.5.3）。snapshot 内任意
    /// witness 的 seq 必然 < 本次 lease 事件 seq（lease seq 在 commit 时
    /// 分配且 > max_event_seq），故 seq 序不等式由装载边界结构性保证。
    pub authorized_effects: HashMap<String, i64>,
    /// R2-P3 T2：read_activation 投影——(turn_id, path_canonical) → 最新
    /// 未失效激活。kernel 时代每 turn 自为 activation root（无跨 role 共享
    /// 账本——窄文法无 subagent 激活树），故键就是 turn_id。
    pub activations: HashMap<(String, String), ActivationRow>,
    /// R2-P3 remember kernel 原生（spec §3.3.4）：kernel_permission_rules
    /// 投影——decider 纯匹配的输入面。
    pub permission_rules: Vec<PermissionRuleRow>,
}

/// kernel_permission_rules 投影行（0094，spec §3.3.4）。
#[derive(Debug, Clone)]
pub struct PermissionRuleRow {
    pub rule_id: String,
    pub tool: String,
    pub shape: String,
    pub effect: String,
    pub scope: String,
    pub agent_id: Option<String>,
    pub turn_id: Option<String>,
    pub provenance: String,
}

/// kernel_read_activations 投影行（0094）。
#[derive(Debug, Clone)]
pub struct ActivationRow {
    pub activation_id: String,
    pub turn_id: String,
    pub path_canonical: String,
    pub digest: Option<String>,
    pub byte_len: i64,
    pub read_attempt_id: String,
    pub created_event_seq: i64,
}

fn json_parse(s: String) -> Value {
    serde_json::from_str(&s).unwrap_or(Value::Null)
}

/// 只读装载。fixture scale（spec §7.2 workload 上限 5 projects × 20 turns）
/// 下全量投影读是毫秒以下级；latency gate 会实证——若长成瓶颈，收缩范围
/// 是优化不是语义（优化也必须保持 pure snapshot 语义不变）。
#[allow(clippy::field_reassign_with_default)] // 分表装载天然增量填充：先默认再逐段赋值是本意
pub fn load_snapshot(
    conn: &Connection,
    project_id: &str,
) -> Result<DeciderSnapshot, rusqlite::Error> {
    let mut snap = DeciderSnapshot::default();
    snap.max_event_seq = conn.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM kernel_events WHERE project_id=?1",
        [project_id],
        |r| r.get(0),
    )?;
    snap.runtime_mode = conn
        .query_row(
            // R2-P5a 写入侧纪律落地（0091 预定）：有效 mode = COALESCE(mode_r2,
            // mode)——R2 时代 configure 写 mode_r2，mode 列是 R1 遗留占位。
            "SELECT COALESCE(mode_r2, mode) FROM kernel_runtime_modes WHERE project_id=?1",
            [project_id],
            |r| r.get::<_, String>(0),
        )
        .ok();

    snap.pricing_config = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.evidence.pricing') FROM kernel_events
             WHERE project_id=?1 AND kind='kernel_configured' ORDER BY seq DESC LIMIT 1",
            [project_id],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);

    snap.config_repo_root = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.evidence.repo_root') FROM kernel_events
             WHERE project_id=?1 AND kind='kernel_configured' ORDER BY seq DESC LIMIT 1",
            [project_id],
            |r| r.get::<_, String>(0),
        )
        .ok();

    snap.config_owned_globs = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.evidence.owned_globs') FROM kernel_events
             WHERE project_id=?1 AND kind='kernel_configured' ORDER BY seq DESC LIMIT 1",
            [project_id],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    // R2-P5a：生产 resolution 参数化面——与 pricing/repo_root 同源
    // （kernel_configured evidence 冻结值）。
    snap.config_approval_mode = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.evidence.approval_mode') FROM kernel_events
             WHERE project_id=?1 AND kind='kernel_configured' ORDER BY seq DESC LIMIT 1",
            [project_id],
            |r| r.get::<_, String>(0),
        )
        .ok();
    snap.config_provider_kind = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.evidence.provider_kind') FROM kernel_events
             WHERE project_id=?1 AND kind='kernel_configured' ORDER BY seq DESC LIMIT 1",
            [project_id],
            |r| r.get::<_, String>(0),
        )
        .ok();

    // R2-P5b epoch 输入装载（spec §6.2）：legacy usage 跨读——会计面
    // 显式扩展，行级清单只装 pending（静窗判定面，量级=在飞 HTTP 数，
    // 秒级生命周期天然小）；baseline 聚合 SQL 侧完成不装行。
    {
        let mut st = conn.prepare(
            "SELECT rowid, COALESCE(request_id,'') FROM usage
             WHERE project_id=?1 AND record_kind='request' AND request_state='pending'",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            // 本 loader 纪律（R2-ACCEPT-2）：行 decode 失败即 fail-loud，
            // 永不 flatten——pending 行静默漏判=静窗假开=epoch 双计洞。
            let row = row?;
            snap.legacy_usage_pending.push(row);
        }
        // image_dispatches 的 pending 行同为 usage-bearing（legacy
        // admission union line 265 同型覆盖）——保守方向：静窗判全覆盖。
        let mut st2 = conn.prepare(
            "SELECT rowid, COALESCE(timing_key,'') FROM image_dispatches
             WHERE project_id=?1 AND timing_key IS NOT NULL",
        )?;
        let rows2 = st2.query_map([project_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows2 {
            let row = row?;
            snap.legacy_usage_pending.push(row);
        }
    }
    snap.legacy_usage_high_water = conn.query_row(
        "SELECT COALESCE(MAX(rowid),0) FROM usage WHERE project_id=?1",
        [project_id],
        |r| r.get(0),
    )?;
    // baseline 聚合输入：实额/unknown reserved/计数/pre-13 计数。
    // unknown 判定=request_state='outcome_unknown' 或（cost_known=0 且非
    // pending）——与 legacy 词表对齐：settled 行 cost_known=1 实额计。
    snap.legacy_usage_baseline_inputs = conn.query_row(
        "SELECT
           COALESCE(SUM(CASE WHEN cost_known=1 THEN cost_millicents ELSE 0 END),0),
           COALESCE(SUM(CASE WHEN cost_known=0 AND request_state!='pending' THEN reserved_mc ELSE 0 END),0),
           COALESCE(SUM(CASE WHEN cost_known=0 AND request_state!='pending' THEN 1 ELSE 0 END),0),
           COALESCE(SUM(CASE WHEN cost_known=0 AND request_state!='pending' AND reserved_mc=0 THEN 1 ELSE 0 END),0)
         FROM usage WHERE project_id=?1",
        [project_id],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        },
    )?;
    snap.epoch_committed = conn
        .query_row(
            "SELECT COUNT(*) FROM kernel_events WHERE project_id=?1 AND kind='kernel_epoch_committed'",
            [project_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        > 0;
    // waterline 装载：committed epoch fact 载荷是高 water/baseline 的
    // 唯一真相（writer 事务内写入，读回即冻结值——epoch fact 语义上
    // immutable，spec §6.2）。
    if snap.epoch_committed {
        if let Ok(payload) = conn.query_row(
            "SELECT payload_json FROM kernel_events WHERE project_id=?1 AND kind='kernel_epoch_committed' ORDER BY seq DESC LIMIT 1",
            [project_id],
            |r| r.get::<_, String>(0),
        ) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) {
                snap.epoch_high_water = v["epoch_usage_rowid_high_water"].as_i64().unwrap_or(0);
                snap.epoch_baseline_mc = v["budget_baseline_mc"].as_i64().unwrap_or(0);
            }
        }
    }
    // 水上 legacy 聚合：epoch 后 runtime-owned legacy turn 的会计行。
    // 水下行不查——baseline 已保守覆盖（含 unknown 方向不对称）。
    snap.legacy_above_water = conn
        .query_row(
            "SELECT
               COALESCE(SUM(CASE WHEN request_state!='pending' THEN
                 CASE WHEN cost_known=1 THEN cost_millicents ELSE reserved_mc END
               ELSE 0 END),0),
               COALESCE(SUM(CASE WHEN request_state='pending' THEN reserved_mc ELSE 0 END),0)
             FROM usage WHERE project_id=?1 AND rowid>?2 AND (source IS NULL OR source!='kernel')",
            rusqlite::params![project_id, snap.epoch_high_water],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap_or((0, 0));

    {
        let mut st = conn.prepare(
            "SELECT turn_id,agent_id,state,instruction,model_slot,resolution_json,resolution_sha256,initial_tools_json,initial_tools_sha256,continuation_index,round,next_message_seq,active_batch_id,terminal_outcome,cancel_intent_seq FROM kernel_turns WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(TurnRow {
                turn_id: r.get(0)?,
                agent_id: r.get(1)?,
                state: r.get(2)?,
                instruction: r.get(3)?,
                model_slot: r.get(4)?,
                resolution_json: json_parse(r.get(5)?),
                resolution_sha256: r.get(6)?,
                initial_tools_json: json_parse(r.get(7)?),
                initial_tools_sha256: r.get(8)?,
                continuation_index: r.get(9)?,
                round: r.get(10)?,
                next_message_seq: r.get(11)?,
                active_batch_id: r.get(12)?,
                terminal_outcome: r.get(13)?,
                cancel_intent_seq: r.get(14)?,
            })
        })?;
        for row in rows {
            let row = row?;
            snap.turns.insert(row.turn_id.clone(), row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT turn_id,seq,role,content_json FROM kernel_turn_messages WHERE project_id=?1 ORDER BY turn_id,seq",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(MessageRow {
                turn_id: r.get(0)?,
                seq: r.get(1)?,
                role: r.get(2)?,
                content_json: json_parse(r.get(3)?),
            })
        })?;
        for row in rows {
            let row = row?;
            snap.messages
                .entry(row.turn_id.clone())
                .or_default()
                .push(row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT effect_id,kind,turn_id,batch_id,batch_ordinal,tool_call_id,state,input_json,resolution_json,idempotency_key,current_attempt_no FROM kernel_effects WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(EffectRow {
                effect_id: r.get(0)?,
                kind: r.get(1)?,
                turn_id: r.get(2)?,
                batch_id: r.get(3)?,
                batch_ordinal: r.get(4)?,
                tool_call_id: r.get(5)?,
                state: r.get(6)?,
                input_json: json_parse(r.get(7)?),
                resolution_json: json_parse(r.get(8)?),
                idempotency_key: r.get(9)?,
                current_attempt_no: r.get(10)?,
            })
        })?;
        for row in rows {
            let row = row?;
            snap.effects.insert(row.effect_id.clone(), row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT attempt_id,effect_id,attempt_no,COALESCE(retry_class_r2,retry_class),worker_id,lease_incarnation,lease_token_sha256,leased_wall_ms,lease_duration_ms,lease_expires_wall_ms,heartbeat_seq,COALESCE(last_heartbeat_wall_ms,0),started_wall_ms,completed_wall_ms,state FROM kernel_effect_attempts WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(AttemptRow {
                attempt_id: r.get(0)?,
                effect_id: r.get(1)?,
                attempt_no: r.get(2)?,
                retry_class: r.get(3)?,
                worker_id: r.get(4)?,
                lease_incarnation: r.get(5)?,
                lease_token_sha256: r.get(6)?,
                leased_wall_ms: r.get(7)?,
                lease_duration_ms: r.get(8)?,
                lease_expires_wall_ms: r.get(9)?,
                heartbeat_seq: r.get(10)?,
                last_heartbeat_wall_ms: r.get(11)?,
                started_wall_ms: r.get(12)?,
                completed_wall_ms: r.get(13)?,
                state: r.get(14)?,
            })
        })?;
        for row in rows {
            let row = row?;
            snap.attempts.insert(row.attempt_id.clone(), row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT permission_id,turn_id,batch_id,ordinal,effect_id,state,decision FROM kernel_permissions WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(PermissionRow {
                permission_id: r.get(0)?,
                turn_id: r.get(1)?,
                batch_id: r.get(2)?,
                ordinal: r.get(3)?,
                effect_id: r.get(4)?,
                state: r.get(5)?,
                decision: r.get(6)?,
            })
        })?;
        for row in rows {
            let row = row?;
            snap.permissions.insert(row.permission_id.clone(), row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT usage_entry_id,effect_id,attempt_id,state,cost_millicents,reserved_mc FROM kernel_usage_entries WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(UsageRow {
                usage_entry_id: r.get(0)?,
                effect_id: r.get(1)?,
                attempt_id: r.get(2)?,
                state: r.get(3)?,
                cost_millicents: r.get(4)?,
                reserved_mc: r.get(5)?,
            })
        })?;
        for row in rows {
            snap.usage.push(row?);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT recovery_id,effect_id,state,opened_event_seq,reopen_count,resolution_json FROM kernel_recovery_items WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(RecoveryRow {
                recovery_id: r.get(0)?,
                effect_id: r.get(1)?,
                state: r.get(2)?,
                opened_event_seq: r.get(3)?,
                reopen_count: r.get(4)?,
                resolution_json: r
                    .get::<_, Option<String>>(5)?
                    .and_then(|s| serde_json::from_str(&s).ok()),
            })
        })?;
        for row in rows {
            let row = row?;
            snap.recovery.insert(row.effect_id.clone(), row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT batch_id,ordinal,turn_id,tool_call_id,tool_name,input_json,status,effect_id,canonical_result_json,permission_class,writeguard_capture FROM kernel_tool_batch_items WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(BatchItemRow {
                batch_id: r.get(0)?,
                ordinal: r.get(1)?,
                turn_id: r.get(2)?,
                tool_call_id: r.get(3)?,
                tool_name: r.get(4)?,
                input_json: json_parse(r.get(5)?),
                status: r.get(6)?,
                effect_id: r.get(7)?,
                canonical_result_json: r.get::<_, Option<String>>(8)?.map(json_parse),
                permission_class: r.get(9)?,
                writeguard_capture: r.get(10)?,
            })
        })?;
        for row in rows {
            snap.batch_items.push(row?);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT command_id,kind,idempotency_key,payload_sha256,receipt_status,receipt_error_code FROM kernel_commands WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(CommandRow {
                command_id: r.get(0)?,
                kind: r.get(1)?,
                idempotency_key: r.get(2)?,
                payload_sha256: r.get(3)?,
                receipt_status: r.get(4)?,
                receipt_error_code: r.get(5)?,
            })
        })?;
        for row in rows {
            let row = row?;
            snap.commands
                .entry((row.kind.clone(), row.idempotency_key.clone()))
                .or_default()
                .push(row);
        }
    }
    {
        let mut st = conn.prepare(
            "SELECT attempt_id,MAX(checkpoint_seq) FROM kernel_stream_checkpoints WHERE project_id=?1 GROUP BY attempt_id",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (attempt_id, max_seq) = row?;
            snap.checkpoint_max_seq.insert(attempt_id, max_seq);
        }
    }
    {
        // INV-A1 witness 投影：effect_authorized 是 append-only 事实，纯
        // 事件扫描装载，不依赖 kernel_effects.state 的任何推断。
        let mut st = conn.prepare(
            "SELECT seq,payload_json FROM kernel_events WHERE project_id=?1 AND kind='effect_authorized' ORDER BY seq",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (seq, payload) = row?;
            if let Some(eid) = serde_json::from_str::<serde_json::Value>(&payload)
                .ok()
                .and_then(|v| v["effect_id"].as_str().map(str::to_string))
            {
                snap.authorized_effects.insert(eid, seq);
            }
        }
    }
    // R2-P3 T2：read_activation 投影——未失效行按 (turn,path) 取最新。
    {
        let mut st = conn.prepare(
            "SELECT activation_id,turn_id,path_canonical,digest,byte_len,read_attempt_id,created_event_seq
             FROM kernel_read_activations WHERE project_id=?1 AND invalidated_event_seq IS NULL
             ORDER BY created_event_seq ASC",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(ActivationRow {
                activation_id: r.get(0)?,
                turn_id: r.get(1)?,
                path_canonical: r.get(2)?,
                digest: r.get(3)?,
                byte_len: r.get(4)?,
                read_attempt_id: r.get(5)?,
                created_event_seq: r.get(6)?,
            })
        })?;
        for row in rows {
            // fail-loud 纪律（R2-ACCEPT-2 前置 2）：kernel loader 禁止
            // flatten——行损坏即装载失败，snapshot 缺省=fail-closed 拒绝
            // 面放大但绝不静默丢证据（静默丢行比响亮报错危险一个量
            // 级：attempts loader NULL heartbeat 病灶同族）。
            let row = row?;
            // ASC 序遍历覆写=同键最新者胜出。
            snap.activations
                .insert((row.turn_id.clone(), row.path_canonical.clone()), row);
        }
    }

    {
        let mut st = conn.prepare(
            "SELECT rule_id,tool,shape,effect,scope,agent_id,turn_id,provenance FROM kernel_permission_rules WHERE project_id=?1",
        )?;
        let rows = st.query_map([project_id], |r| {
            Ok(PermissionRuleRow {
                rule_id: r.get(0)?,
                tool: r.get(1)?,
                shape: r.get(2)?,
                effect: r.get(3)?,
                scope: r.get(4)?,
                agent_id: r.get(5)?,
                turn_id: r.get(6)?,
                provenance: r.get(7)?,
            })
        })?;
        // fail-loud 同上——permission_rules 若静默丢行，deny 规则蒸发
        // 是 fail-OPEN 方向（凭据词/bash deny 全靠规则在场），比激活
        // 丢失更危险；此处必须最响。
        let mut rules = Vec::new();
        for row in rows {
            rules.push(row?);
        }
        snap.permission_rules = rules;
    }

    Ok(snap)
}
