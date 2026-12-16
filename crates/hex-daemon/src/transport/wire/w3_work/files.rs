use super::*;
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::{Mode, SFlag, fstatat},
    unistd::{UnlinkatFlags, linkat, unlinkat},
};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
};

const LIMIT: usize = 48 * 1024;
pub(in crate::transport::wire) const HUNK_LIMIT: usize = 512 * 1024;
pub(in crate::transport::wire) fn sha(text: &str) -> String {
    hex_core::sha256(text.as_bytes()).to_hex()
}

pub(in crate::transport::wire) fn check_shield(
    shield: &hex_core::PrivacyShield,
    path: &str,
    is_dir: bool,
) -> Result<()> {
    match shield.evaluate(path, is_dir) {
        hex_core::PrivacyDecision::Allowed => Ok(()),
        hex_core::PrivacyDecision::Blocked(hex_core::PrivacyBlockReason::InvalidPath) => {
            Err(Error::Invalid)
        }
        hex_core::PrivacyDecision::Blocked(hex_core::PrivacyBlockReason::SecretInPath) => {
            Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
        }
        hex_core::PrivacyDecision::Blocked(_) => Err(Error::Denied),
    }
}
fn content_bounded(text: &str, limit: usize) -> Result<()> {
    valid(
        text.len() <= limit
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
    )?;
    inspect(text)
}
fn content(text: &str) -> Result<()> {
    content_bounded(text, LIMIT)
}
pub(in crate::transport::wire) fn validate_rel_path(path: &str) -> Result<()> {
    check_shield(&hex_core::PrivacyShield::absent(), path, false)
}
pub(super) fn validate(path: &str, text: &str) -> Result<()> {
    validate_rel_path(path)?;
    content(text)
}
pub(super) fn check_write_path(
    shield: &hex_core::PrivacyShield,
    path: &str,
    text: &str,
) -> Result<()> {
    validate(path, text)?;
    if path == ".hexignore" {
        hex_core::PrivacyShield::from_hexignore_bytes(text.as_bytes())
            .map_err(|_| Error::Invalid)?;
        return Ok(());
    }
    check_shield(shield, path, false)
}

