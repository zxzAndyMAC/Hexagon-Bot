use super::*;
use crate::{approval::probe, enrollment::Binding};
use serde_json::json;
use tauri::ipc::InvokeBody;

mod exchange;

const SERVICE: &str = "service";
const DRAFT: &str = "01960c1a-7b2e-7a11-8f30-2a2b3c4d5e04";
const MODEL: &str = "vendor/m-1";
const REMOTE: &str = "https://example.invalid/v1/chat/completions";
const LOCAL: &str = "http://127.0.0.1:11434/v1/chat/completions";
const FINGERPRINT: &str = "ref-0123456789ab";

fn request(id: &str, model: Option<&str>) -> ClientFrame {
    ClientFrame::Command {
        request_id: "original".into(),
        command: C::TestService {
            service_or_draft_id: id.into(),
            mode: ServiceTestMode::MinimalGeneration,
            model_id: model.map(str::to_owned),
        },
    }
}

fn ack(id: &str) -> ServerFrame {
    ServerFrame::CommandAck {
        request_id: "original".into(),
        result: A::ServiceTested {
            result: ServiceProbeResult {
                service_or_draft_id: id.into(),
                reachable: true,
                auth_ok: true,
                model_listed: None,
                http_status: Some(200),
                elapsed_ms: 10.into(),
                reason: None,
                verified_until_ms: None,
            },
        },
    }
}

fn parse(frame: &ClientFrame) -> Result<approval::Intent> {
    approval::intent(
        "hex_native_command",
        &InvokeBody::Json(json!({"frame":frame})),
    )
}

async fn quiet(m: &Mock) {
    assert!(
        timeout(Duration::from_millis(10), m.listener.accept())
            .await
            .is_err()
    );
    for io in m.held.lock().await.iter() {
        assert!(!matches!(io.try_read(&mut [0]), Ok(n) if n > 0));
    }
}

#[tokio::test]
async fn paid_route_denies_before_admission_and_catalog_stays_ordinary() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let _full = d.execution.try_acquire_many(3)?;
    let frame = request(SERVICE, Some(MODEL));
    assert_eq!(d.request(Lane::Command, frame.clone()).await, Err(denied()));
    assert_eq!(
        d.rpc_permit(Instant::now() - bridge::PROBE_LIMIT, Lane::Command, &frame)
            .err(),
        Some(denied())
    );
    assert!(parse(&frame).is_ok());
    for field in ["host_approval_receipt_id", "endpoint", "key_state", "name"] {
        let mut args = json!({"frame":frame});
        args["frame"]["command"][field] = json!("forged");
        let body = InvokeBody::Json(args);
        assert!(approval::intent("hex_native_command", &body).is_err());
        assert!(approval::native_frame(&body).is_err());
    }
    quiet(&m).await;
    let mut catalog = request(SERVICE, None);
    if let ClientFrame::Command {
        command: C::TestService { mode, .. },
        ..
    } = &mut catalog
    {
        *mode = ServiceTestMode::Catalog;
    }
    assert!(parse(&catalog).is_err());
    let reply = ack(SERVICE);
    rpc::leg(Lane::Command, &catalog, Some(&reply), Ok(reply.clone())).await
}

#[tokio::test]
async fn model_limit_counts_original_utf8_bytes_before_query_or_prompt() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let exact = "界".repeat(42) + "ab";
    for model in [Some(exact.as_str()), Some(&"a".repeat(128)), Some(" m ")] {
        let frame = request(SERVICE, model);
        assert!(matches!(parse(&frame), Ok(approval::Intent::Command(f)) if *f == frame));
    }
    let mut prompted = false;
    for model in [
        None,
        Some(""),
        Some(" \n\u{3000}"),
        Some(&(exact + "x")),
        Some(&"a".repeat(129)),
    ] {
        let frame = request(SERVICE, model);
        assert!(parse(&frame).is_err());
        assert_eq!(d.request(Lane::Command, frame.clone()).await, Err(denied()));
        let result = probe::run(
            &d,
            &m.peer,
            Instant::now(),
            &frame,
            || true,
            |_| {
                prompted = true;
                std::future::ready(Ok(()))
            },
        )
        .await;
        assert_eq!(result, Err(denied()));
    }
    assert!(!prompted);
    quiet(&m).await;
    Ok(())
}

