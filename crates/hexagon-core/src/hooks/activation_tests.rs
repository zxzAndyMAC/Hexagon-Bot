use super::*;
use crate::provider::{ChatResponse, ContentBlock, ScriptedProvider, StopReason};
use std::{path::Path, sync::Arc};

const SKILL: &str =
    "---\nname: sample-guide\ndescription: Local example\n---\nSynthetic instruction H02-A.";
const CONFIG: &[u8] = include_bytes!("../../tests/fixtures/hooks/session-start-v1.json");

fn setup(
    root: &Path,
) -> (
    crate::api::Workbench,
    Arc<ScriptedProvider>,
    ReviewedSkillHook,
) {
    let dir = root.join(".hexagon/skills/sample-guide");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), SKILL).unwrap();
    std::fs::write(root.join(".hexagon/hooks.json"), CONFIG).unwrap();
    let mut wb = crate::api::Workbench::for_test(root, &["sample-role"], None).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(root);
    let provider = Arc::new(ScriptedProvider::new(vec![ChatResponse {
        content: vec![ContentBlock::Text {
            text: "done".into(),
            citations: None,
        }],
        stop: StopReason::EndTurn,
        usage: Default::default(),
    }]));
    crate::orchestra::write_agent_status(&wb.db, &wb.project_id, "a0", false).unwrap();
    wb.register_provider("default", provider.clone());
    let session = wb.ensure_session().unwrap();
    let source = Source {
        kind: SourceKind::Project,
        id: ".hexagon/hooks.json".into(),
    };
    let mut trusted = Registry::default();
    trusted
        .register(source, CONFIG, &Default::default())
        .unwrap();
    let mut env: Envelope = serde_json::from_slice(include_bytes!(
        "../../tests/fixtures/hooks/host-session-start-v1.json"
    ))
    .unwrap();
    env.host.session_id = session.session_id.clone();
    let pin = ReviewedSkillHook {
        project_id: wb.project_id.clone(),
        session_id: session.session_id,
        agent_id: "a0".into(),
        binding: trusted.freeze(&env).unwrap()[0].key.hook.clone(),
        skill: "sample-guide".into(),
        canonical_source: dir
            .join("SKILL.md")
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
        source_digest: crate::evaluation::config::digest(&SKILL).unwrap(),
        instructions_digest: crate::evaluation::config::digest(
            &crate::experience::loading_view(
                &wb.db,
                &wb.ctx_for("a0", None),
                "sample-guide",
                "Synthetic instruction H02-A.",
            )
            .unwrap(),
        )
        .unwrap(),
    };
    (wb, provider, pin)
}

