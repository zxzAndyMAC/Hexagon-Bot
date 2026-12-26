//! Wave 3.5.1 desktop native PTY login bridge regression tests (`w351-live-cli-acp-contract.md` §4).

use super::*;
use crate::{
    events::{BackendLoginExitEvent, BackendLoginOutputEvent, GuideEvent, GuideSink},
    invoke::{
        GuideLoginCloseArgs, GuideLoginStartArgs, GuideLoginWriteArgs, extract_https_urls,
        sanitize_guide_buffer, strip_ansi_and_controls,
    },
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

async fn read_json(io: &mut UnixStream) -> Test<Value> {
    Ok(serde_json::from_slice(
        &timeout(wire::LIMIT, wire::read(io))
            .await?
            .map_err(|_| "frame")?,
    )?)
}

fn sample_backend(
    backend_id: &BackendId,
    display_name: &str,
    digest_hex: &str,
) -> AgentBackendStatus {
    AgentBackendStatus {
        backend_id: backend_id.clone(),
        host_id: ExecutionHostId::local(),
        display_name: display_name.to_owned(),
        kind: if display_name == "agy" {
            BackendKind::Acp
        } else {
            BackendKind::Cli
        },
        capabilities: CapabilityMask::default(),
        orthogonal: BackendOrthogonalState {
            installation: InstallationState::Available {
                resolved_path: Some(format!("/opt/homebrew/bin/{display_name}")),
                version: Some("1.0.0".into()),
                binary_fingerprint: Some(Sha256Hex::new(digest_hex)),
            },
            auth: AuthState::SignedOut,
            protocol: if display_name == "agy" {
                ProtocolState::Acp
            } else {
                ProtocolState::Cli
            },
            profile_name: None,
            driver_version: "1.0.0".into(),
            privilege_boundary: ExecutionPrivilegeBoundary::LocalUserPrivilege,
            inspected_at_ms: SafeU64::ZERO,
        },
        ui_status: BackendUiStatus {
            primary: BackendUiPrimaryState::Unauthenticated,
            sub_badges: Vec::new(),
            cooling_down_until_ms: None,
        },
        available_models: Vec::new(),
        quota: None,
        credential_handle_id: None,
        brand_key: None,
        product_icon_key: None,
        model_descriptors: Vec::new(),
        steer_capability: SteerCapability::default(),
        dispatch_readiness: None,
        execution_readiness: None,
    }
}

fn test_sink() -> (GuideSink, tokio::sync::mpsc::UnboundedReceiver<GuideEvent>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: GuideSink = Arc::new(move |ev| {
        let _ = tx.send(ev);
    });
    (sink, rx)
}

async fn serve_open_handshake(
    io: &mut UnixStream,
    backend_id: &BackendId,
    display_name: &str,
    expected_agent: &str,
    pin_bytes: [u8; 32],
    pin_hex: &str,
) -> Test {
    let ClientFrame::Query {
        request_id: list_req_id,
        query: QueryRequest::ListBackends { kind_filter: None },
    } = read(io).await?
    else {
        return Err("expected ListBackends".into());
    };
    send(
        io,
        &ServerFrame::QueryResult {
            request_id: list_req_id,
            result: QueryResponse::BackendList {
                backends: vec![sample_backend(backend_id, display_name, pin_hex)],
            },
        },
    )
    .await?;

    assert_eq!(
        read_json(io).await?,
        json!({ "Inspect": [expected_agent, backend_id, true] })
    );
    let pin = json!({
        "fingerprint": pin_bytes.to_vec(),
        "agent": expected_agent,
        "profile": backend_id,
        "adapter": 1,
    });
    send(io, &json!({ "Candidates": [null, [pin]] })).await?;
    assert_eq!(read_json(io).await?, json!({ "Bind": [backend_id, pin] }));
    send(io, &"Ok").await?;

    let ClientFrame::Command {
        request_id: guide_req_id,
        command:
            CommandRequest::GuideBackend {
                backend_id: req_bid,
                action: GuideAction::StartPtyLogin,
            },
    } = read(io).await?
    else {
        return Err("expected StartPtyLogin".into());
    };
    assert_eq!(&req_bid, backend_id);
    send(
        io,
        &ServerFrame::CommandAck {
            request_id: guide_req_id,
            result: CommandResponse::BackendGuideResult {
                result: GuideResult::PtyLoginOpened {
                    backend_id: backend_id.clone(),
                    pty_session_id: "pty-w351".into(),
                },
            },
        },
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn w351_1_mock_daemon_full_guide_chain_agy_gemini_and_post_exit_probe() -> Test {
    for (display_name, expected_agent, byte) in
        [("agy", "Agy", 0xab_u8), ("gemini", "Gemini", 0xcd_u8)]
    {
        let m = mock()?;
        let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
        host.ready.send_replace(Some(m.peer.clone()));
        let state = Desktop::new(host, Shortcut::new());
        let backend_id = BackendId::new(uuid::Uuid::now_v7().to_string());
        let pin_bytes = [byte; 32];
        let pin_hex: String = pin_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let (sink, mut rx) = test_sink();
        let page = state.page();

        let server = {
            let m = m.clone();
            let backend_id = backend_id.clone();
            tokio::spawn(async move {
                let mut io = m.accept(true).await?;
                serve_open_handshake(
                    &mut io,
                    &backend_id,
                    display_name,
                    expected_agent,
                    pin_bytes,
                    &pin_hex,
                )
                .await?;

                assert_eq!(read_json(&mut io).await?, json!("ReadGuide"));
                send(&mut io, &"Ok").await?;
                let first =
                    b"\x1b[32mVisit https://auth.example.com/device and http://bad.example.com\r\n";
                io.write_u32(first.len() as u32).await?;
                io.write_all(first).await?;

                loop {
                    let req = read_json(&mut io).await?;
                    if req == json!("ReadGuide") {
                        send(&mut io, &"Pending").await?;
                    } else {
                        assert_eq!(req, json!("WriteGuide"));
                        let written = wire::read(&mut io).await.map_err(|_| "write bytes")?;
                        assert_eq!(written, b"CODE-1234\n");
                        send(&mut io, &"Ok").await?;
                        break;
                    }
                }

                assert_eq!(read_json(&mut io).await?, json!("ReadGuide"));
                send(&mut io, &"Ok").await?;
                let done = b"Login complete\r\n";
                io.write_u32(done.len() as u32).await?;
                io.write_all(done).await?;

                assert_eq!(read_json(&mut io).await?, json!("ReadGuide"));
                send(&mut io, &"GuideEof").await?;
                assert_eq!(read_json(&mut io).await?, json!("CloseGuide"));
                send(&mut io, &"Ok").await?;

                // Post-exit background ProbeAllBackends { include_login_shell_path: true }.
                let mut probe_io = m.accept(true).await?;
                let ClientFrame::Command {
                    request_id,
                    command:
                        CommandRequest::ProbeAllBackends {
                            include_login_shell_path,
                        },
                } = read(&mut probe_io).await?
                else {
                    return Err("expected ProbeAllBackends after exit".into());
                };
                assert!(include_login_shell_path);
                send(
                    &mut probe_io,
                    &ServerFrame::CommandAck {
                        request_id,
                        result: CommandResponse::BackendsProbed {
                            backends: Vec::new(),
                            probed_at_ms: SafeU64::from_u32(10),
                        },
                    },
                )
                .await?;
                Test::Ok((io, probe_io))
            })
        };

        let started = state
            .guide
            .start_with_peer(page, backend_id.clone(), m.peer.clone(), sink)
            .await
            .map_err(|e| format!("start failed: {e:?}"))?;
        assert_eq!(started.backend_id, backend_id);

        let first_event = timeout(wire::LIMIT, rx.recv())
            .await?
            .ok_or("missing output")?;
        let GuideEvent::Output(BackendLoginOutputEvent {
            session_id,
            backend_id: ev_bid,
            chunk,
            urls,
        }) = first_event
        else {
            return Err("expected output event".into());
        };
        assert_eq!(session_id, started.session_id);
        assert_eq!(ev_bid, backend_id);
        assert_eq!(
            chunk,
            "Visit https://auth.example.com/device and http://bad.example.com\n"
        );
        assert_eq!(urls, vec!["https://auth.example.com/device"]);

        state
            .guide
            .write_session(page, &started.session_id, "CODE-1234\n".into())
            .map_err(|e| format!("write failed: {e:?}"))?;

        let mut saw_done_chunk = false;
        let exit_event = loop {
            match timeout(wire::LIMIT, rx.recv())
                .await?
                .ok_or("missing event")?
            {
                GuideEvent::Output(out) => {
                    if out.chunk.contains("Login complete") {
                        saw_done_chunk = true;
                    }
                }
                GuideEvent::Exit(exit) => break exit,
            }
        };
        assert!(saw_done_chunk);
        assert_eq!(
            exit_event,
            BackendLoginExitEvent {
                session_id: started.session_id,
                backend_id,
                reason: "eof",
            }
        );

        let _sockets = timeout(wire::LIMIT, server).await???;
        assert!(m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn w351_2_validates_backend_id_invoke_args_single_session_busy_and_event_allowlist() -> Test {
    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host, Shortcut::new());
    let page = state.page();

    // Invalid backend_id rejected fail-closed before touching daemon.
    for bad in ["", "   ", "bad\nid", "bad\0id", &"x".repeat(129)] {
        let (sink, _rx) = test_sink();
        let err = state
            .guide
            .start_with_peer(page, BackendId::new(bad), m.peer.clone(), sink)
            .await
            .err()
            .ok_or("expected invalid backend_id rejection")?;
        assert_eq!(err.code, ErrorCode::InvalidFrame);
    }

    // Invoke arg structs accept camelCase + snake_case aliases and hard-reject unknown fields.
    assert!(serde_json::from_value::<GuideLoginStartArgs>(json!({"backendId": "b-1"})).is_ok());
    assert!(serde_json::from_value::<GuideLoginStartArgs>(json!({"backend_id": "b-1"})).is_ok());
    assert!(
        serde_json::from_value::<GuideLoginStartArgs>(
            json!({"backendId": "b-1", "command": "/bin/sh"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<GuideLoginWriteArgs>(json!({"sessionId": "s-1", "input": "\n"}))
            .is_ok()
    );
    assert!(
        serde_json::from_value::<GuideLoginWriteArgs>(json!({"session_id": "s-1", "input": "\n"}))
            .is_ok()
    );
    assert!(
        serde_json::from_value::<GuideLoginWriteArgs>(
            json!({"sessionId": "s-1", "input": "x", "extra": true})
        )
        .is_err()
    );
    assert!(serde_json::from_value::<GuideLoginCloseArgs>(json!({"sessionId": "s-1"})).is_ok());
    assert!(serde_json::from_value::<GuideLoginCloseArgs>(json!({"session_id": "s-1"})).is_ok());
    assert!(
        serde_json::from_value::<GuideLoginCloseArgs>(json!({"sessionId": "s-1", "force": true}))
            .is_err()
    );

    // Gate::new(2) on Pending.guide admits 2 concurrent permits and rejects the 3rd with busy().
    let p1 = state.pending.guide.enter().map_err(|_| "permit 1")?;
    let p2 = state.pending.guide.enter().map_err(|_| "permit 2")?;
    assert_eq!(state.pending.guide.enter().err(), Some(busy()));
    drop((p1, p2));

    // Events allowlist admits both guide events for main window and rejects foreign windows.
    for ev in [events::BACKEND_LOGIN_OUTPUT, events::BACKEND_LOGIN_EXIT] {
        assert!(events::allowed(ev, &tauri::EventTarget::Any));
        assert!(events::allowed(
            ev,
            &tauri::EventTarget::webview_window("main")
        ));
        assert!(events::allowed(ev, &tauri::EventTarget::labeled("main")));
        assert!(!events::allowed(
            ev,
            &tauri::EventTarget::webview_window("other")
        ));
    }

    // Active session rejects concurrent start with busy() (ErrorCode::RateLimited) and checks write bounds.
    let backend_id = BackendId::new(uuid::Uuid::now_v7().to_string());
    let pin_bytes = [0x42_u8; 32];
    let pin_hex: String = pin_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let (sink, mut rx) = test_sink();

    let server = {
        let m = m.clone();
        let backend_id = backend_id.clone();
        tokio::spawn(async move {
            let mut io = m.accept(true).await?;
            serve_open_handshake(&mut io, &backend_id, "codex", "Codex", pin_bytes, &pin_hex)
                .await?;
            loop {
                let req = read_json(&mut io).await?;
                if req == json!("ReadGuide") {
                    send(&mut io, &"Pending").await?;
                } else {
                    assert_eq!(req, json!("CloseGuide"));
                    send(&mut io, &"Ok").await?;
                    break;
                }
            }
            let mut probe_io = m.accept(true).await?;
            let ClientFrame::Command {
                request_id,
                command: CommandRequest::ProbeAllBackends { .. },
            } = read(&mut probe_io).await?
            else {
                return Err("expected ProbeAllBackends".into());
            };
            send(
                &mut probe_io,
                &ServerFrame::CommandAck {
                    request_id,
                    result: CommandResponse::BackendsProbed {
                        backends: Vec::new(),
                        probed_at_ms: SafeU64::ZERO,
                    },
                },
            )
            .await?;
            Test::Ok((io, probe_io))
        })
    };

    let started = state
        .guide
        .start_with_peer(page, backend_id.clone(), m.peer.clone(), sink)
        .await
        .map_err(|e| format!("start failed: {e:?}"))?;

    let (second_sink, _second_rx) = test_sink();
    assert_eq!(
        state
            .guide
            .start_with_peer(page, backend_id.clone(), m.peer.clone(), second_sink)
            .await
            .err(),
        Some(busy())
    );
    assert_eq!(
        state
            .guide
            .write_session(page, &started.session_id, String::new())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );
    assert_eq!(
        state
            .guide
            .write_session(page, &started.session_id, "a".repeat(1_025))
            .err()
            .map(|e| e.code),
        Some(ErrorCode::InvalidFrame)
    );
    assert_eq!(
        state
            .guide
            .write_session(page + 1, &started.session_id, "ok".into())
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unauthorized)
    );
    assert_eq!(
        state
            .guide
            .close_session(page, "wrong-session")
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unauthorized)
    );

    state
        .guide
        .close_session(page, &started.session_id)
        .map_err(|e| format!("close failed: {e:?}"))?;
    let GuideEvent::Exit(exit) = timeout(wire::LIMIT, rx.recv())
        .await?
        .ok_or("missing exit")?
    else {
        return Err("expected exit".into());
    };
    assert_eq!(exit.reason, "closed");
    let _sockets = timeout(wire::LIMIT, server).await???;
    Ok(())
}

#[test]
fn w351_3_url_extraction_reuses_strict_https_validator_and_sanitizes_ansi_utf8() {
    let raw = concat!(
        "Open (https://a.example.com/1), <https://a.example.com/1> ",
        "http://insecure.example.com/ javascript:alert(1) file:///etc/passwd ",
        "data:text/html,<h1>x</h1> blob:https://evil.example.com/uuid ",
        "https://user:pass@secret.example.com/ https://user@secret.example.com/ ",
        "https://example.com./ ",
        "https://b.example.com/2 https://c.example.com/3 https://d.example.com/4 ",
        "https://e.example.com/5 https://f.example.com/6 https://g.example.com/7 ",
        "https://h.example.com/8 https://i.example.com/9 https://j.example.com/10"
    );
    let urls = extract_https_urls(raw);
    assert_eq!(
        urls,
        vec![
            "https://a.example.com/1",
            "https://b.example.com/2",
            "https://c.example.com/3",
            "https://d.example.com/4",
            "https://e.example.com/5",
            "https://f.example.com/6",
            "https://g.example.com/7",
            "https://h.example.com/8",
        ]
    );

    // Strip CSI, OSC (BEL & ST), DCS, 2-byte ESC, C0 controls, and normalize CRLF.
    let ansi = "\x1b[32mOK\x1b[0m \x1b]0;Title\x07\x1b]8;;https://hid.example.com\x1b\\link\x1b]8;;\x1b\\\x1b(B\x07\r\n\t你好";
    assert_eq!(strip_ansi_and_controls(ansi), "OK link\n\t你好");

    // Incomplete trailing UTF-8 multi-byte character is retained until completed when !force.
    let mut pending = Zeroizing::new(b"hi\xe4\xb8".to_vec());
    let first = sanitize_guide_buffer(&mut pending, false);
    assert_eq!(first, vec![("hi".to_owned(), Vec::new())]);
    assert_eq!(pending.as_slice(), b"\xe4\xb8");
    pending.push(0xad); // completes '中' (E4 B8 AD)
    let second = sanitize_guide_buffer(&mut pending, false);
    assert_eq!(second, vec![("中".to_owned(), Vec::new())]);
    assert!(pending.is_empty());

    // Multi-byte UTF-8 > 4 KiB splits cleanly on char boundaries with every chunk <= 4096 bytes.
    let big = "中".repeat(2_000); // 6,000 bytes
    let mut big_buf = Zeroizing::new(big.as_bytes().to_vec());
    let chunks = sanitize_guide_buffer(&mut big_buf, true);
    assert_eq!(chunks.len(), 2);
    assert!(chunks.iter().all(|(c, _)| c.len() <= 4_096));
    let rejoined: String = chunks.into_iter().map(|(c, _)| c).collect();
    assert_eq!(rejoined, big);
}

#[tokio::test]
async fn w351_4_page_reload_and_exit_close_all_reap_pty() -> Test {
    // Verify main.rs wires state.guide.close_all() in both on_page_load(!ready) and RunEvent::Exit.
    let main_src = include_str!("../main.rs");
    assert!(
        main_src.matches("state.guide.close_all();").count() >= 2,
        "main.rs must invoke state.guide.close_all() on both page reload (!ready) and Exit"
    );

    for use_navigate in [true, false] {
        let m = mock()?;
        let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
        host.ready.send_replace(Some(m.peer.clone()));
        let state = Desktop::new(host, Shortcut::new());
        let page = state.page();
        let backend_id = BackendId::new(uuid::Uuid::now_v7().to_string());
        let pin_bytes = [0x99_u8; 32];
        let pin_hex: String = pin_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let (sink, mut rx) = test_sink();

        let server = {
            let m = m.clone();
            let backend_id = backend_id.clone();
            tokio::spawn(async move {
                let mut io = m.accept(true).await?;
                serve_open_handshake(
                    &mut io,
                    &backend_id,
                    "claude",
                    "Claude",
                    pin_bytes,
                    &pin_hex,
                )
                .await?;
                loop {
                    let req = read_json(&mut io).await?;
                    if req == json!("ReadGuide") {
                        send(&mut io, &"Pending").await?;
                    } else {
                        assert_eq!(req, json!("CloseGuide"));
                        send(&mut io, &"Ok").await?;
                        break;
                    }
                }
                let mut probe_io = m.accept(true).await?;
                let ClientFrame::Command {
                    request_id,
                    command: CommandRequest::ProbeAllBackends { .. },
                } = read(&mut probe_io).await?
                else {
                    return Err("expected ProbeAllBackends".into());
                };
                send(
                    &mut probe_io,
                    &ServerFrame::CommandAck {
                        request_id,
                        result: CommandResponse::BackendsProbed {
                            backends: Vec::new(),
                            probed_at_ms: SafeU64::ZERO,
                        },
                    },
                )
                .await?;
                Test::Ok((io, probe_io))
            })
        };

        let started = state
            .guide
            .start_with_peer(page, backend_id, m.peer.clone(), sink)
            .await
            .map_err(|e| format!("start failed: {e:?}"))?;

        if use_navigate {
            // Simulates on_page_load(!ready) -> state.navigate() -> close_all().
            let _ = state.navigate();
        } else {
            // Simulates RunEvent::Exit -> state.guide.close_all().
            state.guide.close_all();
        }

        // Active session is cleared immediately; late write fails closed with NotFound.
        assert_eq!(
            state
                .guide
                .write_session(page, &started.session_id, "late\n".into())
                .err()
                .map(|e| e.code),
            Some(ErrorCode::NotFound)
        );

        let GuideEvent::Exit(exit) = timeout(wire::LIMIT, rx.recv())
            .await?
            .ok_or("missing exit")?
        else {
            return Err("expected exit event".into());
        };
        assert_eq!(exit.reason, "closed");
        let _sockets = timeout(wire::LIMIT, server).await???;
        assert!(m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn w351_5_renderer_command_still_hard_rejects_raw_start_pty_login() -> Test {
    let cmd = CommandRequest::GuideBackend {
        backend_id: BackendId::new("backend-1"),
        action: GuideAction::StartPtyLogin,
    };
    let err = bridge::renderer_command(&cmd)
        .err()
        .ok_or("renderer_command must reject raw StartPtyLogin")?;
    assert_eq!(err.code, ErrorCode::Unsupported);

    let m = mock()?;
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    let state = Desktop::new(host, Shortcut::new());
    let frame = ClientFrame::Command {
        request_id: RequestId::new("req-raw-pty"),
        command: cmd,
    };
    assert_eq!(
        state
            .request(Lane::Command, frame)
            .await
            .err()
            .map(|e| e.code),
        Some(ErrorCode::Unsupported)
    );
    assert!(
        timeout(Duration::from_millis(20), m.listener.accept())
            .await
            .is_err()
    );
    Ok(())
}
