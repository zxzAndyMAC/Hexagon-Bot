use super::*;
use events::{Gate, Hold};
use tauri::ipc::{InvokeResolver, IpcResponse};

#[cfg(test)]
mod tests;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

pub(crate) fn shell_report(
    state: &Desktop,
    body: &tauri::ipc::InvokeBody,
) -> Result<shell_env::Report> {
    let _: Empty = invoke_args(body)?;
    state.host.shell.report()
}
pub(crate) fn cancel_media(
    state: &Desktop,
    page: u64,
    body: &tauri::ipc::InvokeBody,
) -> Result<()> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Cancel {
        batch_id: String,
    }
    let Cancel { batch_id } = invoke_args(body)?;
    if state.page() != page || !approval::v7(&batch_id) {
        return Err(denied());
    }
    state.host.current()?.batches.cancel(page, &batch_id)
}

pub(crate) struct Pending {
    interactive: Gate,
    permissions: Gate,
    cli: Gate,
    connector: Gate,
    voice: Gate,
    pub(crate) guide: Gate,
    subscribe: Gate,
    unsubscribe: Gate,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            interactive: Gate::default(),
            permissions: Gate::default(),
            cli: Gate::default(),
            connector: Gate::default(),
            voice: Gate::new(4),
            guide: Gate::new(2),
            subscribe: Gate::new(streams::MAX_STREAMS),
            unsubscribe: Gate::new(streams::MAX_STREAMS),
        }
    }
}

impl Desktop {
    #[cfg(test)]
    pub(crate) async fn request(&self, lane: Lane, frame: ClientFrame) -> Result<ServerFrame> {
        self.request_on(Instant::now(), self.page(), lane, frame)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn request_on(
        &self,
        started: Instant,
        page: u64,
        lane: Lane,
        frame: ClientFrame,
    ) -> Result<ServerFrame> {
        let _hold = self.rpc_permit(started, lane, &frame)?;
        self.admitted_request(started, page, lane, frame).await
    }

    pub(crate) fn rpc_permit(
        &self,
        started: Instant,
        lane: Lane,
        frame: &ClientFrame,
    ) -> Result<Hold> {
        if let ClientFrame::Command { command, .. } = frame {
            bridge::renderer_command(command)?;
        }
        lane.validate(frame)?;
        if bridge::probe_deadline(frame, started).is_some_and(|end| Instant::now() >= end) {
            return Err(unavailable());
        }
        // Enrollment takes its own command permit only after checking the grant.
        if matches!(
            frame,
            ClientFrame::Command {
                command: CommandRequest::CompleteConnectorAuth { .. },
                ..
            }
        ) {
            return self.pending.connector.enter();
        }
        self.permit(frame)
    }
}

// Reserve before Tauri spawns. The task and its actual callback may finish in either order.
pub(crate) fn schedule<F: Future + 'static>(
    admission: Result<Hold>,
    build: impl FnOnce(Hold) -> F,
) -> Result<impl Future<Output = F::Output> + 'static> {
    let hold = admission?;
    let task = build(hold.clone());
    Ok(async move {
        let _hold = hold;
        task.await
    })
}

pub(crate) fn respond<T: IpcResponse, F: Future<Output = Result<T>> + Send + 'static>(
    resolver: InvokeResolver<tauri::Wry>,
    admission: Result<Hold>,
    build: impl FnOnce(Hold) -> F,
) {
    match schedule(admission, build) {
        Ok(task) => resolver.respond_async(async move { task.await.map_err(Into::into) }),
        Err(error) => resolver.reject(error),
    }
}

#[derive(serde::Serialize)]
struct RestartDaemonResult {
    restarted: bool,
    daemon_pid: u32,
    daemon_instance_epoch: SafeU64,
}