#[test]
fn first_session_skill_reaches_the_actual_scripted_request() {
    let tmp = tempfile::tempdir().unwrap();
    let (wb, provider, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    assert_eq!(
        wb.run_turn("sample-role", "fixture").unwrap(),
        crate::turn::TurnOutcome::Finished
    );
    let requests = provider.recorded();
    assert_eq!(requests.len(), 1);
    assert!(serde_json::to_string(&requests[0].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
    let (request,project):(i64,String)=wb.db.conn().query_row("SELECT json_extract(payload,'$.request_id'),project_id FROM events WHERE json_extract(payload,'$.kind')='skill_activated'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    let count:i64=wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE project_id=?1 AND id=?2 AND json_extract(payload,'$.kind')='request_envelope'",rusqlite::params![project,request],|r|r.get(0)).unwrap();
    assert_eq!(count, 1);
    let leaked: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE payload LIKE '%Synthetic instruction H02-A.%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0);
}

fn count(wb: &crate::api::Workbench, kind: &str) -> i64 {
    wb.db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')=?1",
            [kind],
            |r| r.get(0),
        )
        .unwrap()
}
fn recovery_card(wb: &crate::api::Workbench) -> String {
    crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .into_iter()
        .find(|c| c.payload["sub"] == "model_request" && c.payload["purpose"] == "turn")
        .unwrap()
        .id
}

#[test]
fn failed_model_delivery_restores_frozen_bytes_and_rechecks_revocation() {
    for revoke in ["unchanged", "proof", "mute", "grant", "fork"] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, success, pin) = setup(tmp.path());
        wb.db.conn().execute("INSERT INTO grants(id,agent_id,kind,name) VALUES('fixture-grant','a0','skill','sample-guide')",[]).unwrap();
        wb.set_skill_hook_reviews(vec![pin]);
        let failure = Arc::new(ScriptedProvider::new(Vec::new()));
        wb.register_provider("default", failure.clone());
        assert!(wb.run_turn("sample-role", "fixture").is_err());
        assert_eq!(failure.recorded().len(), 1);
        let card = recovery_card(&wb);
        let exposed: i64 = wb
            .db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE payload LIKE '%Synthetic instruction H02-A.%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exposed, 0);
        std::fs::write(
            tmp.path().join(".hexagon/skills/sample-guide/SKILL.md"),
            SKILL.replace("H02-A", "H02-B"),
        )
        .unwrap();
        wb.register_provider("default", success.clone());
        match revoke {
            "proof" => wb.set_skill_hook_reviews(vec![]),
            "mute" => crate::skills::SkillMutes::load(tmp.path())
                .set("a0", "sample-guide", false)
                .unwrap(),
            "grant" => crate::roles::set_grants(&wb.db, "a0", "skill", &[]).unwrap(),
            "fork" => {
                crate::session_host::create(
                    &wb.db,
                    &wb.project_id,
                    tmp.path().to_str().unwrap(),
                    "main",
                    3,
                )
                .unwrap();
            }
            _ => {}
        }
        let result = wb.retry_model_request(&card);
        assert_eq!(count(&wb, "skill_activated"), 1);
        if revoke == "unchanged" {
            result.unwrap();
            assert_eq!(success.recorded().len(), 1);
            assert_eq!(
                serde_json::to_value(&success.recorded()[0].messages).unwrap(),
                serde_json::to_value(&failure.recorded()[0].messages).unwrap()
            );
            assert_eq!(count(&wb, "skill_redelivered"), 0);
            assert_eq!(
                wb.db
                    .conn()
                    .query_row(
                        "SELECT COUNT(DISTINCT usage_row_id) FROM hook_skill_delivery_attempts",
                        [],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                2
            );
        } else {
            assert!(result.is_err(), "{revoke}");
            assert!(success.recorded().is_empty(), "{revoke}");
            assert_eq!(count(&wb, "skill_redelivered"), 0);
        }
    }
}

#[test]
fn untrusted_changed_manual_only_or_muted_definition_never_delivers() {
    for reason in [
        "untrusted",
        "name-only",
        "denied",
        "changed",
        "manual",
        "muted",
        "no-hooks",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (wb, provider, mut pin) = setup(tmp.path());
        match reason {
            "manual" => {
                let new = SKILL.replace(
                    "description:",
                    "disable-model-invocation: true\ndescription:",
                );
                std::fs::write(
                    tmp.path().join(".hexagon/skills/sample-guide/SKILL.md"),
                    &new,
                )
                .unwrap();
                pin.source_digest = crate::evaluation::config::digest(&new).unwrap();
            }
            "muted" => crate::skills::SkillMutes::load(tmp.path())
                .set("a0", "sample-guide", false)
                .unwrap(),
            "changed" => {
                std::fs::write(
                    tmp.path().join(".hexagon/skills/sample-guide/SKILL.md"),
                    SKILL.replace("H02-A", "H02-B"),
                )
                .unwrap();
            }
            "denied" => {
                wb.db.conn().execute("INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES('fixture-deny',?1,'fs_read','exact:.hexagon/skills/sample-guide/SKILL.md','deny','project')",[&wb.project_id]).unwrap();
            }
            "name-only" => {
                wb.db.conn().execute("INSERT INTO grants(id,agent_id,kind,name) VALUES('name-only','a0','skill','sample-guide')",[]).unwrap();
            }
            "no-hooks" => std::fs::remove_file(tmp.path().join(".hexagon/hooks.json")).unwrap(),
            _ => {}
        }
        if !matches!(reason, "untrusted" | "name-only") {
            wb.set_skill_hook_reviews(vec![pin]);
        }
        let result = wb.run_turn("sample-role", "fixture");
        assert_eq!(count(&wb, "skill_activated"), 0, "{reason}");
        if reason == "no-hooks" {
            assert_eq!(result.unwrap(), crate::turn::TurnOutcome::Finished);
            assert!(!serde_json::to_string(&provider.recorded()[0])
                .unwrap()
                .contains("Synthetic instruction H02"));
        } else {
            assert!(result.is_err(), "{reason}");
            assert!(provider.recorded().is_empty());
        }
    }
}

proptest::proptest! {
    #[test]
    fn trust_requires_both_versions_and_every_host_identity(component in 0usize..9) {
        let tmp=tempfile::tempdir().unwrap();
        let (wb,provider,mut pin)=setup(tmp.path());
        match component {
            0=>pin.session_id.push('x'), 1=>pin.project_id.push('x'),2=>pin.agent_id.push('x'),
            3=>pin.binding.source.id.push('x'),4=>pin.binding.hook_id.push('x'),
            5=>pin.binding.definition_digest.push('x'),6=>pin.canonical_source.push('x'),
            7=>pin.source_digest.push('x'),_=>pin.instructions_digest.push('x')
        }
        wb.set_skill_hook_reviews(vec![pin]);
        proptest::prop_assert!(wb.run_turn("sample-role","fixture").is_err());
        proptest::prop_assert!(provider.recorded().is_empty());
    }
}

fn skill_hook(id: &str, event: &str, mode: &str, scope: &str) -> serde_json::Value {
    serde_json::json!({"id":id,"matcher":{"events":[event]},
        "handler":{"type":"skill","mode":mode,"skill":"sample-guide"},"scope":scope})
}

fn fixture_config(rows: Vec<serde_json::Value>) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"schema_version":1,"hooks":rows})).unwrap()
}

