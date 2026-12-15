use hex_agent::*;
use hex_core::{self as c, SecretRedactor, UuidV7};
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
    PAIR.get_or_init(|| c::PlatformHandlePair::bootstrap(&mut c::SeededEntropy::from_seed(33)))
}

fn make_spec() -> OpenSpec {
    let session = c::SessionId::from_uuid(uid(1, "sess"));
    let bot = c::BotId::from_uuid(uid(2, "bot"));
    let turn = c::TurnId::from_uuid(uid(3, "turn"));
    let epoch = c::ExecutionEpoch::initial();
    let token = c::FencingToken::new(session, bot, turn, epoch);
    let backend_id = c::BackendId::from_uuid(uid(4, "backend"));
    let host_id = c::ExecutionHostId::local_host();
    let mut backend = AgentBackend::new(
        backend_id,
        host_id.clone(),
        "test-direct",
        c::BackendTransport::DirectLlm,
        c::CapabilityMask::all(),
        Mode::HostMediated,
        128_000,
    );
    backend.installation = c::InstallationAxis::Available;
    backend.auth = Auth::Authenticated;
    backend.session_ready = Ready::Ready;
    let issuer = &handle_pair().0;
    OpenSpec {
        fence: TurnDispatch {
            token,
            backend_id,
            slot: 0,
            attempt: c::AttemptId::from_uuid(uid(5, "attempt")),
            request: c::RequestId::from_uuid(uid(6, "req")),
            membership_revision: c::MemberVersion::initial(),
        },
        run: issuer.mint_run_ref(uid(7, "run"), host_id),
        credential_ref: Some(issuer.mint_secret_handle("cred-ref")),
        deadline_ms: 100_000,
        backend,
        prompt: HandoffCapsule::build(c::HandoffCapsuleInput {
            capsule_id: c::CapsuleId::from_uuid(uid(8, "cap")),
            session_id: token.session_id,
            group_id: None,
            bot_id: token.bot_id,
            turn_id: token.turn_id,
            source_epoch: token.epoch,
            high_watermark: c::Seq::ZERO,
            policy_revision: c::Revision::initial(),
            goal: "Inspect repository".into(),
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
                bot_id: token.bot_id,
                soul_rev: c::SoulRev::initial(),
                soul_markdown: String::new(),
                memory_snippets: Vec::new(),
            },
            payload_bytes: Vec::new(),
        }),
    }
}

#[derive(Default)]
struct CaptureHost {
    redactor: SecretRedactor,
    events: Vec<Payload>,
}

impl ResourcePort for CaptureHost {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}

impl AgentHostPort for CaptureHost {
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
        _: Outbound,
    ) -> Result<()> {
        Ok(())
    }
    fn emit(&mut self, event: Event) -> Result<()> {
        self.events.push(event.payload);
        Ok(())
    }
}

fn base_prompt() -> StructuredPrompt {
    StructuredPrompt {
        l0_system: "Static L0 constitution".into(),
        l1_workspace_memory: Some("Workspace L1 memory".into()),
        l2_compaction_summary: Some("Earlier summary".into()),
        l2_turns: vec![
            PromptTurn {
                role: PromptTurnRole::User,
                content: "Prior user message".into(),
            },
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "Prior assistant reply".into(),
            },
        ],
        l3_user_input: "Inspect src/lib.rs".into(),
        prompt_cache_key: None,
    }
}

fn read_file_tool() -> ToolDefinition {
    ToolDefinition {
        name: "read_file".into(),
        schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {"path": {"type": "string"}},
            "additionalProperties": false
        }),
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

