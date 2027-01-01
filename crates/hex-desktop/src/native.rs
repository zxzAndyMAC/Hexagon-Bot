//! AppKit sees only fixed-size buffers. The secure field writes directly
//! into the caller's zeroizing allocation, never a WebView or a Rust String.
pub(crate) mod text;
pub use crate::notifications::Notifications;
use crate::{Desktop, Result, denied, events::Hold, unavailable, workspace};
use hex_protocol::{ErrorCode, ProtocolError};
use std::sync::{Arc, OnceLock};
use tauri::{Manager, WebviewWindow};
use tokio::sync::watch;

static MODAL_DEPTH: OnceLock<Arc<watch::Sender<usize>>> = OnceLock::new();
static MODAL_LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();

pub(crate) fn lock_modal() -> std::sync::MutexGuard<'static, ()> {
    let lock = MODAL_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn modal_depth_sender() -> &'static Arc<watch::Sender<usize>> {
    MODAL_DEPTH.get_or_init(|| Arc::new(watch::channel(0).0))
}

// D75-2: Observe active blocking AppKit modal depth so stream receipt timers
// pause while the main thread is inside [NSAlert runModal].
pub(crate) fn modal_depth() -> watch::Receiver<usize> {
    modal_depth_sender().subscribe()
}

pub(crate) struct ModalGuard {
    tx: Arc<watch::Sender<usize>>,
}

impl ModalGuard {
    pub(crate) fn enter_on(tx: Arc<watch::Sender<usize>>) -> Self {
        tx.send_modify(|n| *n = n.saturating_add(1));
        Self { tx }
    }
}

impl Drop for ModalGuard {
    fn drop(&mut self) {
        self.tx.send_modify(|n| *n = n.saturating_sub(1));
    }
}

pub(crate) fn enter_modal() -> ModalGuard {
    ModalGuard::enter_on(Arc::clone(modal_depth_sender()))
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};
    extern_class!(
        // SAFETY: native.m declares exactly this NSObject subclass, no Rust ivars.
        #[unsafe(super(NSObject))]
        pub(crate) struct HexagonNative;
    );
    type Buffer = [u8; 4096];
    impl HexagonNative {
        extern_methods!(
            // SAFETY: selectors match native.m; buffers are borrowed only during
            // synchronous calls and never read or written past sizeof(Buffer).
            #[unsafe(method(cli:home:pin:install:))]
            pub(crate) fn cli(source: &Buffer, home: &Buffer, pin: &Buffer, install: i32) -> i32;
            #[unsafe(method(shellExited:))]
            pub(crate) fn shell_exited(pid: i32) -> i32;
            #[unsafe(method(retireShellGroup:))]
            pub(crate) fn retire_shell_group(pid: i32);
            #[unsafe(method(epoch))]
            pub(crate) fn epoch() -> u64;
            #[unsafe(method(wakeEpoch))]
            pub(crate) fn wake_epoch() -> u64;
            #[unsafe(method(isSleeping))]
            pub(crate) fn is_sleeping() -> i32;
            #[unsafe(method(secretZeroizeEpoch))]
            pub(crate) fn secret_zeroize_epoch() -> u64;
            #[unsafe(method(secretZeroizeReason))]
            pub(crate) fn secret_zeroize_reason() -> i32;
            #[unsafe(method(bindMain:))]
            pub(crate) fn bind_main(identity: usize);
            #[unsafe(method(focus))]
            pub(crate) fn focus() -> u64;
            #[unsafe(method(language:))]
            pub(crate) fn language(tag: &mut Buffer);
            #[unsafe(method(prompt:epoch:output:cancel:confirm:placeholder:))]
            pub(crate) fn prompt(
                body: &Buffer,
                epoch: u64,
                output: Option<&mut Buffer>,
                cancel: &Buffer,
                confirm: &Buffer,
                placeholder: &Buffer,
            ) -> i32;
            #[unsafe(method(enable))]
            pub(crate) fn enable() -> i32;
            #[unsafe(method(notify:target:same:sound:))]
            pub(crate) fn notify(body: &Buffer, target: &Buffer, same: i32, sound: i32);
            #[unsafe(method(retireTargets))]
            pub(crate) fn retire_targets();
            #[unsafe(method(hasClick))]
            pub(crate) fn has_click() -> i32;
            #[unsafe(method(takeClick:))]
            pub(crate) fn take_click(out: &mut Buffer);
            #[unsafe(method(badge:))]
            pub(crate) fn badge(count: usize);
        );
    }
    pub(crate) fn buffer(text: &str) -> Option<Buffer> {
        let mut buf = [0; 4096];
        if text.len() >= buf.len() || text.contains('\0') {
            return None;
        }
        buf[..text.len()].copy_from_slice(text.as_bytes());
        Some(buf)
    }
}
#[cfg(target_os = "macos")]
pub(crate) use mac::{HexagonNative as Native, buffer};

