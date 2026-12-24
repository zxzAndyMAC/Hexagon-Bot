use hex_agent::*;
use hex_core::{
    self as c, CounterBasis, DecisionInput, DomainEffect, SecretRedactor, UsageLedger, UuidV7,
};
use serde_json::{Value, json};
use std::sync::OnceLock;

type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn uid(seq: u16, tag: &str) -> UuidV7 {
    let mut tail = [0u8; 8];
    tail.copy_from_slice(&c::sha256(tag.as_bytes()).as_bytes()[..8]);
    UuidV7::from_parts(1, seq, tail)
}

fn handle_pair() -> &'static (c::PlatformHandleIssuer, c::PlatformHandleVerifier) {
    static PAIR: OnceLock<(c::PlatformHandleIssuer, c::PlatformHandleVerifier)> = OnceLock::new();
    PAIR.get_or_init(|| c::PlatformHandlePair::bootstrap(&mut c::SeededEntropy::from_seed(42)))
}

fn base_capsule_input(f: c::FencingToken) -> c::HandoffCapsuleInput {
    c::HandoffCapsuleInput {
        capsule_id: c::CapsuleId::from_uuid(uid(1, "cap")),
        session_id: f.session_id,
        group_id: None,
        bot_id: f.bot_id,
        turn_id: f.turn_id,
        source_epoch: f.epoch,
        high_watermark: c::Seq::ZERO,
        policy_revision: c::Revision::initial(),
        goal: "Inspect prompt cache".into(),
        constraints: Vec::new(),
        reply_slot: "reply-1".into(),
        workspace_snapshot: c::WorkspaceSnapshot {
            scope: c::WorkspaceScope::Unbound,
            git_branch: None,
            git_head: None,
            dirty_files: Vec::new(),
        },
        decisions: Vec::new(),
        completed_tool_receipts: Vec::new(),
        pending_effects: Vec::new(),
        timeline_digest: String::new(),
        identity_header: c::CapsuleIdentityHeader {
            bot_id: f.bot_id,
            soul_rev: c::SoulRev::initial(),
            soul_markdown: String::new(),
            memory_snippets: Vec::new(),
        },
        payload_bytes: Vec::new(),
    }
}

fn make_spec(transport: c::BackendTransport, with_cred: bool) -> OpenSpec {
    let session = c::SessionId::from_uuid(uid(2, "sess"));
    let bot = c::BotId::from_uuid(uid(3, "bot"));
    let turn = c::TurnId::from_uuid(uid(4, "turn"));
    let epoch = c::ExecutionEpoch::initial();
    let token = c::FencingToken::new(session, bot, turn, epoch);
    let backend_id = c::BackendId::from_uuid(uid(5, "backend"));
    let host_id = c::ExecutionHostId::local_host();
    let mode = if transport == c::BackendTransport::DirectLlm {
        Mode::HostMediated
    } else {
        Mode::Opaque
    };
    let mut backend = AgentBackend::new(
        backend_id,
        host_id.clone(),
        "test-backend",
        transport,
        c::CapabilityMask::all(),
        mode,
        128_000,
    );
    backend.installation = c::InstallationAxis::Available;
    backend.auth = Auth::Authenticated;
    backend.session_ready = Ready::Ready;
    if transport == c::BackendTransport::Cli {
        backend.protocol = c::ProtocolAxis::Cli;
    }
    let issuer = &handle_pair().0;
    OpenSpec {
        fence: TurnDispatch {
            token,
            backend_id,
            slot: 0,
            attempt: c::AttemptId::from_uuid(uid(6, "attempt")),
            request: c::RequestId::from_uuid(uid(7, "request")),
            membership_revision: c::MemberVersion::initial(),
        },
        run: issuer.mint_run_ref(uid(8, "run"), host_id),
        credential_ref: with_cred.then(|| issuer.mint_secret_handle("cred-ref")),
        deadline_ms: 100_000,
        backend,
        prompt: HandoffCapsule::build(base_capsule_input(token)),
    }
}

#[derive(Default)]
struct TestHost {
    redactor: SecretRedactor,
    sent: Vec<Outbound>,
    events: Vec<Payload>,
    ledger: UsageLedger,
}

impl ResourcePort for TestHost {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}