fn saved() -> ServiceView {
    ServiceView {
        rev: 7.into(),
        endpoint_display: REMOTE.into(),
        key_state: ServiceKeyState::Stored {
            fingerprint_redacted: FINGERPRINT.into(),
        },
        ..wave3::service_view(SERVICE)
    }
}

async fn get(io: &mut UnixStream, service: ServiceView) -> Test {
    let ClientFrame::Query {
        request_id,
        query: Q::GetService { service_id },
    } = read(io).await?
    else {
        return Err("GetService".into());
    };
    assert_eq!(service_id.as_str(), SERVICE);
    send(
        io,
        &ServerFrame::QueryResult {
            request_id,
            result: S::ServiceDetail { service },
        },
    )
    .await
}

fn binding(case: &str) -> Test<Binding> {
    let mut c = enrollment::challenge()?;
    if case == "retained" {
        c.rev_binding = 7.into();
    }
    let mut binding = enrollment::draft(&c, case == "retained");
    if let Binding::Draft {
        prepared, stored, ..
    } = &mut binding
    {
        match case {
            "local" => {
                prepared.endpoint_preview = LOCAL.into();
                prepared.requires_credential_enrollment = false;
            }
            "stored" => *stored = Some((c, FINGERPRINT.into())),
            _ => {}
        }
    }
    Ok(binding)
}

