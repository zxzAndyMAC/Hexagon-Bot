//! The only path ingress is a native gesture in the current main document.
use crate::{Desktop, Result, bridge, busy, denied, events, trust, unavailable, wire::Peer};
use hex_protocol::{ErrorCode, ProtocolError, WorkspaceScope};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};
use tauri::{DragDropEvent, Manager, State, WebviewWindow, Window, WindowEvent};

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Selection {
    Cancelled,
    Bound { scope: WorkspaceScope },
}
#[derive(Serialize)]
struct Bound<'a> {
    scope: &'a WorkspaceScope,
}

// W2 A2b/B2c-e: paths are a native capability. A false positive hides a
// diagnostic, a false negative discloses a selection. For bind errors accept
// only the frozen failure() message, never a prefix or a reconstructed suffix.
pub(crate) fn diagnostic(
    request: &hex_protocol::ClientFrame,
    mut error: ProtocolError,
) -> ProtocolError {
    use hex_protocol::{
        ClientFrame as F, CommandRequest as C, ErrorRecoveryAction as R, QueryRequest as Q,
    };
    let binding = match request {
        F::Command {
            command: C::BindWorkspacePath { .. },
            ..
        } => true,
        F::Command {
            command:
                C::PrepareService { .. }
                | C::BeginCredentialEnrollment { .. }
                | C::CreateService { .. }
                | C::UpdateService { .. }
                | C::DeleteService { .. }
                | C::SetServiceEnabled { .. }
                | C::TestService { .. }
                | C::SetBackgroundUtilityRoute { .. }
                | C::PrepareConnectorAuth { .. }
                | C::CompleteConnectorAuth { .. }
                | C::DisconnectConnector { .. }
                | C::AddProject { .. }
                | C::UpdateProject { .. }
                | C::RemoveProject { .. }
                | C::WriteWorkspaceFile { .. }
                | C::ConfirmBackendUpdate { .. }
                | C::PrepareBackendUpdate { .. }
                | C::ExecuteApprovedScmHook { .. }
                | C::ResolveRecoveryCheckpoint { .. }
                | C::ResolveNeedsYou { .. }
                | C::SwitchWorktreeBranch { .. }
                | C::ReclaimManagedWorktree { .. }
                | C::PrepareScmHookPlan { .. }
                | C::CreateManagedWorktree { .. }
                | C::BindWorkspace { .. }
                | C::SwitchWorkspace { .. }
                | C::UnbindWorkspace { .. }
                | C::DetachWorkspace { .. },
            ..
        }
        | F::Query {
            query:
                Q::ListWorktrees { .. }
                | Q::ListBoundWorkspaces
                | Q::ListWorkspaceFiles { .. }
                | Q::ReadWorkspaceFile { .. }
                | Q::GetTurnDiff { .. }
                | Q::ListProjects { .. }
                | Q::ListConnectors
                | Q::ListServices
                | Q::ListProviderPresets
                | Q::GetService { .. }
                | Q::FetchServiceModels { .. }
                | Q::ListNeedsYou { .. }
                | Q::CheckBackendUpdate { .. },
            ..
        } => false,
        _ => return error,
    };
    if binding {
        if error.message != format!("{:?}", error.code) {
            error.message = "Workspace binding failed".into();
        }
        error.details = None;
    } else {
        if !public_text(&error.message) {
            error.message = "Workspace operation failed".into();
        }
        error.details = error.details.filter(|s| public_text(s));
    }
    // ID newtypes also deserialize arbitrary strings. A retry hint is data
    // only; never replay a command, including on an unknown outcome.
    let safe_id = |id: &str| {
        if binding {
            uuid::Uuid::parse_str(id).is_ok()
        } else {
            !id.is_empty() && public_text(id)
        }
    };
    let safe = match &error.recovery_action {
        R::None | R::Retry | R::RetryAfterMs { .. } | R::RequestOsPermission { .. } => true,
        R::OpenEngineCenter { backend_id } => {
            backend_id.as_ref().is_none_or(|id| safe_id(id.as_str()))
        }
        R::Reauthenticate { backend_id } => safe_id(backend_id.as_str()),
        R::SwitchBackend { session_id } => safe_id(session_id.as_str()),
        R::InspectUnknownSideEffect {
            session_id,
            turn_id,
        } => safe_id(session_id.as_str()) && safe_id(turn_id.as_str()),
    };
    if !safe {
        error.recovery_action = R::None;
    }
    error
}

