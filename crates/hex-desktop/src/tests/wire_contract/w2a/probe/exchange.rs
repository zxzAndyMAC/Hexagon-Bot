use super::*;
use sha2::Digest;

// Independent compact JSON vectors. Literal object order matters for ServiceKeyState.
fn vector(bytes: &str, pin: &str) -> [u8; 32] {
    let hash: [u8; 32] = Sha256::digest(bytes.as_bytes()).into();
    assert_eq!(approval::hex(&hash), pin);
    hash
}

fn expected(case: &str, id: &str) -> Test<String> {
    let resource = match case {
        "saved" => vector(
            r#"["service",7,"https://example.invalid/v1/chat/completions","open_ai_chat",{"kind":"stored","fingerprint_redacted":"ref-0123456789ab"}]"#,
            "3e18cc8d1cb9c73a2927f100f94047cf88fdf0add3830f25ee558c20970a611e",
        ),
        "retained" => vector(
            r#"["01960c1a-7b2e-7a11-8f30-2a2b3c4d5e04",7,"https://example.invalid/v1/chat/completions","open_ai_chat",{"kind":"stored","fingerprint_redacted":"ref-0123456789ab"}]"#,
            "3d01b9297b02b7196347e27125c9a9089dd5f94177e1b47199a4e7a1aff9952f",
        ),
        "stored" => vector(
            r#"["01960c1a-7b2e-7a11-8f30-2a2b3c4d5e04",1,"https://example.invalid/v1/chat/completions","open_ai_chat",{"kind":"stored","fingerprint_redacted":"ref-0123456789ab"}]"#,
            "c6df25be76987b7270b364d00b69f4440d19106026081987048ab483f93ea192",
        ),
        "local" => vector(
            r#"["01960c1a-7b2e-7a11-8f30-2a2b3c4d5e04",1,"http://127.0.0.1:11434/v1/chat/completions","open_ai_chat",{"kind":"local_no_key"}]"#,
            "483ea61cac2096196632bc5e330535b1b137f9ea52fe25ddf5a978ae4e082ce0",
        ),
        _ => return Err("unknown fixture".into()),
    };
    let decision = if case == "saved" {
        vector(
            r#"["TestServiceMinimalGeneration","service","vendor/m-1"]"#,
            "3c6861d36223d2956f9ef86e70c6250e82ba19c268c4a03b7595faadcaa325ba",
        )
    } else {
        vector(
            r#"["TestServiceMinimalGeneration","01960c1a-7b2e-7a11-8f30-2a2b3c4d5e04","vendor/m-1"]"#,
            "b0fd655024f6f4741758c669253891cfcd47abfc56f91b842c5ed245953882b2",
        )
    };
    let rev = if matches!(case, "saved" | "retained") {
        7
    } else {
        1
    };
    Ok(format!(
        r#"{{"AttestHumanApproval":{{"kind":"TestServiceMinimalGeneration","target_id":"{id}","resource_digest":{},"expected_rev_or_pin":"{rev}","decision_digest":{}}}}}"#,
        serde_json::to_string(&resource)?,
        serde_json::to_string(&decision)?,
    ))
}

