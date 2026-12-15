#[cfg(target_os = "macos")]
use crate::native::{Native, buffer};
mod pending;
use crate::{
    Desktop, Result, approval,
    bridge::active_session,
    denied, events,
    native::{confirm, text},
    unavailable, workspace,
};
use hex_protocol::*;
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tauri::{Manager, WebviewWindow};
#[derive(Default)]
pub struct Notifications {
    enabled: AtomicBool,
    pub count: AtomicUsize,
    context: Mutex<Option<(u64, Context)>>,
    pub sound: AtomicBool,
    seen: Mutex<VecDeque<String>>,
    pending: [Mutex<pending::Lane>; 2],
    delivery: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>>,
}

impl Notifications {
    pub async fn enable(
        &self,
        view: WebviewWindow,
        page: u64,
        epoch: u64,
        slot: crate::permissions::Selection,
    ) -> Result<bool> {
        let state = view.state::<Desktop>();
        confirm(&view, page, text::current().notify().into()).await?;
        #[cfg(target_os = "macos")]
        let enabled = match crate::permissions::confirmed(
            slot.clone(),
            view.clone(),
            page,
            epoch,
            Native::enable,
        )
        .await?
        {
            0 => false,
            1 => true,
            _ => return Err(unavailable()),
        };
        #[cfg(not(target_os = "macos"))]
        let enabled = false;
        if !workspace::valid_document(&view, &state, page) || crate::native::epoch() != epoch {
            return Err(denied());
        }
        self.set_enabled(enabled);
        Ok(enabled)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    fn fresh(&self, key: String) -> bool {
        let Ok(mut seen) = self.seen.lock() else {
            return false;
        };
        if seen.contains(&key) {
            return false;
        }
        if seen.len() == 256 {
            seen.pop_front();
        }
        seen.push_back(key);
        true
    }

    pub fn set_context(&self, page: u64, ctx: Context) -> Result<()> {
        if ctx
            .session_id
            .as_ref()
            .is_some_and(|id| !approval::v7(id.as_str()))
        {
            return Err(denied());
        }
        *self.context.lock().map_err(|_| unavailable())? = Some((page, ctx));
        Ok(())
    }

    pub fn reset(&self) {
        if let Ok(mut context) = self.context.lock() {
            *context = None;
        }
    }
    fn same(&self, page: u64, id: Option<&SessionId>) -> bool {
        id.is_some()
            && self.context.lock().is_ok_and(|v| {
                v.as_ref()
                    .is_some_and(|(p, ctx)| *p == page && id == ctx.session_id.as_ref())
            })
    }
    fn muted(&self, page: u64, needs: bool) -> bool {
        self.context.lock().is_ok_and(|v| {
            v.as_ref().is_some_and(|(p, ctx)| {
                *p == page
                    && if needs {
                        ctx.mute_needs_you
                    } else {
                        ctx.mute_turn
                    }
            })
        })
    }

    fn select<'a>(
        &self,
        frame: &'a ServerFrame,
        page: u64,
    ) -> Option<(bool, &'a str, Option<&'a SessionId>)> {
        if !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        match frame {
            ServerFrame::StreamEvent {
                payload:
                    StreamPayload::SessionDelta {
                        delta:
                            StreamDeltaEvent::TurnCompleted {
                                session_id,
                                turn_id,
                                ..
                            },
                    },
                ..
            } if self.fresh(format!("turn:{session_id}:{turn_id}")) && !self.muted(page, false) => {
                Some((false, session_id.as_str(), Some(session_id)))
            }
            ServerFrame::QueryResult {
                result: QueryResponse::NeedsYouList { entries },
                ..
            } => {
                let mut selected = None;
                for e in entries {
                    if !self.fresh(format!("item:{}:{}", e.item_id, e.rev)) {
                        continue;
                    }
                    let session = match &e.detail {
                        NeedsYouDetail::BotQuestion { session_id, .. }
                        | NeedsYouDetail::ToolApproval { session_id, .. } => Some(session_id),
                        NeedsYouDetail::RecoveryCheckpoint { entry } => Some(&entry.session_id),
                        _ => None,
                    };
                    let same = self.same(page, session);
                    if selected.is_none() || !same {
                        selected = Some((true, e.item_id.as_str(), session));
                    }
                }
                selected.filter(|_| !self.muted(page, true))
            }
            _ => None,
        }
    }
    #[cfg(test)]
    pub fn classify(&self, frame: &ServerFrame) -> Option<bool> {
        self.select(frame, 0).map(|t| t.0)
    }

