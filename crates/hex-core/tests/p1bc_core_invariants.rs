#![forbid(unsafe_code)]

use hex_core::{
    DeterministicIdGen, SecretRedactor, SessionId, WorkspaceScopeId, ask_wizard::*, cli_interop::*,
    connection_supervisor::*, group_tasks::*, mcp_oauth_policy::*, sha256, user_hooks::*,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed(seed: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

#[test]
fn pkce_rfc7636_and_exact_resource_binding() {
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    assert_eq!(
        pkce_s256(verifier).as_deref(),
        Some("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
    );
    for n in [42, 43, 128, 129] {
        assert_eq!(pkce_s256(&"~".repeat(n)).is_some(), (43..=128).contains(&n));
    }
    assert!(pkce_s256(&format!("{verifier}=")).is_none());
    let resource = "https://mcp.example.com/tenant/A";
    assert_eq!(
        canonical_resource("https://MCP.EXAMPLE.COM:443/tenant/A").as_deref(),
        Some(resource)
    );
    for bad in [
        "http://mcp.test",
        "https://",
        "https://u@host",
        "https://host:0",
        "https://host:65536",
        "https://host/a/../b",
        "https://host/%2e%2e",
        "https://host?access_token=x",
        "https://host/#f",
        "https://host\\evil",
        "https://host\nx",
    ] {
        assert!(canonical_resource(bad).is_none(), "{bad:?}");
    }
    let token = "x.y~+/==";
    assert!(bearer_header(resource, resource, token).is_some());
    for other in [
        "https://evil.test",
        "https://mcp.example.com/tenant/a",
        "https://mcp.example.com/tenant/A/",
        "https://mcp.example.com/tenant/A?access_token=x",
    ] {
        assert!(bearer_header(resource, other, token).is_none());
    }
    for bad in ["", "=", "a=b", "a b", "a\r\nfoo"] {
        assert!(bearer_header(resource, resource, bad).is_none());
    }
}

#[test]
fn challenge_parsing_and_incremental_authorization() -> Result<(), &'static str> {
    let header = r#"bEaReR realm="one,two", resource_metadata="https://rs.test/meta", scope="w r w", error="insufficient_scope""#;
    let challenge = parse_bearer_challenge(header).ok_or("challenge")?;
    assert_eq!(
        challenge.resource_metadata.as_deref(),
        Some("https://rs.test/meta")
    );
    for status in [401, 403] {
        assert_eq!(challenge.step_up(status, "r a").as_deref(), Some("a r w"));
    }
    assert!(challenge.step_up(200, "r").is_none());
    let partial = parse_bearer_challenge("Bearer scope=write").ok_or("scope")?;
    assert_eq!(partial.step_up(403, "read").as_deref(), Some("read write"));
    assert!(partial.step_up(401, "read").is_none());
    let invalid =
        parse_bearer_challenge("Bearer error=invalid_token, scope=read").ok_or("error")?;
    assert!(invalid.step_up(403, "write").is_none());
    for bad in [
        "Basic scope=r",
        "Bearer scope=x, Scope=y",
        "Bearer resource_metadata=\"http://bad\"",
        "Bearer scope=\"x",
        "Bearer scope=\"a\tb\"",
        "Bearer scope=\"a\\\"b\"",
        "Bearer scope=r\r\nX: y",
        "Bearer scope=one, Basic realm=two",
    ] {
        assert!(parse_bearer_challenge(bad).is_none(), "{bad:?}");
    }
    Ok(())
}

#[test]
fn discovery_registration_and_callback_are_bound_to_the_selected_issuer() {
    let rs = "https://rs.test/mcp";
    let issuer = "https://as.test/org";
    let doc = "https://client.test/client.json";
    let mut metadata = AuthorizationServerMetadata {
        issuer,
        authorization_endpoint: "https://as.test/authorize",
        token_endpoint: "https://as.test/token",
        registration_endpoint: Some("https://as.test/register"),
        code_challenge_methods_supported: &["S256"],
        client_id_metadata_document_supported: true,
        authorization_response_iss_parameter_supported: true,
    };
    assert_eq!(
        authorization_server_metadata_url(issuer).as_deref(),
        Some("https://as.test/.well-known/oauth-authorization-server/org")
    );
    assert_eq!(
        protected_resource_metadata_url(rs).as_deref(),
        Some("https://rs.test/.well-known/oauth-protected-resource/mcp")
    );
    assert!(metadata.validate(rs, rs, &[issuer], issuer));
    assert!(!metadata.validate(rs, "https://rs.test/other", &[issuer], issuer));
    assert!(!metadata.validate(rs, rs, &["https://evil.test"], issuer));
    assert!(!metadata.validate(rs, rs, &[issuer], "https://as.test/org/"));
    assert_eq!(
        metadata.registration(Some(doc), Some("local")),
        Some(Registration::Cimd(doc))
    );
    assert_eq!(
        metadata.registration(Some("https://client.test"), Some("local")),
        Some(Registration::PreRegistered("local"))
    );
    metadata.client_id_metadata_document_supported = false;
    assert_eq!(
        metadata.registration(Some(doc), Some("local")),
        Some(Registration::PreRegistered("local"))
    );
    assert_eq!(
        metadata.registration(Some(doc), None),
        Some(Registration::Dcr("https://as.test/register"))
    );
    metadata.registration_endpoint = None;
    assert_eq!(metadata.registration(None, None), None);
    metadata.code_challenge_methods_supported = &["plain"];
    assert!(!metadata.validate(rs, rs, &[issuer], issuer));
    metadata.code_challenge_methods_supported = &["S256"];
    metadata.token_endpoint = "http://as.test/token";
    assert!(!metadata.validate(rs, rs, &[issuer], issuer));
    assert!(valid_callback(issuer, "state", issuer, "state"));
    assert!(!valid_callback(
        issuer,
        "state",
        "https://as.test/org/",
        "state"
    ));
    assert!(!valid_callback(issuer, "state", issuer, "State"));
    assert!(!valid_callback(issuer, "", issuer, ""));
}

proptest! {
    #![proptest_config(fixed(0xbc04))]
    #[test]
    fn revocation_fences_inflight_refresh(epoch in any::<u64>(), repeats in 1..16usize) {
        let mut gate = RefreshGate::new("s","a",epoch);
        let stale = gate.begin().ok_or(TestCaseError::fail("first refresh"))?;
        prop_assert!(gate.begin().is_none());
        for _ in 0..repeats {
            gate.revoke();
        }
        let fresh = gate.begin();
        prop_assert!(!gate.finish(stale));
        prop_assert_eq!(gate.epoch(), epoch.checked_add(repeats as u64));
        if let Some(ticket) = fresh {
            prop_assert!(gate.begin().is_none());
            prop_assert!(gate.finish(ticket));
        } else {
            prop_assert!(gate.epoch().is_none());
        }
    }
}

#[test]
fn wrong_account_cannot_settle_refresh_and_overflow_locks_out() -> Result<(), &'static str> {
    let mut a = RefreshGate::new("s", "a", 0);
    let mut b = RefreshGate::new("s", "b", 0);
    let current = a.begin().ok_or("a")?;
    assert!(!a.finish(b.begin().ok_or("b")?));
    assert!(a.finish(current));
    let mut max = RefreshGate::new("s", "a", u64::MAX);
    let old = max.begin().ok_or("max")?;
    max.revoke();
    assert!(!max.finish(old));
    assert!(max.begin().is_none());
    Ok(())
}

#[test]
fn compiled_hooks_match_only_their_event_and_path() -> Result<(), &'static str> {
    use HookEvent::*;
    let mut spec = UserToolHookSpec::new("check", PreToolUse, "/usr/bin/check");
    assert_eq!(
        (spec.timeout_ms, spec.on_failure),
        (5000, OnFailure::FailClosed)
    );
    spec.tool_matcher_glob = "edit*".into();
    spec.path_matcher_glob = Some("src/**/*.rs".into());
    spec.enabled = false;
    let index = HookIndex::compile(vec![spec.clone()])
        .ok()
        .ok_or("disabled")?;
    assert!(!index.has_hooks());
    spec.enabled = true;
    assert!(HookIndex::compile(vec![spec.clone(), spec.clone()]).is_err());
    let index = HookIndex::compile(vec![spec.clone()]).ok().ok_or("index")?;
    assert!(index.has_hooks());
    for (event, tool, path, count) in [
        (PreToolUse, "edit", Some("src/lib.rs"), 1),
        (PreToolUse, "edit_file", Some("src/a/mod.rs"), 1),
        (PostToolUse, "edit", Some("src/lib.rs"), 0),
        (PreToolUse, "read", Some("src/lib.rs"), 0),
        (PreToolUse, "edit", None, 0),
        (PreToolUse, "edit", Some("src/a.txt"), 0),
    ] {
        assert_eq!(
            index
                .matching(event, tool, path, 0)
                .ok()
                .ok_or("match")?
                .count(),
            count
        );
    }
    assert!(
        index
            .matching(PreToolUse, "edit", Some("src/lib.rs"), 1)
            .is_err()
    );
    for t in [99, 100, 30_000, 30_001] {
        spec.timeout_ms = t;
        assert_eq!(
            HookIndex::compile(vec![spec.clone()]).is_ok(),
            (100..=30_000).contains(&t)
        );
    }
    spec.timeout_ms = 5000;
    spec.run_async = true;
    assert!(HookIndex::compile(vec![spec.clone()]).is_err());
    spec.event = PostToolUse;
    assert!(HookIndex::compile(vec![spec.clone()]).is_ok());
    spec.tool_matcher_glob = "x\n!read".into();
    assert!(HookIndex::compile(vec![spec]).is_err());
    Ok(())
}

