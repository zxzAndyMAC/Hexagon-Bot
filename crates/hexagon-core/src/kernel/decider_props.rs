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
            last_heartbeat_wall_ms: 0,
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
            last_heartbeat_wall_ms: 0,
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
        // R2-P3 语义更新：bare narrow_classify 对 fs_read 永远 Unsupported——
        // 证据时代无 evidence 上下文不可判定，fail-closed（判定唯一入口是
        // 批决策期的 classify_fs_read_evidence 回放）。Allow/Deny 都不可能
        // 从 bare 调用产出。
        let is_exact_write = name == "fixture_write_file" && input == golden;
        match class {
            super::decider::NarrowClass::Ask => prop_assert!(is_exact_write, "ask requires exact fixture_write_file golden input"),
            super::decider::NarrowClass::Unsupported => {
                prop_assert!(!is_exact_write, "exact grammar input must never fall to unsupported");
            }
            super::decider::NarrowClass::Allow
            | super::decider::NarrowClass::Deny
            | super::decider::NarrowClass::ActivationMissing
            | super::decider::NarrowClass::CaptureMissing => {
                prop_assert!(false, "bare narrow_classify must never allow/deny/gate in evidence era");
            }
        }
    });
}

// ---------- §6.3(b) living-row 复活序次 proptest ----------
//
// 连续崩溃不进 R1 进程级 mandatory matrix，但 retry→再 unknown 的事实链
// 闭环必须在 R1 内钉死——proptest 覆盖该序次（spec §6.3 两条结构性纪律
// 之 b）。驱动面：pure decider 上跑 scan/resolve 序列，crash cycle 用直接
// snapshot 突变模拟（lease+start 是 dispatcher/runtime 事实，不属于
// recovery decider 判定面）。不变量：
//  1. 每 effect 至多一行 living item（UNIQUE 语义）
//  2. recovery_id 首建派生后跨复活稳定，永不重派（spec v1.2 patch）
//  3. reopen_count 单调不减；>=1 后 retry 永远 unsupported_retry
//  4. evidence mismatch 的 confirm 永远 reject 且 item 保持 open
//  5. resolved 后任何进一步 decision 都 reject（episode 关闭）

use super::schema::RecoveryRow;

/// recovery 子集的内存 mutation applier——只服务 proptest 序次驱动，
/// 不是 writer 逻辑（writer 的 SQL 应用面由集成测试覆盖）。
fn apply_recovery_mutations(snap: &mut DeciderSnapshot, mutations: &[Mutation]) {
    for m in mutations {
        match m {
            Mutation::UpdateEffect {
                effect_id,
                state,
                current_attempt_no,
                ..
            } => {
                if let Some(e) = snap.effects.get_mut(effect_id) {
                    e.state = state.clone();
                    e.current_attempt_no = *current_attempt_no;
                }
            }
            Mutation::UpdateAttempt {
                attempt_id, state, ..
            } => {
                if let Some(a) = snap.attempts.get_mut(attempt_id) {
                    a.state = state.clone();
                }
            }
            Mutation::UpsertRecoveryOpen {
                recovery_id,
                effect_id,
                opened_event_ordinal,
                ..
            } => {
                // living-row 语义：存在则复活（reopen_count+1、resolution
                // 清零、opened_event_seq 前进），不存在则首建（spec §4.5）。
                if let Some(row) = snap.recovery.get_mut(effect_id) {
                    row.state = "open".into();
                    row.reopen_count += 1;
                    row.resolution_json = None;
                    row.opened_event_seq = *opened_event_ordinal as i64;
                    assert_eq!(
                        &row.recovery_id, recovery_id,
                        "recovery_id 复活不重派（spec v1.2）"
                    );
                } else {
                    snap.recovery.insert(
                        effect_id.clone(),
                        RecoveryRow {
                            recovery_id: recovery_id.clone(),
                            effect_id: effect_id.clone(),
                            state: "open".into(),
                            opened_event_seq: *opened_event_ordinal as i64,
                            reopen_count: 0,
                            resolution_json: None,
                        },
                    );
                }
            }
            Mutation::ResolveRecoveryItem {
                effect_id,
                resolution_json,
                ..
            } => {
                if let Some(row) = snap.recovery.get_mut(effect_id) {
                    row.state = "resolved".into();
                    row.resolution_json = Some(resolution_json.clone());
                }
            }
            _ => {}
        }
    }
}

