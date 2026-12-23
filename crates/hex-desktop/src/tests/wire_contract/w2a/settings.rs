use super::*;
use crate::approval;
use serde_json::json;

async fn read_settings(io: &mut UnixStream, settings: AppSettings) -> Test {
    let ClientFrame::Query {
        request_id,
        query: Q::GetAppSettings,
    } = read(io).await?
    else {
        return Err("settings query".into());
    };
    send(
        io,
        &ServerFrame::QueryResult {
            request_id,
            result: S::AppSettings { settings },
        },
    )
    .await
}

#[tokio::test]
async fn settings_snapshot_patch_attestation_recheck_and_persistence() -> Test {
    for mode in [
        "approve",
        "drift",
        "cancel",
        "ack_drift",
        "ordinary",
        "lost_focus",
    ] {
        let m = mock()?;
        let d = desktop(&m);
        let mut current = AppSettings::default();
        current.spend_guardrails.daily_hard_cap_micro_usd = Some(32.into());
        let patch = AppSettingsPatch {
            spend_guardrails: Some(SpendGuardrails::default()),
            completion_sound_enabled: Some(false),
            close_to_tray: Some(false),
            ..Default::default()
        };
        let command = C::UpdateAppSettings {
            patch: patch.clone(),
            host_approval_receipt_id: None,
        };
        let f = ClientFrame::Command {
            request_id: "req".into(),
            command,
        };
        let mut args = json!({"frame":f});
        assert!(
            approval::intent(
                "hex_native_command",
                &tauri::ipc::InvokeBody::Json(args.clone())
            )
            .is_ok()
        );
        args["frame"]["command"]["host_approval_receipt_id"] =
            json!(uuid::Uuid::now_v7().to_string());
        assert!(
            approval::intent("hex_native_command", &tauri::ipc::InvokeBody::Json(args)).is_err()
        );
        let focus = AtomicBool::new(true);
        let client = async {
            if mode == "ordinary" {
                return d.request(Lane::Command, f).await;
            }
            approval::dispatch(
                &d,
                &m.peer,
                approval::Intent::Command(Box::new(f)),
                || focus.load(Ordering::Acquire),
                |body| {
                    let focus = &focus;
                    async move {
                        assert!(body.contains("daily_hard_cap_micro_usd") && body.contains("32"));
                        if mode == "lost_focus" {
                            focus.store(false, Ordering::Release);
                        }
                        if mode == "cancel" {
                            return Err(native::cancelled());
                        }
                        Ok(())
                    }
                },
            )
            .await
        };
        let (result, server) = tokio::join!(client, async {
            let mut q = m.accept(true).await?;
            read_settings(&mut q, current.clone()).await?;
            if matches!(mode, "cancel" | "ordinary" | "lost_focus") {
                return Ok(vec![q]);
            }
            let mut check = current.clone();
            if mode == "drift" {
                check.close_to_tray = false;
            }
            read_settings(&mut q, check).await?;
            if mode == "drift" {
                return Ok(vec![q]);
            }
            let mut private = m.accept(true).await?;
            let attested: serde_json::Value =
                serde_json::from_slice(&wire::read(&mut private).await.map_err(|_| "proof")?)?;
            let resource = approval::digest(&current).map_err(|_| "hash")?;
            assert_eq!(
                attested,
                json!({"AttestHumanApproval":{"kind":"UpdateAppSettings","target_id":"global_app_settings","expected_rev_or_pin":approval::hex(&resource),"resource_digest":resource,"decision_digest":approval::digest(&("UpdateAppSettings",&patch)).map_err(|_|"decision")?}})
            );
            let id = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
            send(&mut private, &json!({"ApprovalAttested":id})).await?;
            let mut c = m.accept(true).await?;
            let ClientFrame::Command {
                request_id,
                command:
                    C::UpdateAppSettings {
                        host_approval_receipt_id: Some(receipt),
                        patch: sent,
                    },
            } = read(&mut c).await?
            else {
                return Err("missing receipt".into());
            };
            assert_eq!(id, receipt);
            assert_eq!(sent, patch);
            let mut settings = crate::settings::patched(current, &patch);
            if mode == "ack_drift" {
                settings.launch_at_login = true;
            }
            send(
                &mut c,
                &ServerFrame::CommandAck {
                    request_id,
                    result: A::AppSettingsUpdated { settings },
                },
            )
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(vec![q, c, private])
        });
        let _held = server?;
        assert_eq!(result.is_ok(), mode == "approve", "{mode} {result:?}");
        if mode == "cancel" {
            assert!(matches!(
                result,
                Err(ProtocolError {
                    code: ErrorCode::UserCancelled,
                    retryable: false,
                    ..
                })
            ));
        }
        assert!(m.peer.live());
    }
    Ok(())
}

