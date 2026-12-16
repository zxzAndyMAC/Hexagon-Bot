use crate::{
    Desktop, bridge,
    bridge::query,
    events::{Gate, Hold},
    native::text,
    reveal, shortcut,
};
use hex_protocol::{
    ActiveRunEntry, QueryRequest as Q, QueryResponse as S, ServerFrame, StreamPayload,
};
use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};
use tauri::{
    AppHandle, Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
};

#[derive(Default)]
pub struct Tray {
    summary: OnceLock<MenuItem<tauri::Wry>>,
    active: AtomicUsize,
    active_tool: Mutex<Option<String>>,
    pub close: AtomicBool,
    refreshing: AtomicBool,
    pending: AtomicBool,
    stopping: Gate,
    showing: Gate,
    feedback: [Gate; 2],
}

impl Tray {
    pub(crate) fn report(
        &self,
        reply: &ServerFrame,
        show: impl FnOnce(Hold),
        send: impl FnOnce(Hold),
    ) {
        let stopped = shortcut::stopped(reply);
        if !stopped && let Ok(permit) = self.showing.enter() {
            show(permit);
        }
        if let Ok(permit) = self.feedback[usize::from(stopped)].enter() {
            send(permit);
        }
    }
    fn queue(&self) -> bool {
        !self.pending.swap(true, Ordering::AcqRel)
    }
    fn latest(&self, needs: &AtomicUsize) -> (usize, usize) {
        self.pending.store(false, Ordering::Release);
        (
            self.active.load(Ordering::Acquire),
            needs.load(Ordering::Acquire),
        )
    }
    fn current_tool(&self) -> Option<String> {
        let guard = match self.active_tool.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clone()
    }
    fn set_active_runs(&self, runs: &[ActiveRunEntry]) {
        self.active.store(runs.len(), Ordering::Release);
        let tool = runs.iter().find_map(|run| {
            run.current_tool_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
                .map(|name| name.chars().take(48).collect::<String>())
        });
        let mut guard = match self.active_tool.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = tool;
    }
    pub(crate) fn format_summary(&self, active: usize, needs: usize) -> Option<String> {
        let base = text::current().tray((&active, &needs)).ok()?;
        if active > 0
            && let Some(tool) = self.current_tool()
        {
            return Some(format!("{base} · {tool}"));
        }
        Some(base)
    }
    pub fn update(&self, frame: &ServerFrame) {
        match frame {
            ServerFrame::QueryResult {
                result: S::SessionList { sessions },
                ..
            } => {
                let running = sessions.iter().filter(|s| s.is_running).count();
                self.active.store(running, Ordering::Release);
                if running == 0 {
                    let mut guard = match self.active_tool.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    *guard = None;
                }
            }
            ServerFrame::QueryResult {
                result: S::ActiveRunList { runs, .. },
                ..
            }
            | ServerFrame::StreamEvent {
                payload: StreamPayload::ActiveRunsChanged { runs, .. },
                ..
            } => {
                self.set_active_runs(runs);
            }
            ServerFrame::QueryResult {
                result: S::NeedsYouList { .. },
                ..
            } => {}
            _ => return,
        }
        let Some(summary) = self.summary.get() else {
            return;
        };
        if !self.queue() {
            return;
        }
        let app = summary.app_handle().clone();
        if summary
            .app_handle()
            .run_on_main_thread(move || {
                let state = app.state::<Desktop>();
                // Read once at delivery time. A delayed update cannot restore a stale badge.
                let (active, count) = state.tray.latest(&state.notifications.count);
                #[cfg(target_os = "macos")]
                crate::native::Native::badge(count);
                if let Some(item) = state.tray.summary.get()
                    && let Some(label) = state.tray.format_summary(active, count)
                {
                    let _ = item.set_text(label);
                }
            })
            .is_err()
        {
            self.pending.store(false, Ordering::Release);
        }
    }
}

pub fn refresh(app: &AppHandle) {
    let state = app.state::<Desktop>();
    let Ok(peer) = state.host.current() else {
        return;
    };
    if state.tray.refreshing.swap(true, Ordering::AcqRel) {
        return;
    }
    let page = state.page();
    let app = app.clone();
    drop(tauri::async_runtime::spawn(async move {
        let state = app.state::<Desktop>();
        for q in [
            Q::ListSessions {
                search: None,
                limit: None,
                include_archived: false,
            },
            Q::ListActiveRuns,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            },
        ] {
            if let Ok(result) = query(&peer, q).await
                && peer.live()
                && page == state.page()
            {
                let frame = ServerFrame::QueryResult {
                    request_id: uuid::Uuid::now_v7().to_string().into(),
                    result,
                };
                state.notifications.post(&app, &frame, page);
                state.tray.update(&frame);
            }
        }
        state.tray.refreshing.store(false, Ordering::Release);
    }));
}