fn fixture_write_effect_snapshot(effect_id: &str, attempt_no: i64) -> DeciderSnapshot {
    let mut snap = DeciderSnapshot::default();
    snap.effects.insert(
        effect_id.into(),
        EffectRow {
            effect_id: effect_id.into(),
            kind: "tool".into(),
            turn_id: Some("ktr_t".into()),
            batch_id: Some("kb_t".into()),
            batch_ordinal: Some(1),
            tool_call_id: Some("tc_w".into()),
            state: "running".into(),
            input_json: json!({
                "tool_name": "fixture_write_file",
                "input": {
                    "path": "out.txt",
                    "expected_sha256": crate::kernel::WRITE_SHA256,
                    "expected_byte_len": 17,
                },
            }),
            resolution_json: json!({}),
            idempotency_key: "k".into(),
            current_attempt_no: attempt_no,
        },
    );
    let attempt_id = super::decider::attempt_id_of("p_kernel_r1", effect_id, attempt_no);
    snap.attempts.insert(
        attempt_id.clone(),
        AttemptRow {
            attempt_id,
            effect_id: effect_id.into(),
            attempt_no,
            retry_class: "initial".into(),
            worker_id: "w".into(),
            lease_incarnation: "dead-incarnation".into(),
            lease_token_sha256: "tok".into(),
            leased_wall_ms: 0,
            lease_duration_ms: 1000,
            lease_expires_wall_ms: 1000,
            heartbeat_seq: 0,
            last_heartbeat_wall_ms: 0,
            started_wall_ms: Some(1),
            completed_wall_ms: None,
            state: "started".into(),
        },
    );
    snap
}