fn bind(pin: &mut ReviewedSkillHook, row: &serde_json::Value) {
    let definition: Definition = serde_json::from_value(row.clone()).unwrap();
    pin.binding.hook_id = definition.id.clone();
    pin.binding.definition_digest = crate::evaluation::config::digest(&definition).unwrap();
}

fn text(value: &str) -> ChatResponse {
    ChatResponse {
        content: vec![ContentBlock::Text {
            text: value.to_owned(),
            citations: None,
        }],
        stop: StopReason::EndTurn,
        usage: Default::default(),
    }
}

fn event_count(wb: &crate::api::Workbench, event: &str) -> i64 {
    wb.db.conn().query_row("SELECT COUNT(*) FROM hook_skill_events WHERE json_extract(envelope,'$.instance.event')=?1",[event],|r|r.get(0)).unwrap()
}

#[test]
fn child_reservation_limits_actual_delivery_and_stop_never_wakes_the_parent() {
    for reviewed in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, _, mut pin) = setup(tmp.path());
        let start = skill_hook("child-start", "SubagentStart", "activate", "subagent");
        bind(&mut pin, &start);
        std::fs::write(
            tmp.path().join(".hexagon/hooks.json"),
            fixture_config(vec![
                start,
                skill_hook("child-done", "SubagentStop", "suggest", "subagent"),
            ]),
        )
        .unwrap();
        if reviewed {
            wb.set_skill_hook_reviews(vec![pin]);
        }
        let mut script = vec![ChatResponse {
            content: vec![ContentBlock::ToolUse {
                id: "dispatch".into(),
                name: "subagent".into(),
                input: serde_json::json!({"task":"Return a synthetic greeting."}),
            }],
            stop: StopReason::ToolUse,
            usage: Default::default(),
        }];
        if reviewed {
            script.push(text("Child fixture answer"));
        }
        script.push(text("Parent fixture answer"));
        let provider = Arc::new(ScriptedProvider::new(script));
        wb.register_provider("default", provider.clone());
        let result = wb.run_turn("sample-role", "fixture").unwrap();
        assert_eq!(result, crate::turn::TurnOutcome::Finished);
        let requests = provider.recorded();
        let views: Vec<_> = requests
            .iter()
            .map(|r| {
                serde_json::to_string(&r.messages)
                    .unwrap()
                    .contains("Synthetic instruction H02-A.")
            })
            .collect();
        assert_eq!(
            views,
            if reviewed {
                vec![false, true, false]
            } else {
                vec![false, false]
            }
        );
        assert_eq!(event_count(&wb, "SubagentStart"), 1);
        assert_eq!(event_count(&wb, "SubagentStop"), i64::from(reviewed));
        assert_eq!(count(&wb, "skill_activated"), i64::from(reviewed));
        let running:i64=wb.db.conn().query_row("SELECT COUNT(*) FROM events e WHERE json_extract(e.payload,'$.dispatch_state')='reserved'
            AND NOT EXISTS(SELECT 1 FROM events t WHERE json_extract(t.payload,'$.child_origin.reservation')=e.id AND json_extract(t.payload,'$.kind')='child_dispatch_outcome')",[],|r|r.get(0)).unwrap();
        assert_eq!(running, 0);
    }
}

#[test]
fn bounded_suggestions_are_metadata_only_in_the_actual_request() {
    let tmp = tempfile::tempdir().unwrap();
    let (wb, provider, _) = setup(tmp.path());
    let defs = (0..15)
        .rev()
        .map(|i| {
            skill_hook(
                &format!("candidate-{i:02}"),
                "SessionStart",
                "suggest",
                "activation",
            )
        })
        .collect();
    std::fs::write(tmp.path().join(".hexagon/hooks.json"), fixture_config(defs)).unwrap();
    wb.run_turn("sample-role", "fixture").unwrap();
    let wire = serde_json::to_string(&provider.recorded()[0].messages).unwrap();
    assert!(!wire.contains("Synthetic instruction H02-A."));
    let request = &provider.recorded()[0];
    let items: Vec<serde_json::Value> = request
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| {
            let ContentBlock::Text { text, .. } = b else {
                return None;
            };
            serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .filter(|v| v["skill_suggestion"] == "sample-guide")
        })
        .collect();
    assert_eq!(items.len(), 12);
    assert_eq!(items[11]["hook"]["hook_id"], "candidate-11");
    assert_eq!(
        items[0]["candidate_budget"],
        serde_json::json!({"original":15,"retained":12,"truncation":"candidate_count"})
    );
    assert_eq!(count(&wb, "skill_activated"), 0);
    assert_eq!(count(&wb, "hook_candidates_truncated"), 1);
}

