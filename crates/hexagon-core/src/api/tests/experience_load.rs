//! R05 / ADR 0097: these samples were captured from the W16 loader before instrumentation.
use super::super::search_route_tests::spawn_http_server;
use super::*;
use crate::credentials::{CredentialStore, MemoryStore};
use crate::experience::{ExperienceConditions, ExperienceLimits, ExperienceRevocation};
use crate::provider::{HttpProvider, ModelMeta, ProviderKind};
use sha2::{Digest, Sha256};

fn add_entry(wb: &mut Workbench, seed: &str, body: &str, conditions: ExperienceConditions) {
    let mut request = wb.experience_proposal(seed).unwrap().unwrap().request;
    request.body = body.into();
    request.conditions = conditions;
    let bytes = std::fs::read(wb.repo_root.join(".hexagon/skills/alpha/SKILL.md")).unwrap();
    request.targets[0].expected_digest = format!("{:x}", Sha256::digest(bytes));
    let id = wb.propose_experience_entry("a0", &request).unwrap();
    if proposal_status(wb, &id) == "in_review" {
        wb.review_proposal(&id, true, "fixture review").unwrap();
    }
    let question = wb
        .db
        .queued_questions(&wb.project_id)
        .unwrap()
        .into_iter()
        .find(|q| q.payload["proposal_id"] == id)
        .unwrap();
    wb.confirm_proposal(&question.id).unwrap();
}