#[cfg(target_os = "macos")]
pub fn bind_main(app: &tauri::AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let state = handle.state::<Desktop>();
        let identity = handle
            .get_webview_window("main")
            .filter(|window| workspace::valid_document_live(window, &state, state.page()))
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

pub fn wake_epoch() -> u64 {
    #[cfg(target_os = "macos")]
    {
        Native::wake_epoch()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

pub fn is_sleeping() -> bool {
    #[cfg(target_os = "macos")]
    {
        Native::is_sleeping() != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn secret_zeroize_epoch() -> u64 {
    #[cfg(target_os = "macos")]
    {
        Native::secret_zeroize_epoch()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

pub fn secret_zeroize_reason() -> Option<hex_protocol::SecretLeaseZeroizeReason> {
    #[cfg(target_os = "macos")]
    {
        match Native::secret_zeroize_reason() {
            1 => Some(hex_protocol::SecretLeaseZeroizeReason::Sleep),
            2 => Some(hex_protocol::SecretLeaseZeroizeReason::ScreenLocked),
            _ => None,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}
pub fn cancelled() -> ProtocolError {
    ProtocolError::new(ErrorCode::UserCancelled, text::current().cancelled())
}

pub(crate) fn focus_lost_cancelled() -> ProtocolError {
    focus_lost(text::current())
}

fn focus_lost(lang: text::Language) -> ProtocolError {
    ProtocolError::new(ErrorCode::UserCancelled, lang.focus_lost_cancelled())
}

// D74-3: Map AppKit prompt status without weakening anti-clickjacking checks.
// Focus loss (-2) never approves or issues a receipt, and reports UserCancelled
// instead of misreporting an untrusted daemon endpoint or proof (-1).
pub(crate) fn map_confirm_answer(answer: i32, lang: text::Language) -> Result<usize> {
    match answer {
        -2 => Err(focus_lost(lang)),
        0 => Err(ProtocolError::new(
            ErrorCode::UserCancelled,
            lang.cancelled(),
        )),
        1..=4096 => usize::try_from(answer).map_err(|_| denied()),
        _ => Err(denied()),
    }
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
    panel_held(view, page, body, secure, None).await
}

async fn panel_held(
    view: &WebviewWindow,
    page: u64,
    body: String,
    secure: bool,
    hold: Option<Hold>,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (view, page, body, secure, hold);
        Err(unavailable())
    }
    #[cfg(target_os = "macos")]
    {
        let _hold = hold;
        // D83-P0-2 (INV-D83-03) Step 1: fast (<1ms) main-thread precheck so Tao's
        // AppState::cleared() exits before [NSAlert runModal] starts.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let window = view.clone();
        view.run_on_main_thread(move || {
            let check = || {
                let state = window.state::<Desktop>();
                if !workspace::valid_document_live(&window, &state, page) {
                    return Err(denied());
                }
                let lang = text::current();
                if !window.is_focused().unwrap_or(false) {
                    return Err(focus_lost(lang));
                }
                let epoch = Native::focus();
                if epoch == 0 {
                    return Err(focus_lost(lang));
                }
                Ok((lang, epoch))
            };
            let _ = tx.send(check());
        })
        .map_err(|_| unavailable())?;
        let (lang, epoch) = rx.await.map_err(|_| unavailable())??;

        // Step 2: invoke Native::prompt from a blocking worker so native.m trampolines
        // via dispatch_async(dispatch_get_main_queue(), ...) outside Tao HANDLER.in_callback.
        let (answer, mut bytes) = tauri::async_runtime::spawn_blocking(move || {
            let body_buf = buffer(&body).ok_or_else(denied)?;
            let cancel_buf = buffer(lang.cancel()).ok_or_else(denied)?;
            let confirm_buf = buffer(lang.confirm()).ok_or_else(denied)?;
            let secret_buf = buffer(lang.secret()).ok_or_else(denied)?;
            let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(4096 + 16));
            let output = if secure {
                bytes.resize(4096, 0);
                Some(bytes.as_mut_slice().try_into().map_err(|_| denied())?)
            } else {
                None
            };
            let _serial = lock_modal();
            let _modal = enter_modal();
            let answer = Native::prompt(
                &body_buf,
                epoch,
                output,
                &cancel_buf,
                &confirm_buf,
                &secret_buf,
            );
            Ok::<_, ProtocolError>((answer, bytes))
        })
        .await
        .map_err(|_| unavailable())??;

        // Step 3: fast (<1ms) main-thread postcheck before accepting the answer.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let window = view.clone();
        view.run_on_main_thread(move || {
            let state = window.state::<Desktop>();
            let _ = tx.send(workspace::valid_document_live(&window, &state, page));
        })
        .map_err(|_| unavailable())?;
        if !rx.await.map_err(|_| unavailable())? {
            return Err(denied());
        }
        let len = map_confirm_answer(answer, lang)?;
        bytes.truncate(len);
        Ok(bytes)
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
#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum CliDriftStatus {
    NotInstalled,
    Current,
    StaleTarget,
    MissingBundledBinary,
}

#[derive(serde::Serialize)]
pub struct Cli {
    status: Status,
    drift_status: CliDriftStatus,
    bundled_path: Option<String>,
    installed_target: Option<String>,
    manual_command: Option<String>,
    ephemeral_bundle: Option<bool>,
    on_path: Option<bool>,
}

impl Cli {
    fn missing() -> Self {
        Self {
            status: Status::Unavailable,
            drift_status: CliDriftStatus::MissingBundledBinary,
            bundled_path: None,
            installed_target: None,
            manual_command: None,
            ephemeral_bundle: None,
            on_path: None,
        }
    }
}

#[cfg(target_os = "macos")]
fn posix_shell_quote_path(path: &std::path::Path) -> Option<String> {
    let value = path.to_str()?;
    if value.is_empty() || value.chars().any(|c|c.is_control() || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{206f}')) {return None}
    Some(format!("'{}'", value.replace('\'', "'\\''")))
}

#[cfg(target_os = "macos")]
fn inspect_cli(
    source: &std::path::Path,
    home: &std::path::Path,
    pin: Option<&str>,
    install: bool,
) -> Cli {
    use std::os::unix::fs::PermissionsExt;
    let check = || {
        if !source.ends_with("Contents/MacOS/hex")
            || source.ancestors().nth(3)?.extension()? != "app"
            || !source.is_absolute()
            || !home.is_absolute()
            || source.canonicalize().ok()? != source
        {
            return None;
        }
        let quoted = posix_shell_quote_path(source)?;
        let path = source.to_str()?;
        let flags = Native::cli(
            &buffer(path)?,
            &buffer(home.to_str()?)?,
            &buffer(pin?)?,
            i32::from(install),
        );
        // Low bits preserve the native install decision, even for a verified manual link.
        let status = match flags & 3 {
            1 => Status::Available,
            2 => Status::Installed,
            3 => Status::Blocked,
            _ => return None,
        };
        let link = flags & 4 != 0;
        let ephemeral = flags & 8 != 0 || path.contains("/AppTranslocation/");
        let action = if ephemeral {
            "install -m 0700"
        } else {
            "ln -sf"
        };
        let drift_status = match status {
            Status::Available => CliDriftStatus::NotInstalled,
            Status::Blocked if !link => CliDriftStatus::StaleTarget,
            _ => CliDriftStatus::Current,
        };
        let bin = home.join(".local/bin");
        let on_path = std::env::var_os("PATH").map(|paths| {
            for dir in std::env::split_paths(&paths) {
                if dir == bin {
                    return true;
                }
                if !dir.is_absolute()
                    || dir
                        .join("hex")
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                {
                    return false;
                }
            }
            false
        });
        Some(Cli {
            status,
            drift_status,
            bundled_path: Some(path.into()),
            installed_target: if link {
                Some(path.into())
            } else if status == Status::Installed {
                Some("~/.local/bin/hex".into())
            } else {
                None
            },
            manual_command: Some(format!(
                r#"mkdir -p "$HOME/.local/bin" && {action} {quoted} "$HOME/.local/bin/hex""#
            )),
            ephemeral_bundle: Some(ephemeral),
            on_path,
        })
    };
    check().unwrap_or_else(Cli::missing)
}

#[cfg(all(test, target_os = "macos"))]
fn cli(
    source: &std::path::Path,
    home: &std::path::Path,
    pin: Option<&str>,
    install: bool,
) -> Status {
    inspect_cli(source, home, pin, install).status
}

#[cfg(target_os = "macos")]
pub(crate) async fn cli_job<T: Send + 'static>(
    hold: Hold,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || {
        let _hold = hold;
        work()
    })
    .await
    .map_err(|_| unavailable())?
}

async fn inspect(view: &WebviewWindow, page: u64, install: bool, hold: Hold) -> Result<Cli> {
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
        let window = view.clone();
        cli_job(hold, move || {
            if !workspace::valid_document(&window, &window.state::<Desktop>(), page) {
                return Err(denied());
            }
            Ok(inspect_cli(
                &source,
                &home,
                option_env!("HEX_BUNDLED_CLI_SHA256"),
                install,
            ))
        })
        .await
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (view, page, install, hold);
        Ok(Cli::missing())
    }
}

pub async fn install(view: WebviewWindow, page: u64, write: bool, hold: Hold) -> Result<Cli> {
    let state = view.state::<Desktop>();
    if state.page() != page {
        return Err(denied());
    }
    let status = inspect(&view, page, false, hold.clone()).await?;
    if state.page() != page {
        return Err(denied());
    }
    if !write || status.status != Status::Available {
        return Ok(status);
    }
    let prompt = crate::permissions::selection(&state)?;
    panel_held(
        &view,
        page,
        text::current().install((&"~/.local/bin/hex",))?,
        false,
        Some(std::sync::Arc::new((hold.clone(), prompt.clone()))),
    )
    .await?;
    if !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    inspect(&view, page, true, std::sync::Arc::new((hold, prompt))).await
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    #[test]
    fn inv_v414_sec4_cli_drift() -> std::io::Result<()> {
        use std::{os::unix::ffi::OsStrExt, path::Path};
        for bad in [
            "", "x\n", "\r", "\0", "\x1b", "\u{061c}", "\u{202e}", "\u{2069}",
        ] {
            assert!(posix_shell_quote_path(Path::new(bad)).is_none());
        }
        assert!(posix_shell_quote_path(Path::new(std::ffi::OsStr::from_bytes(&[255]))).is_none());
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let src = home.join("It's $(cmd) `id` \"\\!.app/Contents/MacOS/hex");
        fs::create_dir_all(src.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
        fs::write(&src, b"abc")?;
        fs::set_permissions(&src, fs::Permissions::from_mode(0o700))?;
        let pin = Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let bad = inspect_cli(&src, &home, None, false);
        assert!(bad.manual_command.is_none() && bad.bundled_path.is_none());
        let ok = inspect_cli(&src, &home, pin, false);
        assert_eq!(ok.drift_status, CliDriftStatus::NotInstalled);
        assert!(ok.manual_command.is_some_and(|cmd| {
            cmd.starts_with("mkdir -p \"$HOME/.local/bin\" && ln -sf '") && cmd.contains("It'\\''s")
        }));
        let target = home.join(".local/bin/hex");
        fs::create_dir_all(home.join(".local/bin"))?;
        symlink(&src, &target)?;
        assert_eq!(
            inspect_cli(&src, &home, pin, false).drift_status,
            CliDriftStatus::Current
        );
        fs::remove_file(&target)?;
        symlink("/no-such-foreign-path", &target)?;
        let stale = inspect_cli(&src, &home, pin, false);
        assert_eq!(stale.drift_status, CliDriftStatus::StaleTarget);
        assert!(!serde_json::to_string(&stale)?.contains("foreign-path"));
        let moved = home.join("AppTranslocation/T.app/Contents/MacOS/hex");
        fs::create_dir_all(moved.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
        fs::rename(&src, &moved)?;
        assert!(
            inspect_cli(&moved, &home, pin, false)
                .manual_command
                .is_some_and(|cmd| cmd.contains("install -m 0700"))
        );
        Ok(())
    }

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
