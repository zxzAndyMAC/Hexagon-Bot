//! Wry consumes the native drop, but Tauri also publishes file paths on
//! tauri://drag-enter and tauri://drag-drop. Replace the event plugin before
//! window creation. Never register a JS listener with that broadcast system.
use crate::{Desktop, Result, busy, denied, trust, unavailable};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tauri::{EventTarget, Manager, State, Webview, WebviewWindow, ipc::CallbackFn};

pub const SERVER: &str = "hex://server-frame";
pub const MEDIA_START: &str = "hex://media-batch-started";
pub const ATTACHMENTS: &str = "hex://attachments";
pub const NAVIGATE: &str = "hex://navigate";
pub const BOUND: &str = "hex://workspace-bound";
pub const VOICE_LEVEL: &str = "hex://voice-level";
pub const VOICE_TTS_STATE: &str = "hex://voice-tts-state";
pub const NATIVE_DRAG_HOVER: &str = "hex://native-drag-hover";
pub const IDE_DROP_STAGED: &str = "hex://ide-drop-staged";
pub(crate) const BACKEND_LOGIN_OUTPUT: &str = "hex://backend-login-output";
pub(crate) const BACKEND_LOGIN_EXIT: &str = "hex://backend-login-exit";
pub const FLUSH_DRAFTS: &str = "hex://flush-drafts";
pub const SYSTEM_WAKE: &str = "hex://system-wake";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NativeDragHoverEvent {
    pub phase: &'static str,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BackendLoginOutputEvent {
    pub session_id: String,
    pub backend_id: hex_protocol::BackendId,
    pub chunk: String,
    pub urls: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BackendLoginExitEvent {
    pub session_id: String,
    pub backend_id: hex_protocol::BackendId,
    pub reason: &'static str,
}

pub(crate) enum GuideEvent {
    Output(BackendLoginOutputEvent),
    Exit(BackendLoginExitEvent),
}

pub(crate) type GuideSink = Arc<dyn Fn(GuideEvent) + Send + Sync>;

pub const MAX_LISTENERS: usize = 64;
type Document = [u32; 4];

// The callback owns a share even when its caller stops waiting.
pub(crate) type Hold = Arc<dyn Send + Sync>;
pub(crate) fn held(hold: Hold, callback: impl Fn(String) + Send) -> impl Fn(String) + Send {
    let once = Mutex::new(Some((hold, callback)));
    move |reply| {
        let call = once.lock().ok().and_then(|mut slot| slot.take());
        if let Some((_hold, callback)) = call {
            callback(reply);
        }
    }
}

// A permit moves into queued work, including the final WK completion.
pub(crate) struct Gate(Arc<tokio::sync::Semaphore>);
impl Default for Gate {
    fn default() -> Self {
        Self::new(1)
    }
}
impl Gate {
    pub fn new(limit: usize) -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(limit)))
    }
    pub fn enter(&self) -> Result<Hold> {
        acquire(&self.0)
    }
}

pub(crate) fn acquire(slots: &Arc<tokio::sync::Semaphore>) -> Result<Hold> {
    Ok(Arc::new(
        slots.clone().try_acquire_owned().map_err(|_| busy())?,
    ))
}

#[derive(Default)]
struct Readiness {
    page: Option<u64>,
    ever: bool,
}

#[derive(Default)]
pub struct Listeners(Mutex<HashMap<u32, Arc<Registration>>>, Mutex<Readiness>);

struct Registration {
    page: u64,
    event: String,
    document: Document,
}

type Recipient = (u32, Arc<Registration>);

// Callback ids can be reused after unlisten or navigation. Keep the exact
// registration identities from gesture time, not just the numeric ids.
#[derive(Clone)]
pub struct Audience {
    page: u64,
    event: &'static str,
    entries: Arc<[Recipient]>,
}

