//! Inspect binaries only. Finding a signed file establishes neither vendor
//! identity, credentials nor protocol negotiation.
use super::*;
use crate::platform::{self, Agent, Installation, Pin};
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, path::PathBuf};
const AGENTS: [Agent; 6] = [
    Agent::Codex,
    Agent::Claude,
    Agent::OpenCode,
    Agent::Devin,
    Agent::Agy,
    Agent::Gemini,
];
#[derive(Serialize, Deserialize)]
struct Selection {
    id: BackendId,
    pin: Pin,
}
record!(Selection, BackendId, id);
pub(super) fn init(db: &Connection) -> Result<()> {
    for a in AGENTS {
        db.execute(
            "INSERT OR IGNORE INTO wire_drivers VALUES(?,?)",
            [a.binary(), &fresh()],
        )?;
    }
    Ok(())
}
fn status(
    id: BackendId,
    name: &str,
    installation: InstallationState,
    ts: SafeU64,
    demo: bool,
) -> AgentBackendStatus {
    let orthogonal = BackendOrthogonalState {
        installation,
        auth: if demo {
            AuthState::NotRequired
        } else {
            AuthState::Unknown
        },
        protocol: if demo {
            ProtocolState::Cli
        } else {
            ProtocolState::Unknown
        },
        profile_name: None,
        driver_version: env!("CARGO_PKG_VERSION").into(),
        privilege_boundary: ExecutionPrivilegeBoundary::LocalUserPrivilege,
        inspected_at_ms: ts,
    };
    let ui_status = derive_backend_ui_status(&orthogonal, None, false, None);
    AgentBackendStatus {
        backend_id: id,
        host_id: ExecutionHostId::local(),
        display_name: if demo {
            format!("Offline demo · {name}")
        } else {
            name.into()
        },
        kind: if matches!(name, "agy" | "devin" | "opencode") {
            BackendKind::Acp
        } else {
            BackendKind::Cli
        },
        capabilities: CapabilityMask {
            streaming: demo,
            native_tools: false,
            mcp_injection: false,
            session_resume: false,
            multimodal_vision: false,
            exact_usage_tokens: false,
            quota_probe: false,
            cua_compatible: false,
            cancel_inflight: demo,
        },
        orthogonal,
        ui_status,
        available_models: if demo {
            vec![format!("demo-{name}")]
        } else {
            vec![]
        },
        quota: None,
        credential_handle_id: None,
    }
}
impl Kernel {
    fn home(&self) -> Result<PathBuf> {
        let root = self.store.root.canonicalize()?;
        if root.ends_with(".hexagon/v2/run") {
            return root
                .ancestors()
                .nth(3)
                .map(PathBuf::from)
                .ok_or(Error::Denied);
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or(Error::Denied)
    }
    fn inspect_agent(
        &self,
        a: Agent,
        id: &BackendId,
        pin: Option<Pin>,
    ) -> Result<platform::Inspection> {
        let profile = uuid::Uuid::try_parse(id.as_str())
            .map_err(|_| Error::Invalid)?
            .try_into()?;
        let mut path = std::env::var_os("PATH").unwrap_or_default();
        path.push(OsString::from(
            ":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
        ));
        platform::inspect(a, &self.home()?, &path, profile, 1, pin)
    }
    pub(super) fn backends(&self, refresh: bool) -> Result<Vec<AgentBackendStatus>> {
        let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
        if !cache.is_empty() && !refresh {
            return Ok(cache.clone());
        }
        let drivers = self.store.db.call(|db| {
            let mut stmt = db.prepare("SELECT name,id FROM wire_drivers ORDER BY rowid")?;
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    BackendId::new(r.get::<_, String>(1)?),
                ))
            })?
            .map(|r| {
                let (name, id) = r?;
                let pin = Selection::find(db, &id)?.map(|p| p.pin);
                Ok((name, id, pin))
            })
            .collect::<Result<Vec<_>>>()
        })?;
        let mut list = vec![];
        for (name, id, pin) in drivers {
            let Some(a) = AGENTS.into_iter().find(|a| a.binary() == name) else {
                valid(matches!(name.as_str(), "offline" | "backup"))?;
                list.push(status(
                    id,
                    &name,
                    InstallationState::Available {
                        resolved_path: None,
                        version: Some(env!("CARGO_PKG_VERSION").into()),
                        binary_fingerprint: None,
                    },
                    self.epoch,
                    true,
                ));
                continue;
            };
            let report = self.inspect_agent(a, &id, pin)?;
            let ts = safe(report.observed_at)?;
            let installation = match report.installation {
                Installation::Missing => InstallationState::Missing,
                Installation::Blocked => InstallationState::Blocked {
                    reason: "Signature or permissions check failed".into(),
                },
                Installation::Ambiguous => InstallationState::Ambiguous {
                    candidate_paths: (0..report.count())
                        .filter_map(|i| report.candidate(i).map(|r| r.path().display().to_string()))
                        .collect(),
                    pinned_path: None,
                },
                Installation::Available => {
                    let agent = report.selected()?;
                    InstallationState::Available {
                        resolved_path: Some(agent.path().display().to_string()),
                        version: None,
                        binary_fingerprint: Some(Sha256Hex::new(agent.fingerprint())),
                    }
                }
            };
            list.push(status(id, &name, installation, ts, false));
        }
        *cache = list.clone();
        drop(cache);
        self.changes.notify();
        Ok(list)
    }
    pub(super) fn guide(
        &self,
        runtime: &mut super::super::Runtime<'_>,
        backend_id: BackendId,
        action: GuideAction,
    ) -> Result<A> {
        let known = self
            .backends(false)?
            .into_iter()
            .find(|b| b.backend_id == backend_id)
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let a = AGENTS
            .into_iter()
            .find(|a| a.binary() == known.display_name)
            .ok_or(Error::Rpc(ErrorCode::Unsupported))?;
        let result = match action {
            GuideAction::PinBinaryPath { binary_path } => {
                // Compare literal canonical candidate paths. Never resolve the DTO or
                // run a binary supplied by the caller.
                let report = self.inspect_agent(a, &backend_id, None)?;
                let selected = (0..report.count())
                    .filter_map(|i| report.candidate(i))
                    .find(|r| r.path().to_str() == Some(binary_path.as_str()))
                    .ok_or(Error::Denied)?;
                let selection = Selection {
                    id: backend_id.clone(),
                    pin: selected.pin(),
                };
                self.store.db.write(move |db| selection.save(db))?;
                self.backends(true)?;
                GuideResult::BinaryPathPinned {
                    backend_id,
                    resolved_path: binary_path,
                }
            }
            GuideAction::RequestInstallPlan if a == Agent::Codex => {
                let (plan_id, official_source_url, expected_version) = if self.installer.is_some() {
                    let super::super::Reply::InstallDetails {
                        confirmation,
                        source,
                        version,
                        ..
                    } = runtime.preview()?
                    else {
                        return Err(Error::Denied);
                    };
                    (confirmation.to_string(), source, Some(version))
                } else {
                    (
                        fresh(),
                        "https://github.com/openai/codex/releases".into(),
                        None,
                    )
                };
                GuideResult::InstallPlanReady {
                    plan: InstallGuidePlan {
                        plan_id,
                        backend_id,
                        official_source_url,
                        expected_version,
                        target_dir: self.home()?.join(".local/bin").display().to_string(),
                        display_command: "Install a host-staged Codex release".into(),
                        signature_verification_hint:
                            "Requires a staged release with matching digest and signature".into(),
                        requires_user_confirmation: true,
                    },
                }
            }
            GuideAction::ConfirmInstall { plan_id } if a == Agent::Codex => {
                runtime.install(uuid::Uuid::try_parse(&plan_id).map_err(|_| Error::Denied)?)?;
                GuideResult::InstallStarted {
                    backend_id,
                    run_ref_id: plan_id,
                }
            }
            GuideAction::OpenKeychainPrompt { service_label: _ } => {
                GuideResult::KeychainEnrollmentRequired {
                    backend_id,
                    keychain_service: "Hexagon".into(),
                    account_hint: a.binary().into(),
                }
            }
            _ => return Err(Error::Rpc(ErrorCode::Unsupported)),
        };
        Ok(A::BackendGuideResult { result })
    }
}