#[test]
fn concurrent_once_claim_survives_reopen_between_load_and_first_send() {
    let tmp = tempfile::tempdir().unwrap();
    let (sample, provider, mut pin) = setup(tmp.path());
    drop(sample);
    let mut row = skill_hook("once", "SessionStart", "activate", "session");
    row["once"] = serde_json::json!(true);
    bind(&mut pin, &row);
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![row]),
    )
    .unwrap();
    let wb = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(tmp.path());
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0',?1,'sample-role')",
            [&wb.project_id],
        )
        .unwrap();
    crate::orchestra::write_agent_status(&wb.db, &wb.project_id, "a0", false).unwrap();
    let session = wb.ensure_session().unwrap();
    pin.session_id = session.session_id.clone();
    wb.set_skill_hook_reviews(vec![pin.clone()]);
    let root = wb
        .db
        .append_event(
            &wb.project_id,
            crate::trace::EventKind::TurnStarted,
            serde_json::json!({"subagent":false}),
            Some("a0"),
            None,
        )
        .unwrap();
    let mut ctx = wb.ctx_for("a0", None);
    ctx.trigger_turn_id = Some(root);
    ctx.activation_root_turn_id = Some(root);
    let env = activation::envelope(
        &ctx,
        &session.session_id,
        "sample-role",
        Instance::SessionStart {},
    )
    .unwrap();
    let path = wb.db.path().unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let ctx = ctx.clone();
            let env = env.clone();
            let barrier = &barrier;
            let path = &path;
            scope.spawn(move || {
                let db = crate::db::Db::open_current(path).unwrap();
                barrier.wait();
                assert_eq!(activation::event(&db, &ctx, env).unwrap().len(), 1);
            });
        }
    });
    let claims: i64 = wb
        .db
        .conn()
        .query_row("SELECT COUNT(*) FROM hook_skill_receipts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(claims, 1);
    assert_eq!(count(&wb, "skill_activated"), 0);
    crate::session_host::bind_turn(&wb.db, &session.session_id, &root.to_string()).unwrap();
    drop(wb);
    // Simulated process boundary before any provider dispatch. No in-memory
    // policy survives it. Only the independent host reinstalls its prior pin.
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![]),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join(".hexagon/skills/sample-guide/SKILL.md"),
        SKILL.replace("H02-A", "H02-B"),
    )
    .unwrap();
    let mut reopened = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    reopened
        .ctx_for("a0", None)
        .skill_hooks
        .own_fixture(tmp.path());
    reopened.set_skill_hook_reviews(vec![pin]);
    reopened.register_provider("default", provider.clone());
    assert_eq!(
        reopened.run_turn("sample-role", "fixture").unwrap(),
        crate::turn::TurnOutcome::Finished
    );
    assert!(serde_json::to_string(&provider.recorded()[0].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
    assert_eq!(count(&reopened, "skill_activated"), 1);
    assert_eq!(event_count(&reopened, "SessionStart"), 1);
}

/// A synthetic model limit around the ordinary ScriptedProvider transport.
struct WindowScript {
    script: Arc<ScriptedProvider>,
    window: u64,
}
impl crate::provider::handoff::FixtureReceiver for WindowScript {
    fn receive(
        &self,
        sink: &mut crate::provider::StreamSink<'_>,
        edge: &mut dyn crate::provider::handoff::Boundary,
    ) -> Result<ChatResponse, crate::provider::ProviderError> {
        crate::provider::handoff::Adapter::Script(self.script.clone()).stream(sink, edge)
    }
}
impl crate::provider::ModelProvider for WindowScript {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(
        &self,
        req: &crate::provider::ChatRequest,
    ) -> Result<ChatResponse, crate::provider::ProviderError> {
        self.script.complete(req)
    }
    fn model_meta(&self) -> crate::provider::ModelMeta {
        crate::provider::ModelMeta {
            context_window: Some(self.window),
            max_output: None,
        }
    }
}

#[test]
fn oversized_skill_rejects_the_whole_result_before_any_activation() {
    for notification in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, provider, mut pin) = setup(tmp.path());
        let mut row = skill_hook("big", "SessionStart", "activate", "activation");
        if notification {
            row["failure_mode"] = serde_json::json!("notification");
        }
        bind(&mut pin, &row);
        let body = "fixture word ".repeat(30000);
        let document = SKILL.replace("Synthetic instruction H02-A.", body.trim());
        std::fs::write(
            tmp.path().join(".hexagon/skills/sample-guide/SKILL.md"),
            &document,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join(".hexagon/hooks.json"),
            fixture_config(vec![row]),
        )
        .unwrap();
        pin.source_digest = crate::evaluation::config::digest(&document).unwrap();
        pin.instructions_digest = crate::evaluation::config::digest(
            &crate::experience::loading_view(
                &wb.db,
                &wb.ctx_for("a0", None),
                "sample-guide",
                body.trim(),
            )
            .unwrap(),
        )
        .unwrap();
        wb.set_skill_hook_reviews(vec![pin]);
        wb.register_provider(
            "default",
            Arc::new(WindowScript {
                script: provider.clone(),
                window: 32_000,
            }),
        );
        assert_eq!(wb.run_turn("sample-role", "fixture").is_ok(), notification);
        assert_eq!(provider.recorded().len(), usize::from(notification));
        assert_eq!(count(&wb, "skill_activated"), 0);
        assert_eq!(count(&wb, "context_compacted"), 0);
        let reason:String=wb.db.conn().query_row("SELECT json_extract(payload,'$.reason') FROM events WHERE json_extract(payload,'$.kind')='hook_skill_rejected'",[],|r|r.get(0)).unwrap();
        assert_eq!(reason, "hook_skill_context_budget");
    }
}

