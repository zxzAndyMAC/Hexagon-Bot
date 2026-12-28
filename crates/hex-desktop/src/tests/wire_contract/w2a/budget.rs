use super::stream::{Pipe, status};
use super::*;
use std::fmt::Write;

const LIMIT: usize = 65536;
const MIXED: &str = "界🙂\x00\x1b\r\n\"\\";

fn boundary<T: Serialize>(
    name: &str,
    frame: impl Fn(String) -> T,
    report: &mut String,
) -> Test<(T, T)> {
    let base = serde_json::to_vec(&frame(String::new()))?.len();
    let expanded = serde_json::to_vec(MIXED)?.len() - 2;
    let repeats = (LIMIT - base) / expanded;
    let padding = (LIMIT - base) % expanded;
    let text = MIXED.repeat(repeats) + &"x".repeat(padding);
    let raw = text.len();
    let at = frame(text.clone());
    let over = frame(text + "!");
    for (value, size) in [(&at, LIMIT), (&over, LIMIT + 1)] {
        let json = serde_json::to_vec(value)?;
        assert_eq!(json.len(), size);
        if size == LIMIT {
            let bytes = wire::encode(value).map_err(|_| "rejected limit")?;
            assert_eq!(&bytes[..4], &(LIMIT as u32).to_be_bytes());
            assert_eq!(&bytes[4..], json);
        } else {
            assert_eq!(wire::encode(value), Err(invalid()));
        }
    }
    writeln!(
        report,
        "{name} empty={base} raw={raw} escaped={} json={LIMIT} wire={} over={}",
        LIMIT - base,
        LIMIT + 4,
        LIMIT + 1
    )?;
    Ok((at, over))
}

async fn reject_large_reply(
    lane: Lane,
    request: ClientFrame,
    over: ServerFrame,
    expected: ProtocolError,
) -> Test {
    let m = mock()?;
    // W15-W2A: the client closes as soon as it sees an oversize
    // prefix. Sending its rejected body raced close (EPIPE on macOS).
    let (reply, server) = tokio::join!(lane.call(&m.peer, &request), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, request);
        io.write_u32(serde_json::to_vec(&over)?.len() as u32)
            .await?;
        assert_eq!(timeout(wire::LIMIT, io.read(&mut [0])).await??, 0);
        Test::Ok(())
    });
    server?;
    assert_eq!(reply, Err(expected));
    assert!(!m.peer.live());
    Ok(())
}