    pub fn post(&self, app: &tauri::AppHandle, frame: &ServerFrame, page: u64) {
        self.observe(frame, page, |needs| {
            let handle = app.clone();
            app.run_on_main_thread(move || {
                let state = handle.state::<Desktop>();
                let Some((target, same, sound)) = state.notifications.take(needs, state.page())
                else {
                    return;
                };
                #[cfg(target_os = "macos")]
                {
                    let lang = text::current();
                    if let Some(body) = buffer(if needs { lang.needs() } else { lang.done() })
                        && let Ok(json) = serde_json::to_string(&target)
                        && let Some(data) = buffer(&json)
                    {
                        Native::notify(&body, &data, same.into(), sound.into());
                    }
                }
            })
            .is_ok()
        });
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Context {
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    session_id: Option<SessionId>,
    #[serde(default)]
    mute_turn: bool,
    #[serde(default)]
    mute_needs_you: bool,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(
    tag = "target_kind",
    content = "target_id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Target {
    Session(SessionId),
    NeedsYou(NeedsYouEntryId),
}

impl Target {
    async fn exists(&self, peer: &crate::wire::Peer) -> bool {
        match self {
            Self::Session(id) => active_session(peer, id, 1).await,
            Self::NeedsYou(id) => {
                approval::v7(id.as_str()) && approval::entry(peer, id).await.is_ok()
            }
        }
    }
}

use tokio::sync::OwnedSemaphorePermit;

// Carry the permit through the last WebView completion and the one continuation.
// No waiting task per click. A dropped continuation also releases its permit.
struct Delivery {
    permit: Option<OwnedSemaphorePermit>,
    resume: Box<dyn Fn(OwnedSemaphorePermit) + Send + Sync>,
}

impl Drop for Delivery {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            (self.resume)(permit);
        }
    }
}

impl Notifications {
    fn admit_click(
        &self,
        take: impl FnOnce(&mut [u8; 4096]),
        resume: impl Fn(OwnedSemaphorePermit) + Send + Sync + 'static,
    ) -> Option<(Target, events::Hold)> {
        let permit = self
            .delivery
            .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1)))
            .clone()
            .try_acquire_owned()
            .ok()?;
        let mut data = [0; 4096];
        take(&mut data);
        let bytes = std::ffi::CStr::from_bytes_until_nul(&data).ok()?;
        let target = serde_json::from_slice(bytes.to_bytes()).ok()?;
        Some((
            target,
            std::sync::Arc::new(Delivery {
                permit: Some(permit),
                resume: Box::new(resume),
            }),
        ))
    }
}

async fn confirmed_click(
    exists: impl Future<Output = bool>,
    current: impl FnOnce() -> bool,
) -> bool {
    matches!(
        tokio::time::timeout(crate::wire::LIMIT, exists).await,
        Ok(true)
    ) && current()
}

// AppKit retains a cold click until a trusted document has actually subscribed.
#[cfg(target_os = "macos")]
pub fn deliver(app: &tauri::AppHandle) {
    if Native::has_click() == 0 {
        return;
    }
    let state = app.state::<Desktop>();
    let page = state.page();
    if !state.listeners.is_ready(page)
        || state
            .notifications
            .delivery
            .get()
            .is_some_and(|lane| lane.available_permits() == 0)
    {
        return;
    }
    let Some(view) = app.get_webview_window("main") else {
        return;
    };
    let Ok(peer) = state.host.current() else {
        return;
    };
    let Ok(audience) = state.listeners.audience(page, events::NAVIGATE) else {
        return;
    };
    if !workspace::valid_document(&view, &state, page)
        || !state
            .listeners
            .recipients(page, &audience)
            .is_ok_and(|ids| !ids.is_empty())
    {
        return;
    }
    let handle = app.clone();
    let Some((target, hold)) = state
        .notifications
        .admit_click(Native::take_click, move |permit| {
            let app = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                drop(permit);
                deliver(&app);
            });
        })
    else {
        return;
    };
    drop(tauri::async_runtime::spawn(async move {
        let state = view.state::<Desktop>();
        if confirmed_click(target.exists(&peer), || {
            peer.live()
                && state.listeners.is_ready(page)
                && workspace::valid_document(&view, &state, page)
        })
        .await
        {
            let _ = state
                .listeners
                .emit_held(&view, page, &audience, &target, Some(hold));
        }
    }));
}

#[cfg(test)]
mod tests;