#[test]
fn anthropic_signed_and_redacted_thinking_stay_in_memory_and_prepend_verbatim() -> Check {
    let redactor = SecretRedactor::new();
    let backend = DirectLlmBackend {
        api: Api::AnthropicMessages,
        model: "claude-sonnet-4".into(),
        max_tokens: 4096,
        tools: vec![read_file_tool()],
    };
    let mut host = CaptureHost::default();
    let mut session = backend.open(make_spec(), &mut host)?;
    session.headers(200, None)?;

    let sig_part1 = "EqQBCgIYAhIMx9k2L8pQ4vR7tW1yZ3aB5cD6eF7gH8iJ9kL0mN1oP2qR3sT4";
    let sig_part2 = "uV5wX6yZ7A8B9C0D1E2F3G4H5I6J7K8L9M0N==";
    let full_sig = format!("{sig_part1}{sig_part2}");
    let redacted_blob = "ErUBCgIYAhIM9a8b7c6d5e4f3g2h1i0jKLMNOPQRSTUVWXYZ0123456789+/==";

    let sse = format!(
        concat!(
            "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_1\",\"usage\":{{\"input_tokens\":100,\"output_tokens\":1}}}}}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"thinking\",\"thinking\":\"\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"thinking_delta\",\"thinking\":\"Check \"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"thinking_delta\",\"thinking\":\"lib.rs\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"signature_delta\",\"signature\":\"{sig1}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"signature_delta\",\"signature\":\"{sig2}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":1,\"content_block\":{{\"type\":\"redacted_thinking\",\"data\":\"{redacted}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":1}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":2,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":2,\"delta\":{{\"type\":\"text_delta\",\"text\":\"Reading file now.\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":2}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":3,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"read_file\",\"input\":{{}}}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":3,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"src/lib.rs\\\"}}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":3}}\n\n",
            "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":42}}}}\n\n",
            "data: {{\"type\":\"message_stop\"}}\n\n"
        ),
        sig1 = sig_part1,
        sig2 = sig_part2,
        redacted = redacted_blob,
    );
    session.feed(&mut host, sse.as_bytes())?;

    // Privacy invariant: signature_delta and redacted_thinking NEVER leak via ThinkingDelta or any Payload.
    let serialized_events = format!("{:?}", host.events);
    assert!(!serialized_events.contains(sig_part1));
    assert!(!serialized_events.contains(sig_part2));
    assert!(!serialized_events.contains(redacted_blob));
    assert!(
        host.events
            .contains(&Payload::ThinkingDelta("Check ".into()))
    );
    assert!(
        host.events
            .contains(&Payload::ThinkingDelta("lib.rs".into()))
    );

    let capture = session.take_api_round_capture();
    assert_eq!(capture.assistant_text, "Reading file now.");
    assert_eq!(
        capture.thinking,
        vec![
            PreservedThinkingBlock::AnthropicSigned {
                thinking: "Check lib.rs".into(),
                signature: full_sig.clone(),
            },
            PreservedThinkingBlock::AnthropicRedacted {
                data: redacted_blob.into(),
            },
        ]
    );
    assert_eq!(capture.calls.len(), 1);
    assert_eq!(capture.calls[0].call_id, "toolu_01");

    // Serialize Round 1 and assert L0/L1/prior L2 prefix bytes are 100% unchanged.
    let prompt = base_prompt();
    let round0_req = backend.request_structured(&prompt)?;
    let round = ToolRound {
        assistant_text: capture.assistant_text,
        thinking: capture.thinking,
        calls: capture.calls,
        results: vec![ToolResultRecord {
            call_id: "toolu_01".into(),
            content: "pub fn ok() {}".into(),
            is_error: false,
        }],
        injected_steer: Some("Focus on error handling".into()),
    };
    let round1_req = backend.request_structured_with_rounds(&prompt, &[round], &redactor)?;

    assert_eq!(round0_req.body["system"], round1_req.body["system"]);
    assert_eq!(round0_req.body["tools"], round1_req.body["tools"]);
    let r0_msgs = round0_req.body["messages"].as_array().ok_or("r0 msgs")?;
    let r1_msgs = round1_req.body["messages"].as_array().ok_or("r1 msgs")?;
    assert_eq!(&r1_msgs[..r0_msgs.len()], r0_msgs.as_slice());
    assert_eq!(r1_msgs.len(), r0_msgs.len() + 2);
    assert!(count_breakpoints(&round1_req.body) <= 4);

    // Assistant block order MUST be: [thinking, redacted_thinking, text, tool_use].
    let assistant_msg = &r1_msgs[r0_msgs.len()];
    assert_eq!(assistant_msg["role"], "assistant");
    let content = assistant_msg["content"].as_array().ok_or("content")?;
    assert_eq!(content.len(), 4);
    assert_eq!(
        content[0],
        json!({"type": "thinking", "thinking": "Check lib.rs", "signature": full_sig})
    );
    assert_eq!(
        content[1],
        json!({"type": "redacted_thinking", "data": redacted_blob})
    );
    assert_eq!(
        content[2],
        json!({"type": "text", "text": "Reading file now."})
    );
    assert_eq!(
        content[3],
        json!({"type": "tool_use", "id": "toolu_01", "name": "read_file", "input": {"path": "src/lib.rs"}})
    );

    // User message carries tool_result followed by <steering_instruction>.
    let user_msg = &r1_msgs[r0_msgs.len() + 1];
    assert_eq!(user_msg["role"], "user");
    let u_blocks = user_msg["content"].as_array().ok_or("user blocks")?;
    assert_eq!(u_blocks.len(), 2);
    assert_eq!(
        u_blocks[0],
        json!({"type": "tool_result", "tool_use_id": "toolu_01", "content": "pub fn ok() {}"})
    );
    assert_eq!(
        u_blocks[1],
        json!({"type": "text", "text": "<steering_instruction>Focus on error handling</steering_instruction>"})
    );
    Ok(())
}

