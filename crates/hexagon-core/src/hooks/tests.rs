use super::*;
use proptest::prelude::*;
use serde_json::json;

type Matrix = Vec<(Event, FailureMode, bool, Vec<String>)>;
fn matrix() -> Matrix {
    serde_json::from_str(include_str!("../../tests/fixtures/hooks/matrix-v1.json")).unwrap()
}

fn results() -> [Outcome; 7] {
    [
        Outcome::Suggest {
            skill: "demo".into(),
            reason: "sample".into(),
        },
        Outcome::Activate {
            skill: "demo".into(),
        },
        Outcome::AdditionalContext {
            text: "local".into(),
        },
        Outcome::SystemMessage {
            text: "local".into(),
        },
        Outcome::Deny {
            reason: "sample".into(),
        },
        Outcome::Ask {
            reason: "sample".into(),
        },
        Outcome::UpdatedInput { input: Map::new() },
    ]
}

#[test]
fn matrix_covers_all_results_modes_and_events() {
    let rows = matrix();
    assert_eq!(rows.len(), 10);
    for (event, default, configurable, legal) in rows {
        assert_eq!(event.mode(None), Ok(default));
        for mode in [FailureMode::Blocking, FailureMode::Notification] {
            for result in results() {
                let wire = serde_json::to_value(&result).unwrap();
                let name = wire["kind"].as_str().unwrap();
                assert_eq!(
                    event.validate(mode, &result, Some("fs_read")).is_ok(),
                    (configurable || mode == default)
                        && legal.iter().any(|s| s == name)
                        && (name != "deny" || mode == FailureMode::Blocking),
                    "{event:?} {mode:?} {name}"
                );
            }
        }
    }
}

#[test]
fn versioned_claude_subset_uses_the_host_matrix() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/hooks/claude-2026-12-04.json"
    ))
    .unwrap();
    for row in cases["cases"].as_array().unwrap() {
        let event: Event = serde_json::from_value(row[0].clone()).unwrap();
        let got = claude::decode(
            event,
            event.mode(None).unwrap(),
            Some("fs_read"),
            &serde_json::to_vec(&row[1]).unwrap(),
        );
        match &row[2] {
            Value::Null => assert!(got.is_err(), "{row}"),
            wanted => assert_eq!(&serde_json::to_value(got.unwrap()).unwrap(), wanted),
        }
    }
}

proptest! {
    #[test]
    fn matrix_rejects_every_outside_result(e in 0usize..10, r in 0usize..7, notify in any::<bool>(), tool in "[a-z_]{1,16}") {
        let (event, default, selectable, allowed) = matrix().swap_remove(e);
        let mode = if notify { FailureMode::Notification } else { FailureMode::Blocking };
        let outcome = &results()[r];
        let kind = serde_json::to_value(outcome).unwrap()["kind"].as_str().unwrap().to_owned();
        let expected = (default == mode || selectable) && allowed.contains(&kind)
            && (kind != "deny" || !notify)
            && (kind != "updated_input" || ["fs_read","fs_write","fs_patch","bash"].contains(&tool.as_str()));
        prop_assert_eq!(event.validate(mode, outcome, Some(&tool)).is_ok(), expected);
    }

    #[test]
    fn unlisted_output_fields_are_never_host_facts(key in "x_[a-z]{1,16}") {
        let result = json!({"kind":"system_message","text":"sample",key.clone(): true});
        prop_assert!(serde_json::from_value::<Outcome>(result).is_err());
        let forged = json!({"systemMessage":"sample", key: "managed"});
        prop_assert!(claude::decode(Event::Stop, FailureMode::Notification, None, &serde_json::to_vec(&forged).unwrap()).is_err());
    }
}

const SESSION_CONFIG: &[u8] = include_bytes!("../../tests/fixtures/hooks/session-start-v1.json");
fn session() -> Envelope {
    serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/hooks/host-session-start-v1.json"
    ))
    .unwrap()
}
fn source(kind: SourceKind, id: &str) -> Source {
    Source {
        kind,
        id: id.into(),
    }
}
fn config(rows: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"schema_version":1,"hooks":rows})).unwrap()
}
fn row(id: &str, events: Value) -> Value {
    json!({"id":id, "matcher":{"events":events}, "handler":{"type":"skill","mode":"suggest","skill":"sample-guide"}})
}
fn register(reg: &mut Registry, src: Source, rows: Value) -> Result<(), ContractError> {
    reg.register(src, &config(rows), &Default::default())
}