#[test]
fn hook_exit_truth_table_and_safe_feedback() {
    use HookDecision::*;
    use HookExit::*;
    use HookStdout::*;
    use OnFailure::*;
    assert_eq!(
        UserToolHookSpec::new("post", HookEvent::PostToolUse, "tool").on_failure,
        FailOpen
    );
    for policy in [FailOpen, FailClosed] {
        let failure = if policy == FailOpen { Allow } else { Deny };
        for stdout in [
            Empty,
            Text,
            InvalidJson,
            Json(Allow, true),
            Json(Ask, false),
            Json(Deny, false),
        ] {
            let blocked = evaluate_user_hook_exit(Exited(2), stdout, policy);
            assert_eq!(blocked.merge(Allow, None), Deny);
            assert!(!blocked.updated_input());
            for exit in [Exited(1), Exited(127), TimedOut, SpawnFailed] {
                let result = evaluate_user_hook_exit(exit, stdout, policy);
                assert_eq!(result.merge(Allow, None), failure);
                assert!(result.warning && !result.updated_input());
            }
            let result = evaluate_user_hook_exit(Exited(0), stdout, policy);
            match stdout {
                Json(d, updated) => {
                    let review = InputReview {
                        schema_valid: true,
                        privacy_allowed: true,
                        approval: Allow,
                    };
                    assert_eq!(result.merge(Allow, None), if updated { Deny } else { d });
                    assert_eq!(
                        (
                            result.merge(Allow, Some(review)),
                            result.updated_input(),
                            result.warning
                        ),
                        (d, updated, false)
                    );
                }
                Empty | Text => {
                    assert_eq!((result.merge(Allow, None), result.warning), (Allow, true))
                }
                InvalidJson => {
                    assert_eq!((result.merge(Allow, None), result.warning), (failure, true))
                }
            }
        }
    }
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("canary-value");
    let msg = hook_feedback(&format!("canary-value {}", "字".repeat(1200)), &redactor);
    assert!(msg.len() <= 2048 && !msg.contains("canary-value"));
}

proptest! {
    #![proptest_config(fixed(0xbc06))]
    #[test]
    fn hooks_only_tighten_and_changes_require_every_check(base in 0..3usize, hook in 0..3usize, schema in any::<bool>(), privacy in any::<bool>(), approval in 0..3usize) {
        use HookDecision::*;
        let states=[Allow,Ask,Deny];
        let result=merge_pre_tool_verdict(states[base],states[hook]);
        prop_assert_eq!(result,states[base.max(hook)]);
        let changed=evaluate_user_hook_exit(HookExit::Exited(0),HookStdout::Json(states[hook],true),OnFailure::FailOpen);
        prop_assert_eq!(changed.merge(states[base],None),Deny);
        let checks=InputReview{schema_valid:schema,privacy_allowed:privacy,approval:states[approval]};
        let expected=if schema && privacy { states[base.max(hook).max(approval)] } else { Deny };
        prop_assert_eq!(changed.merge(states[base],Some(checks)),expected);
    }
}

fn question(id: &str) -> Question {
    Question {
        question_id: id.into(),
        prompt: "Which?".into(),
        options: vec![
            QuestionOption {
                option_id: "a".into(),
                label: "A".into(),
                recommended: true,
            },
            QuestionOption {
                option_id: "b".into(),
                label: "B".into(),
                recommended: false,
            },
        ],
        multi_select: false,
        allow_custom_text: true,
        context_refs: vec!["src/main.rs".into()],
    }
}

