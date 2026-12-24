use super::*;
use crate::{Desktop, bridge::active_session, busy, native, unavailable, workspace};
use std::path::PathBuf;
use tauri::{Manager, WebviewWindow};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Session {
    pub session_id: SessionId,
}

#[derive(Serialize)]
pub struct Batch {
    session_id: Option<SessionId>,
    items: Vec<Picked>,
    rejected: Vec<Rejection>,
}
#[derive(Serialize)]
struct Rejection {
    index: usize,
    code: Reason,
    message: &'static str,
}
#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Unsupported,
    TooLarge,
    TooMany,
    Duplicate,
    SessionRequired,
    StageFailed,
}
impl Reason {
    fn message(self) -> &'static str {
        let lang = native::text::current();
        match self {
            Self::Unsupported => lang.unsupported_file(),
            Self::TooLarge => lang.too_large(),
            Self::TooMany => lang.too_many(),
            Self::Duplicate => lang.duplicate(),
            Self::SessionRequired => lang.session_required(),
            Self::StageFailed => lang.stage_failed(),
        }
    }
}
pub enum Input {
    Path(PathBuf),
    Paste(Vec<u8>),
}
async fn source(input: Input, purpose: Purpose) -> std::result::Result<Source, Reason> {
    files::blocking(move || match input {
        Input::Path(path) => Source::file(&path, purpose),
        Input::Paste(data) => Source::clipboard(data),
    })
    .await
    .map_err(|_| Reason::Unsupported)?
}

pub async fn process(
    peer: &Peer,
    page: u64,
    session_id: Option<SessionId>,
    inputs: Vec<Input>,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<Batch> {
    let mut batch = Batch {
        session_id,
        items: vec![],
        rejected: vec![],
    };
    let allowed = match &batch.session_id {
        Some(sid) => active_session(peer, sid, 0).await,
        None => false,
    };
    if !allowed {
        batch.session_id = None;
    }
    let mut seen = std::collections::HashSet::new();
    let mut images = 0;
    for (index, input) in inputs.into_iter().enumerate() {
        if !valid() || !peer.live() {
            return Err(denied());
        }
        let item = async {
            let Some(sid) = &batch.session_id else {
                return Err(Reason::SessionRequired);
            };
            if batch.items.len() >= MAX_ITEMS {
                return Err(Reason::TooMany);
            }
            if let Input::Path(p) = &input
                && !seen.insert(p.clone())
            {
                return Err(Reason::Duplicate);
            }
            let source = source(input, Purpose::ComposerAttachment).await?;
            let image = source.kind == Kind::Image;
            if image && images >= MAX_IMAGES {
                return Err(Reason::TooMany);
            }
            let item = stage(peer, page, Some(sid), source, valid)
                .await
                .map_err(|_| Reason::StageFailed)?;
            images += usize::from(image);
            Ok(item)
        }
        .await;
        match item {
            Ok(item) => batch.items.push(item),
            Err(code) => batch.rejected.push(Rejection {
                index,
                code,
                message: code.message(),
            }),
        }
    }
    if !valid() || !peer.live() {
        return Err(denied());
    }
    Ok(batch)
}

// A blocked provider retains the only permit after timeout or cancellation.
// No worker can publish: the awaiting ticket alone owns the result.
pub(crate) async fn paste_image(
    ticket: &cancel::Ticket<'_>,
    live: impl Fn() -> bool,
    read: impl FnOnce() -> Result<Vec<u8>> + Send + 'static,
) -> Result<Vec<u8>> {
    static READER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let slot = READER.try_acquire().map_err(|_| busy())?;
    let deadline = Instant::now() + crate::wire::LIMIT;
    let mut signal = ticket.cancelled.clone();
    let worker = signal.clone();
    let job = tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        if Instant::now() >= deadline || worker.has_changed().is_err() || *worker.borrow() {
            return Err(denied());
        }
        read()
    });
    tokio::select! {
        _ = signal.wait_for(|v| *v) => Err(native::cancelled()),
        result = tokio::time::timeout_at(deadline.into(), job) => {
            let bytes = result.map_err(|_| unavailable())?.map_err(|_| unavailable())??;
            if Instant::now() >= deadline || !ticket.active() || !live() {
                return Err(denied());
            }
            Ok(bytes)
        }
    }
}

pub async fn pick(
    view: WebviewWindow,
    page: u64,
    peer: std::sync::Arc<Peer>,
    session: Option<Session>,
    paste: bool,
    epoch: u64,
) -> Result<serde_json::Value> {
    let state = view.state::<Desktop>();
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    let live = || {
        workspace::valid_document(&view, &state, page) && native::epoch() == epoch && peer.live()
    };
    if !live() {
        return Err(denied());
    }
    let avatar = session.is_none();
    let mut inputs = if paste {
        native::confirm(&view, page, native::text::current().paste().into()).await?;
        Vec::new()
    } else {
        let window = view.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        view.run_on_main_thread(move || {
            if workspace::valid_document(&window, &window.state::<Desktop>(), page)
                && native::epoch() == epoch
            {
                // D78-P0-5 (INV-D78-07): Hold modal_depth > 0 across blocking
                // [NSOpenPanel runModal] to pause 3s stream receipt timeouts (D75-2).
                let result = {
                    let _modal = native::enter_modal();
                    super::picker::read(avatar)
                };
                let _ = tx.send(result);
            }
        })
        .map_err(|_| unavailable())?;
        rx.await.map_err(|_| denied())??
    };
    if !live() {
        return Err(denied());
    }
    let ticket = peer.batches.begin(page)?;
    ticket.announce(&state, &view, page, Some(state.batch_notice.enter()?))?;
    let valid = || ticket.active() && live();
    let result = async {
        if paste {
            let window = view.clone();
            let connection = peer.clone();
            let data = paste_image(&ticket, live, move || {
                let state = window.state::<Desktop>();
                if state.page() != page || !connection.live() || native::epoch() != epoch {
                    return Err(denied());
                }
                super::picker::clipboard(epoch)
            })
            .await?;
            #[cfg(target_os = "macos")]
            {
                let (tx, rx) = tokio::sync::oneshot::channel();
                view.run_on_main_thread(move || {
                    let _ = tx.send(native::Native::focus() == epoch);
                })
                .map_err(|_| unavailable())?;
                if !rx.await.unwrap_or(false) || !valid() {
                    return Err(denied());
                }
            }
            inputs.push(Input::Paste(data));
        }
        if let Some(s) = session {
            serde_json::to_value(process(&peer, page, Some(s.session_id), inputs, &valid).await?)
                .map_err(|_| invalid())
        } else {
            let src = source(inputs.pop().ok_or_else(denied)?, Purpose::AvatarUpload)
                .await
                .map_err(|e| ProtocolError::new(ErrorCode::ValidationFailed, e.message()))?;
            let item = stage(&peer, page, None, src, &valid).await?;
            serde_json::to_value(item).map_err(|_| invalid())
        }
    }
    .await;
    ticket.finish(result)
}
