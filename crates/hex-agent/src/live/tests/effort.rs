use super::*;
use Api::*;
use Effort::{Budget, Level};
use EffortLevel::{High, Low};

fn proof(api: Api) -> ConfirmedEffort {
    ConfirmedEffort {
        api,
        model: "test".into(),
        support: match api {
            AnthropicMessages => EffortSupport::Thinking {
                min_budget: 1024,
                max_budget: 3072,
                max_output: 4096,
            },
            _ => EffortSupport::Levels(vec![High]),
        },
    }
}

async fn captured(
    api: Api,
    requested: Option<Effort>,
    confirmed: Option<ConfirmedEffort>,
    expected: Option<Effort>,
) -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let binding =
        HttpBinding::loopback(api, listener.local_addr()?)?.with_effort(requested, confirmed);
    let mut driver = http(api, "test");
    driver.max_tokens = 2048;
    let case = setup(Transport::Http(binding), driver, false, false)?;
    let server = async {
        let (mut socket, _) =
            tokio::time::timeout(Duration::from_secs(2), listener.accept()).await??;
        let mut bytes = vec![];
        while !bytes.ends_with(b"\r\n\r\n") {
            bytes.push(socket.read_u8().await?);
            assert!(bytes.len() < 8192);
        }
        let headers = String::from_utf8(bytes)?;
        assert!(headers.starts_with("POST "));
        let size = headers
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .ok_or(Denied)?
            .parse::<usize>()?;
        let mut body = vec![0; size];
        socket.read_exact(&mut body).await?;
        socket
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await?;
        Ok::<Value, Box<dyn std::error::Error>>(serde_json::from_slice(&body)?)
    };
    let (outcome, body) = tokio::join!(case.run(), server);
    let body = body?;
    let observed = outcome?.observation;
    assert!(observed.submitted);
    assert_eq!(observed.status, Some(403));
    assert_eq!(
        observed.effort,
        Some(EffortAudit {
            api,
            requested,
            encoded: expected
        })
    );
    assert!(!format!("{:?}", observed.effort).contains("fixture-only-canary"));
    let mut fields = json!({});
    for key in ["reasoning", "reasoning_effort", "thinking", "budget_tokens"] {
        if let Some(v) = body.get(key) {
            fields[key] = v.clone();
        }
    }
    let want = match (api, expected) {
        (OpenAiChat, Some(Level(High))) => json!({"reasoning_effort":"high"}),
        (OpenAiResponses, Some(Level(High))) => json!({"reasoning":{"effort":"high"}}),
        (AnthropicMessages, Some(Budget(1024))) => {
            assert_eq!(body["max_tokens"], 2048);
            json!({"thinking":{"type":"enabled","budget_tokens":1024}})
        }
        (_, None) => json!({}),
        _ => return Err(Denied.into()),
    };
    assert_eq!(fields, want);
    Ok(())
}

#[tokio::test]
async fn all_protocols_wire_and_audit_match_even_on_rejection() -> Check {
    for (api, choice) in [
        (OpenAiChat, Level(High)),
        (OpenAiResponses, Level(High)),
        (AnthropicMessages, Budget(1024)),
    ] {
        captured(api, Some(choice), Some(proof(api)), Some(choice)).await?;
        captured(api, None, Some(proof(api)), None).await?;
        captured(api, Some(choice), None, None).await?;
    }
    Ok(())
}

#[tokio::test]
async fn invalid_budgets_are_never_sent_or_raised() -> Check {
    for n in [0, 1023, 2048, 2049, u32::MAX] {
        captured(
            AnthropicMessages,
            Some(Budget(n)),
            Some(proof(AnthropicMessages)),
            None,
        )
        .await?;
    }
    for (min_budget, max_budget, max_output) in
        [(100, 1000, 4096), (2048, 1024, 4096), (1024, 2000, 2000)]
    {
        let mut capability = proof(AnthropicMessages);
        capability.support = EffortSupport::Thinking {
            min_budget,
            max_budget,
            max_output,
        };
        captured(
            AnthropicMessages,
            Some(Budget(1024)),
            Some(capability),
            None,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn model_protocol_and_level_must_match() -> Check {
    let mut other = proof(OpenAiChat);
    other.model = "other".into();
    captured(OpenAiChat, Some(Level(High)), Some(other), None).await?;
    captured(
        OpenAiChat,
        Some(Level(High)),
        Some(proof(OpenAiResponses)),
        None,
    )
    .await?;
    captured(OpenAiChat, Some(Level(Low)), Some(proof(OpenAiChat)), None).await?;
    captured(
        OpenAiChat,
        Some(Budget(1024)),
        Some(proof(OpenAiChat)),
        None,
    )
    .await?;
    captured(
        AnthropicMessages,
        Some(Level(High)),
        Some(proof(AnthropicMessages)),
        None,
    )
    .await
}

#[test]
fn rejects_injected_headers_and_effort() -> Check {
    let mut request = http(OpenAiChat, "test").request("prompt")?;
    request.headers.push(("x-extra", "forbidden"));
    assert_eq!(request.finalize(OpenAiChat, None, None), Err(Denied));
    request.headers.pop();
    request.body["reasoning_effort"] = json!("high");
    assert_eq!(request.finalize(OpenAiChat, None, None), Err(Denied));
    Ok(())
}