async fn restart_daemon(view: tauri::WebviewWindow, page: u64) -> Result<RestartDaemonResult> {
    let state = view.state::<Desktop>();
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    if let Ok(peer) = state.host.current()
        && let Ok(hex_protocol::QueryResponse::SessionList { sessions }) = bridge::query(
            &peer,
            hex_protocol::QueryRequest::ListSessions {
                search: None,
                limit: None,
                include_archived: false,
            },
        )
        .await
    {
        let active_count = sessions.iter().filter(|s| s.is_running).count();
        if active_count > 0 {
            let body = format!(
                "Restart Hexagon daemon now?\n{active_count} active turn(s) will be saved as ResumeCheckpoint before restarting."
            );
            native::confirm(&view, page, body).await?;
        }
    }
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    state.clear_prepared_upgrade();
    let peer = state.host.restart().await?;
    Ok(RestartDaemonResult {
        restarted: true,
        daemon_pid: peer.pid,
        daemon_instance_epoch: peer.epoch,
    })
}

fn empty(body: &tauri::ipc::InvokeBody) -> Result<()> {
    invoke_args::<Empty>(body).map(|_| ())
}

pub(crate) const MAX_EXPORT_ARTIFACT_BYTES: usize = 10 * 1024 * 1024;
const MAX_EXPORT_BASE64_BYTES: usize = 14 * 1024 * 1024;
const MAX_EXTERNAL_HTTPS_URL_BYTES: usize = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArtifactExportKind {
    Html,
    Svg,
    Png,
    Md,
    Csv,
    Json,
}