fn observation_count(wb: &Workbench) -> i64 {
    wb.db
        .conn()
        .query_row(
            "SELECT count(*) FROM events WHERE kind='system'
        AND json_extract(payload,'$.kind')='experience_load_observed'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn latest_load(wb: &Workbench) -> Value {
    let action: String = wb
        .db
        .conn()
        .query_row(
            "SELECT action_id FROM experience_load_receipts ORDER BY event_id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::to_value(wb.experience_load_audit(&action).unwrap()).unwrap()
}

fn sample(wb: &Workbench, label: &str) -> Value {
    let before = observation_count(wb);
    let ctx = wb.ctx_for("a0", None);
    wb.experience_entries("alpha").unwrap();
    wb.experience_entries("alpha").unwrap();
    let candidates: Vec<_> = crate::experience::entries(&wb.db, &ctx, "alpha")
        .unwrap()
        .into_iter()
        .map(|v| json!([v.entry.entry_id, v.entry.revision, v.state, v.match_reason]))
        .collect();
    assert_eq!(observation_count(wb), before);
    let CallOutcome::Done(output) = tool_call(wb, "load_skill", json!({"name":"alpha"})).unwrap()
    else {
        panic!("load refused")
    };
    assert_eq!(observation_count(wb), before + 1);
    let audit = latest_load(wb);
    let material = &audit["materialization"];
    assert_eq!(material["candidate_count"], candidates.len());
    assert_eq!(
        material["loaded_count"],
        candidates.iter().filter(|c| c[3] == "matched").count()
    );
    assert_eq!(material["source_scope"], "project");
    assert_eq!(material["project_id"], "p1");
    assert_eq!(material["agent_id"], "a0");
    assert!(material["skill_revision"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert!(material["activation_root_turn_id"].is_null());
    assert_eq!(audit["confirmed_requests"], json!([]));
    let observed: Vec<_> = audit["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            assert!(v["sources"].as_array().is_some_and(|s| !s.is_empty()));
            json!([v["entry_id"], v["revision"], v["state"], v["match_reason"]])
        })
        .collect();
    assert_eq!(observed, candidates);
    if label == "same_name_new_run" {
        assert_eq!(material["matched_stage_run_id"], "fixture-run-2");
        assert_eq!(material["delivered_path_count"], 0);
    }
    if label == "legacy" {
        assert_eq!(material["legacy_sections"], 1);
    }
    let serialized = audit.to_string();
    for secret in [
        "APPROVED_BODY",
        "LEGACY_PRIVATE",
        "BEFORE_EDIT",
        "EXTERNAL_PRIVATE",
        "KEEP_ME",
    ] {
        assert!(!serialized.contains(secret));
    }
    json!({"case":label,"candidates":candidates,"instructions":output["instructions"]})
}

#[test]
fn r05_frozen_loading_views_and_wire_input() {
    let (dir, mut wb, seed, question) = single_experience_pending();
    wb.confirm_proposal(&question).unwrap();
    let mut rows = vec![sample(&wb, "initial"), sample(&wb, "repeat")];
    let path = dir.path().join(".hexagon/skills/alpha/SKILL.md");
    let mut bytes = std::fs::read_to_string(&path).unwrap();
    bytes.push_str("\n## 经验\nLEGACY_PRIVATE\n");
    std::fs::write(&path, bytes).unwrap();
    rows.push(sample(&wb, "legacy"));
    add_entry(
        &mut wb,
        &seed,
        "BEFORE_EDIT",
        ExperienceConditions {
            paths: vec!["work-a0.md".into()],
            ..Default::default()
        },
    );
    rows.push(sample(&wb, "delivered_artifact"));
    add_entry(
        &mut wb,
        &seed,
        "STAGE_ONLY",
        ExperienceConditions {
            stages: vec!["fixture-run-1".into()],
            ..Default::default()
        },
    );
    add_entry(
        &mut wb,
        &seed,
        "OTHER_ROLE",
        ExperienceConditions {
            roles: vec!["架构师".into()],
            ..Default::default()
        },
    );
    add_entry(&mut wb, &seed, &"😀".repeat(150), Default::default());
    wb.db.conn().execute("INSERT INTO stage_runs(id,project_id,stage_name,seq,state) VALUES('fixture-run-1','p1','build',0,'active')",[]).unwrap();
    rows.push(sample(&wb, "same_stage_no_artifacts"));
    wb.db.conn().execute_batch("UPDATE stage_runs SET state='done' WHERE id='fixture-run-1';
        INSERT INTO stage_runs(id,project_id,stage_name,seq,state) VALUES('fixture-run-2','p1','build',1,'active');").unwrap();
    rows.push(sample(&wb, "same_name_new_run"));
    wb.set_experience_limits(&ExperienceLimits {
        entry_chars: 100,
        load_count: 1,
        load_chars: 300,
    })
    .unwrap();
    rows.push(sample(&wb, "entry_budget"));
    wb.set_experience_limits(&ExperienceLimits {
        entry_chars: 2000,
        load_count: 1,
        load_chars: 3000,
    })
    .unwrap();
    rows.push(sample(&wb, "load_budget"));
    let entry = wb.experience_entries("alpha").unwrap().remove(0).entry;
    wb.revoke_experience(&ExperienceRevocation {
        project_root: wb.project_skill_document("alpha").unwrap().project_root,
        skill: "alpha".into(),
        entry_id: entry.entry_id,
        expected_revision: entry.revision,
        reason: "fixture stop".into(),
    })
    .unwrap();
    rows.push(sample(&wb, "revoked"));
    let bytes = std::fs::read_to_string(&path)
        .unwrap()
        .replace("STAGE_ONLY", "EXTERNAL_PRIVATE");
    std::fs::write(&path, bytes).unwrap();
    rows.push(sample(&wb, "changed"));

    // A distinct fixture drives a normal Workbench turn through the HTTP encoder.
    let (wire_dir, mut wb, _seed, question) = single_experience_pending();
    wb.confirm_proposal(&question).unwrap();
    let (base, captured, handle) = spawn_http_server(vec![
        json!({"choices":[{"message":{"role":"assistant","tool_calls":[{"id":"fixture-load","type":"function","function":{"name":"load_skill","arguments":"{\"name\":\"alpha\"}"}}]},"finish_reason":"tool_calls"}]}),
        json!({"choices":[{"message":{"role":"assistant","content":"finished"},"finish_reason":"stop"}]}),
    ]);
    let credentials = Arc::new(MemoryStore::default());
    credentials.set("provider/fixture", "fixture").unwrap();
    wb.register_provider(
        "default",
        Arc::new(HttpProvider::new(
            ProviderKind::OpenAi,
            base,
            "fixture".into(),
            "provider/fixture".into(),
            credentials,
            ModelMeta::default(),
        )),
    );
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    assert_eq!(
        wb.run_instance("a0", "Load alpha.").unwrap(),
        TurnOutcome::Finished
    );
    handle.join().unwrap();
    let captured = captured.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let message = captured[1].1["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == "fixture-load")
        .unwrap();
    let output: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    assert_eq!(output["status"], "loaded");
    let audit = latest_load(&wb);
    let material = &audit["materialization"];
    assert_eq!(observation_count(&wb), 2);
    let attempt = audit["confirmed_requests"].as_array().unwrap();
    assert_eq!(attempt.len(), 1);
    let (root, state, source): (i64, String, String) = wb
        .db
        .conn()
        .query_row(
            "SELECT origin_root,request_state,json_extract(request_timing,'$.source') FROM usage
        WHERE project_id='p1' AND agent_id='a0' AND request_id=?1",
            [attempt[0].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(material["activation_root_turn_id"], root);
    assert_eq!(state, "succeeded");
    assert_eq!(source, "transport");
    assert!(!message["content"]
        .as_str()
        .unwrap()
        .contains("materialization_id"));
    // Re-open consumes the same durable observations without writing any.
    let database = wire_dir.path().join(".hexagon/state.db");
    wb.db
        .conn()
        .execute("VACUUM INTO ?1", [database.to_str().unwrap()])
        .unwrap();
    drop(wb);
    let reopened = Workbench::open_scoped(wire_dir.path(), "reopened", &[], None, false).unwrap();
    assert_eq!(latest_load(&reopened), audit);
    let snapshot = json!({"loads":rows,"wire_instructions":output["instructions"]});
    let expected: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/experience-load.json")).unwrap();
    assert_eq!(snapshot, expected);
}

#[test]
fn r05_unknown_empty_and_refused_loads() {
    let (dir, wb) = git_wb(&["worker"]);
    write_skill(
        dir.path(),
        "alpha",
        "---\nname: alpha\n---\nOrdinary fixture.",
    );
    let action = crate::actions::prepare(
        &wb.db,
        &wb.ctx_for("a0", None),
        "load_skill",
        &json!({"name":"alpha"}),
        None,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(wb.experience_load_audit(&action.id).unwrap()).unwrap()["state"],
        "unknown"
    );
    assert!(matches!(
        tool_call(&wb, "load_skill", json!({"name":"alpha"})).unwrap(),
        CallOutcome::Done(_)
    ));
    let audit = latest_load(&wb);
    assert_eq!(audit["state"], "observed");
    assert_eq!(audit["materialization"]["candidate_count"], 0);
    assert_eq!(audit["materialization"]["loaded_count"], 0);
    let before = observation_count(&wb);
    write_skill(
        dir.path(),
        "alpha",
        "---\nname: alpha\ndisable-model-invocation: true\n---\nPRIVATE",
    );
    assert!(tool_call(
        &wb,
        "load_skill",
        json!({"name":"alpha","owner_invoked":true})
    )
    .is_err());
    assert_eq!(observation_count(&wb), before);
}

/// R06 handoff: the path string exists in the repository and the agent
/// actually reads it. Its current run still has no delivered artifact path.
#[test]
fn r05_read_before_delivery_misses_reviewed_path_guidance() {
    use crate::provider::ContentBlock;
    let (dir, mut wb, seed, question) = single_experience_pending();
    wb.confirm_proposal(&question).unwrap();
    add_entry(
        &mut wb,
        &seed,
        "PREVENT_FIXTURE_ERROR",
        ExperienceConditions {
            paths: vec!["guide.txt".into()],
            ..Default::default()
        },
    );
    std::fs::write(dir.path().join("guide.txt"), "synthetic repository input").unwrap();
    wb.db.conn().execute("INSERT INTO stage_runs(id,project_id,stage_name,seq,state) VALUES('before-delivery','p1','build',0,'active')",[]).unwrap();
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_response(vec![("read", "fs_read", json!({"path":"guide.txt"}))]),
        tool_response(vec![("load", "load_skill", json!({"name":"alpha"}))]),
        text_response("done"),
    ]));
    wb.register_provider("default", provider.clone());
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    assert_eq!(
        wb.run_instance("a0", "Read guide.txt and load alpha before editing.")
            .unwrap(),
        TurnOutcome::Finished
    );
    let replies = provider.recorded();
    let result = |round: usize, id: &str| {
        replies[round]
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .find_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error: false,
                    ..
                } if tool_use_id == id => Some(content),
                _ => None,
            })
            .unwrap()
    };
    assert!(result(1, "read").contains("synthetic repository input"));
    let payload: Value = serde_json::from_str(result(2, "load")).unwrap();
    assert!(!payload["instructions"]
        .as_str()
        .unwrap()
        .contains("PREVENT_FIXTURE_ERROR"));
    let reasons: Vec<_> = crate::experience::entries(
        &wb.db,
        &wb.ctx_for("a0", Some("before-delivery".into())),
        "alpha",
    )
    .unwrap()
    .into_iter()
    .map(|v| v.match_reason)
    .collect();
    let miss = json!({"instructions":payload["instructions"],"reasons":reasons});
    let expected: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/experience-before-delivery.json"
    ))
    .unwrap();
    assert_eq!(miss, expected);
    let audit = latest_load(&wb);
    assert!(audit["materialization"]["activation_root_turn_id"].is_i64());
    assert_eq!(audit["materialization"]["delivered_path_count"], 0);
    assert_eq!(audit["candidates"][1]["match_reason"], "missing_paths");
    assert_eq!(audit["confirmed_requests"], json!([]));
}

