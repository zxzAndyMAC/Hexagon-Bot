//! Public frames express intent only. Only the managed peer can register and
//! consume a proof; the renderer never chooses the proof or the reviewed data.
pub mod review;
use crate::{
    Desktop, Result,
    bridge::Lane,
    busy, denied, invalid, invoke_args, native, unavailable,
    wire::{self, Peer},
    workspace,
};
use hex_protocol::{CommandRequest as C, *};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{Manager, WebviewWindow, ipc::InvokeBody};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    request_id: RequestId,
    plan_id: BackendUpdatePlanId,
    expected_pin: Sha256Hex,
}

pub enum Intent {
    Update(Update),
    Command(Box<ClientFrame>),
}

mod fields;
pub(crate) mod probe;

pub fn intent(name: &str, body: &InvokeBody) -> Result<Intent> {
    if name == "hex_confirm_backend_update" {
        return invoke_args(body).map(Intent::Update);
    }
    native_frame(body).and_then(|frame| match &frame {
        ClientFrame::Command {
            command: C::TestService { .. },
            ..
        } if name == "hex_native_command" => {
            probe::parameters(&frame)?;
            Ok(Intent::Command(Box::new(frame)))
        }
        ClientFrame::Command {
            command:
                C::ResolveToolApproval {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::AddMcpServer {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::CreateSkill {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::UpdateAppSettings {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::SetSessionPermissionMode {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::BeginCredentialEnrollment { .. }
                | C::CompleteConnectorAuth {
                    credential_receipt_id: None,
                    ..
                }
                | C::ResolveNeedsYou {
                    host_approval_receipt_id: None,
                    ..
                },
            ..
        } => Ok(Intent::Command(Box::new(frame))),
        _ => Err(denied()),
    })
}

pub fn native_frame(body: &InvokeBody) -> Result<ClientFrame> {
    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Args {
        frame: ClientFrame,
    }
    let args: Args = invoke_args(body)?;
    let InvokeBody::Json(input) = body else {
        return Err(invalid());
    };
    if !fields::valid(input, &serde_json::to_value(&args).map_err(|_| invalid())?) {
        return Err(denied());
    }
    Lane::Command.validate(&args.frame)?;
    Ok(args.frame)
}

#[derive(Serialize, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    TestServiceMinimalGeneration,
    SetSessionPermissionMode,
    ResolveToolApproval,
    UpdateAppSettings,
    AddMcpServer,
    CreateSkill,
    BackendUpdateConfirm,
    NeedsYouHookApproval,
    NeedsYouRecoveryConfirm,
}
#[derive(Serialize)]
pub enum Request<'a> {
    DepositCredential {
        receipt_id: &'a str,
        binding_digest: [u8; 32],
    },
    AttestHumanApproval {
        kind: Kind,
        target_id: &'a str,
        resource_digest: [u8; 32],
        expected_rev_or_pin: String,
        decision_digest: [u8; 32],
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Reply {
    CredentialDeposited { fingerprint_redacted: String },
    ApprovalAttested(ApprovalReceiptId),
    Rejected,
}

pub fn digest(value: &impl Serialize) -> Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(value).map_err(|_| invalid())?).into())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn update<'a>(plan: &'a BackendUpdatePlan, pin: &Sha256Hex) -> Result<Request<'a>> {
    if !plan.runnable
        || &plan.expected_pin != pin
        || !crate::pair::sha256_hex(pin.as_str())
        || !future(plan.expires_at_ms)
    {
        return Err(denied());
    }
    let display = hex(&Sha256::digest(plan.display_command.as_bytes()));
    Ok(Request::AttestHumanApproval {
        kind: Kind::BackendUpdateConfirm,
        target_id: plan.plan_id.as_str(),
        expected_rev_or_pin: pin.as_str().into(),
        resource_digest: digest(&(&plan.plan_id, &plan.backend_id, pin, &plan.display_command))?,
        decision_digest: digest(&(&plan.plan_id, &plan.backend_id, pin, display))?,
    })
}

fn normalize(decision: &mut NeedsYouDecision, note: &mut Option<String>) {
    if note.as_ref().is_some_and(|n| n.trim().is_empty()) {
        *note = None;
    }
    if let NeedsYouDecision::ConfirmRecovery { new_command_id, .. } = decision {
        *new_command_id = None;
    }
}

fn review<'a>(
    e: &'a NeedsYouEntry,
    decision: &NeedsYouDecision,
    note: &Option<String>,
) -> Result<(Request<'a>, String)> {
    if !e.requires_host_approval_receipt {
        return Err(denied());
    }
    let lang = native::text::current();
    let scope = e
        .workspace_scope_id
        .as_ref()
        .map_or(lang.unbound(), |s| s.as_str());
    let (kind, action, choice) = match (&e.detail, decision) {
        (
            NeedsYouDetail::HookApproval { summary: s },
            NeedsYouDecision::Approve | NeedsYouDecision::Deny,
        ) if crate::pair::public_plan(s) && s.expires_at_ms.is_none_or(future) => {
            let operation = match &s.action {
                ScmHookActionKind::Push { remote } => lang.push((&format_args!("{remote:?}"),))?,
                ScmHookActionKind::WorktreeSetup { setup_label } => {
                    lang.setup((&format_args!("{setup_label:?}"),))?
                }
            };
            (
                Kind::NeedsYouHookApproval,
                lang.hook((
                    &operation,
                    &s.worktree_id,
                    &s.plan_id,
                    &s.combined_digest,
                    &lang.flag(s.hooks_enabled_by_user),
                ))?,
                if matches!(decision, NeedsYouDecision::Approve) {
                    lang.approve()
                } else {
                    lang.deny()
                },
            )
        }
        (
            NeedsYouDetail::RecoveryCheckpoint { entry: r },
            NeedsYouDecision::ConfirmRecovery {
                decision: choice,
                new_command_id: None,
            },
        ) if r.status == RecoveryCheckpointStatus::Review => (
            Kind::NeedsYouRecoveryConfirm,
            lang.recovery((
                &format_args!("{:?}", r.summary),
                &r.session_id,
                &r.turn_id,
                &r.command_id,
                &r.action_id,
                &r.attempt_count,
                &lang.flag(r.has_unknown_external_write),
            ))?,
            match choice {
                RecoveryHumanDecision::ConfirmResume => lang.resume(),
                RecoveryHumanDecision::Abandon => lang.abandon(),
            },
        ),
        _ => return Err(denied()),
    };
    let note_text = note
        .as_ref()
        .map_or_else(|| "—".to_owned(), |n| format!("{n:?}"));
    let body = lang.review((&action, &scope, &e.item_id, &e.rev, &choice, &note_text))?;
    Ok((
        Request::AttestHumanApproval {
            kind,
            target_id: e.item_id.as_str(),
            resource_digest: digest(e)?,
            expected_rev_or_pin: e.rev.to_string(),
            decision_digest: digest(&(decision, note))?,
        },
        body,
    ))
}