impl ArtifactExportKind {
    const fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Md => "md",
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Svg => "SVG",
            Self::Png => "PNG Image",
            Self::Md => "Markdown",
            Self::Csv => "CSV",
            Self::Json => "JSON",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArtifactExportEncoding {
    #[default]
    Utf8,
    Base64,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExportArtifactArgs {
    pub kind: ArtifactExportKind,
    #[serde(alias = "filename_suggested")]
    pub filename_suggested: String,
    pub content: String,
    #[serde(default)]
    pub encoding: ArtifactExportEncoding,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ExportArtifactResult {
    pub saved: bool,
    pub byte_len: SafeU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
}

pub(crate) fn safe_export_file_name(dest: &std::path::Path) -> Option<String> {
    dest.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\'))
        .map(ToOwned::to_owned)
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OpenExternalHttpsArgs {
    pub href: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReadLocalPreviewFileArgs {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub path: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageArtifactPreviewArgs {
    pub html: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RevokeArtifactPreviewArgs {
    pub token: String,
}

pub(crate) fn decode_base64_strict(input: &str) -> Result<Vec<u8>> {
    if input.is_empty() || input.len() > MAX_EXPORT_BASE64_BYTES || !input.len().is_multiple_of(4) {
        return Err(invalid());
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == bytes.len();
        let a = val(chunk[0]).ok_or_else(invalid)?;
        let b = val(chunk[1]).ok_or_else(invalid)?;
        match (chunk[2], chunk[3]) {
            (b'=', b'=') if is_last => {
                if (b & 0x0f) != 0 {
                    return Err(invalid());
                }
                out.push((a << 2) | (b >> 4));
            }
            (c_raw, b'=') if is_last => {
                let c = val(c_raw).ok_or_else(invalid)?;
                if (c & 0x03) != 0 {
                    return Err(invalid());
                }
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
            }
            (c_raw, d_raw) => {
                let c = val(c_raw).ok_or_else(invalid)?;
                let d = val(d_raw).ok_or_else(invalid)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
        if out.len() > MAX_EXPORT_ARTIFACT_BYTES {
            return Err(invalid());
        }
    }
    Ok(out)
}

pub(crate) fn sanitize_export_filename(suggested: &str, kind: ArtifactExportKind) -> String {
    let ext = kind.extension();
    let raw_base = suggested.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if raw_base.starts_with('.') && !files::safe(raw_base) {
        return format!("artifact.{ext}");
    }
    let cleaned: String = raw_base
        .trim_start_matches('.')
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '\0'))
        .take(120)
        .collect();
    if cleaned.is_empty() || !files::safe(&cleaned) {
        return format!("artifact.{ext}");
    }
    let candidate = if cleaned
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext))
    {
        cleaned
    } else {
        format!("{cleaned}.{ext}")
    };
    if files::safe(&candidate) {
        candidate
    } else {
        format!("artifact.{ext}")
    }
}

pub(crate) fn prepare_export_payload(args: &ExportArtifactArgs) -> Result<(String, Vec<u8>)> {
    let bytes = match (args.kind, args.encoding) {
        (ArtifactExportKind::Png, ArtifactExportEncoding::Utf8) => return Err(invalid()),
        (_, ArtifactExportEncoding::Utf8) => {
            if args.content.is_empty() || args.content.len() > MAX_EXPORT_ARTIFACT_BYTES {
                return Err(invalid());
            }
            args.content.as_bytes().to_vec()
        }
        (_, ArtifactExportEncoding::Base64) => decode_base64_strict(&args.content)?,
    };
    if bytes.is_empty() || bytes.len() > MAX_EXPORT_ARTIFACT_BYTES {
        return Err(invalid());
    }
    if args.kind == ArtifactExportKind::Png
        && !bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10])
    {
        return Err(invalid());
    }
    Ok((
        sanitize_export_filename(&args.filename_suggested, args.kind),
        bytes,
    ))
}

pub(crate) fn write_artifact_atomic_0600(dest: &std::path::Path, bytes: &[u8]) -> Result<SafeU64> {
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::unix::fs::OpenOptionsExt,
    };
    if !dest.is_absolute() || bytes.is_empty() || bytes.len() > MAX_EXPORT_ARTIFACT_BYTES {
        return Err(denied());
    }
    let Some(parent) = dest.parent() else {
        return Err(denied());
    };
    let parent_meta = fs::symlink_metadata(parent).map_err(|_| denied())?;
    if !parent_meta.is_dir() || parent_meta.file_type().is_symlink() {
        return Err(denied());
    }
    if let Ok(existing) = fs::symlink_metadata(dest)
        && (existing.file_type().is_symlink() || existing.is_dir())
    {
        return Err(denied());
    }
    let tmp_name = format!(".hex-artifact-{}.tmp", uuid::Uuid::now_v7());
    let tmp_path = parent.join(&tmp_name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(&tmp_path)
        .map_err(|_| denied())?;
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(unavailable());
    }
    drop(file);
    if fs::rename(&tmp_path, dest).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(unavailable());
    }
    SafeU64::new(bytes.len() as u64).map_err(|_| invalid())
}

#[cfg(target_os = "macos")]
async fn save_artifact_panel(
    view: &tauri::WebviewWindow,
    page: u64,
    file_name: String,
    kind: ArtifactExportKind,
) -> Result<Option<std::path::PathBuf>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let parent = view.clone();
    view.run_on_main_thread(move || {
        let state = parent.state::<Desktop>();
        if workspace::valid_document_live(&parent, &state, page) {
            let panel = rfd::AsyncFileDialog::new()
                .set_parent(&parent)
                .set_file_name(&file_name)
                .add_filter(kind.label(), &[kind.extension()])
                .save_file();
            drop(tauri::async_runtime::spawn(async move {
                let _ = tx.send(panel.await.map(|f| f.path().to_owned()));
            }));
        }
    })
    .map_err(|_| unavailable())?;
    rx.await.map_err(|_| unavailable())
}

#[cfg(not(target_os = "macos"))]
async fn save_artifact_panel(
    _: &tauri::WebviewWindow,
    _: u64,
    _: String,
    _: ArtifactExportKind,
) -> Result<Option<std::path::PathBuf>> {
    Err(ProtocolError::new(
        ErrorCode::Unsupported,
        "Native save dialog unavailable",
    ))
}

