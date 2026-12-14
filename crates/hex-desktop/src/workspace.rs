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

fn valid_document(view: &WebviewWindow, state: &Desktop, page: u64) -> bool {
    state.loaded.load(Ordering::Acquire)
        && state.page.load(Ordering::Acquire) == page
        && trust::trusted(view.as_ref())
}

pub async fn bind(peer: &Peer, directory: &Path) -> Result<WorkspaceScope> {
    let invalid_path = || ProtocolError::new(ErrorCode::ValidationFailed, "Select a directory");
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(invalid_path());
    }
    let raw = directory.to_str().ok_or_else(invalid_path)?;
    bridge::bind(peer, raw)
        .await
        .map_err(|e| ProtocolError::new(e.code, "Workspace binding failed"))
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
    let page = state.page.load(Ordering::Acquire);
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
    let page = state.page.load(Ordering::Acquire);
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
                        state.page.load(Ordering::Acquire),
                        &audience,
                        &Bound { scope: &scope },
                    );
                }
            });
        }
    }));
}