#[test]
fn deepseek_reasoning_content_preserved_same_turn_and_trimmed_across_turns() -> Check {
    let redactor = SecretRedactor::new();
    let backend = DirectLlmBackend {
        api: Api::OpenAiChat,
        model: "deepseek-reasoner".into(),
        max_tokens: 2048,
        tools: vec![read_file_tool()],
    };
    let mut host = CaptureHost::default();
    let mut session = backend.open(make_spec(), &mut host)?;
    session.headers(200, None)?;

    let sse = concat!(
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Step 1: inspect \"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"src/lib.rs\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking file.\"}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"src/lib.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    session.feed(&mut host, sse.as_bytes())?;

    let capture = session.take_api_round_capture();
    assert_eq!(
        capture.thinking,
        vec![PreservedThinkingBlock::OpenAiReasoningContent(
            "Step 1: inspect src/lib.rs".into()
        )]
    );
    assert_eq!(capture.assistant_text, "Checking file.");
    assert_eq!(capture.calls.len(), 1);

    let prompt = base_prompt();
    let round0_req = backend.request_structured(&prompt)?;
    let round = ToolRound {
        assistant_text: capture.assistant_text,
        thinking: capture.thinking,
        calls: capture.calls,
        results: vec![ToolResultRecord {
            call_id: "call_1".into(),
            content: "fn alpha() {}".into(),
            is_error: false,
        }],
        injected_steer: Some("Keep patch minimal".into()),
    };
    let round1_req = backend.request_structured_with_rounds(&prompt, &[round], &redactor)?;
    let r0_msgs = round0_req.body["messages"].as_array().ok_or("r0 msgs")?;
    let r1_msgs = round1_req.body["messages"].as_array().ok_or("r1 msgs")?;
    assert_eq!(&r1_msgs[..r0_msgs.len()], r0_msgs.as_slice());

    let assistant = &r1_msgs[r0_msgs.len()];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["content"], "Checking file.");
    assert_eq!(assistant["reasoning_content"], "Step 1: inspect src/lib.rs");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_1");

    let tool_msg = &r1_msgs[r0_msgs.len() + 1];
    assert_eq!(tool_msg["role"], "tool");
    assert_eq!(tool_msg["tool_call_id"], "call_1");
    assert_eq!(tool_msg["content"], "fn alpha() {}");

    let steer_msg = &r1_msgs[r0_msgs.len() + 2];
    assert_eq!(steer_msg["role"], "user");
    assert_eq!(
        steer_msg["content"],
        "<steering_instruction>Keep patch minimal</steering_instruction>"
    );

    // Next user turn: fresh StructuredPrompt carries only assistant text in L2, trimming reasoning_content.
    let mut next_turn_prompt = prompt;
    next_turn_prompt.l2_turns.push(PromptTurn {
        role: PromptTurnRole::User,
        content: "Inspect src/lib.rs".into(),
    });
    next_turn_prompt.l2_turns.push(PromptTurn {
        role: PromptTurnRole::Assistant,
        content: "Checked file.".into(),
    });
    next_turn_prompt.l3_user_input = "Now inspect tests".into();
    let next_turn_req =
        backend.request_structured_with_rounds(&next_turn_prompt, &[], &redactor)?;
    let next_msgs = next_turn_req.body["messages"].as_array().ok_or("next")?;
    assert!(
        next_msgs
            .iter()
            .all(|m| m.get("reasoning_content").is_none())
    );
    Ok(())
}

