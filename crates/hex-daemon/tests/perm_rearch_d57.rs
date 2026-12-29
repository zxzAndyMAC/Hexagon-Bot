#![forbid(unsafe_code)]
//! Cross-crate contract checks. Behavior is exercised alongside the private state machines.
const PARSE: &str = include_str!("../src/transport/wire/turns/live/native/approval_parse.rs");
const INTENT: &str = include_str!("../src/transport/wire/turns/live/native/action_intent.rs");

#[test]
fn inv_perm_01_native_authority_only() {
    let prod = |s: &str| {
        s.split("#[cfg(test)]\nmod ")
            .next()
            .unwrap_or_default()
            .lines()
            .count()
    };
    assert!(prod(INTENT) <= 380 && prod(INTENT) + prod(PARSE) <= 450);
    for source in [
        include_str!("../src/mcp/ade_server.rs"),
        include_str!("../src/mcp/exposure.rs"),
        include_str!("../../hex-agent/src/live/native/codex_app_server.rs"),
        include_str!("../src/transport/wire/turns/live/native.rs"),
    ] {
        for obsolete in [
            concat!("ControlledCodex", "Workspace"),
            concat!("mcp__ade__", "apply_patch"),
            concat!("mcp__ade__", "run_shell"),
        ] {
            assert!(!source.contains(obsolete));
        }
    }
    assert!(!PARSE.contains("parse_restricted"));
}

#[test]
fn inv_perm_06_single_use_decisions() {
    let acp = include_str!("../../hex-agent/src/live/native/acp_core.rs");
    assert!(acp.lines().count() <= 320);
    assert!(acp.contains("allow_once") && !acp.contains("allow_always"));
    let codex = include_str!("../../hex-agent/src/live/native/codex_app_server.rs");
    assert!(
        !codex.contains("acceptForSession") && !codex.contains("acceptWithExecpolicyAmendment")
    );
}

#[test]
fn inv_v46_coord_01_02_dispatch_fence() {
    let coordinator = include_str!("../src/transport/wire/group_tasks/coordinator.rs");
    let wave = include_str!("../src/transport/wire/group_tasks/mod.rs");
    let mut tail = coordinator;
    for step in [
        "w3_bots::check_turn(db",
        "w.queued(id, target)",
        "already_queued",
        "w.global_budget(",
        "queue_halt(",
        "w.within_budget(",
        "batch_full",
        "mutations::apply(",
        "w.batch.push(",
        "queued_for_turn_end",
    ] {
        assert!(tail.contains(step), "missing {step}");
        tail = tail.split_once(step).map_or("", |(_, next)| next);
    }
    assert_eq!(coordinator.matches("w.halted = true").count(), 1);
    assert!(
        wave.contains("w.enqueue(db, \"dispatch\")")
            && wave.contains("Some(GroupTaskStatus::InProgress)")
    );
}

#[test]
fn inv_v46_codex_03_04_read_scope_is_not_a_write_or_network_grant() {
    use hex_agent::live::NativeBinding;
    use serde_json::json;
    let safe = json!({"fileSystem":{"read":["/primary","/linked"],"write":null},"network":null});
    assert_eq!(
        NativeBinding::permission_reads(&safe).map(<[_]>::len),
        Some(2)
    );
    for expansion in [
        json!({"network":{"enabled":true}}),
        json!({"fileSystem":{"write":["/primary"]}}),
        json!({"fileSystem":{"entries":[{}]}}),
        json!({"fileSystem":{"read":vec!["/primary";65]}}),
        json!({"fileSystem":{"read":[false]}}),
    ] {
        assert!(NativeBinding::permission_reads(&expansion).is_none());
    }
}