async fn export_artifact(
    view: tauri::WebviewWindow,
    page: u64,
    args: ExportArtifactArgs,
) -> Result<ExportArtifactResult> {
    let (safe_name, bytes) = prepare_export_payload(&args)?;
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    let Some(dest) = save_artifact_panel(&view, page, safe_name, args.kind).await? else {
        return Ok(ExportArtifactResult {
            saved: false,
            byte_len: SafeU64::ZERO,
            file_name: None,
        });
    };
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let file_name = safe_export_file_name(&dest);
    let byte_len = files::blocking(move || write_artifact_atomic_0600(&dest, &bytes)).await??;
    Ok(ExportArtifactResult {
        saved: true,
        byte_len,
        file_name,
    })
}

pub(crate) fn validate_external_https_url(raw: &str) -> Result<tauri::Url> {
    if raw.is_empty()
        || raw.len() > MAX_EXTERNAL_HTTPS_URL_BYTES
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(denied());
    }
    let url = tauri::Url::parse(raw).map_err(|_| denied())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || !url
            .host_str()
            .is_some_and(|h| !h.is_empty() && !h.ends_with('.'))
    {
        return Err(denied());
    }
    Ok(url)
}

async fn open_external_https(
    view: tauri::WebviewWindow,
    page: u64,
    args: OpenExternalHttpsArgs,
) -> Result<()> {
    let url = validate_external_https_url(&args.href)?;
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    #[cfg(target_os = "macos")]
    {
        let target = url.to_string();
        let ok = files::blocking(move || {
            std::process::Command::new("/usr/bin/open")
                .arg("--")
                .arg(&target)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
        .await?;
        ok.then_some(()).ok_or_else(unavailable)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        Err(ProtocolError::new(
            ErrorCode::Unsupported,
            "External HTTPS open is supported on macOS only",
        ))
    }
}

async fn read_local_preview_file(
    view: tauri::WebviewWindow,
    page: u64,
    args: ReadLocalPreviewFileArgs,
) -> Result<local_preview::LocalPreviewFile> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let file = local_preview::preview(&state, args).await?;
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    Ok(file)
}

fn stage_artifact_preview(
    view: &tauri::WebviewWindow,
    page: u64,
    args: StageArtifactPreviewArgs,
) -> Result<artifact_preview::StagedArtifactPreview> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(view, &state, page) {
        return Err(denied());
    }
    state.artifact_previews.stage(args.html)
}

fn revoke_artifact_preview(
    view: &tauri::WebviewWindow,
    page: u64,
    args: RevokeArtifactPreviewArgs,
) -> Result<()> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(view, &state, page) {
        return Err(denied());
    }
    state.artifact_previews.revoke(&args.token);
    Ok(())
}

const MAX_GUIDE_ID_BYTES: usize = 128;
const MAX_GUIDE_CHUNK_BYTES: usize = 4_096;
const MAX_GUIDE_URLS_PER_FRAME: usize = 8;

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GuideLoginStartArgs {
    #[serde(alias = "backend_id")]
    pub backend_id: hex_protocol::BackendId,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct GuideLoginStarted {
    pub session_id: String,
    pub backend_id: hex_protocol::BackendId,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GuideLoginWriteArgs {
    #[serde(alias = "session_id")]
    pub session_id: String,
    pub input: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GuideLoginCloseArgs {
    #[serde(alias = "session_id")]
    pub session_id: String,
}

pub(crate) fn probe_backends_frame() -> ClientFrame {
    ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command: CommandRequest::ProbeAllBackends {
            include_login_shell_path: true,
        },
    }
}

pub(crate) fn validate_guide_id(raw: &str) -> Result<()> {
    (v3::id(raw) && raw.len() <= MAX_GUIDE_ID_BYTES)
        .then_some(())
        .ok_or_else(invalid)
}

pub(crate) fn strip_ansi_and_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.next() {
                Some('[') => {
                    let _ = chars.by_ref().find(|c| ('@'..='~').contains(c));
                }
                Some(kind @ (']' | 'P' | 'X' | '^' | '_')) => {
                    while let Some(c) = chars.next() {
                        if (kind == ']' && c == '\x07')
                            || (c == '\x1b' && chars.next_if_eq(&'\\').is_some())
                        {
                            break;
                        }
                    }
                }
                Some(next) if (' '..='/').contains(&next) => {
                    let _ = chars.by_ref().find(|c| ('0'..='~').contains(c));
                }
                _ => {}
            }
            continue;
        }
        if ch == '\r' {
            if chars.next_if_eq(&'\n').is_some() {
                out.push('\n');
            }
        } else if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn extract_https_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for token in text.split_whitespace() {
        let candidate = token
            .trim_start_matches(['(', '[', '<', '{', '"', '\'', '`'])
            .trim_end_matches([')', ']', '>', '}', '"', '\'', '`', '.', ',', ';', '!', '?']);
        if let Ok(parsed) = validate_external_https_url(candidate) {
            let normalized = parsed.to_string();
            if !urls.contains(&normalized) {
                urls.push(normalized);
                if urls.len() >= MAX_GUIDE_URLS_PER_FRAME {
                    break;
                }
            }
        }
    }
    urls
}

