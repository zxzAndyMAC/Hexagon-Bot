use super::*;
use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    store::Store,
    transport::DraftOrigin,
};
fn origin(root: &Path, id: &DraftId) -> Test<DraftOrigin> {
    let store = Store::open(root)?;
    let gate = AuthGate::new([9; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([9; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let scope = uuid::Uuid::parse_str(id.as_str())?;
    let issue = |op| gate.issue(&s, scope, op, Duration::from_secs(1));
    assert!(
        store
            .draft_origin(&gate, &s, issue(Op::Write)?, id)
            .is_err()
    );
    Ok(store.draft_origin(&gate, &s, issue(Op::Read)?, id)?)
}
#[test]
fn offline_origin_survives_restart() -> Test {
    let h = tempfile::tempdir()?;
    let d = Daemon::launch(h.path(), false)?;
    let id = d.client()?.draft(ComposeDraftKind::Bot)?.draft_id;
    d.stop()?;
    assert!(matches!(
        origin(&h.path().join(".hexagon/v2/run"), &id)?,
        DraftOrigin::OfflineTemplate { .. }
    ));
    Ok(())
}
use serde_json::{Value, json};
use std::net::{TcpListener, TcpStream};
pub(super) fn boot(home: &Path, providers: Value) -> Test<Daemon> {
    let root = home.join(".hexagon/v2/run");
    std::fs::create_dir_all(root.parent().ok_or("parent")?)?;
    let child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&root)
        .arg("--loopback-v1")
        .env_clear()
        .env("HOME", home)
        .env("TMPDIR", std::env::temp_dir())
        .stdin(Stdio::piped())
        .spawn()?;
    let mut d = Daemon(child, root.join("daemon.sock"));
    let mut input = d.0.stdin.take().ok_or("stdin")?;
    input.write_all(&[42; 32])?;
    input.write_all(&serde_json::to_vec(&providers)?)?;
    Ok(d)
}
pub(super) fn direct(server: &TcpListener) -> Test<Value> {
    Ok(
        json!({"id":uuid::Uuid::now_v7(),"model":"demo-chat","api":"chat","address":server.local_addr()?,"composer":true}),
    )
}
pub(super) fn configure(c: &mut Peer, list: &[Value]) -> Test<SessionId> {
    let R::BackendList { backends } = c.query(Q::ListBackends { kind_filter: None })? else {
        return Err("scan".into());
    };
    let slots = list
        .iter()
        .map(|p| {
            let id = BackendId::new(p["id"].as_str().unwrap_or_default());
            assert!(
                backends
                    .iter()
                    .any(|b| b.backend_id == id && b.capabilities.streaming)
            );
            FallbackSlot {
                backend_id: id,
                model_id: p["model"].as_str().unwrap_or_default().into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }
        })
        .collect();
    let chain = c.chains()?.remove(0);
    c.cmd(C::UpsertFallbackChain {
        chain_id: Some(chain.chain_id),
        name: "Online".into(),
        shared: true,
        slots,
    })?;
    c.direct()
}

// An explicit NativeProfile has no inference lease. Only a fresh read may
// reach its transport after binding a workspace.
pub(super) fn read_only_native(c: &mut Peer, route: &Value) -> Test<SessionId> {
    let id = configure(c, std::slice::from_ref(route))?;
    let mode = SessionPermissionMode::ReadOnlyPlan;
    assert_eq!(
        c.cmd(C::SetSessionPermissionMode {
            session_id: id.clone(),
            mode,
            host_approval_receipt_id: None,
        })?,
        A::SessionPermissionModeUpdated {
            session_id: id.clone(),
            mode
        }
    );
    Ok(id)
}

pub(super) fn accept(listener: &TcpListener) -> Test<TcpStream> {
    Ok(accept_body(listener)?.0)
}
pub(super) fn accept_body(listener: &TcpListener) -> Test<(TcpStream, String)> {
    listener.set_nonblocking(true)?;
    let start = Instant::now();
    let mut io = loop {
        if let Ok((io, _)) = listener.accept() {
            break io;
        }
        if start.elapsed() > Duration::from_secs(3) {
            return Err("no request".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut headers = vec![];
    while !headers.ends_with(b"\r\n\r\n") && headers.len() < 8192 {
        let mut b = [0];
        io.read_exact(&mut b)?;
        headers.push(b[0]);
    }
    let headers = String::from_utf8(headers)?.to_lowercase();
    assert!(headers.contains("fixture-only-canary"));
    let n = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .ok_or("length")?
        .parse::<usize>()?;
    let mut buf = vec![0; n];
    io.read_exact(&mut buf)?;
    Ok((io, String::from_utf8(buf)?))
}
pub(super) fn headers(io: &mut TcpStream) -> Test {
    io.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
    )?;
    Ok(())
}
pub(super) fn delta(io: &mut TcpStream, v: Value) -> Test {
    write!(
        io,
        "data: {}\n\n",
        json!({"choices":[{"index":0,"delta":v}]})
    )?;
    Ok(())
}
pub(super) fn done(io: &mut TcpStream) -> Test {
    io.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":4}}\n\ndata: [DONE]\n\n")?;
    Ok(())
}
pub(super) fn totals(c: &mut Peer) -> Test<UsageKpiSummary> {
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    Ok(report.kpi)
}
#[test]
fn v414_sec5_direct_llm_unconfirmed_suffix_stays_private() -> Test {
    for (first, last) in [
        ("fixture-only-", "canary"),
        ("password=fix", "turecredential"),
        ("aB3dE9fG2hJ5kL8mN1pQ4rS7tU0v", "W3xY"),
        ("Hexagon-v2.0.1-darwin-arm64.t", ""),
    ] {
        let h = tempfile::tempdir()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        let list = vec![direct(&l)?];
        let d = boot(h.path(), json!(list))?;
        let mut c = d.client()?;
        let id = configure(&mut c, &list)?;
        let mut p = d.client()?;
        p.sub("guard", timeline(&id), None)?;
        c.chat(&id, "Check synthetic response")?;
        let mut io = accept(&l)?;
        headers(&mut io)?;
        delta(&mut io, json!({"content":first}))?;
        std::thread::sleep(Duration::from_millis(100));
        if !last.is_empty() {
            let _ = delta(&mut io, json!({"content":last}));
        }
        let _ = done(&mut io);
        let events = p.turn("guard", 1)?;
        assert!(
            matches!(events.last(), Some(StreamDeltaEvent::TurnFailed { .. })),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, StreamDeltaEvent::TextDelta { .. })),
            "{events:?}"
        );
        d.stop()?;
    }
    Ok(())
}

#[test]
fn v414_sec5_direct_llm_every_filename_cut() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let mut p = d.client()?;
    p.sub("cuts", timeline(&id), None)?;
    let mut seq = 1;
    for value in [
        "Hexagon-v2.0.1-darwin-arm64.tar.gz",
        "QA413-red-blue-check-1798701560167",
    ] {
        c.chat(&id, "Show release files")?;
        let mut io = accept(&l)?;
        headers(&mut io)?;
        for cut in 1..value.len() {
            for part in [&value[..cut], &value[cut..], " "] {
                delta(&mut io, json!({"content":part}))?;
            }
        }
        done(&mut io)?;
        let mut events = vec![];
        for _ in 0..3 * value.len() + 2 {
            let StreamPayload::SessionDelta { delta } = p.event("cuts", seq)? else {
                return Err("topic".into());
            };
            seq += 1;
            let end = matches!(
                delta,
                StreamDeltaEvent::TurnCompleted { .. } | StreamDeltaEvent::TurnFailed { .. }
            );
            events.push(delta);
            if end {
                break;
            }
        }
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                StreamDeltaEvent::TextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, format!("{value} ").repeat(value.len() - 1));
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    d.stop()
}

#[test]
fn authenticated_live_incremental_before_terminal_and_usage() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("live", timeline(&id), None)?;
    c.chat(&id, "Give a greeting")?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    delta(&mut io, json!({"reasoning_content":"consider"}))?;
    delta(&mut io, json!({"content":"hello"}))?;
    assert!(matches!(
        p.event("live", 1)?,
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnStarted { .. }
        }
    ));
    assert!(
        matches!(p.event("live",2)?,StreamPayload::SessionDelta{delta:StreamDeltaEvent::ReasoningDelta{delta,..}} if delta=="consider")
    );
    assert!(
        matches!(p.event("live",3)?,StreamPayload::SessionDelta{delta:StreamDeltaEvent::TextDelta{delta,..}} if delta=="hello")
    );
    done(&mut io)?;
    assert!(
        matches!(p.turn("live",4)?.last(),Some(StreamDeltaEvent::TurnCompleted{output_tokens,..}) if output_tokens.get()==4)
    );
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 4);
    d.stop()
}
fn quota(io: &mut TcpStream, code: u16) -> Test {
    write!(
        io,
        "HTTP/1.1 {code} Error\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"error\":{{\"code\":\"insufficient_quota\"}}}}"
    )?;
    if let Err(err) = io.shutdown(std::net::Shutdown::Write)
        && !matches!(
            err.kind(),
            std::io::ErrorKind::NotConnected | std::io::ErrorKind::InvalidInput
        )
    {
        return Err(err.into());
    }
    Ok(())
}
#[test]
fn real_quota_switch_commits_target_and_watermark() -> Test {
    for code in [429, 529] {
        let h = tempfile::tempdir()?;
        let first = TcpListener::bind("127.0.0.1:0")?;
        let second = TcpListener::bind("127.0.0.1:0")?;
        let list = vec![direct(&first)?, direct(&second)?];
        let d = boot(h.path(), json!(list))?;
        let mut c = d.client()?;
        let mut p = d.client()?;
        let id = configure(&mut c, &list)?;
        p.sub("live", timeline(&id), None)?;
        c.chat(&id, "Test transfer")?;
        quota(&mut accept(&first)?, code)?;
        let mut io = accept(&second)?;
        headers(&mut io)?;
        delta(&mut io, json!({"content":"next"}))?;
        done(&mut io)?;
        let events = p.turn("live", 1)?;
        assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::Switchover{trace,..} if trace.reason==SwitchoverReason::QuotaExhausted&&trace.handoff_used&&trace.synced_through_seq.is_some()&&trace.to_attempt_epoch.get()==trace.from_attempt_epoch.get()+1)));
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        assert_eq!(totals(&mut c)?.total_output_tokens.get(), 4);
        d.stop()?;
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        let scalar = |query| db.query_row(query, [], |r| r.get::<_, i64>(0));
        assert_eq!(
            scalar("SELECT count(*) FROM attempts WHERE fenced=1 AND status='fenced'")?,
            1
        );
        assert_eq!(scalar("SELECT count(*) FROM attempts")?, 2);
        assert_eq!(
            scalar(
                "SELECT count(*) FROM canonical_events e JOIN command_receipts r
          ON r.session=e.session_id AND r.seq=e.seq JOIN outbox_effects o USING(command)
          JOIN resume_checkpoints c USING(command) WHERE c.state='completed' AND e.kind=o.kind"
            )?,
            4
        );
        assert_eq!(scalar("SELECT count(*) FROM backend_bindings b JOIN wire_imports_v1 i
          ON b.synced_through_seq=i.through_seq JOIN wire_handoff_v1 h ON h.id=i.id AND h.seal=i.seal")?,1);
    }
    Ok(())
}
fn proposal() -> Value {
    json!({"members":[{"name":"Pilot","soul":"Plan my trip"}],"rationale":"Itinerary ready"})
}
#[test]
fn background_draft_opens_before_deadline_on_loopback() -> Test {
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = direct(&server)?;
    let daemon = boot(home.path(), json!([route]))?;
    let mut client = daemon.client()?;
    let goal = "Plan a walking tour";
    let A::ComposeDraftStarted { draft_id } = client.cmd(compose_request(goal))? else {
        return Err("draft".into());
    };
    // An expired OpenSpec stops compose_blocking before the first HTTP request.
    let (mut io, body) = accept_body(&server)?;
    let request: Value = serde_json::from_str(&body)?;
    assert_eq!(request["model"], route["model"]);
    assert!(request["messages"].to_string().contains(goal));
    client.cmd(C::CancelComposerDraft { draft_id })?;
    closed(&mut io)?;
    daemon.stop()
}
#[test]
fn model_draft_stream_source_and_accounting() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let route = direct(&l)?;
    let d = boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("Plan my trip"))? else {
        return Err("start".into());
    };
    p.sub("draft", draft_topic(&draft_id), None)?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    let body = proposal().to_string();
    delta(&mut io, json!({"content":&body[..20]}))?;
    assert!(
        matches!(p.event("draft",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftDelta{partial,..}} if !partial.complete && partial.bots.is_empty() && !partial.rationale.contains("Pilot"))
    );
    delta(&mut io, json!({"content":&body[20..]}))?;
    done(&mut io)?;
    let mut ready = false;
    for n in 2..=3 {
        if let StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftReady { draft, .. },
        } = p.event("draft", n)?
        {
            assert_eq!(draft.bots[0].display_name, "Pilot");
            assert_eq!(
                draft.bots[0].tool_permissions,
                ToolPermissionProfile::ReadOnly
            );
            ready = true;
            break;
        }
    }
    assert!(ready);
    assert_eq!(c.bots()?.len(), 1);
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 4);
    d.stop()?;
    assert!(
        matches!(origin(&h.path().join(".hexagon/v2/run"),&draft_id)?,DraftOrigin::Fixture{backend_id,..} if backend_id.as_str()==route["id"])
    );
    Ok(())
}
// The production L2 composition API gets an inspected installation and a
// one-use grant. The integration executable supplies only a private HOME.
#[test]
fn native_child_entry() -> Test {
    let Some(path) = std::env::var_os("HEX_ISOLATED_NATIVE_CHILD") else {
        return Ok(());
    };
    let home = PathBuf::from(path);
    let (id, agent): (uuid::Uuid, hex_daemon::platform::Agent) =
        serde_json::from_reader(std::io::stdin())?;
    let pin = hex_daemon::platform::inspect(
        agent,
        &home,
        std::ffi::OsStr::new(""),
        id.try_into()?,
        1,
        None,
    )?
    .selected()?
    .pin();
    let gate = AuthGate::new([9; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([9; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    let permit = gate.issue(&s, id, Op::Run, Duration::from_secs(10))?;
    let dir = home.clone();
    let probe = std::sync::Arc::new(move || {
        let reason = std::fs::read_to_string(dir.join("invalid-probe")).unwrap_or_default();
        // The ACP fixture has processed initialize when the next outbound
        // message reaches the readiness probe. The original lease is still live.
        let after_start = reason == "after-initialize" && dir.join("native-start").is_file();
        if reason == "barrier" || after_start {
            if after_start || dir.join("prepared").is_file() {
                std::fs::write(dir.join("at-dispatch"), [])?;
                let t = Instant::now();
                while !dir.join("release").is_file() {
                    if t.elapsed() > Duration::from_secs(4) {
                        return Err(hex_daemon::Error::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            } else {
                std::fs::write(dir.join("prepared"), [])?;
            }
        }
        if reason == "unknown" {
            return Err(hex_daemon::Error::Denied);
        }
        Ok(hex_daemon::transport::NativeEvidence {
            pin,
            version: if reason == "version" {
                "0.0.1"
            } else {
                "1.0.0"
            }
            .into(),
            observed: if reason == "stale" {
                Instant::now() - Duration::from_secs(60)
            } else {
                Instant::now()
            },
            auth: if reason == "signed-out" {
                hex_agent::Auth::SignedOut
            } else {
                hex_agent::Auth::Authenticated
            },
            session_ready: if reason == "session" {
                hex_agent::Ready::Unknown
            } else {
                hex_agent::Ready::Ready
            },
            protocol: if agent == hex_daemon::platform::Agent::Agy {
                hex_core::ProtocolAxis::Acp
            } else {
                hex_core::ProtocolAxis::Cli
            },
        })
    });
    use hex_agent::cli_selection::{Evidence, Product, Target};
    let evidence = if home.join("with-selection").is_file() {
        Some(Evidence {
            target: Target {
                product: Product::Codex,
                version: "1.0.0",
                binary: hex_core::sha256(&std::fs::read(home.join(".local/bin/codex"))?),
                model: "native",
            },
            levels: &[hex_agent::EffortLevel::High],
        })
    } else {
        None
    };
    let profile = hex_daemon::transport::NativeProfile {
        id,
        agent,
        pin,
        approved_version: "1.0.0".into(),
        probe,
    };
    let root = home.join(".hexagon/v2/run");
    if let Some(selection) = evidence.as_ref()
        && home.join("observe-native").is_file()
    {
        let until = if home.join("expired-vision").is_file() {
            1
        } else {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis() as u64
                + 300_000
        };
        let host = hex_daemon::transport::HostServices::default().with_codex_vision(
            BackendId::new(id.to_string()),
            pin,
            "1.0.0".into(),
            "native".into(),
            until,
        )?;
        hex_daemon::transport::serve_native_host(
            &root,
            [42; 32],
            &gate,
            &s,
            permit,
            (profile, Some(selection)),
            host,
        )?;
    } else {
        hex_daemon::transport::serve_native_with_selection(
            &root,
            [42; 32],
            &gate,
            &s,
            permit,
            profile,
            evidence.as_ref(),
        )?;
    }
    Ok(())
}
pub(super) fn native(h: &Path, agent: hex_daemon::platform::Agent) -> Test<(Daemon, Value)> {
    let id = uuid::Uuid::now_v7();
    std::fs::create_dir_all(h.join(".local/bin"))?;
    assert!(
        Command::new("rustc")
            .args([
                "--edition=2024",
                "-Cstrip=symbols",
                if h.join("observe-native").exists() {
                    "tests/wire/p2_c/native_fixture.rs"
                } else {
                    "tests/fixture/live.rs"
                },
                "-o"
            ])
            .arg(h.join(".local/bin").join(agent.binary()))
            .status()?
            .success()
    );
    let root = h.join(".hexagon/v2/run");
    std::fs::create_dir_all(root.parent().ok_or("root")?)?;
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", "live::native_child_entry"])
        .env_clear()
        .env("HOME", h)
        .env("HEX_ISOLATED_NATIVE_CHILD", h)
        .env("TMPDIR", std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let mut d = Daemon(child, root.join("daemon.sock"));
    d.0.stdin
        .take()
        .ok_or("stdin")?
        .write_all(&serde_json::to_vec(&(id, agent))?)?;
    Ok((d, json!({"id":id,"model":"native"})))
}
#[test]
fn pinned_codex_and_acp_stream_from_real_children() -> Test {
    use hex_daemon::platform::Agent;
    for engine in [Agent::Codex, Agent::Agy] {
        let h = tempfile::tempdir()?;
        let (d, route) = native(h.path(), engine)?;
        let mut c = d.client()?;
        let mut p = d.client()?;
        let id = configure(&mut c, &[route])?;
        p.sub("native", timeline(&id), None)?;
        c.chat(&id, "Answer")?;
        let events = p.turn("native", 1)?;
        assert!(
            events.iter().any(
                |e| matches!(e,StreamDeltaEvent::TextDelta{delta,..} if delta=="native hello")
            )
        );
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        d.stop()?;
    }
    Ok(())
}
#[test]
fn partial_duplicate_usage_then_cancelled_draft_is_billed_once() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let route = direct(&l)?;
    let d = boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("A useful assistant"))? else {
        return Err("start".into());
    };
    p.sub("draft", draft_topic(&draft_id), None)?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    for _ in 0..2 {
        io.write_all(b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":3,\"prompt_tokens_details\":{\"cached_tokens\":5}}}\n\n")?;
    }
    delta(&mut io, json!({"content":"partial"}))?;
    assert!(matches!(
        p.event("draft", 1)?,
        StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftDelta { .. }
        }
    ));
    // Wait for the confirmed sample, independent of worker scheduling.
    let start = Instant::now();
    while totals(&mut c)?.total_output_tokens.get() != 3 {
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    for _ in 0..2 {
        c.cmd(C::CancelComposerDraft {
            draft_id: draft_id.clone(),
        })?;
    }
    assert!(
        matches!(p.event("draft",2)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftFailed{error,..}} if error.code==ErrorCode::UserCancelled)
    );
    let _ = done(&mut io);
    let kpi = totals(&mut c)?;
    assert_eq!(
        (
            kpi.total_input_tokens.get(),
            kpi.total_output_tokens.get(),
            kpi.total_cache_read_tokens.get()
        ),
        (8, 3, 5)
    );
    assert_eq!(kpi.cache_hit_ratio, 0.625);
    assert_eq!(kpi.live_tok_per_sec, 0.);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(totals(&mut d.client()?)?.total_output_tokens.get(), 3);
    d.stop()
}
#[test]
fn native_unknown_write_blocks_replay_even_after_restart() -> Test {
    let h = tempfile::tempdir()?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &[route])?;
    p.sub("native", timeline(&id), None)?;
    c.chat(&id, "Unknown operation")?;
    let events = p.turn("native", 1)?;
    assert!(events.iter().any(|e|matches!(e,StreamDeltaEvent::ToolEvent{receipt,..} if receipt.status==ToolExecutionStatus::OutcomeUnknown)));
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnFailed {
            failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
            ..
        })
    ));
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(
        d.client()?.call(send_text(&id, "repeat"))?,
        Err(ErrorCode::UnknownSideEffectInFlight)
    );
    d.stop()
}
#[test]
fn live_tool_proposals_are_deduplicated_without_dispatch() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("live", timeline(&id), None)?;
    c.chat(&id, "Count these words")?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    for i in 0..2 {
        delta(
            &mut io,
            json!({"tool_calls":[{"index":i,"id":format!("read{i}"),"type":"function","function":{"name":"count","arguments":"{}"}}]}),
        )?;
    }
    io.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n")?;
    let events = p.turn("live", 1)?;
    assert_eq!(events.iter().filter(|e|matches!(e,StreamDeltaEvent::ToolEvent{receipt,..} if receipt.status==ToolExecutionStatus::Failed&&receipt.summary.contains("not dispatched"))).count(),1);
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    d.stop()
}
fn closed(io: &mut TcpStream) -> Test {
    if let Err(err) = io.set_read_timeout(Some(Duration::from_secs(2))) {
        if matches!(
            err.kind(),
            std::io::ErrorKind::InvalidInput | std::io::ErrorKind::NotConnected
        ) {
            return Ok(());
        }
        return Err(err.into());
    }
    let mut byte = [0];
    match io.read(&mut byte) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::NotConnected
                    | std::io::ErrorKind::InvalidInput
            ) => {}
        _ => return Err("not closed".into()),
    }
    Ok(())
}
#[test]
fn cancel_before_headers_prevents_followup_and_clears_queue() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("live", timeline(&id), None)?;
    let tid = c.chat(&id, "Before headers")?.remove(0);
    let mut io = accept(&l)?;
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id: tid,
    })?;
    closed(&mut io)?;
    let events = p.turn("live", 1)?;
    assert!(matches!(
        events.as_slice(),
        [
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::TurnCancelled { .. }
        ]
    ));
    assert!(!c.load(&id)?.summary.is_running);
    let A::ComposeDraftStarted { draft_id: first } = c.cmd(compose_request("First"))? else {
        return Err("start".into());
    };
    let mut draft = accept(&l)?;
    let A::ComposeDraftStarted { draft_id: second } = c.cmd(compose_request("Second"))? else {
        return Err("queue".into());
    };
    for draft_id in [second, first] {
        for _ in 0..2 {
            c.cmd(C::CancelComposerDraft {
                draft_id: draft_id.clone(),
            })?;
        }
    }
    closed(&mut draft)?;
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 0);
    d.stop()?;
    assert!(l.accept().is_err());
    Ok(())
}
#[test]
fn malformed_draft_never_releases_member_or_private_text() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let d = boot(h.path(), json!([direct(&l)?]))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("A bot"))? else {
        return Err("start".into());
    };
    p.sub("bad", draft_topic(&draft_id), None)?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    delta(
        &mut io,
        json!({"content":"{\"members\":[{\"name\":\"PRIVATE\",\"soul\":\"private\"}],\"extra\":true}"}),
    )?;
    done(&mut io)?;
    assert!(
        matches!(p.event("bad",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftDelta{partial,..}} if partial.bots.is_empty()&&!partial.rationale.contains("PRIVATE"))
    );
    assert!(matches!(
        p.event("bad", 2)?,
        StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftFailed { .. }
        }
    ));
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 4);
    d.stop()
}
#[test]
fn cancel_successor_before_first_frame_does_not_restart() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("switch", timeline(&id), None)?;
    let tid = c.chat(&id, "Switch then cancel")?.remove(0);
    quota(&mut accept(&l)?, 429)?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id: tid,
    })?;
    closed(&mut io)?;
    let events = p.turn("switch", 1)?;
    assert!(matches!(
        events.as_slice(),
        [
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::Switchover { .. },
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::TurnCancelled { .. }
        ]
    ));
    assert!(totals(&mut c)?.primary_quota.is_none());
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let snap = d.client()?.load(&id)?;
    // Snapshot sequence counts committed entries. Stream sequence counts deltas.
    assert_eq!(snap.head_seq.get(), 2);
    let mut replay = d.client()?;
    replay.sub("replay", timeline(&id), None)?;
    assert_eq!(replay.turn("replay", 1)?, events);
    assert!(!snap.summary.is_running);
    assert!(l.accept().is_err());
    d.stop()
}
#[test]
fn switch_rollback_never_publishes_or_starts_target() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("fail", timeline(&id), None)?;
    c.chat(&id, "Rollback")?;
    let mut io = accept(&l)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TRIGGER inject BEFORE INSERT ON outbox_effects WHEN NEW.kind='live_switch' BEGIN SELECT RAISE(ABORT,'injected failure'); END")?;
    quota(&mut io, 429)?;
    assert!(
        matches!(p.turn("fail",1)?.as_slice(),[StreamDeltaEvent::TurnStarted{attempt_epoch:a,..},StreamDeltaEvent::TurnFailed{attempt_epoch:b,..}] if a==b)
    );
    db.execute_batch("DROP TRIGGER inject")?;
    for query in [
        "SELECT count(*) FROM attempts WHERE status='fenced'",
        "SELECT count(*) FROM wire_handoff_v1",
        "SELECT count(*) FROM backend_bindings",
        "SELECT count(*) FROM wire_imports_v1",
        "SELECT count(*) FROM canonical_events WHERE kind IN ('live_cancel','live_switch')",
        "SELECT count(*) FROM outbox_effects WHERE kind IN ('live_cancel','live_switch')",
    ] {
        assert_eq!(
            db.query_row(query, [], |r| r.get::<_, i64>(0))?,
            0,
            "{query}"
        );
    }
    drop(db);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert!(!d.client()?.load(&id)?.summary.is_running);
    assert!(l.accept().is_err());
    d.stop()
}