proptest! {
    /// retry→再 unknown 复活序次（spec §6.3b/§4.5）：随机 decision/crash
    /// cycle 序列下 living-row 语义闭环。
    #[test]
    fn living_row_revival_ordering(
        ops in prop::collection::vec(
            prop::sample::select(vec!["retry", "confirm_bad", "abandon", "crashcycle", "rescan"]),
            1..10usize,
        ),
    ) {
        let effect_id = "ke_lr".to_string();
        let mut snap = fixture_write_effect_snapshot(&effect_id, 1);
        let mut attempt_no = 1i64;
        let mut scan_count = 0u32;
        let scan = |incarnation: &str, n: u32| -> CommandEnvelope {
            // decider 读 envelope.process_incarnation 字段（runtime 用
            // with_incarnation 设置）——payload 里的同名键只是事实镜像。
            envelope(
                super::CMD_SCAN_RECOVERY,
                &format!("scan-{incarnation}-{n}"),
                json!({"process_incarnation": incarnation}),
            )
            .with_incarnation(incarnation)
        };
        // 首次 scan：started+foreign → outcome_unknown + item open。
        let batch = decide(&snap, "p_kernel_r1", &scan("parent", 0));
        prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Accepted);
        apply_recovery_mutations(&mut snap, &batch.mutations);
        prop_assert_eq!(snap.effects[&effect_id].state.as_str(), "outcome_unknown");
        prop_assert_eq!(snap.recovery.len(), 1, "living row 至多一行");
        let original_recovery_id = snap.recovery[&effect_id].recovery_id.clone();
        scan_count += 1;

        for op in ops {
            match op {
                "retry" => {
                    let reopen = snap.recovery[&effect_id].reopen_count;
                    let was_open = snap.recovery[&effect_id].state == "open";
                    let cmd = envelope(
                        super::CMD_RESOLVE_RECOVERY,
                        &format!("rr-{}-{}", scan_count, attempt_no),
                        json!({"effect_id": effect_id, "decision": "retry_same_resolution", "reason": "r"}),
                    );
                    let batch = decide(&snap, "p_kernel_r1", &cmd);
                    if was_open && reopen == 0 && snap.effects[&effect_id].state.as_str() == "outcome_unknown" {
                        prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Accepted);
                    } else {
                        // 复活过一次后 retry 永远关闭；resolved/非 unknown
                        // 态也拒绝（spec §6.5 表）。
                        prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
                    }
                    apply_recovery_mutations(&mut snap, &batch.mutations);
                }
                "confirm_bad" => {
                    let cmd = envelope(
                        super::CMD_RESOLVE_RECOVERY,
                        &format!("cb-{}-{}", scan_count, attempt_no),
                        json!({
                            "effect_id": effect_id,
                            "decision": "confirm_observed",
                            "evidence": {"sha256": "bad", "byte_len": 17},
                        }),
                    );
                    let batch = decide(&snap, "p_kernel_r1", &cmd);
                    prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
                    if snap.recovery[&effect_id].state == "open" {
                        prop_assert_eq!(
                            snap.effects[&effect_id].state.as_str(), "outcome_unknown",
                            "mismatch 不得部分接受——保持 unknown"
                        );
                    }
                }
                "abandon" => {
                    let cmd = envelope(
                        super::CMD_RESOLVE_RECOVERY,
                        &format!("ab-{}-{}", scan_count, attempt_no),
                        json!({"effect_id": effect_id, "decision": "abandon", "reason": "r"}),
                    );
                    let batch = decide(&snap, "p_kernel_r1", &cmd);
                    apply_recovery_mutations(&mut snap, &batch.mutations);
                }
                "crashcycle" => {
                    // 直接突变模拟 retry 后再 lease+start+死亡（dispatcher
                    // 事实不属于 recovery decider 判定面），然后 scan。
                    if snap.effects[&effect_id].state == "pending" {
                        attempt_no += 1;
                        let aid = super::decider::attempt_id_of("p_kernel_r1", &effect_id, attempt_no);
                        snap.attempts.insert(aid.clone(), AttemptRow {
                            attempt_id: aid,
                            effect_id: effect_id.clone(),
                            attempt_no,
                            retry_class: "same_resolution_retry".into(),
                            worker_id: "w".into(),
                            lease_incarnation: "dead-incarnation".into(),
                            lease_token_sha256: "tok2".into(),
                            leased_wall_ms: 0,
                            lease_duration_ms: 1000,
                            lease_expires_wall_ms: 1000,
                            heartbeat_seq: 0,
                            last_heartbeat_wall_ms: 0,
                            started_wall_ms: Some(1),
                            completed_wall_ms: None,
                            state: "started".into(),
                        });
                        snap.effects.get_mut(&effect_id).unwrap().state = "running".into();
                        snap.effects.get_mut(&effect_id).unwrap().current_attempt_no = attempt_no;
                    }
                    scan_count += 1;
                    let batch = decide(&snap, "p_kernel_r1", &scan("parent", scan_count));
                    prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Accepted);
                    apply_recovery_mutations(&mut snap, &batch.mutations);
                }
                "rescan" => {
                    // 扫描中途崩溃结构性等于扫描未发生——重扫幂等：outcome_
                    // unknown 态的 effect 不在 leased/running，扫描不产生
                    // 任何新事实。
                    scan_count += 1;
                    let events_before = snap.recovery[&effect_id].reopen_count;
                    let batch = decide(&snap, "p_kernel_r1", &scan("parent", scan_count));
                    prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Accepted);
                    apply_recovery_mutations(&mut snap, &batch.mutations);
                    prop_assert_eq!(
                        snap.recovery[&effect_id].reopen_count, events_before,
                        "重扫不重复分类"
                    );
                }
                _ => unreachable!(),
            }
            // 全程不变量。
            prop_assert_eq!(snap.recovery.len(), 1, "living row UNIQUE");
            prop_assert_eq!(
                &snap.recovery[&effect_id].recovery_id, &original_recovery_id,
                "recovery_id 跨复活稳定"
            );
        }
    }
}