#[test]
fn wizard_bounds_scoped_drafts_and_terminal_states() -> Result<(), WizardError> {
    use WizardState::*;
    for n in 0..=5 {
        let qs = (0..n).map(|i| question(&i.to_string())).collect();
        assert_eq!(
            AskWizard::new("w", qs, 1, None).is_ok(),
            (1..=4).contains(&n)
        );
        let mut q = question("q");
        q.options = (0..n)
            .map(|i| QuestionOption {
                option_id: i.to_string(),
                label: i.to_string(),
                recommended: false,
            })
            .collect();
        assert_eq!(
            AskWizard::new("w", vec![q], 1, None).is_ok(),
            (2..=4).contains(&n)
        );
    }
    let q = question("q");
    assert!(AskWizard::new("w", vec![q.clone(), q.clone()], 1, None).is_err());
    let mut w = AskWizard::new("w", vec![q, question("r")], 1, None)?;
    assert_eq!(w.state(), Pending);
    assert_eq!(w.expires_at_ms(), 300001);
    let draft = DraftAnswer {
        selected: vec!["a".into()],
        custom_text: Some("notes".into()),
        use_custom: false,
    };
    assert!(w.save("x", "q", draft.clone(), 2).is_err());
    assert!(w.save("w", "bad", draft.clone(), 2).is_err());
    for selected in [
        vec!["a".into(), "b".into()],
        vec!["missing".into()],
        vec!["a".into(), "a".into()],
    ] {
        assert!(
            w.save(
                "w",
                "q",
                DraftAnswer {
                    selected,
                    ..draft.clone()
                },
                2
            )
            .is_err()
        );
    }
    let secret = DraftAnswer {
        custom_text: Some("Bearer abcdefghijklmnopqrstuvwxyz123456".into()),
        ..draft.clone()
    };
    assert!(w.save("w", "q", secret, 2).is_err());
    w.save("w", "q", draft.clone(), 2)?;
    assert_eq!(w.state(), Drafted);
    assert!(w.submit("w", 3).is_err());
    w.save("w", "r", draft.clone(), 4)?;
    w.save(
        "w",
        "q",
        DraftAnswer {
            selected: vec!["b".into()],
            custom_text: None,
            use_custom: false,
        },
        5,
    )?;
    assert_eq!(
        w.draft("q").and_then(|d| d.custom_text.as_deref()),
        Some("notes")
    );
    assert_eq!(w.draft("r"), Some(&draft));
    w.submit("w", 6)?;
    assert!(!w.cancel());
    assert!(!w.expire(500000));
    assert!(w.save("w", "q", draft.clone(), 7).is_err());
    assert_eq!(w.state(), Submitted);
    let mut w = AskWizard::new("w", vec![question("q")], 10, Some(10))?;
    w.save("w", "q", draft.clone(), 19)?;
    assert!(w.submit("w", 20).is_err());
    assert_eq!(w.state(), ExpiredToNeedsYou);
    assert_eq!(w.draft("q"), Some(&draft));
    assert!(!w.cancel());
    let mut w = AskWizard::new("w", vec![question("q")], 1, None)?;
    assert!(w.cancel());
    assert_eq!(w.state(), Cancelled);
    assert!(!w.expire(u64::MAX));
    Ok(())
}

#[test]
fn wizard_multiple_choices_custom_text_and_deadline_edges() -> Result<(), WizardError> {
    let mut q = question("q");
    q.multi_select = true;
    let mut w = AskWizard::new("w", vec![q.clone()], 0, Some(25))?;
    let answer = DraftAnswer {
        selected: vec!["b".into(), "a".into()],
        custom_text: Some("alternative".into()),
        use_custom: true,
    };
    w.save("w", "q", answer.clone(), 1)?;
    w.submit("w", 2)?;
    q.allow_custom_text = false;
    let mut w = AskWizard::new("w", vec![q.clone()], 0, Some(25))?;
    assert!(w.save("w", "q", answer.clone(), 1).is_err());
    assert!(w.save("w", "q", answer, 25).is_err());
    assert_eq!(w.state(), WizardState::ExpiredToNeedsYou);
    assert!(AskWizard::new("w", vec![q.clone()], u64::MAX, None).is_err());
    q.options[1].option_id = "a".into();
    assert!(AskWizard::new("w", vec![q], 0, None).is_err());
    Ok(())
}

fn bubble_key() -> BubbleKey {
    BubbleKey {
        parent_session_id: SessionId::generate(&mut DeterministicIdGen::new(1, 1)),
        child_task_id: "task".into(),
        bubble_epoch: 7,
        workspace_scope_id: WorkspaceScopeId::from_digest(sha256(b"repo")),
        generation: 1,
    }
}

#[test]
fn bubbles_check_both_owners_evidence_and_epoch() {
    use BubbleActor::*;
    use QuestionBubbleKind::*;
    let key = bubble_key();
    let other_session = SessionId::generate(&mut DeterministicIdGen::new(2, 2));
    let mut bubble = QuestionBubble::new(key.clone(), FactualClarification);
    for other in [
        BubbleKey {
            parent_session_id: other_session,
            ..key.clone()
        },
        BubbleKey {
            child_task_id: "sibling".into(),
            ..key.clone()
        },
        BubbleKey {
            bubble_epoch: 6,
            ..key.clone()
        },
        BubbleKey {
            workspace_scope_id: WorkspaceScopeId::from_digest(sha256(b"other")),
            ..key.clone()
        },
        BubbleKey {
            generation: 2,
            ..key.clone()
        },
    ] {
        assert!(!bubble.answer(&other, other.parent_session_id, Human));
    }
    assert!(!bubble.answer(&key, other_session, Human));
    for bad in ["", "../foreign", ".env"] {
        assert!(!bubble.answer(
            &key,
            key.parent_session_id,
            ParentAgent { evidence_path: bad }
        ));
    }
    let fact = ParentAgent {
        evidence_path: "src/lib.rs",
    };
    assert!(bubble.answer(&key, key.parent_session_id, fact));
    assert_eq!(bubble.epoch(), Some(8));
    assert!(!bubble.answer(&key, key.parent_session_id, Human));
    let mut risk = QuestionBubble::new(key.clone(), ProductOrRiskDecision);
    assert!(!risk.answer(&key, key.parent_session_id, fact));
    assert!(risk.answer(&key, key.parent_session_id, Human));
    for cause in [
        Withdrawal::ChildCancelled,
        Withdrawal::ChildCompleted,
        Withdrawal::DirectAnswer,
    ] {
        let mut pending = QuestionBubble::new(key.clone(), FactualClarification);
        assert!(pending.withdraw(&key, cause));
        assert_eq!(pending.epoch(), Some(8));
        assert!(!pending.answer(&key, key.parent_session_id, fact));
        assert!(!pending.withdraw(&key, cause));
    }
    let last = BubbleKey {
        bubble_epoch: u64::MAX,
        ..key
    };
    let mut pending = QuestionBubble::new(last.clone(), FactualClarification);
    assert!(pending.withdraw(&last, Withdrawal::ChildCompleted));
    assert_eq!(pending.epoch(), None);
    assert!(!pending.answer(&last, last.parent_session_id, Human));
}

