//! R2-P2 验收测试（spec §10.1 P2）：usage 原生——tiktoken 真估计 reserve、
//! budget admission typed 路径、settle 优先链真 cost、explicit unknown 的
//! budget_uncertain 可见性、loser 的钱、unknown 不为零 proptest。
//!
//! parity 对拍 harness（legacy/kernel request ledger byte-equal）是 P2
//! 最大件——本文件先落内核侧语义锚点，对拍 harness 随 P2 末段交付。

use super::cassette::Cassette;
use super::fixture::FixtureLayout;
use super::r2p1_tests::{
    anthropic_cassette, cassette_provider, count_where, start_runtime, submit_turn,
    wait_turn_terminal,
};
use serde_json::json;

/// configure 变体：evidence 携带 pricing 面（R2-P2 冻结事实源）。
fn configure_with_pricing(
    rt: &super::runtime::KernelRuntime,
    layout: &FixtureLayout,
    output_token_limit: i64,
    prompt_per_1k_mc: i64,
    completion_per_1k_mc: i64,
    budget_cap_mc: Option<i64>,
) {
    let receipt = rt.submit(
        super::CMD_CONFIGURE_KERNEL,
        "cfg-r2p2".into(),
        json!({
            "mode": "shadow_fixture",
            "evidence": {
                "seed_sha256": crate::kernel::SEED_SHA256,
                "tail_sha256": crate::kernel::TAIL_SHA256,
                "write_target_absent": !layout.root.join(crate::kernel::WRITE_TARGET_REL).exists(),
                "script_sha256": crate::kernel::canon::digest_canon(&json!(["r2p2"])).unwrap(),
                "tools_sha256": crate::kernel::canon::digest_canon(&json!([])).unwrap(),
                "plan_first": false,
                "approval_mode": "restricted",
                "static_config_sha256": "static-config-test-digest",
                "pricing": {
                    "slots": {
                        "default": {
                            "output_token_limit": output_token_limit,
                            "price": {
                                "prompt_per_1k_mc": prompt_per_1k_mc,
                                "completion_per_1k_mc": completion_per_1k_mc,
                            },
                        },
                    },
                    "budget_cap_mc": budget_cap_mc,
                },
            },
        }),
    );
    assert_eq!(
        receipt.status,
        super::cmd::ReceiptStatus::Accepted,
        "configure: {:?}",
        receipt.error_code
    );
}

fn open_conn(layout: &FixtureLayout) -> rusqlite::Connection {
    rusqlite::Connection::open(layout.root.join(".hexagon/state.db")).unwrap()
}