#[test]
fn r05_restored_host_action_survives_call_id_collision_and_http_retry() {
    use crate::provider::{ChatRequest, ContentBlock, ModelProvider};

    let (_dir, mut wb, _, question) = single_experience_pending();
    wb.confirm_proposal(&question).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![
            tool_response(vec![(
                "original-call",
                "load_skill",
                json!({"name":"alpha"}),
            )]),
            text_response("done"),
        ])),
    );
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.run_instance("a0", "Load alpha.").unwrap();
    let original = latest_load(&wb);
    let material = &original["materialization"];
    let root = material["activation_root_turn_id"].as_i64().unwrap();
    let action = material["action_id"].as_str().unwrap();
    let envelope: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT request_id FROM tool_actions WHERE id=?1",
            [action],
            |r| r.get(0),
        )
        .unwrap();

    // Exercise the actual upgrade branch for old envelopes without native blocks.
    wb.db.conn().execute("DELETE FROM events WHERE kind='system' AND json_extract(payload,'$.kind')='activation_observation' AND json_extract(payload,'$.request_id')=?1",[envelope]).unwrap();
    let resume = wb.activation_resume("a0", None, Some(root)).unwrap();
    let request = ChatRequest {
        model_slot: "default".into(),
        messages: resume.history,
        tools: vec![],
        search_route: None,
    };
    assert!(request.messages.iter().flat_map(|m|&m.content).any(|b|matches!(b,
        ContentBlock::ToolResult {tool_use_id,load_action:Some(bound),..} if bound==action && tool_use_id==action)));
    let mut ctx = wb.ctx_for("a0", None);
    ctx.activation_root_turn_id = Some(root);
    ctx.trigger_turn_id = Some(root);
    let seq = json!([envelope, action]).to_string();
    wb.registry
        .call_with_seq(
            &wb.db,
            &ctx,
            "load_skill",
            json!({"name":"alpha"}),
            Some(&seq),
        )
        .unwrap();
    let other = latest_load(&wb);
    assert_ne!(other["materialization"]["action_id"], action);

    let success = json!({"choices":[{"message":{"role":"assistant","content":"done"},"finish_reason":"stop"}]});
    let (base, wire, server) = spawn_http_server(vec![
        json!({"choices":[{"message":{"tool_calls":[{"id":"bad","function":{"name":"echo","arguments":"{"}}]},"finish_reason":"tool_calls"}]}),
        success.clone(),
        success.clone(),
        success.clone(),
        success,
    ]);
    let credentials = Arc::new(MemoryStore::default());
    credentials.set("provider/retry", "fixture").unwrap();
    let provider = HttpProvider::new(
        ProviderKind::OpenAi,
        base,
        "test".into(),
        "provider/retry".into(),
        credentials,
        ModelMeta::default(),
    );
    let send = |ctx: &crate::tools::ToolContext, req: &ChatRequest, previous: Option<&str>| {
        let mut attempt = String::new();
        let outcome = crate::usage::request_with_id(
            &wb.db,
            ctx,
            "default",
            "turn",
            &provider,
            Some(req),
            previous,
            |id| {
                attempt = id.to_owned();
                provider.complete(req)
            },
        );
        (attempt, outcome)
    };
    let (first, bad_response) = send(&ctx, &request, None);
    assert!(bad_response.is_err());
    let (retry, response) = send(&ctx, &request, Some(&first));
    response.unwrap();
    assert_ne!(first, retry);

    // A checkpoint with no host marker cannot disambiguate these two actions.
    let stripped: ChatRequest =
        serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
    send(&ctx, &stripped, None).1.unwrap();
    let mut clipped = request.clone();
    for b in clipped.messages.iter_mut().flat_map(|m| &mut m.content) {
        if let ContentBlock::ToolResult { content, .. } = b {
            content.truncate(1);
        }
    }
    send(&ctx, &clipped, None).1.unwrap();
    ctx.activation_root_turn_id = Some(root + 1);
    send(&ctx, &request, None).1.unwrap();
    server.join().unwrap();
    let captures = wire.lock().unwrap();
    assert_eq!(captures.len(), 5);
    assert_eq!(captures[0].1, captures[1].1);
    assert_eq!(captures[1].1, captures[2].1);
    assert!(!captures[0].1.to_string().contains("load_action"));
    let read = serde_json::to_value(wb.experience_load_audit(action).unwrap()).unwrap();
    assert_eq!(read["confirmed_requests"], json!([first, retry]));
    assert_eq!(latest_load(&wb), other);
}

