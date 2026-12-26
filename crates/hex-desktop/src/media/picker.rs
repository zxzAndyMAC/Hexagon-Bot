use super::batch::Input;
use crate::{Desktop, Result, denied, events, native, workspace};
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};
    extern_class!(
        // SAFETY: drag.m declares this concrete NSObject subclass.
        #[unsafe(super(NSObject))]
        pub(super) struct HexagonPicker;
    );
    impl HexagonPicker {
        extern_methods!(
            // SAFETY: synchronous drag.m selectors. Buffer and PasteImage sizes match.
            #[unsafe(method(pick:))]
            pub(super) fn pick(avatar: i32) -> i32;
            #[cfg(test)]
            #[unsafe(method(cpuMicros))]
            pub(super) fn cpu_micros() -> u64;
            #[unsafe(method(hasHover))]
            pub(super) fn has_hover() -> i32;
            #[unsafe(method(waiting))]
            pub(super) fn waiting() -> i32;
            #[unsafe(method(discard))]
            pub(super) fn discard();
            #[unsafe(method(claim:))]
            pub(super) fn claim(point: &mut [i32; 2]) -> i32;
            #[unsafe(method(readDrop:))]
            pub(super) fn read_drop(paths: &mut [[u8; 4096]; 128]) -> i32;
            #[unsafe(method(finishDrop))]
            pub(super) fn finish_drop();
            #[unsafe(method(item:output:))]
            pub(super) fn item(i: i32, path: &mut [u8; 4096]) -> i32;
            #[unsafe(method(paste:output:))]
            pub(super) fn paste(epoch: u64, data: &mut [u8; crate::media::IMAGE_BYTES]) -> i32;
            #[unsafe(method(clear))]
            pub(super) fn clear();
            #[unsafe(method(takeHover:))]
            pub(super) fn take_hover(slot: &mut [i32; 3]) -> i32;
        );
    }
}
#[cfg(target_os = "macos")]
use mac::HexagonPicker as Picker;

#[cfg(target_os = "macos")]
fn paths(n: i32) -> Result<Vec<PathBuf>> {
    let paths = (0..n)
        .map(|i| {
            let mut data = [0; 4096];
            if Picker::item(i, &mut data) != 1 {
                return Err(denied());
            }
            path(&data)
        })
        .collect();
    Picker::clear();
    paths
}

#[cfg(target_os = "macos")]
fn path(data: &[u8]) -> Result<PathBuf> {
    std::ffi::CStr::from_bytes_until_nul(data)
        .ok()
        .and_then(|s| s.to_str().ok())
        .map(PathBuf::from)
        .ok_or_else(denied)
}

#[cfg(target_os = "macos")]
struct DropSource;
#[cfg(target_os = "macos")]
impl Drop for DropSource {
    fn drop(&mut self) {
        Picker::finish_drop();
    }
}

#[cfg(target_os = "macos")]
fn supplied(_source: events::Hold) -> Result<Vec<PathBuf>> {
    let mut data = vec![[0; 4096]; 128];
    let n = Picker::read_drop(data.as_mut_slice().try_into().map_err(|_| denied())?);
    if !(1..=128).contains(&n) {
        return Err(denied());
    }
    data[..n as usize].iter().map(|p| path(p)).collect()
}

// D78-P0-5 (INV-D78-06): Map NSOpenPanel pick count so focus loss (-2) reports
// UserCancelled instead of misreporting an untrusted daemon endpoint or proof (-1).
pub(crate) fn map_picker_count(count: isize) -> Result<usize> {
    match count {
        -2 => Err(native::focus_lost_cancelled()),
        0 => Err(native::cancelled()),
        n if n > 0 => usize::try_from(n).map_err(|_| denied()),
        _ => Err(denied()),
    }
}

#[cfg(target_os = "macos")]
pub fn pick_count(avatar: bool) -> Result<usize> {
    let raw = isize::try_from(Picker::pick(avatar.into())).map_err(|_| denied())?;
    map_picker_count(raw)
}

#[cfg(not(target_os = "macos"))]
pub fn pick_count(_: bool) -> Result<usize> {
    Err(crate::unavailable())
}

