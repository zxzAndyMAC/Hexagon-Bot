//! 内核竖切影子（R1-SPEC v1.2）。模块边界按 spec §3.1：
//!
//! - `canon`：canonical JSON/digest 唯一面；
//! - `fixture_write`：写副作用语义探针（测试夹具，非生产写工具替身）；
//! - 词表（command/event kind）集中登记于本文件（spec §4.6：新增 kind 必须
//!   同步 schema_version、测试与 glossary）。reader/decider 遇到未知 version
//!   或未知 kind 必须 fail-closed。
//!
//! R1 是影子验证不是产品替换：shadow 模式只读 legacy 静态配置并写 kernel_*
//! 表；不消费 legacy runtime，不改 legacy 写路径，不双写投影（spec §0 冻结）。

pub mod canon;
#[cfg(test)]
pub mod cassette;
pub mod clock;
pub mod cmd;
pub mod crash_hooks;
pub mod decider;
pub mod exporter;
#[cfg(test)]
pub mod fixture;
pub mod fixture_write;
#[cfg(test)]
mod golden;
pub mod parity;
pub mod runtime;
pub mod schema;
pub mod usage_pure;
pub mod writer;

/// spec §2.1 fixture constants——shadow_fixture precondition 的 pure 验证基准。
/// 它们不是测试私有值：decider 的窄 grammar 匹配依赖同一组常量（spec §3.8）。
pub const FIXTURE_PROJECT_ID: &str = "p_kernel_r1";
pub const FIXTURE_AGENT_ID: &str = "a0";
pub const FIXTURE_INSTRUCTION: &str = "Run the kernel R1 golden fixture.";
pub const SEED_SHA256: &str = "3f4425820c31534490af18d495cc2c7b3ba8ff53f911ced03675729304499835";
pub const TAIL_SHA256: &str = "f85acd58d7ae7fd88f9d87756f41637bdd2434072f5ff83d646ca95c1b727713";
pub const WRITE_SHA256: &str = "87bec775b4e7ac0d92529df7de2d14270d9124c8eb9c85cec8ce51ad986c4dfc";
pub const WRITE_BYTE_LEN: u64 = 17;
pub const WRITE_CONTENT: &str = "fixture-write-v1\n";
pub const WRITE_TARGET_REL: &str = "out.txt";
pub const FINAL_TEXT: &str = "kernel fixture final v1";
/// legacy 当前 MAX_TOOL_ROUNDS（spec §2.1 dynamic tail rounds 行）。
pub const MAX_TOOL_ROUNDS: i64 = 32;

/// v1 全部 command/event row 的 schema_version（spec §4.6）。
pub const SCHEMA_VERSION_V1: i64 = 1;

// ---- command kind 词表（spec §4.6）----
pub const CMD_CONFIGURE_KERNEL: &str = "ConfigureKernel";
pub const CMD_SUBMIT_TURN: &str = "SubmitTurn";
pub const CMD_LEASE_EFFECT: &str = "LeaseEffect";
pub const CMD_MARK_EFFECT_STARTED: &str = "MarkEffectStarted";
pub const CMD_HEARTBEAT_EFFECT: &str = "HeartbeatEffect";
pub const CMD_COMPLETE_EFFECT: &str = "CompleteEffect";
pub const CMD_RESOLVE_PERMISSION: &str = "ResolvePermission";
pub const CMD_SCAN_RECOVERY: &str = "ScanRecovery";
/// R2-P4 cancel（spec §5.2）：owner 显式终局意图，high lane。
pub const CMD_CANCEL_TURN: &str = "CancelTurn";
pub const CMD_COMMIT_STREAM_CHECKPOINT: &str = "CommitStreamCheckpoint";
pub const CMD_RESOLVE_RECOVERY: &str = "ResolveRecovery";
// spec §5.1：worker 是 checkpoint 唯一来源——stream 循环内三触发器
// （4KB/1s/block 边界）取先到。高频 command，写放大上界约每秒一条。
pub const COMMAND_KINDS: &[&str] = &[
    CMD_CONFIGURE_KERNEL,
    CMD_SUBMIT_TURN,
    CMD_LEASE_EFFECT,
    CMD_MARK_EFFECT_STARTED,
    CMD_HEARTBEAT_EFFECT,
    CMD_CANCEL_TURN,
    CMD_COMPLETE_EFFECT,
    CMD_RESOLVE_PERMISSION,
    CMD_SCAN_RECOVERY,
    CMD_RESOLVE_RECOVERY,
    CMD_COMMIT_STREAM_CHECKPOINT,
];

