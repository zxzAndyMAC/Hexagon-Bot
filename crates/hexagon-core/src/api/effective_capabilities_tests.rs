use super::*;
use crate::{delegation, permissions, provider_config, roles, skills};
use proptest::prelude::*;
use serde_json::json;
use std::fs;

fn isolated_root() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".hexagon")).unwrap();
    // Prevent reads from the user's global skill library during this fixture.
    fs::write(dir.path().join(".hexagon/evaluation-worker"), "fixture").unwrap();
    dir
}

#[test]
fn capabilities_compare_saved_and_running_without_invoking_anything() {
    let dir = isolated_root();
    let root = dir.path();
    let manifest = root.join(".hexagon/mcp.json");
    let peer = root.join("fake.cjs");
    fs::write(&peer, crate::mcp::TEST_PEER).unwrap();
    let initial =
        json!([{"name":"docs","command":"node","args":[peer],"env":{"DEMO":"ENV_SENTINEL"}}]);
    fs::write(&manifest, initial.to_string()).unwrap();
    let mut wb = Workbench::for_test(root, &["前端", "后端"], None).unwrap();
    let reader = wb.capability_reader();
    let original = reader.read(&wb.db, "a0").unwrap();
    assert_eq!(original.running_services[0].status, "up");
    assert_eq!(
        original.running_services[0].version,
        original.saved_services[0].version
    );
    assert!(original.tools.iter().any(|n| n == "mcp:docs:echo"));
    assert!(original.grants.is_empty() && original.delegated.is_empty());
    let ctx = wb.ctx_for("a0", None);
    let tool = wb.registry.get("mcp:docs:echo").unwrap();
    assert!(matches!(
        permissions::evaluate(&wb.db, &ctx, tool.as_ref(), tool.name(), &json!({})).unwrap(),
        permissions::Decision::Deny { layer: "grant", .. }
    ));
    let mut changes = initial;
    changes[0]["env"]["DEMO"] = json!("NEW_ENV_SENTINEL");
    changes.as_array_mut().unwrap().push(json!({"name":"archive","url":"https://fixture.invalid/URL_SENTINEL","headers":{"Authorization":"HEADER_SENTINEL"}}));
    fs::write(&manifest, changes.to_string()).unwrap();
    let skill_dir = root.join(".hexagon/skills/review-notes");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: review-notes\ndescription: review notes\n---\nBODY_SENTINEL",
    )
    .unwrap();
    let manual_dir = root.join(".hexagon/skills/manual");
    fs::create_dir_all(&manual_dir).unwrap();
    fs::write(
        manual_dir.join("SKILL.md"),
        "---\nname: manual\ndisable-model-invocation: true\n---\nBODY_SENTINEL",
    )
    .unwrap();
    let doc = provider_config::ProviderDoc {
        providers: vec![provider_config::ProviderDef {
            id: "fixture".into(),
            name: "fixture".into(),
            kind: crate::provider::ProviderKind::OpenAi,
            base_url: "https://fixture.invalid".into(),
            enabled: true,
            models: vec![],
        }],
        slots: HashMap::from([(
            "default".into(),
            provider_config::SlotBinding {
                provider_id: "fixture".into(),
                model: "fixture-model".into(),
            },
        )]),
        ..Default::default()
    };
    let _saved = provider_config::fixture_document(doc);
    wb.reload_providers();
    wb.db
        .conn()
        .execute("UPDATE agents SET model_slot='review' WHERE id='a0'", [])
        .unwrap();
    let writes = wb.db.conn().total_changes();
    let facts = reader.read(&wb.db, "a0").unwrap();
    assert_eq!(wb.db.conn().total_changes(), writes);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), changes.to_string());
    assert!(facts.model.fallback);
    let physical = wb.turn_provider("a0").unwrap().1.route_identity().unwrap();
    let model = facts.model.running.as_ref().unwrap();
    assert_eq!(model.model.as_deref(), Some(physical.model.as_str()));
    assert_eq!(model.credential, "missing");
    assert_eq!(facts.saved_services.len(), 2);
    assert_eq!(facts.running_services.len(), 1);
    assert_ne!(facts.saved_services[0].version, model.slot);
    assert_ne!(
        facts.running_services[0].version,
        facts.saved_services[0].version
    );
    assert_eq!(facts.saved_services[1].transport, "remote");
    assert!(!facts.saved_services[1].spawnable);
    let skill = facts
        .skills
        .iter()
        .find(|s| s.name == "review-notes")
        .unwrap();
    assert!(!skill.preferred && !skill.manual_only && !skill.muted);
    assert_eq!(skill.sources.len(), 1);
    assert_eq!(skill.sources[0].scope, "project");
    assert_eq!(skill.sources[0].directory.as_deref(), Some("review-notes"));
    let loader = skills::SkillLoader::new(skills::skill_dirs(root));
    assert!(loader
        .search("review-notes", &Default::default(), &Default::default())
        .iter()
        .any(|s| s.name == "review-notes"));
    assert!(facts
        .skills
        .iter()
        .any(|s| s.name == "manual" && s.manual_only));
    assert!(!loader
        .search("manual", &Default::default(), &Default::default())
        .iter()
        .any(|s| s.name == "manual"));
    assert!(loader
        .search(
            "manual",
            &Default::default(),
            &HashSet::from(["manual".into()])
        )
        .iter()
        .any(|s| s.name == "manual"));
    let wire = serde_json::to_string(&facts).unwrap();
    for private in [
        "SENTINEL",
        "Authorization",
        "DEMO",
        "input_schema",
        "instructions",
        "fake.cjs",
    ] {
        assert!(!wire.contains(private), "{private}");
    }

    roles::set_grants(&wb.db, "a1", "mcp", &["docs".into()]).unwrap();
    delegation::enable(&wb.db, "p1").unwrap();
    let delegated = reader.read(&wb.db, "a0").unwrap();
    assert!(delegated.grants.is_empty());
    assert!(delegated
        .delegated
        .iter()
        .any(|g| g.kind == "mcp" && g.name == "docs"));
    assert!(!delegated.delegated.iter().any(|g| g.name == "archive"));
    delegation::set_paused(&wb.db, "p1", true).unwrap();
    assert!(reader.read(&wb.db, "a0").unwrap().delegated.is_empty());
    assert_eq!(reader.read(&wb.db, "a1").unwrap().grants[0].name, "docs");
    fs::write(&manifest, "{invalid").unwrap();
    assert_eq!(
        reader
            .read(&wb.db, "a0")
            .unwrap()
            .unreadable_service_sources,
        ["project"]
    );
    let other = isolated_root();
    let other_wb = Workbench::for_test(other.path(), &["前端"], None).unwrap();
    assert!(reader.read(&other_wb.db, "a0").is_err());
    assert!(reader.read(&wb.db, "missing").is_err());
}