#[test]
fn r06_reviewed_repository_basis_loads_after_native_read_before_delivery() {
    use crate::experience::ExperiencePathBasis;
    let (dir, mut wb, seed, question) = single_experience_pending();
    wb.confirm_proposal(&question).unwrap();
    let old = ExperienceConditions {
        paths: vec!["guide.txt".into()],
        ..Default::default()
    };
    add_entry(&mut wb, &seed, "LEGACY_PATH_ONLY", old.clone());
    add_entry(
        &mut wb,
        &seed,
        "CHECK_BEFORE_EDIT",
        ExperienceConditions {
            path_basis: ExperiencePathBasis::RepositoryObserved,
            ..old
        },
    );
    let history = |wb: &Workbench| {
        wb.experience_entries("alpha")
            .unwrap()
            .into_iter()
            .find(|v| v.entry.conditions.path_basis == ExperiencePathBasis::RepositoryObserved)
            .unwrap()
            .last_repository_load
    };
    assert!(history(&wb).is_none());
    std::fs::write(dir.path().join("guide.txt"), "synthetic guide").unwrap();
    std::fs::write(dir.path().join("other.txt"), "uncovered synthetic work").unwrap();
    wb.db.conn().execute("INSERT INTO stage_runs(id,project_id,stage_name,seq,state) VALUES('before-delivery','p1','build',0,'active')",[]).unwrap();

    let tool = |id: &str, name: &str, args: Value| json!({"choices":[{"message":{"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]});
    let (base, captured, server) = spawn_http_server(vec![
        tool("initial", "load_skill", json!({"name":"alpha"})),
        tool("read", "fs_read", json!({"path":"guide.txt"})),
        tool("selected", "load_skill", json!({"name":"alpha"})),
        tool("another", "fs_read", json!({"path":"other.txt"})),
        tool("mismatch", "load_skill", json!({"name":"alpha"})),
        json!({"choices":[{"message":{"role":"assistant","content":"finished"},"finish_reason":"stop"}]}),
    ]);
    let credentials = Arc::new(MemoryStore::default());
    credentials.set("provider/fixture", "fixture").unwrap();
    wb.register_provider(
        "default",
        Arc::new(HttpProvider::new(
            ProviderKind::OpenAi,
            base,
            "fixture".into(),
            "provider/fixture".into(),
            credentials,
            ModelMeta::default(),
        )),
    );
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    assert_eq!(
        wb.run_instance("a0", "Read guide.txt before editing.")
            .unwrap(),
        TurnOutcome::Finished
    );
    server.join().unwrap();
    let last = history(&wb).unwrap();
    assert_eq!(last.agent_id, "a0");
    assert_eq!(last.match_reason, "path_mismatch");
    assert!(last.root_turn_id > 0);
    let calls = captured.lock().unwrap();
    for (round, id, reason, count) in [
        (1, "initial", "missing_paths", 0),
        (3, "selected", "matched", 1),
        (5, "mismatch", "path_mismatch", 2),
    ] {
        let message = calls[round].1["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["tool_call_id"] == id)
            .unwrap();
        let result: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
        let instructions = result["instructions"].as_str().unwrap();
        assert!(!instructions.contains("LEGACY_PATH_ONLY"));
        assert_eq!(
            instructions.contains("CHECK_BEFORE_EDIT"),
            reason == "matched",
            "{id}: {result}"
        );
        assert_eq!(
            result["experience_path_feedback"].is_string(),
            reason != "matched"
        );
        let action: String = wb
            .db
            .conn()
            .query_row(
                "SELECT id FROM tool_actions WHERE tool_call_id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        let audit = serde_json::to_value(wb.experience_load_audit(&action).unwrap()).unwrap();
        let candidates = audit["candidates"].as_array().unwrap();
        assert!(candidates
            .iter()
            .any(|c| c["path_basis"] == "repository_observed" && c["match_reason"] == reason));
        assert!(candidates
            .iter()
            .any(|c| c["path_basis"] == "delivered_artifacts"
                && c["match_reason"] == "missing_paths"));
        assert_eq!(audit["materialization"]["delivered_path_count"], 0);
        assert_eq!(audit["materialization"]["observed_path_count"], count);
        assert!(!audit["confirmed_requests"].as_array().unwrap().is_empty());
        assert!(!audit.to_string().contains("synthetic guide"));
    }
}

#[test]
fn r06_repairs_require_fresh_reads_and_scoped_intact_evidence() {
    use crate::tools::effects::repository_read_paths;
    use crate::trace::EventKind;
    let (dir, wb) = git_wb(&["worker", "other"]);
    for file in ["inside", "outside"] {
        std::fs::write(dir.path().join(file), "synthetic A").unwrap();
    }
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let event = |kind, payload| {
        wb.db
            .append_event("p1", kind, payload, Some("a0"), None)
            .unwrap()
    };
    let root = event(
        EventKind::TurnStarted,
        json!({"subagent":false,"activation_root_turn_id":null,"instruction":"synthetic"}),
    );
    let mut ctx = wb.ctx_for("a0", None);
    ctx.activation_root_turn_id = Some(root);
    ctx.trigger_turn_id = Some(root);
    let envelope = event(
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root,"activation_root_turn_id":root,"subagent":false,"padding":"x".repeat(70_000)}),
    );
    let call = |tool, id, args| {
        wb.registry
            .call_with_seq(
                &wb.db,
                &ctx,
                tool,
                args,
                Some(&json!([envelope, id]).to_string()),
            )
            .unwrap()
    };
    let paths = || repository_read_paths(&wb.db, &ctx);
    assert_eq!(paths(), Some(vec![]));
    call("fs_read", "a", json!({"path":"inside"}));
    assert_eq!(paths(), Some(vec!["inside".into()]));
    let observed = paths();
    assert!(wb
        .registry
        .call_with_seq(
            &wb.db,
            &ctx,
            "fs_read",
            json!({"path":"missing"}),
            Some(&json!([envelope, "missing"]).to_string())
        )
        .is_err());
    assert_eq!(paths(), observed);
    let first =
        crate::actions::id_for_seq(&wb.db, &ctx, &json!([envelope, "a"]).to_string()).unwrap();
    wb.db
        .conn()
        .execute_batch("SAVEPOINT absent_scope")
        .unwrap();
    wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.native_effect.effect.scope') WHERE kind='tool_result' AND action_id=?1", [&first]).unwrap();
    assert_eq!(paths(), None);
    wb.db
        .conn()
        .execute_batch("ROLLBACK TO absent_scope; RELEASE absent_scope")
        .unwrap();
    wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.native_effect.effect.revision') WHERE kind='tool_result' AND action_id=?1", [&first]).unwrap();
    assert_eq!(paths(), None);
    call("fs_read", "current", json!({"path":"inside"}));
    assert_eq!(paths(), observed);
    // A message/search hit or a plugin's output claiming a file read is not a native read action.
    event(
        EventKind::ToolResult,
        json!({"tool":"mcp:fixture:read","ok":true,"native_effect":{"kind":"file_read","path":"outside"}}),
    );
    call("fs_grep", "find", json!({"query":"synthetic","path":"."}));
    assert_eq!(paths(), observed);
    let child_turn = event(
        EventKind::TurnStarted,
        json!({"subagent":true,"activation_root_turn_id":root,"instruction":"x".repeat(70_000)}),
    );
    let child_request = event(
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":child_turn,"activation_root_turn_id":root,"subagent":true}),
    );
    let mut child = ctx.clone();
    child.trigger_turn_id = Some(child_turn);
    child.subagent = Some(crate::subagent::Scope {
        approval_mode: Default::default(),
        permission_rules: Default::default(),
        halt: Default::default(),
        answer: Default::default(),
        mcp: Default::default(),
        reads: Default::default(),
    });
    let read = wb
        .registry
        .call_with_seq(
            &wb.db,
            &child,
            "fs_read",
            json!({"path":"outside"}),
            Some(&json!([child_request, "child-read"]).to_string()),
        )
        .unwrap();
    assert!(matches!(read, CallOutcome::Done(_)));
    assert_eq!(repository_read_paths(&wb.db, &child), None);
    assert_eq!(paths(), observed);
    orchestra::write_agent_status(&wb.db, "p1", "a0", true).unwrap();
    assert_eq!(paths(), None);
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let ordinary =
        crate::actions::id_for_seq(&wb.db, &ctx, &json!([envelope, "current"]).to_string())
            .unwrap();
    let child_action = crate::actions::id_for_seq(
        &wb.db,
        &child,
        &json!([child_request, "child-read"]).to_string(),
    )
    .unwrap();
    for (action, wrong_turn) in [(&ordinary, child_turn), (&child_action, root)] {
        wb.db.conn().execute_batch("SAVEPOINT wrong_turn").unwrap();
        wb.db
            .conn()
            .execute(
                "UPDATE events SET turn_id=?1 WHERE kind='tool_result' AND action_id=?2",
                rusqlite::params![wrong_turn, action],
            )
            .unwrap();
        assert_eq!(paths(), None);
        wb.db
            .conn()
            .execute_batch("ROLLBACK TO wrong_turn; RELEASE wrong_turn")
            .unwrap();
    }
    let mut peer = ctx.clone();
    peer.agent_id = "a1".into();
    assert_eq!(repository_read_paths(&wb.db, &peer), None);
    let mut other = ctx.clone();
    other.project_id = "another-project".into();
    assert_eq!(repository_read_paths(&wb.db, &other), None);
    // A completed intervening content revision cannot revive the old read when A returns.
    std::fs::write(dir.path().join("inside"), "synthetic B").unwrap();
    assert_eq!(paths(), None);
    std::fs::write(dir.path().join("inside"), "synthetic A").unwrap();
    assert_eq!(paths(), None);
    call("fs_read", "fresh", json!({"path":"inside"}));
    assert_eq!(paths(), observed);
    call("fs_read", "second", json!({"path":"outside"}));
    assert_eq!(paths(), Some(vec!["inside".into(), "outside".into()]));
    let second =
        crate::actions::id_for_seq(&wb.db, &ctx, &json!([envelope, "second"]).to_string()).unwrap();
    // The second path is deliberately uncovered. Losing its receipt must never
    // leave only the first path and thereby grant a match.
    let corrupt=[
        "UPDATE events SET payload=json_set(payload,'$.native_effect.output_digest','wrong') WHERE kind='tool_result' AND action_id=?1",
        "UPDATE events SET payload=json_set(payload,'$.native_effect.root','/unrelated') WHERE kind='tool_result' AND action_id=?1",
        "UPDATE events SET payload=json_set(payload,'$.native_effect.action_id','unknown') WHERE kind='tool_result' AND action_id=?1",
        "UPDATE events SET payload=json_set(payload,'$.native_effect.input_digest','wrong') WHERE kind='tool_result' AND action_id=?1",
        "UPDATE events SET payload=json_set(payload,'$.native_effect.tool','mcp:fixture:read') WHERE kind='tool_result' AND action_id=?1",
        "UPDATE events SET payload=json_set(payload,'$.native_effect.effect.kind','file_write') WHERE kind='tool_result' AND action_id=?1",
        "DELETE FROM events WHERE kind='tool_result' AND action_id=?1",
        "UPDATE tool_actions SET state='unknown' WHERE id=?1",
        "UPDATE tool_actions SET state='failed' WHERE id=?1",
        "UPDATE tool_actions SET request_id=NULL WHERE id=?1",
        "DELETE FROM tool_actions WHERE id=?1",
    ];
    for sql in corrupt {
        wb.db.conn().execute_batch("SAVEPOINT damaged").unwrap();
        assert_eq!(wb.db.conn().execute(sql, [&second]).unwrap(), 1);
        assert_eq!(paths(), None, "{sql}");
        wb.db
            .conn()
            .execute_batch("ROLLBACK TO damaged; RELEASE damaged")
            .unwrap();
    }
    wb.db.conn().execute("INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES ('deny-r06','p1','fs_read','outside','deny','project')",[]).unwrap();
    assert_eq!(paths(), None);
    wb.db
        .conn()
        .execute("DELETE FROM permission_rules WHERE id='deny-r06'", [])
        .unwrap();
    #[cfg(unix)]
    {
        let path = dir.path().join("outside");
        std::fs::rename(&path, dir.path().join("renamed")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("inside"), &path).unwrap();
        assert_eq!(paths(), None);
    }
    event(
        EventKind::TurnStarted,
        json!({"subagent":false,"instruction":"another activation"}),
    );
    assert_eq!(paths(), None);
}

#[test]
fn r06_each_load_rechecks_limits_and_revocation_after_read() {
    use crate::experience::ExperiencePathBasis;
    let (dir, mut wb, seed, question) = single_experience_pending();
    wb.confirm_proposal(&question).unwrap();
    add_entry(
        &mut wb,
        &seed,
        "OBSERVED_REVIEWED_BODY",
        ExperienceConditions {
            paths: vec!["guide".into()],
            path_basis: ExperiencePathBasis::RepositoryObserved,
            ..Default::default()
        },
    );
    let entry = wb
        .experience_entries("alpha")
        .unwrap()
        .into_iter()
        .find(|view| view.entry.conditions.path_basis == ExperiencePathBasis::RepositoryObserved)
        .unwrap()
        .entry;
    std::fs::write(dir.path().join("guide"), "synthetic").unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let root = wb
        .db
        .append_event(
            "p1",
            crate::trace::EventKind::TurnStarted,
            json!({"subagent":false}),
            Some("a0"),
            None,
        )
        .unwrap();
    let envelope = wb.db.append_event("p1", crate::trace::EventKind::System,
        json!({"kind":"request_envelope","turn_id":root,"activation_root_turn_id":root,"subagent":false}), Some("a0"), None).unwrap();
    let mut ctx = wb.ctx_for("a0", None);
    ctx.activation_root_turn_id = Some(root);
    ctx.trigger_turn_id = Some(root);
    let read = wb
        .registry
        .call_with_seq(
            &wb.db,
            &ctx,
            "fs_read",
            json!({"path":"guide"}),
            Some(&json!([envelope, "guide"]).to_string()),
        )
        .unwrap();
    assert!(matches!(read, CallOutcome::Done(_)));
    let load = |wb: &Workbench, label: &str, state: &str, reason: &str| {
        let CallOutcome::Done(result) = wb
            .registry
            .call_with_seq(
                &wb.db,
                &ctx,
                "load_skill",
                json!({"name":"alpha"}),
                Some(&json!([envelope, label]).to_string()),
            )
            .unwrap()
        else {
            panic!("load refused")
        };
        assert_eq!(
            result["instructions"]
                .as_str()
                .unwrap()
                .contains("OBSERVED_REVIEWED_BODY"),
            reason == "matched"
        );
        let audit = latest_load(wb);
        assert!(audit["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["entry_id"] == entry.entry_id
                && c["state"] == state
                && c["match_reason"] == reason));
    };
    load(&wb, "eligible", "active", "matched");
    wb.set_experience_limits(&ExperienceLimits {
        entry_chars: 1,
        load_count: 10,
        load_chars: 3000,
    })
    .unwrap();
    load(&wb, "limited", "active", "entry_limit");
    wb.set_experience_limits(&ExperienceLimits::default())
        .unwrap();
    load(&wb, "restored", "active", "matched");
    wb.revoke_experience(&ExperienceRevocation {
        project_root: wb.project_skill_document("alpha").unwrap().project_root,
        skill: "alpha".into(),
        entry_id: entry.entry_id.clone(),
        expected_revision: entry.revision,
        reason: "fixture review withdrawn".into(),
    })
    .unwrap();
    load(&wb, "withdrawn", "revoked", "inactive");
}

#[cfg(unix)]
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[test]
    fn r06_repository_evidence_is_bound_to_project_root_and_unaliased_path(name in "foreign-[a-z]{1,8}") {
        use crate::tools::effects::repository_read_paths;
        use crate::trace::EventKind;

        let (dir, wb) = git_wb(&["worker"]);
        let file = dir.path().join("guide");
        let other = dir.path().join(&name);
        std::fs::create_dir(&other).unwrap();
        std::fs::write(&file, "synthetic").unwrap();
        std::fs::write(other.join("guide"), "synthetic").unwrap();
        std::os::unix::fs::symlink(&file, other.join("alias")).unwrap();
        orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
        let root = wb
            .db
            .append_event(
                "p1",
                EventKind::TurnStarted,
                json!({"subagent":false}),
                Some("a0"),
                None,
            )
            .unwrap();
        let envelope = wb.db.append_event("p1", EventKind::System,
                json!({"kind":"request_envelope", "turn_id":root, "activation_root_turn_id":root, "subagent":false}),
                Some("a0"), None).unwrap();
        let mut ctx = wb.ctx_for("a0", None);
        ctx.activation_root_turn_id = Some(root);
        ctx.trigger_turn_id = Some(root);
        let read = |id: &str, path: &str| {
            wb.registry
                .call_with_seq(
                    &wb.db,
                    &ctx,
                    "fs_read",
                    json!({"path":path}),
                    Some(&json!([envelope, id]).to_string()),
                )
                .unwrap()
        };
        read("ordinary", "guide");
        proptest::prop_assert_eq!(
            repository_read_paths(&wb.db, &ctx),
            Some(vec!["guide".to_owned()])
        );
        let mut foreign = ctx.clone();
        foreign.project_id = name.clone();
        proptest::prop_assert!(repository_read_paths(&wb.db, &foreign).is_none());
        foreign.project_id = ctx.project_id.clone();
        foreign.repo_root = other;
        proptest::prop_assert!(repository_read_paths(&wb.db, &foreign).is_none());
        read("alias", &format!("{name}/alias"));
        proptest::prop_assert!(repository_read_paths(&wb.db, &ctx).is_none());
    }
}

#[test]
fn r06_spilled_results_keep_bound_evidence_and_recheck_both_path_spellings() {
    use crate::tools::effects::repository_read_paths;
    use crate::trace::EventKind;
    let (dir, wb) = git_wb(&["worker"]);
    let file = dir.path().join("wide");
    let contents = "synthetic-file-body-only\n".repeat(4500);
    std::fs::write(&file, contents).unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let event = |kind, payload| {
        wb.db
            .append_event("p1", kind, payload, Some("a0"), None)
            .unwrap()
    };
    let root = event(
        EventKind::TurnStarted,
        json!({"subagent":false,"activation_root_turn_id":null}),
    );
    let envelope = event(
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root,"subagent":false}),
    );
    let mut ctx = wb.ctx_for("a0", None);
    ctx.trigger_turn_id = Some(root);
    ctx.activation_root_turn_id = Some(root);
    let read = |call: &str, input: Value| {
        let seq = json!([envelope, call]).to_string();
        let out = wb
            .registry
            .call_with_seq(&wb.db, &ctx, "fs_read", input, Some(&seq))
            .unwrap();
        assert!(matches!(out, CallOutcome::Done(_)));
        crate::actions::id_for_seq(&wb.db, &ctx, &seq).unwrap()
    };
    let paths = || repository_read_paths(&wb.db, &ctx);
    let first = read("large", json!({"path":"./wide"}));
    let raw: String = wb
        .db
        .conn()
        .query_row(
            "SELECT payload FROM events WHERE kind='tool_result' AND action_id=?1",
            [&first],
            |r| r.get(0),
        )
        .unwrap();
    let pointer: Value = serde_json::from_str(&raw).unwrap();
    assert!(pointer["spilled"].is_string());
    assert!(raw.len() < 4096 && !raw.contains("synthetic-file-body-only"));
    // A large result remains usable without reading any mutable project spill.
    std::fs::remove_file(pointer["spilled"].as_str().unwrap()).unwrap();
    let expected = Some(vec!["wide".into()]);
    assert_eq!(paths(), expected);
    read("slice", json!({"path":"wide","limit":1}));
    assert_eq!(paths(), expected);
    let absolute = file.canonicalize().unwrap();
    for spelling in ["wide", absolute.to_str().unwrap()] {
        wb.db.conn().execute("INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES('r06-deny','p1','fs_read',?1,'deny','project')", [spelling]).unwrap();
        assert_eq!(paths(), None);
        wb.db
            .conn()
            .execute("DELETE FROM permission_rules WHERE id='r06-deny'", [])
            .unwrap();
    }
    read("absolute", json!({"path":absolute,"limit":1}));
    assert_eq!(paths(), expected);
    for sql in [
        "DELETE FROM tool_actions WHERE id=?1",
        "UPDATE tool_actions SET state='failed' WHERE id=?1",
    ] {
        wb.db.conn().execute_batch("SAVEPOINT lost_read").unwrap();
        wb.db.conn().execute(sql, [&first]).unwrap();
        assert_eq!(paths(), None);
        wb.db
            .conn()
            .execute_batch("ROLLBACK TO lost_read; RELEASE lost_read")
            .unwrap();
    }
    let resumed = event(
        EventKind::TurnStarted,
        json!({"subagent":false,"activation_root_turn_id":root,
        "resume_from_turn_id":root,"instruction":"x".repeat(70_000)}),
    );
    assert_eq!(paths(), None);
    let mut next = ctx.clone();
    next.trigger_turn_id = Some(resumed);
    assert_eq!(repository_read_paths(&wb.db, &next), expected);
}