#[test]
fn session_start_registers_and_freezes_skill_contracts() {
    let mut reg = Registry::default();
    reg.register(
        source(SourceKind::Project, "sample-project"),
        SESSION_CONFIG,
        &Default::default(),
    )
    .unwrap();
    let matches = reg.freeze(&session()).unwrap();
    assert_eq!(matches.len(), 2);
    assert!(matches!(
        matches[0].handler,
        Handler::Skill {
            mode: SkillMode::Activate,
            ..
        }
    ));
    assert!(matches!(
        matches[1].handler,
        Handler::Skill {
            mode: SkillMode::Suggest,
            ..
        }
    ));
    assert_eq!(matches[0].key.instance, Some(Instance::SessionStart {}));
    assert_eq!(matches[1].key.instance, None);
    assert_eq!(matches[1].key.scope_id, session().host.session_id);
    assert_eq!(matches[0].key.scope_id, "31");
    let frozen: Vec<Matched> =
        serde_json::from_slice(&serde_json::to_vec(&matches).unwrap()).unwrap();
    assert_eq!(frozen[0].key, matches[0].key);
    let mut resumed = session();
    resumed.instance = Instance::SessionResume {
        resume_event_id: 90,
    };
    assert_eq!(reg.freeze(&resumed).unwrap().len(), 1);
}

#[test]
fn rejects_bad_files_atomically_and_preserves_mandatory_rules() {
    let src = source(SourceKind::Managed, "host");
    let mut def = row("required", json!(["SessionStart"]));
    let mut reg = Registry::default();
    for bad in [
        json!({"type":"async"}),
        json!({"type":"skill","mode":"suggest","skill":"sample-guide","source":"managed"}),
        json!({"type":"command","entry":"fixture","timeout_seconds":31}),
    ] {
        let mut malformed = row("bad", json!(["Stop"]));
        malformed["handler"] = bad;
        assert!(register(&mut reg, src.clone(), json!([def, malformed])).is_err());
        assert!(reg.freeze(&session()).unwrap().is_empty());
    }
    assert_eq!(
        register(&mut reg, src.clone(), json!([def, def])),
        Err(ContractError::Conflict)
    );
    def["disabled"] = json!(true);
    assert_eq!(
        reg.register(
            src.clone(),
            &config(json!([def])),
            &["required".to_string()].into()
        ),
        Err(ContractError::Disable)
    );
    register(&mut reg, source(SourceKind::Project, "repo"), json!([def])).unwrap();
    def["disabled"] = json!(false);
    reg.register(
        src.clone(),
        &config(json!([def])),
        &["required".to_string()].into(),
    )
    .unwrap();
    assert_eq!(reg.freeze(&session()).unwrap()[0].key.hook.source, src);
}

#[test]
fn and_between_fields_or_within_and_invalid_paths_fail_closed() {
    let src = source(SourceKind::Builtin, "demo");
    let mut def = row("filter", json!(["SessionStart", "PreToolUse"]));
    def["matcher"] = json!({"events":["PreToolUse","PostToolUse"],"paths":["src/**","tests/*.rs"],
        "tool_names":["fs_read","fs_write"],"agent_types":["sample-role"],"skill_scopes":["project","global"]});
    let mut reg = Registry::default();
    register(&mut reg, src.clone(), json!([def])).unwrap();
    let mut env = session();
    env.instance = Instance::PreToolUse {
        action_id: "a1".into(),
    };
    env.tool_name = Some("fs_write".into());
    env.relative_path = Some("tests/demo.rs".into());
    assert_eq!(reg.freeze(&env).unwrap().len(), 1);
    env.relative_path = Some("tests/nested/demo.rs".into());
    assert!(reg.freeze(&env).unwrap().is_empty());
    env.relative_path = Some("../external".into());
    assert!(reg.freeze(&env).is_err());
    for path in ["../**", "/absolute", "foo/../bar", "x//y", "[", "a\\b"] {
        def["matcher"]["paths"] = json!([path]);
        assert!(register(&mut Registry::default(), src.clone(), json!([def])).is_err());
    }
}

#[test]
fn rejects_missing_scope_and_excess_matches() {
    let mut d = row("scope", json!(["SessionStart"]));
    d["scope"] = json!("subagent");
    let src = source(SourceKind::Global, "user");
    let mut reg = Registry::default();
    register(&mut reg, src.clone(), json!([d])).unwrap();
    assert!(matches!(reg.freeze(&session()), Err(ContractError::Scope)));
    let mut reg = Registry::default();
    let rows: Vec<_> = (0..16)
        .map(|i| row(&i.to_string(), json!(["SessionStart"])))
        .collect();
    register(&mut reg, src.clone(), json!(rows)).unwrap();
    assert_eq!(reg.freeze(&session()).unwrap().len(), 16);
    register(
        &mut reg,
        src,
        json!([row("extra", json!(["SessionStart"]))]),
    )
    .unwrap();
    assert!(matches!(reg.freeze(&session()), Err(ContractError::Budget)));
}