#[test]
fn openai_responses_tool_rounds_and_steer_append_preserving_prefix() -> Check {
    let redactor = SecretRedactor::new();
    let backend = DirectLlmBackend {
        api: Api::OpenAiResponses,
        model: "gpt-5".into(),
        max_tokens: 1024,
        tools: vec![read_file_tool()],
    };
    let mut prompt = base_prompt();
    prompt.prompt_cache_key = Some(c::sha256(b"hex-pcache-v1-test").to_hex());

    let round0 = backend.request_structured(&prompt)?;
    let round = ToolRound {
        assistant_text: "Checking lib.rs".into(),
        thinking: Vec::new(),
        calls: vec![ToolCallRecord {
            call_id: "fc_1".into(),
            name: "read_file".into(),
            args: json!({"path": "src/lib.rs"}),
        }],
        results: vec![ToolResultRecord {
            call_id: "fc_1".into(),
            content: "pub mod core;".into(),
            is_error: false,
        }],
        injected_steer: Some("Check pub exports too".into()),
    };
    let round1 = backend.request_structured_with_rounds(&prompt, &[round], &redactor)?;

    assert_eq!(round0.body["instructions"], round1.body["instructions"]);
    assert_eq!(round0.body["tools"], round1.body["tools"]);
    assert_eq!(
        round0.body["prompt_cache_key"],
        round1.body["prompt_cache_key"]
    );
    let in0 = round0.body["input"].as_array().ok_or("in0")?;
    let in1 = round1.body["input"].as_array().ok_or("in1")?;
    assert_eq!(&in1[..in0.len()], in0.as_slice());
    assert_eq!(in1[in0.len()]["role"], "assistant");
    assert_eq!(in1[in0.len() + 1]["type"], "function_call");
    assert_eq!(in1[in0.len() + 1]["call_id"], "fc_1");
    assert_eq!(in1[in0.len() + 2]["type"], "function_call_output");
    assert_eq!(in1[in0.len() + 2]["call_id"], "fc_1");
    assert_eq!(in1[in0.len() + 2]["output"], "pub mod core;");
    assert_eq!(
        in1[in0.len() + 3],
        json!({"role": "user", "content": "<steering_instruction>Check pub exports too</steering_instruction>"})
    );
    Ok(())
}