#[tokio::test]
async fn whole_utf8_envelopes_stop_at_64k() -> Test {
    let mut report = String::new();
    // P0-4 / INV-ADE-13: WritePtyInput enforces MAX_PTY_INPUT_BYTES (16,384 B) before dispatch,
    // while wire::encode still enforces the 65,536 B UDS frame hard limit on any frame.
    let (write, over) = boundary(
        "SendMessage",
        |text| ClientFrame::Command {
            request_id: "r".into(),
            command: C::SendMessage {
                retire_queued_item_id: None,
                session_id: "s".into(),
                text,
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        },
        &mut report,
    )?;
    let pty_at_limit = ClientFrame::Command {
        request_id: "r-pty".into(),
        command: input("a".repeat(MAX_PTY_INPUT_BYTES)),
    };
    let pty_over_limit = ClientFrame::Command {
        request_id: "r-pty".into(),
        command: input("a".repeat(MAX_PTY_INPUT_BYTES + 1)),
    };
    let m = mock()?;
    let d = desktop(&m);
    let ack = ServerFrame::CommandAck {
        request_id: "r".into(),
        result: A::MessageAccepted {
            session_id: "s".into(),
            user_entry_seq: 1.into(),
            dispatched_turn_ids: vec![],
        },
    };
    let pty_ack = ServerFrame::CommandAck {
        request_id: "r-pty".into(),
        result: A::PtyInputAccepted {
            pty_session_id: "p".into(),
            accepted_bytes: (MAX_PTY_INPUT_BYTES as u32).into(),
            lane: PtyInputLane::Express,
        },
    };
    let ((), server) = tokio::join!(
        async {
            assert_eq!(d.request(Lane::Command, over).await, Err(invalid()));
            assert_eq!(
                d.request(Lane::Command, pty_over_limit).await,
                Err(invalid())
            );
            assert!(m.peer.live());
            assert_eq!(
                d.request(Lane::Command, write.clone()).await,
                Ok(ack.clone())
            );
            assert_eq!(
                d.request(Lane::Command, pty_at_limit.clone()).await,
                Ok(pty_ack.clone())
            );
        },
        async {
            let mut io = m.accept(true).await?;
            // Oversize is rejected before a single prefix byte can be sent.
            assert_eq!(read(&mut io).await?, write);
            send(&mut io, &ack).await?;
            m.held.lock().await.push(io);
            let mut pty_io = m.accept(true).await?;
            assert_eq!(read(&mut pty_io).await?, pty_at_limit);
            send(&mut pty_io, &pty_ack).await?;
            m.held.lock().await.push(pty_io);
            Test::Ok(())
        }
    );
    server?;

    let (at, over) = boundary(
        "BrowserDiagnostics",
        |text| ServerFrame::QueryResult {
            request_id: "r".into(),
            result: diagnostics(text),
        },
        &mut report,
    )?;
    let q = ClientFrame::Query {
        request_id: "r".into(),
        query: diag_query(),
    };
    assert_eq!(exchange(&m, Lane::Query, &q, &at).await?, Ok(at));
    reject_large_reply(Lane::Query, q, over, invalid()).await?;

    // A typed hook outcome can itself carry a long explanation. Once
    // dispatched, an unreadable ACK must not be treated as a local refusal.
    let (at, over) = boundary(
        "ScmHookExecuted",
        |detail| ServerFrame::CommandAck {
            request_id: "r".into(),
            result: A::ScmHookExecuted {
                outcome: HookExecutionOutcome::OutcomeUnknown { detail },
            },
        },
        &mut report,
    )?;
    let hook = ClientFrame::Command {
        request_id: "r".into(),
        command: C::ExecuteApprovedScmHook {
            plan_id: "plan".into(),
            worktree_id: "tree".into(),
            expected_combined_digest: "a".repeat(64).into(),
            verified_identities: vec![],
            hooks_enabled_by_user: false,
        },
    };
    let fresh = mock()?;
    assert_eq!(exchange(&fresh, Lane::Command, &hook, &at).await?, Ok(at));
    reject_large_reply(Lane::Command, hook, over, bridge::unconfirmed()).await?;

    let (at, over) = boundary(
        "PtyOutput",
        |data| event("sub", 1, output(1, data)),
        &mut report,
    )?;
    let mut pipe = Pipe::open(&m, &d, pty(), "sub", None).await?;
    pipe.deliver(&at).await?;
    let mut plain = at;
    if let ServerFrame::StreamEvent {
        payload:
            StreamPayload::PtyOutput {
                event: PtyStreamEvent::OutputChunk { backpressure, .. },
            },
        ..
    } = &mut plain
    {
        *backpressure = None;
    }
    let no_notice = serde_json::to_vec(&plain)?.len();
    writeln!(
        report,
        "PtyOutput backpressure=null {no_notice}, notice costs {}",
        LIMIT - no_notice
    )?;
    // The header alone is enough. Do not race the peer closing its
    // subscription by also trying to write a rejected 64 KiB body.
    pipe.io
        .write_u32(serde_json::to_vec(&over)?.len() as u32)
        .await?;
    pipe.terminal(ServerFrame::Error {
        request_id: None,
        subscription_id: Some("sub".into()),
        error: invalid(),
    })
    .await?;
    assert!(m.peer.live());

    let (at, over) = boundary(
        "BrowserStatus",
        |reason| {
            let mut payload = status("s", "s");
            if let StreamPayload::BrowserStatus { event } = &mut payload {
                event.reason = Some(reason);
            }
            event("status", 1, payload)
        },
        &mut report,
    )?;
    let mut pipe = Pipe::open(&m, &d, browser(), "status", None).await?;
    pipe.deliver(&at).await?;
    pipe.io
        .write_u32(serde_json::to_vec(&over)?.len() as u32)
        .await?;
    pipe.terminal(ServerFrame::Error {
        request_id: None,
        subscription_id: Some("status".into()),
        error: invalid(),
    })
    .await?;
    record("frames.txt", report)
}

#[test]
fn png_is_a_length_only_never_a_pixel_channel() -> Test {
    let mut report = String::new();
    for size in [SafeU64::ZERO, 84210.into(), SafeU64::MAX] {
        let mut f = frame("s");
        f.png_byte_len = size;
        let mut payload = status("s", "s");
        if let StreamPayload::BrowserStatus { event } = &mut payload {
            event.latest_frame = Some(f.clone());
        }
        for (name, reply) in [
            (
                "capture",
                ServerFrame::CommandAck {
                    request_id: "r".into(),
                    result: A::BrowserFrameCaptured { frame: f.clone() },
                },
            ),
            (
                "summary",
                ServerFrame::QueryResult {
                    request_id: "r".into(),
                    result: S::BrowserFrameSummary {
                        session_id: "s".into(),
                        state: BrowserSessionLifecycleState::Ready,
                        frame: Some(f),
                    },
                },
            ),
            ("status", event("status", 1, payload)),
        ] {
            let bytes = wire::encode(&reply).map_err(|_| "summary")?;
            assert_eq!(serde_json::from_slice::<ServerFrame>(&bytes[4..])?, reply);
            let json = std::str::from_utf8(&bytes[4..])?;
            assert!(json.contains(&format!("\"png_byte_len\":{}", size.get())));
            assert_eq!(json.matches("png").count(), 1);
            writeln!(
                report,
                "{name} png_byte_len={} json={} wire={}",
                size.get(),
                json.len(),
                bytes.len()
            )?;
        }
    }
    record("summary.txt", report)
}