pub(crate) fn sanitize_guide_buffer(
    pending: &mut zeroize::Zeroizing<Vec<u8>>,
    force: bool,
) -> Vec<(String, Vec<String>)> {
    let split = match std::str::from_utf8(pending) {
        Err(e) if !force && e.error_len().is_none() => e.valid_up_to(),
        _ => pending.len(),
    };
    if split == 0 {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&pending[..split]).into_owned();
    let tail = pending[split..].to_vec();
    pending.fill(0);
    pending.clear();
    pending.extend_from_slice(&tail);
    let cleaned = strip_ansi_and_controls(&raw);
    let mut out = Vec::new();
    let mut rest = cleaned.as_str();
    while !rest.is_empty() {
        let mut end = MAX_GUIDE_CHUNK_BYTES.min(rest.len());
        while end > 0 && !rest.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 {
            break;
        }
        let part = &rest[..end];
        out.push((part.to_owned(), extract_https_urls(part)));
        rest = &rest[end..];
    }
    out
}

fn emit_guide_event(window: &tauri::WebviewWindow, page: u64, event: events::GuideEvent) {
    let state = window.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(window, &state, page) {
        return;
    }
    match event {
        events::GuideEvent::Output(payload) => {
            if let Ok(audience) = state.listeners.audience(page, events::BACKEND_LOGIN_OUTPUT) {
                let _ = state.listeners.emit(window, page, &audience, &payload);
            }
        }
        events::GuideEvent::Exit(payload) => {
            if let Ok(audience) = state.listeners.audience(page, events::BACKEND_LOGIN_EXIT) {
                let _ = state.listeners.emit(window, page, &audience, &payload);
            }
        }
    }
}

async fn backend_login_start(
    view: tauri::WebviewWindow,
    page: u64,
    args: GuideLoginStartArgs,
) -> Result<GuideLoginStarted> {
    validate_guide_id(args.backend_id.as_str())?;
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let peer = state.host.bound().await?;
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let sink_window = view.clone();
    let sink: events::GuideSink =
        Arc::new(move |event| emit_guide_event(&sink_window, page, event));
    state
        .guide
        .start_with_peer(page, args.backend_id, peer, sink)
        .await
}

fn backend_login_write(
    view: &tauri::WebviewWindow,
    page: u64,
    args: GuideLoginWriteArgs,
) -> Result<()> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(view, &state, page) {
        return Err(denied());
    }
    state
        .guide
        .write_session(page, &args.session_id, args.input)
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SpeechEnrollArgs {
    pub provider: hex_protocol::SpeechCredentialProvider,
    #[serde(alias = "challenge_id")]
    pub challenge_id: hex_protocol::SpeechChallengeId,
}

