//! pure decider 属性测试（R1-SPEC §3.5/§8.1 + 仓库 D12 纪律：新判定面必须
//! 配 proptest，不只样例测试）。覆盖：decision 纯度、command idempotency、
//! heartbeat seq 纪律、terminal 后 lease 拒绝、unknown kind fail-closed。

use super::cmd::CommandEnvelope;
use super::decider::{decide, Mutation};
use super::schema::{AttemptRow, DeciderSnapshot, EffectRow};
use proptest::prelude::*;
use serde_json::json;

fn envelope(kind: &str, key: &str, payload: serde_json::Value) -> CommandEnvelope {
    CommandEnvelope::new(kind, key.into(), payload, 1_700_000_000_000)
}

fn batch_fingerprint(batch: &super::decider::DecisionBatch) -> String {
    // DecisionBatch 的结构指纹：receipt + event kinds/payloads + mutation 数。
    // 纯函数的实证面：同 snapshot+command 两次指纹必须一致（spec §3.5 第一条）。
    let mut fp = String::new();
    fp.push_str(batch.receipt_status.as_str());
    fp.push_str(batch.receipt_error_code.as_deref().unwrap_or("-"));
    for ev in &batch.events {
        fp.push_str(&ev.kind);
        fp.push_str(&crate::kernel::canon::canonical_string(&ev.payload).unwrap_or_default());
    }
    fp.push_str(&format!(":{}", batch.mutations.len()));
    fp
}

proptest! {
    /// spec §3.5 合同第一条：相同 snapshot + 相同 command bytes => 相同
    /// DecisionBatch。随机 kind/payload 在空 snapshot 上两跑必须同构。
    #[test]
    fn decide_is_pure_on_random_commands(
        kind in "[A-Za-z]{4,16}",
        key in "[a-z0-9]{1,12}",
        nonce in any::<u64>(),
    ) {
        let snap = DeciderSnapshot::default();
        let payload = json!({"nonce": nonce});
        let cmd = envelope(&kind, &key, payload);
        let a = decide(&snap, "p_kernel_r1", &cmd);
        let b = decide(&snap, "p_kernel_r1", &cmd);
        prop_assert_eq!(batch_fingerprint(&a), batch_fingerprint(&b));
    }

    /// 未知 command kind fail-closed（spec §4.6：reader/decider 遇到未知
    /// kind 必须 fail-closed）。
    #[test]
    fn unknown_kind_always_rejected(kind in "[a-z]{5,12}") {
        if super::known_command_kind(&kind) {
            return Ok(());
        }
        let snap = DeciderSnapshot::default();
        let cmd = envelope(&kind, "k", json!({}));
        let batch = decide(&snap, "p_kernel_r1", &cmd);
        prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
    }

    /// heartbeat seq 纪律（spec §3.6）：严格 +1 之外全是 typed rejection——
    /// gap 与 reorder 同罪。
    #[test]
    fn heartbeat_gap_rejected(
        existing_seq in 0i64..10,
        delta in -5i64..10i64,
    ) {
        let mut snap = DeciderSnapshot::default();
        let attempt_id = "ka_test".to_string();
        snap.attempts.insert(attempt_id.clone(), AttemptRow {
            attempt_id: attempt_id.clone(),
            effect_id: "ke_test".into(),
            attempt_no: 1,
            retry_class: "initial".into(),
            worker_id: "w".into(),
            lease_incarnation: String::new(),
            lease_token_sha256: "tok".into(),
            leased_wall_ms: 0,
            lease_duration_ms: 1000,
            lease_expires_wall_ms: 1000,
            heartbeat_seq: existing_seq,
            started_wall_ms: Some(1),
            completed_wall_ms: None,
            state: "started".into(),
        });
        let new_seq = existing_seq + delta;
        let cmd = envelope(
            super::CMD_HEARTBEAT_EFFECT,
            &format!("hb-{existing_seq}-{new_seq}"),
            json!({
                "effect_id": "ke_test",
                "attempt_id": attempt_id,
                "lease_token_sha256": "tok",
                "heartbeat_seq": new_seq,
            }),
        );
        let batch = decide(&snap, "p_kernel_r1", &cmd);
        if new_seq == existing_seq + 1 {
            prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Accepted);
            // heartbeat 永不追加 domain event（spec §4.5 唯一例外）。
            prop_assert!(batch.events.is_empty());
        } else {
            prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
            prop_assert_eq!(batch.receipt_error_code.as_deref(), Some("heartbeat_gap"));
        }
    }

    /// terminal effect 不得 lease（spec §3.4 terminal 行：无出口）。
    #[test]
    fn terminal_effect_never_leased(state in "(succeeded|failed|denied|abandoned|retired|cancelled)") {
        let mut snap = DeciderSnapshot::default();
        snap.effects.insert("ke_t".into(), EffectRow {
            effect_id: "ke_t".into(),
            kind: "model_request".into(),
            turn_id: None,
            batch_id: None,
            batch_ordinal: None,
            tool_call_id: None,
            state: state.clone(),
            input_json: json!({}),
            resolution_json: json!({}),
            idempotency_key: "k".into(),
            current_attempt_no: 0,
        });
        let cmd = envelope(
            super::CMD_LEASE_EFFECT,
            &format!("lease-{state}"),
            json!({
                "effect_id": "ke_t",
                "attempt_no": 1,
                "worker_id": "w",
                "lease_duration_ms": 1000,
                "lease_token_sha256": "tok",
            }),
        );
        let batch = decide(&snap, "p_kernel_r1", &cmd);
        prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
        prop_assert_eq!(batch.receipt_error_code.as_deref(), Some("terminal_effect"));
    }

    /// heartbeat mutation 不伪造 event seq（spec §4.5 例外纪律的镜像验证）：
    /// heartbeat batch 里不得出现任何带 event ordinal 的 mutation 面——
    /// 只许 UpdateAttemptHeartbeat。
    #[test]
    fn heartbeat_mutations_carry_no_events(seq in 1i64..8) {
        let mut snap = DeciderSnapshot::default();
        snap.attempts.insert("ka_h".into(), AttemptRow {
            attempt_id: "ka_h".into(),
            effect_id: "ke_h".into(),
            attempt_no: 1,
            retry_class: "initial".into(),
            worker_id: "w".into(),
            lease_incarnation: String::new(),
            lease_token_sha256: "tok".into(),
            leased_wall_ms: 0,
            lease_duration_ms: 1000,
            lease_expires_wall_ms: 1000,
            heartbeat_seq: seq - 1,
            started_wall_ms: Some(1),
            completed_wall_ms: None,
            state: "started".into(),
        });
        let cmd = envelope(
            super::CMD_HEARTBEAT_EFFECT,
            &format!("hb-pure-{seq}"),
            json!({
                "effect_id": "ke_h",
                "attempt_id": "ka_h",
                "lease_token_sha256": "tok",
                "heartbeat_seq": seq,
            }),
        );
        let batch = decide(&snap, "p_kernel_r1", &cmd);
        prop_assert!(batch.events.is_empty());
        for m in &batch.mutations {
            let is_hb = matches!(m, Mutation::UpdateAttemptHeartbeat{..});
            prop_assert!(is_hb);
        }
    }
}