fn close_snapshot(count: usize) -> GroupTaskCloseSnapshot {
    GroupTaskCloseSnapshot {
        active_child_turns: Some(count),
        unresolved_needs_you: Some(count),
        unresolved_ask_wizards: Some(count),
        unresolved_failed_branches: Some(count),
        blocking_open_prs: Some(count),
        last_linked_turn_completed: Some(count == 0),
    }
}

#[test]
fn waiting_and_all_close_blockers() {
    use CloseActor::*;
    use GroupTaskCloseBlockReason::*;
    use GroupTaskStatus::*;
    assert!(
        Waiting.is_active()
            && InProgress.can_transition_to(Waiting)
            && Waiting.can_transition_to(Done)
    );
    assert!(!Cancelled.can_transition_to(Waiting));
    let s = close_snapshot(1);
    assert_eq!(
        evaluate_close_guard(&s, Bot, None),
        Err(vec![
            ActiveChildTurns { count: 1 },
            UnresolvedNeedsYou { count: 1 },
            UnresolvedAskWizards { count: 1 },
            UnresolvedFailedBranches { count: 1 },
            BlockingOpenPrs { count: 1 },
            LastLinkedTurnNotCompleted
        ])
    );
    assert!(evaluate_close_guard(&s, Human, Some("owner accepted")).is_ok());
    assert!(evaluate_close_guard(&close_snapshot(0), Bot, None).is_ok());
    for reason in [
        "",
        "  ",
        "Bearer abcdefghijklmnopqrstuvwxyz123456",
        "\u{200b}",
    ] {
        assert_eq!(
            evaluate_close_guard(&s, Human, Some(reason)),
            Err(vec![Denied])
        );
    }
    for i in 0..6 {
        let mut s = close_snapshot(0);
        match i {
            0 => s.active_child_turns = None,
            1 => s.unresolved_needs_you = None,
            2 => s.unresolved_ask_wizards = None,
            3 => s.unresolved_failed_branches = None,
            4 => s.blocking_open_prs = None,
            _ => s.last_linked_turn_completed = None,
        }
        assert!(
            matches!(evaluate_close_guard(&s,Human,Some("override")), Err(reasons) if matches!(reasons.as_slice(), [DependencyQueryFailed{..}]))
        );
    }
}

proptest! {
    #![proptest_config(fixed(0xbc10))]
    #[test]
    fn bots_cannot_force_close(count in 0..1000usize, reason in ".{0,60}") {
        let s=close_snapshot(count);
        prop_assert_eq!(evaluate_close_guard(&s,CloseActor::Bot,Some(&reason)),Err(vec![GroupTaskCloseBlockReason::Denied]));
        prop_assert_eq!(evaluate_close_guard(&s,CloseActor::Bot,None).is_ok(),count==0);
    }
}

proptest! {
    #![proptest_config(fixed(0xbc12))]
    #[test]
    fn jitter_is_bounded_and_monotone_wakes_reset_attempts(seed in any::<u64>(),attempt in any::<u32>(),epoch in 1..u64::MAX) {
        let delay=backoff_ms(attempt,seed);
        prop_assert_eq!(delay,backoff_ms(attempt,seed));
        prop_assert!((150..=(150_u64<<attempt.min(8)).min(30000)).contains(&delay));
        let mut c=ConnectionSupervisor::new(1);
        prop_assert!(c.disconnected(0,seed));
        prop_assert!(!c.disconnected(10,seed));
        prop_assert!(c.wake(epoch,50));
        prop_assert_eq!(c.state(),ConnectionState::WakeRacing{wake_epoch:epoch,deadline_ms:200});
        prop_assert!(!c.wake(epoch-1,90));
        let flight=c.begin_attempt(50).ok_or(TestCaseError::fail("race"))?;
        prop_assert!(c.begin_attempt(60).is_none());
        prop_assert!(!c.wake(epoch,100));
        prop_assert_eq!(c.finish(flight,None,200,seed),Some(ReconnectAction::Retry));
        prop_assert_eq!(c.state(),ConnectionState::BackoffWait{attempt:0,next_delay_ms:150});
    }
}

#[test]
fn sleep_wake_fences_and_resubscription() -> Result<(), &'static str> {
    use ConnectionState::*;
    let mut c = ConnectionSupervisor::new(9);
    assert!(c.disconnected(0, 7));
    assert!(c.begin_attempt(149).is_none());
    let old = c.begin_attempt(150).ok_or("first")?;
    c.sleep();
    assert_eq!(c.state(), Sleeping);
    assert!(!c.disconnected(156, 7));
    assert!(c.wake(2, 160));
    assert_eq!(c.finish(old, Some(8), 170, 7), None);
    let attempt = c.begin_attempt(170).ok_or("wake")?;
    assert!(c.wake(3, 175));
    assert!(c.begin_attempt(176).is_none());
    assert_eq!(
        c.finish(attempt, Some(9), 180, 7),
        Some(ReconnectAction::ResumeFromLastSeq)
    );
    assert_eq!(c.state(), Connected { epoch: 9 });
    assert!(c.wake(4, 200));
    let new = c.begin_attempt(201).ok_or("next")?;
    assert_eq!(
        c.finish(new, Some(10), 210, 7),
        Some(ReconnectAction::ResyncSnapshot)
    );
    c.stop();
    assert_eq!(c.state(), Stopped);
    assert!(!c.wake(5, 300));
    assert!(c.begin_attempt(500).is_none());
    assert!(!c.disconnected(301, 7));
    let delays = (0..128)
        .map(|s| backoff_ms(100, s))
        .collect::<std::collections::BTreeSet<_>>();
    assert!(delays.len() > 100);
    Ok(())
}

