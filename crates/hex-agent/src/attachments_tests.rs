use super::*;

fn sample_media() -> Media {
    Media {
        text: vec![json!({"type": "document", "text": "snippet"})],
        images: vec![("image/jpeg".into(), vec![255, 216, 255, 224, 0, 255, 217])],
        paths: Vec::new(),
    }
}

fn structured_prompt(trailing_user_in_l2: bool) -> StructuredPrompt {
    let mut l2_turns = vec![
        PromptTurn {
            role: PromptTurnRole::User,
            content: "first question".into(),
        },
        PromptTurn {
            role: PromptTurnRole::Assistant,
            content: "first answer".into(),
        },
    ];
    if trailing_user_in_l2 {
        l2_turns.push(PromptTurn {
            role: PromptTurnRole::User,
            content: "follow-up context".into(),
        });
    }
    StructuredPrompt {
        l0_system: "system charter".into(),
        l1_workspace_memory: Some("workspace rules".into()),
        l2_compaction_summary: None,
        l2_turns,
        l3_user_input: "current question".into(),
        prompt_cache_key: None,
    }
}

#[test]
fn media_encode_targets_trailing_user_in_structured_requests() -> Result<()> {
    let chat_backend = DirectLlmBackend {
        api: Api::OpenAiChat,
        model: "gpt-4o".into(),
        max_tokens: 128,
        tools: Vec::new(),
    };
    let mut chat_req = chat_backend.request_structured(&structured_prompt(false))?;
    sample_media().encode(Api::OpenAiChat, &mut chat_req)?;
    assert_eq!(chat_req.body["messages"][0]["role"], "system");
    assert_eq!(chat_req.body["messages"][1]["content"], "first question");
    assert_eq!(chat_req.body["messages"][2]["content"], "first answer");
    let l3 = &chat_req.body["messages"][3]["content"];
    assert!(
        l3[0]["text"]
            .as_str()
            .is_some_and(|s| s.contains("current question") && s.contains("snippet"))
    );
    assert_eq!(l3[1]["type"], "image_url");

    let anthropic_backend = DirectLlmBackend {
        api: Api::AnthropicMessages,
        model: "claude-sonnet".into(),
        max_tokens: 128,
        tools: Vec::new(),
    };
    let mut anth_req = anthropic_backend.request_structured(&structured_prompt(true))?;
    sample_media().encode(Api::AnthropicMessages, &mut anth_req)?;
    let last_msg = anth_req.body["messages"]
        .as_array()
        .and_then(|a| a.last())
        .ok_or(AgentError::InvalidFrame)?;
    assert_eq!(last_msg["role"], "user");
    let blocks = last_msg["content"]
        .as_array()
        .ok_or(AgentError::InvalidFrame)?;
    assert_eq!(blocks.len(), 4);
    assert_eq!(blocks[0]["text"], "follow-up context");
    assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
    assert_eq!(blocks[1]["text"], "current question");
    assert!(blocks[1].get("cache_control").is_none());
    assert!(
        blocks[2]["text"]
            .as_str()
            .is_some_and(|s| s.contains("untrusted_external_data"))
    );
    assert_eq!(blocks[3]["type"], "image");

    let resp_backend = DirectLlmBackend {
        api: Api::OpenAiResponses,
        model: "gpt-5".into(),
        max_tokens: 128,
        tools: Vec::new(),
    };
    let mut resp_req = resp_backend.request_structured(&structured_prompt(false))?;
    sample_media().encode(Api::OpenAiResponses, &mut resp_req)?;
    assert_eq!(resp_req.body["input"][0]["content"], "first question");
    assert_eq!(resp_req.body["input"][1]["content"], "first answer");
    let resp_l3 = &resp_req.body["input"][2]["content"];
    assert_eq!(resp_l3[0]["type"], "input_text");
    assert_eq!(resp_l3[1]["type"], "input_image");

    let mut legacy_req = resp_backend.request("legacy prompt")?;
    sample_media().encode(Api::OpenAiResponses, &mut legacy_req)?;
    assert_eq!(legacy_req.body["input"][0]["role"], "user");
    assert_eq!(
        legacy_req.body["input"][0]["content"][0]["type"],
        "input_text"
    );
    assert_eq!(
        legacy_req.body["input"][0]["content"][1]["type"],
        "input_image"
    );
    Ok(())
}

#[test]
fn media_encode_rejects_missing_user_message() -> Result<()> {
    let mut req = HttpRequest {
        method: "POST",
        endpoint: "https://api.openai.com/v1/chat/completions",
        headers: Api::OpenAiChat.headers(),
        body: json!({"model": "m", "messages": [{"role": "system", "content": "sys"}]}),
    };
    assert_eq!(
        sample_media().encode(Api::OpenAiChat, &mut req),
        Err(AgentError::InvalidFrame)
    );
    Ok(())
}
