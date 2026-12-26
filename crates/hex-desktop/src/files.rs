//! Local resolution proofs never enter a renderer type.
use crate::{Desktop, Result, busy, denied, native, pair, unavailable, wire::Peer, workspace};
use hex_protocol::{SessionId, WorkspaceScopeId};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use tauri::{Manager, WebviewWindow};

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};
    extern_class!(
        // SAFETY: files.m implements the NSObject class without Rust ivars.
        #[unsafe(super(NSObject))]
        pub(super) struct HexagonFiles;
    );
    impl HexagonFiles {
        extern_methods!(
            // SAFETY: synchronous, fixed byte arrays matching files.m.
            #[unsafe(method(snapshot:output:))]
            pub(super) fn snapshot(root: &[u8; 4096], out: &mut [u8; 32768]) -> i32;
            #[unsafe(method(prepare:device:inode:directory:application:fileURL:appURL:))]
            pub(super) fn prepare(
                path: &[u8; 4096],
                dev: u64,
                ino: u64,
                dir: i32,
                application: Option<&[u8; 4096]>,
                file_url: &mut [u8; 4096],
                app_url: &mut [u8; 4096],
            ) -> i32;
            #[unsafe(method(show:application:))]
            pub(super) fn show(file_url: &[u8; 4096], app_url: Option<&[u8; 4096]>) -> i32;
            #[unsafe(method(trash:device:inode:parentDevice:parentInode:directory:symlink:))]
            pub(super) fn trash(
                path: &[u8; 4096],
                dev: u64,
                ino: u64,
                parent_dev: u64,
                parent_ino: u64,
                dir: i32,
                sym: i32,
            ) -> i32;
        );
    }
}

// Keep the permit in the worker even if an invoke is cancelled or times out.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    use std::sync::{Arc, OnceLock};
    static LIMIT: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    let slot = LIMIT
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2)))
        .clone()
        .try_acquire_owned()
        .map_err(|_| busy())?;
    let job = tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        work()
    });
    tokio::time::timeout(crate::wire::LIMIT, job)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())
}