fn handoff() -> HandoffProof {
    HandoffProof {
        turn_idle: true,
        bindings_flushed: true,
        watermark_saved: true,
        structured_writer_stopped: true,
        shell_env_approved: true,
        binding_root_verified: true,
    }
}

fn facts() -> ExitFacts {
    ExitFacts {
        cwd_in_binding: true,
        head_verified: true,
        new_turns: Some(0),
        tier_zero: false,
        claude_rules_or_permissions_changed: false,
    }
}

proptest! {
    #![proptest_config(fixed(0xbc13))]
    #[test]
    fn one_cli_writer_even_under_reordered_events(events in prop::collection::vec(0u8..7,1..80)) {
        use LeaseState::*;
        let mut lease=CliLease::new("native").ok_or(TestCaseError::fail("lease"))?;
        let mut ticket=None;
        let mut expected=StructuredActive;
        for event in events {
            if event==0 {
                let issued=lease.request();
                prop_assert_eq!(issued.is_some(),expected==StructuredActive);
                if issued.is_some() { ticket=issued; expected=QuiescingForCli; }
            } else if let Some(t)=ticket.as_ref(){
                let (ok,next)=match event {
                    1|2=>(lease.handoff(t,HandoffProof{structured_writer_stopped:event==1,..handoff()}),
                        (expected==QuiescingForCli && event==1).then_some(CliPtyOwner)),
                    3|4=>(lease.exited(t,event==3),(expected==CliPtyOwner && event==3).then_some(ReconcilingOnExit)),
                    _=>(lease.settle(t,facts(),event==5),(expected==ReconcilingOnExit && event==5).then_some(StructuredActive)),
                };
                prop_assert_eq!(ok,next.is_some());
                if let Some(state)=next{expected=state;}
            }
            prop_assert_eq!(lease.state(),expected);
        }
    }
}

#[test]
fn lease_fences_stale_exits_and_refuses_missing_proofs() -> Result<(), &'static str> {
    let mut lease = CliLease::new("native").ok_or("native")?;
    let t = lease.request().ok_or("first")?;
    let other = CliLease::new("other")
        .ok_or("other")?
        .request()
        .ok_or("other lease")?;
    assert!(!lease.handoff(&other, handoff()));
    for proof in [
        HandoffProof {
            turn_idle: false,
            ..handoff()
        },
        HandoffProof {
            bindings_flushed: false,
            ..handoff()
        },
        HandoffProof {
            watermark_saved: false,
            ..handoff()
        },
        HandoffProof {
            structured_writer_stopped: false,
            ..handoff()
        },
        HandoffProof {
            shell_env_approved: false,
            ..handoff()
        },
        HandoffProof {
            binding_root_verified: false,
            ..handoff()
        },
    ] {
        assert!(!lease.handoff(&t, proof));
    }
    assert!(lease.handoff(&t, handoff()));
    assert!(lease.exited(&t, true));
    assert!(lease.settle(&t, facts(), true));
    let next = lease.request().ok_or("next")?;
    assert!(!lease.handoff(&t, handoff()));
    assert!(lease.handoff(&next, handoff()));
    assert!(!lease.exited(&t, true));
    assert!(lease.exited(&next, true));
    assert!(!lease.settle(
        &next,
        ExitFacts {
            cwd_in_binding: false,
            ..facts()
        },
        true
    ));
    assert_eq!(lease.state(), LeaseState::Blocked);
    assert!(lease.request().is_none());
    Ok(())
}

fn pinned_manifest() -> CliManifest<'static> {
    CliManifest {
        bin_path: "/opt/tools/cli",
        bin_sha256: sha256(b"binary"),
        new_args: &["start"],
        resume_args: &["resume", "{session_id}"],
        env_allowlist: &["LANG", "LC_ALL"],
        session_id_regex: "^[a-zA-Z0-9_-]+$",
        transcript_glob: "sessions/*.jsonl",
        supports_slash_escape: true,
    }
}

fn check_directory_flags(resume: bool) {
    let check = |arg| manifest_argument(arg, resume);
    for ok in ["--color=auto", "--model=Claude", "record", "-v"] {
        assert_eq!(check(ok), Ok(()));
    }
    for bad in [
        "-C..",
        "--cd=..",
        "-C",
        "-C.",
        "-C=folder",
        "-Cdir",
        "-vC..",
        "--cwd",
        "--cwd=..",
        "--chdir=dir",
        "--directory=out",
        "--cd",
        "--workdir=dir",
        "--working-directory=dir",
        "--work-dir=dir",
        "--project-dir=dir",
    ] {
        assert_eq!(check(bad), Err(CliManifestError::Arguments), "{bad}");
    }
}

#[test]
fn r2_manifest_rejects_directory_override_in_new_args() {
    check_directory_flags(false);
}

#[test]
fn r2_manifest_rejects_directory_override_in_resume_args() {
    check_directory_flags(true);
}

#[test]
fn manifest_is_declarative_and_pinned() {
    let manifest = pinned_manifest();
    let path = manifest.bin_path;
    let digest = manifest.bin_sha256;
    let allowed = [(path, digest)];
    assert!(validate_cli_manifest(&manifest, &allowed).is_ok());
    assert!(manifest.valid_session_id("ses_42-A"));
    for bad in ["", "-c", "--help", "$(id)", "a b", "../other", "x\n"] {
        assert!(!manifest.valid_session_id(bad));
    }
    let numeric = CliManifest {
        session_id_regex: "^[0-9]+$",
        ..manifest
    };
    assert!(numeric.valid_session_id("42"));
    assert!(!numeric.valid_session_id("42a"));
    assert!(validate_cli_manifest(&manifest, &[]).is_err());
    assert!(validate_cli_manifest(&manifest, &[(path, sha256(b"replacement"))]).is_err());
    for bad in [
        "cli",
        "/opt/../usr/bin/id",
        "/usr/bin/cli;id",
        "//cli",
        "/opt//cli",
        "/opt/cli\n",
    ] {
        assert!(
            validate_cli_manifest(
                &CliManifest {
                    bin_path: bad,
                    ..manifest
                },
                &[(bad, digest)]
            )
            .is_err()
        );
    }
    for bad in [
        "$(id)",
        ";id",
        "--foo|x",
        "*",
        "x\n",
        "../secret",
        "/tmp/foo",
        "--cwd=/tmp",
        "'a'",
        "a b",
        "$HOME",
    ] {
        assert!(
            validate_cli_manifest(
                &CliManifest {
                    new_args: &[bad],
                    ..manifest
                },
                &allowed
            )
            .is_err()
        );
        assert!(
            validate_cli_manifest(
                &CliManifest {
                    resume_args: &[bad],
                    ..manifest
                },
                &allowed
            )
            .is_err()
        );
    }
    for bad in [
        "PATH",
        "HOME",
        "LD_PRELOAD",
        "API_TOKEN",
        "DYLD_INSERT_LIBRARIES",
        "BASH_ENV",
    ] {
        assert!(
            validate_cli_manifest(
                &CliManifest {
                    env_allowlist: &[bad],
                    ..manifest
                },
                &allowed
            )
            .is_err()
        );
    }
    for bad in [
        "**/../file",
        "/tmp/*",
        ".env",
        "$HOME/*",
        "a;id",
        "**/.git/config",
    ] {
        assert!(
            validate_cli_manifest(
                &CliManifest {
                    transcript_glob: bad,
                    ..manifest
                },
                &allowed
            )
            .is_err()
        );
    }
    for bad in ["", "(.*)+", "^.*$", "^[z-a]+$", "^[abc"] {
        assert!(
            validate_cli_manifest(
                &CliManifest {
                    session_id_regex: bad,
                    ..manifest
                },
                &allowed
            )
            .is_err()
        );
    }
}

