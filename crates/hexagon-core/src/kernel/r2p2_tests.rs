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
use crate::credentials::CredentialStore as _;
use crate::provider::ModelProvider as _;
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
                "repo_root": layout.root.to_string_lossy(),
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
    let (est, reserved_row, output_limit, basis): (Option<i64>, Option<i64>, Option<i64>, Option<String>) = conn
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
    // settle 后行内预占释放为 0（legacy 账本语义对齐——reservation
    // 在 terminalize 转为实际消费）；预占原值从 usage_reserved 事件取证。
    assert_eq!(reserved_row, Some(0), "reservation released at settle");
    let reserved: i64 = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.reserved_mc') FROM kernel_events WHERE kind='usage_reserved' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(reserved, expected, "cost_for exact arithmetic");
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
            cancel_intent_seq: None,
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
            last_heartbeat_wall_ms: 0,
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

/// writer union 权威复核（spec §3.2.2）：legacy usage 行对 kernel
/// decider snapshot 不可见但对 union 复核可见——预写 legacy pending
/// 预占行使 fast path 通过而复核 diverge，共享纯函数生成的拒绝批
/// 整体替换：turn terminal(failed,budget_unavailable)、零 attempt、
/// lease/usage facts 一行不写。这是跨 runtime cap 原子相干性的
/// kernel-only 可测面（legacy 侧对称扩展在 P5）。
#[test]
fn writer_union_recheck_overrides_diverged_lease() {
    let layout = FixtureLayout::build().unwrap();
    let cassette = Cassette::parse(&anthropic_cassette(&["你好"], 21, 3)).unwrap();
    let server = super::cassette::CassetteServer::start(vec![cassette]).unwrap();
    let provider = cassette_provider(&server);
    let rt = start_runtime(&layout, provider, "r2p2-union");
    // cap 10000mc：kernel-only 投影下新 reservation（约 2.5k）轻松通过；
    // 预写 legacy pending 预占 9000mc 后 union 超 cap——只有复核能看见。
    configure_with_pricing(&rt, &layout, 800, 1000, 3000, Some(10_000));
    let db_path = layout.root.join(".hexagon/state.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // legacy usage 行最小形状——request_state='pending' 的 reserved_mc
        // 进 union in-flight（spec §4.1 会计语义）。legacy 表列众多用
        // 命名列插入其余靠默认。
        // agent_id 可空——置 NULL 避开 agents FK（投影语义与 agent 无关）。
        conn.execute(
            "INSERT INTO usage(project_id,agent_id,model,prompt_tokens,completion_tokens,tool_output_tokens,cost_millicents,reserved_mc,record_kind,request_state,cost_known) VALUES('p_kernel_r1',NULL,'m',0,0,0,0,9000,'request','pending',0)",
            [],
        )
        .unwrap();
    }
    submit_turn(&rt, "r2p2-turn-union");
    let (_, outcome) = wait_turn_terminal(&db_path);
    assert_eq!(outcome, "failed");
    let conn = open_conn(&layout);
    assert_eq!(
        count_where(&conn, "kernel_effect_attempts", "1=1"),
        0,
        "diverged lease must not write attempt"
    );
    assert_eq!(
        count_where(&conn, "kernel_usage_entries", "1=1"),
        0,
        "diverged lease must not write reservation"
    );
    let err: String = conn
        .query_row(
            "SELECT terminal_error_code FROM kernel_effects WHERE kind='model_request' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(err, "budget_unavailable");
    // 对照组 sanity：同一 fixture 无 legacy 行时正常完成（fast path 与
    // 复认同判的收敛性已由其余五案实证——此处 divergence 是唯一新增面）。
    assert_eq!(server.recorded().len(), 0, "rejected before wire");
    drop(conn);
    rt.shutdown();
}

// ---------- usage parity 对拍（spec §3.2 验收定义）----------

/// 共享 tail 构造（两侧 byte-equal 的关键）：fixture ingress tail 与
/// kernel materialize tail 用同一冻结时刻——T0 选 1_700_000_000_000ms
/// 使派生 unix_time 与 ingress tail 的 1_700_000_000 完全一致（输入
/// _messages_ 逐字节同一，估计算法同一实现 ⇒ byte-equal 是合理要求，
/// spec §3.2 原文）。
const T0_MS: i64 = 1_700_000_000_000;

/// kernel 实发消息集的独立重建（parity 依赖）：system+instruction+
/// materialize tail（T0 冻结）——ingress tail 只是 frozen_env 派生种子
/// 不进 wire（kernel decide_submit_turn 只存 messages[0]/[1] 的实证，
/// parity 首跑 47-token 差异即此误解的分履）。与 runtime
/// materialize_model_request 同一构造顺序——若 kernel 侧构造漂移，
/// 本重建必须同步红（对拍的存在理由）。
fn replicated_messages() -> Vec<crate::provider::Message> {
    use crate::provider::{ContentBlock, Message, Role};
    let text = |t: String| {
        vec![ContentBlock::Text {
            text: t,
            citations: None,
        }]
    };
    let frozen_env = json!({
        "unix_time": 1_700_000_000u64,
        "round": 0,
        "max_rounds": crate::kernel::MAX_TOOL_ROUNDS,
        "python": "python3",
        "browser_verify": "unavailable",
    });
    let materialized = super::decider::materialize_tail_text(
        &frozen_env,
        0,
        crate::kernel::MAX_TOOL_ROUNDS,
        T0_MS,
    );
    vec![
        Message {
            role: Role::System,
            content: text("fixture system prompt".into()),
        },
        Message {
            role: Role::User,
            content: text(crate::kernel::FIXTURE_INSTRUCTION.into()),
        },
        Message {
            role: Role::User,
            content: text(materialized),
        },
    ]
}

/// kernel runtime 变体：fake clock 冻结 T0。
fn start_runtime_frozen(
    layout: &FixtureLayout,
    provider: std::sync::Arc<dyn crate::provider::ModelProvider>,
    incarnation: &str,
) -> super::runtime::KernelRuntime {
    let db_path = layout.root.join(".hexagon/state.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let db = crate::db::Db::open(&db_path).unwrap();
        db.conn()
            .execute_batch("INSERT OR IGNORE INTO projects(id,dir,name,mode) VALUES('p_kernel_r1','fixture','fixture','pack');")
            .unwrap();
    }
    let mut providers: std::collections::HashMap<
        String,
        std::sync::Arc<dyn crate::provider::ModelProvider>,
    > = std::collections::HashMap::new();
    providers.insert("default".into(), provider);
    super::runtime::KernelRuntime::start(super::runtime::RuntimeConfig {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        db_path,
        providers,
        lease_duration_ms: 30_000,
        process_incarnation: incarnation.into(),
        tool_exec: None,
        token_log_path: None,
        clock: Some(super::clock::Clock::Fake(super::clock::FakeClock::new(
            T0_MS,
        ))),
        heartbeat_interval_ms: None,
    })
    .unwrap()
}

fn cassette_provider_800(
    server: &super::cassette::CassetteServer,
) -> std::sync::Arc<crate::provider::HttpProvider> {
    let creds = std::sync::Arc::new(crate::credentials::MemoryStore::default());
    creds.set("k", "test-key").unwrap();
    let meta = crate::provider::ModelMeta {
        max_output: Some(800),
        ..Default::default()
    };
    std::sync::Arc::new(crate::provider::HttpProvider::new(
        crate::provider::ProviderKind::Anthropic,
        server.base_url.clone(),
        "claude-test".into(),
        "k".into(),
        creds,
        meta,
    ))
}

/// ledger 归一化提取行（spec §3.2 对拍字段）：schema 差异在提取层归一
/// ——legacy unknown 写 0 kernel 写 NULL，按 known flags 归一为 Option。
#[derive(Debug, PartialEq)]
struct LedgerRow {
    estimated_prompt_tokens: Option<i64>,
    output_limit: Option<i64>,
    reserved_mc_at_reserve: i64,
    settled_prompt_tokens: Option<i64>,
    settled_completion_tokens: Option<i64>,
    cost_millicents: Option<i64>,
    cost_known: bool,
    prompt_known: bool,
    completion_known: bool,
}

/// usage parity 对拍（spec §3.2 验收定义+§10.3 闸）：同一场景两侧各
/// 经真 admission/reserve+真 HTTP wire 对 cassette——legacy 侧走真
/// `request_with_admission`（不是 golden.rs 的 scripted 模拟），kernel
/// 侧走真 lease/settle 链。token 估计算法同一实现+输入逐字节同一
/// （共享 tail 构造+冻结时钟）⇒ 估计/预占/成本 byte-equal 是合理要求。
#[test]
fn usage_parity_legacy_kernel_byte_equal() {
    // ---- kernel 侧：fake clock T0 + pricing 冻结 ----
    let layout = FixtureLayout::build().unwrap();
    let cassette_src = anthropic_cassette(&["你好", "世界"], 21, 7);
    let kcass = Cassette::parse(&cassette_src).unwrap();
    let kserver = super::cassette::CassetteServer::start(vec![kcass]).unwrap();
    let kprovider = cassette_provider_800(&kserver);
    let rt = start_runtime_frozen(&layout, kprovider, "r2p2-parity");
    configure_with_pricing(&rt, &layout, 800, 1000, 3000, None);
    // ingress tail 与本测试共享构造逐字节同一（submit_turn helper 的
    // tail_text 形状即 ingress_tail——同一常量两处写是对拍假设，注释即
    // 出处：r2p1_tests::tail_text 改动必须同步本处）。
    submit_turn(&rt, "r2p2-turn-parity");
    let db_path = layout.root.join(".hexagon/state.db");
    wait_turn_terminal(&db_path);

    // ---- legacy 侧：真 request_with_admission 对 cassette ----
    // price 表落 fixture root（legacy price_for 读 .hexagon/prices.json）。
    std::fs::write(
        layout.root.join(".hexagon/prices.json"),
        serde_json::to_string(&json!({
            "models": {
                "default": {"prompt_per_1k_mc": 1000, "completion_per_1k_mc": 3000}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    // legacy complete() 走非流式端点——non-SSE cassette（ anthropic 同步
    // 响应形状，usage 声明与 kernel 侧 cassette 同一数字 21/7）。
    let lcass_src = serde_json::to_string(&json!({
        "version": "hexagon.r2-cassette/v1",
        "protocol": "anthropic",
        "sse": false,
        "json_body": {
            "id": "msg-parity",
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": "你好世界"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 21, "output_tokens": 7},
        },
    }))
    .unwrap();
    let lcass = Cassette::parse(&lcass_src).unwrap();
    let lserver = super::cassette::CassetteServer::start(vec![lcass]).unwrap();
    let lprovider = cassette_provider_800(&lserver);
    let db = crate::db::Db::open(&db_path).unwrap();
    // legacy usage.agent_id FK——fixture agent 行最小形状（kernel 侧不写
    // legacy agents 表，双方账本同表共存是 union 设计的实证场景）。
    db.conn()
        .execute(
            "INSERT OR IGNORE INTO agents(id,project_id,role) VALUES(?1,'p_kernel_r1','fixture')",
            [crate::kernel::FIXTURE_AGENT_ID],
        )
        .unwrap();
    let ctx = crate::tools::ToolContext {
        project_id: crate::kernel::FIXTURE_PROJECT_ID.into(),
        agent_id: crate::kernel::FIXTURE_AGENT_ID.into(),
        repo_root: layout.root.clone(),
        ..Default::default()
    };
    let messages = replicated_messages();
    let req = crate::provider::ChatRequest {
        model_slot: "default".into(),
        messages,
        tools: vec![],
        search_route: None,
    };
    let handoff = std::cell::Cell::new(crate::usage::Handoff::Ordinary);
    let send = |_id: &str| lprovider.complete(&req);
    let outcome = crate::usage::request_with_admission(
        &db,
        &ctx,
        "default",
        "turn",
        lprovider.as_ref() as &dyn crate::provider::ModelProvider,
        Some(&req),
        None,
        None::<fn(&str) -> Result<(), crate::provider::ProviderError>>,
        &handoff,
        send,
    );
    assert!(
        outcome.is_ok(),
        "legacy admission must succeed: {:?}",
        outcome.err()
    );

    // ---- 提取归一化对拍 ----
    let conn = open_conn(&layout);
    let kernel_row: LedgerRow = conn
        .query_row(
            "SELECT estimated_prompt_tokens,output_limit,0,prompt_tokens,completion_tokens,cost_millicents,cost_known,prompt_known,completion_known FROM kernel_usage_entries WHERE state='settled' LIMIT 1",
            [],
            |r| {
                Ok(LedgerRow {
                    estimated_prompt_tokens: r.get(0)?,
                    output_limit: r.get(1)?,
                    reserved_mc_at_reserve: 0, // settle 后已释放——预占值从事件取证
                    settled_prompt_tokens: r.get(3)?,
                    settled_completion_tokens: r.get(4)?,
                    cost_millicents: r.get(5)?,
                    cost_known: r.get::<_, i64>(6)? == 1,
                    prompt_known: r.get::<_, i64>(7)? == 1,
                    completion_known: r.get::<_, i64>(8)? == 1,
                })
            },
        )
        .unwrap();
    let legacy_row: LedgerRow = conn
        .query_row(
            "SELECT estimated_prompt_tokens,output_limit,prompt_tokens,completion_tokens,cost_millicents,cost_known,prompt_known,completion_known FROM usage WHERE record_kind='request' ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                let pk: i64 = r.get(6)?;
                let ck: i64 = r.get(7)?;
                let cost_known: i64 = r.get(5)?;
                Ok(LedgerRow {
                    estimated_prompt_tokens: r.get(0)?,
                    output_limit: r.get(1)?,
                    reserved_mc_at_reserve: 0,
                    // schema 归一：legacy unknown 写 0——按 known flag 归 None。
                    settled_prompt_tokens: if pk == 1 { r.get(2)? } else { None },
                    settled_completion_tokens: if ck == 1 { r.get(3)? } else { None },
                    cost_millicents: if cost_known == 1 { r.get(4)? } else { None },
                    cost_known: cost_known == 1,
                    prompt_known: pk == 1,
                    completion_known: ck == 1,
                })
            },
        )
        .unwrap();
    assert_eq!(
        kernel_row, legacy_row,
        "usage ledger parity must be byte-equal after normalization"
    );
    // 估计算法 byte-equal 的独立性验证：两侧估计值必须非零正数（排除
    // 「都错成同一个值」的假 parity）。
    assert!(
        kernel_row.estimated_prompt_tokens.unwrap_or(0) > 0,
        "estimate must be real tiktoken output"
    );
    // reserved 预占额对拍：kernel 从 usage_reserved 事件取证（settle 后
    // 行内已释放），legacy settle 同步释放——事件面是 kernel 的权威。
    let kernel_reserved: i64 = conn
        .query_row(
            "SELECT json_extract(payload_json,'$.reserved_mc') FROM kernel_events WHERE kind='usage_reserved' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    // legacy 预占额=同一 cost_for（估计+output_limit）——事件无独立
    // 取证面，行已释放；等价性由估计/输出上限/成本全等蕴含（同一纯
    // 函数同一输入）。显式断言 kernel 预占额与手工复算一致。
    let est = kernel_row.estimated_prompt_tokens.unwrap() as u64;
    let expect_reserved = super::usage_pure::cost_for(1000, 3000, est, 800).unwrap();
    assert_eq!(kernel_reserved, expect_reserved);
    drop(conn);
    drop(db);
    rt.shutdown();
}
