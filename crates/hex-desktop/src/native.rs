//! AppKit sees only fixed-size buffers. The secure field writes directly
//! into the caller's zeroizing allocation, never a WebView or a Rust String.
pub(crate) mod text;
use crate::{Desktop, Result, busy, denied, unavailable, workspace};
use hex_protocol::{
    ErrorCode, ProtocolError, QueryResponse, ServerFrame, StreamDeltaEvent, StreamPayload,
};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tauri::{Manager, WebviewWindow};

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};
    extern_class!(
        // SAFETY: native.m declares exactly this NSObject subclass, no Rust ivars.
        #[unsafe(super(NSObject))]
        pub(super) struct HexagonNative;
    );
    type Buffer = [u8; 4096];
    impl HexagonNative {
        extern_methods!(
            // SAFETY: selectors match native.m; buffers are borrowed only during
            // synchronous calls and never read or written past sizeof(Buffer).
            #[unsafe(method(cli:home:pin:install:))]
            pub(super) fn cli(source: &Buffer, home: &Buffer, pin: &Buffer, install: i32) -> i32;
            #[unsafe(method(epoch))]
            pub(super) fn epoch() -> u64;
            #[unsafe(method(bindMain:))]
            pub(super) fn bind_main(identity: usize);
            #[unsafe(method(focus))]
            pub(super) fn focus() -> u64;
            #[unsafe(method(language:))]
            pub(super) fn language(tag: &mut Buffer);
            #[unsafe(method(prompt:epoch:output:cancel:confirm:placeholder:))]
            pub(super) fn prompt(
                body: &Buffer,
                epoch: u64,
                output: Option<&mut Buffer>,
                cancel: &Buffer,
                confirm: &Buffer,
                placeholder: &Buffer,
            ) -> i32;
            #[unsafe(method(enable))]
            pub(super) fn enable() -> i32;
            #[unsafe(method(notify:))]
            pub(super) fn notify(body: &Buffer);
        );
    }
    pub(super) fn buffer(text: &str) -> Option<Buffer> {
        let mut buf = [0; 4096];
        if text.len() >= buf.len() || text.contains('\0') {
            return None;
        }
        buf[..text.len()].copy_from_slice(text.as_bytes());
        Some(buf)
    }
}
#[cfg(target_os = "macos")]
use mac::{HexagonNative as Native, buffer};

#[cfg(target_os = "macos")]
pub fn bind_main(app: &tauri::AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let state = handle.state::<Desktop>();
        let identity = handle
            .get_webview_window("main")
            .filter(|window| workspace::valid_document(window, &state, state.page()))
            .and_then(|window| window.ns_window().ok())
            .map_or(0, |ptr| ptr as usize);
        Native::bind_main(identity);
    });
}

pub fn epoch() -> u64 {
    #[cfg(target_os = "macos")]
    {
        Native::epoch()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}
pub fn cancelled() -> ProtocolError {
    ProtocolError::new(ErrorCode::UserCancelled, text::current().cancelled())
}

pub async fn confirm(view: &WebviewWindow, page: u64, body: String) -> Result<()> {
    panel(view, page, body, false).await.map(|_| ())
}

pub async fn panel(
    view: &WebviewWindow,
    page: u64,
    body: String,
    secure: bool,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (view, page, body, secure);
        Err(unavailable())
    }
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let window = view.clone();
        view.run_on_main_thread(move || {
            let ask = || {
                let state = window.state::<Desktop>();
                if !workspace::valid_document(&window, &state, page)
                    || !window.is_focused().unwrap_or(false)
                {
                    return Err(denied());
                }
                let epoch = Native::focus();
                let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(4096 + 16));
                let output = if secure {
                    bytes.resize(4096, 0);
                    Some(bytes.as_mut_slice().try_into().map_err(|_| denied())?)
                } else {
                    None
                };
                let lang = text::current();
                let answer = Native::prompt(
                    &buffer(&body).ok_or_else(denied)?,
                    epoch,
                    output,
                    &buffer(lang.cancel()).ok_or_else(denied)?,
                    &buffer(lang.confirm()).ok_or_else(denied)?,
                    &buffer(lang.secret()).ok_or_else(denied)?,
                );
                if !workspace::valid_document(&window, &state, page) || answer < 0 {
                    return Err(denied());
                }
                if answer == 0 {
                    return Err(cancelled());
                }
                bytes.truncate(answer as usize);
                Ok(bytes)
            };
            let _ = tx.send(ask());
        })
        .map_err(|_| unavailable())?;
        rx.await.map_err(|_| unavailable())?
    }
}

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unavailable,
    Available,
    Installed,
    Blocked,
}
#[derive(serde::Serialize)]
pub struct Cli {
    status: Status,
}