async fn speech_enroll_credential(
    view: tauri::WebviewWindow,
    page: u64,
    epoch: u64,
    args: SpeechEnrollArgs,
) -> Result<enrollment::SpeechEnrollResult> {
    if !v3::id(args.challenge_id.as_str()) || args.challenge_id.as_str().len() > 128 {
        return Err(invalid());
    }
    let state = view.state::<Desktop>();
    // D78-P0-1 (INV-D78-07) / D80 (INV-D80-06): Enforce document/page/peer
    // integrity fail-closed (Unauthorized) first, then separate focus epoch
    // drift as UserCancelled without ever sending bytes to the daemon.
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    if native::epoch() != epoch {
        return Err(native::focus_lost_cancelled());
    }
    let peer = state.host.current()?;
    enrollment::enroll_speech(
        &state,
        peer.as_ref(),
        page,
        args.provider,
        args.challenge_id,
        || {
            if state.page() != page
                || !peer.live()
                || !workspace::valid_document(&view, &state, page)
            {
                return Err(denied());
            }
            if native::epoch() != epoch {
                return Err(native::focus_lost_cancelled());
            }
            Ok(())
        },
        |body| native::panel(&view, page, body, true),
    )
    .await
}

fn backend_login_close(
    view: &tauri::WebviewWindow,
    page: u64,
    args: GuideLoginCloseArgs,
) -> Result<()> {
    let state = view.state::<Desktop>();
    if state.page() != page || !workspace::valid_document(view, &state, page) {
        return Err(denied());
    }
    state.guide.close_session(page, &args.session_id)
}