fn pair(c: &mut Peer) -> Test<SessionId> {
    let member = c.bots()?.remove(0);
    let A::BotSaved { bot } = c.cmd(C::UpsertBot {
        bot_id: None,
        display_name: "Analyst".into(),
        color_token: "accent".into(),
        soul_markdown: "Plan checks".into(),
        fallback_chain_id: member.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::ReadOnly,
        default_workspace_id: None,
        capability_overrides: None,
        look_around: None,
    })?
    else {
        return Err("member".into());
    };
    let A::GroupSaved { group } = c.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "Pair".into(),
        color_token: "accent".into(),
        member_bot_ids: vec![member.bot_id, bot.bot_id],
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
            max_bot_hops: 3,
        },
    })?
    else {
        return Err("group".into());
    };
    let id = c.create(SessionTarget::GroupChat {
        group_id: group.group_id,
    })?;
    Ok(id)
}

#[test]
fn quota_changes_only_one_group_lane_and_anthropic_usage_is_normalized() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let mut list = vec![direct(&l)?, direct(&b)?];
    list[1]["api"] = json!("anthropic");
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    configure(&mut c, &list)?;
    let id = pair(&mut c)?;
    p.sub("group", timeline(&id), None)?;
    assert_eq!(c.chat(&id, "Propose tests")?.len(), 2);
    let mut one = accept(&l)?;
    let mut two = accept(&l)?;
    quota(&mut one, 429)?;
    let mut next = accept(&b)?;
    headers(&mut two)?;
    delta(&mut two, json!({"content":"primary"}))?;
    done(&mut two)?;
    headers(&mut next)?;
    for event in [
        json!({"type":"message_start","message":{"usage":{"input_tokens":6,"output_tokens":1,"cache_read_input_tokens":4}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"backup"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ] {
        write!(next, "data: {event}\n\n")?;
    }
    let mut events = p.turn("group", 1)?;
    events.extend(p.turn("group", events.len() as u64 + 1)?);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
            .count(),
        1
    );
    let completed: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let StreamDeltaEvent::TurnCompleted {
                attempt_epoch,
                bot_id,
                ..
            } = e
            {
                Some((attempt_epoch, bot_id))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(completed.len(), 2);
    assert_ne!(completed[0].0, completed[1].0);
    assert_ne!(completed[0].1, completed[1].1);
    let kpi = totals(&mut c)?;
    assert_eq!(
        (
            kpi.total_input_tokens.get(),
            kpi.total_output_tokens.get(),
            kpi.total_cache_read_tokens.get()
        ),
        (18, 9, 4)
    );
    assert!(kpi.primary_quota.is_none());
    assert_eq!(kpi.live_tok_per_sec, 0.);
    d.stop()
}
#[test]
fn composer_opt_out_stays_offline_and_does_not_replace_future_authorization() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut r = direct(&l)?;
    r["composer"] = json!(false);
    let d = boot(h.path(), json!([r]))?;
    d.client()?.draft(ComposeDraftKind::Bot)?;
    d.stop()?;
    l.set_nonblocking(true)?;
    assert!(l.accept().is_err());
    r["composer"] = json!(true);
    let d = boot(h.path(), json!([r]))?;
    let mut c = d.client()?;
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("A bot"))? else {
        return Err("draft".into());
    };
    let mut io = accept(&l)?;
    c.cmd(C::CancelComposerDraft { draft_id })?;
    closed(&mut io)?;
    d.stop()
}

