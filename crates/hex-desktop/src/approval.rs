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
                | C::UpsertUserHook {
                    spec: UserToolHookSpec { enabled: true, .. },
                    host_approval_receipt_id: None,
                }
                | C::ApproveWorkspaceHookConfig {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::UpdateGroupTask {
                    force_reason: Some(_),
                    host_approval_receipt_id: None,
                    status: Some(GroupTaskStatus::Done | GroupTaskStatus::Cancelled),
                    ..
                }
                | C::UpsertExternalMcpServer {
                    input:
                        McpServerDraftInput {
                            transport_kind: McpTransportKind::Stdio,
                            enabled: true,
                            ..
                        },
                    host_approval_receipt_id: None,
                }
                | C::ApproveWorkspaceMcpConfig {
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
                }
                | C::PrepareAppUpdateRestart {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::ApplyConfigBackupImport {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::ApplyEcosystemImport {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::CreateGitHubPullRequest {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::ReviewProposedPlan {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::DiscardGitWorkingPaths {
                    host_approval_receipt_id: None,
                    ..
                }
                | C::RunGitStashOp {
                    stash_op:
                        GitStashOp::Drop {
                            host_approval_receipt_id: None,
                            ..
                        },
                    ..
                }
                | C::RunGitSyncOp {
                    sync_op: GitSyncOp::Push { .. },
                    host_approval_receipt_id: None,
                    ..
                }
                | C::CreateGitCommit {
                    hook_approval_receipt_id: None,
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
    if !fields::valid::<Args>(input, &serde_json::to_value(&args).map_err(|_| invalid())?) {
        return Err(denied());
    }
    Lane::Command.validate(&args.frame)?;
    Ok(args.frame)
}

#[derive(Serialize, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    SwitchSessionAccount,
    TestServiceMinimalGeneration,
    SetSessionPermissionMode,
    ResolveToolApproval,
    UpdateAppSettings,
    AddMcpServer,
    UpsertUserHook,
    ApproveWorkspaceHookConfig,
    ForceCloseGroupTask,
    ApproveWorkspaceMcpConfig,
    UpsertExternalMcpServer,
    CreateSkill,
    BackendUpdateConfirm,
    NeedsYouHookApproval,
    NeedsYouRecoveryConfirm,
    PrepareAppUpdateRestart,
    ApplyConfigBackupImport,
    ApplyEcosystemImport,
    CreateGitHubPullRequest,
    ReviewProposedPlan,
    DiscardGitWorkingPaths,
    DropGitStash,
    PushGitRemote,
    CreateGitCommitHooks,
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
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Reply {
    CredentialDeposited { fingerprint_redacted: String },
    ApprovalAttested(ApprovalReceiptId),
    KeychainUnavailable,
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

pub(crate) fn format_recovery_scope<'a>(
    lang: native::text::Language,
    scope_id: Option<&'a WorkspaceScopeId>,
    resolved_name: Option<&'a str>,
) -> &'a str {
    if let Some(name) = resolved_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name;
    }
    match scope_id
        .map(|s| s.as_str().trim())
        .filter(|s| !s.is_empty())
    {
        Some(id) => id,
        None => lang.unbound(),
    }
}

async fn resolve_recovery_scope_name(peer: &Peer, item: &NeedsYouEntry) -> Option<String> {
    let NeedsYouDetail::RecoveryCheckpoint { .. } = &item.detail else {
        return None;
    };
    let scope_id = item.workspace_scope_id.as_ref()?;
    review::optional_scope_name(peer, scope_id)
        .await
        .ok()
        .flatten()
}

pub(crate) fn review_with_scope<'a>(
    e: &'a NeedsYouEntry,
    decision: &NeedsYouDecision,
    note: &Option<String>,
    scope_display_name: Option<&str>,
) -> Result<(Request<'a>, String)> {
    if !e.requires_host_approval_receipt {
        return Err(denied());
    }
    let lang = native::text::current();
    let unbound_recovery = e.workspace_scope_id.is_none()
        && matches!(e.detail, NeedsYouDetail::RecoveryCheckpoint { .. });
    let scope = if matches!(e.detail, NeedsYouDetail::RecoveryCheckpoint { .. }) {
        format_recovery_scope(lang, e.workspace_scope_id.as_ref(), scope_display_name)
    } else {
        e.workspace_scope_id
            .as_ref()
            .map_or(lang.unbound(), |s| s.as_str())
    };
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
        ) if r.status == RecoveryCheckpointStatus::Review => {
            // D78-P1-2 (INV-D78-08): Only known daemon recovery summaries map to
            // localized static copy; unknown summaries are escaped verbatim.
            let summary_display = if lang.known_recovery_summary(&r.summary).is_some() {
                lang.recovery_summary(&r.summary).to_owned()
            } else {
                format!("{:?}", r.summary)
            };
            (
                Kind::NeedsYouRecoveryConfirm,
                if unbound_recovery {
                    lang.process_cleanup((
                        &r.session_id,
                        &r.turn_id,
                        &r.command_id,
                        &r.action_id,
                        &r.attempt_count,
                    ))?
                } else {
                    lang.recovery((
                        &summary_display,
                        &r.session_id,
                        &r.turn_id,
                        &r.command_id,
                        &r.action_id,
                        &r.attempt_count,
                        &lang.flag(r.has_unknown_external_write),
                    ))?
                },
                match choice {
                    RecoveryHumanDecision::ConfirmResume => lang.resume(),
                    RecoveryHumanDecision::Abandon => lang.abandon(),
                },
            )
        }
        _ => return Err(denied()),
    };
    let note_text = note
        .as_ref()
        .map_or_else(|| "—".to_owned(), |n| format!("{n:?}"));
    let body = if unbound_recovery {
        lang.process_review((&action, &e.item_id, &e.rev, &choice, &note_text))?
    } else {
        lang.review((&action, &scope, &e.item_id, &e.rev, &choice, &note_text))?
    };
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

// D80 (INV-D80-05): macOS Keychain deposit calls can stall past the 3s default
// wire::LIMIT; grant a 10s read budget on the private control lane without
// retiring a healthy Peer on local timeout.
pub(crate) const KEYCHAIN_CONTROL_LIMIT: Duration = Duration::from_secs(10);

// D80 (INV-D80-06): Distinguish anti-clickjacking focus drift (UserCancelled)
// from page/document/peer/expiry failures (Unauthorized) while keeping legacy
// Fn() -> bool callers source-compatible.
pub trait LiveCheck {
    fn check(self) -> Result<()>;
}

impl LiveCheck for bool {
    fn check(self) -> Result<()> {
        self.then_some(()).ok_or_else(denied)
    }
}

impl LiveCheck for Result<()> {
    fn check(self) -> Result<()> {
        self
    }
}

pub(crate) fn map_focus_drift<T>(
    result: Result<T>,
    live: &(dyn Fn() -> Result<()> + Sync),
) -> Result<T> {
    match result {
        Err(err) if err == denied() => match live() {
            Err(focus_err) if focus_err.code == ErrorCode::UserCancelled => Err(focus_err),
            _ => Err(err),
        },
        other => other,
    }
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
    let read_limit = if matches!(proof, Request::DepositCredential { .. }) {
        KEYCHAIN_CONTROL_LIMIT
    } else {
        wire::LIMIT
    };
    let answer = match tokio::time::timeout(read_limit, wire::read_rpc(&mut link.io)).await {
        Ok(read_result) => peer.transport(read_result)?,
        Err(_) => {
            // D80 (INV-D80-05): A local control read timeout (10s for
            // DepositCredential, wire::LIMIT otherwise) isolates only this
            // private link without retiring the healthy Peer generation.
            link.isolate();
            return Err(unavailable());
        }
    };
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
    // D80 (INV-D80-06): Check page/peer/document integrity fail-closed first
    // (Unauthorized), then separate focus epoch drift as UserCancelled.
    let live_check = || -> Result<()> {
        if state.page() != page || !peer.live() || !workspace::valid_document(&view, &state, page) {
            return Err(denied());
        }
        if native::epoch() != epoch {
            return Err(native::focus_lost_cancelled());
        }
        Ok(())
    };
    live_check()?;
    let live_bool = || live_check().is_ok();
    let prompt = |body| native::panel(&view, page, body, true);
    if let Intent::Command(f) = &intent
        && let ClientFrame::Command { command, .. } = f.as_ref()
    {
        match command {
            C::TestService { .. } => {
                let res = probe::run(&state, &peer, started, f, live_bool, |body| {
                    native::confirm(&view, page, body)
                })
                .await;
                return map_focus_drift(res, &live_check);
            }
            C::BeginCredentialEnrollment { .. } => {
                return crate::enrollment::begin(&state, &peer, page, f, live_check, prompt).await;
            }
            C::CompleteConnectorAuth { .. } => {
                return crate::enrollment::complete(
                    &state,
                    &peer,
                    page,
                    *f.clone(),
                    live_check,
                    Some(prompt),
                )
                .await;
            }
            _ => {}
        }
    }
    let res = dispatch(&state, &peer, intent, live_bool, |body| {
        native::confirm(&view, page, body)
    })
    .await;
    map_focus_drift(res, &live_check)
}

fn is_w34a_gated(c: &C) -> bool {
    matches!(
        c,
        C::SwitchSessionAccount { .. }
            | C::PrepareAppUpdateRestart { .. }
            | C::ApplyConfigBackupImport { .. }
            | C::ApplyEcosystemImport { .. }
            | C::CreateGitHubPullRequest { .. }
    )
}

fn is_v38_git_native(c: &C) -> bool {
    matches!(
        c,
        C::DiscardGitWorkingPaths { .. }
            | C::RunGitStashOp {
                stash_op: GitStashOp::Drop { .. },
                ..
            }
            | C::RunGitSyncOp {
                sync_op: GitSyncOp::Push { .. },
                ..
            }
            | C::CreateGitCommit { .. }
    )
}

pub(crate) fn live_branch_label(branch: Option<&str>, oid: Option<&str>) -> String {
    match (branch, oid) {
        (Some(name), Some(_)) => name.to_owned(),
        (Some(name), None) => format!("{name} (unborn)"),
        (None, Some(id)) => format!("detached @ {}", id.chars().take(7).collect::<String>()),
        (None, None) => "detached".to_owned(),
    }
}

async fn resolve_bound_git_workspace(
    peer: &Peer,
    workspace_scope_id: &WorkspaceScopeId,
) -> Result<(String, Option<String>, String, Sha256Hex)> {
    let QueryResponse::BoundWorkspaces { workspaces } =
        crate::bridge::query(peer, QueryRequest::ListBoundWorkspaces).await?
    else {
        return Err(denied());
    };
    let (name, bound_branch, hash) = workspaces
        .into_iter()
        .find_map(|ws| match ws {
            WorkspaceScope::GitRepo {
                scope_id,
                common_dir_hash,
                display_name,
                branch,
                ..
            } if &scope_id == workspace_scope_id => Some((display_name, branch, common_dir_hash)),
            _ => None,
        })
        .ok_or_else(denied)?;
    let QueryResponse::GitWorkingStatus { status } = crate::bridge::query(
        peer,
        QueryRequest::GetGitWorkingStatus {
            workspace_scope_id: workspace_scope_id.clone(),
        },
    )
    .await?
    else {
        return Err(denied());
    };
    if &status.workspace_scope_id != workspace_scope_id {
        return Err(denied());
    }
    if status.head_oid.as_deref().is_some_and(|oid| {
        !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        return Err(denied());
    }
    let label = live_branch_label(status.branch.as_deref(), status.head_oid.as_deref());
    // Receipt resources bind ListBoundWorkspaces, exactly as in receipts/grant.rs.
    Ok((name, bound_branch, label, hash))
}

#[derive(PartialEq, Eq)]
struct W34aReview {
    required: bool,
    kind: Kind,
    target: String,
    expected: String,
    resource: [u8; 32],
    decision: [u8; 32],
    body: String,
}

#[cfg(test)]
pub(crate) async fn git_review(peer: &Peer, c: &C) -> Result<(String, [u8; 32])> {
    let r = inspect_w34a(peer, c).await?;
    Ok((r.body, r.resource))
}

async fn inspect_w34a(peer: &Peer, c: &C) -> Result<W34aReview> {
    let lang = native::text::current();
    match c {
        C::SwitchSessionAccount {
            session_id,
            bot_id,
            target_account_id,
            use_shadow_draft,
            host_approval_receipt_id: None,
        } => {
            let QueryResponse::AccountSwitchPreview { preview } = crate::bridge::query(
                peer,
                QueryRequest::PreviewAccountSwitch {
                    session_id: session_id.clone(),
                    bot_id: bot_id.clone(),
                    target_account_id: target_account_id.clone(),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            if !preview.requires_user_confirm
                || preview.action_digest.is_none()
                || *use_shadow_draft && !preview.has_shadow_draft
            {
                return Err(denied());
            }
            let resource = digest(&preview)?;
            let decision = digest(&("SwitchSessionAccount", &preview, use_shadow_draft))?;
            let body = format!(
                "{} → {}\n{} tokens · {} µUSD\n{}",
                preview.from_account_id,
                preview.to_account_id,
                preview.est_cache_rebuild_tokens.get(),
                preview.est_cost_microusd.get(),
                lang.decision_hash((&hex(&decision),))?
            );
            Ok(W34aReview {
                required: true,
                kind: Kind::SwitchSessionAccount,
                target: session_id.to_string(),
                expected: hex(&resource),
                resource,
                decision,
                body,
            })
        }
        C::PrepareAppUpdateRestart {
            target_version,
            expected_sha256,
            host_approval_receipt_id: None,
        } => {
            let QueryResponse::UpgradeStatus { status } =
                crate::bridge::query(peer, QueryRequest::GetUpgradeStatus).await?
            else {
                return Err(denied());
            };
            match &status.phase {
                UpgradePhase::StagedVerified {
                    target_version: staged_ver,
                    binary_digest,
                } if staged_ver == target_version && binary_digest == expected_sha256 => {}
                _ => return Err(denied()),
            }
            let resource = digest(&(
                "PrepareAppUpdateRestart",
                &status.current_version,
                target_version,
                expected_sha256,
            ))?;
            let decision = digest(&("PrepareAppUpdateRestart", target_version, expected_sha256))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let body = format!(
                "Apply verified app update and restart?\nVersion: {target_version}\nSHA-256: {expected_sha256}\n{sig}"
            );
            Ok(W34aReview {
                required: true,
                kind: Kind::PrepareAppUpdateRestart,
                target: target_version.clone(),
                expected: expected_sha256.as_str().to_owned(),
                resource,
                decision,
                body,
            })
        }
        C::ApplyConfigBackupImport {
            payload_json,
            mode,
            host_approval_receipt_id: None,
        } => {
            let QueryResponse::ConfigBackupPreview { preview } = crate::bridge::query(
                peer,
                QueryRequest::PreviewConfigBackupImport {
                    payload_json: payload_json.clone(),
                    mode: *mode,
                },
            )
            .await?
            else {
                return Err(denied());
            };
            if !preview.valid {
                return Err(invalid());
            }
            let required =
                preview.requires_host_approval || matches!(mode, ConfigImportMode::ReplaceSettings);
            let payload_sha = hex(&Sha256::digest(payload_json.as_bytes()));
            let resource = digest(&preview)?;
            let decision = digest(&("ApplyConfigBackupImport", &payload_sha, mode))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let body = format!(
                "{}\nMode: {mode:?}\nSettings changes: {}, Bots: {}, Groups: {}, Services: {}\nPayload SHA-256: {payload_sha}\n{sig}",
                lang.settings_action(),
                preview.settings_changes,
                preview.bots_added,
                preview.groups_added,
                preview.services_added,
            );
            Ok(W34aReview {
                required,
                kind: Kind::ApplyConfigBackupImport,
                target: payload_sha.clone(),
                expected: payload_sha,
                resource,
                decision,
                body,
            })
        }
        C::ApplyEcosystemImport {
            workspace_scope_id,
            selected_item_ids,
            overwrite_conflicts,
            host_approval_receipt_id: None,
        } => {
            let QueryResponse::EcosystemScanResult { items, .. } = crate::bridge::query(
                peer,
                QueryRequest::ScanEcosystemConfigs {
                    workspace_scope_id: workspace_scope_id.clone(),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            let mut selected = Vec::with_capacity(selected_item_ids.len());
            for want in selected_item_ids {
                let item = items
                    .iter()
                    .find(|i| &i.item_id == want)
                    .ok_or_else(denied)?;
                selected.push(item.clone());
            }
            let required = *overwrite_conflicts
                || selected.iter().any(|i| {
                    i.kind == EcosystemItemKind::McpServer
                        || i.diff_status == EcosystemDiffStatus::Conflict
                });
            let resource = digest(&selected)?;
            let decision = digest(&(
                "ApplyEcosystemImport",
                workspace_scope_id,
                selected_item_ids,
                overwrite_conflicts,
            ))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let scope = workspace_scope_id
                .as_ref()
                .map_or(lang.unbound(), |s| s.as_str());
            let body = format!(
                "{}\nScope: {scope}\nItems: {}, Overwrite conflicts: {}\n{sig}",
                lang.mcp_action(),
                selected.len(),
                lang.flag(*overwrite_conflicts),
            );
            Ok(W34aReview {
                required,
                kind: Kind::ApplyEcosystemImport,
                target: hex(&resource),
                expected: workspace_scope_id
                    .as_ref()
                    .map_or("global", |s| s.as_str())
                    .to_owned(),
                resource,
                decision,
                body,
            })
        }
        C::CreateGitHubPullRequest {
            workspace_scope_id,
            worktree_id,
            title,
            body: pr_body,
            base_branch,
            draft,
            host_approval_receipt_id: None,
        } => {
            let QueryResponse::WorktreeList { worktrees, .. } = crate::bridge::query(
                peer,
                QueryRequest::ListWorktrees {
                    workspace_scope_id: workspace_scope_id.clone(),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            let tree = worktrees
                .iter()
                .find(|w| {
                    &w.worktree_id == worktree_id && &w.workspace_scope_id == workspace_scope_id
                })
                .ok_or_else(denied)?;
            if tree.lifecycle != WorktreeLifecycle::Active
                || tree.head_oid.is_none()
                || tree.branch_name == *base_branch
            {
                return Err(denied());
            }
            let QueryResponse::WorkspaceGitRemote {
                remote: Some(remote),
                ..
            } = crate::bridge::query(
                peer,
                QueryRequest::ResolveWorkspaceGitRemote {
                    workspace_scope_id: workspace_scope_id.clone(),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            let resource = digest(&(
                "CreateGitHubPullRequest",
                workspace_scope_id,
                worktree_id,
                &remote.host,
                &remote.owner,
                &remote.repo,
                &tree.branch_name,
                &tree.head_oid,
            ))?;
            let decision = digest(&(
                "CreateGitHubPullRequest",
                workspace_scope_id,
                worktree_id,
                title,
                pr_body,
                base_branch,
                draft,
            ))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let body = lang.git_pr((
                &format_args!("{}/{}/{}", remote.host, remote.owner, remote.repo),
                worktree_id,
                &tree.branch_name,
                base_branch,
                &lang.flag(*draft),
                &format_args!("{title:?}"),
                &sig,
            ))?;
            Ok(W34aReview {
                required: true,
                kind: Kind::CreateGitHubPullRequest,
                target: worktree_id.as_str().to_owned(),
                expected: hex(&resource),
                resource,
                decision,
                body,
            })
        }
        C::DiscardGitWorkingPaths {
            workspace_scope_id,
            rel_paths,
            include_untracked,
            host_approval_receipt_id: None,
        } => {
            let (display_name, bound_branch, live_branch, common_dir_hash) =
                resolve_bound_git_workspace(peer, workspace_scope_id).await?;
            let resource = digest(&(
                "DiscardGitWorkingPaths",
                workspace_scope_id,
                &common_dir_hash,
                &bound_branch,
            ))?;
            let decision = digest(&(
                "DiscardGitWorkingPaths",
                workspace_scope_id,
                rel_paths,
                include_untracked,
            ))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let preview = rel_paths
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let body = lang.git_discard((
                &format_args!("{display_name} ({live_branch})"),
                &rel_paths.len(),
                &preview,
                &lang.flag(*include_untracked),
                &sig,
            ))?;
            Ok(W34aReview {
                required: true,
                kind: Kind::DiscardGitWorkingPaths,
                target: workspace_scope_id.as_str().to_owned(),
                expected: common_dir_hash.as_str().to_owned(),
                resource,
                decision,
                body,
            })
        }
        C::RunGitStashOp {
            workspace_scope_id,
            stash_op:
                GitStashOp::Drop {
                    index,
                    host_approval_receipt_id: None,
                },
        } => {
            let (display_name, _, live_branch, common_dir_hash) =
                resolve_bound_git_workspace(peer, workspace_scope_id).await?;
            let resource = digest(&("DropGitStash", workspace_scope_id, &common_dir_hash, index))?;
            let decision = digest(&("DropGitStash", workspace_scope_id, index))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let body = lang.git_drop((
                &format_args!("{display_name} ({live_branch})"),
                &format_args!("stash@{{{index}}}"),
                &sig,
            ))?;
            Ok(W34aReview {
                required: true,
                kind: Kind::DropGitStash,
                target: workspace_scope_id.as_str().to_owned(),
                expected: format!("stash@{{{index}}}"),
                resource,
                decision,
                body,
            })
        }
        C::RunGitSyncOp {
            workspace_scope_id,
            sync_op:
                GitSyncOp::Push {
                    force_with_lease,
                    set_upstream,
                },
            host_approval_receipt_id: None,
        } => {
            let (display_name, bound_branch, live_branch, common_dir_hash) =
                resolve_bound_git_workspace(peer, workspace_scope_id).await?;
            let resource = digest(&(
                "PushGitRemote",
                workspace_scope_id,
                &common_dir_hash,
                &bound_branch,
            ))?;
            let decision = digest(&(
                "PushGitRemote",
                workspace_scope_id,
                force_with_lease,
                set_upstream,
            ))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let body = lang.git_push((
                &format_args!("{display_name} ({live_branch})"),
                &lang.flag(*force_with_lease),
                &lang.flag(*set_upstream),
                &sig,
            ))?;
            Ok(W34aReview {
                required: true,
                kind: Kind::PushGitRemote,
                target: workspace_scope_id.as_str().to_owned(),
                expected: common_dir_hash.as_str().to_owned(),
                resource,
                decision,
                body,
            })
        }
        C::CreateGitCommit {
            workspace_scope_id,
            message,
            amend,
            skip_hooks,
            hook_approval_receipt_id: None,
        } => {
            let (display_name, bound_branch, live_branch, common_dir_hash) =
                resolve_bound_git_workspace(peer, workspace_scope_id).await?;
            let subject: String = message
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect();
            let resource = digest(&(
                "CreateGitCommitHooks",
                workspace_scope_id,
                &common_dir_hash,
                &bound_branch,
            ))?;
            let decision = digest(&(
                "CreateGitCommitHooks",
                workspace_scope_id,
                message,
                amend,
                skip_hooks,
            ))?;
            let sig = lang.decision_hash((&hex(&decision),))?;
            let body = lang.git_commit((
                &format_args!("{display_name} ({live_branch})"),
                &lang.flag(*amend),
                &lang.flag(*skip_hooks),
                &format_args!("{subject:?}"),
                &sig,
            ))?;
            Ok(W34aReview {
                required: true,
                kind: Kind::CreateGitCommitHooks,
                target: workspace_scope_id.as_str().to_owned(),
                expected: common_dir_hash.as_str().to_owned(),
                resource,
                decision,
                body,
            })
        }
        _ => Err(denied()),
    }
}

pub async fn ordinary_w34a(peer: &Peer, c: &C) -> Result<()> {
    if !is_w34a_gated(c) {
        return Ok(());
    }
    let review = inspect_w34a(peer, c).await?;
    if review.required {
        return Err(denied());
    }
    Ok(())
}

async fn authorize_w34a<F: Future<Output = Result<()>>>(
    peer: &Peer,
    c: &mut C,
    live: &(dyn Fn() -> bool + Sync),
    confirm: impl FnOnce(String) -> F,
) -> Result<Instant> {
    // Never trust any pre-populated receipt from the caller; always clear first.
    match c {
        C::SwitchSessionAccount {
            host_approval_receipt_id,
            ..
        }
        | C::PrepareAppUpdateRestart {
            host_approval_receipt_id,
            ..
        }
        | C::ApplyConfigBackupImport {
            host_approval_receipt_id,
            ..
        }
        | C::ApplyEcosystemImport {
            host_approval_receipt_id,
            ..
        }
        | C::CreateGitHubPullRequest {
            host_approval_receipt_id,
            ..
        }
        | C::DiscardGitWorkingPaths {
            host_approval_receipt_id,
            ..
        }
        | C::RunGitStashOp {
            stash_op:
                GitStashOp::Drop {
                    host_approval_receipt_id,
                    ..
                },
            ..
        }
        | C::RunGitSyncOp {
            sync_op: GitSyncOp::Push { .. },
            host_approval_receipt_id,
            ..
        }
        | C::CreateGitCommit {
            hook_approval_receipt_id: host_approval_receipt_id,
            ..
        } => *host_approval_receipt_id = None,
        _ => return Err(denied()),
    }
    let first = inspect_w34a(peer, c).await?;
    if !live() {
        return Err(denied());
    }
    if !first.required {
        return Ok(Instant::now());
    }
    if first.body.len() >= 4096 {
        return Err(denied());
    }
    confirm(first.body.clone()).await?;
    let issued = Instant::now();
    if !live() || inspect_w34a(peer, c).await? != first {
        return Err(denied());
    }
    let proof = Request::AttestHumanApproval {
        kind: first.kind,
        target_id: &first.target,
        resource_digest: first.resource,
        expected_rev_or_pin: first.expected,
        decision_digest: first.decision,
    };
    let receipt = attest(peer, &proof, &|| {
        live() && issued.elapsed() < Duration::from_secs(30)
    })
    .await?;
    match c {
        C::SwitchSessionAccount {
            host_approval_receipt_id,
            ..
        }
        | C::PrepareAppUpdateRestart {
            host_approval_receipt_id,
            ..
        }
        | C::ApplyConfigBackupImport {
            host_approval_receipt_id,
            ..
        }
        | C::ApplyEcosystemImport {
            host_approval_receipt_id,
            ..
        }
        | C::CreateGitHubPullRequest {
            host_approval_receipt_id,
            ..
        }
        | C::DiscardGitWorkingPaths {
            host_approval_receipt_id,
            ..
        }
        | C::RunGitStashOp {
            stash_op:
                GitStashOp::Drop {
                    host_approval_receipt_id,
                    ..
                },
            ..
        }
        | C::RunGitSyncOp {
            sync_op: GitSyncOp::Push { .. },
            host_approval_receipt_id,
            ..
        }
        | C::CreateGitCommit {
            hook_approval_receipt_id: host_approval_receipt_id,
            ..
        } => *host_approval_receipt_id = Some(receipt),
        _ => return Err(denied()),
    }
    Ok(issued)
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
    let page = state.page();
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
        Intent::Command(mut f) if matches!(f.as_ref(), ClientFrame::Command { command, .. } if is_w34a_gated(command) || is_v38_git_native(command)) =>
        {
            let ClientFrame::Command { command, .. } = f.as_mut() else {
                return Err(denied());
            };
            issued = authorize_w34a(peer, command, &live, confirm).await?;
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
            // Validate item/decision preconditions before resolving workspace name so
            // mismatched decisions fail closed without issuing extra IPC queries.
            let _ = review_with_scope(&item, &decision, &note, None)?;
            let scope_name = resolve_recovery_scope_name(peer, &item).await;
            let (proof, body) = review_with_scope(&item, &decision, &note, scope_name.as_deref())?;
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
            review_with_scope(&item, &decision, &note, scope_name.as_deref())?;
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
    if let ServerFrame::CommandAck {
        result:
            CommandResponse::AppUpdateRestartPrepared {
                target_version,
                binary_digest,
                ..
            },
        ..
    } = &reply
        && state.page() == page
    {
        state.record_prepared_upgrade(
            page,
            peer.epoch,
            crate::upgrade_launcher::PreparedUpgrade {
                target_version: target_version.clone(),
                binary_digest: binary_digest.clone(),
            },
        );
    }
    review::applied(state, &reply, settings, login, valid()).await?;
    Ok(reply)
}

#[cfg(test)]
#[test]
fn workspace_hook_intent_is_native_only_for_enable() -> serde_json::Result<()> {
    use serde_json::json;
    for enabled in [false, true] {
        let command = C::UpsertUserHook {
            spec: serde_json::from_value(json!({
                "hook_id":"local","scope":{"kind":"workspace","workspace_scope_id":format!("git-{}","a".repeat(64))},
                "event":"pre_tool_use","tool_matcher_glob":"*","command":"/usr/bin/true",
                "on_failure":"fail_closed","enabled":enabled
            }))?,
            host_approval_receipt_id: None,
        };
        assert_eq!(crate::bridge::renderer_command(&command).is_err(), enabled);
        assert_eq!(review::handles(&command), enabled);
        let frame = ClientFrame::Command {
            request_id: uuid::Uuid::now_v7().to_string().into(),
            command,
        };
        let mut body = json!({"frame":frame});
        let native = |v| intent("hex_native_command", &InvokeBody::Json(v)).is_ok();
        assert_eq!(native(body.clone()), enabled);
        body["frame"]["command"]["host_approval_receipt_id"] =
            json!(uuid::Uuid::now_v7().to_string());
        assert!(!native(body));
    }
    Ok(())
}