proptest! {
    /// INV-A1 显式授权 witness（R2 spec v1.5 §3.5.3 硬化措辞）：lease
    /// decider 独立核验 durable effect_authorized fact，不靠状态推断。
    /// 攻击用例——人为绕过状态机：effect 被伪造 mutation 直接置 pending
    /// （permission 流程从未发生、witness 从未写入）也必须 fail-closed。
    /// witness 存在时（seq 序由 snapshot 装载边界结构性保证 < lease seq）
    /// lease 放行。本质分类驱动：fixture_write_file golden input 属 Ask
    /// 类必须 witness；fs_read golden input 属 Allow 类无需 witness。
    #[test]
    fn lease_requires_authorization_witness_independent_of_state(
        witness_present in proptest::bool::ANY,
        surface in 0u8..5,
    ) {
        let mut snap = DeciderSnapshot::default();
        // R2-FIX-1（R2-ACCEPT-1 concern 1）：攻击用例扩展到真实毕业面
        // fs_write/fs_patch——此前它们落 narrow_classify 的 Unsupported 臂
        // 闸结构性不触发；现在写面统一要求 witness，伪造 pending 无
        // witness 必须 fail-closed，witness 在（无论 owner/rule 来源）
        // 放行。fs_read 是 Allow 类对照面（读无需授权前置）。
        let (tool_name, input, permissioned) = match surface {
            0 => (
                "fixture_write_file",
                crate::kernel::fixture_write::FixtureWriteFile::golden_input(),
                true,
            ),
            1 => ("fs_write", json!({"path":"src/x.txt","content":"y"}), true),
            2 => ("fs_patch", json!({"path":"src/x.txt","edits":[]}), true),
            // R2-P4 T3：bash 真实毕业面进攻击矩阵——窄分类 Ask 类必须
            // witness（kind 词表纯函数闸，复审明示勿留 Unsupported 盲区）。
            3 => ("bash", json!({"cmd":"echo hi"}), true),
            _ => ("fs_read", json!({"path":"seed.txt"}), false),
        };
        let is_write = permissioned;
        snap.effects.insert("ke_a".into(), EffectRow {
            effect_id: "ke_a".into(),
            kind: "tool".into(),
            turn_id: None,
            batch_id: None,
            batch_ordinal: None,
            tool_call_id: None,
            // 攻击面核心：state 已是 pending（上游不变式声称这隐含授权
            // 前置满足）——本属性证明闸不依赖该传递论证。
            state: "pending".into(),
            input_json: json!({"tool_name": tool_name, "input": input}),
            resolution_json: json!({}),
            idempotency_key: "k".into(),
            current_attempt_no: 0,
        });
        if witness_present {
            snap.authorized_effects.insert("ke_a".into(), 7);
        }
        let cmd = envelope(
            super::CMD_LEASE_EFFECT,
            "lease-inv-a1",
            json!({
                "effect_id": "ke_a",
                "attempt_no": 1,
                "worker_id": "w",
                "lease_duration_ms": 1000,
                "lease_token_sha256": "tok",
            }),
        );
        let batch = decide(&snap, "p_kernel_r1", &cmd);
        if is_write && !witness_present {
            prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
            prop_assert_eq!(
                batch.receipt_error_code.as_deref(),
                Some("missing_authorization_witness")
            );
        } else {
            prop_assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Accepted);
        }
    }
}