#[test]
fn group_draft_validated_members_and_cancel_are_serialized() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let d = boot(h.path(), json!([direct(&l)?]))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let A::ComposeDraftStarted { draft_id } = c.cmd(C::StartComposeDraft {
        request: ComposeDraftRequest {
            prompt: "Review team".into(),
            preferred_kind: Some(ComposeDraftKind::Group),
            workspace_scope_id: None,
            preferred_backend_id: None,
        },
    })?
    else {
        return Err("group".into());
    };
    p.sub("group", draft_topic(&draft_id), None)?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    let members = (0..12)
        .map(|i| json!({"name":format!("Role {i}"),"soul":"Review changes"}))
        .collect::<Vec<_>>();
    let body = json!({"title":"Reviewers","members":members,"rationale":"Independent reviews"})
        .to_string();
    delta(&mut io, json!({"content":body}))?;
    assert!(
        matches!(p.event("group",1)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftDelta{partial,..}} if partial.bots.is_empty())
    );
    done(&mut io)?;
    assert!(
        matches!(p.event("group",2)?,StreamPayload::ComposeDraft{event:ComposeDraftStreamEvent::DraftDelta{partial,..}} if partial.bots.len()==1)
    );
    c.cmd(C::CancelComposerDraft {
        draft_id: draft_id.clone(),
    })?;
    let mut failed = None;
    for n in 3..=15 {
        match p.event("group", n)? {
            StreamPayload::ComposeDraft {
                event: ComposeDraftStreamEvent::DraftFailed { error, .. },
            } => {
                assert_eq!(error.code, ErrorCode::UserCancelled);
                failed = Some(n);
                break;
            }
            StreamPayload::ComposeDraft {
                event: ComposeDraftStreamEvent::DraftDelta { partial, .. },
            } => assert_eq!(partial.bots.len(), n as usize - 1),
            StreamPayload::ComposeDraft {
                event: ComposeDraftStreamEvent::DraftReady { draft, .. },
            } => assert_eq!(draft.bots.len(), 12),
            _ => return Err("unexpected event".into()),
        }
    }
    c.cmd(C::CancelComposerDraft {
        draft_id: draft_id.clone(),
    })?;
    assert_draft_head(
        &mut c,
        &draft_id,
        failed.ok_or("missing cancellation")? as u32,
    )?;
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 4);
    assert_eq!(c.bots()?.len(), 1);
    d.stop()
}
#[test]
fn partial_response_and_bare_throttle_never_fall_back_to_demo() -> Test {
    for partial in [true, false] {
        let h = tempfile::tempdir()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        let list = vec![direct(&l)?, direct(&l)?];
        let d = boot(h.path(), json!(list))?;
        let mut c = d.client()?;
        let mut p = d.client()?;
        let id = configure(&mut c, &list)?;
        p.sub("live", timeline(&id), None)?;
        c.chat(&id, "No fallback")?;
        let mut io = accept(&l)?;
        if partial {
            headers(&mut io)?;
            delta(&mut io, json!({"content":"partial"}))?;
        } else {
            io.write_all(b"HTTP/1.1 429 Too Many Requests\r\nConnection: close\r\n\r\n{}")?;
        }
        drop(io);
        let events = p.turn("live", 1)?;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnFailed { .. })
        ));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
        );
        assert!(!events.iter().any(
            |e| matches!(e,StreamDeltaEvent::TextDelta{delta,..} if delta.contains("Offline"))
        ));
        assert!(l.accept().is_err());
        d.stop()?;
    }
    Ok(())
}

#[test]
fn structured_overload_only_retries_on_same_attempt() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("retry", timeline(&id), None)?;
    c.chat(&id, "Try once more")?;
    let mut io = accept(&l)?;
    io.write_all(b"HTTP/1.1 529 Overloaded\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"type\":\"overloaded_error\"}}")?;
    drop(io);
    let mut second = accept(&l)?;
    headers(&mut second)?;
    delta(&mut second, json!({"content":"ok"}))?;
    done(&mut second)?;
    let events = p.turn("retry", 1)?;
    assert!(
        matches!(events.as_slice(),[StreamDeltaEvent::TurnStarted{attempt_epoch:a,..},StreamDeltaEvent::TextDelta{..},StreamDeltaEvent::TurnCompleted{attempt_epoch:b,..}] if a==b)
    );
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 4);
    assert!(l.accept().is_err());
    d.stop()
}

#[test]
fn demo_with_live_override_never_contacts_provider() -> Test {
    let h = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let list = vec![direct(&listener)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("explicit", timeline(&id), None)?;
    let mut msg = send_text(&id, "/demo code");
    if let C::SendMessage {
        override_backend_id,
        override_model_id,
        ..
    } = &mut msg
    {
        *override_backend_id = Some(BackendId::new(list[0]["id"].as_str().ok_or("id")?));
        *override_model_id = Some("demo-chat".into());
    }
    c.cmd(msg)?;
    let events = p.turn("explicit", 1)?;
    assert!(events.iter().any(
        |v| matches!(v,StreamDeltaEvent::TextDelta{delta,..} if delta.starts_with("```rust\n"))
    ));
    c.chat(&id, "/demo 429")?;
    let next = p.turn("explicit", events.len() as u64 + 1)?;
    assert!(
        next.iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );
    assert!(matches!(
        next.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(matches!(
        listener.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
    d.stop()
}

#[test]
fn cancel_while_acp_initialize_is_silent_reaps_the_only_child() -> Test {
    let h = tempfile::tempdir()?;
    std::fs::write(h.path().join("hold-acp"), [])?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Agy)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &[route])?;
    p.sub("handshake", timeline(&id), None)?;
    let tid = c.chat(&id, "Wait")?.remove(0);
    let starts = h.path().join("acp-starts");
    let begin = Instant::now();
    let pid = loop {
        if let Ok(s) = std::fs::read_to_string(&starts)
            && let Ok(id) = s.trim().parse::<i32>()
        {
            break nix::unistd::Pid::from_raw(id);
        }
        assert!(begin.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    };
    let then = Instant::now();
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id: tid,
    })?;
    let events = p.turn("handshake", 1)?;
    assert!(matches!(
        events.as_slice(),
        [
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::TurnCancelled { .. }
        ]
    ));
    while nix::sys::signal::kill(pid, None) != Err(nix::errno::Errno::ESRCH) {
        assert!(then.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(then.elapsed() < Duration::from_secs(2));
    assert!(!c.load(&id)?.summary.is_running);
    d.stop()?;
    assert_eq!(std::fs::read_to_string(starts)?.lines().count(), 1);
    Ok(())
}

#[test]
fn confirmed_usage_during_generation_publishes_an_estimate_then_resets() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("rate", timeline(&id), None)?;
    c.chat(&id, "Reply")?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    delta(&mut io, json!({"content":"Hello"}))?;
    p.event("rate", 1)?;
    p.event("rate", 2)?;
    // Ensure a deterministic >= 1ms elapsed gap between first visible delta and confirmed usage
    // so active_generation_ms > 0 on fast disks without relaxing strict tok/s assertions.
    std::thread::sleep(Duration::from_millis(5));
    io.write_all(
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":3}}\n\n",
    )?;
    let then = Instant::now();
    while totals(&mut c)?.total_output_tokens.get() != 3 {
        assert!(then.elapsed() < Duration::from_secs(2));
    }
    let mut observer = d.client()?;
    observer.sub("tick", StreamTopic::UsageMicroCard, None)?;
    assert!(
        matches!(observer.event("tick",1)?,StreamPayload::UsageMicroCard{tick} if tick.live_tok_per_sec>0. && tick.measurement_source==MeasurementSource::Exact && tick.primary_remaining_percent.is_none())
    );
    done(&mut io)?;
    assert!(matches!(
        p.turn("rate", 3)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let final_kpi = totals(&mut c)?;
    assert_eq!(final_kpi.live_tok_per_sec, 0.);
    assert_eq!(final_kpi.total_output_tokens.get(), 4);
    d.stop()
}

#[test]
fn old_draft_and_outbox_upgrade_without_fabricating_a_provider() -> Test {
    let h = tempfile::tempdir()?;
    let d = Daemon::launch(h.path(), false)?;
    let id = d.client()?.draft(ComposeDraftKind::Bot)?.draft_id;
    d.stop()?;
    let path = h.path().join(".hexagon/v2/db/main.sqlite");
    let db = rusqlite::Connection::open(&path)?;
    assert_eq!(
        db.execute(
            "UPDATE wire_records SET body=json_remove(body,'$.origin') WHERE kind='Draft' AND id=?",
            [id.as_str()]
        )?,
        1
    );
    db.execute_batch(
        "DROP TABLE live_starts;
        DROP TABLE outbox_effects;
        CREATE TABLE outbox_effects(
          command BLOB PRIMARY KEY REFERENCES command_receipts(command) NOT NULL,
          kind TEXT NOT NULL CHECK(kind IN ('index_message','append_note')));",
    )?;
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    d.client()?;
    d.stop()?;
    assert_eq!(
        origin(&h.path().join(".hexagon/v2/run"), &id)?,
        DraftOrigin::Unknown
    );
    let db = rusqlite::Connection::open(path)?;
    let upgraded: bool = db.query_row(
        "SELECT instr(sql,'live_switch')>0 FROM sqlite_schema WHERE name='outbox_effects'",
        [],
        |r| r.get(0),
    )?;
    assert!(upgraded && db.table_exists(None, "live_starts")?);
    Ok(())
}

#[test]
fn review_thinking_then_structured_quota_activates_successor_only() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?, direct(&b)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("think", timeline(&id), None)?;
    c.chat(&id, "Please think")?;
    let mut io = accept(&a)?;
    headers(&mut io)?;
    delta(&mut io, json!({"reasoning_content":"thinking"}))?;
    io.write_all(b"data: {\"type\":\"error\",\"error\":{\"code\":\"insufficient_quota\"}}\n\n")?;
    drop(io);
    let mut next = accept(&b)?;
    headers(&mut next)?;
    delta(&mut next, json!({"content":"ready"}))?;
    done(&mut next)?;
    let events = p.turn("think", 1)?;
    assert!(matches!(
        events.as_slice(),
        [
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::ReasoningDelta { .. },
            StreamDeltaEvent::Switchover { .. },
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::TextDelta { .. },
            StreamDeltaEvent::TurnCompleted { .. }
        ]
    ));
    d.stop()
}

#[test]
fn review_revoke_interrupts_silent_live_and_rebind_never_restarts_it() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut owner = d.client()?;
    let id = configure(&mut c, &list)?;
    let dir = h.path().join("workspace");
    std::fs::create_dir(&dir)?;
    let w = owner.bind(&dir)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: w.clone(),
    })?;
    c.chat(&id, "Wait")?;
    let mut io = accept(&l)?;
    owner.unbind(&w)?;
    closed(&mut io)?;
    owner.bind(&dir)?;
    assert!(c.load(&id)?.active_turns.is_empty());
    assert!(l.accept().is_err());
    d.stop()
}

#[test]
fn review_second_start_failure_never_publishes_switch_or_watermark() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("activation", timeline(&id), None)?;
    c.chat(&id, "Switch")?;
    let mut io = accept(&l)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TRIGGER reject_start BEFORE INSERT ON live_starts BEGIN SELECT RAISE(ABORT,'injected'); END")?;
    quota(&mut io, 429)?;
    assert!(matches!(
        p.turn("activation", 1)?.as_slice(),
        [
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::TurnFailed { .. }
        ]
    ));
    for table in ["wire_imports_v1", "backend_bindings"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))?,
            0
        );
    }
    db.execute_batch("DROP TRIGGER reject_start")?;
    drop(db);
    d.stop()?;
    let d = boot(h.path(), json!(list))?;
    assert!(!d.client()?.load(&id)?.summary.is_running);
    d.stop()?;
    assert!(l.accept().is_err());
    Ok(())
}