impl Desktop {
    pub(crate) fn navigate(&self) -> bool {
        // Lock only the bounded callback registry. New registrations cannot
        // be cleared by the old page or slip in after their page was retired.
        let listeners = self.listeners.0.lock();
        self.streams.navigate();
        self.notifications.retire(self.page());
        self.guide.close_all();
        let retire = self.listeners.1.lock().map_or(true, |mut ready| {
            ready.page = None;
            ready.ever
        });
        if let Ok(mut listeners) = listeners {
            listeners.clear();
        }
        retire
    }

    pub(crate) fn register_listener(
        &self,
        page: u64,
        event: String,
        id: u32,
        document: Document,
    ) -> Result<u32> {
        let mut listeners = self.listeners.0.lock().map_err(|_| unavailable())?;
        if self.page() != page {
            return Err(denied());
        }
        if listeners.values().any(|r| r.document != document) {
            return Err(denied());
        }
        if listeners.len() >= MAX_LISTENERS || listeners.contains_key(&id) {
            return Err(busy());
        }
        listeners.insert(
            id,
            Arc::new(Registration {
                page,
                event,
                document,
            }),
        );
        Ok(id)
    }
}

impl Listeners {
    pub fn ready(&self, page: u64, current: u64) -> Result<()> {
        if page != current {
            return Err(denied());
        }
        let listeners = self.0.lock().map_err(|_| unavailable())?;
        for name in [NAVIGATE, ATTACHMENTS] {
            if !listeners
                .values()
                .any(|r| r.page == page && r.event == name)
            {
                return Err(denied());
            }
        }
        let mut ready = self.1.lock().map_err(|_| unavailable())?;
        ready.page = Some(page);
        ready.ever = true;
        Ok(())
    }
    pub fn is_ready(&self, page: u64) -> bool {
        self.1.lock().is_ok_and(|v| v.page == Some(page))
    }

    #[cfg(test)]
    pub(crate) fn registration_shares(&self) -> usize {
        self.0
            .lock()
            .map(|map| map.values().map(|r| Arc::strong_count(r) - 1).sum())
            .unwrap_or(usize::MAX)
    }

    #[cfg(test)]
    pub(crate) fn while_locked(&self, check: impl FnOnce()) -> Result<()> {
        let _guard = self.0.lock().map_err(|_| unavailable())?;
        check();
        Ok(())
    }

    #[cfg(test)]
    pub fn clear(&self) {
        if let Ok(mut listeners) = self.0.lock() {
            listeners.clear();
        }
    }

    pub fn audience(&self, page: u64, event: &'static str) -> Result<Audience> {
        let listeners = self.0.lock().map_err(|_| unavailable())?;
        Ok(Self::snapshot(&listeners, page, event))
    }

    // Never delay an emergency action for feedback.
    pub(crate) fn stop_audience(&self, page: u64) -> Option<Audience> {
        let listeners = self.0.try_lock().ok()?;
        let audience = Self::snapshot(&listeners, page, SERVER);
        (!audience.entries.is_empty()).then_some(audience)
    }

    fn snapshot(
        listeners: &HashMap<u32, Arc<Registration>>,
        page: u64,
        event: &'static str,
    ) -> Audience {
        let entries = listeners
            .iter()
            .filter(|(_, r)| r.page == page && r.event == event)
            .map(|(&id, r)| (id, r.clone()))
            .collect();
        Audience {
            page,
            event,
            entries,
        }
    }

    pub(crate) fn recipients(&self, page: u64, audience: &Audience) -> Result<Vec<u32>> {
        if audience.page != page {
            return Err(denied());
        }
        let listeners = self.0.lock().map_err(|_| unavailable())?;
        Ok(audience
            .entries
            .iter()
            .filter_map(|(id, old)| {
                listeners
                    .get(id)
                    .is_some_and(|new| Arc::ptr_eq(old, new))
                    .then_some(*id)
            })
            .collect())
    }

    pub fn emit(
        &self,
        view: &WebviewWindow,
        page: u64,
        audience: &Audience,
        payload: &impl Serialize,
    ) -> Result<()> {
        self.emit_held(view, page, audience, payload, None)
    }