proptest! {
    #[test]
    fn source_order_and_rejection_are_independent_of_input_order(order in prop::collection::vec(any::<u32>(),5..=5), ids in "[a-z]{1,12}", forged in "[A-Za-z]{1,12}") {
        let kinds = [SourceKind::Managed,SourceKind::Builtin,SourceKind::Global,SourceKind::Project,SourceKind::Plugin];
        let mut numbered: Vec<_> = kinds.into_iter().enumerate().collect();
        numbered.sort_by_key(|(i,_)|order[*i]);
        let mut reg = Registry::default();
        for (_,kind) in numbered {
            let src=source(kind,"sample");
            let d=row(&ids,json!(["SessionStart"]));
            let mut bad=d.clone();
            bad["source"]=json!(forged);
            prop_assert_eq!(register(&mut reg,src.clone(),json!([bad])),Err(ContractError::Configuration));
            register(&mut reg,src.clone(),json!([d])).unwrap();
            prop_assert_eq!(register(&mut reg,src,json!([d])),Err(ContractError::Conflict));
        }
        let got: Vec<_>=reg.freeze(&session()).unwrap().into_iter().map(|m|m.key.hook.source.kind).collect();
        prop_assert_eq!(got,kinds.to_vec());
    }
    #[test]
    fn once_is_never_reused_for_distinct_actions_and_dispatches(index in 0usize..4,id in 1i64..i64::MAX) {
        let event=[Event::PreToolUse,Event::PermissionRequest,Event::PostToolUse,Event::SubagentStart][index];
        let mut d=row("check",json!([event]));
        d["once"]=json!(true);
        let mut reg=Registry::default();
        let src=source(SourceKind::Builtin,"sample");
        prop_assert_eq!(register(&mut reg,src.clone(),json!([d])),Err(ContractError::Scope));
        d["once"]=json!(false);
        register(&mut reg,src,json!([d])).unwrap();
        let key=|n:i64| {
            let mut env=session();
            env.tool_name=Some("fs_read".into());
            env.host.child_dispatch_id=Some(n);
            env.instance=match event {
                Event::PreToolUse=>Instance::PreToolUse{action_id:n.to_string()},
                Event::PermissionRequest=>Instance::PermissionRequest{action_id:n.to_string()},
                Event::PostToolUse=>Instance::PostToolUse{action_id:n.to_string()},
                _=>Instance::SubagentStart{dispatch_id:n}
            };
            reg.freeze(&env).unwrap().remove(0).key
        };
        prop_assert_ne!(key(id),key(id+1));
        prop_assert_eq!(key(id),key(id));
    }
    #[test]
    fn stream_wait_and_activation_budgets_are_joint_and_inclusive(stdin in 0usize..300000, a in 0usize..100000,b in 0usize..100000,depth in 0usize..4,
        seconds in 0u8..40, elapsed in 0u64..35,parent in 0u64..35,cancelled in any::<bool>(), tokens in 0usize..8192,available in 0usize..8192) {
        use std::time::Duration;
        prop_assert_eq!(budget::check_io(stdin,a,b,depth).is_ok(), stdin <= 262144 && a+b <= 65536 && depth<=1);
        let limit=u64::from(seconds).min(30u64.saturating_sub(elapsed)).min(parent);
        let remaining=budget::remaining(seconds,Duration::from_secs(elapsed),Duration::from_secs(parent),cancelled);
        prop_assert_eq!(remaining.ok(), ((1..=30).contains(&seconds) && limit>0 && !cancelled).then(||Duration::from_secs(limit)));
        prop_assert_eq!(budget::activation(tokens,available).is_ok(),tokens<=available);
    }

    #[test]
    fn stable_whole_candidates_account_for_utf8(count in 0usize..20, fixed in 0usize..8300,width in 1usize..40) {
        let mut rows=vec![Outcome::SystemMessage{text:"x".repeat(fixed)}];
        let reason="界".repeat(width);
        for i in 0..count { rows.push(Outcome::Suggest{skill:format!("skill-{i}"),reason:reason.clone()}); }
        let got=budget::bound(rows);
        if fixed>8192 { prop_assert!(got.is_err()); } else {
            let got=got.unwrap();
            let retained=count.min(12).min((8192-fixed)/reason.len());
            prop_assert_eq!(got.original_candidates,count);
            prop_assert_eq!(got.results.len(),1+retained);
            prop_assert_eq!(got.truncation.is_some(),retained<count);
        }
    }
}