#[test]
fn resume_generation_reuses_delivered_session_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let (wb, _, mut pin) = setup(tmp.path());
    let mut row = skill_hook("start", "SessionStart", "activate", "session");
    row["once"] = serde_json::json!(true);
    bind(&mut pin, &row);
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![
            row,
            skill_hook("resume", "SessionResume", "suggest", "session"),
        ]),
    )
    .unwrap();
    let session = wb.ensure_session().unwrap();
    wb.set_skill_hook_reviews(vec![pin]);
    crate::session_host::transition(
        &wb.db,
        &session.session_id,
        crate::session_host::Transition::Start,
        0,
    )
    .unwrap();
    let script = Arc::new(ScriptedProvider::new(vec![text("first"), text("second")]));
    crate::provider::handoff::remember_script(&script);
    let ctx = wb.ctx_for("a0", None);
    let run = || {
        crate::turn::run_turn(
            &wb.db,
            script.as_ref(),
            &wb.registry,
            &ctx,
            vec![],
            "fixture",
        )
        .unwrap()
    };
    run();
    crate::session_host::transition(
        &wb.db,
        &session.session_id,
        crate::session_host::Transition::Pause,
        0,
    )
    .unwrap();
    wb.resume_session(None).unwrap();
    wb.resume_session(None).unwrap();
    std::fs::write(
        tmp.path().join(".hexagon/skills/sample-guide/SKILL.md"),
        SKILL.replace("H02-A", "H02-B"),
    )
    .unwrap();
    run();
    assert_eq!(event_count(&wb, "SessionStart"), 1);
    assert_eq!(event_count(&wb, "SessionResume"), 1);
    assert_eq!(count(&wb, "skill_redelivered"), 1);
    assert_eq!(count(&wb, "skill_activated"), 1);
    assert!(serde_json::to_string(&script.recorded()[1].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
}

#[test]
fn submit_uses_persisted_owner_routing_and_keeps_denied_message() {
    for trusted in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, _, mut pin) = setup(tmp.path());
        let provider = Arc::new(ScriptedProvider::new(vec![
            text("Planning fixture"),
            text("Execution fixture"),
        ]));
        wb.register_provider("default", provider.clone());
        let row = skill_hook("owner", "UserPromptSubmit", "activate", "activation");
        bind(&mut pin, &row);
        std::fs::write(
            tmp.path().join(".hexagon/hooks.json"),
            fixture_config(vec![row]),
        )
        .unwrap();
        if trusted {
            wb.set_skill_hook_reviews(vec![pin]);
        }
        let msg = wb
            .db
            .append_message(
                &wb.project_id,
                "owner",
                "@sample-role[a0] Fixture message",
                &[],
                &[],
                None,
                None,
            )
            .unwrap();
        assert_eq!(event_count(&wb, "UserPromptSubmit"), 0);
        let route = wb.route_queued_owner(msg);
        assert_eq!(route.is_ok(), trusted, "{route:?}");
        let bound:i64=wb.db.conn().query_row("SELECT json_extract(envelope,'$.instance.message_id') FROM hook_skill_events WHERE json_extract(envelope,'$.instance.event')='UserPromptSubmit'",[],|r|r.get(0)).unwrap();
        assert_eq!(bound, msg);
        assert_eq!(provider.recorded().len(), if trusted { 2 } else { 0 });
        assert_eq!(event_count(&wb, "UserPromptSubmit"), 1);
        assert_eq!(count(&wb, "skill_activated"), i64::from(trusted));
        let retained:i64=wb.db.conn().query_row("SELECT COUNT(*) FROM messages WHERE id=?1 AND author='owner' AND body='@sample-role[a0] Fixture message'",[msg],|r|r.get(0)).unwrap();
        assert_eq!(retained, 1);
    }
}