    pub fn emit_held(
        &self,
        view: &WebviewWindow,
        page: u64,
        audience: &Audience,
        payload: &impl Serialize,
        hold: Option<Hold>,
    ) -> Result<()> {
        if let Some(script) = self.script(view, page, audience, payload)? {
            match hold {
                Some(hold) => view.eval_with_callback(script, held(hold, |_| {})),
                None => view.eval(script),
            }
            .map_err(|_| unavailable())?;
        }
        Ok(())
    }

    // W15-W2A: eval alone just enqueues more scripts on a busy WKWebView.
    // Return a bounded completion signal, without blocking its main thread
    // or exposing an ACK command to the renderer.
    pub fn submit(
        &self,
        view: &WebviewWindow,
        page: u64,
        audience: &Audience,
        payload: &impl Serialize,
    ) -> Result<crate::streams::Receipt> {
        let script = self
            .script(view, page, audience, payload)?
            .ok_or_else(unavailable)?;
        let (done, receipt) = tokio::sync::mpsc::channel(1);
        view.eval_with_callback(script, move |result| {
            let _ = done.try_send(result == "true");
        })
        .map_err(|_| unavailable())?;
        Ok(receipt)
    }

    fn script(
        &self,
        view: &WebviewWindow,
        page: u64,
        audience: &Audience,
        payload: &impl Serialize,
    ) -> Result<Option<String>> {
        let Some(state) = view.try_state::<Desktop>() else {
            return Err(denied());
        };
        if !trust::trusted_cached(&state) || state.page() != page {
            return Err(denied());
        }
        self.delivery_script(page, audience, payload)
    }

    pub(crate) fn delivery_script(
        &self,
        page: u64,
        audience: &Audience,
        payload: &impl Serialize,
    ) -> Result<Option<String>> {
        let event = audience.event;
        let ids = self.recipients(page, audience)?;
        if ids.is_empty() {
            return Ok(None);
        }
        // Only numbers and a JSON-quoted string enter the script. Parse data
        // as JSON even for keys such as __proto__ and strings containing quotes.
        let data = serde_json::to_string(payload)
            .and_then(|s| serde_json::to_string(&s))
            .map_err(|_| unavailable())?;
        // register_listener admits only one document identity per live set.
        let (_, registration) = audience.entries.first().ok_or_else(unavailable)?;
        let document = serde_json::to_string(&registration.document).map_err(|_| unavailable())?;
        let ids = serde_json::to_string(&ids).map_err(|_| unavailable())?;
        // W15-W2A review: WK may execute a queued evaluation *after*
        // navigation. Numeric callback IDs alone can name the new document.
        Ok(Some(format!(
            "(()=>{{if(window.__HEX_EVENT_PAGE__?.join()!=={document}.join())return false;for(const id of {ids}) window.__TAURI_INTERNALS__.runCallback(id,{{event:'{event}',id,payload:JSON.parse({data})}});return true}})()"
        )))
    }
}

pub(crate) fn feedback(
    app: &tauri::AppHandle,
    audience: Option<Audience>,
    frame: &hex_protocol::ServerFrame,
    hold: Hold,
) -> Result<()> {
    let Some(audience) = audience else {
        return Ok(());
    };
    let page = audience.page;
    let frame = frame.clone();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let state = handle.state::<Desktop>();
        if page == state.page()
            && let Some(window) = handle.get_webview_window("main")
        {
            let _ = state
                .listeners
                .emit_held(&window, page, &audience, &frame, Some(hold));
        }
    })
    .map_err(|_| unavailable())
}

pub(crate) fn allowed(event: &str, target: &EventTarget) -> bool {
    matches!(
        event,
        SERVER
            | BOUND
            | NAVIGATE
            | ATTACHMENTS
            | MEDIA_START
            | VOICE_LEVEL
            | VOICE_TTS_STATE
            | NATIVE_DRAG_HOVER
            | IDE_DROP_STAGED
            | BACKEND_LOGIN_OUTPUT
            | BACKEND_LOGIN_EXIT
            | FLUSH_DRAFTS
            | SYSTEM_WAKE
    ) && (target == &EventTarget::Any
        || target == &EventTarget::webview_window("main")
        || target == &EventTarget::labeled("main"))
}