/// spec §3.2.1：reserve 是真 tiktoken 估计不是骨架——estimated_prompt
/// 与实发 canonical input 的 cl100k 编码一致；reserved_mc=cost_for
/// （price, prompt+output_limit）精确；price_basis 落账。
#[test]
fn reserve_is_real_tiktoken_estimate_with_price_basis() {
    let layout = FixtureLayout::build().unwrap();
    let cassette = Cassette::parse(&anthropic_cassette(&["你好"], 21, 3)).unwrap();
    let server = super::cassette::CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p2-reserve");
    configure_with_pricing(&rt, &layout, 800, 1000, 3000, None);
    submit_turn(&rt, "r2p2-turn-reserve");
    let db_path = layout.root.join(".hexagon/state.db");
    wait_turn_terminal(&db_path);
    let conn = open_conn(&layout);
    let (est, reserved, output_limit, basis): (Option<i64>, Option<i64>, Option<i64>, Option<String>) = conn
        .query_row(
            "SELECT estimated_prompt_tokens,reserved_mc,output_limit,price_basis FROM kernel_usage_entries LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    let est = est.expect("real estimate must be present");
    assert!(est > 0, "tiktoken estimate must be positive, got {est}");
    assert_eq!(output_limit, Some(800));
    // reserved = (est*1000 + 800*3000)/1000 = est + 2400
    let expected = (est * 1000 + 800 * 3000) / 1000;
    assert_eq!(reserved, Some(expected), "cost_for exact arithmetic");
    let basis = basis.expect("price_basis must persist");
    assert!(basis.contains("prompt_per_1k_mc"), "{basis}");
    drop(conn);
    rt.shutdown();
}

/// spec §3.2.2：budget admission——cap 不足时 effect 不 lease、turn
/// terminal(failed,budget_unavailable) typed 终局；零 attempt 零 usage row
/// （admission 在 reservation 之前，钱的事实一行都没有）。
#[test]
fn budget_unavailable_is_typed_terminal_without_lease() {
    let layout = FixtureLayout::build().unwrap();
    let cassette = Cassette::parse(&anthropic_cassette(&["你好"], 21, 3)).unwrap();
    let server = super::cassette::CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p2-cap");
    // cap=1mc：任何真估计都超——admission 必拒。
    configure_with_pricing(&rt, &layout, 800, 1000, 3000, Some(1));
    submit_turn(&rt, "r2p2-turn-cap");
    let db_path = layout.root.join(".hexagon/state.db");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "failed");
    let conn = open_conn(&layout);
    assert_eq!(
        count_where(&conn, "kernel_effect_attempts", "1=1"),
        0,
        "no lease no attempt"
    );
    assert_eq!(
        count_where(&conn, "kernel_usage_entries", "1=1"),
        0,
        "no reservation written"
    );
    // typed 事实面：terminal_error_code=budget_unavailable 落 effect 与 turn。
    let err: String = conn
        .query_row(
            "SELECT terminal_error_code FROM kernel_effects WHERE kind='model_request' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(err, "budget_unavailable");
    // cassette 零命中——admission 拒绝在 provider I/O 之前。
    assert_eq!(server.recorded().len(), 0, "rejected before any wire call");
    drop(conn);
    rt.shutdown();
}

/// spec §3.2.3：settle 真 cost 链——response.usage 双 known + frozen
/// price → cost_known=1/cost_millicents 精确/price_basis 在场。
#[test]
fn settle_computes_real_cost_from_frozen_price() {
    let layout = FixtureLayout::build().unwrap();
    // cassette 声明 usage：input 21/output 7。
    let cassette = Cassette::parse(&anthropic_cassette(&["你好", "世界"], 21, 7)).unwrap();
    let server = super::cassette::CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p2-settle");
    configure_with_pricing(&rt, &layout, 800, 1000, 3000, None);
    submit_turn(&rt, "r2p2-turn-settle");
    let db_path = layout.root.join(".hexagon/state.db");
    wait_turn_terminal(&db_path);
    let conn = open_conn(&layout);
    let (cost_known, cost, pt, ct): (i64, Option<i64>, Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT cost_known,cost_millicents,prompt_tokens,completion_tokens FROM kernel_usage_entries WHERE state='settled' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!((pt, ct), (Some(21), Some(7)));
    assert_eq!(cost_known, 1);
    // cost = (21*1000 + 7*3000)/1000 = 21+21 = 42
    assert_eq!(cost, Some(42));
    drop(conn);
    rt.shutdown();
}

/// 裁决行落地（notes/r2-p2-live-unknown-adjudication.md）：零证据
/// explicit-unknown settle 强制 budget_uncertain 标记进 evidence 与
/// 事件 payload；cost_known=false/cost NULL 不编造成 0。
#[test]
fn explicit_unknown_settle_carries_budget_uncertain_never_zero() {
    let layout = FixtureLayout::build().unwrap();
    // HTTP 400 零证据失败（非 transport 不触发 in-turn retry——单
    // attempt 终局，测试确定性不依赖 retry 窗口墙钟）：usage 证据零
    // 到场 → explicit unknown settle。
    let cassette_src = serde_json::to_string(&json!({
        "version": "hexagon.r2-cassette/v1",
        "protocol": "anthropic",
        "sse": false,
        "status": 400,
        "json_body": {"type":"error","error":{"type":"invalid_request_error","message":"bad"}},
    }))
    .unwrap();
    let c1 = Cassette::parse(&cassette_src).unwrap();
    let server = super::cassette::CassetteServer::start(vec![c1]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p2-unknown");
    configure_with_pricing(&rt, &layout, 800, 1000, 3000, None);
    submit_turn(&rt, "r2p2-turn-unknown");
    let db_path = layout.root.join(".hexagon/state.db");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "failed");
    let conn = open_conn(&layout);
    let rows: Vec<(i64, Option<i64>, String)> = {
        let mut st = conn
            .prepare("SELECT cost_known,cost_millicents,evidence_json FROM kernel_usage_entries WHERE state='settled'")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert!(!rows.is_empty(), "settled rows exist");
    for (cost_known, cost, evidence) in &rows {
        assert_eq!(*cost_known, 0, "unknown never fabricates cost_known");
        assert_eq!(*cost, None, "unknown cost is NULL never zero (INV-B9)");
        let ev: serde_json::Value = serde_json::from_str(evidence).unwrap();
        assert_eq!(
            ev["budget_uncertain"],
            json!(true),
            "explicit unknown must carry budget_uncertain flag: {ev}"
        );
    }
    // 事件面同样可见。
    let uncertain_events = count_where(
        &conn,
        "kernel_events",
        "kind='usage_settled' AND json_extract(payload_json,'$.budget_uncertain')=1",
    );
    assert!(
        uncertain_events >= 1,
        "uncertainty visible in review surface"
    );
    drop(conn);
    rt.shutdown();
}

/// loser 的钱（spec §3.2.3 残余二裁决）——decider 级构造：loser
/// completion 携带 usage evidence 且 entry 仍 reserved → settle 入账；
/// 已 settled 的不重复入账（同一 attempt 至多一次 settle）。
#[test]
fn loser_completion_settles_usage_when_entry_reserved() {
    use super::decider::{decide, Mutation};
    use super::schema::*;
    // 构造最小 snapshot：effect(running, current_attempt_no=2) + attempt1
    // (started) + usage entry(reserved) + turn。
    let project = "p_kernel_r1";
    let turn_id = "t-1";
    let effect_id = "e-1";
    let attempt1 = "a-1";
    let entry = super::decider::usage_entry_id_of(project, effect_id, attempt1);
    let mut snap = DeciderSnapshot {
        runtime_mode: Some("shadow_fixture".into()),
        ..Default::default()
    };
    snap.turns.insert(
        turn_id.into(),
        TurnRow {
            turn_id: turn_id.into(),
            agent_id: "agent".into(),
            state: "model_effect_active".into(),
            instruction: "i".into(),
            model_slot: "default".into(),
            resolution_json: json!({"price": {"prompt_per_1k_mc": 1000, "completion_per_1k_mc": 3000}}),
            resolution_sha256: "x".into(),
            initial_tools_json: json!([]),
            initial_tools_sha256: "x".into(),
            continuation_index: 0,
            round: 0,
            next_message_seq: 2,
            active_batch_id: None,
            terminal_outcome: None,
        },
    );
    snap.effects.insert(
        effect_id.into(),
        EffectRow {
            effect_id: effect_id.into(),
            kind: "model_request".into(),
            turn_id: Some(turn_id.into()),
            batch_id: None,
            batch_ordinal: None,
            tool_call_id: None,
            state: "running".into(),
            input_json: json!({}),
            resolution_json: json!({}),
            idempotency_key: "k".into(),
            current_attempt_no: 2,
        },
    );
    snap.attempts.insert(
        attempt1.into(),
        AttemptRow {
            attempt_id: attempt1.into(),
            effect_id: effect_id.into(),
            attempt_no: 1,
            retry_class: "initial".into(),
            worker_id: "w".into(),
            lease_incarnation: "inc-1".into(),
            lease_token_sha256: "tok-sha".into(),
            leased_wall_ms: 0,
            lease_duration_ms: 1000,
            lease_expires_wall_ms: 1000,
            heartbeat_seq: 0,
            started_wall_ms: Some(1),
            completed_wall_ms: None,
            state: "started".into(),
        },
    );
    snap.usage.push(UsageRow {
        usage_entry_id: entry.clone(),
        effect_id: effect_id.into(),
        attempt_id: attempt1.into(),
        state: "reserved".into(),
        cost_millicents: None,
        reserved_mc: Some(500),
    });
    let cmd = super::cmd::CommandEnvelope {
        kind: super::CMD_COMPLETE_EFFECT.into(),
        idempotency_key: "loser-1".into(),
        actor_kind: "worker".into(),
        actor_id: "w".into(),
        process_incarnation: "inc-1".into(),
        causation_event_seq: None,
        correlation_id: None,
        received_wall_ms: 100,
        payload: json!({
            "effect_id": effect_id,
            "attempt_id": attempt1,
            "lease_token_sha256": "tok-sha",
            "observation": {
                "status": "ok",
                "usage": {"prompt_reported": true, "completion_reported": true, "prompt_tokens": 10, "completion_tokens": 5},
            },
        }),
    };
    let batch = decide(&snap, project, &cmd);
    // loser：rejected receipt 但 usage_settled 事实落账（state 不覆盖）。
    assert_eq!(batch.receipt_status, super::cmd::ReceiptStatus::Rejected);
    let settle = batch.mutations.iter().find_map(|m| match m {
        Mutation::UpdateUsageEntry {
            usage_entry_id,
            cost_millicents,
            cost_known,
            prompt_tokens,
            ..
        } if *usage_entry_id == entry => Some((*cost_millicents, *cost_known, *prompt_tokens)),
        _ => None,
    });
    let (cost, cost_known, pt) = settle.expect("loser usage must settle");
    assert_eq!(pt, Some(10));
    assert!(cost_known, "loser evidence is real money fact");
    // cost = (10*1000+5*3000)/1000 = 25
    assert_eq!(cost, Some(25));
    // loser 标记在事件 payload。
    let loser_event = batch
        .events
        .iter()
        .any(|e| e.kind == super::EV_USAGE_SETTLED && e.payload["loser"] == json!(true));
    assert!(loser_event, "loser lineage explicit in event payload");
}

/// proptest 闸（spec §10.1 P2 验收）：unknown 不为零——随机已知性/价格
/// 组合下 cost_known=false 时 cost_millicents 必 NULL；explicit unknown
/// 必带 budget_uncertain；cost_known=true 仅当双 known+price 在场。
#[cfg(test)]
mod settle_props {
    use proptest::prelude::*;
    use serde_json::json;

    proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(300))]
        #[test]
        fn unknown_never_settles_to_zero(
            prompt_known in proptest::bool::ANY,
            completion_known in proptest::bool::ANY,
            prompt_tokens in proptest::option::of(0i64..100_000),
            completion_tokens in proptest::option::of(0i64..100_000),
            has_price in proptest::bool::ANY,
        ) {
            let price = if has_price {
                json!({"prompt_per_1k_mc": 1000, "completion_per_1k_mc": 3000})
            } else {
                serde_json::Value::Null
            };
            let usage = json!({"observed_model": serde_json::Value::Null});
            let (m, uncertain) = crate::kernel::decider::settle_usage_mutation_pub_for_test(
                "e", 0, &usage, prompt_known, completion_known,
                if prompt_known { prompt_tokens } else { None },
                if completion_known { completion_tokens } else { None },
                &price, 0,
            );
            let crate::kernel::decider::Mutation::UpdateUsageEntry {
                cost_known, cost_millicents, evidence_json, ..
            } = m else { panic!("wrong mutation") };
            // 闸 1：unknown 不为零——cost_known=false 时 cost 必 NULL。
            if !cost_known {
                proptest::prop_assert!(cost_millicents.is_none(), "unknown collapsed to a number");
            }
            // 闸 2：explicit unknown 与 budget_uncertain 绑定（裁决行）。
            let explicit_unknown = !prompt_known && !completion_known;
            proptest::prop_assert_eq!(uncertain, explicit_unknown);
            proptest::prop_assert_eq!(&evidence_json["budget_uncertain"], &json!(explicit_unknown));
            // 闸 3：cost_known=true 仅当双 known 且 price 在场。
            if cost_known {
                proptest::prop_assert!(prompt_known && completion_known && has_price);
                proptest::prop_assert!(cost_millicents.is_some());
            }
        }
    }
}
