use super::*;
use crate::enrollment::{self as grants, Binding};
use serde_json::json;
use zeroize::Zeroizing;

fn expiry() -> Test<SafeU64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    Ok(SafeU64::new(now as u64 + 120000)?)
}

fn command(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: "original".into(),
        command,
    }
}

pub(super) fn challenge() -> Test<CredentialEnrollmentChallenge> {
    let line = include_str!("../../attestation-vectors.txt")
        .lines()
        .next()
        .ok_or("fixture")?;
    let mut c: CredentialEnrollmentChallenge =
        serde_json::from_str(line.rsplit_once(' ').ok_or("fixture")?.0)?;
    c.expires_at_ms = expiry()?;
    Ok(c)
}

pub(super) fn draft(c: &CredentialEnrollmentChallenge, update: bool) -> Binding {
    Binding::Draft {
        prepared: PreparedServiceDraft {
            draft_id: c.draft_id.clone(),
            endpoint_preview: c.endpoint_preview.clone(),
            protocol: c.protocol,
            requires_credential_enrollment: !update,
            expires_at_ms: c.expires_at_ms,
        },
        target: update.then(|| "service".into()),
        revision: update.then_some(c.rev_binding),
        stored: None,
    }
}

#[tokio::test]
async fn enrollment_requires_private_deposit_before_public_ack_and_burns_on_failure() -> Test {
    for mode in 0..9 {
        let m = mock()?;
        let d = desktop(&m);
        let mut c = challenge()?;
        let request = command(C::BeginCredentialEnrollment {
            draft_id: c.draft_id.clone(),
        });
        assert_eq!(
            d.request(Lane::Command, request.clone()).await,
            Err(denied())
        );
        m.peer
            .grants
            .remember(d.page(), draft(&c, false))
            .map_err(|_| "draft")?;
        match mode {
            1 => c.endpoint_preview = "https://other.invalid".into(),
            2 => c.protocol = ModelServiceProtocol::GeminiNative,
            3 => c.expires_at_ms = 1.into(),
            _ => {}
        }
        let reply = ServerFrame::CommandAck {
            request_id: "original".into(),
            result: A::CredentialEnrollmentStarted {
                challenge: c.clone(),
            },
        };
        let secret = b"synthetic-entry-marker";
        let call = grants::begin(
            &d,
            &m.peer,
            d.page(),
            &request,
            || true,
            |body| async move {
                assert!(!matches!(mode, 1..=3));
                assert!(body.contains("https://example.invalid"));
                if mode == 4 {
                    return Err(native::cancelled());
                }
                Ok(Zeroizing::new(secret.to_vec()))
            },
        );
        let (actual, server) = tokio::join!(call, async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, request);
            send(&mut io, &reply).await?;
            m.held.lock().await.push(io);
            if matches!(mode, 0 | 5..=8) {
                let mut private = m.accept(true).await?;
                if mode == 7 {
                    // Close after authentication but before the first deposit write.
                    return Test::Ok(());
                }
                let header = wire::read(&mut private).await.map_err(|_| "header")?;
                let cipher = wire::read(&mut private).await.map_err(|_| "binary")?;
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&header)?,
                    json!({"DepositCredential":{"receipt_id":c.credential_receipt_id,"binding_digest":approval::digest(&c).map_err(|_|"digest")?}})
                );
                assert_eq!(cipher.len(), secret.len() + 28);
                assert!(!cipher.windows(secret.len()).any(|b| b == secret));
                if mode == 8 {
                    private
                        .write_all(b"\0\0\0\x40synthetic-entry-marker")
                        .await?;
                    private.shutdown().await?;
                    return Test::Ok(());
                }
                let ack = match mode {
                    5 => json!("Rejected"),
                    6 => {
                        json!({"CredentialDeposited":{"fingerprint_redacted":"synthetic-entry-marker"}})
                    }
                    _ => json!({"CredentialDeposited":{"fingerprint_redacted":"ref-0123456789ab"}}),
                };
                send(&mut private, &ack).await?;
                m.held.lock().await.push(private);
            }
            Test::Ok(())
        });
        server?;
        assert!(!format!("{actual:?}").contains("synthetic-entry-marker"));
        if mode == 0 {
            assert_eq!(actual, Ok(reply));
            let grant = m
                .peer
                .grants
                .take(d.page(), c.draft_id.as_str())
                .map_err(|_| "registered")?;
            let create = |receipt| C::CreateService {
                command_id: "new".into(),
                draft_id: c.draft_id.clone(),
                credential_receipt_id: receipt,
                enabled: true,
            };
            assert!(grant.matches(&create(Some(c.credential_receipt_id.clone()))));
            assert!(!grant.matches(&create(Some("forged".into()))));
            assert!(!grant.matches(&create(None)));
            let saved = |fingerprint: &str| ServerFrame::CommandAck {
                request_id: "original".into(),
                result: A::ServiceSaved {
                    service: ServiceView {
                        id: "service".into(),
                        rev: 1.into(),
                        preset_id: None,
                        brand_key: None,
                        name: "Offline".into(),
                        protocol: c.protocol,
                        endpoint_display: c.endpoint_preview.clone(),
                        enabled: true,
                        key_state: ServiceKeyState::Stored {
                            fingerprint_redacted: fingerprint.into(),
                        },
                        test_state: ServiceTestState::Untested,
                        model_count: 0,
                        is_background_utility: false,
                        is_image_generation: false,
                    },
                },
            };
            assert!(!grant.confirms(&saved("ref-ffffffffffff")));
            assert!(grant.confirms(&saved("ref-0123456789ab")));
        } else if mode >= 7 {
            assert_eq!(actual, Err(unavailable()));
            assert!(!m.peer.live());
        } else if mode == 4 {
            assert_eq!(actual, Err(native::cancelled()));
        } else {
            assert_eq!(actual, Err(denied()));
        }
        assert!(m.peer.grants.take(d.page(), c.draft_id.as_str()).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn service_reuse_requires_same_peer_document_target_and_revision() -> Test {
    let m = mock()?;
    let d = desktop(&m);
    let c = challenge()?;
    m.peer
        .grants
        .remember(d.page(), draft(&c, true))
        .map_err(|_| "draft")?;
    let id = c.draft_id.as_str();
    assert!(m.peer.grants.take(d.page() + 1, id).is_err());
    assert!(mock()?.peer.grants.take(d.page(), id).is_err());
    let grant = m.peer.grants.take(d.page(), id).map_err(|_| "grant")?;
    let update = |service: &str, rev: u32| C::UpdateService {
        command_id: "save".into(),
        service_id: service.into(),
        expected_rev: rev.into(),
        draft_id: c.draft_id.clone(),
        credential_receipt_id: None,
    };
    assert!(grant.matches(&update("service", 1)));
    assert!(!grant.matches(&update("wrong", 1)));
    assert!(!grant.matches(&update("service", 2)));
    d.navigate();
    assert!(!grant.valid(d.page()));
    Ok(())
}

fn complete(plan: &ConnectorAuthPlan) -> ClientFrame {
    command(C::CompleteConnectorAuth {
        command_id: "cmd".into(),
        connector_id: plan.connector_id.clone(),
        challenge_id: plan.challenge_id.clone(),
        credential_receipt_id: None,
    })
}

fn connector(local: bool) -> Test<ConnectorAuthPlan> {
    Ok(ConnectorAuthPlan {
        connector_id: "connector".into(),
        kind: ConnectorKind::GitHub,
        challenge_id: uuid::Uuid::now_v7().to_string(),
        requested_scopes: vec!["read".into()],
        auth_url_hint: None,
        uses_local_delegate: local,
        expires_at_ms: expiry()?,
    })
}

#[test]
fn connector_avatar_is_a_lowercase_digest_in_both_replies() -> Test {
    let plan = connector(false)?;
    let frame = complete(&plan);
    assert_eq!(crate::bridge::reply_budget(&frame).as_secs(), 15);
    let ClientFrame::Command { command, .. } = frame else {
        return Err("completion".into());
    };
    for (digest, valid) in [
        ("af".repeat(32), true),
        ("A".repeat(64), false),
        ("g".repeat(64), false),
        ("a".repeat(63), false),
        ("a".repeat(65), false),
        (format!("{}\n", "a".repeat(63)), false),
    ] {
        let connector = ConnectorView {
            id: plan.connector_id.clone(),
            kind: plan.kind,
            display_name: "GitHub".into(),
            status: ConnectorStatus::Connected,
            account_display: Some("@alice".into()),
            avatar_hash: Some(Sha256Hex::new(digest)),
            scopes: vec![],
            brand_key: "github".into(),
            rev: 1.into(),
        };
        let list = S::ConnectorList {
            connectors: vec![connector.clone()],
        };
        assert_eq!(crate::v3::query(&Q::ListConnectors, &list), valid);
        let mut unsafe_display = connector.clone();
        unsafe_display.account_display = Some("@sk-li".into());
        assert!(!crate::v3::query(
            &Q::ListConnectors,
            &S::ConnectorList {
                connectors: vec![unsafe_display.clone()]
            }
        ));
        assert!(!crate::v3::command(
            &command,
            &A::ConnectorAuthCompleted {
                connector: unsafe_display
            }
        ));
        let ack = A::ConnectorAuthCompleted { connector };
        assert_eq!(crate::v3::command(&command, &ack), valid);
    }
    Ok(())
}

#[tokio::test]
async fn connector_prepare_to_completion_is_single_use_and_route_bound() -> Test {
    for local in [true, false] {
        let m = mock()?;
        let d = desktop(&m);
        let plan = connector(local)?;
        let prepare = command(C::PrepareConnectorAuth {
            connector_id: None,
            kind: plan.kind,
            requested_scopes: plan.requested_scopes.clone(),
            workspace_hint: None,
        });
        let prepared = ServerFrame::CommandAck {
            request_id: "original".into(),
            result: A::ConnectorAuthPrepared { plan: plan.clone() },
        };
        let req = complete(&plan);
        let (actual, io) = tokio::join!(d.request(Lane::Command, prepare.clone()), async {
            let mut io = m.accept(true).await?;
            assert_eq!(read(&mut io).await?, prepare);
            send(&mut io, &prepared).await?;
            Test::Ok(io)
        });
        let mut io = io?;
        assert_eq!(actual, Ok(prepared));
        let client = async {
            if local {
                d.request(Lane::Command, req.clone()).await
            } else {
                grants::complete(
                    &d,
                    &m.peer,
                    d.page(),
                    req.clone(),
                    || true,
                    Some(|body: String| async move {
                        assert!(body.contains("read"));
                        Ok(Zeroizing::new(b"synthetic".to_vec()))
                    }),
                )
                .await
            }
        };
        let (actual, server) = tokio::join!(client, async {
            if !local {
                let mut private = m.accept(true).await?;
                let header = wire::read(&mut private).await.map_err(|_| "header")?;
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&header)?,
                    json!({"DepositCredential":{"receipt_id":plan.challenge_id,"binding_digest":approval::digest(&plan).map_err(|_|"digest")?}})
                );
                assert_eq!(
                    wire::read(&mut private)
                        .await
                        .map_err(|_| "encrypted")?
                        .len(),
                    37
                );
                send(
                    &mut private,
                    &json!({"CredentialDeposited":{"fingerprint_redacted":"ref-0123456789ab"}}),
                )
                .await?;
                m.held.lock().await.push(private);
            }
            let mut expected = req.clone();
            if !local
                && let ClientFrame::Command {
                    command:
                        C::CompleteConnectorAuth {
                            credential_receipt_id,
                            ..
                        },
                    ..
                } = &mut expected
            {
                *credential_receipt_id = Some(plan.challenge_id.clone().into());
            }
            assert_eq!(read(&mut io).await?, expected);
            let ack = ServerFrame::CommandAck {
                request_id: "original".into(),
                result: A::ConnectorAuthCompleted {
                    connector: ConnectorView {
                        id: plan.connector_id.clone(),
                        kind: plan.kind,
                        display_name: "offline".into(),
                        status: ConnectorStatus::Connected,
                        account_display: None,
                        avatar_hash: None,
                        scopes: plan.requested_scopes.clone(),
                        brand_key: "github".into(),
                        rev: 1.into(),
                    },
                },
            };
            send(&mut io, &ack).await?;
            Test::Ok(ack)
        });
        assert_eq!(actual, Ok(server?));
        assert_eq!(d.request(Lane::Command, req).await, Err(denied()));
    }
    Ok(())
}