#[cfg(target_os = "macos")]
pub fn take_picked(count: usize) -> Result<Vec<Input>> {
    let n = i32::try_from(count).map_err(|_| denied())?;
    Ok(paths(n)?.into_iter().map(Input::Path).collect())
}

#[cfg(not(target_os = "macos"))]
pub fn take_picked(_: usize) -> Result<Vec<Input>> {
    Err(crate::unavailable())
}

#[cfg(target_os = "macos")]
pub(super) fn clipboard(epoch: u64) -> Result<Vec<u8>> {
    let mut data = vec![0; super::IMAGE_BYTES];
    let size = Picker::paste(epoch, data.as_mut_slice().try_into().map_err(|_| denied())?);
    if !(1..=super::IMAGE_BYTES as i32).contains(&size) {
        return Err(denied());
    }
    data.truncate(size as usize);
    Ok(data)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn clipboard(_: u64) -> Result<Vec<u8>> {
    Err(crate::unavailable())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "zone", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Landing {
    Workspace,
    Composer {
        session_id: Option<hex_protocol::SessionId>,
    },
    IdeTree {
        session_id: hex_protocol::SessionId,
        scope_id: hex_protocol::WorkspaceScopeId,
        target_rel_dir: String,
    },
}

pub(crate) fn validate_ide_tree_landing(
    session_id: &hex_protocol::SessionId,
    scope_id: &hex_protocol::WorkspaceScopeId,
    target_rel_dir: &str,
) -> Result<()> {
    if !crate::approval::v7(session_id.as_str())
        || !matches!(
            scope_id.as_str().split_once('-'),
            Some(("dir" | "git", hash)) if crate::pair::sha256_hex(hash)
        )
    {
        return Err(denied());
    }
    if target_rel_dir.is_empty() {
        return Ok(());
    }
    if target_rel_dir.len() > 1024
        || target_rel_dir.starts_with('/')
        || target_rel_dir.ends_with('/')
        || target_rel_dir.contains('\\')
        || target_rel_dir.chars().any(char::is_control)
        || !target_rel_dir.split('/').all(crate::files::safe)
    {
        return Err(denied());
    }
    Ok(())
}

#[derive(serde::Serialize)]
enum DropImportRequest {
    StageDroppedImport {
        session_id: hex_protocol::SessionId,
        scope_id: hex_protocol::WorkspaceScopeId,
        target_rel_dir: String,
        source_paths: Vec<PathBuf>,
    },
    CommitDroppedImport {
        batch_id: hex_protocol::ImportBatchId,
        session_id: hex_protocol::SessionId,
        scope_id: hex_protocol::WorkspaceScopeId,
        default_action: Option<hex_protocol::DropConflictResolution>,
        overrides: Vec<hex_protocol::CommitDroppedImportDecision>,
    },
}

#[derive(serde::Deserialize)]
enum DropImportReply {
    Conflict(String),
    DroppedImportStaged(hex_protocol::StageDroppedImportResult),
    DroppedImportCommitted(hex_protocol::CommitDroppedImportResult),
    Unsupported,
    Rejected,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CommitDroppedImportArgs {
    #[serde(alias = "batch_id")]
    pub batch_id: hex_protocol::ImportBatchId,
    #[serde(alias = "session_id")]
    pub session_id: hex_protocol::SessionId,
    #[serde(alias = "scope_id")]
    pub scope_id: hex_protocol::WorkspaceScopeId,
    #[serde(default, alias = "default_action")]
    pub default_action: Option<hex_protocol::DropConflictResolution>,
    #[serde(default)]
    pub overrides: Vec<hex_protocol::CommitDroppedImportDecision>,
}

pub(crate) fn validate_commit_dropped_import(args: &CommitDroppedImportArgs) -> Result<()> {
    if !crate::v3::id(args.batch_id.as_str())
        || args.batch_id.as_str().len() > 128
        || !crate::approval::v7(args.session_id.as_str())
        || !matches!(
            args.scope_id.as_str().split_once('-'),
            Some(("dir" | "git", hash)) if crate::pair::sha256_hex(hash)
        )
        || (args.default_action.is_none() && args.overrides.is_empty())
        || args.overrides.len() > hex_protocol::MAX_DROP_IMPORT_FILES as usize
    {
        return Err(denied());
    }
    for d in &args.overrides {
        if d.rel_path.is_empty()
            || d.rel_path.len() > 1024
            || d.rel_path.starts_with('/')
            || d.rel_path.ends_with('/')
            || d.rel_path.contains('\\')
            || d.rel_path.chars().any(char::is_control)
            || !d.rel_path.split('/').all(crate::files::safe)
            || !d
                .expected_sha256
                .as_ref()
                .is_none_or(|sha| crate::pair::sha256_hex(sha.as_str()))
        {
            return Err(denied());
        }
    }
    let wire_req = DropImportRequest::CommitDroppedImport {
        batch_id: args.batch_id.clone(),
        session_id: args.session_id.clone(),
        scope_id: args.scope_id.clone(),
        default_action: args.default_action,
        overrides: args.overrides.clone(),
    };
    let encoded = crate::wire::encode(&wire_req)?;
    if encoded.len() > 52 * 1024 {
        return Err(crate::invalid());
    }
    Ok(())
}

pub async fn commit_dropped_import(
    view: tauri::WebviewWindow,
    page: u64,
    args: CommitDroppedImportArgs,
) -> Result<hex_protocol::CommitDroppedImportResult> {
    validate_commit_dropped_import(&args)?;
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let peer = state.host.current()?;
    let mut link = peer.private_link().await?;
    let reply = link
        .private_with_timeout(
            &DropImportRequest::CommitDroppedImport {
                batch_id: args.batch_id,
                session_id: args.session_id,
                scope_id: args.scope_id,
                default_action: args.default_action,
                overrides: args.overrides,
            },
            &|| peer.live() && workspace::valid_document(&view, &state, page),
            crate::links::DROP_COMMIT_LIMIT,
        )
        .await?;
    link.park();
    match reply {
        DropImportReply::Conflict(msg) => Err(crate::files::workspace_conflict(&msg)),
        DropImportReply::DroppedImportCommitted(res) => Ok(res),
        DropImportReply::Unsupported => Err(hex_protocol::ProtocolError::new(
            hex_protocol::ErrorCode::Unsupported,
            "Dropped import commit unsupported",
        )),
        DropImportReply::Rejected | DropImportReply::DroppedImportStaged(_) => Err(denied()),
    }
}

#[cfg(target_os = "macos")]
fn drain_hover_events(app: &AppHandle, state: &Desktop) {
    if Picker::has_hover() == 0 {
        return;
    }
    let Some(view) = app.get_webview_window("main") else {
        let mut slot = [0i32; 3];
        while Picker::take_hover(&mut slot) == 1 {}
        return;
    };
    let page = state.page();
    let valid = workspace::valid_document_live(&view, state, page);
    let audience = if valid {
        state
            .listeners
            .audience(page, events::NATIVE_DRAG_HOVER)
            .ok()
    } else {
        None
    };
    let mut slot = [0i32; 3];
    while Picker::take_hover(&mut slot) == 1 {
        let phase = match slot[0] {
            1 => "enter",
            2 => "over",
            3 => "leave",
            _ => continue,
        };
        if valid && let Some(ref aud) = audience {
            let payload = events::NativeDragHoverEvent {
                phase,
                x: slot[1],
                y: slot[2],
            };
            let _ = state.listeners.emit_held(&view, page, aud, &payload, None);
        }
    }
}

#[cfg(target_os = "macos")]
pub fn clear() {
    Picker::clear();
}

#[cfg(target_os = "macos")]
fn admit<T>(
    selection: &std::sync::Arc<tokio::sync::Semaphore>,
    claim: impl FnOnce() -> Option<T>,
) -> Option<(tokio::sync::OwnedSemaphorePermit, T)> {
    let selection = selection.clone().try_acquire_owned().ok()?;
    Some((selection, claim()?))
}

async fn landing(
    mut rx: tokio::sync::mpsc::Receiver<String>,
    live: impl Fn() -> bool,
) -> Option<Landing> {
    let reply = tokio::time::timeout(crate::wire::LIMIT, rx.recv())
        .await
        .ok()??;
    if !live() {
        return None;
    }
    serde_json::from_str(&reply).ok()
}

#[cfg(all(target_os = "macos", test))]
pub(crate) fn cpu_micros() -> u64 {
    Picker::cpu_micros()
}

#[cfg(target_os = "macos")]
pub(crate) fn pending_drop(generation: u64, hover: impl FnOnce()) -> bool {
    thread_local! { static ARMED: std::cell::Cell<u64> = const {std::cell::Cell::new(0)}; }
    let armed = ARMED.replace(generation);
    if Picker::has_hover() != 0 {
        hover();
    }
    if Picker::waiting() == 0 {
        return false;
    }
    if armed == 0 || generation != armed {
        Picker::discard();
        return false;
    }
    true
}

#[cfg(target_os = "macos")]
pub fn drain(app: &AppHandle) {
    use std::sync::Arc;
    // Only gestures bracketed by ticks of the same authenticated Peer can run.
    let state = app.state::<Desktop>();
    let generation = state.host.peer_generation();
    if !pending_drop(generation, || drain_hover_events(app, &state)) {
        return;
    }
    let Some(peer) = state
        .host
        .current()
        .ok()
        .filter(|_| state.host.peer_generation() == generation)
    else {
        Picker::discard();
        return;
    };
    let Some((selection, [x, y])) = admit(&state.selection, || {
        let mut point = [0; 2];
        (Picker::claim(&mut point) == 1).then_some(point)
    }) else {
        Picker::discard();
        return;
    };
    let source: events::Hold = Arc::new(DropSource);
    let Some(view) = app.get_webview_window("main") else {
        return;
    };
    let page = state.page();
    let epoch = native::Native::focus();
    if epoch == 0
        || !workspace::valid_document_live(&view, &state, page)
        || !workspace::guarded_destination()
    {
        return;
    }
    let script = format!(
        r#"(()=>{{
        const el=document.elementFromPoint({x},{y})?.closest('[data-hex-drop]');
        if(!el)return null;
        const zone=el.dataset.hexDrop;
        if(zone==='composer'){{
            const session_id=el.dataset.hexSessionId||null;
            return session_id?.length>36 ? null : {{zone,session_id}};
        }}
        if(zone==='ide_tree'){{
            const session_id=el.dataset.hexSessionId||'';
            const scope_id=el.dataset.hexScopeId||'';
            const target_rel_dir=el.dataset.hexTargetRelDir||'';
            if(!session_id||session_id.length>36||!scope_id||scope_id.length>80||target_rel_dir.length>1024)return null;
            return {{zone,session_id,scope_id,target_rel_dir}};
        }}
        return zone==='workspace'?{{zone}}:null;
    }})()"#
    );
    let Ok(bound) = state.listeners.audience(page, events::BOUND) else {
        return;
    };
    let Ok(items) = state.listeners.audience(page, events::ATTACHMENTS) else {
        return;
    };
    let Ok(ide_drop) = state.listeners.audience(page, events::IDE_DROP_STAGED) else {
        return;
    };
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    if view
        .eval_with_callback(
            script,
            events::held(source.clone(), move |s| {
                let _ = tx.try_send(s);
            }),
        )
        .is_err()
    {
        return;
    }
    drop(tauri::async_runtime::spawn(async move {
        let state = view.state::<Desktop>();
        let _selection = selection;
        let live = || {
            workspace::valid_document(&view, &state, page)
                && native::epoch() == epoch
                && peer.live()
        };
        let Some(zone) = landing(rx, live).await else {
            return;
        };
        let reader = source.clone();
        let Ok(Ok(paths)) = crate::files::blocking(move || supplied(reader)).await else {
            return;
        };
        if !live() {
            return;
        }
        match zone {
            Landing::Workspace => {
                let reader = source.clone();
                if let Ok(Some(path)) = crate::files::blocking(move || {
                    let _reader = reader;
                    workspace::directory_drop(&paths)
                })
                .await
                    && live()
                    && let Ok(workspace::Selection::Bound { scope }) =
                        workspace::selected(Ok(peer.clone()), Some(path), live).await
                    && live()
                {
                    let _ = state.listeners.emit_held(
                        &view,
                        page,
                        &bound,
                        &serde_json::json!({"scope":scope}),
                        Some(source),
                    );
                }
            }
            Landing::Composer { session_id }
                if state.listeners.is_ready(page)
                    && state
                        .listeners
                        .recipients(page, &items)
                        .is_ok_and(|ids| !ids.is_empty()) =>
            {
                let input = paths.into_iter().map(Input::Path).collect();
                let Ok(ticket) = peer.batches.begin(page) else {
                    return;
                };
                if ticket
                    .announce(&state, &view, page, Some(source.clone()))
                    .is_err()
                {
                    return;
                }
                let result = super::batch::process(&peer, page, session_id, input, &|| {
                    ticket.active() && live()
                })
                .await;
                if let Ok(batch) = ticket.finish(result)
                    && live()
                {
                    let _ = state
                        .listeners
                        .emit_held(&view, page, &items, &batch, Some(source));
                }
            }
            Landing::IdeTree {
                session_id,
                scope_id,
                target_rel_dir,
            } => {
                // INV-V38-DROP-02: Drop `source` (DropSource) immediately after reading paths
                // so NSPasteboard is NEVER held across conflict confirmation modals or UDS I/O.
                drop(source);
                if validate_ide_tree_landing(&session_id, &scope_id, &target_rel_dir).is_err() {
                    return;
                }
                let Ok(mut link) = peer.private_link().await else {
                    return;
                };
                let Ok(reply) = link
                    .private_with_timeout(
                        &DropImportRequest::StageDroppedImport {
                            session_id,
                            scope_id,
                            target_rel_dir,
                            source_paths: paths,
                        },
                        &live,
                        crate::links::DROP_STAGE_LIMIT,
                    )
                    .await
                else {
                    return;
                };
                link.park();
                if let DropImportReply::DroppedImportStaged(staged) = reply
                    && live()
                {
                    let _ = state
                        .listeners
                        .emit_held(&view, page, &ide_drop, &staged, None);
                }
            }
            _ => {}
        }
    }));
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::{Semaphore, mpsc};

    #[tokio::test]
    async fn paused_webview_retains_drop_through_timeout_and_late_callback()
    -> std::result::Result<(), &'static str> {
        let selection = Arc::new(Semaphore::new(1));
        // Model the one claimed native slot. The ObjC fixture separately drives the real slot.
        let native = Arc::new(Semaphore::new(1));
        let start = || admit(&selection, || native.clone().try_acquire_owned().ok());
        let workspace = r#"{"zone":"workspace"}"#;
        for round in 0..6 {
            let (permit, claim) = start().ok_or("stuck")?;
            let source: events::Hold = Arc::new(claim);
            let (tx, rx) = mpsc::channel(1);
            let callback = events::held(source.clone(), move |reply| {
                let _ = tx.try_send(reply);
            });
            for _ in 0..1000 {
                assert!(start().is_none());
            }
            match round {
                0 | 1 => {
                    if round == 0 {
                        assert!(landing(rx, || true).await.is_none());
                    } else {
                        drop(rx);
                    }
                    drop((source, permit));
                    assert_eq!(selection.available_permits(), 1);
                    for _ in 0..1000 {
                        assert!(start().is_none());
                    }
                    callback(workspace.into());
                }
                2 => {
                    // WebView declined dispatch. Destruction must close the channel.
                    drop(callback);
                    assert!(landing(rx, || true).await.is_none());
                    drop(source);
                }
                3 => {
                    callback(workspace.into());
                    assert!(landing(rx, || false).await.is_none());
                    drop(source);
                }
                _ => {
                    callback(
                        if round == 4 {
                            workspace
                        } else {
                            r#"{"zone":"composer","session_id":null}"#
                        }
                        .into(),
                    );
                    callback("null".into());
                    let zone = landing(rx, || true).await;
                    assert!(matches!(
                        (round, zone),
                        (4, Some(Landing::Workspace))
                            | (5, Some(Landing::Composer { session_id: None }))
                    ));
                    let publish = events::held(source, |_| {});
                    drop(permit);
                    assert!(start().is_none());
                    publish("true".into());
                }
            }
            assert_eq!(native.available_permits(), 1);
        }
        Ok(())
    }
}