#[test]
fn review_manual_switch_and_next_turn_return_with_visible_history() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?, direct(&b)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    let bot = c.bots()?.remove(0).bot_id;
    let switch = |turn_id, index: usize, policy| C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id: bot.clone(),
        turn_id,
        policy,
        target_backend_id: BackendId::new(list[index]["id"].as_str().unwrap_or_default()),
        target_model_id: "demo-chat".into(),
    };
    p.sub("switch", timeline(&id), None)?;
    let t = c.chat(&id, "Question one")?.remove(0);
    let mut first = accept(&a)?;
    headers(&mut first)?;
    delta(&mut first, json!({"reasoning_content":"thinking"}))?;
    p.event("switch", 1)?;
    p.event("switch", 2)?;
    let ack = c.cmd(switch(
        Some(t.clone()),
        1,
        MidTurnSwitchPolicy::AbortAndHandoff,
    ))?;
    assert!(matches!(
        ack,
        A::TurnBackendSwitched {
            new_attempt_epoch: Some(_),
            ..
        }
    ));
    closed(&mut first)?;
    let mut second = accept(&b)?;
    assert!(matches!(
        c.call(switch(
            Some(t.clone()),
            0,
            MidTurnSwitchPolicy::AbortAndHandoff
        ))?,
        Err(ErrorCode::BackendUnavailable)
    ));
    assert!(a.accept().is_err());
    c.cmd(switch(
        Some(t.clone()),
        1,
        MidTurnSwitchPolicy::NextTurnOnly,
    ))?;
    headers(&mut second)?;
    delta(&mut second, json!({"content":"Answer-one"}))?;
    done(&mut second)?;
    let events = p.turn("switch", 3)?;
    assert!(
        matches!(events.as_slice(),[StreamDeltaEvent::Switchover{trace,..},StreamDeltaEvent::TurnStarted{..},StreamDeltaEvent::TextDelta{..},StreamDeltaEvent::TurnCompleted{..}] if trace.reason==SwitchoverReason::ManualSwitch)
    );
    let t2 = c.chat(&id, "Question two")?.remove(0);
    assert_ne!(t, t2);
    let mut io = accept(&b)?;
    headers(&mut io)?;
    delta(&mut io, json!({"content":"Answer-two"}))?;
    done(&mut io)?;
    p.turn("switch", 7)?;
    c.cmd(switch(None, 0, MidTurnSwitchPolicy::NextTurnOnly))?;
    assert_ne!(c.chat(&id, "Question three")?.remove(0), t2);
    let (mut io, body) = accept_body(&a)?;
    assert!(body.contains("Answer-one") && body.contains("Answer-two"));
    assert!(!body.contains("thinking"));
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let backend = uuid::Uuid::parse_str(list[0]["id"].as_str().ok_or("id")?)?;
    let watermark = || {
        db.query_row(
            "SELECT coalesce(max(synced_through_seq),0) FROM backend_bindings WHERE backend_id=?",
            [backend],
            |r| r.get::<_, i64>(0),
        )
    };
    assert_eq!(watermark()?, 0);
    headers(&mut io)?;
    delta(&mut io, json!({"content":"Answer-three"}))?;
    done(&mut io)?;
    assert!(matches!(
        p.turn("switch", 10)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert_eq!(watermark()?, c.load(&id)?.head_seq.get() as i64);
    drop(db);
    d.stop()
}

#[test]
fn review_unknown_billing_is_in_totals_and_exports_without_invented_subscription() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let mut p = d.client()?;
    p.sub("mixed", timeline(&id), None)?;
    assert_eq!(totals(&mut c)?.cache_hit_ratio, 0.);
    c.chat(&id, "Never export this prompt")?;
    let mut io = accept(&l)?;
    headers(&mut io)?;
    delta(&mut io, json!({"content":"unknown-cost"}))?;
    done(&mut io)?;
    let n = p.turn("mixed", 1)?.len() as u64;
    for known in [false, true] {
        if known {
            c.chat(&id, "/demo code")?;
            p.turn("mixed", n + 1)?;
        }
        let window = UsageWindow::OneHour;
        let R::UsageReport { report } = c.query(Q::GetUsageReport {
            window,
            dimension: UsageAttributionDimension::BackendModel,
        })?
        else {
            return Err("report".into());
        };
        assert_eq!(report.attribution.len(), usize::from(known));
        if known {
            assert!(matches!(
                report.attribution[0].billing,
                BillingMode::SubscriptionIncluded {
                    estimated_usd: Some(0.)
                }
            ));
        }
        assert_eq!(report.kpi.cost_source, MeasurementSource::Estimated);
        assert_eq!(
            report.kpi.total_output_tokens.get(),
            4 + report
                .attribution
                .iter()
                .map(|r| r.output_tokens.get())
                .sum::<u64>()
        );
        assert_eq!(
            report
                .series
                .iter()
                .map(|p| p.output_tokens.get())
                .sum::<u64>(),
            report.kpi.total_output_tokens.get()
        );
        for format in [UsageExportFormat::Csv, UsageExportFormat::Json] {
            let R::UsageExport { export } = c.query(Q::ExportUsageReport { window, format })?
            else {
                return Err("export".into());
            };
            assert_eq!(export.row_count, 1 + u32::from(known));
            assert!(!export.content.contains("Never export"));
            assert!(
                export.content.contains("unknown_pricing") && export.content.contains("demo-chat")
            );
            if format == UsageExportFormat::Json {
                let j: Value = serde_json::from_str(&export.content)?;
                assert_eq!(j["unpriced"][0]["usd"], Value::Null);
                assert_eq!(j["unpriced"][0]["output_tokens"], 4);
            } else {
                assert!(
                    export
                        .content
                        .lines()
                        .any(|line| line.ends_with(",unknown_pricing,"))
                );
                assert_eq!(
                    export
                        .content
                        .lines()
                        .any(|line| line.ends_with(",included,0")),
                    known
                );
            }
        }
    }
    d.stop()
}