/// D12/spec §8.1：窄权限文法 fail-closed 属性——任意输入只有 exact fixture
/// grammar 命中 allow/ask；一切其它（含近似拼写、额外字段、大小写变体、
/// 嵌套注入）都落 Unsupported，绝不放大成 ask/allow。
#[test]
fn narrow_classify_fail_closed_on_random_inputs() {
    use proptest::prelude::*;
    let golden = crate::kernel::fixture_write::FixtureWriteFile::golden_input();
    proptest!(|(name in "[a-z_]{1,24}", path in "[a-zA-Z0-9_./]{0,32}", extra in proptest::bool::ANY)| {
        let input = if extra {
            serde_json::json!({"path": path, "extra": true})
        } else {
            serde_json::json!({"path": path})
        };
        let class = super::decider::narrow_classify(&name, &input);
        let is_exact_read = name == "fs_read"
            && (input == serde_json::json!({"path":"seed.txt"}) || input == serde_json::json!({"path":"tail.txt"}));
        let is_exact_write = name == "fixture_write_file" && input == golden;
        match class {
            super::decider::NarrowClass::Allow => prop_assert!(is_exact_read, "allow requires exact fs_read fixture input"),
            super::decider::NarrowClass::Ask => prop_assert!(is_exact_write, "ask requires exact fixture_write_file golden input"),
            super::decider::NarrowClass::Unsupported => {
                prop_assert!(!is_exact_read && !is_exact_write, "exact grammar input must never fall to unsupported");
            }
        }
    });
}