#[test]
fn exit_reconciliation_routes_and_redacted_utf8_caps() -> Result<(), &'static str> {
    let mut f = facts();
    let auth = reconcile_exit(f).ok_or("login")?;
    assert_eq!(auth.route, ExitRoute::InvalidateProbe);
    f.new_turns = Some(2);
    assert_eq!(
        reconcile_exit(f).ok_or("delta")?.route,
        ExitRoute::NativeCursor
    );
    f.tier_zero = true;
    f.claude_rules_or_permissions_changed = true;
    let plan = reconcile_exit(f).ok_or("tier zero")?;
    assert_eq!(plan.route, ExitRoute::DistillSummary);
    assert!(plan.suggest_context_epoch);
    assert!(
        reconcile_exit(ExitFacts {
            head_verified: false,
            ..f
        })
        .is_none()
    );
    assert!(
        reconcile_exit(ExitFacts {
            new_turns: None,
            ..f
        })
        .is_none()
    );
    let mut r = SecretRedactor::new();
    r.register_canary("secret-marker");
    let note = distillation_input(
        &format!("start{}\x1b[31msecret-marker end", "话".repeat(2000)),
        &"x".repeat(5000),
        &r,
    );
    assert!(note.pty_tail.len() <= 4096 && note.diff_stat.len() <= 4096);
    assert!(!note.pty_tail.contains("start"));
    assert!(!note.pty_tail.contains("secret-marker") && !note.pty_tail.contains('\x1b'));
    assert!(note.pty_tail.ends_with("end"));
    Ok(())
}

fn synthetic_marker() -> String {
    format!("Bearer {}", "x".repeat(8))
}

#[test]
fn r2_terminal_boundaries_do_not_merge_tokens() {
    let r = SecretRedactor::new();
    for boundary in ["\r", "\x1b[31m", "\u{9b}31m", "\x1b]title\x07", "\u{7f}"] {
        let raw = format!("ok{boundary}{}", synthetic_marker());
        let note = distillation_input(&raw, &raw, &r);
        for out in [note.pty_tail, note.diff_stat] {
            assert!(
                !out.contains("xxxxxxxx") && r.inspect(&out).is_ok(),
                "{boundary:?}"
            );
        }
    }
}

#[test]
fn r2_hook_checks_terminal_boundaries_before_feedback() {
    let r = SecretRedactor::new();
    for boundary in ["\x1b[31m", "\r", "\u{9b}31m", "\x1b]title\x07", "\u{7f}"] {
        let raw = format!("ok{boundary}{}", synthetic_marker());
        let out = hook_feedback(&raw, &r);
        assert!(
            !out.contains("xxxxxxxx") && r.inspect(&out).is_ok(),
            "{boundary:?}"
        );
    }
}

#[test]
fn r2_redaction_covers_raw_visible_and_truncated_utf8() {
    let mut r = SecretRedactor::new();
    r.register_canary("invalidmarker");
    let marker = synthetic_marker();
    for raw in [
        "invalid\x1b[31mmarker".into(),
        "invalid\rmarker".into(),
        format!("{} {marker}", "汉".repeat(681)),
        format!("{} {marker}", "汉".repeat(1363)),
        format!("{marker} {}", "汉".repeat(1362)),
        format!("ok\x1b[31m{marker}{}", " ".repeat(4090)),
        format!("{}\x1b[31m{marker}", "界".repeat(679)),
    ] {
        let note = distillation_input(&raw, &raw, &r);
        let feedback = hook_feedback(&raw, &r);
        for (out, limit) in [
            (note.pty_tail, 4096),
            (note.diff_stat, 4096),
            (feedback, 2048),
        ] {
            assert!(out.len() <= limit && r.inspect(&out).is_ok());
            assert!(!out.contains(['\x1b', '\r']) && !out.contains("xxxx"));
            assert!(!out.contains("invalid") && !out.contains("marker"));
        }
    }
    let raw = format!("z{marker}{}", " ".repeat(4096 - marker.len()));
    assert!(r.inspect(&raw).is_ok());
    let tail = distillation_input(&raw, "", &r).pty_tail;
    assert!(r.inspect(&tail).is_ok() && !tail.contains("xxxxxxxx"));
    let ordinary = "界".repeat(1500);
    let note = distillation_input(&ordinary, &ordinary, &r);
    assert_eq!(note.pty_tail, "界".repeat(1365));
    assert_eq!(note.diff_stat, note.pty_tail);
    assert_eq!(hook_feedback(&ordinary, &r), "界".repeat(682));
}

fn manifest_argument(arg: &str, resume: bool) -> Result<(), CliManifestError> {
    let m = pinned_manifest();
    let allowed = [(m.bin_path, m.bin_sha256)];
    let new_args = ["start", arg];
    let resume_args = ["resume", arg, "{session_id}"];
    let candidate = if resume {
        CliManifest {
            resume_args: &resume_args,
            ..m
        }
    } else {
        CliManifest {
            new_args: &new_args,
            ..m
        }
    };
    validate_cli_manifest(&candidate, &allowed)
}

#[test]
fn r3_parent_directory_value_is_rejected_at_start() {
    assert_eq!(
        manifest_argument("--dir=..", false),
        Err(CliManifestError::Arguments)
    );
}

#[test]
fn r3_parent_directory_value_is_rejected_on_resume() {
    assert_eq!(
        manifest_argument("--dir=..", true),
        Err(CliManifestError::Arguments)
    );
}