impl AgentHostPort for TestHost {
    fn verifier(&self) -> &c::PlatformHandleVerifier {
        &handle_pair().1
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> c::LogicalTime {
        c::LogicalTime::ZERO
    }
    fn claim_start(&mut self, _: &OpenSpec) -> Result<()> {
        Ok(())
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        Ok("/workspace".into())
    }
    fn current(&self, _: &TurnDispatch) -> bool {
        true
    }
    fn send(
        &mut self,
        _: &RunRef,
        _: &TurnDispatch,
        _: Option<&c::SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        self.sent.push(io);
        Ok(())
    }
    fn emit(&mut self, event: Event) -> Result<()> {
        self.events.push(event.payload);
        Ok(())
    }
}

impl RuntimeHost for TestHost {
    fn timestamp(&self) -> c::TimestampMs {
        c::TimestampMs::ZERO
    }
    fn commit(
        &mut self,
        _: &c::SwitchoverState,
        effects: &[DomainEffect],
        event: Option<&Event>,
    ) -> Result<()> {
        for effect in effects {
            if let DomainEffect::RecordUsage { delta, .. } = effect {
                self.ledger.ingest(*delta.clone());
            }
        }
        if let Some(ev) = event {
            self.events.push(ev.payload.clone());
        }
        Ok(())
    }
}

fn count_breakpoints(v: &Value) -> usize {
    match v {
        Value::Object(map) => {
            usize::from(map.contains_key("cache_control"))
                + map.values().map(count_breakpoints).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_breakpoints).sum(),
        _ => 0,
    }
}

fn assert_anthropic_alternation(messages: &[Value]) {
    assert!(!messages.is_empty());
    assert_eq!(messages[0]["role"], "user");
    for pair in messages.windows(2) {
        assert_ne!(
            pair[0]["role"], pair[1]["role"],
            "adjacent Anthropic messages must alternate roles: {pair:?}"
        );
    }
}

#[test]
fn draft_tier1_allows_all_five_false_positive_classes() -> Check {
    let redactor = SecretRedactor::new();
    let workspace_instructions = "<workspace_instructions>\n\
# AGENTS.md\n\
Read [Serde docs](https://docs.rs/serde/latest/serde/) before refactoring.\n\
```bash\n\
RUST_BACKTRACE=1 CARGO_LOG=debug cargo test\n\
```\n\
Keep `password_hash` and `token_count` out of logs.\n\
</workspace_instructions>";

    let false_positives = [
        "Read https://docs.rs/serde/latest/serde/ and fix the trait bound",
        "Connect to http://127.0.0.1:11434/v1 or git+ssh://git@github.com/org/repo.git",
        "Run with RUST_BACKTRACE=1 CARGO_LOG=debug cargo test",
        "Set CARGO_TARGET_DIR=/Volumes/Cache and let x = 42; FOO_BAR=baz",
        "fn hash_password(password: &str, secret_salt: &[u8]) -> Vec<u8>",
        "The error occurs in /Users/dev/app/src/auth.rs when token: Option<String> = None",
        "Check password_hash, secret_name, token_count, and api_key_field in src/auth.rs",
        workspace_instructions,
    ];

    let spec = make_spec(c::BackendTransport::DirectLlm, true);
    for sample in false_positives {
        assert!(
            clean_conversation_text(sample, &redactor),
            "Tier-1 must allow benign coding text: {sample}"
        );
        let mut input = base_capsule_input(spec.fence.token);
        input.goal = sample.into();
        input.constraints = vec![workspace_instructions.into()];
        let capsule = HandoffCapsule::build(input);
        assert!(
            render(&capsule, &redactor).is_ok(),
            "render() must allow benign coding text: {sample}"
        );
    }
    Ok(())
}

#[test]
fn draft_tier1_and_tier2_block_all_six_true_positive_classes() {
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("canary-live-secret-999");

    // Classes 1-5: must be blocked by BOTH Tier-1 and Tier-2.
    let tier1_denials = [
        // 1. Known API key prefixes
        "sk-ant-api03-xxxxxxxxxxxxxxxxxxxxxxxx",
        "sk-proj-abcdef1234567890",
        "ghp_1234567890abcdef123456",
        "AKIAIOSFODNN7EXAMPLE",
        // 2. PEM private key
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA",
        // 3. Authorization Bearer JWT
        "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.abcd1234",
        // 4. URL credentials & sensitive query parameters
        "https://admin:hunter2@db.internal/prod",
        "https://api.example.com/cb?access_token=live_999999",
        // 5. Registered canary + NUL / ESC / illegal control chars / blank
        "leaked canary-live-secret-999 inside response",
        "null\0byte",
        "escape \x1b[31mred",
        "bell\x07control",
        "   \t\n  ",
    ];
    for sample in tier1_denials {
        assert!(
            !clean_conversation_text(sample, &redactor),
            "Tier-1 must block secret/injection: {sample:?}"
        );
        assert!(
            !clean_metadata_field(sample, &redactor),
            "Tier-2 must block secret/injection: {sample:?}"
        );
    }

    // Class 6: Tier-2 metadata rejects URLs, env dumps, host paths, data URIs, newlines, bloat.
    let oversized = "a".repeat(300);
    let tier2_only_denials = [
        "https://evil.test",
        "data:text/html,<script>",
        "AWS_REGION=us-east-1",
        "/Users/alice",
        "/home/bob/project",
        "C:\\Users\\alice\\AppData",
        "slot\ninjected",
        oversized.as_str(),
    ];
    for sample in tier2_only_denials {
        assert!(
            !clean_metadata_field(sample, &redactor),
            "Tier-2 metadata must block: {sample:?}"
        );
    }
    for ok_meta in ["slot0", "reply-1", "Reviewer", "workspace-main"] {
        assert!(
            clean_metadata_field(ok_meta, &redactor),
            "Tier-2 metadata must allow: {ok_meta:?}"
        );
    }
}

#[test]
fn structured_prompt_validate_and_from_capsule() -> Check {
    let redactor = SecretRedactor::new();
    let cache_key_64_hex = c::sha256(b"hex-pcache-v1\0sess\0bot\0l0").to_hex();
    assert_eq!(cache_key_64_hex.len(), 64);

    let valid = StructuredPrompt {
        l0_system: "Follow https://docs.rs/serde and run RUST_BACKTRACE=1".into(),
        l1_workspace_memory: Some("Avoid modifying password_hash format".into()),
        l2_compaction_summary: Some("Earlier turns audited src/auth.rs".into()),
        l2_turns: vec![
            PromptTurn {
                role: PromptTurnRole::User,
                content: "Check /Users/dev/app/src/auth.rs".into(),
            },
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "Checked auth.rs cleanly".into(),
            },
        ],
        l3_user_input: "Fix trait bound".into(),
        prompt_cache_key: Some(cache_key_64_hex),
    };
    valid.validate(&redactor)?;