#[test]
fn capabilities_keep_exact_decision_slot_and_current_skill_flags() {
    let dir = isolated_root();
    let mut wb = Workbench::for_test(dir.path(), &[crate::pm_route::PM_ROLE], None).unwrap();
    wb.register_provider(
        "default",
        Arc::new(crate::provider::ScriptedProvider::new(vec![])),
    );
    wb.set_decision_slot(crate::pm_route::PM_ROLE, Some("decision"))
        .unwrap();
    let reader = wb.capability_reader();
    let skill_dir = dir.path().join(".hexagon/skills/workflow");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: workflow\ndisable-model-invocation: true\n---\nfixture",
    )
    .unwrap();
    let mut mutes = skills::SkillMutes::load(dir.path());
    mutes.set("*", "workflow", false).unwrap();
    let facts = reader.read(&wb.db, "a0").unwrap();
    let decision = facts.decision.unwrap();
    assert_eq!(decision.requested, "decision");
    assert!(decision.running.is_none() && !decision.fallback && !facts.decision_uses_chat);
    assert_eq!(facts.model.running.unwrap().source, "explicit");
    let skill = facts.skills.iter().find(|s| s.name == "workflow").unwrap();
    assert!(skill.muted && skill.manual_only);
    let actual = skills::SkillLoader::new(skills::skill_dirs(dir.path()));
    let manual = HashSet::from(["workflow".to_owned()]);
    assert!(actual
        .search(
            "workflow",
            &skills::effective_muted(dir.path(), "a0"),
            &manual
        )
        .iter()
        .all(|s| s.name != "workflow"));
}