#[cfg(target_os = "macos")]
fn cli(
    source: &std::path::Path,
    home: &std::path::Path,
    pin: Option<&str>,
    install: bool,
) -> Status {
    let check = || {
        if !source.ends_with("Contents/MacOS/hex")
            || source.ancestors().nth(3)?.extension()? != "app"
            || !source.is_absolute()
            || !home.is_absolute()
            || source.canonicalize().ok()? != source
        {
            return None;
        }
        Some(
            match Native::cli(
                &buffer(source.to_str()?)?,
                &buffer(home.to_str()?)?,
                &buffer(pin?)?,
                i32::from(install),
            ) {
                1 => Status::Available,
                2 => Status::Installed,
                3 => Status::Blocked,
                _ => Status::Unavailable,
            },
        )
    };
    check().unwrap_or(Status::Unavailable)
}

async fn inspect(view: &WebviewWindow, install: bool) -> Result<Cli> {
    #[cfg(target_os = "macos")]
    {
        let home = view
            .app_handle()
            .path()
            .home_dir()
            .map_err(|_| unavailable())?;
        let source = std::env::current_exe()
            .map_err(|_| unavailable())?
            .with_file_name("hex");
        tauri::async_runtime::spawn_blocking(move || Cli {
            status: cli(
                &source,
                &home,
                option_env!("HEX_BUNDLED_CLI_SHA256"),
                install,
            ),
        })
        .await
        .map_err(|_| unavailable())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (view, install);
        Ok(Cli {
            status: Status::Unavailable,
        })
    }
}

pub async fn install(view: WebviewWindow, page: u64, write: bool) -> Result<Cli> {
    let state = view.state::<Desktop>();
    let _slot = state.cli.try_acquire().map_err(|_| busy())?;
    let status = inspect(&view, false).await?;
    if !write || status.status != Status::Available {
        return Ok(status);
    }
    let _prompt = state.selection.try_acquire().map_err(|_| busy())?;
    confirm(
        &view,
        page,
        text::current().install((&"~/.local/bin/hex",))?,
    )
    .await?;
    if !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    inspect(&view, true).await
}

#[derive(Default)]
pub struct Notifications {
    enabled: AtomicBool,
    seen: Mutex<VecDeque<String>>,
}

impl Notifications {
    pub async fn enable(&self, view: WebviewWindow, page: u64) -> Result<bool> {
        let state = view.state::<Desktop>();
        let _slot = state.selection.try_acquire().map_err(|_| busy())?;
        confirm(&view, page, text::current().notify().into()).await?;
        #[cfg(target_os = "macos")]
        let enabled = tauri::async_runtime::spawn_blocking(|| Native::enable() == 1)
            .await
            .map_err(|_| unavailable())?;
        #[cfg(not(target_os = "macos"))]
        let enabled = false;
        if !workspace::valid_document(&view, &state, page) {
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

    pub fn observe(&self, frame: &ServerFrame) {
        if let Some(needs) = self.classify(frame) {
            #[cfg(target_os = "macos")]
            {
                let lang = text::current();
                if let Some(body) = buffer(if needs { lang.needs() } else { lang.done() }) {
                    Native::notify(&body);
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = needs;
        }
    }

    pub(crate) fn classify(&self, frame: &ServerFrame) -> Option<bool> {
        if !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        let needs = match frame {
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
            } if self.fresh(format!("turn:{session_id}:{turn_id}")) => false,
            ServerFrame::QueryResult {
                result: QueryResponse::NeedsYouList { entries },
                ..
            } => {
                let mut any = false;
                for e in entries {
                    any |= self.fresh(format!("item:{}:{}", e.item_id, e.rev));
                }
                if !any {
                    return None;
                }
                true
            }
            _ => return None,
        };
        Some(needs)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    #[test]
    fn cli_pins_source_and_never_replaces_a_conflict() -> std::io::Result<()> {
        use Status::*;
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let src = home.join("Test.app/Contents/MacOS/hex");
        fs::create_dir_all(home.join("Test.app/Contents/MacOS"))?;
        fs::write(&src, b"abc")?;
        fs::set_permissions(&src, fs::Permissions::from_mode(0o700))?;
        let pin = Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(cli(&src, &home, None, true), Unavailable);
        assert_eq!(cli(&src, &home, Some(&"0".repeat(64)), true), Unavailable);
        assert_eq!(cli(&src, &home, pin, false), Available);
        assert!(!home.join(".local").exists());
        symlink(&home, home.join(".local"))?;
        assert_eq!(cli(&src, &home, pin, true), Blocked);
        fs::remove_file(home.join(".local"))?;
        assert_eq!(cli(&src, &home, pin, true), Installed);
        let target = home.join(".local/bin/hex");
        assert_eq!(fs::read(&target)?, b"abc");
        assert_eq!(cli(&src, &home, pin, false), Installed);
        fs::write(&target, b"other")?;
        assert_eq!(cli(&src, &home, pin, true), Blocked);
        assert_eq!(fs::read(&target)?, b"other");
        fs::remove_file(&target)?;
        symlink(&src, &target)?;
        assert_eq!(cli(&src, &home, pin, true), Blocked);
        assert!(target.is_symlink());
        Ok(())
    }
}