pub fn safe(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 {
        return false;
    }
    let s = name.to_lowercase();
    let blocked_exact = matches!(
        s.as_str(),
        "." | ".."
            | ".git"
            | ".hg"
            | ".svn"
            | ".hexagon"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".docker"
            | ".azure"
            | ".gcloud"
            | ".1password"
            | ".env"
            | ".npmrc"
            | ".netrc"
            | ".pypirc"
            | ".yarnrc"
            | ".yarnrc.yml"
            | ".git-credentials"
            | ".pgpass"
            | ".my.cnf"
            | "credentials.json"
            | "service-account.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "secrets.json"
            | "master.key"
            | "credentials.yml.enc"
            | "terraform.tfstate"
            | "terraform.tfstate.backup"
            | ".ds_store"
            | "thumbs.db"
            | "node_modules"
            | "target"
            | "__pycache__"
    );
    let blocked_prefix = [
        ".env",
        ".hex-write-",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "id_dsa",
    ]
    .iter()
    .any(|p| s.starts_with(p));
    let blocked_suffix = [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".kdbx",
        ".ovpn",
        ".ppk",
        ".age",
        ".gpg",
        ".asc",
    ]
    .iter()
    .any(|ext| s.ends_with(ext));
    !blocked_exact
        && !blocked_prefix
        && !blocked_suffix
        && !s.contains([':', '\u{feff}'])
        && !s.chars().any(|c| {
            matches!(
                c,
                '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        })
        && workspace::public_text(name)
}

pub fn open(path: &Path, directory: bool) -> Result<File> {
    use nix::libc::*;
    if !path.is_absolute() {
        return Err(denied());
    }
    #[cfg(target_os = "macos")]
    let guard = O_NOFOLLOW_ANY;
    #[cfg(not(target_os = "macos"))]
    let guard = O_NOFOLLOW;
    let file = File::options()
        .read(true)
        .custom_flags(guard | O_CLOEXEC | O_NONBLOCK)
        .open(path)
        .map_err(|_| denied())?;
    let m = file.metadata().map_err(|_| denied())?;
    if !(if directory {
        m.is_dir()
    } else {
        m.is_file() && m.nlink() == 1
    }) {
        return Err(denied());
    }
    Ok(file)
}

const MAX_SNAPSHOT_BYTES: usize = 32_768;
const MAX_SNAPSHOT_HEXIGNORE_BYTES: usize = 4 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FolderSnapshotInput {
    entries: Vec<Entry>,
    folder_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hexignore_utf8: Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    kind: Kind,
}
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    File,
    Directory,
}

fn read_root_hexignore(root: &Path) -> Result<Option<String>> {
    use nix::libc::*;
    use std::io::Read;
    if !root.is_absolute() {
        return Err(denied());
    }
    #[cfg(target_os = "macos")]
    let guard = O_NOFOLLOW_ANY;
    #[cfg(not(target_os = "macos"))]
    let guard = O_NOFOLLOW;
    let file = match File::options()
        .read(true)
        .custom_flags(guard | O_CLOEXEC | O_NONBLOCK)
        .open(root.join(".hexignore"))
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(denied()),
    };
    let meta = file.metadata().map_err(|_| denied())?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_SNAPSHOT_HEXIGNORE_BYTES as u64 {
        return Err(denied());
    }
    let mut buf = Vec::new();
    file.take((MAX_SNAPSHOT_HEXIGNORE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| denied())?;
    if buf.len() > MAX_SNAPSHOT_HEXIGNORE_BYTES {
        return Err(denied());
    }
    let text = String::from_utf8(buf).map_err(|_| denied())?;
    if text.contains('\0') {
        return Err(denied());
    }
    Ok(Some(text))
}

#[cfg(test)]
fn encode(data: &[u8]) -> Result<Vec<u8>> {
    encode_with_hexignore(data, None)
}

fn encode_with_hexignore(data: &[u8], hexignore_utf8: Option<String>) -> Result<Vec<u8>> {
    let mut input: FolderSnapshotInput = serde_json::from_slice(data).map_err(|_| denied())?;
    if let Some(text) = hexignore_utf8 {
        if text.len() > MAX_SNAPSHOT_HEXIGNORE_BYTES || text.contains('\0') {
            return Err(denied());
        }
        input.hexignore_utf8 = Some(text);
    } else if input
        .hexignore_utf8
        .as_deref()
        .is_some_and(|text| text.len() > MAX_SNAPSHOT_HEXIGNORE_BYTES || text.contains('\0'))
    {
        return Err(denied());
    }
    let mut names = std::collections::HashMap::new();
    let mut files = 0;
    for e in &input.entries {
        if e.kind == Kind::File {
            files += 1;
        }
        if e.path.len() > 1024
            || e.path.split('/').count() > 6
            || !e.path.split('/').all(safe)
            || e.path
                .rsplit_once('/')
                .is_some_and(|(p, _)| names.get(p) != Some(&true))
            || names
                .insert(e.path.as_str(), e.kind == Kind::Directory)
                .is_some()
        {
            return Err(denied());
        }
    }
    if files > 500 || names.len() > 512 {
        return Err(denied());
    }
    let mut encoded = serde_json::to_vec(&input).map_err(|_| denied())?;
    if encoded.len() > MAX_SNAPSHOT_BYTES && input.hexignore_utf8.is_some() {
        input.folder_truncated = true;
        while encoded.len() > MAX_SNAPSHOT_BYTES && !input.entries.is_empty() {
            input.entries.pop();
            encoded = serde_json::to_vec(&input).map_err(|_| denied())?;
        }
    }
    (encoded.len() <= MAX_SNAPSHOT_BYTES)
        .then_some(encoded)
        .ok_or_else(denied)
}

#[cfg(target_os = "macos")]
pub fn snapshot(root: &Path) -> Result<Vec<u8>> {
    let hexignore_utf8 = read_root_hexignore(root)?;
    let mut out = [0; MAX_SNAPSHOT_BYTES];
    let n = mac::HexagonFiles::snapshot(
        &native::buffer(root.to_str().ok_or_else(denied)?).ok_or_else(denied)?,
        &mut out,
    );
    encode_with_hexignore(out.get(..n as usize).ok_or_else(denied)?, hexignore_utf8)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "camelCase"), deny_unknown_fields)]
pub struct Target {
    session_id: SessionId,
    scope_id: WorkspaceScopeId,
    rel_path: String,
}