#[tokio::test]
async fn new_scope_and_session_commands_need_a_panel_and_never_accept_page_proof() -> Test {
    let cmds = [
        C::AddMcpServer {
            name: "example".into(),
            transport: McpServerTransportSpec::StreamableHttp {
                endpoint_url: "https://example.invalid/api".into(),
            },
            workspace_scope_id: None,
            shared_across_sessions: false,
            idle_timeout_ms: None,
            max_rss_bytes: None,
            secret_refs: vec![],
            host_approval_receipt_id: None,
        },
        C::CreateSkill {
            name: "example".into(),
            trigger_description: "example".into(),
            scope: SkillScope::Global,
            body_markdown: "Test content".into(),
            slash_command: None,
            lifecycle_hook: None,
            host_approval_receipt_id: None,
        },
        C::SetSessionPermissionMode {
            session_id: "session".into(),
            mode: SessionPermissionMode::WorkspaceAuto,
            host_approval_receipt_id: None,
        },
    ];
    for (command, kind) in
        cmds.into_iter()
            .zip(["AddMcpServer", "CreateSkill", "SetSessionPermissionMode"])
    {
        for accept in [true, false] {
            let m = mock()?;
            let d = desktop(&m);
            let session = matches!(command, C::SetSessionPermissionMode { .. });
            let frame = ClientFrame::Command {
                request_id: "rpc".into(),
                command: command.clone(),
            };
            let f = approval::intent(
                "hex_native_command",
                &tauri::ipc::InvokeBody::Json(json!({"frame":frame})),
            )
            .map_err(|_| "native")?;
            let call = approval::dispatch(
                &d,
                &m.peer,
                f,
                || true,
                |body| async move {
                    assert!(body.contains(if session {
                        native::text::current().permission_workspace_auto()
                    } else {
                        "example"
                    }));
                    if session {
                        assert!(!body.contains("WorkspaceAuto"));
                    }
                    if accept {
                        Ok(())
                    } else {
                        Err(native::cancelled())
                    }
                },
            );
            let (result, server) = tokio::join!(call, async {
                let mut held = vec![];
                if session {
                    let mut q = m.accept(true).await?;
                    for _ in 0..if accept { 2 } else { 1 } {
                        let ClientFrame::Query {
                            query: Q::LoadSession { limit: Some(0), .. },
                            request_id,
                        } = read(&mut q).await?
                        else {
                            return Err("session".into());
                        };
                        let snapshot = Box::new(CanonicalSessionSnapshot {
                            summary: summary(WorkspaceScope::Unbound),
                            from_seq: 0.into(),
                            head_seq: 1.into(),
                            truncated: false,
                            entries: vec![],
                            active_turns: vec![],
                            active_cua: None,
                            context_usage: None,
                            proposed_plans: vec![],
                        });
                        send(
                            &mut q,
                            &ServerFrame::QueryResult {
                                request_id,
                                result: S::SessionLoaded { snapshot },
                            },
                        )
                        .await?;
                    }
                    held.push(q);
                }
                if accept {
                    let mut proof = m.accept(true).await?;
                    let request: serde_json::Value = serde_json::from_slice(
                        &wire::read(&mut proof).await.map_err(|_| "read proof")?,
                    )?;
                    use sha2::{Digest, Sha256};
                    let (target, pin, resource, decision) = match kind {
                        "AddMcpServer" => {
                            let spec = (
                                "example",
                                McpServerTransportSpec::StreamableHttp {
                                    endpoint_url: "https://example.invalid/api".into(),
                                },
                                None::<String>,
                                false,
                                None::<u64>,
                                None::<u64>,
                                Vec::<String>::new(),
                            );
                            let r = approval::digest(&spec).map_err(|_| "hash")?;
                            (
                                approval::hex(&r),
                                "global".to_string(),
                                r,
                                approval::digest(&(kind, &spec)),
                            )
                        }
                        "CreateSkill" => {
                            let spec = (
                                "example",
                                "example",
                                SkillScope::Global,
                                "Test content",
                                None::<String>,
                                None::<String>,
                            );
                            (
                                "global:example".into(),
                                approval::hex(&Sha256::digest(b"Test content")),
                                approval::digest(&spec).map_err(|_| "hash")?,
                                approval::digest(&(
                                    kind, spec.0, spec.1, spec.2, spec.3, spec.4, spec.5,
                                )),
                            )
                        }
                        _ => {
                            let s = summary(WorkspaceScope::Unbound);
                            (
                                "session".into(),
                                s.updated_at_ms.get().to_string(),
                                approval::digest(&(
                                    &s.session_id,
                                    &s.target,
                                    &s.workspace,
                                    s.permission_mode,
                                ))
                                .map_err(|_| "hash")?,
                                approval::digest(&(
                                    kind,
                                    "session",
                                    SessionPermissionMode::WorkspaceAuto,
                                )),
                            )
                        }
                    };
                    assert_eq!(
                        request,
                        json!({"AttestHumanApproval":{"kind":kind,"target_id":target,"expected_rev_or_pin":pin,"resource_digest":resource,"decision_digest":decision.map_err(|_|"decision")?}})
                    );
                    let id = ApprovalReceiptId::new(uuid::Uuid::now_v7().to_string());
                    send(&mut proof, &json!({"ApprovalAttested":id})).await?;
                    let mut c = m.accept(true).await?;
                    let ClientFrame::Command {
                        request_id,
                        command: sent,
                    } = read(&mut c).await?
                    else {
                        return Err("command".into());
                    };
                    let mut expected = json!(command);
                    expected["host_approval_receipt_id"] = json!(id);
                    assert_eq!(json!(sent), expected);
                    send(
                        &mut c,
                        &ServerFrame::Error {
                            request_id: Some(request_id),
                            subscription_id: None,
                            error: ProtocolError::new(ErrorCode::Unsupported, "Unsupported"),
                        },
                    )
                    .await?;
                    held.extend([proof, c]);
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(held)
            });
            let _held = server?;
            let expected = if accept {
                ErrorCode::Unsupported
            } else {
                ErrorCode::UserCancelled
            };
            assert_eq!(result.err().map(|e| e.code), Some(expected));
            assert!(m.peer.live());
        }
    }
    Ok(())
}