pub fn future(time: SafeU64) -> bool {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|now| now.as_millis() < u128::from(time.get()))
}

pub async fn entry(peer: &Peer, id: &NeedsYouEntryId) -> Result<NeedsYouEntry> {
    let QueryResponse::NeedsYouList { entries } = crate::bridge::query(
        peer,
        QueryRequest::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )
    .await?
    else {
        return Err(denied());
    };
    let mut found = entries.into_iter().filter(|e| &e.item_id == id);
    let item = found.next().ok_or_else(denied)?;
    if found.next().is_some() {
        return Err(denied());
    }
    Ok(item)
}

pub fn v7(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| {
        u.get_version_num() == 7 && u.get_variant() == uuid::Variant::RFC4122 && u.to_string() == id
    })
}

pub async fn control(
    peer: &Peer,
    proof: &Request<'_>,
    binary: Option<&[u8]>,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<Reply> {
    let mut link = peer.private_link().await?;
    let data = wire::encode(proof)?;
    let mut started = false;
    peer.send_tracked(&link.io, &data, &mut started, valid)
        .await?;
    if let Some(bytes) = binary {
        peer.send_tracked(&link.io, bytes, &mut started, valid)
            .await?;
    }
    let answer = peer.transport(
        tokio::time::timeout(wire::LIMIT, wire::read_rpc(&mut link.io))
            .await
            .map_err(|_| unavailable())?,
    )?;
    let reply: Reply = serde_json::from_slice(&answer).map_err(|_| invalid())?;
    link.park();
    Ok(reply)
}

async fn attest(
    peer: &Peer,
    proof: &Request<'_>,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<ApprovalReceiptId> {
    match control(peer, proof, None, valid).await? {
        Reply::ApprovalAttested(id) if v7(id.as_str()) => {
            peer.claim_receipt(&id)?;
            valid().then_some(id).ok_or_else(denied)
        }
        _ => Err(denied()),
    }
}

pub async fn run(
    view: WebviewWindow,
    page: u64,
    epoch: u64,
    peer: Arc<Peer>,
    intent: Intent,
    started: Instant,
) -> Result<ServerFrame> {
    let state = view.state::<Desktop>();
    let live = || state.page() == page && native::epoch() == epoch && peer.live();
    if !live() || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let prompt = |body| native::panel(&view, page, body, true);
    if let Intent::Command(f) = &intent
        && let ClientFrame::Command { command, .. } = f.as_ref()
    {
        match command {
            C::TestService { .. } => {
                return probe::run(&state, &peer, started, f, live, |body| {
                    native::confirm(&view, page, body)
                })
                .await;
            }
            C::BeginCredentialEnrollment { .. } => {
                return crate::enrollment::begin(&state, &peer, page, f, live, prompt).await;
            }
            C::CompleteConnectorAuth { .. } => {
                return crate::enrollment::complete(
                    &state,
                    &peer,
                    page,
                    *f.clone(),
                    live,
                    Some(prompt),
                )
                .await;
            }
            _ => {}
        }
    }
    dispatch(&state, &peer, intent, live, |body| {
        native::confirm(&view, page, body)
    })
    .await
}

pub async fn dispatch<F: Future<Output = Result<()>>>(
    state: &Desktop,
    peer: &Peer,
    intent: Intent,
    live: impl Fn() -> bool + Sync,
    confirm: impl FnOnce(String) -> F,
) -> Result<ServerFrame> {
    let _prompt = state.selection.try_acquire().map_err(|_| busy())?;
    if !live() {
        return Err(denied());
    }
    let issued;
    let (mut settings, mut login) = (None, None);
    let mut expiry = None;
    let frame = match intent {
        Intent::Update(u) => {
            if !crate::v3::id(u.request_id.as_str()) {
                return Err(invalid());
            }
            let p = peer.plan(&u.plan_id).ok_or_else(denied)?;
            let proof = update(&p, &u.expected_pin)?;
            peer.claim(state.page(), &p)?;
            let body = native::text::current().update((
                &p.backend_id,
                &format_args!(
                    "{:?} → {:?}",
                    p.from_version.as_deref().unwrap_or("—"),
                    p.target_version
                ),
                &format_args!("{:?}", p.channel),
                &serde_json::to_string(&p.install_path_kind).map_err(|_| invalid())?,
                &p.plan_id,
                &p.expected_pin,
                &format_args!("{:?}", p.display_command),
                &format_args!("{:?}", p.rollback_hint),
            ))?;
            confirm(body).await?;
            if !live() || !future(p.expires_at_ms) {
                return Err(denied());
            }
            issued = Instant::now();
            let approval_receipt_id =
                attest(peer, &proof, &|| live() && future(p.expires_at_ms)).await?;
            ClientFrame::Command {
                request_id: u.request_id,
                command: C::ConfirmBackendUpdate {
                    plan_id: u.plan_id,
                    expected_pin: u.expected_pin,
                    approval_receipt_id,
                },
            }
        }
        Intent::Command(mut f) if matches!(f.as_ref(),ClientFrame::Command{command,..} if review::handles(command)) =>
        {
            let ClientFrame::Command { command, .. } = f.as_mut() else {
                return Err(denied());
            };
            (issued, settings, login) = review::authorize(peer, command, &live, confirm).await?;
            *f
        }
        Intent::Command(f) => {
            let ClientFrame::Command {
                request_id,
                command:
                    C::ResolveNeedsYou {
                        item_id,
                        mut decision,
                        mut note,
                        host_approval_receipt_id: None,
                    },
            } = *f
            else {
                return Err(denied());
            };
            normalize(&mut decision, &mut note);
            let item = entry(peer, &item_id).await?;
            let (proof, body) = review(&item, &decision, &note)?;
            if let NeedsYouDetail::HookApproval { summary } = &item.detail {
                expiry = summary.expires_at_ms;
            }
            if !live() {
                return Err(denied());
            }
            confirm(body).await?;
            if !live() || entry(peer, &item_id).await? != item {
                return Err(denied());
            }
            review(&item, &decision, &note)?;
            issued = Instant::now();
            let receipt = attest(peer, &proof, &|| live() && expiry.is_none_or(future)).await?;
            ClientFrame::Command {
                request_id,
                command: C::ResolveNeedsYou {
                    item_id,
                    decision,
                    note,
                    host_approval_receipt_id: Some(receipt),
                },
            }
        }
    };

    let _permit = state.permit(&frame)?;
    let valid = || {
        live()
            && expiry.is_none_or(future)
            && issued.elapsed() < Duration::from_secs(30)
            && match &frame {
                ClientFrame::Command {
                    command: C::ConfirmBackendUpdate { plan_id, .. },
                    ..
                } => peer.plan(plan_id).is_some_and(|p| future(p.expires_at_ms)),
                _ => true,
            }
    };
    if !valid() {
        return Err(denied());
    }
    let reply = Lane::Command.authorized(peer, &frame, None, &valid).await?;
    review::applied(state, &reply, settings, login, valid()).await?;
    Ok(reply)
}
