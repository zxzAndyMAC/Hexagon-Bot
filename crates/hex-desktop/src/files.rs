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
    let s = name.to_lowercase();
    !matches!(
        s.as_str(),
        "" | "."
            | ".."
            | ".git"
            | ".hg"
            | ".svn"
            | ".hexagon"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".npmrc"
            | ".netrc"
            | ".ds_store"
            | "node_modules"
            | "target"
            | "__pycache__"
    ) && !s.starts_with(".env")
        && !s.starts_with(".hex-write-")
        && !s.ends_with(".pem")
        && !s.contains([':', '\u{feff}'])
        && !s.chars().any(|c| ('\u{200b}'..='\u{200f}').contains(&c))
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FolderSnapshotInput {
    entries: Vec<Entry>,
    folder_truncated: bool,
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

fn encode(data: &[u8]) -> Result<Vec<u8>> {
    let input: FolderSnapshotInput = serde_json::from_slice(data).map_err(|_| denied())?;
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
    let data = serde_json::to_vec(&input).map_err(|_| denied())?;
    (files <= 500 && names.len() <= 512 && data.len() <= 32768)
        .then_some(data)
        .ok_or_else(denied)
}

#[cfg(target_os = "macos")]
pub fn snapshot(root: &Path) -> Result<Vec<u8>> {
    let mut out = [0; 32768];
    let n = mac::HexagonFiles::snapshot(
        &native::buffer(root.to_str().ok_or_else(denied)?).ok_or_else(denied)?,
        &mut out,
    );
    encode(out.get(..n as usize).ok_or_else(denied)?)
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
    WorkspaceTargetResolved(Proof),
    Rejected,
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
            Reply::WorkspaceTargetResolved(p) => Ok(p),
            Reply::Rejected => Err(denied()),
        }
    }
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
async fn check(resolver: &impl Resolver, target: &Target, edit: bool) -> Result<(Proof, File)> {
    if !allowed(&target.rel_path, edit)
        || !crate::approval::v7(target.session_id.as_str())
        || !matches!(target.scope_id.as_str().split_once('-'),Some(("dir"|"git",hash)) if pair::sha256_hex(hash))
    {
        return Err(denied());
    }
    let p = resolver.resolve(target).await?;
    if !p.canonical_path.ends_with(&target.rel_path) || edit && p.is_dir {
        return Err(denied());
    }
    blocking(move || {
        let f = open(&p.canonical_path, p.is_dir)?;
        let m = f.metadata().map_err(|_| denied())?;
        if m.dev() != p.dev || m.ino() != p.ino || edit && m.mode() & 0o111 != 0 {
            return Err(denied());
        }
        Ok((p, f))
    })
    .await?
}

async fn application(peer: &Peer) -> Result<&'static str> {
    let hex_protocol::QueryResponse::AppSettings { settings } =
        crate::bridge::query(peer, hex_protocol::QueryRequest::GetAppSettings).await?
    else {
        return Err(denied());
    };
    match settings.preferred_editor.as_deref() {
        None => Ok("com.apple.TextEdit"),
        Some(name) => crate::settings::editor(name).ok_or_else(denied),
    }
}

pub async fn show(view: WebviewWindow, page: u64, target: Target, edit: bool) -> Result<()> {
    let state = view.state::<Desktop>();
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    let peer = state.host.current()?;
    let epoch = native::epoch();
    let (proof, file) = check(peer.as_ref(), &target, edit).await?;
    let application = if edit {
        let app = application(&peer).await?;
        let body =
            native::text::current().editor_file((&app, &format!("{:?}", target.rel_path)))?;
        native::confirm(&view, page, body).await?;
        if application(&peer).await? != app {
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
        Ok((target, edit.then_some(app)))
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
}
