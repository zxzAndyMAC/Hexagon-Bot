use crate::{Desktop, Result, busy, denied, native, unavailable, workspace};
use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow};

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};
    extern_class!(
        // SAFETY: permissions.m implements this NSObject subclass.
        #[unsafe(super(NSObject))]
        pub(super) struct HexagonPermissions;
    );
    impl HexagonPermissions {
        extern_methods!(
            // SAFETY: scalar selectors match permissions.m, which checks thread and range.
            #[unsafe(method(login:))]
            pub(super) fn login(value: i32) -> i32;
            #[unsafe(method(status:ask:))]
            pub(super) fn status(kind: i32, ask: i32) -> i32;
            #[unsafe(method(settings:))]
            pub(super) fn settings(kind: i32) -> i32;
        );
    }
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
enum Kind {
    Accessibility,
    ScreenRecording,
    Microphone,
    Notifications,
    Automation,
    Camera,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    kind: Kind,
}

#[derive(Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    Granted,
    Denied,
    NotDetermined,
    NeedsRestart,
    Unavailable,
}
#[derive(Serialize)]
pub struct Row {
    kind: Kind,
    status: Status,
    purpose: &'static str,
}

impl Kind {
    fn purpose(self) -> &'static str {
        let lang = native::text::current();
        match self {
            Self::Accessibility => lang.access(),
            Self::ScreenRecording => lang.screen(),
            Self::Microphone => lang.mic(),
            Self::Notifications => lang.notify(),
            Self::Automation => lang.automation(),
            Self::Camera => lang.camera(),
        }
    }
    fn row(self, value: i32) -> Row {
        let status = match value {
            1 => Status::Granted,
            2 => Status::Denied,
            3 => Status::NotDetermined,
            4 => Status::NeedsRestart,
            _ => Status::Unavailable,
        };
        Row {
            kind: self,
            status,
            purpose: self.purpose(),
        }
    }
}
fn probe(kind: Kind, ask: bool) -> Row {
    #[cfg(target_os = "macos")]
    let value = mac::HexagonPermissions::status(kind as i32, ask.into());
    #[cfg(not(target_os = "macos"))]
    let value = {
        let _ = ask;
        0
    };
    kind.row(value)
}

fn list(mut read: impl FnMut(Kind, bool) -> Row) -> Vec<Row> {
    use Kind::*;
    [
        Accessibility,
        ScreenRecording,
        Microphone,
        Notifications,
        Automation,
        Camera,
    ]
    .map(|kind| read(kind, false))
    .into()
}
pub async fn status(view: WebviewWindow, page: u64) -> Result<Vec<Row>> {
    let state = view.state::<Desktop>();
    let _slot = state.queries.try_acquire().map_err(|_| busy())?;
    static STATUS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = STATUS.try_acquire().map_err(|_| busy())?;
    let rows = tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        list(probe)
    })
    .await
    .map_err(|_| unavailable())?;
    workspace::valid_document(&view, &state, page)
        .then_some(rows)
        .ok_or_else(denied)
}

#[derive(Default)]
pub struct Cooldown(std::sync::Mutex<Option<std::time::Instant>>);
impl Cooldown {
    fn admit(&self, now: std::time::Instant) -> Result<()> {
        let mut last = self.0.lock().map_err(|_| busy())?;
        if last
            .is_some_and(|t| now.saturating_duration_since(t) < std::time::Duration::from_secs(1))
        {
            return Err(busy());
        }
        *last = Some(now);
        Ok(())
    }
}
fn after_queue<T>(valid: bool, epoch: u64, current: u64, send: impl FnOnce() -> T) -> Result<T> {
    if !valid || epoch == 0 || current != epoch {
        return Err(denied());
    }
    Ok(send())
}

pub type Selection = std::sync::Arc<tokio::sync::OwnedSemaphorePermit>;
pub fn selection(state: &Desktop) -> Result<Selection> {
    state
        .selection
        .clone()
        .try_acquire_owned()
        .map(std::sync::Arc::new)
        .map_err(|_| busy())
}

