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
pub const BOUND: &str = "hex://workspace-bound";

pub const MAX_LISTENERS: usize = 64;
type Document = [u32; 4];

#[derive(Default)]
pub struct Listeners(Mutex<HashMap<u32, Arc<Registration>>>);

struct Registration {
    page: u64,
    event: String,
    document: Document,
}

// Callback ids can be reused after unlisten or navigation. Keep the exact
// registration identities from gesture time, not just the numeric ids.
pub struct Audience {
    page: u64,
    event: &'static str,
    entries: Vec<(u32, Arc<Registration>)>,
}

impl Desktop {
    pub(crate) fn navigate(&self) {
        // Lock only the bounded callback registry. New registrations cannot
        // be cleared by the old page or slip in after their page was retired.
        let listeners = self.listeners.0.lock();
        self.streams.navigate();
        if let Ok(mut listeners) = listeners {
            listeners.clear();
        }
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
    #[cfg(test)]
    pub fn clear(&self) {
        if let Ok(mut listeners) = self.0.lock() {
            listeners.clear();
        }
    }

    pub fn audience(&self, page: u64, event: &'static str) -> Result<Audience> {
        let entries = self
            .0
            .lock()
            .map_err(|_| unavailable())?
            .iter()
            .filter(|(_, r)| r.page == page && r.event == event)
            .map(|(&id, r)| (id, r.clone()))
            .collect();
        Ok(Audience {
            page,
            event,
            entries,
        })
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
        if let Some(script) = self.script(view, page, audience, payload)? {
            view.eval(script).map_err(|_| unavailable())?;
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
        if !trust::trusted(view.as_ref()) {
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

fn allowed(event: &str, target: &EventTarget) -> bool {
    matches!(event, SERVER | BOUND)
        && (target == &EventTarget::Any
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

async fn listen(webview: &Webview, page: u64, args: ListenArgs) -> Result<u32> {
    let state = webview.state::<Desktop>();
    if page != state.page() || !allowed(&args.event, &args.target) || !trust::trusted(webview) {
        return Err(denied());
    }
    let mut owner = state.streams.document(page)?;
    let _permit = state.pending_listeners.try_acquire().map_err(|_| busy())?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    webview
        .eval_with_callback(DOCUMENT, move |reply| {
            let _ = tx.try_send(reply);
        })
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
    let mut listeners = state.listeners.0.lock().map_err(|_| unavailable())?;
    if listeners
        .get(&event_id)
        .is_some_and(|r| r.page == page && r.event == event)
    {
        listeners.remove(&event_id);
    }
    Ok(())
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
            let page = invoke.message.webview_ref().state::<Desktop>().page();
            invoke.resolver.respond_async(async move {
                let args = crate::invoke_args(invoke.message.payload())?;
                Ok(listen(invoke.message.webview_ref(), page, args).await?)
            });
            true
        })
        .build())
}
