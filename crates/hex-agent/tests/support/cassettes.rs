use super::*;
#[test]
fn both_http_cassettes_at_multiple_fragment_sizes() -> Check {
    for (provider, body) in [
        (Api::OpenAiResponses, include_str!("../fixtures/openai.sse")),
        (
            Api::AnthropicMessages,
            include_str!("../fixtures/anthropic.sse"),
        ),
    ] {
        for size in [1, 2, 3, 5, 7, 37, 16384] {
            let mut h = Host::default();
            let mut s = api(provider).open(api_spec("A", 1), &mut h)?;
            let Some(Outbound::Http(req)) = h.sent.first() else {
                return Err("request".into());
            };
            assert_eq!(req.method, "POST");
            assert!(req.endpoint.starts_with("https://"));
            assert!(!req.body.to_string().contains("reference"));
            assert_eq!(req.body["stream"], true);
            assert_eq!(req.body["tools"][0]["name"], "check");
            assert!(
                req.headers
                    .iter()
                    .all(|(k, _)| !k.contains("key") && !k.contains("authorization"))
            );
            s.headers(200, None)?;
            for chunk in format!("{body}\n")
                .replace('\n', "\r\n")
                .as_bytes()
                .chunks(size)
            {
                s.feed(&mut h, chunk)?
            }
            s.eof(&mut h)?;
            assert_eq!(h.visible(), "验🧭");
            assert_eq!(h.terminals(), 1);
            assert_eq!(s.terminal(), Some(&Stop::Completed));
            assert_eq!(h.actions(), 1);
            assert!(h.events.contains(&Payload::Intent {
                call: "c".into(),
                name: "check".into(),
                args: json!({"n":2})
            }));
            assert_eq!(h.writes, 0);
            assert_eq!(h.charged.values().sum::<u64>(), 7);
        }
    }
    Ok(())
}
#[test]
fn http_error_body_and_retry_bound() -> Check {
    for (status, body, gate) in [
        (
            429,
            json!({"error":{"code":"rate_limit_exceeded","type":"tokens"}}),
            Gate::Cooldown { min_ms: 3000 },
        ),
        (429, json!({}), Gate::ProbeOnly),
        (403, json!({}), Gate::Stop),
        (
            401,
            json!({"error":{"code":"token_expired"}}),
            Gate::NoAutoLogin,
        ),
    ] {
        let mut h = Host::default();
        let mut s = api(Api::OpenAiResponses).open(api_spec("A", 1), &mut h)?;
        s.headers(status, Some(3))?;
        s.feed(&mut h, body.to_string().as_bytes())?;
        s.eof(&mut h)?;
        assert!(matches!(s.terminal(),Some(Stop::Failed(f)) if classify_failure(f).gate==gate));
    }
    Ok(())
}
#[test]
fn incomplete_and_misassociated_calls_fail_closed() -> Check {
    for end in [
        json!({"type":"response.function_call_arguments.done","item_id":"a"}),
        json!({"type":"response.function_call_arguments.done","item_id":"other","arguments":"{}"}),
        json!({"type":"response.output_text.delta","response_id":"other","item_id":"a","delta":"stale"}),
    ] {
        let mut h = Host::default();
        let mut s = api(Api::OpenAiResponses).open(api_spec("A", 1), &mut h)?;
        s.headers(200, None)?;
        sse(
            &mut s,
            &mut h,
            json!({"type":"response.output_item.added","response_id":"r","item":{"type":"function_call","id":"a","name":"x","call_id":"c","arguments":"{"}}),
        )?;
        assert!(sse(&mut s, &mut h, end).is_err());
        assert_eq!(h.actions(), 0);
        assert_eq!(h.visible(), "");
        assert_eq!(s.terminal(), Some(&Stop::Interrupted));
    }
    Ok(())
}
#[test]
fn cli_uses_protocol_end_and_per_item_replacement() -> Check {
    for (version, rows) in [
        (
            CliVersion::CodexExecV1,
            vec![
                json!({"type":"item.updated","item":{"id":"i","type":"agent_message","text":"验"}}),
                json!({"type":"item.completed","item":{"id":"i","type":"agent_message","text":"验证"}}),
                json!({"type":"turn.completed","usage":{"output_tokens":2}}),
            ],
        ),
        (
            CliVersion::GeminiStreamV1,
            vec![
                json!({"type":"message","role":"user","content":"private"}),
                json!({"type":"message","role":"assistant","content":"验证","delta":true}),
                json!({"type":"result","status":"success","stats":{"output_tokens":2}}),
            ],
        ),
        (
            CliVersion::ClaudeStreamV1,
            vec![
                json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"验证"}]}}),
                json!({"type":"result","subtype":"success","is_error":false,"result":"验证","usage":{"output_tokens":2}}),
            ],
        ),
    ] {
        let mut h = Host::default();
        let mut s = CliBackend(version).open(cli_spec("A", 0), &mut h)?;
        assert!(!version.args().is_empty());
        for v in rows {
            for b in format!("{v}\n").as_bytes() {
                s.feed(&mut h, &[*b])?
            }
        }
        s.eof(&mut h)?;
        assert_eq!(h.visible(), "验证");
        assert_eq!(s.terminal(), Some(&Stop::Completed));
        assert_eq!(h.terminals(), 1);
        assert_eq!(h.charged.values().sum::<u64>(), 2);
    }
    let mut h = Host::default();
    let mut s = CliBackend(CliVersion::CodexExecV1).open(cli_spec("A", 0), &mut h)?;
    s.eof(&mut h)?;
    assert_eq!(s.terminal(), Some(&Stop::Interrupted));
    assert_eq!(readiness(Auth::Configured, true), Ready::Unknown);
    Ok(())
}
#[test]
fn acp_handshake_timeout_incompatibility_and_no_fallback() -> Check {
    let driver = AcpBackend {
        initialize_id: 7,
        load_session: None,
    };
    let mut h = Host::default();
    let mut s = driver.open(acp_spec("A", 1), &mut h)?;
    line(
        &mut s,
        &mut h,
        json!({"jsonrpc":"2.0","id":"7","result":{}}),
    )?;
    s.tick(&mut h, 999)?;
    assert!(s.awaiting_initialize());
    assert_eq!(h.sent.len(), 1);
    assert_eq!(s.tick(&mut h, 1000), Err(AgentError::Timeout));
    line(
        &mut s,
        &mut h,
        json!({"jsonrpc":"2.0","id":7,"result":{"protocolVersion":1}}),
    )?;
    assert!(matches!(
        h.sent.as_slice(),
        [Outbound::Rpc(_), Outbound::Cancel]
    ));
    for v in [
        json!({"id":7,"result":{"protocolVersion":1}}),
        json!({"jsonrpc":"2.0","id":7,"error":{"code":-32603}}),
        json!({"jsonrpc":"2.0","id":7,"result":{"protocolVersion":2}}),
    ] {
        let mut h = Host::default();
        let mut s = driver.open(acp_spec("A", 1), &mut h)?;
        assert_eq!(line(&mut s, &mut h, v), Err(AgentError::Incompatible));
        assert_eq!(h.sent.len(), 1);
    }
    Ok(())
}
#[test]
fn acp_live_prompt_permission_and_cancel() -> Check {
    let mut h = Host::default();
    let mut s = AcpBackend {
        initialize_id: 1,
        load_session: None,
    }
    .open(acp_spec("A", 1), &mut h)?;
    for v in [
        json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
        json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}),
    ] {
        line(&mut s, &mut h, v)?
    }
    let update = |sid: &str| json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":sid,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}});
    line(&mut s, &mut h, update("other"))?;
    line(&mut s, &mut h, update("s"))?;
    line(
        &mut s,
        &mut h,
        json!({"jsonrpc":"2.0","id":15,"method":"session/request_permission","params":{"sessionId":"s"}}),
    )?;
    s.cancel(&mut h)?;
    s.cancel(&mut h)?;
    line(&mut s, &mut h, update("s"))?;
    line(
        &mut s,
        &mut h,
        json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}),
    )?;
    assert_eq!(h.visible(), "ok");
    assert_eq!(h.terminals(), 1);
    assert_eq!(h.actions(), 0);
    let calls = h
        .sent
        .iter()
        .filter_map(|io| {
            if let Outbound::Rpc(bytes) = io {
                serde_json::from_slice::<Value>(bytes).ok()
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[1]["method"], "session/new");
    assert_eq!(calls[1]["params"]["cwd"], "/fixture");
    assert_eq!(calls[2]["method"], "session/prompt");
    assert_eq!(calls[3]["result"]["outcome"]["outcome"], "cancelled");
    assert_eq!(calls[4]["method"], "session/cancel");
    Ok(())
}
#[test]
fn fake_cancel_late_cost_and_unknown_write() -> Check {
    let mut h = Host::default();
    let input = spec("A", 1);
    let f = input.fence.clone();
    let mut s = FakeAgentBackend {
        script: vec![
            (2, Payload::Delta("a".into(), "late".into())),
            (
                3,
                Payload::Usage {
                    counts: hex_core::TokenCounts {
                        output: Some(7),
                        ..Default::default()
                    },
                    basis: hex_core::CounterBasis::Final,
                    source: hex_core::MeasurementSource::Exact,
                },
            ),
            (4, Payload::Terminal(Stop::Completed)),
        ],
        ..Default::default()
    }
    .open(input, &mut h)?;
    s.tick(&mut h, 1)?;
    s.cancel(&mut h)?;
    s.tick(&mut h, 5)?;
    assert_eq!(h.visible(), "");
    assert_eq!(h.terminals(), 1);
    assert_eq!(h.late, 1);
    assert_eq!(h.charged[&f], 7);
    let mut h = Host {
        unknown: true,
        ..Default::default()
    };
    let key = action(1, "same").key;
    let (mut lane, f, mut s) = start(
        &mut h,
        "A",
        &FakeAgentBackend::write_unknown(key.clone(), 10),
    )?;
    assert_eq!(
        lane.execute_once(&mut h, &f, action(1, "same")),
        Err(AgentError::UnknownWrite)
    );
    s.tick(&mut lane.port(&mut h), 10)?;
    assert!(matches!(
        lane.state().action_ledger().state_of(&key),
        Some(hex_core::ActionState::OutcomeUnknown(_))
    ));
    assert_eq!(
        lane.execute_once(&mut h, &f, action(1, "same")),
        Err(AgentError::UnknownWrite)
    );
    assert_eq!(h.writes, 1);
    assert!(!lane.port(&mut h).current(&f));
    Ok(())
}
#[test]
fn structured_outputs_reject_excess_authority_and_noise() -> Check {
    for (k, v) in [
        ("slots", json!(["missing"])),
        ("after", json!(["B"])),
        ("admin", json!(true)),
    ] {
        let mut d = draft();
        d["members"][0][k] = v;
        assert!(BotComposeWithAi::parse(&d.to_string(), &["r1".into()]).is_err())
    }
    let mut inference = Inference(
        json!([{"kind":"Pitfall","scope":"p","claim":"fix","conditions":"local","evidence_refs":[1,2]},{"kind":"Practice","scope":"p","claim":"test","conditions":"here","evidence_refs":[3]}]),
    );
    let ev = [
        Evidence {
            task: 1,
            id: 1,
            role: EvidenceRole::Failure,
            fact: "a".into(),
        },
        Evidence {
            task: 2,
            id: 2,
            role: EvidenceRole::VerifiedFix,
            fact: "b".into(),
        },
        Evidence {
            task: 1,
            id: 3,
            role: EvidenceRole::Success,
            // W32B2 §3.1: Tier-1 delegates secret detection to SecretRedactor; bare identifier
            // `secret_marker` is benign code text, whereas a credential assignment is blocked.
            fact: "api_key=secret_marker".into(),
        },
    ];
    assert!(MemoryDistiller::extract(&mut inference, "p", &ev, 100)?.is_empty());
    // W32B2 §3.1: Conversation text (Tier-1 `decisions`) blocks real secrets, URL credentials,
    // and terminal escape sequences while allowing plain URLs and env assignments; structured
    // metadata slots (Tier-2 `reply_slot`) still block URLs, env dumps, and home paths.
    for secret in [
        "API_KEY=fixture",
        "\x1b[2J",
        "https://admin:hunter2@example.invalid/prod",
        "Bearer synthetic_token_1234",
        "sk-ant-api03-xxxxxxxxxxxxxxxx",
    ] {
        let mut data = capsule(spec("A", 0).fence.token);
        data.goal = "x".into();
        data.decisions = vec![secret.into()];
        assert_eq!(
            render(
                &HandoffCapsule::build(data),
                &hex_core::SecretRedactor::new()
            ),
            Err(AgentError::Denied)
        );
    }
    for metadata_noise in [
        "https://example.invalid",
        "PATH=/bin",
        "/Users/alice",
        "data:text/plain,hi",
    ] {
        let mut data = capsule(spec("A", 0).fence.token);
        data.goal = "x".into();
        data.reply_slot = metadata_noise.into();
        assert_eq!(
            render(
                &HandoffCapsule::build(data),
                &hex_core::SecretRedactor::new()
            ),
            Err(AgentError::Denied)
        );
    }
    let mut data = capsule(spec("A", 0).fence.token);
    data.goal = "x".into();
    data.pending_effects.push(hex_core::CapsulePendingEffect {
        action_slot: "4".into(),
        tool_name: "issue".into(),
        status_label: "pending".into(),
    });
    assert_eq!(
        render(
            &HandoffCapsule::build(data),
            &hex_core::SecretRedactor::new()
        ),
        Err(AgentError::UnknownWrite)
    );
    Ok(())
}

#[test]
fn one_attempt_per_slot_even_after_start_failure() -> Check {
    let mut h = Host::default();
    let fail = FakeAgentBackend {
        script: vec![],
        open_error: Some(AgentError::Unavailable),
    };
    assert!(matches!(
        fail.open(spec("A", 0), &mut h),
        Err(AgentError::Unavailable)
    ));
    let driver = FakeAgentBackend::default();
    assert!(matches!(
        driver.open(spec("A", 0), &mut h),
        Err(AgentError::Conflict)
    ));
    let mut changed = spec("A", 1);
    changed.fence.slot = 0;
    assert!(matches!(
        driver.open(changed, &mut h),
        Err(AgentError::Conflict)
    ));
    for id in 2..=4 {
        let mut retry = spec("A", 0);
        retry.fence.request = request(id);
        assert_eq!(driver.open(retry, &mut h).is_ok(), id <= 3)
    }
    h.stopped = true;
    assert!(matches!(
        driver.open(spec("A", 2), &mut h),
        Err(AgentError::Denied)
    ));
    assert_eq!(
        read_scoped(
            &mut h,
            &spec("A", 0).fence,
            ScopedRead {
                resource_ref: 1,
                revision: 1,
                max_bytes: 1
            }
        ),
        Err(AgentError::Denied)
    );
    Ok(())
}
#[test]
fn no_tool_grant_from_stream_or_replay() -> Check {
    let mut h = Host::default();
    let mut driver = api(Api::AnthropicMessages);
    driver.tools.clear();
    let mut run = driver.open(api_spec("A", 0), &mut h)?;
    run.headers(200, None)?;
    sse(
        &mut run,
        &mut h,
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"write","input":{},"id":"x"}}),
    )?;
    assert_eq!(
        sse(
            &mut run,
            &mut h,
            json!({"type":"content_block_stop","index":0})
        ),
        Err(AgentError::Denied)
    );
    assert_eq!(h.actions(), 0);
    let mut driver = acp_spec("A", 2);
    driver.backend.session_ready = Ready::Unknown;
    let mut run = AcpBackend {
        initialize_id: 1,
        load_session: None,
    }
    .open(driver, &mut h)?;
    let sent = h.sent.len();
    for v in [
        json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
        json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}),
    ] {
        line(&mut run, &mut h, v)?;
    }
    assert_eq!(sent, h.sent.len());
    Ok(())
}
#[test]
fn framing_limits_and_gaps_are_terminal() -> Check {
    let mut h = Host::default();
    let mut run = CliBackend(CliVersion::ClaudeStreamV1).open(cli_spec("A", 0), &mut h)?;
    assert_eq!(
        run.feed(&mut h, &vec![b'x'; 256 * 1024 + 1]),
        Err(AgentError::TooLarge)
    );
    assert_eq!(run.terminal(), Some(&Stop::Interrupted));
    let mut run = api(Api::OpenAiResponses).open(api_spec("A", 1), &mut h)?;
    run.headers(200, None)?;
    sse(
        &mut run,
        &mut h,
        json!({"type":"response.created","sequence_number":0}),
    )?;
    assert_eq!(
        sse(
            &mut run,
            &mut h,
            json!({"type":"response.completed","sequence_number":2})
        ),
        Err(AgentError::InvalidFrame)
    );
    assert_eq!(run.terminal(), Some(&Stop::Interrupted));
    Ok(())
}