#[tokio::test]
async fn connector_wrong_route_page_peer_id_ttl_and_renderer_proof_fail_closed() -> Test {
    for mode in 0..7 {
        let m = mock()?;
        let d = desktop(&m);
        let mut plan = connector(mode != 0)?;
        if mode == 1 {
            plan.expires_at_ms = 1.into();
        }
        let result = m
            .peer
            .grants
            .remember(d.page(), Binding::Connector(plan.clone()));
        if mode == 1 {
            assert_eq!(result, Err(denied()));
            continue;
        }
        assert_eq!(result, Ok(()));
        if mode == 2 {
            plan.connector_id = "other".into();
        }
        if mode == 3 {
            plan.challenge_id = uuid::Uuid::now_v7().to_string();
        }
        if mode == 4 {
            d.navigate();
        }
        let mut req = complete(&plan);
        if mode == 5
            && let ClientFrame::Command {
                command:
                    C::CompleteConnectorAuth {
                        credential_receipt_id,
                        ..
                    },
                ..
            } = &mut req
        {
            *credential_receipt_id = Some(plan.challenge_id.into());
            assert!(
                approval::intent(
                    "hex_native_command",
                    &tauri::ipc::InvokeBody::Json(json!({"frame":req}))
                )
                .is_err()
            );
        }
        if mode == 6 {
            assert_eq!(
                grants::complete(
                    &d,
                    &m.peer,
                    d.page(),
                    req,
                    || true,
                    Some(|_| async { Err(native::cancelled()) })
                )
                .await,
                Err(denied())
            );
        } else {
            assert_eq!(d.request(Lane::Command, req).await, Err(denied()));
        }
    }
    Ok(())
}