    // Reject secret in L1, control char in L2, blank L3, bad key, and > FRAME size.
    let mut bad_l1 = valid.clone();
    bad_l1.l1_workspace_memory = Some("ghp_1234567890abcdef123456".into());
    assert_eq!(bad_l1.validate(&redactor), Err(AgentError::Denied));

    let mut bad_turn = valid.clone();
    bad_turn.l2_turns[0].content = "bad\x1b[31m".into();
    assert_eq!(bad_turn.validate(&redactor), Err(AgentError::Denied));

    let mut blank_l3 = valid.clone();
    blank_l3.l3_user_input = "   ".into();
    assert_eq!(blank_l3.validate(&redactor), Err(AgentError::Denied));

    let mut bad_key = valid.clone();
    bad_key.prompt_cache_key = Some("https://evil.test".into());
    assert_eq!(bad_key.validate(&redactor), Err(AgentError::Denied));

    let mut huge = valid;
    huge.l3_user_input = "x".repeat(260 * 1024);
    assert_eq!(huge.validate(&redactor), Err(AgentError::TooLarge));

    // Capsule projection into L0 / L1 / L2 / L3.
    let spec = make_spec(c::BackendTransport::DirectLlm, true);
    let mut input = base_capsule_input(spec.fence.token);
    input.constraints = vec!["charter L0".into(), "AGENTS.md L1".into()];
    input.identity_header.soul_markdown = "soul L0".into();
    input.identity_header.memory_snippets = vec!["memory L1".into()];
    input.timeline_digest = "digest L2".into();
    input.decisions = vec!["decision L2".into()];
    input.goal = "current goal L3".into();
    let capsule = HandoffCapsule::build(input);
    let projected = StructuredPrompt::from_capsule(&capsule, &redactor)?;
    assert_eq!(projected.l0_system, "charter L0\n\nsoul L0");
    let expected_l1 = format!(
        "AGENTS.md L1\n\n## Memory\n{}\n<<<\nmemory L1\n>>>",
        c::MEMORY_FENCE_HEADER
    );
    assert_eq!(
        projected.l1_workspace_memory.as_deref(),
        Some(expected_l1.as_str())
    );
    assert_eq!(
        projected.l2_compaction_summary.as_deref(),
        Some("digest L2\n\ndecision L2")
    );
    assert_eq!(projected.l3_user_input, "current goal L3");
    assert_eq!(projected.prompt_cache_key, None);

    let mut bad_slot = base_capsule_input(spec.fence.token);
    bad_slot.reply_slot = "https://evil.test".into();
    assert_eq!(
        StructuredPrompt::from_capsule(&HandoffCapsule::build(bad_slot), &redactor),
        Err(AgentError::Denied)
    );

    let mut pending = base_capsule_input(spec.fence.token);
    pending.pending_effects.push(c::CapsulePendingEffect {
        action_slot: "1".into(),
        tool_name: "write".into(),
        status_label: "pending".into(),
    });
    assert_eq!(
        StructuredPrompt::from_capsule(&HandoffCapsule::build(pending), &redactor),
        Err(AgentError::UnknownWrite)
    );
    Ok(())
}