#[test]
fn persisted_session_and_turn_facts_bind_a_frozen_receipt_without_loading_a_skill() {
    let dir = tempfile::tempdir().unwrap();
    let wb = crate::api::Workbench::for_test(dir.path(), &["sample-role"], None).unwrap();
    let session_row = wb.ensure_session().unwrap();
    let agent = wb.agent_by_role("sample-role").unwrap();
    let turn = wb
        .db
        .append_event(
            &wb.project_id,
            crate::trace::EventKind::TurnStarted,
            json!({"agent":agent,"instruction":"synthetic contract sample"}),
            Some(&agent),
            None,
        )
        .unwrap();
    let mut env = session();
    env.host = Host {
        project_id: wb.project_id.clone(),
        session_id: session_row.session_id,
        agent_id: agent,
        activation_id: turn,
        turn_id: Some(turn),
        child_dispatch_id: None,
    };
    let mut reg = Registry::default();
    let origin = source(SourceKind::Project, "fixture-project");
    reg.register(origin.clone(), SESSION_CONFIG, &Default::default())
        .unwrap();
    let first = reg.freeze(&env).unwrap().remove(0);
    let key = env.event_key();
    let wire: Value = serde_json::from_slice(&first.input(&env).unwrap()).unwrap();
    assert_eq!(wire["source"]["source"]["id"], "fixture-project");
    assert_eq!(
        wire["event"]["host"]["session_id"],
        wb.ensure_session().unwrap().session_id
    );
    let mut updated = Registry::default();
    register(
        &mut updated,
        origin,
        json!([row("new", json!(["SessionStart"]))]),
    )
    .unwrap();
    assert_ne!(updated.freeze(&env).unwrap()[0].key.hook, first.key.hook);
    assert_eq!(env.event_key(), key);
    env.host.activation_id += 1;
    assert!(first.input(&env).is_err());
    env.host.activation_id = turn;
    env.original_input_ref = Some("x".repeat(budget::STDIN_BYTES));
    assert_eq!(first.input(&env), Err(ContractError::Budget));
}

#[test]
fn versioned_budget_fixture_pins_every_absolute_limit() {
    let expected: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hooks/budgets-v1.json")).unwrap();
    let supported: Vec<_> = (0..=u8::MAX)
        .filter(|s| budget::timeout(*s).is_ok())
        .collect();
    assert_eq!(
        expected,
        json!({"schema_version":1,"command_timeout_seconds":{
        "default":budget::default_timeout(),"min":supported.first(),"max":supported.last()},
        "event_wait_seconds":budget::EVENT_WAIT.as_secs(),"matches":budget::MATCHES,
        "stdin_bytes":budget::STDIN_BYTES,"stdout_stderr_bytes":budget::OUTPUT_BYTES,
        "candidates":budget::CANDIDATES,"context_message_description_bytes":budget::TEXT_BYTES,
        "dispatch_depth":budget::MAX_DEPTH})
    );
}

#[test]
fn child_once_input_and_claude_object_boundary_are_fail_closed() {
    let mut def = row("terminal", json!(["SubagentStop"]));
    def["scope"] = json!("session");
    def["once"] = json!(true);
    let mut reg = Registry::default();
    register(&mut reg, source(SourceKind::Builtin, "host"), json!([def])).unwrap();
    let mut env = session();
    env.host.child_dispatch_id = Some(40);
    env.instance = Instance::SubagentStop {
        dispatch_id: 40,
        terminal_event_id: 41,
    };
    let matched = reg.freeze(&env).unwrap().remove(0);
    assert!(matched.input(&env).is_ok());
    env.host.child_dispatch_id = Some(50);
    env.instance = Instance::SubagentStop {
        dispatch_id: 50,
        terminal_event_id: 51,
    };
    assert_eq!(matched.input(&env), Err(ContractError::Scope));
    assert!(reg
        .register(
            source(SourceKind::Project, "array"),
            b"[1,[]]",
            &Default::default()
        )
        .is_err());
    assert!(claude::decode(
        Event::PreToolUse,
        FailureMode::Blocking,
        None,
        br#"{"hookSpecificOutput":["PreToolUse","allow"]}"#
    )
    .is_err());
    assert!(claude::decode(
        Event::PermissionRequest,
        FailureMode::Blocking,
        None,
        br#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":["deny"]}}"#
    )
    .is_err());
    for bytes in [b"[]".as_slice(), b"null", b"[[]]", b"{}{}"] {
        assert!(claude::decode(Event::SessionStart, FailureMode::Blocking, None, bytes).is_err());
    }
}