#[test]
fn capabilities_reject_reopened_database_and_broken_delegation() {
    let dir = isolated_root();
    let wb = Workbench::for_test(dir.path(), &["前端"], None).unwrap();
    let same_root = Workbench::for_test(dir.path(), &["前端"], None).unwrap();
    let reader = wb.capability_reader();
    assert!(reader.read(&same_root.db, "a0").is_err());
    wb.db
        .conn()
        .execute("DROP TABLE project_delegations", [])
        .unwrap();
    assert!(reader.read(&wb.db, "a0").is_err());
    assert!(delegation::current(&wb.db, "p1").is_none());
}

#[test]
fn capabilities_report_sorted_skill_aliases_without_appending_diagnostics() {
    let dir = isolated_root();
    let wb = Workbench::for_test(dir.path(), &["前端"], None).unwrap();
    let reader = wb.capability_reader();
    for (folder, text) in [
        ("01", "---\nname: shared\n---\nfirst"),
        (
            "02",
            "---\nname: shared\ndisable-model-invocation: true\n---\nsecond",
        ),
        ("broken", "---\nname: broken"),
    ] {
        let path = dir.path().join(".hexagon/skills").join(folder);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("SKILL.md"), text).unwrap();
    }
    let _guard = crate::diag::TEST_LEVEL_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous = log::max_level();
    log::set_max_level(log::LevelFilter::Debug);
    let scope = crate::diag::Scope::new(dir.path().to_string_lossy(), 11);
    let recorded = || {
        crate::diag::read_diagnostic_for_identity("p1", &scope.project_root, 11, None)
            .unwrap()
            .records
            .len()
    };
    let before = recorded();
    let facts = crate::diag::with_scope(scope.clone(), || reader.read(&wb.db, "a0")).unwrap();
    let after = recorded();
    let actual = crate::diag::with_scope(scope.clone(), || {
        skills::SkillLoader::new(skills::skill_dirs(dir.path()))
    });
    let runtime_records = recorded();
    log::set_max_level(previous);
    assert_eq!(before, after);
    assert!(runtime_records > after);
    let row = facts.skills.iter().find(|s| s.name == "shared").unwrap();
    assert_eq!(
        row.sources
            .iter()
            .map(|s| s.directory.as_deref())
            .collect::<Vec<_>>(),
        [Some("01"), Some("02")]
    );
    assert_eq!(row.version, actual.get("shared").unwrap().source_digest);
    assert!(row.manual_only);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn capability_health_never_grants_or_widens_scope(granted in any::<bool>(), active in any::<bool>(), paused in any::<bool>(), remote in any::<bool>(), disabled in any::<bool>()) {
        let dir=isolated_root();
        let manifest=dir.path().join(".hexagon/mcp.json");
        fs::write(&manifest,r#"[{"name":"svc","command":"/no-such-hexagon-i07-fixture"}]"#).unwrap();
        let wb=Workbench::for_test(dir.path(),&["前端","后端"],None).unwrap();
        // A saved edit changes delegation eligibility independently of the running observation.
        let spec=json!([{"name":"svc","command":"fixture","url":remote.then_some("https://example.invalid"),"disabled":disabled}]);
        fs::write(dir.path().join(".hexagon/mcp.json"),spec.to_string()).unwrap();
        roles::set_grants(&wb.db,if granted {"a0"} else {"a1"},"mcp",&["svc".into()]).unwrap();
        if active {delegation::enable(&wb.db,"p1").unwrap();delegation::set_paused(&wb.db,"p1",paused).unwrap();}
        let reader=wb.capability_reader();
        for health in ["up","down","unknown"] {
        wb.mcp_host.as_ref().unwrap().publish_fixture_health("svc",health);
        let facts=reader.read(&wb.db,"a0").unwrap();
        prop_assert_eq!(facts.running_services[0].status.as_str(),health);
        prop_assert_eq!(facts.grants.iter().any(|g|g.name=="svc"), granted);
        let direct=crate::grants::managed_direct_use(&wb.db,"p1",dir.path(),"a0","mcp","svc");
        prop_assert_eq!(facts.delegated.iter().any(|g|g.name=="svc"),direct);
        prop_assert_eq!(direct, active && !paused && !remote && !disabled);
        prop_assert!(!facts.tools.iter().any(|n|n.starts_with("mcp:svc:")));
        }
    }
}