#[test]
fn review_authoritative_quota_is_scoped_and_expires_in_query_and_subscription() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    configure(&mut c, &list)?;
    let mut p = d.client()?;
    p.sub("account", StreamTopic::UsageMicroCard, None)?;
    let tick = |p: &mut Peer, n| -> Test<_> {
        let StreamPayload::UsageMicroCard { tick } = p.event("account", n)? else {
            return Err("tick".into());
        };
        Ok(tick.primary_remaining_percent)
    };
    assert!(tick(&mut p, 1)?.is_none());
    let ledger = hex_daemon::telemetry_store::Telemetry::open(&h.path().join(".hexagon/v2/run"))?;
    let gate = AuthGate::new([3; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([3; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let submit = |i: usize, sample: Value| -> Test {
        let id = uuid::Uuid::parse_str(list[i]["id"].as_str().ok_or("id")?)?;
        let token = gate.issue(&session, id, Op::Write, Duration::from_secs(1))?;
        assert!(ledger.observe_subscription(
            &gate,
            &session,
            token,
            id,
            hex_telemetry::quota::Source::AppServer,
            &sample
        )?);
        Ok(())
    };
    submit(1, json!({"primary":{"usedPercent":80}}))?;
    assert!(totals(&mut c)?.primary_quota.is_none());
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3;
    submit(0, json!({"primary":{"usedPercent":22.5,"resetsAt":reset}}))?;
    assert!(
        totals(&mut c)?.primary_quota.is_some(),
        "missing query immediately after sample"
    );
    assert_eq!(tick(&mut p, 2).map_err(|_| "no fresh tick")?, Some(77.5));
    let primary = totals(&mut c)?.primary_quota.ok_or("missing quota")?;
    assert!(primary.authoritative && primary.backend_id.as_str() == list[0]["id"]);
    assert_eq!(primary.remaining_percent, Some(77.5));
    assert!(tick(&mut p, 3).map_err(|_| "no expiry tick")?.is_none());
    assert!(totals(&mut c)?.primary_quota.is_none());
    drop(ledger);
    d.stop()
}

#[test]
fn review_claimed_draft_cannot_be_claimed_twice_or_reopened() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    l.set_nonblocking(true)?;
    let list = vec![direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    // Competing claimant wins as soon as the reservation is visible.
    db.execute_batch("CREATE TRIGGER competing_claim AFTER INSERT ON live_grants WHEN NEW.draft=1
        BEGIN UPDATE live_grants SET phase='claimed' WHERE request=NEW.request AND phase='reserved'; END")?;
    let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("A useful bot"))? else {
        return Err("start".into());
    };
    c.sub("unique", draft_topic(&draft_id), None)?;
    c.event("unique", 1)?;
    assert!(matches!(
        c.event("unique", 2)?,
        StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftFailed { .. }
        }
    ));
    db.execute_batch("DROP TRIGGER competing_claim")?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM live_grants WHERE draft=1 AND phase='closed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    drop(db);
    d.stop()?;
    let d = boot(h.path(), json!(list))?;
    d.client()?;
    d.stop()?;
    assert!(l.accept().is_err());
    Ok(())
}

#[test]
fn review_final_dispatch_rechecks_the_reserved_binding() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("binding", timeline(&id), None)?;
    c.chat(&id, "Switch")?;
    let mut io = accept(&l)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch(
        "CREATE TRIGGER stale_binding AFTER UPDATE OF phase ON live_grants WHEN NEW.phase='claimed'
        BEGIN UPDATE backend_bindings SET synced_through_seq=synced_through_seq+1; END",
    )?;
    quota(&mut io, 429)?;
    let events = p.turn("binding", 1)?;
    assert!(matches!(
        events.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM live_grants WHERE phase='claimed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    // The import preceded this externally injected binding mutation. Its
    // immutable receipt and published watermark must not follow the mutation.
    let (confirmed, tampered): (i64, i64) = db.query_row(
        "SELECT through_seq,synced_through_seq FROM wire_imports_v1 CROSS JOIN backend_bindings",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(tampered, confirmed + 1);
    assert!(
        matches!(events.as_slice(),[StreamDeltaEvent::TurnStarted{..},StreamDeltaEvent::Switchover{trace,..},StreamDeltaEvent::TurnStarted{..},StreamDeltaEvent::TurnFailed{..}] if trace.synced_through_seq.map(|x|x.get())==Some(confirmed as u64))
    );
    assert!(l.accept().is_err());
    db.execute_batch("DROP TRIGGER stale_binding")?;
    drop(db);
    d.stop()
}

#[test]
fn review_completed_effect_closes_the_same_reservation_before_restart() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let mut d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    c.chat(&id, "Finish")?;
    let mut io = accept(&l)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch(
        "CREATE TRIGGER verify_terminal BEFORE UPDATE ON turns WHEN NEW.status='closed'
       BEGIN SELECT CASE WHEN (SELECT count(*) FROM live_grants WHERE phase='completed')!=1
       THEN RAISE(ABORT,'missing completion') END; END;",
    )?;
    headers(&mut io)?;
    delta(&mut io, json!({"content":"durable"}))?;
    done(&mut io)?;
    let begin = Instant::now();
    while db.query_row(
        "SELECT count(*) FROM live_grants WHERE phase='completed'",
        [],
        |r| r.get::<_, i64>(0),
    )? == 0
    {
        assert!(begin.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }
    d.0.kill()?;
    d.0.wait()?;
    db.execute_batch("DROP TRIGGER verify_terminal")?;
    drop(db);
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    c.sub("durable", timeline(&id), None)?;
    assert!(matches!(
        c.turn("durable", 1)?.as_slice(),
        [
            StreamDeltaEvent::TurnStarted { .. },
            StreamDeltaEvent::TextDelta { .. },
            StreamDeltaEvent::TurnCompleted { .. }
        ]
    ));
    let snapshot = c.load(&id)?;
    assert!(!snapshot.summary.is_running);
    assert!(
        matches!(&snapshot.entries.last().ok_or("missing")?.kind,TimelineEntryKind::AssistantMessage{text,..} if text=="durable")
    );
    assert!(l.accept().is_err());
    d.stop()
}

#[test]
fn review_native_probe_must_match_version_and_confirm_a_session() -> Test {
    let h = tempfile::tempdir()?;
    let invalid = h.path().join("invalid-probe");
    std::fs::write(&invalid, "unknown")?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut c = d.client()?;
    let R::BackendList { backends } = c.query(Q::ListBackends { kind_filter: None })? else {
        return Err("scan".into());
    };
    let item = backends
        .iter()
        .find(|b| b.backend_id.as_str() == route["id"])
        .ok_or("missing")?;
    assert_eq!(item.orthogonal.auth, AuthState::Unknown);
    std::fs::remove_file(&invalid)?;
    let id = configure(&mut c, &[route])?;
    let mut p = d.client()?;
    p.sub("probe", timeline(&id), None)?;
    let mut start = 1;
    for value in ["unknown", "version", "signed-out", "session", "stale"] {
        std::fs::write(&invalid, value)?;
        c.chat(&id, "Denied")?;
        let events = p.turn("probe", start)?;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnFailed { .. })
        ));
        start += events.len() as u64;
    }
    assert!(!h.path().join("native-start").exists());
    std::fs::remove_file(&invalid)?;
    c.chat(&id, "Ready")?;
    assert!(matches!(
        p.turn("probe", start)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(h.path().join("native-start").exists());
    d.stop()
}

#[test]
fn review_unbind_between_claim_and_dispatch_does_not_launch() -> Test {
    let h = tempfile::tempdir()?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut c = d.client()?;
    let mut owner = d.client()?;
    let id = read_only_native(&mut c, &route)?;
    let dir = h.path().join("workspace");
    std::fs::create_dir(&dir)?;
    let workspace = owner.bind(&dir)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: workspace.clone(),
    })?;
    std::fs::write(h.path().join("invalid-probe"), "barrier")?;
    c.chat(&id, "Wait for a grant")?;
    let start = Instant::now();
    while !h.path().join("at-dispatch").exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM live_grants WHERE phase='claimed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    owner.unbind(&workspace)?;
    owner.bind(&dir)?;
    std::fs::write(h.path().join("release"), [])?;
    assert!(!c.load(&id)?.summary.is_running);
    drop(db);
    d.stop()?;
    assert!(!h.path().join("native-start").exists());
    Ok(())
}

#[test]
fn review_late_usage_after_successor_dispatch_is_fenced_and_attributed_once() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    let bot = c.bots()?.remove(0).bot_id;
    p.sub("late", timeline(&id), None)?;
    c.chat(&id, "Switch")?;
    quota(&mut accept(&l)?, 429)?;
    let mut successor = accept(&l)?;
    let root = h.path().join(".hexagon/v2");
    let db = rusqlite::Connection::open(root.join("db/main.sqlite"))?;
    let (request, attempt): (String, String) = db.query_row(
        "SELECT request,attempt FROM live_grants WHERE phase='fenced'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let request = uuid::Uuid::parse_str(&request)?;
    let ledger = hex_daemon::telemetry_store::Telemetry::open(&root.join("run"))?;
    let gate = AuthGate::new([3; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([3; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    for expected in [true, false] {
        let permit = gate.issue(&session, request, Op::Write, Duration::from_secs(2))?;
        assert_eq!(
            ledger.reconcile_fenced(
                &gate,
                &session,
                permit,
                request,
                99,
                hex_core::TokenCounts {
                    input: Some(11),
                    output: Some(7),
                    ..Default::default()
                }
            )?,
            expected
        );
    }
    let stale = totals(&mut c)?;
    assert_eq!(stale.total_output_tokens.get(), 7);
    assert_eq!(stale.live_tok_per_sec, 0.);
    assert_eq!(
        c.load(&id)?.active_turns[0].backend_id.as_str(),
        list[1]["id"]
    );
    let accounting = rusqlite::Connection::open(root.join("db/telemetry.sqlite"))?;
    let body: String = accounting.query_row(
        "SELECT body FROM wire_usage WHERE attempt=?",
        [format!("{attempt}/{request}/0")],
        |r| r.get(0),
    )?;
    let sample: Value = serde_json::from_str(&body)?;
    assert_eq!(sample["backend"], list[0]["id"]);
    assert_eq!(sample["bot"], bot.as_str());
    assert_eq!(
        accounting.query_row(
            "SELECT count(*) FROM usage_records WHERE request_id=?",
            [request],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    headers(&mut successor)?;
    delta(&mut successor, json!({"content":"new"}))?;
    done(&mut successor)?;
    let events = p.turn("late", 1)?;
    assert_eq!(events.len(), 5);
    assert_eq!(totals(&mut c)?.total_output_tokens.get(), 11);
    drop((ledger, db, accounting));
    d.stop()
}

#[test]
fn review_manual_ack_waits_for_target_reservation() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let turn = c.chat(&id, "Switch")?.remove(0);
    let mut io = accept(&l)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TRIGGER reject_start BEFORE INSERT ON live_starts BEGIN SELECT RAISE(ABORT,'injected'); END")?;
    let result = c.call(C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id,
        turn_id: Some(turn),
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
        target_backend_id: BackendId::new(list[1]["id"].as_str().ok_or("missing")?),
        target_model_id: "demo-chat".into(),
    })?;
    assert!(result.is_err(), "ack before reservation");
    closed(&mut io)?;
    assert!(l.accept().is_err());
    db.execute_batch("DROP TRIGGER reject_start")?;
    drop(db);
    d.stop()
}

#[test]
fn review_group_capsule_rebuild_never_imports_peer_messages() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?, direct(&b)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    configure(&mut c, &list)?;
    let id = pair(&mut c)?;
    p.sub("isolated", timeline(&id), None)?;
    assert_eq!(c.chat(&id, "group question")?.len(), 2);
    let (mut left, body) = accept_body(&a)?;
    let (mut right, _) = accept_body(&a)?;
    let bot_id = c
        .bots()?
        .into_iter()
        .find(|b| b.display_name == "Analyst")
        .ok_or("member")?
        .bot_id;
    if !body.contains("Plan checks") {
        std::mem::swap(&mut left, &mut right);
    }
    let switch = |i: usize, policy| C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id: bot_id.clone(),
        turn_id: None,
        policy,
        target_backend_id: BackendId::new(list[i]["id"].as_str().unwrap_or_default()),
        target_model_id: "demo-chat".into(),
    };
    c.cmd(switch(1, MidTurnSwitchPolicy::AbortAndHandoff))?;
    closed(&mut left)?;
    let mut target = accept(&b)?;
    headers(&mut target)?;
    delta(&mut target, json!({"content":"own-message"}))?;
    done(&mut target)?;
    headers(&mut right)?;
    delta(&mut right, json!({"content":"peer-message"}))?;
    done(&mut right)?;
    let mut events = p.turn("isolated", 1)?;
    events.extend(p.turn("isolated", events.len() as u64 + 1)?);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamDeltaEvent::TurnCompleted { .. }))
            .count(),
        2
    );
    c.cmd(switch(0, MidTurnSwitchPolicy::NextTurnOnly))?;
    let mut cmd = send_text(&id, "return");
    if let C::SendMessage { mentions, .. } = &mut cmd {
        mentions.push(bot_id);
    }
    c.cmd(cmd)?;
    let (mut io, body) = accept_body(&a)?;
    assert!(body.contains("own-message") && !body.contains("peer-message"));
    headers(&mut io)?;
    delta(&mut io, json!({"content":"returned"}))?;
    done(&mut io)?;
    p.turn("isolated", events.len() as u64 + 1)?;
    assert!(a.accept().is_err() && b.accept().is_err());
    d.stop()
}

#[test]
fn review_restart_after_native_terminal_without_exit_proof_requires_review() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?];
    let mut d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    c.chat(&id, "Wait")?;
    let mut io = accept(&l)?;
    // Build the exact committed native-drain crash image without leaving a
    // child process behind when the daemon is killed.
    d.0.kill()?;
    d.0.wait()?;
    closed(&mut io)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.execute(
            "UPDATE live_grants SET phase='draining' WHERE phase='dispatched'",
            []
        )?,
        1
    );
    drop(db);
    for _ in 0..2 {
        let d = boot(h.path(), json!(list))?;
        let mut c = d.client()?;
        c.sub("restart", timeline(&id), None)?;
        assert!(matches!(
            c.turn("restart", 1)?.as_slice(),
            [
                StreamDeltaEvent::TurnStarted { .. },
                StreamDeltaEvent::ToolEvent {
                    receipt: ToolReceiptSummary {
                        status: ToolExecutionStatus::OutcomeUnknown,
                        ..
                    },
                    ..
                },
                StreamDeltaEvent::TurnFailed {
                    failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
                    ..
                }
            ]
        ));
        assert_eq!(
            c.call(send_text(&id, "again"))?,
            Err(ErrorCode::UnknownSideEffectInFlight)
        );
        d.stop()?;
        assert!(l.accept().is_err());
    }
    Ok(())
}

#[test]
fn revision_mixed_chain_rejects_unexecutable_demo_choice() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let demo = c.chains()?.remove(0).slots.remove(0);
    let id = configure(&mut c, &list)?;
    let mut chain = c.chains()?.remove(0);
    chain.slots.push(demo.clone());
    c.cmd(C::UpsertFallbackChain {
        chain_id: Some(chain.chain_id),
        name: "Mixed".into(),
        shared: true,
        slots: chain.slots,
    })?;
    let bot_id = c.bots()?.remove(0).bot_id;
    assert!(
        c.call(C::SwitchTurnBackend {
            session_id: id.clone(),
            bot_id,
            turn_id: None,
            policy: MidTurnSwitchPolicy::NextTurnOnly,
            target_backend_id: demo.backend_id,
            target_model_id: demo.model_id
        })?
        .is_err()
    );
    let mut p = d.client()?;
    p.sub("mix", timeline(&id), None)?;
    let mut n = 1;
    for _ in 0..2 {
        c.chat(&id, "ordinary")?;
        let mut io = accept(&a)?;
        headers(&mut io)?;
        delta(&mut io, json!({"content":"real"}))?;
        done(&mut io)?;
        let events = p.turn("mix", n)?;
        n += events.len() as u64;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    d.stop()
}

