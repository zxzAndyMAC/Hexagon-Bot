//! Wry consumes the native drop, but Tauri also publishes file paths on
//! tauri://drag-enter and tauri://drag-drop. Replace the event plugin before
//! window creation. Never register a JS listener with that broadcast system.
use crate::{Desktop, Result, busy, denied, trust, unavailable};
use serde::Serialize;
use std::{collections::HashMap, sync::Mutex};
use tauri::{EventTarget, State, Webview, WebviewWindow, ipc::CallbackFn};

pub const SERVER: &str = "hex://server-frame";
pub const BOUND: &str = "hex://workspace-bound";

#[derive(Default)]
pub struct Listeners(Mutex<HashMap<u32, String>>);

impl Listeners {
    pub fn clear(&self) {
        if let Ok(mut listeners) = self.0.lock() {
            listeners.clear();
        }
    }

    pub fn emit(
        &self,
        view: &WebviewWindow,
        event: &'static str,
        payload: &impl Serialize,
    ) -> Result<()> {
        if !trust::trusted(view.as_ref()) {
            return Err(denied());
        }
        let ids: Vec<_> = self
            .0
            .lock()
            .map_err(|_| unavailable())?
            .iter()
            .filter_map(|(&id, name)| (name == event).then_some(id))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        // Only numbers and a JSON-quoted string enter the script. Parse data
        // as JSON even for keys such as __proto__ and strings containing quotes.
        let data = serde_json::to_string(payload)
            .and_then(|s| serde_json::to_string(&s))
            .map_err(|_| unavailable())?;
        let ids = serde_json::to_string(&ids).map_err(|_| unavailable())?;
        view.eval(format!("for(const id of {ids}) window.__TAURI_INTERNALS__.runCallback(id,{{event:'{event}',id,payload:JSON.parse({data})}})"))
            .map_err(|_| unavailable())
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
    let mut listeners = state.listeners.0.lock().map_err(|_| unavailable())?;
    if listeners.len() >= 64 || listeners.contains_key(&handler.0) {
        return Err(busy());
    }
    listeners.insert(handler.0, event);
    Ok(handler.0)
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
    if listeners.get(&event_id) == Some(&event) {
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