// ---- event kind 词表（spec §4.6）----
pub const EV_KERNEL_CONFIGURED: &str = "kernel_configured";
pub const EV_TURN_ADMITTED: &str = "turn_admitted";
pub const EV_EFFECT_INTENT_COMMITTED: &str = "effect_intent_committed";
pub const EV_EFFECT_LEASE_COMMITTED: &str = "effect_lease_committed";
pub const EV_EFFECT_STARTED: &str = "effect_started";
pub const EV_EFFECT_FINISHED: &str = "effect_finished";
pub const EV_EFFECT_DENIED: &str = "effect_denied";
pub const EV_EFFECT_COMPLETION_REJECTED: &str = "effect_completion_rejected";
pub const EV_EFFECT_OUTCOME_CLASSIFIED: &str = "effect_outcome_classified";
pub const EV_EFFECT_RETIRED: &str = "effect_retired";
pub const EV_EFFECT_AUTHORIZED: &str = "effect_authorized";
pub const EV_MODEL_OUTPUT_OBSERVED: &str = "model_output_observed";
pub const EV_TOOL_BATCH_DECIDED: &str = "tool_batch_decided";
pub const EV_PERMISSION_REQUESTED: &str = "permission_requested";
pub const EV_PERMISSION_RESOLVED: &str = "permission_resolved";
pub const EV_TOOL_RESULTS_COMMITTED: &str = "tool_results_committed";
pub const EV_USAGE_RESERVED: &str = "usage_reserved";
pub const EV_USAGE_SETTLED: &str = "usage_settled";
pub const EV_USAGE_VOIDED: &str = "usage_voided";
pub const EV_STREAM_CHECKPOINT_COMMITTED: &str = "stream_checkpoint_committed";
pub const EV_TURN_TERMINAL: &str = "turn_terminal";
/// R2-P4：cancel intent commit 事实——一旦落库后续 completion winner
/// 不得复活 turn（spec §5.2 核心语义）。
pub const EV_TURN_CANCEL_COMMITTED: &str = "turn_cancel_committed";
pub const EV_RECOVERY_REQUIRED: &str = "recovery_required";
pub const EV_RECOVERY_RESOLVED: &str = "recovery_resolved";

// ---- R2 词表地基（spec v1.5 frozen 部分；实现落在后续包，登记先行是
// R1 §4.2 集中词表纪律——fail-closed 闸只认登记词）----
/// spec §6：epoch 是事实不是配置——项目首次 internal_kernel-routed
/// turn 的 admission 即 epoch 事件（P5 冻结最终词表形）。
/// spec §3.1.4：in-turn transport retry——同 logical effect attempt_no+1
/// 的 live 政策重试（非 recovery 语义、不需 owner 介入）。
pub const EV_EFFECT_RETRY_COMMITTED: &str = "effect_retry_committed";
pub const EV_KERNEL_EPOCH_COMMITTED: &str = "kernel_epoch_committed";
/// spec §4.2 幽灵预占三层触发之自然层：in-flight drain 到零后 runtime
/// 停止流程强制执行最终 ScanRecovery 再退出并落本 fact——runtime 死活
/// 的最强证据形态，会计展示面区分活跃/残留的依据。
pub const EV_KERNEL_RUNTIME_STOPPED: &str = "kernel_runtime_stopped";

/// spec §4.1：kernel_runtime_modes 词表全集。off/shadow_fixture 继承
/// R1（shadow_fixture 仍 test-only）；internal_kernel 是 R2 路由目标态。
/// 持久化形状见 0091 migration（additive mode_r2 列，COALESCE 读取）。
pub const MODE_OFF: &str = "off";
pub const MODE_SHADOW_FIXTURE: &str = "shadow_fixture";
pub const MODE_INTERNAL_KERNEL: &str = "internal_kernel";

