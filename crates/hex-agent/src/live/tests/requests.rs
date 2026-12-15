//! Captures one HTTP/1 request with a synthetic peer on the calling test's loopback.
use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};

pub(crate) type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) fn capture<T>(
    status: u16,
    body: &str,
    run: impl FnOnce(&str) -> T,
) -> Test<(T, String, Value)> {
    let response = format!(
        "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nLocation: /redirect\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let peer = thread::spawn(move || -> std::io::Result<_> {
        let mut stream = accept_one(&listener)?;
        let mut data = vec![];
        while !data.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            stream.read_exact(&mut b)?;
            data.push(b[0]);
            assert!(data.len() < 8192);
        }
        let head = String::from_utf8_lossy(&data).into_owned();
        let len = head
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        assert!(len < 8192);
        let mut bytes = vec![0; len];
        stream.read_exact(&mut bytes)?;
        for chunk in response.as_bytes().chunks(73) {
            if stream.write_all(chunk).is_err() {
                break;
            }
        }
        Ok((head, bytes))
    });
    let output = run(&url);
    let (header, raw) = peer.join().map_err(|_| Unavailable)??;
    Ok((output, header, serde_json::from_slice(&raw)?))
}

#[test]
fn cancel_probe_and_generation_during_headers_or_body() -> Test {
    for probe in [false, true] {
        for partial in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let root = format!("http://{}", listener.local_addr()?);
            let cancel = TurnCancel::default();
            let token = cancel.clone();
            let task = thread::spawn(move || -> Result<()> {
                let guard = SecretRedactor::new();
                if probe {
                    let binding = HttpBinding::local_no_key(
                        Api::OpenAiResponses,
                        &format!("{root}/v1/responses"),
                    )?;
                    probe_minimal_generation_blocking(binding, "m", 0, &token, &guard)
                        .map(|_| ())
                        .map_err(|e| e.reason)
                } else {
                    let binding =
                        ImageGenBinding::local_no_key(&format!("{root}/images/generations"))?;
                    binding
                        .generate_blocking("m", "blue dot", &token, &guard)
                        .map(|_| ())
                }
            });
            listener.set_nonblocking(true)?;
            let start = Instant::now();
            let mut stream = accept_one(&listener)?;
            let mut buf = [0; 4096];
            assert!(stream.read(&mut buf)? > 0);
            if partial {
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n{")?;
                thread::sleep(Duration::from_millis(20));
            }
            cancel.cancel();
            assert_eq!(task.join().map_err(|_| Denied)?, Err(Stale));
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }
    Ok(())
}

fn accept_one(listener: &TcpListener) -> std::io::Result<std::net::TcpStream> {
    let start = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && start.elapsed() < Duration::from_secs(3) =>
            {
                thread::sleep(Duration::from_millis(2))
            }
            Err(e) => return Err(e),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    Ok(stream)
}

#[tokio::test]
async fn rich_events_reach_opted_in_live_runtime_without_authority() -> Test {
    let case = process(
        r#"cat >/dev/null
echo '{"type":"item.started","item":{"type":"command_execution","id":"t","command":"pwd"}}'
echo '{"type":"item.started","item":{"type":"file_change","id":"f","changes":[{"path":"a"},{"path":"b"}]}}'
echo '{"type":"item.completed","item":{"type":"file_change","id":"f","changes":[{"path":"a"},{"path":"b"}]}}'
echo '{"type":"item.completed","item":{"type":"command_execution","id":"t","command":"pwd","exit_code":1}}'
echo '{"type":"turn.completed"}'
"#,
        false,
    )?;
    let outcome = case.run().await?;
    let phases = outcome
        .host
        .events
        .iter()
        .filter_map(|p| match p {
            Payload::ToolRichEvent(event) => Some((
                event.original_call.as_str(),
                event.call.as_str(),
                event.phase,
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    use ToolPhase::*;
    assert_eq!(
        phases,
        [
            ("t", "t", Started),
            ("f", "f", Started),
            ("f", "f#1", Started),
            ("f", "f", Completed),
            ("f", "f#1", Completed),
            ("t", "t", Failed)
        ]
    );
    assert!(
        outcome
            .host
            .events
            .iter()
            .any(|p| matches!(p,Payload::ToolRichEvent(event) if event.phase==ToolPhase::Failed))
    );
    assert!(
        !outcome
            .host
            .events
            .iter()
            .any(|p| matches!(p, Payload::Intent { .. } | Payload::ReceiptConfirmed(..)))
    );
    Ok(())
}

#[test]
fn one_shot_checks_cancellation_before_and_after_io() {
    let token = TurnCancel::default();
    let result = token.run_once(Duration::from_secs(1), async {
        token.cancel();
        Ok(())
    });
    assert_eq!(result, Err(Stale));
    assert_eq!(
        token.run_once(Duration::from_secs(1), async { Ok(()) }),
        Err(Denied)
    );
    let token = TurnCancel::default();
    assert_eq!(
        token.run_once(
            Duration::from_millis(5),
            std::future::pending::<Result<()>>()
        ),
        Err(AgentError::Timeout)
    );
}

#[tokio::test]
async fn chat_turn_reconciles_cumulative_then_final_usage_once() -> Test {
    let o=exchange(Api::OpenAiChat,200,r#"data: {"choices":[{"index":0,"delta":{"content":"a"}}],"usage":{"prompt_tokens":5,"completion_tokens":1}}

data: {"choices":[{"index":0,"delta":{"content":"b"},"finish_reason":"stop"}]}

data: {"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":2}}

data: [DONE]

"#).await?;
    assert_eq!(o.result?, Stop::Completed);
    assert_eq!(o.lane.state().emitted_visible_text(), "ab");
    let counters = o
        .host
        .events
        .iter()
        .filter_map(|p| match p {
            Payload::Usage { counts, basis, .. } => Some((*basis, counts.output)),
            _ => None,
        })
        .collect::<Vec<_>>();
    use c::CounterBasis::{Cumulative, Final};
    assert_eq!(counters, [(Cumulative, Some(1)), (Final, Some(2))]);
    assert_eq!(o.host.billable, (5, 2));
    Ok(())
}

#[tokio::test]
async fn messages_turn_appends_delta_after_initial_snapshot_once() -> Test {
    let o = exchange(
        Api::AnthropicMessages,
        200,
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":3,"output_tokens":0}}}

data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":"first"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":" second"}}

data: {"type":"content_block_stop","index":0}

data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}

data: {"type":"message_stop"}

"#,
    )
    .await?;
    assert_eq!(o.result?, Stop::Completed);
    assert!(o.host.events.windows(2).any(|pair|matches!(pair,[Payload::Snapshot(id,s),Payload::Delta(next,t)] if id==next && s=="first" && t==" second")));
    assert_eq!(o.lane.state().emitted_visible_text(), "first second");
    assert_eq!(o.host.billable, (3, 2));
    Ok(())
}