#[test]
fn anthropic_structured_prompt_system_blocks_alternation_and_breakpoint_cap() -> Check {
    let backend = DirectLlmBackend {
        api: Api::AnthropicMessages,
        model: "claude-sonnet-4".into(),
        max_tokens: 1024,
        tools: vec![
            ToolDefinition {
                name: "zebra".into(),
                schema: json!({"type": "object"}),
            },
            ToolDefinition {
                name: "alpha".into(),
                schema: json!({"type": "object"}),
            },
        ],
    };

    // Case 1: L0 + L1 + tools + L2 ending in Assistant + L3.
    let prompt = StructuredPrompt {
        l0_system: "Static L0".into(),
        l1_workspace_memory: Some("Workspace L1".into()),
        l2_compaction_summary: Some("Prior summary".into()),
        l2_turns: vec![
            PromptTurn {
                role: PromptTurnRole::User,
                content: "u1".into(),
            },
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "a1".into(),
            },
        ],
        l3_user_input: "current L3".into(),
        prompt_cache_key: None,
    };
    let req = backend.request_structured(&prompt)?;
    let system = req.body["system"].as_array().ok_or("system array")?;
    assert_eq!(system.len(), 2);
    assert_eq!(system[0]["text"], "Static L0");
    assert!(system[0].get("cache_control").is_none());
    assert_eq!(system[1]["text"], "Workspace L1");
    assert_eq!(system[1]["cache_control"]["type"], "ephemeral");

    let tools = req.body["tools"].as_array().ok_or("tools array")?;
    assert_eq!(tools[0]["name"], "alpha");
    assert!(tools[0].get("cache_control").is_none());
    assert_eq!(tools[1]["name"], "zebra");
    assert_eq!(tools[1]["cache_control"]["type"], "ephemeral");

    let messages = req.body["messages"].as_array().ok_or("messages array")?;
    assert_anthropic_alternation(messages);
    assert_eq!(messages.len(), 3);
    assert_eq!(
        messages[0]["content"],
        "[Conversation summary]\nPrior summary\n\nu1"
    );
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"][0]["text"], "a1");
    assert_eq!(
        messages[1]["content"][0]["cache_control"]["type"],
        "ephemeral"
    );
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"], "current L3");
    assert!(messages[2].get("cache_control").is_none());
    assert_eq!(count_breakpoints(&req.body), 3);

    // Case 2: L0 only (no L1) places system breakpoint on L0.
    let l0_only = StructuredPrompt {
        l0_system: "Only L0".into(),
        l1_workspace_memory: None,
        l2_compaction_summary: None,
        l2_turns: Vec::new(),
        l3_user_input: "ping".into(),
        prompt_cache_key: None,
    };
    let req_l0 = backend.request_structured(&l0_only)?;
    assert_eq!(req_l0.body["system"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        req_l0.body["system"][0]["cache_control"]["type"],
        "ephemeral"
    );
    assert!(count_breakpoints(&req_l0.body) <= 4);

    // Case 3: Leading assistant, repeated roles, and L2 ending in User merged with L3.
    let messy = StructuredPrompt {
        l0_system: "L0".into(),
        l1_workspace_memory: Some("L1".into()),
        l2_compaction_summary: None,
        l2_turns: vec![
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "a0".into(),
            },
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "a1".into(),
            },
            PromptTurn {
                role: PromptTurnRole::User,
                content: "u1".into(),
            },
            PromptTurn {
                role: PromptTurnRole::User,
                content: "u2".into(),
            },
        ],
        l3_user_input: "u3 volatile".into(),
        prompt_cache_key: None,
    };
    let req_messy = backend.request_structured(&messy)?;
    let messy_msgs = req_messy.body["messages"].as_array().ok_or("messages")?;
    assert_anthropic_alternation(messy_msgs);
    assert_eq!(messy_msgs[1]["content"], "a0\n\na1");
    let tail = messy_msgs.last().ok_or("tail")?;
    assert_eq!(tail["role"], "user");
    assert_eq!(tail["content"][0]["text"], "u1\n\nu2");
    assert_eq!(tail["content"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(tail["content"][1]["text"], "u3 volatile");
    assert!(tail["content"][1].get("cache_control").is_none());
    assert!(count_breakpoints(&req_messy.body) <= 4);
    Ok(())
}

#[test]
fn openai_responses_and_chat_structured_wire_and_cache_key_gate() -> Check {
    let key = c::sha256(b"hex-pcache-v1\0s\0b\0d").to_hex();
    let make_prompt = |cache_key: Option<String>| StructuredPrompt {
        l0_system: "L0 charter".into(),
        l1_workspace_memory: Some("L1 rules".into()),
        l2_compaction_summary: Some("Compacted history".into()),
        l2_turns: vec![
            PromptTurn {
                role: PromptTurnRole::User,
                content: "q1".into(),
            },
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "a1".into(),
            },
        ],
        l3_user_input: "q2".into(),
        prompt_cache_key: cache_key,
    };

    for api in [Api::OpenAiResponses, Api::OpenAiChat] {
        let backend = DirectLlmBackend {
            api,
            model: "gpt-5".into(),
            max_tokens: 512,
            tools: Vec::new(),
        };
        let with_key = backend.request_structured(&make_prompt(Some(key.clone())))?;
        let without_key = backend.request_structured(&make_prompt(None))?;

        assert_eq!(with_key.body["prompt_cache_key"], key);
        assert!(without_key.body.get("prompt_cache_key").is_none());

        if api == Api::OpenAiResponses {
            assert_eq!(with_key.body["instructions"], "L0 charter\n\nL1 rules");
            let input = with_key.body["input"].as_array().ok_or("input")?;
            assert_eq!(input.len(), 4);
            assert_eq!(
                input[0]["content"],
                "[Conversation summary]\nCompacted history"
            );
            assert_eq!(input[1]["role"], "user");
            assert_eq!(input[2]["role"], "assistant");
            assert_eq!(input[3]["content"], "q2");
        } else {
            assert_eq!(with_key.body["stream_options"]["include_usage"], true);
            let msgs = with_key.body["messages"].as_array().ok_or("messages")?;
            assert_eq!(msgs.len(), 5);
            assert_eq!(msgs[0]["role"], "system");
            assert_eq!(msgs[0]["content"], "L0 charter\n\nL1 rules");
            assert_eq!(
                msgs[1]["content"],
                "[Conversation summary]\nCompacted history"
            );
            assert_eq!(msgs[2]["role"], "user");
            assert_eq!(msgs[3]["role"], "assistant");
            assert_eq!(msgs[4]["content"], "q2");
        }
    }
    Ok(())
}