pub const EVENT_KINDS: &[&str] = &[
    EV_KERNEL_CONFIGURED,
    EV_TURN_ADMITTED,
    EV_EFFECT_INTENT_COMMITTED,
    EV_EFFECT_LEASE_COMMITTED,
    EV_EFFECT_STARTED,
    EV_EFFECT_FINISHED,
    EV_EFFECT_DENIED,
    EV_EFFECT_COMPLETION_REJECTED,
    EV_EFFECT_OUTCOME_CLASSIFIED,
    EV_EFFECT_RETIRED,
    EV_EFFECT_AUTHORIZED,
    EV_MODEL_OUTPUT_OBSERVED,
    EV_TOOL_BATCH_DECIDED,
    EV_PERMISSION_REQUESTED,
    EV_PERMISSION_RESOLVED,
    EV_TOOL_RESULTS_COMMITTED,
    EV_USAGE_RESERVED,
    EV_USAGE_SETTLED,
    EV_USAGE_VOIDED,
    EV_STREAM_CHECKPOINT_COMMITTED,
    EV_TURN_TERMINAL,
    EV_TURN_CANCEL_COMMITTED,
    EV_RECOVERY_REQUIRED,
    EV_RECOVERY_RESOLVED,
    EV_EFFECT_RETRY_COMMITTED,
    EV_KERNEL_EPOCH_COMMITTED,
    EV_KERNEL_RUNTIME_STOPPED,
];

/// fail-closed 闸（spec §4.6）：未知 kind 就是拒绝，不容忍前向漂移。
pub fn known_command_kind(kind: &str) -> bool {
    COMMAND_KINDS.contains(&kind)
}

pub fn known_event_kind(kind: &str) -> bool {
    EVENT_KINDS.contains(&kind)
}

#[cfg(test)]
mod tests {
    #[test]
    fn vocabulary_is_complete_and_unique() {
        // R2-P4 行为变更说明（测试守门纪律）：CancelTurn+turn_cancel_committed
        // 入词表（spec §5.2 毕业），计数 10→11/26→27；R1 时代「未纳入」
        // 负向断言随毕业反转为正向。
        assert_eq!(super::COMMAND_KINDS.len(), 11);
        assert_eq!(super::EVENT_KINDS.len(), 27);
        let mut cmds = super::COMMAND_KINDS.to_vec();
        cmds.sort_unstable();
        cmds.dedup();
        assert_eq!(cmds.len(), 11, "command kinds must be unique");
        let mut evs = super::EVENT_KINDS.to_vec();
        evs.sort_unstable();
        evs.dedup();
        assert_eq!(evs.len(), 27, "event kinds must be unique");
        assert!(super::known_command_kind("SubmitTurn"));
        assert!(super::known_command_kind("CancelTurn")); // R2-P4：spec §5.2 毕业
        assert!(super::known_event_kind("turn_terminal"));
        assert!(!super::known_event_kind("turn_admission_rejected")); // spec §4.6：receipt 承载
    }
}

/// runtime 边界时钟（spec §3.5：wall clock 只在 envelope 盖章处进入决策
/// 事实）。decider 绝不调用本函数——它在 writer/runtime/worker 侧。
pub fn measure_wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// snapshot/dispatcher 共用的 JSON 解析小助手。
pub fn schema_json(s: String) -> serde_json::Value {
    serde_json::from_str(&s).unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
mod decider_props;
#[cfg(test)]
mod p0_tests;
#[cfg(test)]
mod p1_tests;
#[cfg(test)]
mod p2_tests;
#[cfg(test)]
mod p4_tests;
#[cfg(test)]
mod p5_latency;
#[cfg(test)]
mod r2p1_tests;
#[cfg(test)]
mod r2p2_tests;
#[cfg(test)]
mod r2p3_tests;
#[cfg(test)]
mod r2p4_tests;
#[cfg(test)]
mod r2p5_tests;