#[test]
fn tool_round_validation_rejects_secrets_controls_mismatches_and_oversize() -> Check {
    let redactor = SecretRedactor::new();
    let backend = DirectLlmBackend {
        api: Api::AnthropicMessages,
        model: "claude-sonnet-4".into(),
        max_tokens: 1024,
        tools: vec![read_file_tool()],
    };
    let prompt = base_prompt();

    // 1. Secret in tool_result -> Denied.
    let secret_result = ToolRound {
        assistant_text: String::new(),
        thinking: Vec::new(),
        calls: vec![ToolCallRecord {
            call_id: "c1".into(),
            name: "read_file".into(),
            args: json!({"path": "a.rs"}),
        }],
        results: vec![ToolResultRecord {
            call_id: "c1".into(),
            content: "token = sk-ant-api03-xxxxxxxxxxxxxxxxxxxxxxxx".into(),
            is_error: false,
        }],
        injected_steer: None,
    };
    assert_eq!(
        backend
            .request_structured_with_rounds(&prompt, &[secret_result], &redactor)
            .err(),
        Some(AgentError::Denied)
    );

    // 2. Secret or ESC control in injected_steer -> Denied.
    let secret_steer = ToolRound {
        assistant_text: "done".into(),
        thinking: Vec::new(),
        calls: Vec::new(),
        results: Vec::new(),
        injected_steer: Some("use ghp_1234567890abcdef123456".into()),
    };
    assert_eq!(
        validate_tool_round(&secret_steer, &redactor),
        Err(AgentError::Denied)
    );

    let esc_steer = ToolRound {
        assistant_text: "done".into(),
        thinking: Vec::new(),
        calls: Vec::new(),
        results: Vec::new(),
        injected_steer: Some("bad\x1b[31m".into()),
    };
    assert_eq!(
        validate_tool_round(&esc_steer, &redactor),
        Err(AgentError::Denied)
    );

    // 3. Mismatched call_id -> InvalidFrame.
    let mismatch = ToolRound {
        assistant_text: String::new(),
        thinking: Vec::new(),
        calls: vec![ToolCallRecord {
            call_id: "c1".into(),
            name: "read_file".into(),
            args: json!({"path": "a.rs"}),
        }],
        results: vec![ToolResultRecord {
            call_id: "c2".into(),
            content: "ok".into(),
            is_error: false,
        }],
        injected_steer: None,
    };
    assert_eq!(
        validate_tool_round(&mismatch, &redactor),
        Err(AgentError::InvalidFrame)
    );

    // 4. Empty Anthropic signature -> InvalidFrame.
    let unsigned = ToolRound {
        assistant_text: "ok".into(),
        thinking: vec![PreservedThinkingBlock::AnthropicSigned {
            thinking: "hmm".into(),
            signature: String::new(),
        }],
        calls: Vec::new(),
        results: Vec::new(),
        injected_steer: Some("keep going".into()),
    };
    assert_eq!(
        validate_tool_round(&unsigned, &redactor),
        Err(AgentError::InvalidFrame)
    );

    // 5. > FRAME (256 KiB) fails closed with TooLarge (no silent JSON truncation).
    let oversized = ToolRound {
        assistant_text: String::new(),
        thinking: Vec::new(),
        calls: vec![ToolCallRecord {
            call_id: "c1".into(),
            name: "read_file".into(),
            args: json!({"path": "huge.rs"}),
        }],
        results: vec![ToolResultRecord {
            call_id: "c1".into(),
            content: "a".repeat(260 * 1024),
            is_error: false,
        }],
        injected_steer: None,
    };
    assert_eq!(
        backend
            .request_structured_with_rounds(&prompt, &[oversized], &redactor)
            .err(),
        Some(AgentError::TooLarge)
    );
    Ok(())
}