#[test]
fn revision_history_long_visible_range_or_explicit_refusal() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?, direct(&b)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let mut p = d.client()?;
    p.sub("long", timeline(&id), None)?;
    c.chat(&id, "Original")?;
    let mut first = accept(&a)?;
    headers(&mut first)?;
    delta(&mut first, json!({"content":"anchor"}))?;
    done(&mut first)?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let backend = uuid::Uuid::parse_str(list[0]["id"].as_str().ok_or("id")?)?;
    let synced = || {
        db.query_row(
            "SELECT synced_through_seq FROM backend_bindings WHERE backend_id=?",
            [backend],
            |r| r.get::<_, i64>(0),
        )
    };
    let mut n = 1 + p.turn("long", 1)?.len() as u64;
    assert_eq!(synced()?, 2);
    for i in 0..66 {
        let mut cmd = send_text(&id, "Question");
        if let C::SendMessage {
            override_backend_id,
            override_model_id,
            ..
        } = &mut cmd
        {
            *override_backend_id = Some(BackendId::new(list[1]["id"].as_str().ok_or("id")?));
            *override_model_id = Some("demo-chat".into());
        }
        c.cmd(cmd)?;
        let (mut io, body) = accept_body(&b)?;
        if i > 0 {
            assert!(body.contains("first-answer"), "lost earliest answer at {i}");
        }
        let content = match i {
            0 => format!("first-answer{}", "a".repeat(5120)),
            1 => format!("second-answer{}", "b".repeat(5120)),
            2 => format!("{}-large", "c".repeat(8900)),
            _ => format!("reply-{i}"),
        };
        headers(&mut io)?;
        delta(&mut io, json!({"content":content}))?;
        done(&mut io)?;
        let events = p.turn("long", n)?;
        n += events.len() as u64;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    c.cmd(C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id,
        turn_id: None,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
        target_backend_id: BackendId::new(list[0]["id"].as_str().ok_or("id")?),
        target_model_id: "demo-chat".into(),
    })?;
    c.chat(&id, "Back")?;
    let (mut io, body) = accept_body(&a)?;
    assert_eq!(synced()?, 2);
    for value in [
        "anchor",
        "first-answer",
        "second-answer",
        "-large",
        "reply-65",
    ] {
        assert!(body.contains(value));
    }
    headers(&mut io)?;
    delta(&mut io, json!({"content":"finish"}))?;
    done(&mut io)?;
    p.turn("long", n)?;
    assert_eq!(synced()?, 136);
    drop(db);
    d.stop()
}
#[test]
fn revision_quota_expires_during_continuous_ping() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    configure(&mut c, &list)?;
    let mut p = d.client()?;
    p.sub("account", StreamTopic::UsageMicroCard, None)?;
    let tick = |p: &mut Peer, n| -> Test<_> {
        let StreamPayload::UsageMicroCard { tick } = p.event("account", n)? else {
            return Err("tick".into());
        };
        Ok(tick.primary_remaining_percent)
    };
    assert!(tick(&mut p, 1)?.is_none());
    let ledger = hex_daemon::telemetry_store::Telemetry::open(&h.path().join(".hexagon/v2/run"))?;
    let gate = AuthGate::new([3; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([3; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let submit = |i: usize, sample: Value| -> Test {
        let id = uuid::Uuid::parse_str(list[i]["id"].as_str().ok_or("id")?)?;
        let token = gate.issue(&session, id, Op::Write, Duration::from_secs(1))?;
        assert!(ledger.observe_subscription(
            &gate,
            &session,
            token,
            id,
            hex_telemetry::quota::Source::AppServer,
            &sample
        )?);
        Ok(())
    };
    submit(1, json!({"primary":{"usedPercent":80}}))?;
    assert!(totals(&mut c)?.primary_quota.is_none());
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 3;
    submit(0, json!({"primary":{"usedPercent":22.5,"resetsAt":reset}}))?;
    assert!(
        totals(&mut c)?.primary_quota.is_some(),
        "missing query immediately after sample"
    );
    assert_eq!(tick(&mut p, 2).map_err(|_| "no fresh tick")?, Some(77.5));
    let primary = totals(&mut c)?.primary_quota.ok_or("missing quota")?;
    assert!(primary.authoritative && primary.backend_id.as_str() == list[0]["id"]);
    assert_eq!(primary.remaining_percent, Some(77.5));
    let mut expired = false;
    for seq in 0..42 {
        p.send(&ClientFrame::Ping { seq })?;
        match p.read::<ServerFrame>()? {
            ServerFrame::Pong { .. } => {}
            ServerFrame::StreamEvent {
                payload: StreamPayload::UsageMicroCard { tick },
                seq,
                ..
            } if seq.get() == 3 && tick.primary_remaining_percent.is_none() => {
                expired = true;
                break;
            }
            _ => return Err("unexpected".into()),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(expired);
    assert!(totals(&mut c)?.primary_quota.is_none());
    drop(ledger);
    d.stop()
}

#[track_caller]
fn assert_speed(actual: f64, expected: f64) {
    // JSON round-tripping can shift the calculated speed by one ULP.
    assert!(
        actual.is_finite() && expected.is_finite() && (actual - expected).abs() <= 1e-9,
        "expected {expected} tok/s, got {actual} tok/s"
    );
}

#[test]
fn revision_retire_every_retry_and_restore_missing_copy_without_erasing_cache() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?, direct(&b)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let mut p = d.client()?;
    p.sub("retry", timeline(&id), None)?;
    c.chat(&id, "retry then switch")?;
    let mut io = accept(&a)?;
    io.write_all(b"HTTP/1.1 529 Overloaded\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"type\":\"overloaded_error\"}}")?;
    drop(io);
    quota(&mut accept(&a)?, 429)?;
    let mut io = accept(&b)?;
    headers(&mut io)?;
    delta(&mut io, json!({"content":"answer"}))?;
    for seq in 1..=3 {
        p.event("retry", seq)?;
    }
    assert!(matches!(
        p.event("retry", 4)?,
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TextDelta { .. }
        }
    ));
    std::thread::sleep(Duration::from_millis(70));
    done(&mut io)?;
    p.turn("retry", 5)?;
    let before = totals(&mut c)?;
    let t = before.total_active_generation_ms.get();
    assert!(t > 0);
    assert_eq!(before.total_output_tokens.get(), 4);
    let speed = 4000. / t as f64;
    assert_speed(
        before
            .live_tok_per_sec_sparkline
            .iter()
            .copied()
            .sum::<f64>(),
        speed,
    );
    let root = h.path().join(".hexagon/v2");
    let db = rusqlite::Connection::open(root.join("db/main.sqlite"))?;
    let ids = db
        .prepare("SELECT request FROM live_grants WHERE phase='fenced' ORDER BY rowid")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(ids.len(), 2);
    let accounting = rusqlite::Connection::open(root.join("db/telemetry.sqlite"))?;
    let count = || {
        accounting.query_row("SELECT count(*) FROM retired_requests", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    assert_eq!(count()?, 2);
    d.stop()?;
    // Crash image after the durable main-db fence, before the separate copy.
    accounting.execute("DELETE FROM retired_requests", [])?;
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    assert_eq!(count()?, 2);
    let ledger = hex_daemon::telemetry_store::Telemetry::open(&root.join("run"))?;
    let gate = AuthGate::new([3; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([3; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    for req in ids {
        let request = uuid::Uuid::parse_str(&req)?;
        for (seq, expected) in [(99, true), (100, true), (100, false)] {
            let permit = gate.issue(&session, request, Op::Write, Duration::from_secs(2))?;
            assert_eq!(
                ledger.reconcile_fenced(
                    &gate,
                    &session,
                    permit,
                    request,
                    seq,
                    hex_core::TokenCounts {
                        input: Some(10),
                        output: Some(seq - 94),
                        cache_read: (seq == 99).then_some(3),
                        cache_write: (seq == 99).then_some(1),
                        cache_read_included_in_input: seq == 99,
                        ..Default::default()
                    }
                )?,
                expected
            );
        }
    }
    let k = totals(&mut c)?;
    assert_eq!(
        (
            k.total_input_tokens.get(),
            k.total_output_tokens.get(),
            k.total_cache_read_tokens.get(),
            k.total_cache_write_tokens.get()
        ),
        (30, 16, 6, 2)
    );
    assert_eq!(k.live_tok_per_sec, 0.);
    assert_speed(
        k.live_tok_per_sec_sparkline.iter().copied().sum::<f64>(),
        speed,
    );
    assert_eq!(k.total_active_generation_ms.get(), t);
    assert_eq!(
        before.live_tok_per_sec_sparkline,
        k.live_tok_per_sec_sparkline
    );
    // Make the late-only bucket distinct and simulate an older row for B.
    assert_eq!(accounting.execute("UPDATE wire_usage SET ts=ts-120000, body=json_set(body,'$.at',ts-120000) WHERE json_extract(body,'$.point.late')=1",[])?,2);
    assert_eq!(accounting.execute("UPDATE wire_usage SET body=json_remove(body,'$.speed_output') WHERE json_extract(body,'$.point.late')=0",[])?,1);
    let old = totals(&mut c)?;
    assert_eq!(old.total_output_tokens.get(), 16);
    assert_eq!(old.live_tok_per_sec_sparkline, k.live_tok_per_sec_sparkline);
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("report".into());
    };
    assert_eq!(
        report
            .series
            .iter()
            .map(|p| p.output_tokens.get())
            .sum::<u64>(),
        16
    );
    assert_eq!(
        report.series.last().ok_or("missing B")?.output_tokens.get(),
        4
    );
    assert!(a.accept().is_err() && b.accept().is_err());
    drop((accounting, ledger, db));
    d.stop()?;
    let d = boot(h.path(), json!(list))?;
    let final_kpi = totals(&mut d.client()?)?;
    assert_eq!(final_kpi.total_output_tokens.get(), 16);
    assert_eq!(
        final_kpi.live_tok_per_sec_sparkline,
        k.live_tok_per_sec_sparkline
    );
    // Also model A having spent 200 ms generating six tokens before fencing.
    // Its revised bill must leave both historical speed windows intact.
    let accounting = rusqlite::Connection::open(root.join("db/telemetry.sqlite"))?;
    let (key, request): (String, String) = accounting.query_row(
        "SELECT attempt || '/' || request || '/0', request
         FROM retired_requests ORDER BY request LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        accounting.execute(
            "UPDATE wire_usage SET body=json_set(body,'$.active',200,'$.speed_output',6)
             WHERE attempt=?",
            [key],
        )?,
        1
    );
    let mut c = d.client()?;
    let sparkline = totals(&mut c)?.live_tok_per_sec_sparkline;
    assert_eq!(sparkline.len(), 2);
    assert_eq!(sparkline[0], 30.);
    assert_speed(sparkline[1], speed);
    let ledger = hex_daemon::telemetry_store::Telemetry::open(&root.join("run"))?;
    let request = uuid::Uuid::parse_str(&request)?;
    for expected in [true, false] {
        let permit = gate.issue(&session, request, Op::Write, Duration::from_secs(2))?;
        assert_eq!(
            ledger.reconcile_fenced(
                &gate,
                &session,
                permit,
                request,
                101,
                hex_core::TokenCounts {
                    input: Some(10),
                    output: Some(9),
                    ..Default::default()
                }
            )?,
            expected
        );
        let revised = totals(&mut c)?;
        assert_eq!(revised.total_output_tokens.get(), 19);
        assert_eq!(revised.live_tok_per_sec, 0.);
        assert_eq!(revised.live_tok_per_sec_sparkline.len(), 2);
        assert_eq!(revised.live_tok_per_sec_sparkline[0], 30.);
        assert_speed(revised.live_tok_per_sec_sparkline[1], speed);
    }
    drop((accounting, ledger));
    d.stop()
}

#[test]
fn revision_cancel_native_terminal_before_exit_is_not_a_cancellation() -> Test {
    let h = tempfile::tempdir()?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut c = d.client()?;
    let id = configure(&mut c, &[route])?;
    let turn_id = c.chat(&id, "Delay exit")?.remove(0);
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let start = Instant::now();
    while !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_grants WHERE phase='draining')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(2));
    }
    let result = c.call(C::CancelTurn {
        session_id: id.clone(),
        turn_id,
    })?;
    assert_eq!(result, Err(ErrorCode::UnknownSideEffectInFlight));
    let pid = std::fs::read_to_string(h.path().join("draining"))?.parse::<i32>()?;
    let mut p = d.client()?;
    p.sub("drain", timeline(&id), None)?;
    assert!(matches!(
        p.turn("drain", 1)?.last(),
        Some(StreamDeltaEvent::TurnFailed {
            failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
            ..
        })
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(db);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(
        d.client()?.call(send_text(&id, "repeat"))?,
        Err(ErrorCode::UnknownSideEffectInFlight)
    );
    d.stop()
}

#[test]
fn revision_loopback_entry() -> Test {
    use hex_daemon::transport::{LoopbackControls, serve_observed_loopback};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    let Some(home) = std::env::var_os("HEX_OBSERVED_LOOPBACK") else {
        return Ok(());
    };
    let home = PathBuf::from(home);
    let (list, point): (Value, String) = serde_json::from_reader(std::io::stdin())?;
    let clock = Arc::new(AtomicU64::new(98));
    let update = clock.clone();
    let root = home.join(".hexagon/v2/run");
    let hook = Arc::new(move |stage| {
        let stage = format!("{stage:?}");
        if stage == "Stopping" {
            std::fs::write(home.join("stopping"), [])?;
        }
        if stage == "Closing" {
            std::fs::write(home.join("closing"), [])?;
        }
        if stage == "Manual" {
            std::fs::write(home.join("manual"), [])?;
        }
        if stage != point || home.join("blocked").exists() {
            return Ok(());
        }
        std::fs::write(home.join("blocked"), [])?;
        let start = Instant::now();
        loop {
            if let Ok(n) = std::fs::read_to_string(home.join("release"))
                && let Ok(value) = n.parse::<u64>()
            {
                update.store(value, Ordering::SeqCst);
                std::fs::write(home.join("resumed"), [])?;
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(6) {
                return Err(hex_daemon::Error::Timeout);
            }
            std::thread::sleep(Duration::from_millis(3));
        }
    });
    serve_observed_loopback(
        &root,
        [42; 32],
        &serde_json::to_vec(&list)?,
        LoopbackControls { clock, hook },
    )?;
    Ok(())
}

fn observed(home: &Path, list: &[Value], point: &str) -> Test<Daemon> {
    let root = home.join(".hexagon/v2/run");
    std::fs::create_dir_all(root.parent().ok_or("dir")?)?;
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", "live::revision_loopback_entry"])
        .env_clear()
        .env("HOME", home)
        .env("HEX_OBSERVED_LOOPBACK", home)
        .env("TMPDIR", std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("pipe")?
        .write_all(&serde_json::to_vec(&(list, point))?)?;
    Ok(Daemon(child, root.join("daemon.sock")))
}

fn barrier(home: &Path, name: &str) -> Test {
    let start = Instant::now();
    while !home.join(name).exists() {
        if start.elapsed() > Duration::from_secs(3) {
            return Err(format!("barrier {name}").into());
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    Ok(())
}

#[test]
fn revision_queued_expiry_rechecked_at_dispatch() -> Test {
    for at in [100, 101, 99] {
        let h = tempfile::tempdir()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        l.set_nonblocking(true)?;
        let mut list = vec![direct(&l)?];
        list[0]["verified_until_ms"] = json!(100);
        let d = observed(h.path(), &list, "Claimed")?;
        let mut c = d.client()?;
        let id = configure(&mut c, &list)?;
        let mut p = d.client()?;
        p.sub("expiry", timeline(&id), None)?;
        c.chat(&id, "queued")?;
        barrier(h.path(), "blocked")?;
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        db.execute_batch("CREATE TABLE dispatched(n); CREATE TRIGGER submitted AFTER UPDATE OF phase ON live_grants WHEN NEW.phase='dispatched' BEGIN INSERT INTO dispatched VALUES(1); END; BEGIN IMMEDIATE")?;
        std::fs::write(h.path().join("release"), at.to_string())?;
        barrier(h.path(), "resumed")?;
        db.execute_batch("COMMIT")?;
        if at < 100 {
            let mut io = accept(&l)?;
            headers(&mut io)?;
            delta(&mut io, json!({"content":"ok"}))?;
            done(&mut io)?;
        }
        let events = p.turn("expiry", 1)?;
        assert_eq!(
            matches!(events.last(), Some(StreamDeltaEvent::TurnCompleted { .. })),
            at < 100
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM dispatched", [], |r| r
                .get::<_, i64>(0))?,
            i64::from(at < 100)
        );
        if at >= 100 {
            assert!(matches!(
                events.as_slice(),
                [
                    StreamDeltaEvent::TurnStarted { .. },
                    StreamDeltaEvent::TurnFailed { .. }
                ]
            ));
            assert_eq!(
                db.query_row("SELECT count(*) FROM backend_bindings", [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
        }
        assert!(l.accept().is_err());
        drop(db);
        d.stop()?;
    }
    Ok(())
}

#[test]
fn revision_manual_while_claimed_closes_unsent_reservation() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    a.set_nonblocking(true)?;
    let b = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?, direct(&b)?];
    let d = observed(h.path(), &list, "Claimed")?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let mut p = d.client()?;
    p.sub("manual", timeline(&id), None)?;
    let turn_id = c.chat(&id, "switch")?.remove(0);
    barrier(h.path(), "blocked")?;
    let switch = std::thread::spawn(move || {
        c.cmd(C::SwitchTurnBackend {
            session_id: id,
            bot_id,
            turn_id: Some(turn_id),
            policy: MidTurnSwitchPolicy::AbortAndHandoff,
            target_backend_id: BackendId::new(list[1]["id"].as_str().unwrap_or_default()),
            target_model_id: "demo-chat".into(),
        })
        .is_ok()
    });
    barrier(h.path(), "manual")?;
    std::fs::write(h.path().join("release"), "99")?;
    assert!(switch.join().map_err(|_| "join")?);
    let mut io = accept(&b)?;
    headers(&mut io)?;
    delta(&mut io, json!({"content":"secondary"}))?;
    done(&mut io)?;
    assert!(matches!(
        p.turn("manual", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(a.accept().is_err() && b.accept().is_err());
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM live_grants WHERE phase='closed'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    drop(db);
    d.stop()
}

#[test]
fn revision_unbind_before_and_after_admission() -> Test {
    for stage in ["Dequeued", "Admitted"] {
        let h = tempfile::tempdir()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        l.set_nonblocking(true)?;
        let list = vec![direct(&l)?];
        let d = observed(h.path(), &list, stage)?;
        let mut c = d.client()?;
        let mut owner = d.client()?;
        let id = configure(&mut c, &list)?;
        let dir = h.path().join("scope");
        let other = h.path().join("other");
        std::fs::create_dir(&dir)?;
        std::fs::create_dir(&other)?;
        let w = owner.bind(&dir)?;
        c.cmd(C::BindWorkspace {
            session_id: id.clone(),
            workspace: w.clone(),
        })?;
        c.chat(&id, "pause")?;
        barrier(h.path(), "blocked")?;
        let work = std::thread::spawn(move || owner.unbind(&w).is_ok());
        barrier(h.path(), "closing")?;
        if stage == "Admitted" {
            let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
            assert_eq!(
                db.query_row("SELECT count(*) FROM workspace_bindings", [], |r| r
                    .get::<_, i64>(0))?,
                1
            );
            assert!(!work.is_finished());
            assert!(c.bind(&dir).is_err());
            let other_scope = c.bind(&other)?;
            c.unbind(&other_scope)?;
            std::fs::write(h.path().join("release"), "99")?;
        }
        assert!(work.join().map_err(|_| "unbind")?);
        c.bind(&dir)?;
        if stage == "Dequeued" {
            std::fs::write(h.path().join("release"), "99")?;
        }
        barrier(h.path(), "resumed")?;
        assert!(!c.load(&id)?.summary.is_running);
        d.stop()?;
        assert!(l.accept().is_err());
    }
    Ok(())
}

#[test]
fn revision_closing_timeout_denies_new_work_until_retry() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    l.set_nonblocking(true)?;
    let list = vec![direct(&l)?];
    let d = observed(h.path(), &list, "Admitted")?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let mut owner = d.client()?;
    let dir = h.path().join("scope");
    std::fs::create_dir(&dir)?;
    let w = owner.bind(&dir)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: w.clone(),
    })?;
    c.chat(&id, "admitted")?;
    barrier(h.path(), "blocked")?;
    let scope = w.scope_id().ok_or("scope")?.clone();
    assert!(
        owner
            .call(C::UnbindWorkspace {
                workspace_scope_id: scope.clone()
            })?
            .is_err()
    );
    assert!(owner.bind(&dir).is_err());
    assert!(
        owner
            .call(C::StartComposeDraft {
                request: ComposeDraftRequest {
                    prompt: "Create Bot".into(),
                    preferred_kind: Some(ComposeDraftKind::Bot),
                    workspace_scope_id: Some(scope),
                    preferred_backend_id: None
                }
            })?
            .is_err()
    );
    std::fs::write(h.path().join("release"), "99")?;
    barrier(h.path(), "resumed")?;
    owner.unbind(&w)?;
    owner.bind(&dir)?;
    d.stop()?;
    assert!(l.accept().is_err());
    Ok(())
}

#[test]
fn revision_queued_and_dequeued_drafts_never_send_after_unbind() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    l.set_nonblocking(true)?;
    let list = vec![direct(&l)?];
    let d = observed(h.path(), &list, "Dequeued")?;
    let mut c = d.client()?;
    let mut owner = d.client()?;
    let dir = h.path().join("scope");
    std::fs::create_dir(&dir)?;
    let w = owner.bind(&dir)?;
    let request = || C::StartComposeDraft {
        request: ComposeDraftRequest {
            prompt: "Generate an assistant".into(),
            preferred_kind: Some(ComposeDraftKind::Bot),
            workspace_scope_id: w.scope_id().cloned(),
            preferred_backend_id: None,
        },
    };
    let A::ComposeDraftStarted { draft_id } = c.cmd(request())? else {
        return Err("draft".into());
    };
    barrier(h.path(), "blocked")?;
    c.cmd(request())?;
    owner.unbind(&w)?;
    owner.bind(&dir)?;
    std::fs::write(h.path().join("release"), "99")?;
    barrier(h.path(), "resumed")?;
    c.cmd(C::CancelComposerDraft { draft_id })?;
    d.stop()?;
    assert!(l.accept().is_err());
    Ok(())
}

#[test]
fn revision_oversize_visible_history_never_advertises_success() -> Test {
    let h = tempfile::tempdir()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&l)?, direct(&l)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = configure(&mut c, &list)?;
    p.sub("capacity", timeline(&id), None)?;
    let mut n = 1;
    // Keep each entry under the immutable 32 KiB timeline limit.
    for _ in 0..4 {
        c.chat(&id, "long reply")?;
        let mut io = accept(&l)?;
        headers(&mut io)?;
        delta(&mut io, json!({"content":"x".repeat(26000)}))?;
        done(&mut io)?;
        let events = p.turn("capacity", n)?;
        n += events.len() as u64;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    let bot_id = c.bots()?.remove(0).bot_id;
    let result = c.call(C::SwitchTurnBackend {
        session_id: id.clone(),
        bot_id,
        turn_id: None,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
        target_backend_id: BackendId::new(list[1]["id"].as_str().ok_or("id")?),
        target_model_id: "demo-chat".into(),
    })?;
    assert_eq!(result, Err(ErrorCode::BackendUnavailable));
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM backend_bindings", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    let synced = || {
        db.query_row("SELECT synced_through_seq FROM backend_bindings", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    assert_eq!(synced()?, 8);
    let bot_id = c.bots()?.remove(0).bot_id;
    assert_eq!(
        c.call(C::SwitchTurnBackend {
            session_id: id.clone(),
            bot_id,
            turn_id: None,
            policy: MidTurnSwitchPolicy::NextTurnOnly,
            target_backend_id: BackendId::new(list[0]["id"].as_str().ok_or("id")?),
            target_model_id: "demo-chat".into()
        })?,
        Err(ErrorCode::BackendUnavailable)
    );
    assert_eq!(synced()?, 8);
    assert!(l.accept().is_err());
    drop(db);
    d.stop()
}

#[test]
fn revision_acp_unbind_reaps_before_reply_without_followup_writes() -> Test {
    let h = tempfile::tempdir()?;
    std::fs::write(h.path().join("hold-acp"), [])?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Agy)?;
    let mut c = d.client()?;
    let mut owner = d.client()?;
    let id = read_only_native(&mut c, &route)?;
    let dir = h.path().join("workspace");
    std::fs::create_dir(&dir)?;
    let w = owner.bind(&dir)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: w.clone(),
    })?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TABLE writes(n); INSERT INTO writes VALUES(0); CREATE TRIGGER count_writes AFTER UPDATE OF phase ON live_grants WHEN NEW.phase='dispatched' BEGIN UPDATE writes SET n=n+1; END;")?;
    drop(db);
    let turn = c.chat(&id, "Wait")?.remove(0);
    let start = Instant::now();
    let pid = loop {
        if let Ok(row) = std::fs::read_to_string(h.path().join("acp-starts"))
            && let Ok(pid) = row.trim().parse::<i32>()
        {
            break nix::unistd::Pid::from_raw(pid);
        }
        if start.elapsed() > Duration::from_secs(3) {
            let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
            let n = db.query_row("SELECT n FROM writes", [], |r| r.get::<_, i64>(0))?;
            return Err(format!(
                "ACP init missing, writes={n} started={} active={:?}",
                h.path().join("native-start").exists(),
                c.load(&id)?.active_turns
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(3));
    };
    assert!(c.load(&id)?.active_turns.iter().any(|t| t.turn_id == turn));
    owner.unbind(&w)?;
    let starts = std::fs::read_to_string(h.path().join("acp-starts"))?;
    assert_eq!(starts.lines().count(), 1);
    assert_eq!(starts.trim().parse::<i32>()?, pid.as_raw());
    assert_eq!(
        nix::sys::signal::kill(pid, None),
        Err(nix::errno::Errno::ESRCH)
    );
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT n FROM writes", [], |r| r.get::<_, i64>(0))?,
        1
    );
    drop(db);
    owner.bind(&dir)?;
    assert!(c.load(&id)?.active_turns.is_empty());
    d.stop()
}

// Use the frozen event types at every checkpoint, including the positive
// control. Neither a Rust variant name nor localized error text is a wire key.
fn cancelled_events(db: &rusqlite::Connection, cmd: &C) -> Test<usize> {
    let topic = match cmd {
        C::CancelTurn { session_id, .. } => timeline(session_id),
        C::CancelComposerDraft { draft_id } => draft_topic(draft_id),
        _ => return Err("expected cancellation".into()),
    };
    let mut stmt = db.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq")?;
    let mut count = 0;
    for row in stmt.query_map([serde_json::to_string(&topic)?], |r| r.get::<_, String>(0))? {
        let event: StreamPayload = serde_json::from_str(&row?)?;
        let target = match (cmd, &event) {
            (
                C::CancelTurn {
                    session_id,
                    turn_id,
                },
                StreamPayload::SessionDelta {
                    delta:
                        StreamDeltaEvent::TurnCancelled {
                            session_id: s,
                            turn_id: t,
                            ..
                        },
                },
            ) => session_id == s && turn_id == t,
            (
                C::CancelComposerDraft { draft_id },
                StreamPayload::ComposeDraft {
                    event:
                        ComposeDraftStreamEvent::DraftFailed {
                            draft_id: d, error, ..
                        },
                },
            ) => draft_id == d && error.code == ErrorCode::UserCancelled,
            _ => false,
        };
        count += usize::from(target);
    }
    Ok(count)
}

fn cancellation_ack(cmd: &C) -> A {
    match cmd {
        C::CancelTurn {
            session_id,
            turn_id,
        } => A::TurnCancelAck {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            cleanup: ProcessCleanupStatus::Unknown,
        },
        C::CancelComposerDraft { draft_id } => A::ComposerDraftCancelled {
            draft_id: draft_id.clone(),
        },
        _ => unreachable!("expected cancellation"),
    }
}

#[test]
fn final_explicit_cancellation_waits_for_held_permit() -> Test {
    for draft in [false, true] {
        for bound in [false, true] {
            let h = tempfile::tempdir()?;
            let l = TcpListener::bind("127.0.0.1:0")?;
            l.set_nonblocking(true)?;
            let list = vec![direct(&l)?];
            let d = observed(h.path(), &list, "Admitted")?;
            let mut c = d.client()?;
            let mut owner = d.client()?;
            let id = configure(&mut c, &list)?;
            let scope = if bound {
                let dir = h.path().join("workspace");
                std::fs::create_dir(&dir)?;
                let w = owner.bind(&dir)?;
                c.cmd(C::BindWorkspace {
                    session_id: id.clone(),
                    workspace: w.clone(),
                })?;
                Some(w)
            } else {
                None
            };
            let cancel = if draft {
                let request = ComposeDraftRequest {
                    prompt: "Start".into(),
                    preferred_kind: Some(ComposeDraftKind::Bot),
                    workspace_scope_id: scope.as_ref().and_then(|w| w.scope_id().cloned()),
                    preferred_backend_id: None,
                };
                let A::ComposeDraftStarted { draft_id } =
                    c.cmd(C::StartComposeDraft { request })?
                else {
                    return Err("draft".into());
                };
                C::CancelComposerDraft { draft_id }
            } else {
                C::CancelTurn {
                    session_id: id.clone(),
                    turn_id: c.chat(&id, "Hold")?.remove(0),
                }
            };
            barrier(h.path(), "blocked")?;
            let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
            let revoking = scope.map(|w| std::thread::spawn(move || owner.unbind(&w).is_ok()));
            if bound {
                barrier(h.path(), "closing")?;
            }
            let old = cancel.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel_thread = std::thread::spawn(move || {
                let result = c.call(cancel);
                let _ = tx.send(result.map_err(|e| e.to_string()));
            });
            barrier(h.path(), "stopping")?;
            assert!(
                matches!(
                    rx.recv_timeout(Duration::from_millis(200)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ),
                "early cancel ack"
            );
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM live_grants WHERE phase='dispatched'",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            assert_eq!(cancelled_events(&db, &old)?, 0);
            if let Some(ref j) = revoking {
                assert!(!j.is_finished());
            }
            std::fs::write(h.path().join("release"), "99")?;
            let ack = rx.recv_timeout(Duration::from_secs(3))??;
            // The concurrent unbind may already have removed this active Turn.
            if !(bound && !draft && ack == Err(ErrorCode::NotFound)) {
                assert_eq!(ack, Ok(cancellation_ack(&old)));
            }
            cancel_thread.join().map_err(|_| "join")?;
            if let Some(j) = revoking {
                assert!(j.join().map_err(|_| "unbind")?);
            }
            assert_eq!(cancelled_events(&db, &old)?, 1);
            let mut p = d.client()?;
            if draft {
                assert_eq!(p.cmd(old.clone())?, cancellation_ack(&old));
            } else {
                p.sub("cancel", timeline(&id), None)?;
                assert!(matches!(
                    p.turn("cancel", 1)?.as_slice(),
                    [
                        StreamDeltaEvent::TurnStarted { .. },
                        StreamDeltaEvent::TurnCancelled { .. }
                    ]
                ));
                assert_eq!(p.call(old.clone())?, Err(ErrorCode::NotFound));
            }
            assert_eq!(cancelled_events(&db, &old)?, 1);
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM live_grants WHERE phase='closed'",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
            drop(db);
            d.stop()?;
            assert!(l.accept().is_err());
        }
    }
    Ok(())
}

#[test]
fn final_explicit_acp_cancel_after_initialize_waits_for_driver_exit() -> Test {
    let h = tempfile::tempdir()?;
    let (d, route) = native(h.path(), hex_daemon::platform::Agent::Agy)?;
    let mut c = d.client()?;
    let id = configure(&mut c, &[route])?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    // Count dispatches at the host boundary, not kernel pipe writes.
    db.execute_batch(
        "CREATE TABLE dispatches(n); INSERT INTO dispatches VALUES(0);
       CREATE TRIGGER count_dispatches AFTER UPDATE OF phase ON live_grants
       WHEN NEW.phase='dispatched' BEGIN UPDATE dispatches SET n=n+1; END;",
    )?;
    let dispatched = || db.query_row("SELECT n FROM dispatches", [], |r| r.get::<_, i64>(0));
    std::fs::write(h.path().join("invalid-probe"), "after-initialize")?;
    let turn_id = c.chat(&id, "Cancel after initialize")?.remove(0);
    let key = format!("turn-{turn_id}");
    let cmd = C::CancelTurn {
        session_id: id,
        turn_id,
    };
    barrier(h.path(), "at-dispatch")?;
    assert!(h.path().join("native-start").exists());
    assert_eq!(dispatched()?, 1);
    let cancel = cmd.clone();
    let thread = std::thread::spawn(move || c.call(cancel).map_err(|e| e.to_string()));
    let start = Instant::now();
    while !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM wire_records WHERE kind='Closing' AND id=?)",
        [&key],
        |r| r.get::<_, bool>(0),
    )? {
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(3));
    }
    // Give an erroneous early ACK time to reach the authenticated client.
    std::thread::sleep(Duration::from_millis(200));
    assert!(!thread.is_finished());
    assert_eq!(cancelled_events(&db, &cmd)?, 0);
    std::fs::write(h.path().join("release"), [])?;
    assert_eq!(
        thread.join().map_err(|_| "join")??,
        Ok(cancellation_ack(&cmd))
    );
    assert_eq!(cancelled_events(&db, &cmd)?, 1);
    assert_eq!(dispatched()?, 1);
    assert_eq!(d.client()?.call(cmd.clone())?, Err(ErrorCode::NotFound));
    assert_eq!(cancelled_events(&db, &cmd)?, 1);
    drop(db);
    d.stop()
}

#[test]
fn final_explicit_timeout_retains_a_retryable_stop() -> Test {
    for draft in [false, true] {
        let h = tempfile::tempdir()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        l.set_nonblocking(true)?;
        let list = vec![direct(&l)?];
        let d = observed(h.path(), &list, "Admitted")?;
        let mut c = d.client()?;
        let id = configure(&mut c, &list)?;
        let cancel = if draft {
            let A::ComposeDraftStarted { draft_id } = c.cmd(compose_request("timeout"))? else {
                return Err("draft".into());
            };
            C::CancelComposerDraft { draft_id }
        } else {
            C::CancelTurn {
                session_id: id.clone(),
                turn_id: c.chat(&id, "timeout")?.remove(0),
            }
        };
        barrier(h.path(), "blocked")?;
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        let start = Instant::now();
        // A stop deadline is a retryable backend outage.
        assert_eq!(c.call(cancel.clone())?, Err(ErrorCode::BackendUnavailable));
        assert!(start.elapsed() >= Duration::from_secs(2));
        barrier(h.path(), "stopping")?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM live_grants WHERE phase='dispatched'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(cancelled_events(&db, &cancel)?, 0);
        if !draft {
            assert!(c.load(&id)?.summary.is_running);
        }
        std::fs::write(h.path().join("release"), "99")?;
        barrier(h.path(), "resumed")?;
        assert_eq!(c.cmd(cancel.clone())?, cancellation_ack(&cancel));
        assert_eq!(cancelled_events(&db, &cancel)?, 1);
        if draft {
            assert_eq!(c.cmd(cancel.clone())?, cancellation_ack(&cancel));
        } else {
            assert!(!c.load(&id)?.summary.is_running);
            assert_eq!(c.call(cancel.clone())?, Err(ErrorCode::NotFound));
        }
        assert_eq!(cancelled_events(&db, &cancel)?, 1);
        drop(db);
        d.stop()?;
        assert!(l.accept().is_err());
    }
    Ok(())
}

#[test]
fn final_explicit_stop_never_interrupts_another_member_or_later_turn() -> Test {
    let h = tempfile::tempdir()?;
    let a = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&a)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    configure(&mut c, &list)?;
    let id = pair(&mut c)?;
    p.sub("team", timeline(&id), None)?;
    c.chat(&id, "team question")?;
    let (mut left, body) = accept_body(&a)?;
    let mut right = accept(&a)?;
    if !body.contains("Plan checks") {
        std::mem::swap(&mut left, &mut right);
    }
    let bot = c
        .bots()?
        .into_iter()
        .find(|b| b.display_name == "Analyst")
        .ok_or("bot")?
        .bot_id;
    let turn = c
        .load(&id)?
        .active_turns
        .into_iter()
        .find(|t| t.bot_id == bot)
        .ok_or("turn")?
        .turn_id;
    let cancel = C::CancelTurn {
        session_id: id.clone(),
        turn_id: turn.clone(),
    };
    c.cmd(cancel.clone())?;
    closed(&mut left)?;
    headers(&mut right)?;
    delta(&mut right, json!({"content":"still here"}))?;
    done(&mut right)?;
    let mut events = p.turn("team", 1)?;
    events.extend(p.turn("team", events.len() as u64 + 1)?);
    assert!(
        events
            .iter()
            .any(|e| matches!(e,StreamDeltaEvent::TurnCancelled{turn_id,..} if *turn_id==turn))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,StreamDeltaEvent::TurnCompleted{bot_id,..} if *bot_id!=bot))
    );
    let mut cmd = send_text(&id, "again");
    if let C::SendMessage { mentions, .. } = &mut cmd {
        mentions.push(bot);
    }
    c.cmd(cmd)?;
    let mut next = accept(&a)?;
    assert!(c.call(cancel)?.is_err());
    headers(&mut next)?;
    delta(&mut next, json!({"content":"new generation"}))?;
    done(&mut next)?;
    assert!(matches!(
        p.turn("team", events.len() as u64 + 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    assert!(a.accept().is_err());
    d.stop()
}

#[test]
fn inv_v414_sec6_interrupted_full_text_pending_and_retry() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![direct(&server)?];
    let d = boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = configure(&mut c, &list)?;
    let mut sub = d.client()?;
    sub.sub("partial", timeline(&id), None)?;
    let tid = c.chat(&id, "original question")?.remove(0);
    let mut io = accept(&server)?;
    headers(&mut io)?;
    let visible = "safe prose ".repeat(3500);
    delta(&mut io, json!({"content":visible}))?;
    let mut seen = String::new();
    let mut seq = 1;
    while seen.len() < visible.len() {
        if let StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TextDelta { delta, .. },
        } = sub.event("partial", seq)?
        {
            seen.push_str(&delta);
        }
        seq += 1;
    }
    assert_eq!(seen, visible);
    delta(&mut io, json!({"content":"fixture-only-"}))?;
    std::thread::sleep(Duration::from_millis(80));
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id: tid,
    })?;
    let snapshot = c.load(&id)?;
    assert!(
        matches!(&snapshot.entries.last().ok_or("missing partial")?.kind,TimelineEntryKind::AssistantMessage{interrupted:true,full_text_bytes:Some(size),text,..} if size.get()==visible.len() as u64 && !text.contains("fixture-only-"))
    );
    let A::LastTurnRetried {
        dispatched_turn_ids,
        ..
    } = c.cmd(C::RetryLastTurn {
        command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
        session_id: id.clone(),
    })?
    else {
        return Err("retry".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 1);
    let (mut retry, body) = accept_body(&server)?;
    assert!(body.contains("original question") && !body.contains("fixture-only-"));
    headers(&mut retry)?;
    delta(&mut retry, json!({"content":"completed"}))?;
    done(&mut retry)?;
    assert!(matches!(
        sub.turn("partial", seq)?.last(),
        Some(StreamDeltaEvent::TurnCancelled { .. })
    ));
    drop(retry);
    d.stop()
}

#[test]
fn inv_v414_sec6_acp_without_overlap_cannot_inject() -> Test {
    acp_steering(false, false)
}

#[test]
fn inv_v414_sec6_acp_negotiated_ack_advances_cursor() -> Test {
    acp_steering(true, false)
}

#[test]
fn v415_acp_ack_then_abnormal_eof() -> Test {
    acp_steering(true, true)
}

fn acp_steering(overlap: bool, eof: bool) -> Test {
    let h = tempfile::tempdir()?;
    if eof {
        std::fs::write(h.path().join("eof-after-ack"), [])?;
    }
    for marker in [
        "observe-native",
        if overlap {
            "overlap"
        } else {
            "wait-after-message"
        },
    ] {
        std::fs::write(h.path().join(marker), [])?;
    }
    let (daemon, route) = native(h.path(), hex_daemon::platform::Agent::Agy)?;
    let mut c = daemon.client()?;
    let mut sub = daemon.client()?;
    let id = configure(&mut c, &[route])?;
    sub.sub("acp", timeline(&id), None)?;
    let turn_id = c.chat(&id, "original")?.remove(0);
    sub.event("acp", 1)?;
    assert!(
        matches!(sub.event("acp",2)?,StreamPayload::SessionDelta{delta:StreamDeltaEvent::TextDelta{delta,..}} if delta=="ok ")
    );
    let out = c.cmd(C::SteerTurn {
        session_id: id.clone(),
        turn_id: turn_id.clone(),
        text: "check comments".into(),
        attachment_tokens: vec![],
    })?;
    if overlap {
        assert!(
            matches!(
                out,
                A::TurnSteered {
                    disposition: SteerDisposition::Injected,
                    ..
                }
            ),
            "{out:?}"
        );
        let events = sub.turn("acp", 3)?;
        if eof {
            assert!(
                matches!(events.last(), Some(StreamDeltaEvent::TurnFailed { .. })),
                "{events:?}"
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        StreamDeltaEvent::TurnSteered {
                            disposition: SteerDisposition::Injected,
                            ..
                        }
                    ))
                    .count(),
                1
            );
            daemon.stop()?;
            let restarted = Daemon::launch(h.path(), false)?;
            let snapshot = restarted.client()?.load(&id)?;
            assert_eq!(snapshot.entries.iter().filter(|e|matches!(&e.kind,TimelineEntryKind::UserMessage{steered_turn_id:Some(tid),text,..} if tid==&turn_id && text=="check comments")).count(),1);
            let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
            assert_eq!(db.query_row("SELECT count(*) FROM session_history_fts WHERE session_history_fts MATCH 'comments'",[],|r| r.get::<_,i64>(0))?,1);
            return restarted.stop();
        }
        assert!(
            matches!(events.last(), Some(StreamDeltaEvent::TurnCompleted { .. })),
            "{events:?}"
        );
        let snapshot = c.load(&id)?;
        assert_eq!(snapshot.entries.len(), 3);
        assert!(
            matches!(&snapshot.entries[1].kind,TimelineEntryKind::AssistantMessage{turn_id:tid,interrupted:true,text,..} if tid==&turn_id && text=="ok ")
        );
        assert!(
            matches!(&snapshot.entries[2].kind,TimelineEntryKind::UserMessage{steered_turn_id:Some(tid),text,..} if tid==&turn_id && text=="check comments")
        );
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        let through: i64 = db.query_row(
            "SELECT max(synced_through_seq) FROM backend_bindings",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(through, 3);
        return daemon.stop();
    }
    assert!(matches!(
        out,
        A::TurnSteered {
            disposition: SteerDisposition::QueuedAfterActive,
            ..
        }
    ));
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id,
    })?;
    let snapshot = c.load(&id)?;
    assert!(snapshot.entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{interrupted:true,text,..} if text=="ok ")));
    assert!(!snapshot.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::UserMessage {
            steered_turn_id: Some(_),
            ..
        }
    )));
    daemon.stop()
}