#[tokio::test]
async fn exact_proof_then_original_frame_once_without_consuming_draft() -> Test {
    for case in ["saved", "retained", "stored", "local"] {
        let m = mock()?;
        let d = desktop(&m);
        let id = if case == "saved" { SERVICE } else { DRAFT };
        if id == DRAFT {
            m.peer
                .grants
                .remember(d.page(), binding(case)?)
                .map_err(|_| "grant")?;
        }
        let frame = request(id, Some(MODEL));
        let reply = ack(id);
        let approval::Intent::Command(f) = parse(&frame).map_err(|_| "route")? else {
            return Err("native command".into());
        };
        let mut confirmed = false;
        let call = probe::run(
            &d,
            &m.peer,
            Instant::now(),
            &f,
            || true,
            |body| {
                confirmed = true;
                assert_eq!(d.execution.available_permits(), 3);
                assert!(d.selection.try_acquire().is_err());
                let url = if case == "local" { LOCAL } else { REMOTE };
                for text in [id, url, "open_ai_chat", MODEL, "API"] {
                    assert!(body.contains(text), "{case} {text}");
                }
                assert!(!body.contains(FINGERPRINT));
                if case == "saved" {
                    assert!(body.contains("Offline"));
                }
                std::future::ready(Ok(()))
            },
        );
        let (result, server) = tokio::join!(call, async {
            if matches!(case, "saved" | "retained") {
                let mut io = m.accept(true).await?;
                get(&mut io, saved()).await?;
                get(&mut io, saved()).await?;
                m.held.lock().await.push(io);
            }
            let mut private = m.accept(true).await?;
            let bytes = wire::read(&mut private).await.map_err(|_| "proof")?;
            assert_eq!(bytes, expected(case, id)?.as_bytes());
            assert_eq!(d.execution.available_permits(), 2);
            let receipt = uuid::Uuid::now_v7().to_string();
            send(&mut private, &json!({"ApprovalAttested":receipt})).await?;
            m.held.lock().await.push(private);
            let mut io = m.accept(true).await?;
            let bytes = wire::read(&mut io).await.map_err(|_| "command")?;
            let original = format!(
                r#"{{"type":"command","request_id":"original","command":{{"op":"test_service","service_or_draft_id":"{id}","mode":"minimal_generation","model_id":"vendor/m-1"}}}}"#
            );
            assert_eq!(bytes, original.as_bytes());
            assert_eq!(bytes, serde_json::to_vec(&frame)?);
            send(&mut io, &reply).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert!(confirmed);
        assert_eq!(result, Ok(reply));
        assert_eq!(d.execution.available_permits(), 3);
        if id == DRAFT {
            assert!(m.peer.grants.take(d.page(), id).is_ok());
        }
        quiet(&m).await;
    }
    Ok(())
}

#[tokio::test]
async fn missing_wrong_reused_or_revoked_private_receipt_never_forwards() -> Test {
    for case in ["reject", "wrong", "malformed", "replay", "page", "grant"] {
        let m = mock()?;
        let d = desktop(&m);
        m.peer
            .grants
            .remember(d.page(), binding("stored")?)
            .map_err(|_| "grant")?;
        let frame = request(DRAFT, Some(MODEL));
        let receipt = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
        if case == "replay" {
            m.peer.claim_receipt(&receipt).map_err(|_| "claim")?;
        }
        let call = probe::run(
            &d,
            &m.peer,
            Instant::now(),
            &frame,
            || true,
            |_| async { Ok(()) },
        );
        let (result, server) = tokio::join!(call, async {
            let mut io = m.accept(true).await?;
            let _ = wire::read(&mut io).await.map_err(|_| "proof")?;
            if case == "page" {
                d.navigate();
            }
            if case == "grant" {
                m.peer.grants.take(d.page(), DRAFT).map_err(|_| "consume")?;
            }
            let response = match case {
                "reject" => json!("Rejected"),
                "wrong" => json!({"CredentialDeposited":{"fingerprint_redacted":FINGERPRINT}}),
                "malformed" => json!({"ApprovalAttested":"wrong-id"}),
                _ => json!({"ApprovalAttested":receipt}),
            };
            send(&mut io, &response).await?;
            m.held.lock().await.push(io);
            Test::Ok(())
        });
        server?;
        assert_eq!(result, Err(denied()), "{case}");
        assert_eq!(d.execution.available_permits(), 3);
        quiet(&m).await;
    }
    Ok(())
}

#[tokio::test]
async fn one_deadline_excludes_human_time_and_isolates_each_pending_socket() -> Test {
    for stage in ["expired", "get", "attest", "sent"] {
        let m = mock()?;
        let d = desktop(&m);
        let frame = request(SERVICE, Some(MODEL));
        let mut prompted = false;
        let mut started = Instant::now() - bridge::PROBE_LIMIT;
        if stage != "expired" {
            started += Duration::from_millis(350);
        }
        let call = probe::run(
            &d,
            &m.peer,
            started,
            &frame,
            || true,
            |_| {
                prompted = true;
                async {
                    if stage == "sent" {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                    }
                    Ok(())
                }
            },
        );
        let (result, server) = tokio::join!(call, async {
            if stage == "expired" {
                return Test::Ok(());
            }
            let mut io = m.accept(true).await?;
            if stage == "get" {
                assert!(matches!(
                    read(&mut io).await?,
                    ClientFrame::Query {
                        query: Q::GetService { .. },
                        ..
                    }
                ));
            } else {
                get(&mut io, saved()).await?;
                get(&mut io, saved()).await?;
                m.held.lock().await.push(io);
                io = m.accept(true).await?;
                let _ = wire::read(&mut io).await.map_err(|_| "proof")?;
                if stage == "sent" {
                    send(
                        &mut io,
                        &json!({"ApprovalAttested":uuid::Uuid::now_v7().to_string()}),
                    )
                    .await?;
                    m.held.lock().await.push(io);
                    io = m.accept(true).await?;
                    assert_eq!(read(&mut io).await?, frame);
                }
            }
            assert_eq!(
                timeout(Duration::from_secs(2), io.read(&mut [0])).await??,
                0
            );
            Test::Ok(())
        });
        server?;
        let error = if stage == "sent" {
            bridge::unconfirmed()
        } else {
            unavailable()
        };
        assert_eq!(result, Err(error), "{stage}");
        assert_eq!(prompted, matches!(stage, "attest" | "sent"));
        assert!(m.peer.live());
        assert_eq!(d.execution.available_permits(), 3);
        quiet(&m).await;
    }
    Ok(())
}