#[test]
fn tools_are_stably_sorted_across_all_vendors_in_request_and_structured() -> Check {
    let make_tools = |names: [&str; 3]| {
        names
            .into_iter()
            .map(|name| ToolDefinition {
                name: name.into(),
                schema: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            })
            .collect::<Vec<_>>()
    };
    let prompt = StructuredPrompt {
        l0_system: "L0".into(),
        l1_workspace_memory: None,
        l2_compaction_summary: None,
        l2_turns: Vec::new(),
        l3_user_input: "hello".into(),
        prompt_cache_key: None,
    };

    for api in [
        Api::AnthropicMessages,
        Api::OpenAiResponses,
        Api::OpenAiChat,
    ] {
        let a = DirectLlmBackend {
            api,
            model: "m".into(),
            max_tokens: 64,
            tools: make_tools(["zebra", "alpha", "middle"]),
        };
        let b = DirectLlmBackend {
            api,
            model: "m".into(),
            max_tokens: 64,
            tools: make_tools(["middle", "zebra", "alpha"]),
        };
        let req_a = a.request("hello")?;
        let req_b = b.request("hello")?;
        assert_eq!(req_a.body["tools"], req_b.body["tools"]);

        let sreq_a = a.request_structured(&prompt)?;
        let sreq_b = b.request_structured(&prompt)?;
        assert_eq!(sreq_a.body["tools"], sreq_b.body["tools"]);

        let names: Vec<&str> = sreq_a.body["tools"]
            .as_array()
            .ok_or("tools")?
            .iter()
            .filter_map(|t| {
                t["name"]
                    .as_str()
                    .or_else(|| t["function"]["name"].as_str())
            })
            .collect();
        assert_eq!(names, ["alpha", "middle", "zebra"]);
    }
    Ok(())
}

#[test]
fn structured_direct_llm_driver_validates_credential_and_prompt() -> Check {
    let backend = DirectLlmBackend {
        api: Api::AnthropicMessages,
        model: "claude-sonnet".into(),
        max_tokens: 128,
        tools: Vec::new(),
    };
    let valid_prompt = StructuredPrompt {
        l0_system: "System rules".into(),
        l1_workspace_memory: Some("Memory rules".into()),
        l2_compaction_summary: None,
        l2_turns: Vec::new(),
        l3_user_input: "Run check".into(),
        prompt_cache_key: None,
    };

    let driver = StructuredDirectLlm {
        backend,
        prompt: valid_prompt,
    };
    let mut host = TestHost::default();
    let no_cred = make_spec(c::BackendTransport::DirectLlm, false);
    assert!(matches!(
        driver.open(no_cred, &mut host),
        Err(AgentError::Denied)
    ));
    assert!(host.sent.is_empty());

    let bad_driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::AnthropicMessages,
            model: "claude-sonnet".into(),
            max_tokens: 128,
            tools: Vec::new(),
        },
        prompt: StructuredPrompt {
            l0_system: "ok".into(),
            l1_workspace_memory: Some("sk-ant-api03-xxxxxxxxxxxxxxxxxxxxxxxx".into()),
            l2_compaction_summary: None,
            l2_turns: Vec::new(),
            l3_user_input: "Run check".into(),
            prompt_cache_key: None,
        },
    };
    let with_cred = make_spec(c::BackendTransport::DirectLlm, true);
    assert!(matches!(
        bad_driver.open(with_cred, &mut host),
        Err(AgentError::Denied)
    ));
    assert!(host.sent.is_empty());

    let ok_spec = make_spec(c::BackendTransport::DirectLlm, true);
    let _session = driver.open(ok_spec, &mut host)?;
    let Some(Outbound::Http(req)) = host.sent.first() else {
        return Err("expected outbound http request".into());
    };
    assert_eq!(req.body["system"][0]["text"], "System rules");
    assert_eq!(req.body["system"][1]["cache_control"]["type"], "ephemeral");
    Ok(())
}