#[derive(Serialize)]
enum Request<'a> {
    ResolveWorkspaceTarget(&'a Target),
    PrepareWorkspaceTrash(&'a Target),
}
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Proof {
    canonical_path: PathBuf,
    dev: u64,
    ino: u64,
    is_dir: bool,
}
#[derive(Deserialize)]
enum Reply {
    Conflict(String),
    WorkspaceTargetResolved(Proof),
    WorkspaceTrashPrepared(hex_protocol::TrashProof),
    Unsupported,
    Rejected,
}

pub(crate) fn workspace_conflict(msg: &str) -> hex_protocol::ProtocolError {
    let text = if !msg.is_empty() && msg.len() <= 512 && workspace::public_text(msg) {
        msg
    } else {
        "Workspace changed or busy. Refresh and retry."
    };
    hex_protocol::ProtocolError::new(hex_protocol::ErrorCode::Conflict, text)
}

trait Resolver {
    async fn resolve(&self, target: &Target) -> Result<Proof>;
}
impl Resolver for Peer {
    async fn resolve(&self, target: &Target) -> Result<Proof> {
        let mut link = self.private_link().await?;
        let reply = link
            .private(&Request::ResolveWorkspaceTarget(target), &|| self.live())
            .await?;
        link.park();
        match reply {
            Reply::Conflict(msg) => Err(workspace_conflict(&msg)),
            Reply::WorkspaceTargetResolved(p) => Ok(p),
            Reply::Unsupported => Err(hex_protocol::ProtocolError::new(
                hex_protocol::ErrorCode::Unsupported,
                "Workspace target resolution unsupported",
            )),
            Reply::Rejected | Reply::WorkspaceTrashPrepared(_) => Err(denied()),
        }
    }
}

pub(crate) async fn prepare_trash(
    peer: &Peer,
    target: &Target,
) -> Result<hex_protocol::TrashProof> {
    let mut link = peer.private_link().await?;
    let reply = link
        .private(&Request::PrepareWorkspaceTrash(target), &|| peer.live())
        .await?;
    link.park();
    trash_reply(reply)
}
fn trash_reply(reply: Reply) -> Result<hex_protocol::TrashProof> {
    match reply {
        Reply::Conflict(msg) => Err(workspace_conflict(&msg)),
        Reply::WorkspaceTrashPrepared(proof) => Ok(proof),
        Reply::Unsupported => Err(hex_protocol::ProtocolError::new(
            hex_protocol::ErrorCode::Unsupported,
            "Workspace trash preparation unsupported",
        )),
        Reply::Rejected | Reply::WorkspaceTargetResolved(_) => Err(denied()),
    }
}

pub(crate) fn validate_trash_target(target: &Target) -> Result<()> {
    if target.rel_path.is_empty()
        || target.rel_path == "."
        || !allowed(&target.rel_path, false)
        || !crate::approval::v7(target.session_id.as_str())
        || !matches!(target.scope_id.as_str().split_once('-'), Some(("dir" | "git", hash)) if pair::sha256_hex(hash))
    {
        return Err(denied());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn trash_verified(proof: &hex_protocol::TrashProof) -> Result<()> {
    if proof.is_dir && proof.is_symlink {
        return Err(denied());
    }
    let path_buf = native::buffer(&proof.canonical_path).ok_or_else(denied)?;
    let rc = mac::HexagonFiles::trash(
        &path_buf,
        proof.dev.get(),
        proof.ino.get(),
        proof.parent_dev.get(),
        proof.parent_ino.get(),
        i32::from(proof.is_dir),
        i32::from(proof.is_symlink),
    );
    (rc == 1).then_some(()).ok_or_else(denied)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn trash_verified(_proof: &hex_protocol::TrashProof) -> Result<()> {
    Err(hex_protocol::ProtocolError::new(
        hex_protocol::ErrorCode::Unsupported,
        "Native trash unsupported on this platform",
    ))
}

pub async fn trash_target(view: WebviewWindow, page: u64, target: Target) -> Result<()> {
    validate_trash_target(&target)?;
    let state = view.state::<Desktop>();
    if !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    let peer = state.host.current()?;
    let epoch = native::epoch();
    let proof = prepare_trash(&peer, &target).await?;
    if !Path::new(&proof.canonical_path).ends_with(&target.rel_path)
        || !workspace::valid_document(&view, &state, page)
        || epoch == 0
        || epoch != native::epoch()
        || !peer.live()
    {
        return Err(denied());
    }
    blocking(move || trash_verified(&proof)).await?
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    Reveal,
    OpenFile,
    OpenEditor,
    OpenTerminal,
}

fn allowed(path: &str, edit: bool) -> bool {
    path.len() <= 1024
        && path.split('/').all(|s| {
            safe(s)
                && !s.starts_with('~')
                && (!edit
                    || ![".app", ".command", ".sh", ".pkg", ".dmg"]
                        .iter()
                        .any(|ext| s.to_lowercase().ends_with(ext)))
        })
}

fn allowed_for_mode(path: &str, mode: OpenMode) -> bool {
    match mode {
        OpenMode::Reveal => allowed(path, false),
        OpenMode::OpenFile => allowed(path, true),
        OpenMode::OpenEditor | OpenMode::OpenTerminal => {
            path.is_empty() || path == "." || allowed(path, true)
        }
    }
}

async fn check_mode(
    resolver: &impl Resolver,
    target: &Target,
    mode: OpenMode,
) -> Result<(Proof, File)> {
    if !allowed_for_mode(&target.rel_path, mode)
        || !crate::approval::v7(target.session_id.as_str())
        || !matches!(target.scope_id.as_str().split_once('-'),Some(("dir"|"git",hash)) if pair::sha256_hex(hash))
    {
        return Err(denied());
    }
    let p = resolver.resolve(target).await?;
    let is_root = target.rel_path.is_empty() || target.rel_path == ".";
    if (!is_root && !p.canonical_path.ends_with(&target.rel_path))
        || (mode == OpenMode::OpenFile && p.is_dir)
        || (mode == OpenMode::OpenTerminal && !p.is_dir)
        || (is_root && !p.is_dir)
    {
        return Err(denied());
    }
    let forbid_exec = matches!(mode, OpenMode::OpenFile | OpenMode::OpenEditor) && !p.is_dir;
    blocking(move || {
        let f = open(&p.canonical_path, p.is_dir)?;
        let m = f.metadata().map_err(|_| denied())?;
        if m.dev() != p.dev || m.ino() != p.ino || (forbid_exec && m.mode() & 0o111 != 0) {
            return Err(denied());
        }
        Ok((p, f))
    })
    .await?
}

#[cfg(test)]
async fn check(resolver: &impl Resolver, target: &Target, edit: bool) -> Result<(Proof, File)> {
    check_mode(
        resolver,
        target,
        if edit {
            OpenMode::OpenFile
        } else {
            OpenMode::Reveal
        },
    )
    .await
}

async fn resolve_app(peer: &Peer, mode: OpenMode, is_dir: bool) -> Result<Option<&'static str>> {
    if mode == OpenMode::Reveal {
        return Ok(None);
    }
    let hex_protocol::QueryResponse::AppSettings { settings } =
        crate::bridge::query(peer, hex_protocol::QueryRequest::GetAppSettings).await?
    else {
        return Err(denied());
    };
    match mode {
        OpenMode::Reveal => Ok(None),
        OpenMode::OpenFile | OpenMode::OpenEditor => match settings.preferred_editor.as_deref() {
            None if !is_dir => Ok(Some("com.apple.TextEdit")),
            None => Err(denied()),
            Some(name) => crate::settings::editor(name).map(Some).ok_or_else(denied),
        },
        OpenMode::OpenTerminal => match settings.preferred_terminal.as_deref() {
            None => Ok(Some("com.apple.Terminal")),
            Some(name) => crate::settings::terminal(name).map(Some).ok_or_else(denied),
        },
    }
}

pub async fn open_target(
    view: WebviewWindow,
    page: u64,
    target: Target,
    mode: OpenMode,
) -> Result<()> {
    let state = view.state::<Desktop>();
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    let peer = state.host.current()?;
    let epoch = native::epoch();
    let (proof, file) = check_mode(peer.as_ref(), &target, mode).await?;
    let launch_app = mode != OpenMode::Reveal;
    let application = if let Some(app) = resolve_app(&peer, mode, proof.is_dir).await? {
        let display = if target.rel_path.is_empty() {
            "."
        } else {
            target.rel_path.as_str()
        };
        let body = native::text::current().editor_file((&app, &format!("{display:?}")))?;
        native::confirm(&view, page, body).await?;
        if resolve_app(&peer, mode, proof.is_dir).await? != Some(app) {
            return Err(denied());
        }
        Some(native::buffer(app).ok_or_else(denied)?)
    } else {
        None
    };
    if proof != peer.resolve(&target).await? {
        return Err(denied());
    }
    #[cfg(target_os = "macos")]
    let (file_url, app_url) = blocking(move || {
        let path = proof
            .canonical_path
            .to_str()
            .and_then(native::buffer)
            .ok_or_else(denied)?;
        let (mut target, mut app) = ([0; 4096], [0; 4096]);
        if mac::HexagonFiles::prepare(
            &path,
            proof.dev,
            proof.ino,
            proof.is_dir.into(),
            application.as_ref(),
            &mut target,
            &mut app,
        ) != 1
        {
            return Err(denied());
        }
        Ok((target, launch_app.then_some(app)))
    })
    .await??;
    let window = view.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    view.run_on_main_thread(move || {
        let _hold = file;
        let mut ok = false;
        #[cfg(target_os = "macos")]
        if peer.live()
            && workspace::valid_document(&window, &window.state::<Desktop>(), page)
            && epoch != 0
            && epoch == native::Native::focus()
        {
            ok = mac::HexagonFiles::show(&file_url, app_url.as_ref()) == 1;
        }
        let _ = tx.send(ok);
    })
    .map_err(|_| unavailable())?;
    rx.await
        .map_err(|_| unavailable())?
        .then_some(())
        .ok_or_else(denied)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    #[test]
    fn folder_vector_and_exclusions() -> std::io::Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        std::fs::create_dir(root.join("src"))?;
        std::fs::write(root.join("src/main.rs"), "x")?;
        std::fs::write(root.join(".env"), "x")?;
        std::os::unix::fs::symlink(&root, root.join("loop"))?;
        let data = snapshot(&root).map_err(|_| std::io::ErrorKind::InvalidData)?;
        assert_eq!(data.len(), 109);
        assert_eq!(
            crate::approval::hex(&Sha256::digest(data)),
            "acd8275e2296c7da8bdad9b92184db753d1b273b3d7ac711e204df3005925249"
        );
        assert!(open(&root.join("loop/src/main.rs"), false).is_err());
        for s in [
            "../x",
            "/path",
            "x/.env",
            "x/.ssh/a",
            "x/y.PEM",
            "x//b",
            "a\\b",
            "a.app/b",
            "x.sh",
            "y.command",
            "z.pkg",
            "x.dmg",
        ] {
            assert!(!allowed(s, true));
        }
        assert!(allowed("src/main.rs", true));
        Ok(())
    }

    #[test]
    fn folder_boundaries_preserve_valid_json_and_parent_order() -> std::io::Result<()> {
        for invalid in [
            r#"{"entries":[{"path":"a/b","kind":"file"}],"folder_truncated":false}"#,
            r#"{"entries":[{"path":"a","kind":"file"},{"path":"a","kind":"file"}],"folder_truncated":false}"#,
            r#"{"entries":[],"folder_truncated":true,"extra":1}"#,
        ] {
            assert!(encode(invalid.as_bytes()).is_err());
        }
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        for i in 0..500 {
            std::fs::write(root.join(format!("文{i}")), b"x")?;
        }
        let data = snapshot(&root).map_err(|_| std::io::ErrorKind::InvalidData)?;
        let bounded: FolderSnapshotInput = serde_json::from_slice(&data)?;
        assert!(bounded.folder_truncated && bounded.entries.len() == 500);
        Ok(())
    }

    #[test]
    fn directory_count_depth_and_exact_utf8_budget_stop_on_contact() -> std::io::Result<()> {
        let read = |dir: &Path| -> std::io::Result<FolderSnapshotInput> {
            let data = snapshot(dir).map_err(|_| std::io::ErrorKind::InvalidData)?;
            let input: FolderSnapshotInput = serde_json::from_slice(&data)?;
            assert!(input.folder_truncated);
            Ok(input)
        };
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        for i in 0..512 {
            std::fs::create_dir(root.join(i.to_string()))?;
        }
        assert_eq!(read(&root)?.entries.len(), 512);
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        let leaf = root.join("a/b/c/d/e");
        std::fs::create_dir_all(&leaf)?;
        for file in ["x", "y"] {
            std::fs::write(leaf.join(file), b"x")?;
        }
        let input = read(&root)?;
        assert_eq!(input.entries.len(), 6);
        assert!(input.entries[5].kind == Kind::File);
        for budget in [32767usize, 32768] {
            let t = tempfile::tempdir()?;
            let root = t.path().canonicalize()?;
            let names = budget
                - r#"{"entries":[],"folder_truncated":true}"#.len()
                - 200 * r#"{"path":"","kind":"file"}"#.len()
                - 199;
            for i in 0..200 {
                let size = names / 200 + usize::from(i < names % 200);
                let name = format!("界{i:03}{}", "x".repeat(size - 6));
                std::fs::write(root.join(name), b"x")?;
            }
            let input = read(&root)?;
            assert_eq!(input.entries.len(), 200);
            assert_eq!(serde_json::to_vec(&input)?.len(), budget);
        }
        Ok(())
    }

    struct Local(PathBuf, bool);
    impl Resolver for Local {
        async fn resolve(&self, target: &Target) -> Result<Proof> {
            let path = self.0.join(&target.rel_path);
            let m = std::fs::metadata(&path).map_err(|_| denied())?;
            Ok(Proof {
                canonical_path: path,
                dev: m.dev(),
                ino: m.ino() + u64::from(self.1),
                is_dir: m.is_dir(),
            })
        }
    }

    #[tokio::test]
    async fn resolution_rechecks_inode_and_executable_bits() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let file = root.join("doc.txt");
        std::fs::write(&file, "test")?;
        let target = Target {
            session_id: uuid::Uuid::now_v7().to_string().into(),
            scope_id: format!("dir-{}", "a".repeat(64)).into(),
            rel_path: "doc.txt".into(),
        };
        assert!(
            check(&Local(root.clone(), false), &target, true)
                .await
                .is_ok()
        );
        assert!(
            check(&Local(root.clone(), true), &target, true)
                .await
                .is_err()
        );
        let path = file
            .to_str()
            .and_then(native::buffer)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        let metadata = file.metadata()?;
        let prepare = |ino, app: Option<&[u8; 4096]>| {
            mac::HexagonFiles::prepare(
                &path,
                metadata.dev(),
                ino,
                0,
                app,
                &mut [0; 4096],
                &mut [0; 4096],
            )
        };
        assert_eq!(prepare(metadata.ino(), None), 1);
        assert_eq!(prepare(metadata.ino() + 1, None), 0);
        assert_eq!(
            prepare(metadata.ino(), native::buffer("invalid.id").as_ref()),
            0
        );
        assert_eq!(
            prepare(
                metadata.ino(),
                native::buffer("com.apple.TextEdit").as_ref()
            ),
            1
        );
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700))?;
        assert!(check(&Local(root, false), &target, true).await.is_err());
        Ok(())
    }

    #[test]
    fn w32b1_builtin_blacklist_and_hexignore_passthrough() -> std::io::Result<()> {
        for blocked in [
            ".docker",
            ".gcloud",
            ".azure",
            ".1password",
            "id_rsa",
            "id_ed25519.pub",
            "server.key",
            "cert.p12",
            "bundle.pfx",
            "vault.kdbx",
            "credentials.json",
            "terraform.tfstate",
            "bad\u{202e}txt",
        ] {
            assert!(!safe(blocked), "expected `{blocked}` to be blocked");
        }
        assert!(safe(".hexignore"));

        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        std::fs::write(root.join("readme.md"), "ok")?;
        std::fs::write(root.join("priv.key"), "secret")?;
        std::fs::create_dir(root.join(".docker"))?;
        std::fs::write(root.join(".docker/config.json"), "{}")?;
        std::fs::write(root.join(".hexignore"), "build/\n*.log\n")?;
        let data = snapshot(&root).map_err(|_| std::io::ErrorKind::InvalidData)?;
        let parsed: FolderSnapshotInput = serde_json::from_slice(&data)?;
        assert_eq!(parsed.hexignore_utf8.as_deref(), Some("build/\n*.log\n"));
        assert!(parsed.entries.iter().any(|e| e.path == "readme.md"));
        assert!(!parsed.entries.iter().any(|e| e.path == "priv.key"));
        assert!(!parsed.entries.iter().any(|e| e.path.starts_with(".docker")));

        // Oversized (> 4 KiB) .hexignore fails closed.
        std::fs::write(
            root.join(".hexignore"),
            "a".repeat(MAX_SNAPSHOT_HEXIGNORE_BYTES + 1),
        )?;
        assert!(snapshot(&root).is_err());

        // Symlink .hexignore fails closed.
        std::fs::remove_file(root.join(".hexignore"))?;
        std::fs::write(root.join("rules.txt"), "*.tmp\n")?;
        std::os::unix::fs::symlink(root.join("rules.txt"), root.join(".hexignore"))?;
        assert!(snapshot(&root).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn w34a_directory_editor_and_terminal_pinning_preserves_exec_ban() -> std::io::Result<()>
    {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let subdir = root.join("src");
        std::fs::create_dir(&subdir)?;
        let exec_file = subdir.join("run.txt");
        std::fs::write(&exec_file, "hi")?;
        std::fs::set_permissions(&exec_file, std::fs::Permissions::from_mode(0o700))?;

        let dir_target = Target {
            session_id: uuid::Uuid::now_v7().to_string().into(),
            scope_id: format!("dir-{}", "b".repeat(64)).into(),
            rel_path: "src".into(),
        };
        let file_target = Target {
            session_id: uuid::Uuid::now_v7().to_string().into(),
            scope_id: format!("dir-{}", "b".repeat(64)).into(),
            rel_path: "src/run.txt".into(),
        };

        // Directory allowed for OpenEditor and OpenTerminal, rejected for single-file OpenFile.
        assert!(
            check_mode(
                &Local(root.clone(), false),
                &dir_target,
                OpenMode::OpenEditor
            )
            .await
            .is_ok()
        );
        assert!(
            check_mode(
                &Local(root.clone(), false),
                &dir_target,
                OpenMode::OpenTerminal
            )
            .await
            .is_ok()
        );
        assert!(
            check_mode(&Local(root.clone(), false), &dir_target, OpenMode::OpenFile)
                .await
                .is_err()
        );

        // Single file rejected for OpenTerminal; executable file still rejected for OpenEditor!
        assert!(
            check_mode(
                &Local(root.clone(), false),
                &file_target,
                OpenMode::OpenTerminal
            )
            .await
            .is_err()
        );
        assert!(
            check_mode(
                &Local(root.clone(), false),
                &file_target,
                OpenMode::OpenEditor
            )
            .await
            .is_err()
        );

        // Bundle/installer directory suffixes (.app/.pkg/.dmg) MUST be rejected for both OpenTerminal and OpenEditor.
        for bad_dir in ["evil.app", "installer.pkg", "image.dmg"] {
            std::fs::create_dir(root.join(bad_dir))?;
            let bad_target = Target {
                session_id: uuid::Uuid::now_v7().to_string().into(),
                scope_id: format!("dir-{}", "b".repeat(64)).into(),
                rel_path: bad_dir.into(),
            };
            assert!(
                check_mode(
                    &Local(root.clone(), false),
                    &bad_target,
                    OpenMode::OpenTerminal
                )
                .await
                .is_err()
            );
            assert!(
                check_mode(
                    &Local(root.clone(), false),
                    &bad_target,
                    OpenMode::OpenEditor
                )
                .await
                .is_err()
            );
        }

        // Native Obj-C prepare pins com.apple.Terminal only for directories, refuses TextEdit on dirs.
        let dir_path = subdir
            .to_str()
            .and_then(native::buffer)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        let dir_meta = subdir.metadata()?;
        assert_eq!(
            mac::HexagonFiles::prepare(
                &dir_path,
                dir_meta.dev(),
                dir_meta.ino(),
                1,
                native::buffer("com.apple.Terminal").as_ref(),
                &mut [0; 4096],
                &mut [0; 4096],
            ),
            1
        );
        assert_eq!(
            mac::HexagonFiles::prepare(
                &dir_path,
                dir_meta.dev(),
                dir_meta.ino(),
                1,
                native::buffer("com.apple.TextEdit").as_ref(),
                &mut [0; 4096],
                &mut [0; 4096],
            ),
            0
        );
        let plain_file = subdir.join("plain.txt");
        std::fs::write(&plain_file, "ok")?;
        let file_path = plain_file
            .to_str()
            .and_then(native::buffer)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        let file_meta = plain_file.metadata()?;
        assert_eq!(
            mac::HexagonFiles::prepare(
                &file_path,
                file_meta.dev(),
                file_meta.ino(),
                0,
                native::buffer("com.apple.Terminal").as_ref(),
                &mut [0; 4096],
                &mut [0; 4096],
            ),
            0
        );
        Ok(())
    }
}