// Defense in depth for the daemon's already redacted SCM fields. A Git
// branch may have slash-separated components; free-form diagnostics may not.
pub(crate) fn public_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    !["raw_path", "api_key", "api-key"]
        .iter()
        .any(|key| lower.contains(key))
        && safe_component(&lower)
}

fn credential_prefix(word: &str) -> bool {
    ["sk-", "ghp_", "github_pat_", "xoxb-", "xoxp-"]
        .iter()
        .any(|p| word.starts_with(p))
}

pub(crate) fn non_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    !["api_key", "api-key", "api key", "apikey"]
        .iter()
        .any(|s| lower.contains(s))
        && no_credentials(&lower)
}

fn safe_component(lower: &str) -> bool {
    if lower.contains(['/', '\\']) || lower.chars().any(char::is_control) {
        return false;
    }
    no_credentials(lower)
}

fn no_credentials(lower: &str) -> bool {
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .any(credential_prefix)
    {
        return false;
    }
    ![
        "file:",
        "%2f",
        "%5c",
        "%25",
        "authorization:",
        "bearer ",
        "token=",
        "password=",
        "secret=",
        "-----begin ",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

// auth/workspace.rs publishes a bounded basename or a hash label. The
// daemon owns account-specific filtering. A basename can spell a wire
// field name without carrying that field's value.
pub(crate) fn display_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (1..=64).contains(&name.len())
        && name.trim() == name
        && !name.starts_with('.')
        && !lower.ends_with(".env")
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-·".contains(c))
        && safe_component(&lower)
}

// A managed checkout may echo an optional SCM account. AccountScope
// preserves case and internal spaces. Check the wire value without
// normalizing it or interpreting identifier text as a native path field.
pub(crate) fn scm_account_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    !matches!(id, "" | "." | "..")
        && id.trim() == id
        && !id.contains('=')
        && !["%2e", "%3d", "api_key", "api-key"]
            .iter()
            .any(|m| lower.contains(m))
        && !lower
            .match_indices(':')
            .any(|(i, _)| lower[..i].trim_end().ends_with("raw_path"))
        && safe_component(&lower)
}

// Git config supplies a subsection identifier, never a path, value or
// diagnostic. Match the alphabet in scm/hooks.rs before accepting it.
pub(crate) fn hook_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        && !credential_prefix(&name.to_ascii_lowercase())
}

// A ref or setup component can include punctuation (e.g. '+' and '@').
// The daemon rejects assignments in both fields before invoking Git. Check
// the syntax directly, independently of the spelling of the identifier.
pub(crate) fn relative_label(text: &str) -> bool {
    text.split('/').all(|part| {
        let lower = part.to_ascii_lowercase();
        !matches!(part, "" | "." | "..")
            && !part.starts_with('~')
            && !part.contains([':', '='])
            && !lower.contains("%2e")
            && !lower.contains("%3d")
            && safe_component(&lower)
    })
}

pub(crate) fn branch(text: &str) -> bool {
    relative_label(text)
        && !text.starts_with('-')
        && !text.ends_with('.')
        && !text.contains([' ', '~', '^', '?', '*', '['])
        && !text.contains("..")
        && !text.contains("@{")
        && text
            .split('/')
            .all(|part| !part.starts_with('.') && !part.ends_with(".lock"))
}

// A protected checkout is a successful structured refusal. Preserve the
// outcome and all gates even when an optional explanation needs redaction.
pub(crate) fn redact_details(response: &mut hex_protocol::CommandResponse) {
    use hex_protocol::{CommandResponse as A, WorktreeReclaimOutcome as W};
    fn redact(text: &mut String) {
        if !public_text(text) {
            *text = "[redacted]".into();
        }
    }
    match response {
        A::WorktreeReclaimed {
            outcome: W::CrossVolumeRenameBlocked { detail } | W::OutcomeUnknown { detail },
            ..
        } => redact(detail),
        A::ScmHookPlanPrepared { plan, .. } => {
            for hook in &mut plan.hooks {
                redact(&mut hook.preview_summary);
            }
        }
        _ => {}
    }
}

pub(crate) fn valid_document(view: &WebviewWindow, state: &Desktop, page: u64) -> bool {
    state.loaded.load(Ordering::Acquire) && state.page() == page && trust::trusted(view.as_ref())
}

pub async fn bind(peer: &Peer, directory: &Path) -> Result<WorkspaceScope> {
    let invalid_path = || ProtocolError::new(ErrorCode::ValidationFailed, "Select a directory");
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(invalid_path());
    }
    let raw = directory.to_str().ok_or_else(invalid_path)?;
    // B2: rebuilding ProtocolError here used to erase retry and recovery
    // fields. The bridge now filters correlated errors before returning them.
    bridge::bind(peer, raw).await
}

