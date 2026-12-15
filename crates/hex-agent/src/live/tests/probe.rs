use super::*;
use AgentError::InvalidFrame;
use Api::*;
use requests::{Test, capture};

const CHAT: &str = "data: {\"model\":\"test\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"A\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
const RESP: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"a\",\"delta\":\"A\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"model\":\"test\",\"status\":\"completed\"}}\n\n";
const ANTH: &str = "data: {\"type\":\"message_start\",\"message\":{\"model\":\"test\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"A\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n";

type Evidence = std::result::Result<GenerationEvidence, ProbeFailure>;
fn exchange(api: Api, status: u16, data: &str, level: bool) -> Test<Evidence> {
    let (result, head, body) = capture(status, data, |root| -> Result<_> {
        let url = provider_url::preview(api, root)?.inference;
        let mut b = HttpBinding::local_no_key(api, &url)?;
        b.key = Zeroizing::new("synthetic-key".into());
        let mut guard = SecretRedactor::new();
        guard.register_canary("hidden-marker");
        if level {
            b = b.with_effort(
                Some(Effort::Level(EffortLevel::Low)),
                Some(ConfirmedEffort {
                    api,
                    model: "test".into(),
                    support: EffortSupport::Levels(vec![EffortLevel::Low, EffortLevel::High]),
                }),
            );
        }
        let res = probe_minimal_generation_blocking(b, "test", 100, &TurnCancel::default(), &guard);
        if let Ok(e) = &res {
            assert_eq!(e.endpoint_digest, c::sha256(url.as_bytes()));
        }
        Ok(res)
    })?;
    assert!(head.starts_with(&format!(
        "POST /v1/{} HTTP",
        provider_url::tail(api).trim_start_matches('/')
    )));
    assert!(head.contains(if api == AnthropicMessages {
        "x-api-key: synthetic-key"
    } else {
        "authorization: Bearer synthetic-key"
    }));
    assert_eq!(body["model"], "test");
    assert_eq!(body["stream"], true);
    assert!(body.get("tools").is_none());
    if api == OpenAiResponses {
        assert_eq!(body["max_output_tokens"], 1);
        assert_eq!(body["input"], "Say A");
    } else {
        assert_eq!(body["max_tokens"], 1);
        assert_eq!(body["messages"], json!([{"role":"user","content":"Say A"}]));
    }
    if level {
        assert_eq!(body["reasoning_effort"], "low")
    }
    let result = result?;
    let summary = format!("{result:?}");
    for secret in [
        "synthetic-key",
        "hidden-marker",
        "127.0.0.1",
        "http",
        "choices",
    ] {
        assert!(!summary.contains(secret))
    }
    Ok(result)
}

#[test]
fn exact_post_and_complete_generation_on_all_protocols() -> Test {
    for (api, data) in [
        (OpenAiChat, CHAT),
        (OpenAiResponses, RESP),
        (AnthropicMessages, ANTH),
    ] {
        let e = exchange(api, 200, data, false)?.map_err(|_| InvalidFrame)?;
        assert_eq!(e.api, api);
        assert_eq!(e.model_digest, c::sha256(b"test"));
        assert_eq!(e.status, 200);
        assert_eq!(e.end, GenerationEnd::Complete);
        assert!(e.ttft_ms.is_some_and(|t| t >= e.headers_ms));
        assert_eq!(e.verified_until_ms, 300100);
        assert_eq!(e.effort_spec, EffortSpec::Unknown);
        assert!(exchange(api, 200, &data.replace("test", "wrong"), false)?.is_err());
        assert!(exchange(api, 200, &data.replace("\"A\"", "\"\""), false)?.is_err());
        assert!(exchange(api, 200, &data.replace("\"A\"", "\"hidden-marker\""), false)?.is_err());
    }
    let e = exchange(OpenAiChat, 200, CHAT, true)?.map_err(|_| InvalidFrame)?;
    assert_eq!(
        e.effort_spec,
        EffortSpec::Levels {
            values: vec![EffortLevel::Low],
            default: None
        }
    );
    Ok(())
}

#[test]
fn actual_truncation_is_separate_and_does_not_fabricate_ttft() -> Test {
    for (api, data) in [
        (OpenAiChat, CHAT.replace("stop", "length")),
        (AnthropicMessages, ANTH.replace("end_turn", "max_tokens")),
    ] {
        assert!(
            matches!(exchange(api,200,&data,false)?,Ok(e) if e.end==GenerationEnd::BudgetExhausted)
        );
    }
    let counted = "data: {\"type\":\"response.incomplete\",\"response\":{\"model\":\"test\",\"status\":\"incomplete\",\"usage\":{\"output_tokens\":1},\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n";
    assert!(
        matches!(exchange(OpenAiResponses,200,counted,false)?,Ok(e) if e.end==GenerationEnd::BudgetExhausted && e.ttft_ms.is_none())
    );
    for data in [
        counted.replace("max_output_tokens", "content_filter"),
        counted.replace(":1", ":0"),
        counted.replace("incomplete\"", "completed\""),
    ] {
        assert!(exchange(OpenAiResponses, 200, &data, false)?.is_err());
    }
    Ok(())
}

