//! command envelope 与 idempotency 派生（R1-SPEC §3.2/§4.3/§4.6）。
//!
//! wall clock 纪律（spec §3.5）：一切进入决策事实的时间由 writer/runtime
//! 在 command envelope 处盖章为 `received_wall_ms`；worker/owner payload 自带
//! 的时间只是 observation evidence，不得权威驱动状态机。

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct CommandEnvelope {
    pub kind: String,
    pub idempotency_key: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub process_incarnation: String,
    pub causation_event_seq: Option<i64>,
    pub correlation_id: Option<String>,
    pub payload: Value,
    /// envelope 盖章时刻（epoch ms）。decider 的唯一时间真相。
    pub received_wall_ms: i64,
}

impl CommandEnvelope {
    pub fn new(kind: &str, idempotency_key: String, payload: Value, received_wall_ms: i64) -> Self {
        Self {
            kind: kind.to_string(),
            idempotency_key,
            actor_kind: "harness".into(),
            actor_id: "harness".into(),
            process_incarnation: String::new(),
            causation_event_seq: None,
            correlation_id: None,
            payload,
            received_wall_ms,
        }
    }

    pub fn with_incarnation(mut self, incarnation: &str) -> Self {
        self.process_incarnation = incarnation.to_string();
        self.actor_kind = "runtime".into();
        self.actor_id = format!("rt-{incarnation}");
        self
    }

    pub fn payload_sha256(&self) -> String {
        crate::kernel::canon::digest_canon(&self.payload).expect("payload must be canonicalizable")
    }

    /// spec §4.3：`cmd_` + sha256(project_id, kind, idempotency_key, payload_sha256) 前 32 hex。
    pub fn command_id(&self, project_id: &str) -> String {
        crate::kernel::canon::kernel_id(
            "cmd_",
            &[
                Value::String(project_id.into()),
                Value::String(self.kind.clone()),
                Value::String(self.idempotency_key.clone()),
                Value::String(self.payload_sha256()),
            ],
            32,
        )
    }
}

/// command receipt（writer commit 后经 reply channel 送达——这就是 worker
/// 等待的 committed ack，spec §3.6：receipt 只在 commit 后发出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub command_id: String,
    pub status: ReceiptStatus,
    pub error_code: Option<String>,
    /// R2-P4 cancel 反压通知（spec §5.2 实现缝）：accept 不变语义——
    /// heartbeat 接受仍只证 liveness；notice 是附带的的信息性侧信道，
    /// 当前唯一词表值 "turn_cancelling"。worker heartbeat 线程读此通知
    /// 置停流旗→StreamSink false→Interrupted（legacy 票 04 唯一反压
    /// 通道）。不污染 receipt 接受语义：notice 永远不改变 status。
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    Accepted,
    Rejected,
}

impl ReceiptStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }
}

/// idempotency key 派生（spec §4.3 表）。lease token 由 command submitter
/// 生成放入 command，hash 后持久化——本 crate 不生成随机数进决策面。
pub fn lease_key(effect_id: &str, attempt_no: i64) -> String {
    format!("lease:{effect_id}:{attempt_no}")
}
pub fn start_key(effect_id: &str, attempt_id: &str) -> String {
    format!("start:{effect_id}:{attempt_id}")
}
pub fn heartbeat_key(effect_id: &str, attempt_id: &str, seq: i64) -> String {
    format!("heartbeat:{effect_id}:{attempt_id}:{seq}")
}
pub fn complete_key(effect_id: &str, attempt_id: &str) -> String {
    format!("complete:{effect_id}:{attempt_id}")
}
pub fn permission_key(permission_id: &str, decision: &str) -> String {
    format!("perm:{permission_id}:{decision}")
}
/// checkpoint 幂等 key：attempt 内 seq 唯一——worker 本地计数器与
/// durable seq 对齐（decider 校验 max+1），重提交 exact-duplicate 幂等。
pub fn checkpoint_key(effect_id: &str, attempt_id: &str, seq: i64) -> String {
    format!("ckpt-{effect_id}-{attempt_id}-{seq}")
}

pub fn scan_key(project_id: &str, process_incarnation: &str) -> String {
    format!("scan:{project_id}:{process_incarnation}")
}
/// spec v1.2 §4.3：episode 判别——`opened_event_seq` 由 decider 从 snapshot
/// 派生而非 caller 填写；无 open item 时以 0 派生。同一 episode 重复提交正确
/// 幂等；retry 后 item 复活使 opened_event_seq 前进，错误的第二次 retry 成为
/// 新 envelope 被状态机显式 unsupported_retry 拒绝，绝不被幂等短路吞掉。
pub fn recovery_key(
    effect_id: &str,
    opened_event_seq: i64,
    decision: &str,
    evidence_sha256: &str,
) -> String {
    format!("recovery:{effect_id}:{opened_event_seq}:{decision}:{evidence_sha256}")
}
