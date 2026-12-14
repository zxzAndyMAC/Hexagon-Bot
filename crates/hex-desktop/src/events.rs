//! Wry consumes the native drop, but Tauri also publishes file paths on
//! tauri://drag-enter and tauri://drag-drop. Replace the event plugin before
//! window creation. Never register a JS listener with that broadcast system.
use crate::{Desktop, Result, busy, denied, trust, unavailable};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, atomic::Ordering},
};
use tauri::{EventTarget, State, Webview, WebviewWindow, ipc::CallbackFn};

pub const SERVER: &str = "hex://server-frame";
pub const BOUND: &str = "hex://workspace-bound";

#[derive(Default)]
pub struct Listeners(Mutex<HashMap<u32, Arc<Registration>>>);

struct Registration {
    page: u64,
    event: String,
}

// Callback ids can be reused after unlisten or navigation. Keep the exact
// registration identities from gesture time, not just the numeric ids.
pub struct Audience {
    page: u64,
    event: &'static str,
    entries: Vec<(u32, Arc<Registration>)>,
}

impl Listeners {
    pub fn clear(&self) {
        if let Ok(mut listeners) = self.0.lock() {
            listeners.clear();
        }
    }

    pub(crate) fn register(&self, page: u64, event: String, id: u32) -> Result<u32> {
        let mut listeners = self.0.lock().map_err(|_| unavailable())?;
        if listeners.len() >= 64 || listeners.contains_key(&id) {
            return Err(busy());
        }
        listeners.insert(id, Arc::new(Registration { page, event }));
        Ok(id)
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
        view.eval_with_callback(format!("{script};true"), move |result| {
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
        let ids = serde_json::to_string(&ids).map_err(|_| unavailable())?;
        Ok(Some(format!(
            "for(const id of {ids}) window.__TAURI_INTERNALS__.runCallback(id,{{event:'{event}',id,payload:JSON.parse({data})}})"
        )))
    }
}

fn allowed(event: &str, target: &EventTarget) -> bool {
    matches!(event, SERVER | BOUND)
        && (target == &EventTarget::Any
            || target == &EventTarget::webview_window("main")
            || target == &EventTarget::labeled("main"))
}

#[tauri::command]
fn listen(
    webview: Webview,
    state: State<'_, Desktop>,
    event: String,
    target: EventTarget,
    handler: CallbackFn,
) -> Result<u32> {
    if !trust::trusted(&webview) || !allowed(&event, &target) {
        return Err(denied());
    }
    state
        .listeners
        .register(state.page.load(Ordering::Acquire), event, handler.0)
}

#[tauri::command]
fn unlisten(
    webview: Webview,
    state: State<'_, Desktop>,
    event: String,
    event_id: u32,
) -> Result<()> {
    if !trust::trusted(&webview) {
        return Err(denied());
    }
    let mut listeners = state.listeners.0.lock().map_err(|_| unavailable())?;
    if listeners
        .get(&event_id)
        .is_some_and(|r| r.page == state.page.load(Ordering::Acquire) && r.event == event)
    {
        listeners.remove(&event_id);
    }
    Ok(())
}

pub fn install(app: &tauri::App) -> tauri::Result<()> {
    // Keep @tauri-apps/api/event's listen/unlisten contract. Callback IDs
    // belong to the one trusted document and are retired on navigation.
    app.handle().plugin(tauri::plugin::Builder::<tauri::Wry>::new("event")
        .js_init_script("Object.defineProperty(window,'__TAURI_EVENT_PLUGIN_INTERNALS__',{value:{unregisterListener:(_event,id)=>window.__TAURI_INTERNALS__.unregisterCallback(id)}})")
        .invoke_handler(tauri::generate_handler![listen, unlisten])
        .build())
}