#[test]
fn usage_parsing_covers_gemini_deepseek_anthropic_duplicate_guard_and_reasoning() -> Check {
    // 1. DeepSeek `prompt_cache_hit_tokens + prompt_cache_miss_tokens` fallback & reasoning delta.
    {
        let mut host = TestHost::default();
        let driver = DirectLlmBackend {
            api: Api::OpenAiChat,
            model: "deepseek-reasoner".into(),
            max_tokens: 128,
            tools: Vec::new(),
        };
        let mut session =
            driver.open(make_spec(c::BackendTransport::DirectLlm, true), &mut host)?;
        session.headers(200, None)?;
        let sse = concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":80,\"prompt_cache_miss_tokens\":20,\"completion_tokens\":15}}\n\n",
            "data: [DONE]\n\n"
        );
        session.feed(&mut host, sse.as_bytes())?;
        assert!(
            host.events
                .contains(&Payload::ThinkingDelta("think".into()))
        );
        let usage = host
            .events
            .iter()
            .find_map(|p| match p {
                Payload::Usage { counts, basis, .. } => Some((*counts, *basis)),
                _ => None,
            })
            .ok_or("deepseek usage")?;
        assert_eq!(usage.1, CounterBasis::Final);
        assert_eq!(usage.0.input, Some(100));
        assert_eq!(usage.0.output, Some(15));
        assert_eq!(usage.0.cache_read, Some(80));
        assert!(usage.0.cache_read_included_in_input);
    }

    // 2. Gemini `cachedContentTokenCount` / `cached_content_token_count` / CLI `stats` fields.
    for stats in [
        json!({"input_tokens": 500, "output_tokens": 50, "cached": 300}),
        json!({"input_tokens": 500, "output_tokens": 50, "cached_tokens": 300}),
        json!({"input_tokens": 500, "output_tokens": 50, "cachedContentTokenCount": 300}),
        json!({"input_tokens": 500, "output_tokens": 50, "cached_content_token_count": 300}),
    ] {
        let mut host = TestHost::default();
        let mut session = CliBackend(CliVersion::GeminiStreamV1)
            .open(make_spec(c::BackendTransport::Cli, false), &mut host)?;
        let frame = format!(
            "{}\n",
            json!({"type": "result", "status": "success", "stats": stats})
        );
        session.feed(&mut host, frame.as_bytes())?;
        let counts = host
            .events
            .iter()
            .find_map(|p| match p {
                Payload::Usage { counts, .. } => Some(*counts),
                _ => None,
            })
            .ok_or("gemini cli usage")?;
        assert_eq!(counts.input, Some(500));
        assert_eq!(counts.output, Some(50));
        assert_eq!(counts.cache_read, Some(300));
        assert!(counts.cache_read_included_in_input);
    }

    // 3. Anthropic duplicate `message_start` guard + `message_delta` Final merge via TurnRuntime.
    {
        let mut host = TestHost::default();
        let spec = make_spec(c::BackendTransport::DirectLlm, true);
        let fence = spec.fence.clone();
        let chain = c::FallbackChain::new(
            c::FallbackChainId::from_uuid(uid(9, "chain")),
            c::Revision::initial(),
            vec![c::FallbackSlot {
                backend_id: fence.backend_id,
                model_id: "claude-sonnet".into(),
                pool_id: c::PoolId::new("p1"),
                effort: None,
                permission_profile: None,
                context_window_tokens: 128_000,
                allowed_data_egress: c::DataEgressScope::Unrestricted,
                capabilities: c::CapabilityMask::all(),
            }],
            Default::default(),
        );
        let mut lane = TurnRuntime::new(c::SwitchoverState::new(
            fence.token.session_id,
            fence.token.bot_id,
            fence.token.turn_id,
            fence.token.epoch,
            chain,
            Mode::HostMediated,
        ));
        lane.control(&mut host, DecisionInput::Start)?;
        let driver = DirectLlmBackend {
            api: Api::AnthropicMessages,
            model: "claude-sonnet".into(),
            max_tokens: 128,
            tools: Vec::new(),
        };
        let attribution = Attribution {
            record_id: c::UsageRecordId::from_uuid(uid(10, "rec")),
            account: None,
            workspace: None,
            domain: "generation".into(),
            billing: c::BillingMode::UnknownPricing,
        };
        let mut session = lane.open(&mut host, &driver, spec, attribution)?;
        session.headers(200, None)?;
        let sse = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":800,\"cache_creation_input_tokens\":50,\"output_tokens\":0}}}\n\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":999,\"cache_creation_input_tokens\":99,\"output_tokens\":0}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":42}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        session.feed(&mut lane.port(&mut host), sse.as_bytes())?;

        let usage_bases: Vec<CounterBasis> = host
            .events
            .iter()
            .filter_map(|p| match p {
                Payload::Usage { basis, .. } => Some(*basis),
                _ => None,
            })
            .collect();
        assert_eq!(usage_bases, [CounterBasis::Cumulative, CounterBasis::Final]);

        let rec = host
            .ledger
            .record_for(fence.attempt, fence.request, "generation")
            .ok_or("usage record")?;
        assert_eq!(rec.counts.input, Some(100));
        assert_eq!(rec.counts.output, Some(42));
        assert_eq!(rec.counts.cache_read, Some(800));
        assert_eq!(rec.counts.cache_write, Some(50));
        assert!(!rec.counts.cache_read_included_in_input);
    }
    Ok(())
}

#[test]
fn d60_placeholder_soul_filtering_all_seven_locales_and_real_souls() {
    let placeholders = [
        "",
        "   \r\n\t  ",
        "Offline local text analysis",
        "Describe this Bot's responsibilities and boundaries.",
        "# 手动建 Bot\n\nDescribe this Bot's responsibilities and boundaries.",
        "# Bot\r\n\r\nDescribe this Bot's responsibilities and boundaries.",
        "# Alpha\n\nDescribe this specialist's focus, constraints, and collaboration style.",
        "# 架构师\n\n写清该成员的职责分工、边界与协作方式。",
        "# 成員\n\n描述此成員的職責、邊界與協作方式。",
        "# 担当\n\nこのメンバーの担当範囲・制約・協働方針を記述してください。",
        "# Especialista\n\nDescribe el enfoque, los límites y el estilo de colaboración de este especialista.",
        "# Spécialiste\n\nDécrivez le rôle, les limites et le style de collaboration de ce spécialiste.",
        "# Especialista\n\nDescreva o foco, as restrições e o estilo de colaboração deste especialista.",
    ];
    for sample in placeholders {
        assert!(
            c::is_placeholder_soul(sample),
            "expected placeholder soul to be stripped: {sample:?}"
        );
    }
    let real_souls = [
        "请用简短中文回答",
        "# Reviewer\n\nFocus on concurrency.",
        "Always return verified Rust examples.",
        "# Helper\n\nDescribe this Bot's responsibilities and boundaries.\nExtra custom rule.",
    ];
    for sample in real_souls {
        assert!(
            !c::is_placeholder_soul(sample),
            "expected custom soul to be preserved: {sample:?}"
        );
    }
}