#[test]
fn committed_compaction_binds_a_new_fact_and_rebuilds_the_actual_view() {
    use crate::provider::{Message, Role};
    let tmp = tempfile::tempdir().unwrap();
    let (wb, _, mut pin) = setup(tmp.path());
    let row = skill_hook("compacted", "ContextCompacted", "activate", "turn");
    bind(&mut pin, &row);
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![row]),
    )
    .unwrap();
    wb.set_skill_hook_reviews(vec![pin]);
    let script = Arc::new(ScriptedProvider::new(vec![text("compaction fixture")]));
    let small = Arc::new(WindowScript {
        script: script.clone(),
        window: 32_000,
    });
    crate::provider::handoff::remember_fixture(small.clone());
    let history = vec![
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "fixture-read".into(),
                name: "fs_read".into(),
                input: serde_json::json!({"path":"sample.txt"}),
            }],
        },
        Message {
            role: Role::Tool,
            content: vec![ContentBlock::ToolResult {
                load_action: None,
                tool_use_id: "fixture-read".into(),
                content: "fixture word ".repeat(25000),
                is_error: false,
                images: vec![],
            }],
        },
    ];
    crate::turn::run_turn_streaming_with_history(
        &wb.db,
        small.as_ref(),
        &wb.registry,
        &wb.ctx_for("a0", None),
        vec![],
        "fixture",
        &[],
        false,
        None,
        &history,
        None,
    )
    .unwrap();
    assert_eq!(count(&wb, "context_compacted"), 1);
    let linked:i64=wb.db.conn().query_row("SELECT COUNT(*) FROM hook_skill_events h JOIN events e ON e.id=json_extract(h.envelope,'$.instance.compaction_event_id') WHERE json_extract(e.payload,'$.kind')='context_compacted' AND h.disposition='committed'",[],|r|r.get(0)).unwrap();
    assert_eq!(linked, 1);
    assert_eq!(script.recorded().len(), 1);
    assert!(serde_json::to_string(&script.recorded()[0].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
    assert_eq!(count(&wb, "skill_activated"), 1);
}

#[test]
fn two_failed_attempts_keep_turn_scoped_receipt_on_the_same_chain() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, success, mut pin) = setup(tmp.path());
    let row = skill_hook("turn", "SessionStart", "activate", "turn");
    bind(&mut pin, &row);
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![row]),
    )
    .unwrap();
    wb.set_skill_hook_reviews(vec![pin]);
    let failed = Arc::new(ScriptedProvider::new(vec![]));
    wb.register_provider("default", failed.clone());
    assert!(wb.run_turn("sample-role", "fixture").is_err());
    let card = recovery_card(&wb);
    assert!(wb.retry_model_request(&card).is_err());
    wb.register_provider("default", success.clone());
    wb.retry_model_request(&card).unwrap();
    let expected = serde_json::to_value(&failed.recorded()[0].messages).unwrap();
    assert_eq!(failed.recorded().len(), 2);
    assert_eq!(
        serde_json::to_value(&failed.recorded()[1].messages).unwrap(),
        expected
    );
    assert_eq!(
        serde_json::to_value(&success.recorded()[0].messages).unwrap(),
        expected
    );
    assert_eq!(count(&wb, "skill_activated"), 1);
    assert_eq!(count(&wb, "skill_redelivered"), 0);
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT COUNT(DISTINCT usage_row_id) FROM hook_skill_delivery_attempts",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        3
    );
}

#[test]
fn authority_changed_after_input_assembly_books_not_sent_and_no_recovery() {
    for change in ["withdraw", "new_session"] {
        let tmp = tempfile::tempdir().unwrap();
        let (wb, provider, pin) = setup(tmp.path());
        let session = wb.ensure_session().unwrap();
        wb.set_skill_hook_reviews(vec![pin]);
        let mut ctx = wb.ctx_for("a0", None);
        let root = wb
            .db
            .append_event(
                &wb.project_id,
                crate::trace::EventKind::TurnStarted,
                serde_json::json!({"subagent":false}),
                Some("a0"),
                None,
            )
            .unwrap();
        ctx.trigger_turn_id = Some(root);
        ctx.activation_root_turn_id = Some(root);
        ctx.hook_session = Some(session.session_id.clone());
        let items = activation::lifecycle(&wb.db, &ctx, Instance::SessionStart {}).unwrap();
        let mut req = crate::provider::ChatRequest {
            model_slot: "default".into(),
            messages: vec![crate::provider::Message {
                role: crate::provider::Role::User,
                content: vec![],
            }],
            tools: vec![],
            search_route: None,
        };
        ctx.hook_view =
            activation::inject(&wb.db, &ctx, &items, &mut req.messages, |_| true).unwrap();
        let mut payload = serde_json::json!({"kind":"request_envelope","turn_id":root,"activation_root_turn_id":root,"call":0,"model_slot":"default"});
        activation::delivery::envelope_fields(&mut payload, 0, &req, &ctx.hook_view).unwrap();
        let envelope = wb
            .db
            .append_event(
                &wb.project_id,
                crate::trace::EventKind::System,
                payload,
                Some("a0"),
                None,
            )
            .unwrap();
        ctx.request_origin = Some(crate::usage::RequestOrigin::Envelope(envelope));
        if change == "withdraw" {
            wb.set_skill_hook_reviews(vec![]);
        } else {
            crate::session_host::create(
                &wb.db,
                &wb.project_id,
                tmp.path().to_str().unwrap(),
                "main",
                3,
            )
            .unwrap();
        }
        assert!(
            crate::turn::stream_request_for_test(&wb.db, &ctx, provider.as_ref(), &req).is_err()
        );
        assert!(provider.recorded().is_empty());
        assert_eq!(count(&wb, "model_request_checkpoint"), 0);
        assert_eq!(count(&wb, "skill_activated"), 0);
        let state: (String, i64, String) = wb
            .db
            .conn()
            .query_row(
                "SELECT request_state,reserved_mc,error_code FROM usage WHERE origin_event_id=?1",
                [envelope],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, ("not_sent".into(), 0, "hook_skill_not_sent".into()));
        if change == "new_session" {
            assert!(
                crate::session_host::bind_turn(&wb.db, &session.session_id, "stale-root").is_err()
            );
            assert!(crate::session_host::get(&wb.db, &session.session_id)
                .unwrap()
                .current_turn_id
                .is_none());
            assert!(crate::turn::run_turn(
                &wb.db,
                provider.as_ref(),
                &wb.registry,
                &ctx,
                vec![],
                "stale host"
            )
            .is_err());
            assert!(provider.recorded().is_empty());
        }
    }
}