#[test]
fn empty_and_whitespace_tool_results_or_assistant_text_are_allowed_while_secrets_and_blank_steers_fail()
-> Check {
    let redactor = SecretRedactor::new();
    let prompt = base_prompt();

    // 1. Empty and whitespace-only tool_result + whitespace-only assistant_text are valid across all APIs.
    let whitespace_tool_round = ToolRound {
        assistant_text: "\n".into(),
        thinking: Vec::new(),
        calls: vec![
            ToolCallRecord {
                call_id: "c_empty".into(),
                name: "read_file".into(),
                args: json!({"path": "empty.txt"}),
            },
            ToolCallRecord {
                call_id: "c_newline".into(),
                name: "read_file".into(),
                args: json!({"path": "newline.txt"}),
            },
        ],
        results: vec![
            ToolResultRecord {
                call_id: "c_empty".into(),
                content: String::new(),
                is_error: false,
            },
            ToolResultRecord {
                call_id: "c_newline".into(),
                content: "\n".into(),
                is_error: false,
            },
        ],
        injected_steer: None,
    };
    validate_tool_round(&whitespace_tool_round, &redactor)?;

    let anthropic = DirectLlmBackend {
        api: Api::AnthropicMessages,
        model: "claude-sonnet-4".into(),
        max_tokens: 1024,
        tools: vec![read_file_tool()],
    };
    let req = anthropic.request_structured_with_rounds(
        &prompt,
        std::slice::from_ref(&whitespace_tool_round),
        &redactor,
    )?;
    let msgs = req.body["messages"].as_array().ok_or("anthropic msgs")?;
    let assistant_blocks = msgs[msgs.len() - 2]["content"]
        .as_array()
        .ok_or("assistant blocks")?;
    // Anthropic must omit whitespace-only `assistant_text == "\n"` text block and keep only tool_use blocks.
    assert_eq!(assistant_blocks.len(), 2);
    assert_eq!(assistant_blocks[0]["type"], "tool_use");
    assert_eq!(assistant_blocks[1]["type"], "tool_use");

    let user_blocks = msgs[msgs.len() - 1]["content"]
        .as_array()
        .ok_or("user blocks")?;
    assert_eq!(user_blocks[0]["content"], "");
    assert_eq!(user_blocks[1]["content"], "\n");

    // 2. Continuation round with whitespace-only assistant_text and no thinking/tools uses Anthropic fallback.
    let steer_only_whitespace = ToolRound {
        assistant_text: "\n".into(),
        thinking: Vec::new(),
        calls: Vec::new(),
        results: Vec::new(),
        injected_steer: Some("Continue cleanly".into()),
    };
    let req_fallback =
        anthropic.request_structured_with_rounds(&prompt, &[steer_only_whitespace], &redactor)?;
    let fb_msgs = req_fallback.body["messages"].as_array().ok_or("fb msgs")?;
    let fb_assistant = fb_msgs[fb_msgs.len() - 2]["content"]
        .as_array()
        .ok_or("fb assistant")?;
    assert_eq!(
        fb_assistant,
        &[json!({"type": "text", "text": "(empty response)"})]
    );

    // 3. OpenAI Chat & Responses also accept empty/newline tool results.
    for api in [Api::OpenAiChat, Api::OpenAiResponses] {
        let backend = DirectLlmBackend {
            api,
            model: "gpt-5".into(),
            max_tokens: 1024,
            tools: vec![read_file_tool()],
        };
        backend.request_structured_with_rounds(
            &prompt,
            std::slice::from_ref(&whitespace_tool_round),
            &redactor,
        )?;
    }

    // 4. Illegal control chars in assistant_text/tool_result and whitespace-only steer remain Denied.
    let bad_control_result = ToolRound {
        assistant_text: String::new(),
        thinking: Vec::new(),
        calls: vec![ToolCallRecord {
            call_id: "c1".into(),
            name: "read_file".into(),
            args: json!({"path": "a.rs"}),
        }],
        results: vec![ToolResultRecord {
            call_id: "c1".into(),
            content: "\x1b[31mred".into(),
            is_error: false,
        }],
        injected_steer: None,
    };
    assert_eq!(
        validate_tool_round(&bad_control_result, &redactor),
        Err(AgentError::Denied)
    );

    let blank_steer = ToolRound {
        assistant_text: "ok".into(),
        thinking: Vec::new(),
        calls: Vec::new(),
        results: Vec::new(),
        injected_steer: Some(" \n\t ".into()),
    };
    assert_eq!(
        validate_tool_round(&blank_steer, &redactor),
        Err(AgentError::Denied)
    );
    Ok(())
}
