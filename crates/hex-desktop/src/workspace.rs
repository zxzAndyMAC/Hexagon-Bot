//! The only path ingress is a native gesture in the current main document.
use crate::{Desktop, Result, bridge, busy, denied, trust, unavailable, wire::Peer};
use hex_protocol::{ErrorCode, ProtocolError, WorkspaceScope};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};
#[cfg(test)]
use tauri::{DragDropEvent, WindowEvent};
use tauri::{Manager, WebviewWindow};

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Selection {
    Cancelled,
    Bound { scope: WorkspaceScope },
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
                | C::ResolveToolApproval { .. }
                | C::AddMcpServer { .. }
                | C::CreateSkill { .. }
                | C::SetSessionPermissionMode { .. }
                | C::UpdateAppSettings { .. }
                | C::SendMessage { .. }
                | C::UploadAvatar { .. }
                | C::DeleteAvatar { .. }
                | C::GenerateAvatar { .. }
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
                | Q::ReadAvatar { .. }
                | Q::ReadAttachmentPreview { .. }
                | Q::GetAppSettings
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
        R::None
        | R::Retry
        | R::RetryAfterMs { .. }
        | R::RequestOsPermission { .. }
        | R::OpenPermissionsSettings
        | R::BindWorkspace => true,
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

fn no_api_key_markers(lower: &str) -> bool {
    !["api_key", "api-key", "api key", "apikey"]
        .iter()
        .any(|s| lower.contains(s))
}

fn no_credential_tokens(lower: &str) -> bool {
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .any(credential_prefix)
    {
        return false;
    }
    ![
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

pub(crate) fn non_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    no_api_key_markers(&lower) && no_credentials(&lower)
}

/// Prose/Markdown-safe credential check (`INV-D68-01`, `INV-D68-03`).
/// Retains all secret keyword and token prefix checks while permitting
/// `file:` links and percent-encoded paths in user text and local previews.
pub(crate) fn non_secret_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    no_api_key_markers(&lower) && no_credential_tokens(&lower)
}

/// Source-code / diagnostic / commit-subject safe validation (`V38-R2`).
/// Enforces length bounds and forbids non-whitespace control characters, while blocking ONLY
/// high-confidence credential prefixes (`sk-`, `ghp_`, `github_pat_`, `xoxb-`, `xoxp-`, `AKIA`,
/// `-----BEGIN `) so ordinary code tokens (`file:`, `api_key`, `token=`, `password=`, `secret=`,
/// `%2f`) never false-positive.
pub(crate) fn source_safe_text(text: &str, max_bytes: usize) -> bool {
    checked_text(text, max_bytes, TextKind::Source)
}

// Assistant bodies are screened in full before slicing. An interior chunk can
// start inside a word (e.g. ta|sk-list) or end inside a public PEM heading.
pub(crate) enum TextKind {
    Source,
    Assistant,
    Chunk,
}

pub(crate) fn checked_text(text: &str, max_bytes: usize, kind: TextKind) -> bool {
    if text.len() > max_bytes
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    for (at, header) in lower.match_indices("-----begin ") {
        let tail = &lower[at + header.len()..];
        let public = "certificate-----";
        if matches!(kind, TextKind::Source)
            || !(tail.starts_with(public) || public.starts_with(tail))
        {
            return false;
        }
    }
    for (index, word) in text
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .enumerate()
    {
        if word.starts_with("AKIA") {
            return false;
        }
        let lower_word = word.to_ascii_lowercase();
        if credential_prefix(&lower_word) {
            // A bare lowercase word can be a suffix of an already screened identifier.
            // Keep provider namespaces, mixed tokens and key-sized strings fail-closed.
            if index == 0
                && matches!(kind, TextKind::Chunk)
                && word.strip_prefix("sk-").is_some_and(|tail| {
                    tail.len() < 16 && tail.bytes().all(|b| b.is_ascii_lowercase())
                })
            {
                continue;
            }
            return false;
        }
    }
    true
}

fn safe_component(lower: &str) -> bool {
    if lower.contains(['/', '\\']) || lower.chars().any(char::is_control) {
        return false;
    }
    no_credentials(lower)
}

fn no_credentials(lower: &str) -> bool {
    no_credential_tokens(lower)
        && !["file:", "%2f", "%5c", "%25"]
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

pub(crate) fn valid_document(_view: &WebviewWindow, state: &Desktop, page: u64) -> bool {
    trust::trusted_cached(state) && state.page() == page
}

pub(crate) fn valid_document_live(view: &WebviewWindow, state: &Desktop, page: u64) -> bool {
    state.loaded.load(Ordering::Acquire) && state.page() == page && trust::trusted(view.as_ref())
}

#[cfg(test)]
pub async fn bind(peer: &Peer, directory: &Path) -> Result<WorkspaceScope> {
    bind_current(peer, directory, || true).await
}

async fn bind_current(
    peer: &Peer,
    directory: &Path,
    current: impl Fn() -> bool + Sync,
) -> Result<WorkspaceScope> {
    let invalid_path = || ProtocolError::new(ErrorCode::ValidationFailed, "Select a directory");
    let path = directory.to_owned();
    if !directory.is_absolute() || !crate::files::blocking(move || path.is_dir()).await? {
        return Err(invalid_path());
    }
    if !current() || !peer.live() {
        return Err(denied());
    }
    let raw = directory.to_str().ok_or_else(invalid_path)?;
    // B2: rebuilding ProtocolError here used to erase retry and recovery
    // fields. The bridge now filters correlated errors before returning them.
    bridge::bind(peer, raw, &current).await
}

pub(crate) async fn selected(
    peer: Result<Arc<Peer>>,
    path: Option<PathBuf>,
    current: impl Fn() -> bool + Sync,
) -> Result<Selection> {
    let Some(directory) = path else {
        return Ok(Selection::Cancelled);
    };
    let peer = peer?;
    if !current() || !peer.live() {
        return Err(denied());
    }
    let scope = bind_current(&peer, &directory, &current).await?;
    if !current() || !peer.live() {
        return Err(bridge::unconfirmed());
    }
    Ok(Selection::Bound { scope })
}

pub async fn pick_and_bind_workspace(view: WebviewWindow, page: u64) -> Result<Selection> {
    let state = view.state::<Desktop>();
    if !valid_document(&view, &state, page) {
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
        if valid_document_live(&parent, &state, page) {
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

pub(crate) fn directory_drop(paths: &[PathBuf]) -> Option<PathBuf> {
    let [path] = paths else { return None };
    crate::files::open(path, true).ok().map(|_| path.clone())
}

#[cfg(test)]
pub(crate) fn dropped(event: &WindowEvent) -> Option<PathBuf> {
    match event {
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => directory_drop(paths),
        _ => None,
    }
}

// Fail closed while the AppKit adapter is absent or not yet installed.
// objc2 generates a versioned runtime name for WryWebView.
#[cfg(target_os = "macos")]
pub(crate) fn guarded_destination() -> bool {
    use objc2::runtime::{AnyClass, AnyProtocol};
    AnyProtocol::get(c"HexagonDirectoryDestination").is_some_and(|guard| {
        AnyClass::classes()
            .iter()
            .any(|class| class.conforms_to(guard))
    })
}