#[test]
fn parent_deadline_bounds_the_real_event_lease_before_skill_loading() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, provider, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let _held = crate::usage::acquire_request_lock(tmp.path(), "hook-skill-v1").unwrap();
    let start = std::time::Instant::now();
    wb.call_deadline = Some(start + std::time::Duration::from_millis(120));
    assert!(wb.run_turn("sample-role", "fixture").is_err());
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(provider.recorded().is_empty());
    assert_eq!(count(&wb, "skill_activated"), 0);
    let failed: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE kind='turn_failed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(failed, 1);
}

#[test]
fn actual_worker_thread_cannot_advance_the_root_resume_watermark() {
    let tmp = tempfile::tempdir().unwrap();
    let (sample, _, mut pin) = setup(tmp.path());
    drop(sample);
    let wb = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(tmp.path());
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0',?1,'sample-role')",
            [&wb.project_id],
        )
        .unwrap();
    crate::orchestra::write_agent_status(&wb.db, &wb.project_id, "a0", false).unwrap();
    let session = wb.ensure_session().unwrap();
    pin.session_id = session.session_id.clone();
    let child = skill_hook("child", "SubagentStart", "activate", "subagent");
    bind(&mut pin, &child);
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![
            child,
            skill_hook("after", "SessionResume", "suggest", "session"),
        ]),
    )
    .unwrap();
    wb.set_skill_hook_reviews(vec![pin]);
    crate::session_host::transition(
        &wb.db,
        &session.session_id,
        crate::session_host::Transition::Start,
        0,
    )
    .unwrap();
    let parent = Arc::new(ScriptedProvider::new(vec![text("first"), text("resumed")]));
    crate::provider::handoff::remember_script(&parent);
    let mut ctx = wb.ctx_for("a0", None);
    crate::turn::run_turn(&wb.db, parent.as_ref(), &wb.registry, &ctx, vec![], "first").unwrap();
    let bound = crate::session_host::get(&wb.db, &session.session_id)
        .unwrap()
        .current_turn_id
        .unwrap();
    crate::session_host::transition(
        &wb.db,
        &session.session_id,
        crate::session_host::Transition::Pause,
        0,
    )
    .unwrap();
    wb.resume_session(None).unwrap();
    let thread = Arc::new(ScriptedProvider::new(vec![text("child done")]));
    crate::provider::handoff::remember_script(&thread);
    ctx.trigger_turn_id = Some(bound.parse().unwrap());
    ctx.activation_root_turn_id = ctx.trigger_turn_id;
    ctx.hook_session = Some(session.session_id.clone());
    ctx.subagent_provider = Some(thread.clone());
    let receipt = crate::subagent::call_nested(
        &wb.db,
        parent.as_ref(),
        &wb.registry,
        &ctx,
        serde_json::json!({"task":"sample child"}),
    )
    .unwrap();
    assert!(matches!(receipt,crate::tools::CallOutcome::Done(ref v) if v["status"]=="running"));
    ctx.tasks.join_pending();
    assert_eq!(thread.recorded().len(), 1);
    assert!(serde_json::to_string(&thread.recorded()[0].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
    assert_eq!(
        crate::session_host::get(&wb.db, &session.session_id)
            .unwrap()
            .current_turn_id
            .as_deref(),
        Some(bound.as_str())
    );
    crate::turn::run_turn(
        &wb.db,
        parent.as_ref(),
        &wb.registry,
        &wb.ctx_for("a0", None),
        vec![],
        "resumed",
    )
    .unwrap();
    assert_eq!(event_count(&wb, "SessionResume"), 1);
    assert_eq!(event_count(&wb, "SubagentStop"), 1);
    assert!(!serde_json::to_string(&parent.recorded()[1].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
}

#[test]
fn denied_steering_preserves_the_owner_message_without_a_delivery_receipt() {
    use crate::tools::{RiskClass, Tool, ToolContext, ToolError};
    use serde_json::{json, Value};
    struct OwnerMessage;
    impl Tool for OwnerMessage {
        fn name(&self) -> &str {
            "fixture_owner_message"
        }
        fn description(&self) -> &str {
            "Synthetic owner control message"
        }
        fn input_schema(&self) -> Value {
            json!({"type":"object"})
        }
        fn risk(&self) -> RiskClass {
            RiskClass::Read
        }
        fn exec(
            &self,
            db: &crate::db::Db,
            _: &Value,
            ctx: &ToolContext,
        ) -> Result<Value, ToolError> {
            let (id, _) = crate::commands::send_via_control(
                db,
                &ctx.project_id,
                "@sample-role fixture steering",
                &[],
            )
            .map_err(|e| ToolError::Exec(e.to_string()))?;
            Ok(json!({"message_id":id}))
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, _, _) = setup(tmp.path());
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![skill_hook(
            "submit",
            "UserPromptSubmit",
            "activate",
            "turn",
        )]),
    )
    .unwrap();
    wb.registry.register(OwnerMessage);
    let provider = Arc::new(ScriptedProvider::new(vec![
        ChatResponse {
            content: vec![ContentBlock::ToolUse {
                id: "fixture-message".into(),
                name: "fixture_owner_message".into(),
                input: json!({}),
            }],
            stop: StopReason::ToolUse,
            usage: Default::default(),
        },
        text("would consume rejected steering"),
    ]));
    wb.register_provider("default", provider.clone());
    assert!(wb.run_turn("sample-role", "initial turn").is_err());
    let (message,receipts):(i64,i64)=wb.db.conn().query_row(
        "SELECT m.id,(SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='steering_injected' AND json_extract(payload,'$.msg_id')=m.id)
         FROM messages m WHERE m.author='owner' AND m.body='@sample-role fixture steering'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert!(message > 0);
    assert_eq!(receipts, 0);
    assert_eq!(event_count(&wb, "UserPromptSubmit"), 1);
    assert_eq!(provider.recorded().len(), 1);
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE kind='turn_failed'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn control_pause_cancels_a_frozen_event_while_its_lease_is_occupied() {
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let (sample, _, _) = setup(tmp.path());
    drop(sample);
    let wb = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(tmp.path());
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0',?1,'sample-role')",
            [&wb.project_id],
        )
        .unwrap();
    crate::orchestra::write_agent_status(&wb.db, &wb.project_id, "a0", false).unwrap();
    let session = wb.ensure_session().unwrap();
    let mut ctx = wb.ctx_for("a0", None);
    let root = wb
        .db
        .append_event(
            &wb.project_id,
            crate::trace::EventKind::TurnStarted,
            serde_json::json!({"subagent":false}),
            Some("a0"),
            None,
        )
        .unwrap();
    ctx.trigger_turn_id = Some(root);
    ctx.activation_root_turn_id = Some(root);
    let env = activation::envelope(
        &ctx,
        &session.session_id,
        "sample-role",
        Instance::SessionStart {},
    )
    .unwrap();
    let path = wb.db.path().unwrap();
    let writer = crate::db::Db::open_current(&path).unwrap();
    let mut timed = ctx.clone();
    let start = Instant::now();
    timed.deadline = Some(start + Duration::from_millis(150));
    let tx = rusqlite::Transaction::new_unchecked(
        writer.conn(),
        rusqlite::TransactionBehavior::Immediate,
    )
    .unwrap();
    assert!(activation::event(&wb.db, &timed, env.clone()).is_err());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "normal sqlite waits exceeded the parent deadline"
    );
    tx.rollback().unwrap();
    let _held = crate::usage::acquire_request_lock(tmp.path(), "hook-skill-v1").unwrap();
    let worker = std::thread::spawn(move || {
        let db = crate::db::Db::open_current(path).unwrap();
        activation::event(&db, &ctx, env).unwrap_err().to_string()
    });
    let start = Instant::now();
    while event_count(&wb, "SessionStart") == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "event did not freeze"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::orchestra::pause(&wb.db, &wb.project_id).unwrap();
    assert!(worker
        .join()
        .unwrap()
        .contains("hook_event_cancelled_or_expired"));
    assert!(start.elapsed() < Duration::from_secs(8));
    assert_eq!(
        wb.db
            .conn()
            .query_row("SELECT COUNT(*) FROM hook_skill_receipts", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

mod joint;