pub fn handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool {
    let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool =
        tauri::generate_handler![protocol_version];
    move |invoke| {
        let started = Instant::now();
        let view = invoke.message.webview_ref();
        let Some(state) = view.try_state::<Desktop>() else {
            invoke.resolver.reject(unavailable());
            return true;
        };
        let page = state.page();
        if !trust::trusted(view) {
            invoke.resolver.reject(denied());
            return true;
        }
        let Some(window) = view.get_webview_window("main") else {
            invoke.resolver.reject(denied());
            return true;
        };
        if view.label() == "main" {
            native::text::sync_locale(
                invoke
                    .message
                    .headers()
                    .get("X-Hexagon-Locale")
                    .and_then(|h| h.to_str().ok()),
            );
        }
        let epoch = native::epoch();
        let body = invoke.message.payload();
        let name = invoke.message.command();
        let interactive = &state.pending.interactive;
        match name {
            "hex_cancel_media_batch" => invoke
                .resolver
                .respond(cancel_media(&state, page, body).map_err(Into::into)),
            "hex_shell_path_status" => invoke
                .resolver
                .respond(shell_report(&state, body).map_err(Into::into)),
            "hex_events_ready" => invoke.resolver.respond(
                empty(body)
                    .and_then(|()| state.listeners.ready(page, state.page()))
                    .map_err(Into::into),
            ),
            "hex_notification_context" => {
                let result = invoke_args(body).and_then(|ctx| {
                    if state.page() != page {
                        return Err(denied());
                    }
                    state.notifications.set_context(page, ctx)
                });
                invoke.resolver.respond(result.map_err(Into::into));
            }
            "pick_composer_attachments" | "pick_avatar_image" | "paste_composer_image" => {
                let peer = state.host.current();
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    let session = if invoke.message.command() == "pick_avatar_image" {
                        empty(invoke.message.payload())?;
                        None
                    } else {
                        Some(invoke_args(invoke.message.payload())?)
                    };
                    media::batch::pick(
                        window,
                        page,
                        peer?,
                        session,
                        invoke.message.command() == "paste_composer_image",
                        epoch,
                    )
                    .await
                })
            }
            "reveal_in_finder" | "open_with" | "open_in_editor" | "open_in_terminal" => {
                let mode = match name {
                    "reveal_in_finder" => files::OpenMode::Reveal,
                    "open_with" => files::OpenMode::OpenFile,
                    "open_in_editor" => files::OpenMode::OpenEditor,
                    _ => files::OpenMode::OpenTerminal,
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    files::open_target(window, page, invoke_args(invoke.message.payload())?, mode)
                        .await
                })
            }
            "trash_workspace_entry" => {
                let target: files::Target = match invoke_args(body) {
                    Ok(t) => t,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    files::trash_target(window, page, target).await
                })
            }
            "commit_dropped_import" => {
                let args: media::picker::CommitDroppedImportArgs = match invoke_args(body) {
                    Ok(a) => a,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    media::picker::commit_dropped_import(window, page, args).await
                })
            }
            "hex_restart_daemon" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(denied());
                    return true;
                }
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    restart_daemon(window, page).await
                })
            }
            "hex_apply_app_update_restart" => {
                let req: upgrade_launcher::ApplyUpgradeRequest = match invoke_args(body) {
                    Ok(req) => req,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    let state = window.state::<Desktop>();
                    if state.page() != page || !workspace::valid_document(&window, &state, page) {
                        return Err(denied());
                    }
                    upgrade_launcher::apply_restart(window.app_handle().clone(), &state, page, req)
                        .await
                })
            }
            "hex_voice_start_capture" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(invalid());
                    return true;
                }
                respond(
                    invoke.resolver,
                    state.pending.voice.enter(),
                    |_| async move { voice::start_capture(window, page).await },
                )
            }
            "hex_voice_stop_and_transcribe" => {
                let args: voice::StopAndTranscribeArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(
                    invoke.resolver,
                    state.pending.voice.enter(),
                    |_| async move { voice::stop_and_transcribe(window, page, args).await },
                )
            }
            "hex_voice_cancel_capture" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(invalid());
                    return true;
                }
                respond(
                    invoke.resolver,
                    state.pending.voice.enter(),
                    |_| async move { voice::cancel_capture(window, page).await },
                )
            }
            "hex_voice_start_interview_capture" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(invalid());
                    return true;
                }
                respond(
                    invoke.resolver,
                    state.pending.voice.enter(),
                    |_| async move { voice::start_interview_capture(window, page).await },
                )
            }
            "hex_voice_barge_in_interrupt" => {
                let args: voice::BargeInInterruptArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(
                    invoke.resolver,
                    state.pending.voice.enter(),
                    |_| async move { voice::barge_in_interrupt(window, page, args).await },
                )
            }
            "hex_speech_enroll_credential" => {
                let args: SpeechEnrollArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    speech_enroll_credential(window, page, epoch, args).await
                })
            }
            "hex_export_artifact" => {
                let args: ExportArtifactArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    export_artifact(window, page, args).await
                })
            }
            "hex_open_external_https" => {
                let args: OpenExternalHttpsArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    open_external_https(window, page, args).await
                })
            }
            "hex_mcp_oauth_start" => {
                let args: oauth_callback::OAuthStartArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    oauth_callback::start_mcp_oauth(window, page, args).await
                })
            }
            "hex_read_local_preview_file" => {
                let args: ReadLocalPreviewFileArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    read_local_preview_file(window, page, args).await
                })
            }
            "hex_stage_artifact_preview" => {
                let result =
                    invoke_args(body).and_then(|args| stage_artifact_preview(&window, page, args));
                invoke.resolver.respond(result.map_err(Into::into));
            }
            "hex_revoke_artifact_preview" => {
                let result =
                    invoke_args(body).and_then(|args| revoke_artifact_preview(&window, page, args));
                invoke.resolver.respond(result.map_err(Into::into));
            }
            "hex_backend_login_start" => {
                let args: GuideLoginStartArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(
                    invoke.resolver,
                    state.pending.guide.enter(),
                    |_| async move { backend_login_start(window, page, args).await },
                )
            }
            "hex_backend_login_write" => {
                let args: GuideLoginWriteArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(
                    invoke.resolver,
                    state.pending.guide.enter(),
                    |_| async move { backend_login_write(&window, page, args) },
                )
            }
            "hex_backend_login_close" => {
                let args: GuideLoginCloseArgs = match invoke_args(body) {
                    Ok(args) => args,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(
                    invoke.resolver,
                    state.pending.guide.enter(),
                    |_| async move { backend_login_close(&window, page, args) },
                )
            }
            "hex_read_third_party_notices" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(denied());
                    return true;
                }
                respond(
                    invoke.resolver,
                    events::acquire(&state.queries),
                    |_| async move {
                        let state = window.state::<Desktop>();
                        if state.page() != page || !workspace::valid_document(&window, &state, page)
                        {
                            return Err(denied());
                        }
                        notices::load().await
                    },
                )
            }
            "hex_system_permissions_status" => respond(
                invoke.resolver,
                empty(body).and_then(|()| state.pending.permissions.enter()),
                |_| permissions::status(window, page),
            ),
            "hex_request_system_permission" | "hex_open_system_permission_settings" => {
                if name == "hex_request_system_permission" {
                    respond(invoke.resolver, interactive.enter(), |_| async move {
                        permissions::request(
                            window,
                            page,
                            epoch,
                            invoke_args(invoke.message.payload())?,
                        )
                        .await
                    })
                } else {
                    respond(invoke.resolver, interactive.enter(), |_| async move {
                        permissions::settings(
                            window,
                            page,
                            epoch,
                            invoke_args(invoke.message.payload())?,
                        )
                        .await
                    })
                }
            }
            "hex_query" | "hex_command" => {
                let query = name == "hex_query";
                let frame = if query {
                    invoke_args::<QueryArgs>(body).map(|args| args.frame)
                } else {
                    approval::native_frame(body)
                };
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                let lane = if query { Lane::Query } else { Lane::Command };
                respond(
                    invoke.resolver,
                    state.rpc_permit(started, lane, &frame),
                    |_| async move {
                        let state = window.state::<Desktop>();
                        if query {
                            hex_query(window.app_handle(), &state, started, page, frame).await
                        } else {
                            state.admitted_request(started, page, lane, frame).await
                        }
                    },
                )
            }
            "hex_native_command" | "hex_confirm_backend_update" => {
                let peer = state.host.current();
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    let intent =
                        approval::intent(invoke.message.command(), invoke.message.payload())?;
                    approval::run(window, page, epoch, peer?, intent, started).await
                })
            }
            "hex_cli_status"
            | "hex_install_cli"
            | "hex_enable_notifications"
            | "pick_and_bind_workspace" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(denied());
                    return true;
                }
                match name {
                    "hex_enable_notifications" => {
                        respond(invoke.resolver, interactive.enter(), |_| async move {
                            let state = window.state::<Desktop>();
                            state
                                .notifications
                                .enable(
                                    window.clone(),
                                    page,
                                    epoch,
                                    permissions::selection(&state)?,
                                )
                                .await
                        })
                    }
                    "pick_and_bind_workspace" => {
                        respond(invoke.resolver, interactive.enter(), |_| {
                            workspace::pick_and_bind_workspace(window, page)
                        })
                    }
                    _ => respond(invoke.resolver, state.pending.cli.enter(), |hold| {
                        native::install(window, page, name == "hex_install_cli", hold)
                    }),
                }
            }
            "hex_connection_status" => respond(
                invoke.resolver,
                events::acquire(&state.queries),
                |_| async move { hex_connection_status(&window.state::<Desktop>()).await },
            ),
            "hex_stream_subscribe" => respond(
                invoke.resolver,
                state.pending.subscribe.enter(),
                |_| async move {
                    let args = invoke_args(invoke.message.payload())?;
                    hex_stream_subscribe(window.app_handle().clone(), page, args).await
                },
            ),
            "hex_stream_unsubscribe" => respond(
                invoke.resolver,
                state.pending.unsubscribe.enter(),
                |_| async move {
                    let args: UnsubscribeArgs = invoke_args(invoke.message.payload())?;
                    window
                        .state::<Desktop>()
                        .streams
                        .unsubscribe_on(page, args.subscription_id)
                        .await
                },
            ),
            _ => return handler(invoke),
        }
        true
    }
}