fn open(parent: &File, name: &str, flags: OFlag) -> Result<File> {
    openat(
        parent,
        name,
        flags | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map(File::from)
    .map_err(|e| match e {
        Errno::ENOENT => Error::Rpc(ErrorCode::NotFound),
        Errno::EEXIST => Error::Stale,
        _ => Error::Denied,
    })
}

#[derive(Clone)]
pub(in crate::transport::wire) struct Root {
    pub session: SessionId,
    pub scope: WorkspaceScopeId,
    pub generation: String,
    pub directory: String,
    path: PathBuf,
}

pub(in crate::transport::wire) struct Locked {
    file: File,
    meta: std::fs::Metadata,
    digest: String,
    staged: Option<Staged>,
    limit: usize,
}
struct Staged {
    dir: File,
    temp: String,
    file: File,
}
impl Drop for Staged {
    fn drop(&mut self) {
        if !self.temp.is_empty()
            && let Ok(entry) = fstatat(&self.dir, self.temp.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW)
            && self
                .file
                .metadata()
                .is_ok_and(|m| entry.st_ino == m.ino() && entry.st_dev as u64 == m.dev())
        {
            let _ = unlinkat(&self.dir, self.temp.as_str(), UnlinkatFlags::NoRemoveDir);
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(in crate::transport::wire) struct Version(u64, u64, i64, i64, Option<std::time::SystemTime>);
pub(super) fn version(meta: &std::fs::Metadata) -> Version {
    Version(
        meta.dev(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.created().ok(),
    )
}
impl Locked {
    fn check(&mut self, parent: &File, target: &str) -> Result<()> {
        let meta = &self.meta;
        // flock is advisory. Re-read the pinned inode and check the live name last.
        self.file.rewind()?;
        require(contents_bounded(&self.file, self.limit).is_ok_and(|v| sha(&v) == self.digest))?;
        let checked = self.file.metadata()?;
        let live =
            fstatat(parent, target, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Stale)?;
        require(
            live.st_ino == meta.ino()
                && live.st_dev as u64 == meta.dev()
                && live.st_nlink == 1
                && checked.ctime() == meta.ctime()
                && checked.ctime_nsec() == meta.ctime_nsec()
                && checked.mtime() == meta.mtime()
                && checked.mtime_nsec() == meta.mtime_nsec(),
        )
    }

    pub fn version(&self) -> Version {
        version(&self.meta)
    }
}

impl Kernel {
    pub(in crate::transport) fn resolve_workspace_target(
        &self,
        s: &Session,
        session: SessionId,
        scope: WorkspaceScopeId,
        path: &str,
    ) -> Result<crate::transport::Reply> {
        let root = Root::load(self, s, session, scope)?;
        let shield = root.shield()?;
        if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
            return Err(Error::Denied);
        }
        if matches!(path, "" | ".") {
            let dir = root.dir(None)?;
            let meta = dir.metadata()?;
            if !meta.is_dir() {
                return Err(Error::Denied);
            }
            let canonical_path = root.path.clone();
            self.store.db.call(move |db| root.check(db))?;
            return Ok(crate::transport::Reply::WorkspaceTargetResolved {
                canonical_path,
                dev: meta.dev(),
                ino: meta.ino(),
                is_dir: true,
            });
        }
        check_shield(&hex_core::PrivacyShield::absent(), path, false)?;
        let mut ancestor = String::new();
        if let Some((parent_rel, _)) = path.rsplit_once('/') {
            for part in parent_rel.split('/') {
                if !ancestor.is_empty() {
                    ancestor.push('/');
                }
                ancestor.push_str(part);
                check_shield(&shield, &ancestor, true)?;
            }
        }
        let (parent, name) = root.parent(path)?;
        let st = fstatat(&parent, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|e| match e {
            Errno::ENOENT => Error::Rpc(ErrorCode::NotFound),
            _ => Error::Denied,
        })?;
        let is_dir = match SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT {
            SFlag::S_IFDIR => true,
            SFlag::S_IFREG if st.st_nlink == 1 => false,
            _ => return Err(Error::Denied),
        };
        check_shield(&shield, path, is_dir)?;
        let flags = if is_dir {
            OFlag::O_RDONLY | OFlag::O_DIRECTORY
        } else {
            OFlag::O_RDONLY
        };
        let file = open(&parent, name, flags)?;
        let meta = file.metadata()?;
        if meta.is_dir() != is_dir || (!meta.is_dir() && (!meta.is_file() || meta.nlink() != 1)) {
            return Err(Error::Denied);
        }
        // The host reopens this name and checks the pinned identity before dispatch.
        let canonical_path = root.path.join(path);
        self.store.db.call(move |db| root.check(db))?;
        Ok(crate::transport::Reply::WorkspaceTargetResolved {
            canonical_path,
            dev: meta.dev(),
            ino: meta.ino(),
            is_dir: meta.is_dir(),
        })
    }
}

impl Root {
    pub(in crate::transport::wire) fn from_verified(
        session: SessionId,
        scope: WorkspaceScopeId,
        generation: String,
        directory: String,
        path: PathBuf,
    ) -> Result<Self> {
        if path.iter().any(|part| part.eq_ignore_ascii_case(".git"))
            || path.canonicalize()? != path
            || !workspace::allowed(&path)?
            || crate::memory::WorkspaceScope::resolve(Some(&path))?
                .id()
                .as_deref()
                != Some(scope.as_str())
        {
            return Err(Error::Denied);
        }
        Ok(Self {
            session,
            scope,
            generation,
            directory,
            path,
        })
    }
    pub fn load(
        k: &Kernel,
        s: &Session,
        session: SessionId,
        scope: WorkspaceScopeId,
    ) -> Result<Self> {
        let owner = k.owner(s, Some(session.clone()), Some(scope.clone()))?;
        let path = k.directory(&scope)?;
        if path.iter().any(|part| part.eq_ignore_ascii_case(".git"))
            || path.canonicalize()? != path
            || !workspace::allowed(&path)?
            || crate::memory::WorkspaceScope::resolve(Some(&path))?
                .id()
                .as_deref()
                != Some(scope.as_str())
        {
            return Err(Error::Denied);
        }
        Ok(Self {
            session,
            scope,
            generation: owner.generation.ok_or(Error::Denied)?,
            directory: workspace::fingerprint(&path)?,
            path,
        })
    }
    pub fn check(&self, db: &Connection) -> Result<()> {
        workspace::check_session(db, self.session.as_str(), &self.scope)?;
        turns::admission::open(db, &self.generation)?;
        if !workspace::selected(db, &self.scope, &self.generation, &self.directory)?
            || db.query_row(
                "SELECT count(*) FROM workspace_paths WHERE generation=?",
                [&self.generation],
                |r| r.get::<_, u32>(0),
            )? != 1
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    // The open descriptor, not the name checked during selection, pins every ancestor.
    pub(in crate::transport::wire) fn dir(&self, rel: Option<&str>) -> Result<File> {
        let mut dir = File::open("/")?;
        for part in self
            .path
            .strip_prefix("/")
            .map_err(|_| Error::Denied)?
            .iter()
        {
            dir = open(
                &dir,
                part.to_str().ok_or(Error::Denied)?,
                OFlag::O_DIRECTORY,
            )?;
        }
        let meta = dir.metadata()?;
        if self.directory
            != format!(
                "{}:{}:{}",
                meta.dev(),
                meta.ino(),
                crate::memory::path_digest(&self.path)?.to_hex()
            )
        {
            return Err(Error::Denied);
        }
        if let Some(path) = rel {
            validate(path, "")?;
            for part in path.split('/') {
                dir = open(&dir, part, OFlag::O_DIRECTORY)?;
            }
        }
        Ok(dir)
    }
    pub(in crate::transport::wire) fn parent<'a>(&self, path: &'a str) -> Result<(File, &'a str)> {
        validate(path, "")?;
        let (dir, name) = path
            .rsplit_once('/')
            .map_or((None, path), |(dir, n)| (Some(dir), n));
        Ok((self.dir(dir)?, name))
    }
    pub(in crate::transport::wire) fn path(&self) -> &std::path::Path {
        &self.path
    }
    pub(in crate::transport::wire) fn shield(&self) -> Result<hex_core::PrivacyShield> {
        let root_fd = self.dir(None)?;
        Ok(workspace_policy::load_shield_at_dir(&root_fd))
    }
    pub(super) fn live_sha256(&self, path: &str) -> Option<Sha256Hex> {
        let shield = self.shield().ok()?;
        if !shield.evaluate(path, false).is_allowed() {
            return None;
        }
        let (dir, name) = self.parent(path).ok()?;
        let mut file = open(&dir, name, OFlag::O_RDONLY).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > crate::scm::MAX_SHADOW_FILE_BYTES {
            return None;
        }
        let mut hasher = hex_core::Sha256::new();
        let mut buf = [0_u8; 8192];
        let mut total = 0_u64;
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > crate::scm::MAX_SHADOW_FILE_BYTES {
                return None;
            }
            hasher.update(&buf[..n]);
        }
        Some(Sha256Hex::new(hasher.finalize().to_hex()))
    }
    pub fn list(self, k: &Kernel, rel: Option<String>, max: Option<u32>) -> Result<R> {
        let max = max.unwrap_or(128).min(512) as usize;
        valid(max > 0)?;
        k.store.db.call(move |db| {
            self.check(db)?;
            let shield = self.shield()?;
            if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
                return Err(Error::Denied);
            }
            let path = rel.as_deref().filter(|v| !v.is_empty());
            if let Some(p) = path {
                check_shield(&shield, p, true)?;
            }
            let dir = self.dir(path)?;
            let mut reader = Dir::openat(
                &dir,
                ".",
                OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| Error::Denied)?;
            let mut entries = vec![];
            let mut bytes = 0;
            for row in reader.iter() {
                let row = row.map_err(|_| Error::Denied)?;
                let Ok(name) = row.file_name().to_str() else {
                    continue;
                };
                if matches!(name, "." | "..") {
                    continue;
                }
                let Ok(meta) = fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) else {
                    continue;
                };
                let kind = SFlag::from_bits_truncate(meta.st_mode) & SFlag::S_IFMT;
                let is_dir = kind == SFlag::S_IFDIR;
                if !is_dir && (kind != SFlag::S_IFREG || meta.st_nlink != 1) {
                    continue;
                }
                let rel_path = path.map_or_else(|| name.to_owned(), |p| format!("{p}/{name}"));
                if !shield.evaluate(&rel_path, is_dir).is_allowed() {
                    continue;
                }
                let entry = WorkspaceFileEntry {
                    rel_path,
                    name: name.into(),
                    is_dir,
                    size_bytes: if is_dir {
                        None
                    } else {
                        Some(safe(meta.st_size as u64)?)
                    },
                    git_status: None,
                };
                bytes += json(&entry)?.len() + 1;
                if bytes > MAX_FRAME - 1024 {
                    break;
                }
                entries.push(entry);
                if entries.len() == max {
                    break;
                }
            }
            entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
            Ok(R::WorkspaceFiles {
                scope_id: self.scope,
                entries,
            })
        })
    }
    pub(super) fn text_bounded(&self, path: &str, limit: usize) -> Result<String> {
        let (dir, name) = self.parent(path)?;
        contents_bounded(&open(&dir, name, OFlag::O_RDONLY)?, limit)
    }
    pub fn text(&self, path: &str) -> Result<String> {
        self.text_bounded(path, LIMIT)
    }
    pub fn read(self, k: &Kernel, path: String, max: Option<u32>) -> Result<R> {
        k.store.db.call(move |db| {
            self.check(db)?;
            let shield = self.shield()?;
            check_shield(&shield, &path, false)?;
            let text = self.text(&path)?;
            valid(
                max.is_none_or(|n| n > 0 && text.len() <= n as usize)
                    && json(&text)?.len() + path.len() < MAX_FRAME - 1024,
            )?;
            Ok(R::WorkspaceFileContent {
                file: WorkspaceFileContent {
                    rel_path: path,
                    sha256: sha(&text).into(),
                    size_bytes: safe(text.len() as u64)?,
                    content_utf8: text,
                    truncated: false,
                },
            })
        })
    }
    pub fn write(
        self,
        k: &Kernel,
        path: String,
        text: String,
        expected: Option<Sha256Hex>,
    ) -> Result<A> {
        let _guard = k
            .store
            .scm
            .admission
            .try_read()
            .map_err(|_| Error::Denied)?;
        k.store.db.write(move |db| {
            self.check(db)?;
            context::writable(db, &self.session)?;
            validate(&path, &text)?;
            if path == ".hexignore" {
                hex_core::PrivacyShield::from_hexignore_bytes(text.as_bytes())
                    .map_err(|_| Error::Invalid)?;
            } else {
                let shield = self.shield()?;
                check_shield(&shield, &path, false)?;
            }
            let mut lock = expected
                .as_ref()
                .map(|v| self.lock(&path, v.as_str()))
                .transpose()?;
            self.replace(&path, &text, lock.as_mut())?;
            Ok(A::WorkspaceFileWritten {
                result: WorkspaceFileWriteResult {
                    rel_path: path,
                    sha256: sha(&text).into(),
                    bytes_written: safe(text.len() as u64)?,
                },
            })
        })
    }
    pub fn lock(&self, path: &str, digest: &str) -> Result<Locked> {
        let (dir, target) = self.parent(path)?;
        let file = open(&dir, target, OFlag::O_RDONLY).map_err(|_| Error::Stale)?;
        file.try_lock().map_err(|_| Error::Stale)?;
        let meta = file.metadata()?;
        require(
            meta.mode() & 0o222 != 0 && contents(&file).is_ok_and(|text| sha(&text) == digest),
        )?;
        Ok(Locked {
            file,
            meta,
            digest: digest.to_owned(),
            staged: None,
            limit: LIMIT,
        })
    }
    pub(in crate::transport::wire) fn lock_patch_target(
        &self,
        path: &str,
    ) -> Result<(Locked, String)> {
        self.lock_target(path, None)
    }
    pub(super) fn lock_hunk_target(
        &self,
        path: &str,
        expected_sha256: &str,
    ) -> Result<(Locked, String)> {
        self.lock_target(path, Some(expected_sha256))
    }
    fn lock_target(&self, path: &str, expected_sha256: Option<&str>) -> Result<(Locked, String)> {
        let shield = self.shield()?;
        if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
            return Err(Error::Denied);
        }
        check_shield(&shield, path, false)?;
        let (dir, target) = self.parent(path)?;
        let file = open(&dir, target, OFlag::O_RDONLY)?;
        file.try_lock().map_err(|_| Error::Stale)?;
        let meta = file.metadata()?;
        require(meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o222 != 0)?;
        let text = contents_bounded(&file, HUNK_LIMIT)?;
        let digest = sha(&text);
        if let Some(expected) = expected_sha256 {
            require(digest == expected)?;
        }
        Ok((
            Locked {
                file,
                meta,
                digest,
                staged: None,
                limit: HUNK_LIMIT,
            },
            text,
        ))
    }
    fn stage(&self, path: &str, text: &str, expected: Option<&Locked>) -> Result<Staged> {
        let limit = expected.map_or(LIMIT, |old| old.limit);
        validate_rel_path(path)?;
        content_bounded(text, limit)?;
        let (dir, _) = self.parent(path)?;
        let temp = format!(".hex-write-{}", fresh());
        let file = open(&dir, &temp, OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL)?;
        let mut staged = Staged { file, dir, temp };
        let file = &mut staged.file;
        file.try_lock().map_err(|_| Error::Stale)?;
        if let Some(old) = expected {
            file.set_permissions(std::fs::Permissions::from_mode(old.meta.mode() & 0o777))?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(staged)
    }
    pub fn prepare(&self, path: &str, text: &str, lock: &mut Locked) -> Result<Version> {
        let stage = self.stage(path, text, Some(lock))?;
        let identity = version(&stage.file.metadata()?);
        lock.staged = Some(stage);
        Ok(identity)
    }
    pub fn current(&self, path: &str) -> Result<Version> {
        let (dir, name) = self.parent(path)?;
        let file = open(&dir, name, OFlag::O_RDONLY)?;
        Ok(version(&file.metadata()?))
    }
    pub fn recheck(&self, path: &str, lock: &mut Locked) -> Result<()> {
        let (parent, target) = self.parent(path).map_err(|_| Error::Stale)?;
        if let Some(stage) = &lock.staged {
            let staged = stage.dir.metadata()?;
            let current = parent.metadata()?;
            require(staged.dev() == current.dev() && staged.ino() == current.ino())?;
        }
        lock.check(&parent, target)
    }
    pub fn replace(&self, path: &str, text: &str, mut expected: Option<&mut Locked>) -> Result<()> {
        let limit = expected.as_ref().map_or(LIMIT, |old| old.limit);
        let mut pending = match expected.as_mut().and_then(|old| old.staged.take()) {
            Some(pending) => pending,
            None => self.stage(path, text, expected.as_deref())?,
        };
        let Staged { dir, temp, file } = &mut pending;
        let dir = &*dir;
        #[cfg(test)]
        races::after_digest(&self.path.join(path));
        let (parent, target) = self.parent(path).map_err(|_| Error::Stale)?;
        if dir.metadata()?.ino() != parent.metadata()?.ino()
            || dir.metadata()?.dev() != parent.metadata()?.dev()
        {
            return Err(Error::Stale);
        }
        file.rewind()?;
        require(contents_bounded(file, limit)?.as_str() == text)?;
        let staged = file.metadata()?;
        let entry =
            fstatat(dir, temp.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
        require(
            staged.nlink() == 1
                && entry.st_ino == staged.ino()
                && entry.st_dev as u64 == staged.dev(),
        )?;
        if let Some(old) = expected {
            let replacement = file.try_clone()?;
            old.check(&parent, target)?;
            // shortcut: renameat has no digest condition. Replace when a safe conditional syscall is available.
            renameat(dir, temp.as_str(), &parent, target).map_err(|_| Error::Stale)?;
            temp.clear();
            *old = Locked {
                staged: None,
                meta: replacement.metadata().map_err(|_| Error::OutcomeUnknown)?,
                file: replacement,
                digest: sha(text),
                limit,
            };
        } else {
            linkat(dir, temp.as_str(), &parent, target, AtFlags::empty())
                .map_err(|_| Error::Stale)?;
        }
        if !temp.is_empty() {
            unlinkat(dir, temp.as_str(), UnlinkatFlags::NoRemoveDir)
                .map_err(|_| Error::OutcomeUnknown)?;
            temp.clear();
        }
        if self.text_bounded(path, limit).as_deref().ok() != Some(text) {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }
}
fn contents_bounded(mut file: &File, limit: usize) -> Result<String> {
    let meta = file.metadata()?;
    valid(meta.is_file() && meta.nlink() == 1 && meta.len() <= limit as u64)?;
    let mut bytes = Vec::new();
    (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    let text = String::from_utf8(bytes).map_err(|_| Error::Invalid)?;
    content_bounded(&text, limit)?;
    Ok(text)
}
fn contents(file: &File) -> Result<String> {
    contents_bounded(file, LIMIT)
}

#[cfg(test)]
mod races {
    use super::*;
    use crate::{
        auth::AppKey,
        transport::{Client, Request, serve_host},
    };
    use std::{
        fs,
        sync::{Mutex, mpsc},
        thread,
        time::{Duration, Instant},
    };

    struct Pause {
        path: PathBuf,
        ready: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
    }
    static PAUSE: Mutex<Option<Pause>> = Mutex::new(None);

    pub(super) fn after_digest(path: &std::path::Path) {
        let mut slot = PAUSE.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|p| p.path == path)
            && let Some(p) = slot.take()
        {
            let _ = p.ready.send(());
            let _ = p.resume.recv_timeout(Duration::from_secs(4));
        }
    }

    #[test]
    fn concurrent_same_inode_edit_survives_publish()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let h = tempfile::tempdir_in("/tmp")?;
        let root = h.path().join("run");
        let socket = root.join("daemon.sock");
        let work = h.path().join("work");
        fs::create_dir(&work)?;
        let folder = work.canonicalize()?.join("docs");
        fs::create_dir(&folder)?;
        let path = folder.join("note");
        fs::write(&path, "initial")?;
        let host = thread::spawn(move || serve_host(&root, [42; 32], HostServices::default()));
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut c = loop {
            match Client::connect(&socket, &AppKey::new([42; 32])) {
                Ok(c) => break c,
                Err(_) if Instant::now() < deadline => thread::yield_now(),
                Err(e) => return Err(e.into()),
            }
        };
        let command = |command| ClientFrame::Command {
            request_id: fresh().into(),
            command,
        };
        let ServerFrame::QueryResult {
            result: R::BotList { mut bots },
            ..
        } = c.ping(ClientFrame::Query {
            request_id: fresh().into(),
            query: Q::ListBots,
        })?
        else {
            return Err("bots".into());
        };
        let ServerFrame::CommandAck {
            result: A::WorkspaceBound { scope },
            ..
        } = c.ping(command(C::BindWorkspacePath {
            raw_path: work.to_str().ok_or("work")?.into(),
        }))?
        else {
            return Err("bind".into());
        };
        let scope_id = scope.scope_id().ok_or("scope")?.clone();
        let ServerFrame::CommandAck {
            result: A::SessionCreated { session },
            ..
        } = c.ping(command(C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bots.remove(0).bot_id,
            },
            workspace: scope,
            title: None,
            is_instant: false,
        }))?
        else {
            return Err("session".into());
        };
        for change in 0..5 {
            fs::write(&path, "initial")?;
            let (ready, checked) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            *PAUSE.lock().map_err(|_| "pause")? = Some(Pause {
                path: path.clone(),
                ready,
                resume,
            });
            let inode = path.metadata()?.ino();
            let writer = path.clone();
            let edit = thread::spawn(move || -> std::io::Result<()> {
                checked
                    .recv_timeout(Duration::from_secs(4))
                    .map_err(std::io::Error::other)?;
                match change {
                    0 => {
                        fs::write(&writer, "outside")?;
                        assert_eq!(writer.metadata()?.ino(), inode);
                    }
                    1 => fs::set_permissions(&writer, fs::Permissions::from_mode(0o600))?,
                    2 => File::open(&writer)?.set_modified(std::time::SystemTime::UNIX_EPOCH)?,
                    4 => {
                        let folder = writer
                            .parent()
                            .ok_or_else(|| std::io::Error::other("docs"))?;
                        fs::rename(folder, folder.with_file_name("moved"))?;
                        fs::create_dir(folder)?;
                        fs::write(&writer, "initial")?;
                    }
                    _ => {
                        let swap = writer.with_file_name("swap");
                        fs::write(&swap, "initial")?;
                        fs::rename(swap, &writer)?;
                        assert_ne!(writer.metadata()?.ino(), inode);
                    }
                }
                release.send(()).map_err(std::io::Error::other)
            });
            let result = c.ping(command(C::WriteWorkspaceFile {
                session_id: session.session_id.clone(),
                scope_id: scope_id.clone(),
                rel_path: "docs/note".into(),
                content_utf8: "daemon!".into(),
                expected_sha256: Some(sha("initial").into()),
            }))?;
            edit.join().map_err(|_| "editor")??;
            if change == 0 {
                assert_eq!(fs::read_to_string(&path)?, "outside");
                assert_eq!(path.metadata()?.ino(), inode);
            } else {
                assert_eq!(fs::read_to_string(&path)?, "initial");
            }
            assert!(
                matches!(result,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict)
            );
            if change == 4 {
                let moved = work.join("moved");
                assert_eq!(fs::read_to_string(moved.join("note"))?, "initial");
                assert_eq!(fs::read_dir(&moved)?.count(), 1);
                fs::remove_file(moved.join("note"))?;
                fs::remove_dir(moved)?;
            }
            assert_eq!(fs::read_dir(&folder)?.count(), 1);
            assert_eq!(fs::read_dir(&work)?.count(), 1);
        }
        c.request(&Request::Shutdown)?;
        host.join().map_err(|_| "host")??;
        Ok(())
    }
}