#[test]
fn r3_nested_directory_value_is_rejected_at_start() {
    assert_eq!(
        manifest_argument("--config=dir=..", false),
        Err(CliManifestError::Arguments)
    );
}

#[test]
fn r3_nested_directory_value_is_rejected_on_resume() {
    assert_eq!(
        manifest_argument("--config=dir=..", true),
        Err(CliManifestError::Arguments)
    );
}

proptest! {
    #![proptest_config(fixed(0xbc14))]
    #[test]
    fn r3_assignment_atoms_are_validated_independently(
        key in "[a-z]{1,10}", depth in 0..8usize, suffix in 0..4usize
    ) {
        let prefix = format!("--opt-{key}={}", "mode=".repeat(depth));
        let suffix = "=ok".repeat(suffix);
        for resume in [false, true] {
            for bad in [".", "..", "-C.."] {
                let value = format!("{prefix}{bad}{suffix}");
                prop_assert_eq!(manifest_argument(&value, resume), Err(CliManifestError::Arguments));
            }
            for ok in ["--model=Claude-3.5", "--color=auto", "--config=mode=normal"] {
                prop_assert_eq!(manifest_argument(ok, resume), Ok(()));
            }
        }
    }
}

fn r3_protected_outputs(raw: &str) {
    let mut r = SecretRedactor::new();
    r.register_canary("invalidmarker");
    let note = distillation_input(raw, raw, &r);
    for (out, cap) in [
        (note.pty_tail, 4096),
        (note.diff_stat, 4096),
        (hook_feedback(raw, &r), 2048),
    ] {
        assert!(out.len() <= cap && r.inspect(&out).is_ok());
        assert!(!out.contains(['\x1b', '\r', '\u{9b}']));
        for fragment in ["xx", "sk-", "Bea", "rer", "inva", "rker"] {
            assert!(!out.contains(fragment), "residual fragment at {cap} bytes");
        }
    }
}

#[test]
fn r3_original_boundaries_survive_another_redaction() {
    r3_protected_outputs("Bea\rrer xxxxxxxx sk-xxxx");
}

#[test]
fn r3_colored_keyword_with_an_independent_separator() {
    r3_protected_outputs("ok\rBea\x1b[31mrer xxxxxxxx");
}

#[test]
fn r3_split_canary_survives_another_redaction() {
    r3_protected_outputs("invalid\rmarker sk-xxxx");
}

#[test]
fn r3_mixed_controls_and_unicode_cuts_protect_all_exits() {
    for style in [
        "\x1b[31m",
        "\u{9b}0m",
        "\x1b]title\x07",
        "\x1bPpayload\x1b\\",
    ] {
        for control in ["\r", "\u{7f}", "\x08"] {
            for (before, within) in [(control, style), (style, control)] {
                let token = format!("ok{before}Bea{within}rer xxxxxxxx");
                r3_protected_outputs(&token);
                r3_protected_outputs(&format!("invalid{within}marker sk-xxxx"));
                for cap in [2048, 4096] {
                    let fill = "界".repeat((cap - 9) / 3);
                    r3_protected_outputs(&format!("{fill}{token} sk-xxxx"));
                    r3_protected_outputs(&format!("sk-xxxx {token}{fill}"));
                }
            }
        }
    }
}

#[test]
fn r3_layout_separators_still_delimit_reconstructed_words() {
    for layout in ["\t", "\n", " ", "\r"] {
        r3_protected_outputs(&format!("Bea\rrer{layout}xxxxxxxx"));
        r3_protected_outputs(&format!("ok\rBea\rrer{layout}xxxxxxxx"));
        r3_protected_outputs(&format!("ok\x1b[0mBea\x1b[31mrer{layout}xxxxxxxx"));
    }
}

#[test]
fn r4_control_roles_are_independent_at_each_word_boundary() {
    let controls = ["\r", "\n", "\t", "\x1b[31m", "\u{9b}0m", "\x1b]color\x07"];
    for left in controls {
        for inner in controls {
            for gap in controls.into_iter().chain([" ", "\r\n", "\x1b[0m\t"]) {
                let raw = format!("ok{left}bE{inner}aR{inner}Er{gap}xxxx{inner}xxxx");
                r3_protected_outputs(&raw);
                r3_protected_outputs(&format!("界{left}Bea{inner}rer{gap}xxxxxxxx"));
            }
            r3_protected_outputs(&format!("ok{left}sk-{inner}xxxx"));
            r3_protected_outputs(&format!("inva{left}lid{inner}marker"));
        }
    }
}

#[test]
fn r4_word_start_and_value_require_their_own_boundaries() {
    let r = SecretRedactor::new();
    for (raw, plain) in [
        ("okBea\x1b[0mrer\rxxxxxxxx", "okBearer xxxxxxxx"),
        ("ok\rBea\x1b[0mrerxxxxxxxx", "ok Bearerxxxxxxxx"),
        ("ok\rBea\x1b[0mrer\rxxxxxxx", "ok Bearer xxxxxxx"),
        ("ok\rBea\x1b[0mrer\rxxxx,xxxx", "ok Bearer xxxx,xxxx"),
    ] {
        let note = distillation_input(raw, raw, &r);
        assert_eq!(note.pty_tail, plain);
        assert_eq!(note.diff_stat, plain);
        assert_eq!(hook_feedback(raw, &r), plain);
    }
}

#[test]
fn r4_dense_control_runs_keep_ordinary_utf8_layout_and_caps() {
    let r = SecretRedactor::new();
    let raw = "a\x1b[0ma\r界\t".repeat(4096);
    let plain = "aa 界\t".repeat(4096);
    let note = distillation_input(&raw, &raw, &r);
    assert_eq!(
        note.pty_tail,
        plain[plain.ceil_char_boundary(plain.len() - 4096)..]
    );
    assert_eq!(note.diff_stat, plain[..plain.floor_char_boundary(4096)]);
    assert_eq!(
        hook_feedback(&raw, &r),
        plain[..plain.floor_char_boundary(2048)]
    );
}

#[test]
fn r3_pty_crop_rechecks_the_original_control_boundaries() {
    let r = SecretRedactor::new();
    for split in ["\r", "\x1b[31m", "\u{7f}"] {
        let width = if split == "\x1b[31m" { 0 } else { 1 };
        let pad = " ".repeat(4096 - synthetic_marker().len() - width);
        let raw = format!("zBea{split}rer xxxxxxxx{pad}");
        assert!(r.inspect(&raw).is_ok());
        let tail = distillation_input(&raw, "", &r).pty_tail;
        assert!(!tail.contains("xxxx") && !tail.contains("Bea"));
    }
}