#[test]
fn failed_or_mixed_streams_cannot_verify() -> Test {
    for data in [
        "".into(),
        "data: [DONE]\n\n".into(),
        "data: {\"error\":{}}\n\n".into(),
        format!("event: error\n{CHAT}"),
        CHAT.replace("stop", "content_filter"),
        CHAT.replace("stop", "cancelled"),
        CHAT.replace("data: [DONE]\n\n", ""),
        CHAT.replace("\"content\"", "\"refusal\""),
        CHAT.replace("\"A\"", "\"synthetic-key\""),
        format!("{CHAT}data: {{\"error\":{{}}}}\n\n"),
        " ".repeat(65537),
        RESP.into(),
    ] {
        assert!(exchange(OpenAiChat, 200, &data, false)?.is_err());
    }
    for data in [
        ANTH.replace("end_turn", "refusal"),
        ANTH.replace("message_delta", "ping"),
        ANTH.replace("end_turn", "cancelled"),
    ] {
        assert!(exchange(AnthropicMessages, 200, &data, false)?.is_err());
    }
    for status in [302, 401, 403, 429, 500] {
        assert!(
            matches!(exchange(OpenAiResponses,status,RESP,false)?,Err(e) if e.status==Some(status)&&e.headers_ms.is_some())
        );
    }
    Ok(())
}

#[test]
fn preflight_and_cancel_never_authorize_a_request() -> Test {
    let token = TurnCancel::default();
    let bind = || HttpBinding::local_no_key(OpenAiChat, "http://127.0.0.1:1/v1/chat/completions");
    let run = |model| -> Test<_> {
        Ok(probe_minimal_generation_blocking(
            bind()?,
            model,
            1,
            &token,
            &SecretRedactor::new(),
        ))
    };
    token.cancel();
    assert!(matches!(run("test")?,Err(e) if e.reason==Stale && e.status.is_none()));
    assert!(matches!(run("test")?,Err(e) if e.reason==Denied));
    assert!(
        matches!(probe_minimal_generation_blocking(bind()?,"https://private",1,&TurnCancel::default(),&SecretRedactor::new()),Err(e) if e.reason==Denied)
    );
    Ok(())
}

#[test]
fn chat_budget_requires_terminal_counter() -> Test {
    let first = "data: {\"model\":\"test\",\"choices\":[{\"index\":0,\"delta\":{}}]}\n\n";
    let end = "data: {\"model\":\"test\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n";
    let usage = "data: {\"model\":\"test\",\"choices\":[],\"usage\":{\"completion_tokens\":1}}\n\n";
    let same = end.replace(
        "\"choices\"",
        "\"usage\":{\"completion_tokens\":1},\"choices\"",
    );
    let run = |data: &str| exchange(OpenAiChat, 200, &format!("{data}data: [DONE]\n\n"), false);
    for data in [
        same.clone(),
        format!("{end}{usage}"),
        format!("{first}{end}{usage}"),
    ] {
        assert!(
            matches!(run(&data)?,Ok(e) if e.end==GenerationEnd::BudgetExhausted && e.ttft_ms.is_none())
        );
    }
    for data in [
        end.to_owned(),
        format!("{usage}{end}"),
        format!("{first}{usage}{end}"),
        format!("{same}{}", usage.replace(":1", ":0")),
        format!(
            "{end}{}",
            usage.replace("completion_tokens", "output_tokens")
        ),
        same.replace(":1", ":2"),
        same.replace(":1", ":1,\"output_tokens\":0"),
        same.replace(":1", ":null"),
    ] {
        assert!(run(&data)?.is_err(), "{data}");
    }
    Ok(())
}

#[test]
fn messages_initial_text_is_not_a_timed_delta() -> Test {
    let start = "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"initial\"}}\n\n";
    let delta = ANTH.split("\n\n").nth(1).ok_or(InvalidFrame)?;
    for (later, timed) in [
        (String::new(), false),
        (delta.replace("\"A\"", "\" \""), false),
        (delta.into(), true),
    ] {
        let data = ANTH.replace(delta, &format!("{start}{later}"));
        let e = exchange(AnthropicMessages, 200, &data, false)?.map_err(|_| InvalidFrame)?;
        assert_eq!(e.end, GenerationEnd::Complete);
        assert_eq!(e.ttft_ms.is_some(), timed);
    }
    Ok(())
}