pub(crate) async fn selected(
    peer: Result<Arc<Peer>>,
    path: Option<PathBuf>,
    current: impl Fn() -> bool,
) -> Result<Selection> {
    let Some(directory) = path else {
        return Ok(Selection::Cancelled);
    };
    let peer = peer?;
    if !current() || !peer.live() {
        return Err(denied());
    }
    let scope = bind(&peer, &directory).await?;
    if !current() || !peer.live() {
        return Err(bridge::unconfirmed());
    }
    Ok(Selection::Bound { scope })
}

#[tauri::command]
pub async fn pick_and_bind_workspace(
    view: WebviewWindow,
    state: State<'_, Desktop>,
    request: tauri::ipc::Request<'_>,
) -> Result<Selection> {
    let page = state.page();
    if !matches!(request.body(),tauri::ipc::InvokeBody::Json(v) if v.as_object().is_some_and(|a| a.is_empty()))
        || !valid_document(&view, &state, page)
    {
        return Err(denied());
    }
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    let peer = state.host.current();
    let path = panel(&view, page).await?;
    selected(peer, path, || valid_document(&view, &state, page)).await
}

#[cfg(not(target_os = "macos"))]
async fn panel(_: &WebviewWindow, _: u64) -> Result<Option<PathBuf>> {
    Err(ProtocolError::new(
        ErrorCode::Unsupported,
        "Native picker unavailable",
    ))
}

#[cfg(target_os = "macos")]
async fn panel(view: &WebviewWindow, page: u64) -> Result<Option<PathBuf>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let parent = view.clone();
    view.run_on_main_thread(move || {
        let state = parent.state::<Desktop>();
        if valid_document(&parent, &state, page) {
            let panel = rfd::AsyncFileDialog::new()
                .set_parent(&parent)
                .pick_folder();
            drop(tauri::async_runtime::spawn(async move {
                let _ = tx.send(panel.await.map(|f| f.path().to_owned()));
            }));
        }
    })
    .map_err(|_| unavailable())?;
    rx.await.map_err(|_| unavailable())
}

// The main content area is the global directory target. Wry dispatches
// WindowContent drops as WindowEvent, consumes the WebKit default action,
// and does not also deliver WebviewEvent for this window.
pub(crate) fn dropped(event: &WindowEvent) -> Option<PathBuf> {
    if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event
        && let [path] = paths.as_slice()
    {
        return Some(path.clone());
    }
    None
}

// Fail closed while the AppKit adapter is absent or not yet installed.
// objc2 generates a versioned runtime name for WryWebView.
#[cfg(target_os = "macos")]
fn guarded_destination() -> bool {
    use objc2::runtime::{AnyClass, AnyProtocol};
    AnyProtocol::get(c"HexagonDirectoryDestination").is_some_and(|guard| {
        AnyClass::classes()
            .iter()
            .any(|class| class.conforms_to(guard))
    })
}

#[cfg(not(target_os = "macos"))]
fn guarded_destination() -> bool {
    false
}

pub fn native_event(window: &Window, event: &WindowEvent) {
    let Some(path) = dropped(event) else {
        return;
    };
    if window.label() != "main" || !guarded_destination() {
        return;
    }
    let Some(view) = window.get_webview_window("main") else {
        return;
    };
    let Some(state) = window.try_state::<Desktop>() else {
        return;
    };
    let page = state.page();
    if !valid_document(&view, &state, page) {
        return;
    }
    let Ok(peer) = state.host.current() else {
        return;
    };
    let Ok(audience) = state.listeners.audience(page, events::BOUND) else {
        return;
    };
    drop(tauri::async_runtime::spawn(async move {
        let state = view.state::<Desktop>();
        let Ok(_permit) = state.selection.try_acquire() else {
            return;
        };
        if let Ok(Selection::Bound { scope }) = selected(Ok(peer.clone()), Some(path), || {
            valid_document(&view, &state, page)
        })
        .await
        {
            let target = view.clone();
            let _ = view.run_on_main_thread(move || {
                let state = target.state::<Desktop>();
                if valid_document(&target, &state, page) && peer.live() {
                    let _ = state.listeners.emit(
                        &target,
                        state.page(),
                        &audience,
                        &Bound { scope: &scope },
                    );
                }
            });
        }
    }));
}