#[test]
fn r3_safe_unicode_and_ordinary_terminal_content_remain_useful() {
    let mut r = SecretRedactor::new();
    r.register_canary("invalidmarker");
    let text = "日志\x1b[31m任务\x1b[0m完成\r进度";
    let plain = "日志任务完成 进度";
    let note = distillation_input(text, text, &r);
    assert_eq!(note.pty_tail, plain);
    assert_eq!(note.diff_stat, plain);
    assert_eq!(hook_feedback(text, &r), plain);
    assert_eq!(hook_feedback("一\t二\n三", &r), "一\t二\n三");
    let long = format!("head{}end", "界".repeat(1450));
    let note = distillation_input(&long, &long, &r);
    assert_eq!(note.pty_tail, format!("{}end", "界".repeat(1364)));
    assert_eq!(note.diff_stat, format!("head{}", "界".repeat(1364)));
    assert_eq!(
        hook_feedback(&long, &r),
        format!("head{}", "界".repeat(681))
    );
    let ordinary = hook_feedback("first invalidmarker last", &r);
    assert!(ordinary.starts_with("first") && ordinary.ends_with("last"));
    assert!(!ordinary.contains("invalidmarker"));
}

// Each exit gets its own failure record even if the other two also leak.
macro_rules! terminal_regression {
    ($name:ident, $raw:literal, $plain:literal, $($part:literal),+) => {
        mod $name {
            use super::*;
            fn check(publish: fn(&str, &SecretRedactor) -> String, limit: usize) {
                let mut r = SecretRedactor::new();
                r.register_canary("invalid marker");
                assert!(r.inspect($plain).is_err());
                let out = publish($raw, &r);
                assert!(out.len() <= limit && r.inspect(&out).is_ok());
                assert!(![$($part),+].iter().any(|part| out.contains(part)), "residual fragment");
            }
            #[test]
            fn pty() {
                check(|s, r| distillation_input(s, "", r).pty_tail, 4096);
            }
            #[test]
            fn diff() {
                check(|s, r| distillation_input("", s, r).diff_stat, 4096);
            }
            #[test]
            fn hook() {
                check(hook_feedback, 2048);
            }
        }
    };
}

terminal_regression!(
    r5_basic,
    "Ba\rsic dXNlcjpzZWNyZXRwYXNz\n!",
    "Basic dXNlcjpzZWNyZXRwYXNz",
    "dXNl",
    "ZWNy",
    "YXNz"
);
terminal_regression!(
    r5_assignment,
    "ok\x1b[0mAuthor\x1b[31mization: AuthState",
    "Authorization: AuthState",
    "Auth",
    "ization",
    "State"
);
terminal_regression!(
    r5_jwt,
    "ok\x1b[0meyJxxxxx.\x1b[31mxxxxxxxx.xxxx",
    "eyJxxxxx.xxxxxxxx.xxxx",
    "eyJ",
    "xx"
);
terminal_regression!(
    r5_registered,
    "inva\rlid\x1b[31mmarker",
    "invalid marker",
    "inva",
    "lid",
    "mark"
);

proptest! {
    #![proptest_config(fixed(0xbc15))]
    #[test]
    fn r5_complete_candidate_agrees_with_the_redactor(
        sample in 0..8usize,
        split in 1..5usize,
        separator in prop::sample::select(vec!["\r", "\t", "\n", "\x1b[31m", "\u{9b}0m"]),
    ) {
        let r = SecretRedactor::new();
        let plain = [
            "Basic dXNlcjpzZWNyZXRwYXNz",
            "Authorization: AuthState",
            "eyJxxxxx.xxxxxxxx.xxxx",
            "Bearer xxxxxxxx",
            "Basic concepts of Rust ownership",
            "authorization: AuthState",
            "eyJxxxxx.xxxxxxx.xxxx",
            "Bearer xxxxxxx",
        ][sample];
        let (a, b) = plain.split_at(split);
        let raw = format!("ok\x1b[0m{a}{separator}{b}");
        let shown = match separator {
            "\r" => " ",
            "\t" | "\n" => separator,
            _ => "",
        };
        let expected = if r.inspect(plain).is_ok() {
            format!("ok{a}{shown}{b}")
        } else {
            String::new()
        };
        let note = distillation_input(&raw, &raw, &r);
        for out in [note.pty_tail, note.diff_stat, hook_feedback(&raw, &r)] {
            prop_assert_eq!(&out, &expected);
        }
    }
}

#[test]
fn r5_cropping_rechecks_new_value_ends_and_starts() {
    let r = SecretRedactor::new();
    let plain = "Basic dXNlcjpzZWNyZXRwYXNz";
    let split = "Ba\rsic dXNlcjpzZWNyZXRwYXNz";
    assert!(r.inspect(plain).is_err());
    assert!(r.inspect(&format!("{plain}!")).is_ok());
    for cap in [2048, 4096] {
        let pad = " ".repeat(cap - split.len());
        let raw = format!("{pad}{split}!");
        let note = distillation_input("", &raw, &r);
        if cap == 2048 {
            assert!(hook_feedback(&raw, &r).is_empty());
            assert!(note.diff_stat.ends_with('!'));
        } else {
            assert!(note.diff_stat.is_empty());
            assert!(
                distillation_input(&format!("z{split}{pad}"), "", &r)
                    .pty_tail
                    .is_empty()
            );
        }
    }
}

#[test]
fn r5_markers_are_rechecked_after_replacement_even_for_short_words() {
    let mut r = SecretRedactor::new();
    r.register_canary("invalid marker");
    r.register_canary("ab c");
    let ordinary = "first invalid marker last";
    assert_eq!(hook_feedback(ordinary, &r), "first [REDACTED] last");
    for raw in [
        "a\rb\x1b[0mc",
        "first invalid marker inva\rlid\x1b[0mmarker",
        "inva\rlid\x1b[31mmarker invalid marker",
    ] {
        let note = distillation_input(raw, raw, &r);
        assert!(note.pty_tail.is_empty());
        assert!(note.diff_stat.is_empty());
        assert!(hook_feedback(raw, &r).is_empty());
    }
}

#[test]
fn r5_excessive_ambiguity_does_not_publish_unchecked_text() {
    let raw = "left\x1b[31mright\r".repeat(4096);
    let r = SecretRedactor::new();
    let note = distillation_input(&raw, &raw, &r);
    assert!(note.pty_tail.is_empty());
    assert!(note.diff_stat.is_empty());
    assert!(hook_feedback(&raw, &r).is_empty());
}