#[tokio::test]
async fn saved_key_state_and_endpoint_must_agree_even_for_local_probes() -> Test {
    for case in [
        "disabled", "missing", "empty", "remote", "local", "cancel", "drift",
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let frame = request(SERVICE, Some(MODEL));
        let mut service = saved();
        match case {
            "disabled" => service.enabled = false,
            "missing" => service.key_state = ServiceKeyState::Missing,
            "empty" => {
                service.key_state = ServiceKeyState::Stored {
                    fingerprint_redacted: String::new(),
                }
            }
            "remote" => service.key_state = ServiceKeyState::LocalNoKey,
            "local" => service.endpoint_display = LOCAL.into(),
            "cancel" => {
                service.endpoint_display = LOCAL.into();
                service.key_state = ServiceKeyState::LocalNoKey;
            }
            _ => {}
        }
        let mut prompted = false;
        let call = probe::run(
            &d,
            &m.peer,
            Instant::now(),
            &frame,
            || true,
            |_| {
                prompted = true;
                std::future::ready(if case == "cancel" {
                    Err(native::cancelled())
                } else {
                    Ok(())
                })
            },
        );
        let (result, server) = tokio::join!(call, async {
            let mut io = m.accept(true).await?;
            get(&mut io, service).await?;
            if case == "drift" {
                get(
                    &mut io,
                    ServiceView {
                        name: "Renamed".into(),
                        ..saved()
                    },
                )
                .await?;
            }
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(prompted, matches!(case, "cancel" | "drift"));
        let error = if case == "cancel" {
            native::cancelled()
        } else {
            denied()
        };
        assert_eq!(result, Err(error), "{case}");
        quiet(&m).await;
    }
    Ok(())
}

#[tokio::test]
async fn retained_key_requires_matching_service_and_rechecks_after_confirmation() -> Test {
    for case in [
        "id", "rev", "endpoint", "protocol", "missing", "disabled", "key",
    ] {
        for initial in [true, false] {
            if initial && case == "key" {
                continue;
            }
            let m = mock()?;
            let d = desktop(&m);
            m.peer
                .grants
                .remember(d.page(), binding("retained")?)
                .map_err(|_| "grant")?;
            let frame = request(DRAFT, Some(MODEL));
            let mut prompted = false;
            let call = probe::run(
                &d,
                &m.peer,
                Instant::now(),
                &frame,
                || true,
                |_| {
                    prompted = true;
                    std::future::ready(Ok(()))
                },
            );
            let (result, server) = tokio::join!(call, async {
                let mut io = m.accept(true).await?;
                if !initial {
                    get(&mut io, saved()).await?;
                }
                let mut other = saved();
                match case {
                    "id" => other.id = "another".into(),
                    "rev" => other.rev = 8.into(),
                    "endpoint" => other.endpoint_display = "https://other.invalid".into(),
                    "protocol" => other.protocol = ModelServiceProtocol::OpenAiResponses,
                    "missing" => other.key_state = ServiceKeyState::Missing,
                    "disabled" => other.enabled = false,
                    _ => {
                        other.key_state = ServiceKeyState::Stored {
                            fingerprint_redacted: "ref-ffffffffffff".into(),
                        }
                    }
                }
                get(&mut io, other).await?;
                m.held.lock().await.push(io);
                Test::Ok(())
            });
            server?;
            assert_eq!(prompted, !initial, "{case}");
            assert!(result.is_err(), "{case}");
            quiet(&m).await;
        }
    }
    Ok(())
}

#[tokio::test]
async fn draft_without_current_local_evidence_never_prompts_or_falls_back() -> Test {
    for case in [
        "page",
        "absent",
        "rev",
        "protocol",
        "endpoint",
        "fingerprint",
        "remote",
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let mut b = binding("stored")?;
        let Binding::Draft {
            prepared, stored, ..
        } = &mut b
        else {
            return Err("draft".into());
        };
        let (c, fp) = stored.as_mut().ok_or("challenge")?;
        match case {
            "rev" => c.rev_binding = 2.into(),
            "protocol" => c.protocol = ModelServiceProtocol::OpenAiResponses,
            "endpoint" => c.endpoint_preview = "https://other.invalid".into(),
            "fingerprint" => fp.clear(),
            "remote" => {
                prepared.requires_credential_enrollment = false;
                *stored = None;
            }
            "absent" => *stored = None,
            _ => {}
        }
        let page = d.page() + u64::from(case == "page");
        m.peer.grants.remember(page, b).map_err(|_| "grant")?;
        let frame = request(DRAFT, Some(MODEL));
        let result = probe::run(
            &d,
            &m.peer,
            Instant::now(),
            &frame,
            || true,
            |_| std::future::ready(Err(native::cancelled())),
        )
        .await;
        assert_eq!(result, Err(denied()), "{case}");
        quiet(&m).await;
    }
    Ok(())
}

#[tokio::test]
async fn cancel_or_change_of_page_focus_peer_or_draft_stops_before_attestation() -> Test {
    for case in ["cancel", "page", "focus", "peer", "draft", "busy"] {
        let m = mock()?;
        let d = desktop(&m);
        m.peer
            .grants
            .remember(d.page(), binding("local")?)
            .map_err(|_| "grant")?;
        let focus = AtomicBool::new(true);
        let frame = request(DRAFT, Some(MODEL));
        let _full = (case == "busy")
            .then(|| d.execution.try_acquire_many(3))
            .transpose()?;
        let result = probe::run(
            &d,
            &m.peer,
            Instant::now(),
            &frame,
            || focus.load(Ordering::Acquire),
            |_| async {
                match case {
                    "cancel" => return Err(native::cancelled()),
                    "page" => {
                        d.navigate();
                    }
                    "focus" => focus.store(false, Ordering::Release),
                    "peer" => {
                        d.host.ready.send_replace(None);
                    }
                    "draft" => {
                        m.peer.grants.take(d.page(), DRAFT)?;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .await;
        let error = match case {
            "cancel" => native::cancelled(),
            "busy" => busy(),
            _ => denied(),
        };
        assert_eq!(result, Err(error), "{case}");
        quiet(&m).await;
    }
    Ok(())
}