#[test]
fn d60_codex_additional_context_utf8_chunking_ascii_cjk_emoji_lossless() {
    for (label, text) in [
        ("ascii", "a".repeat(9_500)),
        ("cjk_3byte", "中".repeat(3_500)),
        ("emoji_4byte", "🚀".repeat(2_500)),
        ("mixed", "ab中文🚀\n".repeat(1_200)),
    ] {
        let chunks = c::chunk_codex_additional_context("hex_ctx", &text);
        assert!(
            chunks.len() >= 2,
            "{label} should split into multiple chunks"
        );
        let mut rebuilt = String::new();
        for (idx, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.key, format!("hex_ctx_{:02}", idx + 1));
            assert!(
                chunk.value.len() <= c::CODEX_ADDITIONAL_CONTEXT_MAX_BYTES,
                "{label} chunk {} exceeded 4000 bytes: {}",
                chunk.key,
                chunk.value.len()
            );
            assert!(!chunk.value.is_empty());
            rebuilt.push_str(&chunk.value);
        }
        assert_eq!(rebuilt, text, "{label} chunking must be lossless");
    }
    assert!(c::chunk_codex_additional_context("hex_ctx", "").is_empty());
}

#[test]
fn d60_projectors_codex_claude_acp_digest_and_markdown_capsule() -> Check {
    let redactor = SecretRedactor::new();

    // 1. Codex: developerInstructions vs collaborationMode fallback vs resume vs untrusted.
    let compiled = c::compile_prompt(&c::PromptCompileInput {
        scenario: c::PromptScenario::CustomBotOrGroup,
        workspace_bound: true,
        soul_markdown: Some("请用简短中文回答".into()),
        memory_snippets: vec!["Prefer minimal diffs.".into()],
        workspace_instructions: Some("REPO AGENTS.MD".into()),
        include_workspace_rules: false,
        permission_guidance: Some("Request approval before writing files.".into()),
        ade_tools_enabled: true,
        plan_anchor: Some("## Approved Plan\n1. Ship D60".into()),
        persona_overlay: None,
        include_history: true,
        timeline_digest: Some("User: hi\nAssistant: hello".into()),
        decisions: vec!["Keep wire clean".into()],
        completed_receipts: vec![("read_file".into(), "inspected lib.rs".into())],
        group_room_history: vec![c::RoomHistoryMessage {
            speaker: "Architect".into(),
            role: "bot".into(),
            text: "Use developerInstructions.".into(),
        }],
        untrusted_fragments: vec![c::UntrustedFragment {
            label: "mcp_app".into(),
            content: "External untrusted context payload.".into(),
        }],
        user_message: "hi".into(),
        ..Default::default()
    });
    assert!(compiled.audit.workspace_rules_skipped_for_native);
    let sys = compiled.system_instructions.as_deref().ok_or("sys")?;
    assert!(!sys.contains("REPO AGENTS.MD"));
    assert!(sys.contains("请用简短中文回答"));
    assert!(sys.contains(c::MEMORY_FENCE_HEADER));
    assert!(sys.contains("<<<\nPrefer minimal diffs.\n>>>"));
    assert!(sys.contains("- [read_file] inspected lib.rs"));
    assert!(
        compiled
            .user_message
            .starts_with("hi\n\n<quoted_room_history>")
    );
    assert!(
        compiled
            .user_message
            .contains("[Architect (bot)]: Use developerInstructions.")
    );

    // Codex without collaborationMode: developerInstructions set, untrusted in additionalContext.
    let codex_std = project_codex(&compiled, false, false, &redactor)?;
    assert_eq!(codex_std.system_instructions.as_deref(), Some(sys));
    assert_eq!(codex_std.additional_context.len(), 1);
    assert_eq!(
        codex_std.additional_context[0].kind,
        AdditionalContextKind::Untrusted
    );
    let extra_json = codex_std
        .codex_additional_context_json()
        .ok_or("extra json")?;
    assert_eq!(extra_json["hex_untrusted_01_01"]["kind"], "untrusted");

    // Codex with collaborationMode: system instructions chunked into application additionalContext.
    let codex_collab = project_codex(&compiled, false, true, &redactor)?;
    assert_eq!(codex_collab.system_instructions, None);
    assert!(
        codex_collab
            .additional_context
            .iter()
            .any(|e| e.kind == AdditionalContextKind::Application && e.key == "hex_ctx_01")
    );
    assert!(
        codex_collab
            .additional_context
            .iter()
            .any(|e| e.kind == AdditionalContextKind::Untrusted)
    );

    // Codex with resume = true: omits developerInstructions, still projects untrusted.
    let codex_resume = project_codex(&compiled, true, false, &redactor)?;
    assert_eq!(codex_resume.system_instructions, None);
    assert_eq!(codex_resume.additional_context.len(), 1);
    assert_eq!(
        codex_resume.additional_context[0].kind,
        AdditionalContextKind::Untrusted
    );

    // Empty untrusted + non-collab => codex_additional_context_json() is None.
    let unbound = c::compile_prompt(&c::PromptCompileInput {
        scenario: c::PromptScenario::UnboundChat,
        soul_markdown: Some(
            "# 手动建 Bot\n\nDescribe this Bot's responsibilities and boundaries.".into(),
        ),
        user_message: "hi".into(),
        ..Default::default()
    });
    assert!(unbound.audit.placeholder_soul_stripped);
    assert_eq!(unbound.user_message, "hi");
    let codex_unbound = project_codex(&unbound, false, false, &redactor)?;
    assert!(codex_unbound.codex_additional_context_json().is_none());

    // 2. Claude: <= 32 KiB inline vs > 32 KiB fallback vs resume = true.
    let claude_ok = project_claude(&compiled, false, &redactor)?;
    assert!(claude_ok.claude_inline_system_prompt().is_some());
    assert!(
        claude_ok
            .user_message
            .contains("<untrusted_context label=\"mcp_app\">")
    );
    assert!(
        !claude_ok
            .system_instructions
            .as_deref()
            .unwrap_or("")
            .contains("External untrusted")
    );

    let huge_compiled = c::compile_prompt(&c::PromptCompileInput {
        scenario: c::PromptScenario::BoundWorkspace,
        workspace_bound: true,
        soul_markdown: Some("x".repeat(CLAUDE_APPEND_SYSTEM_PROMPT_MAX_BYTES + 128)),
        user_message: "hi".into(),
        ..Default::default()
    });
    let claude_big = project_claude(&huge_compiled, false, &redactor)?;
    assert!(claude_big.claude_inline_system_prompt().is_none());
    assert!(
        claude_big
            .format_turn1_fallback("hi")
            .contains("\n\n---\n\nhi")
    );
    let claude_resume = project_claude(&compiled, true, &redactor)?;
    assert_eq!(claude_resume.system_instructions, None);

    // 3. ACP: new vs resume + Turn 1 fallback.
    let acp_new = project_acp(&unbound, false, &redactor)?;
    assert!(acp_new.system_instructions.is_some());
    assert!(
        acp_new
            .format_turn1_fallback("hi")
            .contains("\n\n---\n\nhi")
    );
    let acp_resumed = project_acp(&unbound, true, &redactor)?;
    assert_eq!(acp_resumed.system_instructions, None);

    // 4. turn_digest backward-compat & domain separation.
    let bare = NativePromptPayload {
        system_instructions: None,
        user_message: "go".into(),
        user_prompt_prefix_len: 2,
        additional_context: Vec::new(),
        collaboration_mode_active: false,
        audit: Default::default(),
    };
    assert_eq!(bare.turn_digest(), c::sha256(b"go"));
    let mut with_sys = bare.clone();
    with_sys.system_instructions = Some("Rule A".into());
    assert_ne!(with_sys.turn_digest(), c::sha256(b"go"));
    let mut tampered = with_sys.clone();
    tampered.system_instructions = Some("Rule B".into());
    assert_ne!(with_sys.turn_digest(), tampered.turn_digest());

    // 5. Frame budget overflow -> Err(AgentError::Budget).
    let overflow = NativePromptPayload {
        system_instructions: Some("z".repeat(260 * 1024)),
        user_message: "hi".into(),
        user_prompt_prefix_len: 2,
        additional_context: Vec::new(),
        collaboration_mode_active: false,
        audit: Default::default(),
    };
    assert_eq!(overflow.validate(&redactor), Err(AgentError::Budget));

    // 6. draft::render & StructuredPrompt::from_capsule emit zero JSON & strip placeholders.
    let spec = make_spec(c::BackendTransport::Cli, false);
    let mut cap_in = base_capsule_input(spec.fence.token);
    cap_in.goal = "hi".into();
    cap_in.identity_header.soul_markdown = "Offline local text analysis".into();
    cap_in.completed_tool_receipts.push(c::CapsuleToolReceipt {
        action_slot: "s1".into(),
        tool_name: "read_file".into(),
        summary: "checked Cargo.toml".into(),
        result_digest: c::sha256(b"ok"),
    });
    let cap = HandoffCapsule::build(cap_in);
    let rendered = render(&cap, &redactor)?;
    for forbidden in [
        "schema_version",
        "watermark",
        "reply_slot",
        "completed_receipts",
        "Offline local text analysis",
    ] {
        assert!(
            !rendered.contains(forbidden),
            "render() must not contain {forbidden:?}: {rendered}"
        );
    }
    assert!(rendered.contains("- [read_file] checked Cargo.toml"));
    let sp = StructuredPrompt::from_capsule(&cap, &redactor)?;
    assert_eq!(sp.l0_system, "");
    assert_eq!(
        sp.l2_compaction_summary.as_deref(),
        Some("- [read_file] checked Cargo.toml")
    );
    Ok(())
}