pub(crate) struct Stop {
    _task: Hold,
    peer: crate::Result<std::sync::Arc<crate::wire::Peer>>,
    started: Instant,
    pub(crate) audience: Option<crate::events::Audience>,
}

impl Stop {
    pub(crate) async fn execute(&self, state: &Desktop) -> ServerFrame {
        let frame = bridge::emergency();
        let result = async {
            let _permit = state.permit(&frame)?;
            let peer = self.peer.as_ref().map_err(Clone::clone)?;
            shortcut::dispatch(peer, &frame, self.started).await
        }
        .await;
        result.unwrap_or_else(|e| bridge::error_frame(&frame, e))
    }
}

pub(crate) fn start_stop(state: &Desktop, submit: impl FnOnce(Stop)) {
    let started = Instant::now();
    if let Ok(permit) = state.tray.stopping.enter() {
        submit(Stop {
            _task: permit,
            audience: state.listeners.stop_audience(state.page()),
            peer: state.host.current(),
            started,
        });
    }
}

fn stop(app: &AppHandle) {
    start_stop(&app.state::<Desktop>(), |task| {
        let app = app.clone();
        drop(tauri::async_runtime::spawn(async move {
            let state = app.state::<Desktop>();
            let reply = task.execute(&state).await;
            state.tray.report(
                &reply,
                |permit| show(&app, permit),
                |hold| {
                    let _ = crate::events::feedback(&app, task.audience, &reply, hold);
                },
            );
        }));
    });
}

fn show(app: &AppHandle, permit: Hold) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _permit = permit;
        reveal(&handle, true);
    });
}

fn restore(app: &AppHandle) {
    if let Ok(permit) = app.state::<Desktop>().tray.showing.enter() {
        show(app, permit);
    }
}

pub fn watch(app: AppHandle) {
    let mut ready = app.state::<Desktop>().host.ready.subscribe();
    drop(tauri::async_runtime::spawn(async move {
        while ready.changed().await.is_ok() {
            let Some(peer) = ready.borrow_and_update().clone() else {
                continue;
            };
            let state = app.state::<Desktop>();
            if let Ok(S::AppSettings { settings }) = query(&peer, Q::GetAppSettings).await
                && peer.live()
            {
                crate::settings::apply(&state, &settings);
            }
            if peer.live() {
                refresh(&app);
            }
        }
    }));
}

pub fn install(app: &tauri::App) -> tauri::Result<()> {
    watch(app.handle().clone());
    let lang = text::current();
    let item =
        |id: &str, label: &str, enabled| MenuItem::with_id(app, id, label, enabled, None::<&str>);
    let show = item("show", lang.show(), true)?;
    let summary = item("summary", "—", false)?;
    let stop_item = item("stop", lang.stop(), true)?;
    let quit = item("quit", lang.quit(), true)?;
    let menu = Menu::with_items(app, &[&show, &summary, &stop_item, &quit])?;
    let _ = app.state::<Desktop>().tray.summary.set(summary);
    let mut tray = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.on_menu_event(|app, event| match event.id.as_ref() {
        "show" => restore(app),
        "stop" => stop(app),
        "quit" => app.exit(0),
        _ => {}
    })
    .on_tray_icon_event(|icon, event| {
        let app = icon.app_handle();
        match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            } => restore(app),
            TrayIconEvent::Enter { .. } => refresh(app),
            _ => {}
        }
    })
    .build(app)?;
    Ok(())
}

pub fn window(window: &tauri::Window, event: &tauri::WindowEvent) {
    if window.label() == "main"
        && let tauri::WindowEvent::CloseRequested { api, .. } = event
        && let Some(state) = window.try_state::<Desktop>()
        && state.tray.close.load(Ordering::Acquire)
        && window.hide().is_ok()
    {
        api.prevent_close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_badge_jobs_share_latest_dock_and_tray_count() {
        let tray = Tray::default();
        let needs = AtomicUsize::new(1);
        assert!(tray.queue());
        needs.store(0, Ordering::Release);
        assert!(!tray.queue());
        // Even if an earlier job runs last it reads the current count.
        for _ in [2, 1] {
            let (_, count) = tray.latest(&needs);
            assert_eq!(count, 0);
        }
        needs.store(1, Ordering::Release);
        assert!(tray.queue());
        assert_eq!(tray.latest(&needs).1, 1);
    }
}
