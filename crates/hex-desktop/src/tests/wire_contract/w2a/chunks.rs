use super::*;
use serde_json::json;
use std::{
    fmt::Write,
    process::{Command, Stdio},
};

const SESSION: &str = "01960c1a-7b2e-7a11-8f30-1a2b3c4d5e91";
const SIZE: u32 = MAX_BROWSER_FRAME_CHUNK_BYTES as u32;

fn oracle() -> Command {
    let mut python = Command::new("python3");
    python.args(["-I", "-S", "tests/frame_png.py"]);
    python
}

fn png() -> Test<(u32, Vec<String>)> {
    let out = oracle().arg(SIZE.to_string()).output()?;
    assert!(out.status.success());
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn query(offset: u32, max: u32) -> Q {
    Q::ReadBrowserFrameChunk {
        session_id: SESSION.into(),
        sequence: 7.into(),
        offset: offset.into(),
        max_bytes: max.into(),
    }
}

fn chunk(offset: u32, total: u32, data: &str) -> S {
    let next = (offset + SIZE < total).then(|| (offset + SIZE).into());
    S::BrowserFrameChunk {
        session_id: SESSION.into(),
        sequence: 7.into(),
        mime_type: "image/png".into(),
        total_bytes: total.into(),
        offset: offset.into(),
        data_base64: data.into(),
        next_offset: next,
        done: next.is_none(),
    }
}

fn frames(id: RequestId, offset: u32, total: u32, part: &str) -> (ClientFrame, ServerFrame) {
    (
        ClientFrame::Query {
            request_id: id.clone(),
            query: query(offset, SIZE),
        },
        ServerFrame::QueryResult {
            request_id: id,
            result: chunk(offset, total, part),
        },
    )
}

#[tokio::test]
async fn persistent_png_slices_and_independent_stop_and_reads() -> Test {
    let (total, parts) = png()?;
    assert_eq!(parts.len(), 3);
    let m = mock()?;
    let d = Arc::new(desktop(&m));
    let mut w = watch(&m, 0, 1).await?;
    let key = Shortcut::mock(|_| true);
    w.apply(&key).await?;
    let ack = w.ack(17, true).await?;
    send(&mut w.io, &ack).await?;
    let slots = Arc::new(Semaphore::new(1));
    let mut reports = format!("png={total}\n");
    let mut stops = vec![];
    let mut reads = vec![];
    let mut chunks = None;
    let mut ordinary = None;
    for round in 0..12 {
        let mut assembled = vec![];
        let mut offset = 0;
        for part in &parts {
            let (request, reply) =
                frames(uuid::Uuid::now_v7().to_string().into(), offset, total, part);
            let bytes = wire::encode(&reply).map_err(|_| "encode")?;
            assert_eq!(bytes.len(), serde_json::to_vec(&reply)?.len() + 4);
            assert!(bytes.len() - 4 <= 52 * 1024);
            assert!(bytes.len() - 4 <= 65536);
            if round == 0 {
                writeln!(
                    reports,
                    "offset={offset} b64={} json={} wire={}",
                    part.len(),
                    bytes.len() - 4,
                    bytes.len()
                )?;
            }
            let state = d.clone();
            let call = request.clone();
            let task = tokio::spawn(async move { state.request(Lane::Query, call).await });
            let io = match &mut chunks {
                Some(io) => io,
                None => chunks.insert(m.accept(true).await?),
            };
            assert_eq!(read(io).await?, request);
            // Keep slot 0 occupied by a partial reply. Ordinary reads must
            // complete on slot 1, and the shortcut must use a fresh proof.
            let (head, tail) = bytes.split_at(bytes.len() / 2);
            io.write_all(head).await?;
            if ordinary.is_none() {
                let q = ClientFrame::Query {
                    request_id: "warm".into(),
                    query: diag_query(),
                };
                let r = ServerFrame::QueryResult {
                    request_id: "warm".into(),
                    result: diagnostics("warm".into()),
                };
                let (res, server) = tokio::join!(d.request(Lane::Query, q.clone()), async {
                    let mut reader = m.accept(true).await?;
                    assert_eq!(read(&mut reader).await?, q);
                    send(&mut reader, &r).await?;
                    Test::Ok(reader)
                });
                assert_eq!(res, Ok(r));
                ordinary = Some(server?);
            }
            let (stop, status) = tokio::join!(
                stream::measure_press(&m, &key, &slots),
                stream::read_status(&d, ordinary.as_mut().ok_or("reader")?, round)
            );
            stops.push(stop?.as_micros());
            reads.push(status?.as_micros());
            assert!(!task.is_finished());
            io.write_all(tail).await?;
            let received = task.await?.map_err(|_| "slice refused")?;
            assert_eq!(received, reply);
            let ServerFrame::QueryResult {
                result:
                    S::BrowserFrameChunk {
                        data_base64,
                        next_offset,
                        done,
                        ..
                    },
                ..
            } = received
            else {
                return Err("shape".into());
            };
            assembled.push(data_base64);
            if done {
                assert_eq!(assembled.len(), parts.len());
                break;
            }
            offset = next_offset.ok_or("no progress")?.get().try_into()?;
        }
        assert_eq!(assembled, parts);
        if round == 0 {
            let mut decoder = oracle().stdin(Stdio::piped()).spawn()?;
            serde_json::to_writer(decoder.stdin.take().ok_or("pipe")?, &assembled)?;
            assert!(decoder.wait()?.success());
        }
    }
    m.peer.end(wire::End::Shutdown);
    w.task.await?;
    stops.sort_unstable();
    reads.sort_unstable();
    writeln!(reports, "stop us {stops:?}\nread us {reads:?}")?;
    record("chunks.txt", reports)
}

#[tokio::test]
async fn chunk_pairing_rejects_wrong_identity_limits_and_non_progress() -> Test {
    let (total, parts) = png()?;
    let full = chunk(0, total, &parts[0]);
    let mut bad = vec![];
    for (field, value) in [
        ("session_id", json!("foreign")),
        ("sequence", json!(8)),
        ("offset", json!(1)),
        ("mime_type", json!("text/html")),
        ("mime_type", json!("image/svg+xml")),
        ("mime_type", json!("image/webp")),
        ("total_bytes", json!(SIZE - 1)),
        ("total_bytes", json!(SIZE)),
        ("next_offset", json!(null)),
        ("next_offset", json!(0)),
        ("next_offset", json!(SIZE - 1)),
        ("next_offset", json!(SIZE + 1)),
        ("done", json!(true)),
        ("data_base64", json!("")),
        ("data_base64", json!(parts[0].replace('=', "A"))),
    ] {
        let mut data = serde_json::to_value(&full)?;
        data[field] = value;
        bad.push(serde_json::from_value(data)?);
    }
    let mut jpeg = chunk(0, 5, "/9j//9k=");
    if let S::BrowserFrameChunk { mime_type, .. } = &mut jpeg {
        *mime_type = "image/jpeg".into();
    }
    assert!(pair::query(&query(0, SIZE), &jpeg));
    rpc::query_pair(query(0, SIZE), full, bad).await?;
    let final_byte = chunk(total - 1, total, "gg=="); // Last byte of the IEND CRC.
    let mut bad = vec![];
    for data in [
        "", "=g==", "g===", "gh==", "g_==", "gg=", "gg==\n", "ggA=", "ggAA",
    ] {
        bad.push(chunk(total - 1, total, data));
    }
    bad.push(chunk(total - 1, total + 1, "gg=="));
    rpc::query_pair(query(total - 1, 1), final_byte, bad).await?;
    // The protocol's serialization example at offset 65536 contains only
    // the eight signature bytes. It cannot finish a frame of 84210 bytes.
    assert!(!pair::query(
        &query(65536, SIZE),
        &chunk(65536, 84210, "iVBORw0KGgo=")
    ));
    let m = mock()?;
    let d = desktop(&m);
    for q in [
        query(0, 0),
        query(0, SIZE + 1),
        Q::ReadBrowserFrameChunk {
            session_id: SESSION.into(),
            sequence: 7.into(),
            offset: SafeU64::MAX,
            max_bytes: 1.into(),
        },
    ] {
        let req = ClientFrame::Query {
            request_id: "local".into(),
            query: q,
        };
        assert_eq!(d.request(Lane::Query, req).await, Err(invalid()));
    }
    assert!(
        timeout(Duration::from_millis(20), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn chunk_budget_counts_escaped_ids_and_rejects_retired_generation() -> Test {
    let (total, parts) = png()?;
    let (_, base) = frames("".into(), 0, total, &parts[0]);
    let len = serde_json::to_vec(&base)?.len();
    for size in [52 * 1024, 52 * 1024 + 1, 65536, 65537] {
        let id = format!("界\n{}", "a".repeat(size - len - 5));
        let (q, r) = frames(id.into(), 0, total, &parts[0]);
        assert_eq!(serde_json::to_vec(&r)?.len(), size);
        assert!(wire::encode(&q).is_ok());
        if size > 65536 {
            assert_eq!(wire::encode(&r), Err(invalid()));
            continue;
        }
        let expected = if size > 52 * 1024 {
            Err(invalid())
        } else {
            Ok(r.clone())
        };
        rpc::leg(Lane::Query, &q, Some(&r), expected).await?;
    }
    let m = mock()?;
    let d = desktop(&m);
    let (q, r) = frames("old".into(), 0, total, &parts[0]);
    let (res, server) = tokio::join!(d.request(Lane::Query, q.clone()), async {
        let mut io = m.accept(true).await?;
        assert_eq!(read(&mut io).await?, q);
        m.peer.end(wire::End::Lost);
        let _ = send(&mut io, &r).await;
        Test::Ok(())
    });
    server?;
    assert_eq!(res, Err(unavailable()));
    Ok(())
}

#[tokio::test]
async fn reopened_frame_not_found_then_sequence_two_on_same_peer() -> Test {
    let (total, parts) = png()?;
    let m = mock()?;
    let d = desktop(&m);
    let mut socket = None;
    for sequence in [1_u32, 2] {
        let id = RequestId::from(uuid::Uuid::now_v7().to_string());
        let (mut req, mut reply) = frames(id.clone(), 0, total, &parts[0]);
        if let ClientFrame::Query {
            query: Q::ReadBrowserFrameChunk { sequence: s, .. },
            ..
        } = &mut req
        {
            *s = sequence.into();
        }
        if let ServerFrame::QueryResult {
            result: S::BrowserFrameChunk { sequence: s, .. },
            ..
        } = &mut reply
        {
            *s = sequence.into();
        }
        let expected = if sequence == 1 {
            let error = ProtocolError::new(ErrorCode::NotFound, "NotFound");
            reply = ServerFrame::Error {
                request_id: Some(id),
                subscription_id: None,
                error: error.clone(),
            };
            Err(error)
        } else {
            Ok(reply.clone())
        };
        let (actual, server) = tokio::join!(d.request(Lane::Query, req.clone()), async {
            let io = match &mut socket {
                Some(io) => io,
                None => socket.insert(m.accept(true).await?),
            };
            assert_eq!(read(io).await?, req);
            send(io, &reply).await
        });
        server?;
        assert_eq!(actual, expected);
        assert!(m.peer.live());
    }
    Ok(())
}