// Never queue an assignment of a native page number into WK. Even the
// marker evaluation can run late, in a new window. Each document generates
// its own identity once. It is a delivery fence, never authorization.
pub(crate) const DOCUMENT: &str = r#"(()=>{
  if (!window.__HEX_EVENT_PAGE__) Object.defineProperty(window,'__HEX_EVENT_PAGE__',{
    value:Object.freeze(Array.from(crypto.getRandomValues(new Uint32Array(4))))
  });
  return window.__HEX_EVENT_PAGE__
})()"#;

#[derive(serde::Deserialize)]
struct ListenArgs {
    event: String,
    target: EventTarget,
    handler: CallbackFn,
}

pub(crate) fn document_callback(
    permit: Hold,
    tx: tokio::sync::mpsc::Sender<String>,
) -> impl Fn(String) + Send {
    held(permit, move |reply| {
        let _ = tx.try_send(reply);
    })
}

async fn listen(webview: &Webview, page: u64, args: ListenArgs, permit: Hold) -> Result<u32> {
    let state = webview.state::<Desktop>();
    if page != state.page() || !allowed(&args.event, &args.target) || !trust::trusted(webview) {
        return Err(denied());
    }
    let mut owner = state.streams.document(page)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    webview
        .eval_with_callback(DOCUMENT, document_callback(permit, tx))
        .map_err(|_| unavailable())?;
    let reply = tokio::select! {
        biased;
        _ = owner.changed() => return Err(denied()),
        reply = tokio::time::timeout(crate::wire::LIMIT, rx.recv()) => {
            reply.ok().flatten().ok_or_else(unavailable)?
        }
    };
    let document: Document = serde_json::from_str(&reply).map_err(|_| unavailable())?;
    state.register_listener(page, args.event, args.handler.0, document)
}

#[tauri::command]
fn unlisten(
    webview: Webview,
    state: State<'_, Desktop>,
    event: String,
    event_id: u32,
) -> Result<()> {
    let page = state.page();
    if !trust::trusted(&webview) {
        return Err(denied());
    }
    state.listeners.remove(page, &event, event_id)
}

impl Listeners {
    pub(crate) fn remove(&self, page: u64, event: &str, event_id: u32) -> Result<()> {
        let mut listeners = self.0.lock().map_err(|_| unavailable())?;
        if listeners
            .get(&event_id)
            .is_some_and(|r| r.page == page && r.event == event)
        {
            listeners.remove(&event_id);
            if matches!(event, NAVIGATE | ATTACHMENTS)
                && !listeners.values().any(|r| r.event == event)
            {
                self.1.lock().map_err(|_| unavailable())?.page = None;
            }
        }
        Ok(())
    }
}

pub fn install(app: &tauri::App) -> tauri::Result<()> {
    // Keep @tauri-apps/api/event's listen/unlisten contract. Callback IDs
    // belong to the one trusted document and are retired on navigation.
    let unlisten: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![unlisten];
    app.handle().plugin(tauri::plugin::Builder::<tauri::Wry>::new("event")
        .js_init_script("Object.defineProperty(window,'__TAURI_EVENT_PLUGIN_INTERNALS__',{value:{unregisterListener:(_event,id)=>window.__TAURI_INTERNALS__.unregisterCallback(id)}})")
        .invoke_handler(move |invoke| {
            if invoke.message.command() != "listen" {
                return unlisten(invoke);
            }
            let state = invoke.message.webview_ref().state::<Desktop>();
            let page = state.page();
            crate::invoke::respond(invoke.resolver, acquire(&state.pending_listeners), |permit| async move {
                let args = crate::invoke_args(invoke.message.payload())?;
                listen(invoke.message.webview_ref(), page, args, permit).await
            });
            true
        })
        .build())
}