#[test]
fn strict_cli_selection_and_probe_evidence() {
    for (engine, profile) in [
        ("codex", CliVersion::CodexExecV1),
        ("claude", CliVersion::ClaudeStreamV1),
        ("gemini", CliVersion::GeminiStreamV1),
    ] {
        assert_eq!(CliVersion::select(engine, 1), Ok(profile));
        assert_eq!(CliVersion::select(engine, 2), Err(AgentError::Incompatible));
    }
    assert_eq!(
        cli_probe(Auth::Unknown, 0, true),
        (Auth::Unknown, Ready::Unknown)
    );
    assert_eq!(
        cli_probe(Auth::Authenticated, 0, false),
        (Auth::Authenticated, Ready::Unknown)
    );
    assert_eq!(
        cli_probe(Auth::Authenticated, 0, true),
        (Auth::Authenticated, Ready::Ready)
    );
}
#[test]
fn openai_stream_error_overrides_http_success() -> Check {
    let mut h = Host::default();
    let mut s = api(Api::OpenAiResponses).open(api_spec("A", 1), &mut h)?;
    s.headers(200, None)?;
    sse(
        &mut s,
        &mut h,
        json!({"type":"error","code":"credit_balance_exhausted"}),
    )?;
    sse(
        &mut s,
        &mut h,
        json!({"type":"response.completed","response":{"id":"r","usage":{"output_tokens":3}}}),
    )?;
    let Some(Stop::Failed(f)) = s.terminal() else {
        return Err("fault".into());
    };
    assert_eq!(classify_failure(f).kind, Failure::QuotaExhausted);
    assert_eq!(classify_failure(f).gate, Gate::NextAuthorizedPool);
    assert_eq!(h.terminals(), 1);
    assert_eq!(h.late, 1);
    Ok(())
}