pub async fn confirmed<T: Send + 'static>(
    permit: Selection,
    view: WebviewWindow,
    page: u64,
    epoch: u64,
    send: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let state = view.state::<Desktop>();
        let valid = workspace::valid_document(&view, &state, page);
        after_queue(valid, epoch, native::epoch(), send)
    })
    .await
    .map_err(|_| unavailable())?
}

pub async fn request(
    view: WebviewWindow,
    page: u64,
    epoch: u64,
    Request { kind }: Request,
) -> Result<Row> {
    let state = view.state::<Desktop>();
    let slot = selection(&state)?;
    let ask = kind != Kind::Notifications;
    if ask {
        native::confirm(
            &view,
            page,
            native::text::current().permission((&kind.purpose(),))?,
        )
        .await?;
    } else {
        state
            .notifications
            .enable(view.clone(), page, epoch, slot.clone())
            .await?;
    }
    if !workspace::valid_document(&view, &state, page) || native::epoch() != epoch {
        return Err(denied());
    }
    let row = confirmed(slot, view.clone(), page, epoch, move || probe(kind, ask)).await?;
    (workspace::valid_document(&view, &state, page) && native::epoch() == epoch)
        .then_some(row)
        .ok_or_else(denied)
}
pub async fn settings(
    view: WebviewWindow,
    page: u64,
    epoch: u64,
    Request { kind }: Request,
) -> Result<()> {
    let state = view.state::<Desktop>();
    let slot = selection(&state)?;
    state.permission_settings.admit(std::time::Instant::now())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let window = view.clone();
    view.run_on_main_thread(move || {
        let _permit = slot;
        let valid = workspace::valid_document(&window, &window.state::<Desktop>(), page);
        #[cfg(target_os = "macos")]
        let ok = valid
            && epoch != 0
            && native::Native::focus() == epoch
            && mac::HexagonPermissions::settings(kind as i32) == 1;
        #[cfg(not(target_os = "macos"))]
        let ok = {
            let _ = (kind, valid);
            false
        };
        let _ = tx.send(ok);
    })
    .map_err(|_| unavailable())?;
    rx.await
        .map_err(|_| unavailable())?
        .then_some(())
        .ok_or_else(unavailable)
}
#[cfg(target_os = "macos")]
pub fn login(value: bool) -> bool {
    mac::HexagonPermissions::login(value.into()) == 1
}

/// Checks macOS microphone permission without prompting; MUST be called off the main thread.
pub(crate) fn microphone_granted() -> bool {
    probe(Kind::Microphone, false).status == Status::Granted
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queued_permissions_recheck_identity_and_throttle_panels() {
        let limiter = Cooldown::default();
        let start = std::time::Instant::now();
        assert!(limiter.admit(start).is_ok());
        assert!(limiter.admit(start).is_err());
        assert!(
            limiter
                .admit(start + std::time::Duration::from_secs(1))
                .is_ok()
        );
        let mut dispatched = 0;
        for (same, current) in [(false, 3), (true, 4), (true, 3)] {
            let answer = after_queue(same, 3, current, || dispatched += 1);
            assert_eq!(answer.is_ok(), same && current == 3);
        }
        assert_eq!(dispatched, 1);
    }

    #[test]
    fn status_only_never_requests_or_invents_denials() {
        let rows = list(|kind, ask| {
            assert!(!ask);
            kind.row(0)
        });
        assert_eq!(rows.len(), 6);
        assert!(
            rows.iter()
                .all(|r| r.status == Status::Unavailable && !r.purpose.is_empty())
        );
        for input in [
            r#"{"kind":"automation","url":"file:"}"#,
            r#"{"kind":"anything"}"#,
        ] {
            assert!(serde_json::from_str::<Request>(input).is_err());
        }
    }
}
