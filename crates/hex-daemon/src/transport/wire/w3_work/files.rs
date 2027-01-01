use super::*;
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::{Mode, SFlag, fstatat, mkdirat},
    unistd::{UnlinkatFlags, linkat, unlinkat},
};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

// Exists only for this invocation, after checking the proof against every operation.
struct VerifiedSkillWriteSet<'a>(Vec<&'a str>);
impl VerifiedSkillWriteSet<'_> {
    fn covers(&self, path: &str) -> bool {
        self.0.contains(&path)
            && hex_core::privacy_shield::is_safe_workspace_skill_path(path, false)
    }
}
const LIMIT: usize = 48 * 1024;
pub(in crate::transport::wire) const HUNK_LIMIT: usize = 512 * 1024;
pub fn sha(text: &str) -> String {
    hex_core::sha256(text.as_bytes()).to_hex()
}

pub fn sha_bytes(bytes: &[u8]) -> String {
    hex_core::sha256(bytes).to_hex()
}

pub fn check_shield(shield: &hex_core::PrivacyShield, path: &str, is_dir: bool) -> Result<()> {
    decision(shield.evaluate(path, is_dir))
}
pub(super) fn check_ide_path(
    shield: &hex_core::PrivacyShield,
    path: &str,
    is_dir: bool,
) -> Result<()> {
    decision(shield.evaluate_skill_readable(path, is_dir))?;
    // The desktop also excludes generated directories and credential-like names.
    if let Some(rest) = path.strip_prefix(".hexagon/skills/") {
        let name = rest.strip_suffix("/SKILL.md").unwrap_or(rest);
        valid(!matches!(
            name.to_ascii_lowercase().as_str(),
            "node_modules" | "target" | "__pycache__"
        ))?;
        clean_service_name(name, 64)?;
    }
    Ok(())
}
fn decision(verdict: hex_core::PrivacyDecision) -> Result<()> {
    match verdict {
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
fn content_bounded_workspace_source(text: &str, limit: usize) -> Result<()> {
    valid(
        text.len() <= limit
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
    )?;
    hex_core::SecretRedactor::new()
        .inspect_workspace_source(text)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))
}
fn content(text: &str) -> Result<()> {
    content_bounded(text, LIMIT)
}
pub fn validate_rel_path(path: &str) -> Result<()> {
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

pub(super) fn open(parent: &File, name: &str, flags: OFlag) -> Result<File> {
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
pub struct Root {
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
    pub(in crate::transport) fn resolve_local_preview_target(
        &self,
        s: &Session,
        session: SessionId,
        scope: WorkspaceScopeId,
        path: PathBuf,
    ) -> Result<crate::transport::Reply> {
        let primary = Root::load(self, s, session.clone(), scope)?;
        self.store.db.call(move |db| {
            primary.check(db)?;
            let linked = p2::native_roots(
                db,
                &SessionSummary::get(db, &session)?,
                Some(primary.path()),
            )?;
            let (base, mut dir) = if path.starts_with(primary.path()) {
                (primary.path(), primary.dir(None)?)
            } else {
                let link = linked
                    .iter()
                    .find(|l| path.starts_with(&l.root))
                    .ok_or(Error::Denied)?;
                let mut dir = File::open("/")?;
                for name in link
                    .root
                    .strip_prefix("/")
                    .map_err(|_| Error::Denied)?
                    .iter()
                {
                    dir = open(
                        &dir,
                        name.to_str().ok_or(Error::Denied)?,
                        OFlag::O_DIRECTORY,
                    )?;
                }
                let m = dir.metadata()?;
                require((m.dev(), m.ino()) == link.identity)?;
                (link.root.as_path(), dir)
            };
            let shield = crate::p2::shield(&dir)?;
            let rel = path
                .strip_prefix(base)
                .map_err(|_| Error::Denied)?
                .to_str()
                .ok_or(Error::Denied)?;
            check_ancestors_shield(&shield, rel)?;
            check_shield(&shield, rel, false)?;
            let mut parts = rel.split('/').peekable();
            while let Some(name) = parts.next() {
                require(!matches!(name, "" | "." | ".."))?;
                dir = open(
                    &dir,
                    name,
                    if parts.peek().is_some() {
                        OFlag::O_DIRECTORY
                    } else {
                        OFlag::O_RDONLY
                    },
                )?;
            }
            let m = dir.metadata()?;
            require(m.is_file() && m.nlink() == 1 && m.mode() & 0o111 == 0)?;
            Ok(crate::transport::Reply::WorkspaceTargetResolved {
                canonical_path: path,
                dev: m.dev(),
                ino: m.ino(),
                is_dir: false,
            })
        })
    }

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
    pub fn from_verified(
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
        if !workspace::selected(db, &self.scope, &self.generation, &self.directory)? {
            return Err(Error::Denied);
        }
        Ok(())
    }
    // The open descriptor, not the name checked during selection, pins every ancestor.
    pub fn dir(&self, rel: Option<&str>) -> Result<File> {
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
            check_ide_path(&hex_core::PrivacyShield::absent(), path, true)?;
            for part in path.split('/') {
                dir = open(&dir, part, OFlag::O_DIRECTORY)?;
            }
        }
        Ok(dir)
    }
    pub fn parent<'a>(&self, path: &'a str) -> Result<(File, &'a str)> {
        check_ide_path(&hex_core::PrivacyShield::absent(), path, false)?;
        let (dir, name) = path
            .rsplit_once('/')
            .map_or((None, path), |(dir, n)| (Some(dir), n));
        Ok((self.dir(dir)?, name))
    }
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    pub(in crate::transport::wire) fn check_skill_target(&self, rel: &str) -> Result<()> {
        require(hex_core::privacy_shield::is_safe_workspace_skill_path(
            rel, false,
        ))?;
        let shield = self.shield()?;
        for (offset, _) in rel.match_indices('/') {
            check_ide_path(&shield, &rel[..offset], true)?;
        }
        check_ide_path(&shield, rel, false)?;
        self.inspect_live_state(rel, HUNK_LIMIT)?;
        Ok(())
    }

    pub fn read_skill(&self, rel: &str, shield: &hex_core::PrivacyShield) -> Result<String> {
        crate::skills::read_workspace_skill(&self.dir(None)?, self.path(), rel, shield)
    }
    pub(in crate::transport::wire) fn check_skill_discovery_dir(
        &self,
        shield: &hex_core::PrivacyShield,
    ) -> Result<()> {
        crate::skills::verify_workspace_skill_discovery_dir(&self.dir(None)?, self.path(), shield)
    }
    pub fn shield(&self) -> Result<hex_core::PrivacyShield> {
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
                check_ide_path(&shield, p, true)?;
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
                if !shield
                    .evaluate_skill_readable(&rel_path, is_dir)
                    .is_allowed()
                {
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
        let journal_dir = crate::upgrade::data_root(&k.store.root).join("patch-journals");
        k.store.db.call(move |db| {
            self.check(db)?;
            let shield = self.shield()?;
            check_ide_path(&shield, &path, false)?;
            let _lease = self.acquire_write_lease()?;
            if matches!(
                self.recover_journal_locked(&journal_dir)?,
                RecoveryOutcome::PausedConflict { .. }
            ) {
                return Err(Error::Stale);
            }
            let mut offset = 0u64;
            let mut assembled = Vec::new();
            let mut bound_total: Option<u64> = None;
            let mut bound_sha: Option<String> = None;
            loop {
                let QueryResponse::WorkspaceFileChunk {
                    chunk_base64,
                    total_bytes,
                    sha256,
                    eof,
                    ..
                } = self.read_file_chunk_locked(&path, offset, MAX_FILE_CHUNK_BYTES, None)?
                else {
                    return Err(Error::Invalid);
                };
                valid(total_bytes.get() as usize <= LIMIT)?;
                match bound_total {
                    None => bound_total = Some(total_bytes.get()),
                    Some(prev) if prev != total_bytes.get() => return Err(Error::Stale),
                    Some(_) => {}
                }
                match &bound_sha {
                    None => bound_sha = Some(sha256.into_inner()),
                    Some(prev) if prev.as_str() != sha256.as_str() => return Err(Error::Stale),
                    Some(_) => {}
                }
                if !chunk_base64.is_empty() {
                    let part = crate::assets::chunks::decode_base64(&chunk_base64)?;
                    assembled.extend_from_slice(&part);
                    offset = offset.saturating_add(part.len() as u64);
                }
                if eof {
                    break;
                }
            }
            let digest = bound_sha.ok_or(Error::Invalid)?;
            let text = String::from_utf8(assembled).map_err(|_| Error::Invalid)?;
            content_bounded_workspace_source(&text, LIMIT)?;
            valid(
                max.is_none_or(|n| n > 0 && text.len() <= n as usize)
                    && json(&text)?.len() + path.len() < MAX_FRAME - 1024,
            )?;
            Ok(R::WorkspaceFileContent {
                file: WorkspaceFileContent {
                    rel_path: path,
                    sha256: digest.into(),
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
        let journal_dir = crate::upgrade::data_root(&k.store.root).join("patch-journals");
        let root = self.clone();
        let result = k.store.db.write(move |db| {
            self.check(db)?;
            context::writable(db, &self.session)?;
            turns::scope_activity(db, &self.scope)?.check(false)?;
            content_bounded_workspace_source(&text, LIMIT)?;
            if path == ".hexignore" {
                hex_core::PrivacyShield::from_hexignore_bytes(text.as_bytes())
                    .map_err(|_| Error::Invalid)?;
            } else {
                let shield = self.shield()?;
                check_ide_path(&shield, &path, false)?;
            }
            let _write_lease = self.acquire_write_lease()?;
            if matches!(
                self.recover_journal_locked(&journal_dir)?,
                RecoveryOutcome::PausedConflict { .. }
            ) {
                return Err(Error::Stale);
            }
            let mut lock = expected
                .as_ref()
                .map(|v| self.lock(&path, v.as_str()))
                .transpose()?;
            self.replace_checked(&path, &text, lock.as_mut())?;
            Ok(A::WorkspaceFileWritten {
                result: WorkspaceFileWriteResult {
                    rel_path: path,
                    sha256: sha(&text).into(),
                    bytes_written: safe(text.len() as u64)?,
                },
            })
        })?;
        if let A::WorkspaceFileWritten { result: r } = &result {
            p2::verify_write(k, root, &r.rel_path);
        }
        Ok(result)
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
        check_ide_path(&hex_core::PrivacyShield::absent(), path, false)?;
        content_bounded_workspace_source(text, limit)?;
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
        validate_rel_path(path)?;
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
    pub fn replace(&self, path: &str, text: &str, expected: Option<&mut Locked>) -> Result<()> {
        validate_rel_path(path)?;
        self.replace_checked(path, text, expected)
    }
    fn replace_checked(
        &self,
        path: &str,
        text: &str,
        mut expected: Option<&mut Locked>,
    ) -> Result<()> {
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
    content_bounded_workspace_source(&text, limit)?;
    Ok(text)
}
fn contents(file: &File) -> Result<String> {
    contents_bounded(file, LIMIT)
}

// ============================================================================
// ADE-CORE-P0: Shared Workspace Write Lease, Multi-File Transactional Patch
// with Crash-Recoverable Journal (`INV-ADE-04`, `INV-ADE-05`), and 2 MiB
// Chunked IDE Read/Write with CAS Conflict Preservation (`INV-ADE-26`, `INV-ADE-27`).
// ============================================================================

/// RAII guard holding the per-workspace exclusive write lease shared across
/// `WriteWorkspaceFile`, `apply_patch` (single & batch), `CommitWorkspaceFileWrite`,
/// hunk revert, and crash recovery.
pub struct WorkspaceWriteLeaseGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
}

fn acquire_workspace_lease_slot(key: &str) -> Result<WorkspaceWriteLeaseGuard> {
    static SLOTS: OnceLock<Mutex<HashMap<String, &'static Mutex<()>>>> = OnceLock::new();
    let table = SLOTS.get_or_init(|| Mutex::new(HashMap::new()));
    let slot = {
        let mut map = table.lock().map_err(|_| Error::Stopped)?;
        if let Some(&existing) = map.get(key) {
            existing
        } else {
            let leaked: &'static Mutex<()> = Box::leak(Box::new(Mutex::new(())));
            map.insert(key.to_owned(), leaked);
            leaked
        }
    };
    let guard = slot.lock().map_err(|_| Error::Stopped)?;
    Ok(WorkspaceWriteLeaseGuard { _guard: guard })
}

pub(super) fn sync_dir_best_effort(dir: &File) -> Result<()> {
    match dir.sync_all() {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => Ok(()),
        Err(e) => Err(Error::Io(e)),
    }
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    if let Err(e) = std::fs::create_dir_all(path)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(Error::Io(e));
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(Error::Denied);
    }
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    Ok(())
}

fn write_atomic_private_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    ensure_private_dir(dir)?;
    let dir_fd = File::options()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(dir)?;
    let temp = format!(".hex-tmp-{}", fresh());
    let mut file = open(
        &dir_fd,
        &temp,
        OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL,
    )?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    renameat(&dir_fd, temp.as_str(), &dir_fd, name).map_err(|_| {
        let _ = unlinkat(&dir_fd, temp.as_str(), UnlinkatFlags::NoRemoveDir);
        Error::Stale
    })?;
    sync_dir_best_effort(&dir_fd)?;
    Ok(dir.join(name))
}

fn read_optional_file_pinned(
    parent: &File,
    name: &str,
    limit: usize,
) -> Result<Option<(String, u64, u64)>> {
    match open(parent, name, OFlag::O_RDONLY) {
        Ok(file) => {
            let meta = file.metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(Error::Denied);
            }
            let text = contents_bounded(&file, limit)?;
            Ok(Some((text, meta.dev(), meta.ino())))
        }
        Err(Error::Rpc(ErrorCode::NotFound)) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn check_ancestors_shield(
    shield: &hex_core::PrivacyShield,
    rel_path: &str,
) -> Result<()> {
    if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    if let Some((parent, _)) = rel_path.rsplit_once('/') {
        let mut cur = String::new();
        for seg in parent.split('/') {
            if !cur.is_empty() {
                cur.push('/');
            }
            cur.push_str(seg);
            check_shield(shield, &cur, true)?;
        }
    }
    Ok(())
}

pub(super) fn is_protected_patch_path(rel_path: &str) -> bool {
    rel_path
        .split('/')
        .any(|seg| seg.eq_ignore_ascii_case(".git") || seg.eq_ignore_ascii_case(".hexignore"))
}

fn check_patch_path(shield: &hex_core::PrivacyShield, rel_path: &str) -> Result<()> {
    validate_rel_path(rel_path)?;
    if is_protected_patch_path(rel_path) {
        return Err(Error::Denied);
    }
    check_ancestors_shield(shield, rel_path)?;
    check_shield(shield, rel_path, false)
}

fn save_conflict_candidate(
    conflict_dir: &Path,
    label: &str,
    rel_path: &str,
    content: &[u8],
) -> Result<PathBuf> {
    let safe_name: String = rel_path
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let filename = format!("conflict-{label}-{safe_name}");
    write_atomic_private_file(conflict_dir, &filename, content)
}

/// Single operation inside a multi-file transactional patch batch (`P0-2`, `INV-ADE-05`).
#[derive(Clone, Debug)]
pub enum BatchFileOp {
    Create {
        rel_path: String,
        content: String,
    },
    Modify {
        rel_path: String,
        hunks: Vec<hex_core::patch_engine::PatchHunk>,
    },
    Delete {
        rel_path: String,
    },
}

impl BatchFileOp {
    pub fn rel_path(&self) -> &str {
        match self {
            Self::Create { rel_path, .. }
            | Self::Modify { rel_path, .. }
            | Self::Delete { rel_path } => rel_path,
        }
    }
}

/// Deterministic crash-injection boundary for testing `INV-ADE-05` recovery.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchCrashPoint {
    AfterJournalPrepared,
    MidPublish { after_files: usize },
    BeforeJournalCleanup,
}

/// Execution options for `Root::execute_patch_batch`.
#[derive(Clone, Debug, Default)]
pub struct BatchExecOptions {
    pub journal_dir: Option<PathBuf>,
    #[cfg(test)]
    pub crash_point: Option<BatchCrashPoint>,
}

/// Summary of a single applied file within a committed patch batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchAppliedFile {
    pub rel_path: String,
    pub op: String,
    pub sha256: Option<String>,
    pub added: u32,
    pub removed: u32,
}

/// Result of a successfully committed multi-file patch batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchCommitResult {
    pub receipt: String,
    pub applied_files: Vec<BatchAppliedFile>,
}

/// Outcome of crash-recovering a workspace patch journal (`INV-ADE-05`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Clean,
    RolledBack,
    RolledForward,
    PausedConflict { backups: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum JournalPhase {
    Prepared,
    Publishing,
    PausedConflict,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct JournalEntry {
    rel_path: String,
    op: String,
    pre_content: Option<String>,
    pre_sha256: Option<String>,
    pre_dev_ino: Option<(u64, u64)>,
    post_content: Option<String>,
    post_sha256: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct PatchJournal {
    receipt: String,
    workspace_directory: String,
    phase: JournalPhase,
    entries: Vec<JournalEntry>,
    #[serde(default)]
    conflict_backups: Vec<String>,
}

fn journal_filename(directory: &str) -> String {
    let digest = sha(directory);
    format!("patch-journal-{}.json", &digest[..16])
}

fn read_journal(journal_dir: &Path, directory: &str) -> Result<Option<PatchJournal>> {
    let path = journal_dir.join(journal_filename(directory));
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !meta.is_file() || meta.nlink() != 1 || meta.len() > 16 * 1024 * 1024 {
                return Err(Error::Denied);
            }
            let raw = std::fs::read(&path)?;
            let parsed: PatchJournal = serde_json::from_slice(&raw).map_err(|_| Error::Invalid)?;
            if parsed.workspace_directory != directory {
                return Err(Error::Denied);
            }
            Ok(Some(parsed))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::Io(e)),
    }
}

fn remove_journal(journal_dir: &Path, directory: &str) -> Result<()> {
    let name = journal_filename(directory);
    let dir_fd = match File::options()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(journal_dir)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::Io(e)),
    };
    match unlinkat(&dir_fd, name.as_str(), UnlinkatFlags::NoRemoveDir) {
        Ok(()) | Err(Errno::ENOENT) => {
            sync_dir_best_effort(&dir_fd)?;
            Ok(())
        }
        Err(_) => Err(Error::OutcomeUnknown),
    }
}

impl Root {
    /// Acquires the per-workspace exclusive write lease shared by IDE writes,
    /// multi-file patches, hunk reverts, and crash recovery (`INV-ADE-05`, `INV-ADE-27`).
    pub fn acquire_write_lease(&self) -> Result<WorkspaceWriteLeaseGuard> {
        acquire_workspace_lease_slot(&self.directory)
    }

    /// Walks from the pinned root FD, safely creating missing parent directories
    /// segment-by-segment with `O_NOFOLLOW` + `PrivacyShield` (`INV-ADE-04`).
    pub fn ensure_parent_dirs<'a>(
        &self,
        rel_path: &'a str,
        shield: &hex_core::PrivacyShield,
    ) -> Result<(File, &'a str)> {
        self.patch_parents(rel_path, shield, None)
    }
    fn patch_parents<'a>(
        &self,
        rel_path: &'a str,
        shield: &hex_core::PrivacyShield,
        verified: Option<&VerifiedSkillWriteSet<'_>>,
    ) -> Result<(File, &'a str)> {
        let skill = verified.is_some_and(|v| v.covers(rel_path));
        if skill {
            self.check_skill_target(rel_path)?;
        } else {
            check_patch_path(shield, rel_path)?;
        }
        let (parent_rel, file_name) = rel_path
            .rsplit_once('/')
            .map_or((None, rel_path), |(d, n)| (Some(d), n));
        let mut cur = self.dir(None)?;
        if let Some(dir_rel) = parent_rel {
            let mut accum = String::new();
            for seg in dir_rel.split('/') {
                if !accum.is_empty() {
                    accum.push('/');
                }
                accum.push_str(seg);
                if skill {
                    check_ide_path(shield, &accum, true)?;
                } else {
                    check_shield(shield, &accum, true)?;
                }
                match open(&cur, seg, OFlag::O_DIRECTORY) {
                    Ok(next) => cur = next,
                    Err(Error::Rpc(ErrorCode::NotFound)) => {
                        match mkdirat(&cur, seg, Mode::from_bits_truncate(0o755)) {
                            Ok(()) | Err(Errno::EEXIST) => {}
                            Err(_) => return Err(Error::Denied),
                        }
                        sync_dir_best_effort(&cur)?;
                        cur = open(&cur, seg, OFlag::O_DIRECTORY)?;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok((cur, file_name))
    }

    fn inspect_live_state(
        &self,
        rel_path: &str,
        limit: usize,
    ) -> Result<Option<(String, u64, u64)>> {
        let (parent_rel, file_name) = rel_path
            .rsplit_once('/')
            .map_or((None, rel_path), |(d, n)| (Some(d), n));
        let parent_fd = match self.dir(parent_rel) {
            Ok(fd) => fd,
            Err(Error::Rpc(ErrorCode::NotFound)) => return Ok(None),
            Err(e) => return Err(e),
        };
        read_optional_file_pinned(&parent_fd, file_name, limit)
    }

    /// Reads a managed workspace file under ONE unified lease + idempotent recovery (`INV-ADE-05`).
    #[cfg(test)]
    pub fn read_managed_text(&self, rel_path: &str, journal_dir: &Path) -> Result<Option<String>> {
        self.read_patch_text(rel_path, journal_dir, None)
    }
    pub(in crate::transport::wire) fn read_patch_text(
        &self,
        rel_path: &str,
        journal_dir: &Path,
        permit: Option<&hex_core::patch_engine::SkillWriteGrant>,
    ) -> Result<Option<String>> {
        let _lease = self.acquire_write_lease()?;
        if matches!(
            self.recover_journal_locked(journal_dir)?,
            RecoveryOutcome::PausedConflict { .. }
        ) {
            return Err(Error::Stale);
        }
        let shield = self.shield()?;
        if permit.is_some_and(|p| p.covers(rel_path))
            && hex_core::privacy_shield::is_safe_workspace_skill_path(rel_path, false)
        {
            self.check_skill_target(rel_path)?;
        } else {
            check_ancestors_shield(&shield, rel_path)?;
            check_shield(&shield, rel_path, false)?;
        }
        Ok(self
            .inspect_live_state(rel_path, HUNK_LIMIT)?
            .map(|(t, _, _)| t))
    }

    /// Idempotent crash recovery for a workspace patch journal (`INV-ADE-05`).
    #[cfg(test)]
    pub fn recover_patch_journal(&self, journal_dir: &Path) -> Result<RecoveryOutcome> {
        let _lease = self.acquire_write_lease()?;
        self.recover_journal_locked(journal_dir)
    }

    fn recover_journal_locked(&self, journal_dir: &Path) -> Result<RecoveryOutcome> {
        let Some(mut journal) = read_journal(journal_dir, &self.directory)? else {
            return Ok(RecoveryOutcome::Clean);
        };
        if journal.phase == JournalPhase::PausedConflict {
            return Ok(RecoveryOutcome::PausedConflict {
                backups: journal.conflict_backups,
            });
        }
        if journal.phase == JournalPhase::Prepared {
            remove_journal(journal_dir, &self.directory)?;
            return Ok(RecoveryOutcome::RolledBack);
        }
        let shield = self.shield()?;
        let mut any_post = false;
        let mut drift_indices = Vec::new();
        let mut need_publish = Vec::new();
        for (idx, entry) in journal.entries.iter().enumerate() {
            let live = self.inspect_live_state(&entry.rel_path, HUNK_LIMIT)?;
            let live_sha = live.as_ref().map(|(t, _, _)| sha(t));
            let matches_pre = live_sha == entry.pre_sha256;
            let matches_post = live_sha == entry.post_sha256;
            if matches_post {
                any_post = true;
            } else if matches_pre {
                need_publish.push(idx);
            } else {
                drift_indices.push(idx);
            }
        }
        if !drift_indices.is_empty() {
            let mut backups = journal.conflict_backups.clone();
            for idx in drift_indices {
                let entry = &journal.entries[idx];
                if let Some(post) = &entry.post_content {
                    let saved = save_conflict_candidate(
                        journal_dir,
                        &journal.receipt[..12],
                        &entry.rel_path,
                        post.as_bytes(),
                    )?;
                    let s = saved.to_string_lossy().into_owned();
                    if !backups.contains(&s) {
                        backups.push(s);
                    }
                }
            }
            journal.phase = JournalPhase::PausedConflict;
            journal.conflict_backups = backups.clone();
            let raw = serde_json::to_vec(&journal).map_err(|_| Error::Invalid)?;
            write_atomic_private_file(journal_dir, &journal_filename(&self.directory), &raw)?;
            return Ok(RecoveryOutcome::PausedConflict { backups });
        }
        if !any_post {
            remove_journal(journal_dir, &self.directory)?;
            return Ok(RecoveryOutcome::RolledBack);
        }
        // An interrupted grant cannot authorize a new skill write on restart.
        if need_publish.iter().any(|i| {
            hex_core::privacy_shield::is_safe_workspace_skill_path(
                &journal.entries[*i].rel_path,
                false,
            )
        }) {
            return Ok(RecoveryOutcome::PausedConflict {
                backups: journal.conflict_backups,
            });
        }
        for idx in need_publish {
            let entry = &journal.entries[idx];
            self.publish_journal_entry(&shield, entry, None)?;
        }
        remove_journal(journal_dir, &self.directory)?;
        Ok(RecoveryOutcome::RolledForward)
    }

    fn publish_journal_entry(
        &self,
        shield: &hex_core::PrivacyShield,
        entry: &JournalEntry,
        verified: Option<&VerifiedSkillWriteSet<'_>>,
    ) -> Result<()> {
        let skill = hex_core::privacy_shield::is_safe_workspace_skill_path(&entry.rel_path, false);
        if skill {
            require(verified.is_some_and(|v| v.covers(&entry.rel_path)))?;
            self.check_skill_target(&entry.rel_path)?;
        }
        match entry.op.as_str() {
            "create" => {
                let text = entry.post_content.as_deref().ok_or(Error::Invalid)?;
                let (parent, name) = self.patch_parents(&entry.rel_path, shield, verified)?;
                let temp = format!(".hex-batch-{}", fresh());
                let mut f = open(
                    &parent,
                    &temp,
                    OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL,
                )?;
                f.write_all(text.as_bytes())?;
                f.sync_all()?;
                drop(f);
                let linked = linkat(&parent, temp.as_str(), &parent, name, AtFlags::empty());
                let _ = unlinkat(&parent, temp.as_str(), UnlinkatFlags::NoRemoveDir);
                linked.map_err(|_| Error::Stale)?;
                sync_dir_best_effort(&parent)?;
            }
            "modify" => {
                let text = entry.post_content.as_deref().ok_or(Error::Invalid)?;
                let (parent, name) = self.parent(&entry.rel_path)?;
                let temp = format!(".hex-batch-{}", fresh());
                let mut f = open(
                    &parent,
                    &temp,
                    OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL,
                )?;
                if let Ok(existing) = open(&parent, name, OFlag::O_RDONLY)
                    && let Ok(meta) = existing.metadata()
                {
                    let _ = f.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777));
                }
                f.write_all(text.as_bytes())?;
                f.sync_all()?;
                drop(f);
                if renameat(&parent, temp.as_str(), &parent, name).is_err() {
                    let _ = unlinkat(&parent, temp.as_str(), UnlinkatFlags::NoRemoveDir);
                    return Err(Error::Stale);
                }
                sync_dir_best_effort(&parent)?;
            }
            "delete" => {
                let (parent, name) = self.parent(&entry.rel_path)?;
                let st = fstatat(&parent, name, AtFlags::AT_SYMLINK_NOFOLLOW)
                    .map_err(|_| Error::Stale)?;
                let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
                if kind != SFlag::S_IFREG || st.st_nlink != 1 {
                    return Err(Error::Denied);
                }
                unlinkat(&parent, name, UnlinkatFlags::NoRemoveDir).map_err(|_| Error::Stale)?;
                sync_dir_best_effort(&parent)?;
            }
            _ => return Err(Error::Invalid),
        }
        Ok(())
    }

    /// Executes a transactional multi-file patch batch (`create` / `modify` / `delete`,
    /// `1..=16` files) with full-batch preflight, shared exclusive write lease,
    /// crash-recoverable journal, and external-conflict preservation (`INV-ADE-04`, `INV-ADE-05`).
    #[cfg(test)]
    pub fn execute_patch_batch(
        &self,
        mode: hex_core::SessionPermissionMode,
        approval: hex_core::patch_engine::PatchApproval,
        redactor: &hex_core::SecretRedactor,
        ops: &[BatchFileOp],
        opts: &BatchExecOptions,
    ) -> Result<BatchCommitResult> {
        self.execute_verified_batch(mode, approval, redactor, ops, opts, None)
    }
    pub(in crate::transport::wire) fn patch_context(
        &self,
        ops: &[BatchFileOp],
        turn: &TurnId,
        call: &str,
    ) -> hex_core::ContentDigest {
        hex_core::sha256(
            format!(
                "{:?}",
                (
                    &self.session,
                    &self.scope,
                    &self.generation,
                    &self.directory,
                    turn,
                    call,
                    ops
                )
            )
            .as_bytes(),
        )
    }
    pub(in crate::transport::wire) fn execute_verified_batch(
        &self,
        mode: hex_core::SessionPermissionMode,
        approval: hex_core::patch_engine::PatchApproval,
        redactor: &hex_core::SecretRedactor,
        ops: &[BatchFileOp],
        opts: &BatchExecOptions,
        grant: Option<(hex_core::patch_engine::SkillWriteGrant, &TurnId, &str)>,
    ) -> Result<BatchCommitResult> {
        let (permit, verified) = if let Some((proof, turn, call)) = grant {
            let paths = ops.iter().map(BatchFileOp::rel_path).collect::<Vec<_>>();
            require(proof.matches(self.patch_context(ops, turn, call), &paths))?;
            (Some(proof), Some(VerifiedSkillWriteSet(paths)))
        } else {
            (None, None)
        };
        if mode == hex_core::SessionPermissionMode::ReadOnlyPlan {
            return Err(Error::Denied);
        }
        if ops.is_empty() || ops.len() > hex_core::patch_engine::MAX_PATCH_FILES {
            return Err(Error::Invalid);
        }
        let shield = self.shield()?;
        if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
            return Err(Error::Denied);
        }
        // Phase 0: Full-batch preflight BEFORE any mutation or lease acquisition.
        let mut pre_snapshots: Vec<Option<(String, u64, u64)>> = Vec::with_capacity(ops.len());
        for op in ops {
            let rel = op.rel_path();
            if verified.as_ref().is_some_and(|v| v.covers(rel)) {
                self.check_skill_target(rel)?;
            } else {
                check_patch_path(&shield, rel)?;
            }
            let live = self.inspect_live_state(rel, HUNK_LIMIT)?;
            match op {
                BatchFileOp::Create { content, .. } => {
                    if live.is_some() {
                        return Err(Error::Stale);
                    }
                    content_bounded_workspace_source(content, HUNK_LIMIT)?;
                }
                BatchFileOp::Modify { .. } => {
                    if live.is_none() {
                        return Err(Error::Rpc(ErrorCode::NotFound));
                    }
                }
                BatchFileOp::Delete { .. } => {
                    if live.is_none() {
                        return Err(Error::Rpc(ErrorCode::NotFound));
                    }
                }
            }
            pre_snapshots.push(live);
        }
        let patch_files: Vec<hex_core::patch_engine::PatchFile<'_>> = ops
            .iter()
            .zip(pre_snapshots.iter())
            .map(|(op, snap)| {
                let current = snap.as_ref().map(|(t, _, _)| t.as_str());
                let patch_op = match op {
                    BatchFileOp::Create { content, .. } => {
                        hex_core::patch_engine::PatchOp::Create(content.as_str())
                    }
                    BatchFileOp::Modify { hunks, .. } => hex_core::patch_engine::PatchOp::Modify {
                        base: current.unwrap_or(""),
                        hunks: hunks.as_slice(),
                    },
                    BatchFileOp::Delete { .. } => hex_core::patch_engine::PatchOp::Delete {
                        base: current.unwrap_or(""),
                    },
                };
                hex_core::patch_engine::PatchFile {
                    path: op.rel_path(),
                    op: patch_op,
                    current,
                    approval,
                }
            })
            .collect();
        let prepared = hex_core::patch_engine::preflight_authorized_batch(
            mode,
            &shield,
            redactor,
            &patch_files,
            None,
            permit,
        )
        .map_err(|e| match e {
            hex_core::patch_engine::BatchError::Permission
            | hex_core::patch_engine::BatchError::Privacy(_)
            | hex_core::patch_engine::BatchError::ProtectedPath => Error::Denied,
            hex_core::patch_engine::BatchError::Conflict => Error::Stale,
            _ => Error::Invalid,
        })?;
        for ch in &prepared.changes {
            if let Some(text) = &ch.content
                && text.len() > HUNK_LIMIT
            {
                return Err(Error::Invalid);
            }
        }
        let receipt_hex = prepared.receipt.to_hex();
        let journal_dir = opts
            .journal_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("hex-patch-journals"));
        ensure_private_dir(&journal_dir)?;

        // Phase 1: Acquire shared exclusive workspace write lease & verify no prior conflict.
        let _lease = self.acquire_write_lease()?;
        if matches!(
            self.recover_journal_locked(&journal_dir)?,
            RecoveryOutcome::PausedConflict { .. }
        ) {
            return Err(Error::Stale);
        }

        // Re-verify live states under lease before journaling.
        let mut entries = Vec::with_capacity(ops.len());
        let mut applied_files = Vec::with_capacity(ops.len());
        for (idx, op) in ops.iter().enumerate() {
            let rel = op.rel_path();
            let live = self.inspect_live_state(rel, HUNK_LIMIT)?;
            let expected_pre = pre_snapshots[idx].as_ref().map(|(t, _, _)| t.as_str());
            if live.as_ref().map(|(t, _, _)| t.as_str()) != expected_pre {
                if let Some(ch) = prepared.changes.iter().find(|c| c.path == rel)
                    && let Some(post) = &ch.content
                {
                    let _ = save_conflict_candidate(
                        &journal_dir,
                        &receipt_hex[..12],
                        rel,
                        post.as_bytes(),
                    );
                }
                return Err(Error::Stale);
            }
            let post_content = prepared
                .changes
                .iter()
                .find(|c| c.path == rel)
                .map(|c| c.content.clone())
                .unwrap_or_else(|| match op {
                    BatchFileOp::Create { content, .. } => Some(content.clone()),
                    BatchFileOp::Modify { .. } => expected_pre.map(str::to_owned),
                    BatchFileOp::Delete { .. } => None,
                });
            let (op_name, added, removed) = match op {
                BatchFileOp::Create { content, .. } => {
                    ("create", content.lines().count() as u32, 0)
                }
                BatchFileOp::Modify { hunks, .. } => {
                    let mut a = 0u32;
                    let mut r = 0u32;
                    for h in hunks {
                        let common = h
                            .old_lines
                            .iter()
                            .filter(|l| h.new_lines.contains(l))
                            .count();
                        a = a.saturating_add(h.new_lines.len().saturating_sub(common) as u32);
                        r = r.saturating_add(h.old_lines.len().saturating_sub(common) as u32);
                    }
                    ("modify", a, r)
                }
                BatchFileOp::Delete { .. } => (
                    "delete",
                    0,
                    expected_pre.map_or(0, |t| t.lines().count() as u32),
                ),
            };
            let post_sha256 = post_content.as_deref().map(sha);
            entries.push(JournalEntry {
                rel_path: rel.to_owned(),
                op: op_name.to_owned(),
                pre_content: live.as_ref().map(|(t, _, _)| t.clone()),
                pre_sha256: live.as_ref().map(|(t, _, _)| sha(t)),
                pre_dev_ino: live.as_ref().map(|(_, d, i)| (*d, *i)),
                post_content,
                post_sha256: post_sha256.clone(),
            });
            applied_files.push(BatchAppliedFile {
                rel_path: rel.to_owned(),
                op: op_name.to_owned(),
                sha256: post_sha256,
                added,
                removed,
            });
        }

        // Prefer publishing authorized skills before ordinary recoverable writes.
        entries.sort_by_key(|e| {
            !hex_core::privacy_shield::is_safe_workspace_skill_path(&e.rel_path, false)
        });
        // Phase 2: Persist crash-recoverable Prepared journal.
        let mut journal = PatchJournal {
            receipt: receipt_hex.clone(),
            workspace_directory: self.directory.clone(),
            phase: JournalPhase::Prepared,
            entries,
            conflict_backups: Vec::new(),
        };
        let j_name = journal_filename(&self.directory);
        let raw = serde_json::to_vec(&journal).map_err(|_| Error::Invalid)?;
        write_atomic_private_file(&journal_dir, &j_name, &raw)?;
        #[cfg(test)]
        if opts.crash_point == Some(BatchCrashPoint::AfterJournalPrepared) {
            return Err(Error::OutcomeUnknown);
        }

        // Phase 3: Advance journal to Publishing & publish atomically.
        journal.phase = JournalPhase::Publishing;
        let raw_pub = serde_json::to_vec(&journal).map_err(|_| Error::Invalid)?;
        write_atomic_private_file(&journal_dir, &j_name, &raw_pub)?;

        let mut published_idx = 0usize;
        for entry in &journal.entries {
            // Re-verify target right before publishing each entry.
            let live = self.inspect_live_state(&entry.rel_path, HUNK_LIMIT)?;
            let live_sha = live.as_ref().map(|(t, _, _)| sha(t));
            let live_dev_ino = live.as_ref().map(|(_, d, i)| (*d, *i));
            if live_sha != entry.pre_sha256 || live_dev_ino != entry.pre_dev_ino {
                if let Some(post) = &entry.post_content {
                    let saved = save_conflict_candidate(
                        &journal_dir,
                        &receipt_hex[..12],
                        &entry.rel_path,
                        post.as_bytes(),
                    )?;
                    journal
                        .conflict_backups
                        .push(saved.to_string_lossy().into_owned());
                }
                journal.phase = JournalPhase::PausedConflict;
                let raw_c = serde_json::to_vec(&journal).map_err(|_| Error::Invalid)?;
                let _ = write_atomic_private_file(&journal_dir, &j_name, &raw_c);
                return Err(Error::Stale);
            }
            self.publish_journal_entry(&shield, entry, verified.as_ref())?;
            published_idx += 1;
            #[cfg(test)]
            if let Some(BatchCrashPoint::MidPublish { after_files }) = opts.crash_point
                && published_idx == after_files
            {
                return Err(Error::OutcomeUnknown);
            }
        }
        let _ = published_idx;
        #[cfg(test)]
        if opts.crash_point == Some(BatchCrashPoint::BeforeJournalCleanup) {
            return Err(Error::OutcomeUnknown);
        }

        // Phase 4: Remove journal on commit completion.
        remove_journal(&journal_dir, &self.directory)?;
        Ok(BatchCommitResult {
            receipt: receipt_hex,
            applied_files,
        })
    }

    /// Reads a bounded chunk (`max_bytes <= 32 KiB`, file `<= 2 MiB`) from a bound workspace
    /// file under the unified workspace lease with snapshot consistency (`P0-10`, `INV-ADE-05, 26`).
    #[cfg(test)]
    pub fn read_file_chunk(
        &self,
        rel_path: &str,
        offset_bytes: u64,
        max_bytes: u32,
    ) -> Result<QueryResponse> {
        self.read_file_chunk_with_journal_for_reader(
            uuid::Uuid::nil(),
            rel_path,
            offset_bytes,
            max_bytes,
            None,
        )
    }

    #[cfg(test)]
    pub fn read_file_chunk_for_reader(
        &self,
        reader_id: uuid::Uuid,
        rel_path: &str,
        offset_bytes: u64,
        max_bytes: u32,
    ) -> Result<QueryResponse> {
        self.read_file_chunk_with_journal_for_reader(
            reader_id,
            rel_path,
            offset_bytes,
            max_bytes,
            None,
        )
    }

    #[cfg(test)]
    pub fn read_file_chunk_with_journal(
        &self,
        rel_path: &str,
        offset_bytes: u64,
        max_bytes: u32,
        journal_dir: Option<&Path>,
    ) -> Result<QueryResponse> {
        self.read_file_chunk_with_journal_for_reader(
            uuid::Uuid::nil(),
            rel_path,
            offset_bytes,
            max_bytes,
            journal_dir,
        )
    }

    pub fn read_file_chunk_with_journal_for_reader(
        &self,
        reader_id: uuid::Uuid,
        rel_path: &str,
        offset_bytes: u64,
        max_bytes: u32,
        journal_dir: Option<&Path>,
    ) -> Result<QueryResponse> {
        let _lease = self.acquire_write_lease()?;
        if let Some(dir) = journal_dir
            && matches!(
                self.recover_journal_locked(dir)?,
                RecoveryOutcome::PausedConflict { .. }
            )
        {
            return Err(Error::Stale);
        }
        self.read_file_chunk_locked(rel_path, offset_bytes, max_bytes, Some(reader_id))
    }

    fn read_file_chunk_locked(
        &self,
        rel_path: &str,
        offset_bytes: u64,
        max_bytes: u32,
        track_reader: Option<uuid::Uuid>,
    ) -> Result<QueryResponse> {
        valid((1..=MAX_FILE_CHUNK_BYTES).contains(&max_bytes))?;
        let shield = self.shield()?;
        check_ide_path(&shield, rel_path, false)?;
        let (parent, name) = self.parent(rel_path)?;
        let mut file = open(&parent, name, OFlag::O_RDONLY)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(Error::Denied);
        }
        let total = meta.len();
        if total > MAX_CHUNKED_FILE_BYTES || offset_bytes > total {
            return Err(Error::Invalid);
        }
        let mut full = Vec::with_capacity(total as usize);
        (&mut file)
            .take(MAX_CHUNKED_FILE_BYTES + 1)
            .read_to_end(&mut full)?;
        if full.len() as u64 != total || full.len() as u64 > MAX_CHUNKED_FILE_BYTES {
            return Err(Error::Invalid);
        }
        let full_text = std::str::from_utf8(&full).map_err(|_| Error::Invalid)?;
        hex_core::SecretRedactor::new()
            .inspect_workspace_source(full_text)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        let digest = sha_bytes(&full);
        let start = usize::try_from(offset_bytes).map_err(|_| Error::Invalid)?;
        let end = (start.saturating_add(max_bytes as usize)).min(full.len());
        let eof = end == full.len();
        if let Some(reader_id) = track_reader {
            shared_chunked_uploads().verify_or_bind_read_snapshot(
                ReadSnapshotKey {
                    reader_id,
                    session_id: self.session.clone(),
                    scope_id: self.scope.clone(),
                    rel_path: rel_path.to_owned(),
                },
                offset_bytes,
                ReadSnapshot {
                    total_bytes: total,
                    sha256: digest.clone(),
                    dev: meta.dev(),
                    ino: meta.ino(),
                },
                eof,
            )?;
        }
        let slice = &full[start..end];
        let chunk_base64 = if slice.is_empty() {
            String::new()
        } else {
            crate::assets::chunks::base64(slice)?
        };
        let resp = QueryResponse::WorkspaceFileChunk {
            session_id: self.session.clone(),
            workspace_scope_id: self.scope.clone(),
            rel_path: rel_path.to_owned(),
            chunk_base64,
            offset_bytes: safe(offset_bytes)?,
            chunk_bytes: slice.len() as u32,
            total_bytes: safe(total)?,
            sha256: Sha256Hex::new(digest),
            eof,
        };
        let probe_frame = ServerFrame::QueryResult {
            request_id: RequestId::new("r".repeat(64)),
            result: resp.clone(),
        };
        validate_uds_frame_size(&probe_frame)?;
        Ok(resp)
    }
}

/// Orthogonal wire entry point for `Q::ReadWorkspaceFileChunk` dispatched from `wire/mod.rs` (`P0-10`).
pub(in crate::transport::wire) fn chunked_query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    let Q::ReadWorkspaceFileChunk {
        session_id,
        workspace_scope_id,
        rel_path,
        offset_bytes,
        max_bytes,
    } = q
    else {
        return Err(Error::Invalid);
    };
    let root = Root::load(k, s, session_id, workspace_scope_id)?;
    let r_chk = root.clone();
    k.store.db.call(move |db| r_chk.check(db))?;
    let journal_dir = crate::upgrade::data_root(&k.store.root).join("patch-journals");
    root.read_file_chunk_with_journal_for_reader(
        s.subject(),
        &rel_path,
        offset_bytes.get(),
        max_bytes,
        Some(&journal_dir),
    )
}

/// Orthogonal wire entry point for three-phase 2 MiB IDE writes dispatched from `wire/mod.rs` (`P0-10`).
pub(in crate::transport::wire) fn chunked_command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    match c {
        C::BeginWorkspaceFileWrite {
            session_id,
            workspace_scope_id,
            rel_path,
            total_bytes,
            expected_sha256,
        } => {
            let root = Root::load(k, s, session_id.clone(), workspace_scope_id)?;
            let check_root = root.clone();
            let check_sid = session_id.clone();
            k.store.db.call(move |db| {
                check_root.check(db)?;
                context::writable(db, &check_sid)?;
                turns::scope_activity(db, &check_root.scope)?.check(false)?;
                if turns::approval::effective_session_permission(db, &check_sid)?
                    == hex_core::SessionPermissionMode::ReadOnlyPlan
                {
                    return Err(Error::Denied);
                }
                shared_chunked_uploads().begin(
                    session_id,
                    &root,
                    &rel_path,
                    total_bytes.get(),
                    expected_sha256,
                    now()?.get(),
                )
            })
        }
        C::AppendWorkspaceFileChunk {
            session_id,
            upload_id,
            offset_bytes,
            chunk_base64,
        } => {
            let sid_chk = session_id.clone();
            k.store.db.call(move |db| {
                context::writable(db, &sid_chk)?;
                if turns::approval::effective_session_permission(db, &sid_chk)?
                    == hex_core::SessionPermissionMode::ReadOnlyPlan
                {
                    return Err(Error::Denied);
                }
                Ok(())
            })?;
            shared_chunked_uploads().append(
                &session_id,
                &upload_id,
                offset_bytes.get(),
                &chunk_base64,
                now()?.get(),
            )
        }
        C::CommitWorkspaceFileWrite {
            session_id,
            upload_id,
            expected_sha256,
            content_sha256,
        } => {
            let _admission = k
                .store
                .scm
                .admission
                .try_read()
                .map_err(|_| Error::Denied)?;
            let sid_lookup = session_id.clone();
            let scope = k.store.db.call(move |db| {
                context::writable(db, &sid_lookup)?;
                let sum = SessionSummary::get(db, &sid_lookup)?;
                sum.workspace.scope_id().cloned().ok_or(Error::Denied)
            })?;
            let root = Root::load(k, s, session_id.clone(), scope)?;
            let r_chk = root.clone();
            let conflict_dir = crate::upgrade::data_root(&k.store.root).join("ide-conflicts");
            // Serialize the final checks and replacement with turn admission.
            let result = k.store.db.call(move |db| {
                r_chk.check(db)?;
                context::writable(db, &session_id)?;
                turns::scope_activity(db, &r_chk.scope)?.check(false)?;
                if turns::approval::effective_session_permission(db, &session_id)?
                    == hex_core::SessionPermissionMode::ReadOnlyPlan
                {
                    return Err(Error::Denied);
                }
                shared_chunked_uploads().commit_with_conflict_dir(ChunkedCommitRequest {
                    session_id: &session_id,
                    root: &r_chk,
                    upload_id: &upload_id,
                    expected_sha256,
                    content_sha256: &content_sha256,
                    conflict_dir: &conflict_dir,
                    now_ms: now()?.get(),
                })
            })?;
            if let A::WorkspaceFileWriteCommitted { rel_path, .. } = &result {
                p2::verify_write(k, root, rel_path);
            }
            Ok(result)
        }
        _ => Err(Error::Invalid),
    }
}

/// Validates that a serialized server wire frame does not exceed `MAX_UDS_FRAME_BYTES` (`65,536 B`).
pub fn validate_uds_frame_size(frame: &ServerFrame) -> Result<usize> {
    let len = serde_json::to_vec(frame).map_err(|_| Error::Invalid)?.len();
    if len > MAX_UDS_FRAME_BYTES {
        return Err(Error::Rpc(ErrorCode::InvalidFrame));
    }
    Ok(len)
}

const MAX_STAGED_UPLOADS: usize = 8;
const MAX_TOTAL_STAGED_BYTES: u64 = 4 * 1024 * 1024;
const UPLOAD_TTL_MS: u64 = 300_000;

struct StagedUpload {
    session_id: SessionId,
    scope_id: WorkspaceScopeId,
    directory: String,
    rel_path: String,
    expected_sha256: Option<Sha256Hex>,
    total_bytes: u64,
    next_offset: u64,
    expires_at_ms: u64,
    buffer: Vec<u8>,
}

/// Bounded session-bound staging store for three-phase 2 MiB IDE chunked writes
/// (`BeginWorkspaceFileWrite` -> `AppendWorkspaceFileChunk` -> `CommitWorkspaceFileWrite`).
#[derive(Default)]
pub struct ChunkedUploadStore {
    inner: Mutex<ChunkedUploadState>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ReadSnapshotKey {
    reader_id: uuid::Uuid,
    session_id: SessionId,
    scope_id: WorkspaceScopeId,
    rel_path: String,
}

#[derive(Clone, PartialEq, Eq)]
struct ReadSnapshot {
    total_bytes: u64,
    sha256: String,
    dev: u64,
    ino: u64,
}

const MAX_READ_SNAPSHOTS: usize = 128;

#[derive(Default)]
struct ChunkedUploadState {
    uploads: HashMap<WorkspaceUploadId, StagedUpload>,
    conflict_backups: HashMap<WorkspaceUploadId, PathBuf>,
    read_snapshots: HashMap<ReadSnapshotKey, ReadSnapshot>,
}

/// Shared process-wide chunked upload store consumable by B4 `transport/wire/mod.rs`.
pub fn shared_chunked_uploads() -> &'static ChunkedUploadStore {
    static STORE: OnceLock<ChunkedUploadStore> = OnceLock::new();
    STORE.get_or_init(ChunkedUploadStore::default)
}

/// Parameters for committing a staged 2 MiB chunked IDE file write (`INV-ADE-26`, `INV-ADE-27`).
pub struct ChunkedCommitRequest<'a> {
    pub session_id: &'a SessionId,
    pub root: &'a Root,
    pub upload_id: &'a WorkspaceUploadId,
    pub expected_sha256: Option<Sha256Hex>,
    pub content_sha256: &'a Sha256Hex,
    pub conflict_dir: &'a Path,
    pub now_ms: u64,
}

impl ChunkedUploadStore {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.inner.lock().map_or(0, |s| s.uploads.len())
    }

    pub fn cleanup_session(&self, session_id: &SessionId) {
        if let Ok(mut state) = self.inner.lock() {
            state.uploads.retain(|_, u| &u.session_id != session_id);
            state
                .read_snapshots
                .retain(|k, _| &k.session_id != session_id);
        }
    }

    pub fn cleanup_workspace(&self, scope_id: &WorkspaceScopeId) {
        if let Ok(mut state) = self.inner.lock() {
            state.uploads.retain(|_, u| &u.scope_id != scope_id);
            state.read_snapshots.retain(|k, _| &k.scope_id != scope_id);
        }
    }

    fn verify_or_bind_read_snapshot(
        &self,
        key: ReadSnapshotKey,
        offset_bytes: u64,
        current: ReadSnapshot,
        eof: bool,
    ) -> Result<()> {
        let mut state = self.inner.lock().map_err(|_| Error::Stopped)?;
        if offset_bytes == 0 {
            if eof {
                state.read_snapshots.remove(&key);
            } else {
                if state.read_snapshots.len() >= MAX_READ_SNAPSHOTS
                    && !state.read_snapshots.contains_key(&key)
                {
                    state.read_snapshots.clear();
                }
                state.read_snapshots.insert(key, current);
            }
            return Ok(());
        }
        // Fail-closed (`INV-ADE-26`): any `offset > 0` read MUST match an active snapshot
        // bound by this reader at `offset == 0`. Missing (never bound, EOF-cleaned, or
        // capacity-evicted) or drifted snapshots MUST fail closed with `Error::Stale`.
        let Some(bound) = state.read_snapshots.get(&key) else {
            return Err(Error::Stale);
        };
        if *bound != current {
            state.read_snapshots.remove(&key);
            return Err(Error::Stale);
        }
        if eof {
            state.read_snapshots.remove(&key);
        }
        Ok(())
    }

    pub fn purge_expired(&self, now_ms: u64) {
        if let Ok(mut state) = self.inner.lock() {
            state.uploads.retain(|_, u| u.expires_at_ms > now_ms);
        }
    }

    #[cfg(test)]
    pub fn conflict_backup_for(&self, upload_id: &WorkspaceUploadId) -> Option<PathBuf> {
        self.inner
            .lock()
            .ok()
            .and_then(|s| s.conflict_backups.get(upload_id).cloned())
    }

    pub fn begin(
        &self,
        session_id: SessionId,
        root: &Root,
        rel_path: &str,
        total_bytes: u64,
        expected_sha256: Option<Sha256Hex>,
        now_ms: u64,
    ) -> Result<CommandResponse> {
        if root.session != session_id {
            return Err(Error::Denied);
        }
        if total_bytes > MAX_CHUNKED_FILE_BYTES {
            return Err(Error::Invalid);
        }
        if rel_path == ".hexignore"
            || rel_path
                .split('/')
                .any(|seg| seg.eq_ignore_ascii_case(".git"))
        {
            return Err(Error::Denied);
        }
        let shield = root.shield()?;
        check_ide_path(&shield, rel_path, false)?;

        let mut state = self.inner.lock().map_err(|_| Error::Stopped)?;
        state.uploads.retain(|_, u| u.expires_at_ms > now_ms);
        let staged_total: u64 = state.uploads.values().map(|u| u.total_bytes).sum();
        if state.uploads.len() >= MAX_STAGED_UPLOADS
            || staged_total.saturating_add(total_bytes) > MAX_TOTAL_STAGED_BYTES
        {
            return Err(Error::Rpc(ErrorCode::QuotaExhausted));
        }
        let upload_id = WorkspaceUploadId::new(fresh());
        let expires_at_ms = now_ms.saturating_add(UPLOAD_TTL_MS);
        state.uploads.insert(
            upload_id.clone(),
            StagedUpload {
                session_id,
                scope_id: root.scope.clone(),
                directory: root.directory.clone(),
                rel_path: rel_path.to_owned(),
                expected_sha256,
                total_bytes,
                next_offset: 0,
                expires_at_ms,
                buffer: Vec::with_capacity(total_bytes.min(65_536) as usize),
            },
        );
        Ok(CommandResponse::WorkspaceFileWriteBegun {
            upload_id,
            max_chunk_bytes: MAX_FILE_CHUNK_BYTES,
            expires_at_ms: safe(expires_at_ms)?,
        })
    }

    pub fn append(
        &self,
        session_id: &SessionId,
        upload_id: &WorkspaceUploadId,
        offset_bytes: u64,
        chunk_base64: &str,
        now_ms: u64,
    ) -> Result<CommandResponse> {
        if chunk_base64.is_empty() || chunk_base64.len() > MAX_FILE_CHUNK_BASE64_BYTES {
            return Err(Error::Invalid);
        }
        let decoded = crate::assets::chunks::decode_base64(chunk_base64)?;
        if decoded.is_empty() || decoded.len() as u32 > MAX_FILE_CHUNK_BYTES {
            return Err(Error::Invalid);
        }
        let mut state = self.inner.lock().map_err(|_| Error::Stopped)?;
        state.uploads.retain(|_, u| u.expires_at_ms > now_ms);
        let upload = state
            .uploads
            .get_mut(upload_id)
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        if &upload.session_id != session_id {
            return Err(Error::Denied);
        }
        if offset_bytes != upload.next_offset {
            return Err(Error::Invalid);
        }
        let new_end = upload
            .next_offset
            .checked_add(decoded.len() as u64)
            .ok_or(Error::Invalid)?;
        if new_end > upload.total_bytes {
            return Err(Error::Invalid);
        }
        upload.buffer.extend_from_slice(&decoded);
        upload.next_offset = new_end;
        Ok(CommandResponse::WorkspaceFileChunkAppended {
            upload_id: upload_id.clone(),
            received_bytes: safe(new_end)?,
        })
    }

    pub fn commit_with_conflict_dir(
        &self,
        req: ChunkedCommitRequest<'_>,
    ) -> Result<CommandResponse> {
        let (rel_path, begin_expected_sha256, buffer) = {
            let mut state = self.inner.lock().map_err(|_| Error::Stopped)?;
            state.uploads.retain(|_, u| u.expires_at_ms > req.now_ms);
            let Some(existing) = state.uploads.get(req.upload_id) else {
                return Err(Error::Rpc(ErrorCode::NotFound));
            };
            if &existing.session_id != req.session_id
                || existing.scope_id != req.root.scope
                || existing.directory != req.root.directory
                || req.root.session != *req.session_id
            {
                return Err(Error::Denied);
            }
            if existing.next_offset != existing.total_bytes {
                return Err(Error::Invalid);
            }
            (
                existing.rel_path.clone(),
                existing.expected_sha256.clone(),
                existing.buffer.clone(),
            )
        };
        let retire_invalid = |store: &Self| {
            if let Ok(mut st) = store.inner.lock() {
                st.uploads.remove(req.upload_id);
            }
        };
        let actual_digest = sha_bytes(&buffer);
        if actual_digest != req.content_sha256.as_str() {
            retire_invalid(self);
            return Err(Error::Invalid);
        }
        let Ok(text) = String::from_utf8(buffer) else {
            retire_invalid(self);
            return Err(Error::Invalid);
        };
        if let Err(err) = content_bounded_workspace_source(&text, MAX_CHUNKED_FILE_BYTES as usize) {
            retire_invalid(self);
            return Err(err);
        }
        let shield = req.root.shield()?;
        if let Err(err) = check_ide_path(&shield, &rel_path, false) {
            retire_invalid(self);
            return Err(err);
        }

        // Hold the workspace write lease across conflict preservation & atomic publish;
        // NEVER remove staging before either durable conflict backup OR commit succeeds!
        let _lease = req.root.acquire_write_lease()?;
        {
            let state = self.inner.lock().map_err(|_| Error::Stopped)?;
            if !state.uploads.contains_key(req.upload_id) {
                return Err(Error::Rpc(ErrorCode::NotFound));
            }
        }

        let retire_conflict = |store: &Self, body: &str| -> Result<Error> {
            let saved = save_conflict_candidate(
                req.conflict_dir,
                req.upload_id.as_str(),
                &rel_path,
                body.as_bytes(),
            )?;
            let mut st = store.inner.lock().map_err(|_| Error::Stopped)?;
            st.conflict_backups.insert(req.upload_id.clone(), saved);
            st.uploads.remove(req.upload_id);
            Ok(Error::Stale)
        };

        // Immutable Begin CAS baseline (`INV-ADE-26, 27`): Commit may NEVER overwrite,
        // inject, or weaken the `expected_sha256` bound at `BeginWorkspaceFileWrite`.
        if let Some(commit_exp) = &req.expected_sha256 {
            match &begin_expected_sha256 {
                Some(begin_exp) if begin_exp == commit_exp => {}
                _ => return Err(retire_conflict(self, &text)?),
            }
        }
        if let Some(jdir) = req.conflict_dir.parent().map(|p| p.join("patch-journals"))
            && jdir.is_dir()
            && matches!(
                req.root.recover_journal_locked(&jdir)?,
                RecoveryOutcome::PausedConflict { .. }
            )
        {
            return Err(retire_conflict(self, &text)?);
        }
        let skill = hex_core::privacy_shield::is_safe_workspace_skill_path(&rel_path, false);
        let (parent, name) = if begin_expected_sha256.is_some() {
            // A missing ancestor already disproves the baseline. Never create it to check CAS.
            if !skill {
                check_patch_path(&shield, &rel_path)?;
            }
            match req.root.parent(&rel_path) {
                Err(Error::Rpc(ErrorCode::NotFound)) => return Err(retire_conflict(self, &text)?),
                result => result?,
            }
        } else if skill {
            req.root.parent(&rel_path)?
        } else {
            req.root.ensure_parent_dirs(&rel_path, &shield)?
        };

        let existing = read_optional_file_pinned(&parent, name, MAX_CHUNKED_FILE_BYTES as usize);
        let pinned_old = match (&begin_expected_sha256, existing) {
            (Some(exp), Ok(Some((live_text, dev, ino)))) => {
                if sha(&live_text) != exp.as_str() {
                    return Err(retire_conflict(self, &text)?);
                }
                let Ok(f) = open(&parent, name, OFlag::O_RDONLY) else {
                    return Err(retire_conflict(self, &text)?);
                };
                let meta = f.metadata()?;
                if meta.dev() != dev || meta.ino() != ino || meta.nlink() != 1 {
                    return Err(retire_conflict(self, &text)?);
                }
                Some(meta)
            }
            (Some(_), _) => return Err(retire_conflict(self, &text)?),
            (None, Ok(Some(_))) => return Err(retire_conflict(self, &text)?),
            (None, Ok(None)) => None,
            (None, Err(e)) => return Err(e),
        };

        let temp = format!(".hex-ide-{}", fresh());
        let mut staged = open(
            &parent,
            &temp,
            OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL,
        )?;
        if let Some(meta) = &pinned_old {
            let _ = staged.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777));
        }
        staged.write_all(text.as_bytes())?;
        staged.sync_all()?;
        drop(staged);

        if let Some(old_meta) = &pinned_old {
            let live_recheck =
                read_optional_file_pinned(&parent, name, MAX_CHUNKED_FILE_BYTES as usize);
            let still_matches = matches!(
                live_recheck,
                Ok(Some((ref t, dev, ino)))
                    if dev == old_meta.dev()
                        && ino == old_meta.ino()
                        && begin_expected_sha256
                            .as_ref()
                            .is_some_and(|e| sha(t) == e.as_str())
            );
            if !still_matches {
                let _ = unlinkat(&parent, temp.as_str(), UnlinkatFlags::NoRemoveDir);
                return Err(retire_conflict(self, &text)?);
            }
            if renameat(&parent, temp.as_str(), &parent, name).is_err() {
                let _ = unlinkat(&parent, temp.as_str(), UnlinkatFlags::NoRemoveDir);
                return Err(retire_conflict(self, &text)?);
            }
        } else {
            let linked = linkat(&parent, temp.as_str(), &parent, name, AtFlags::empty());
            let _ = unlinkat(&parent, temp.as_str(), UnlinkatFlags::NoRemoveDir);
            if linked.is_err() {
                return Err(retire_conflict(self, &text)?);
            }
        }
        sync_dir_best_effort(&parent)?;
        if let Ok(mut st) = self.inner.lock() {
            st.uploads.remove(req.upload_id);
        }

        Ok(CommandResponse::WorkspaceFileWriteCommitted {
            rel_path,
            sha256: Sha256Hex::new(actual_digest),
            bytes_written: safe(text.len() as u64)?,
        })
    }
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

#[cfg(test)]
mod ade_p0_files_tests {
    use super::*;
    use hex_core::{
        SecretRedactor, SessionPermissionMode as CoreMode,
        patch_engine::{PatchApproval, PatchHunk},
    };
    use std::{fs, sync::Barrier, thread};

    fn test_root(ws: &Path, session_id: SessionId) -> Result<Root> {
        let canon = ws.canonicalize()?;
        let scope_id = crate::memory::WorkspaceScope::resolve(Some(&canon))?
            .id()
            .ok_or(Error::Invalid)?;
        let dir_fp = workspace::fingerprint(&canon)?;
        Root::from_verified(
            session_id,
            WorkspaceScopeId::new(scope_id),
            "gen-1".to_owned(),
            dir_fp,
            canon,
        )
    }

    #[test]
    fn v45_plain_human_and_import_paths_do_not_grant_skill_writes() -> Result<()> {
        let tmp = tempfile::tempdir_in("/private/tmp")?;
        let root = test_root(tmp.path(), SessionId::new(fresh()))?;
        let rel = ".hexagon/skills/fixture/SKILL.md";
        let ops = [BatchFileOp::Create {
            rel_path: rel.into(),
            content: "skill".into(),
        }];
        for mode in [CoreMode::ControlledApproval, CoreMode::WorkspaceAuto] {
            assert!(
                root.execute_patch_batch(
                    mode,
                    PatchApproval::Human,
                    &SecretRedactor::new(),
                    &ops,
                    &BatchExecOptions::default()
                )
                .is_err()
            );
        }
        assert!(root.ensure_parent_dirs(rel, &root.shield()?).is_err());
        assert!(!root.path().join(".hexagon").exists());
        let tid = TurnId::new(fresh());
        let a = root.patch_context(&ops, &tid, "a");
        assert_ne!(a, root.patch_context(&ops, &tid, "b"));
        let mut different = root.clone();
        different.generation.push('2');
        assert_ne!(a, different.patch_context(&ops, &tid, "a"));
        Ok(())
    }

    #[test]
    fn inv_ade_05_multi_file_batch_preflight_crash_reopen_twice_and_conflict() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let ws = tmp.path().join("ws");
        let jdir = tmp.path().join("journals");
        fs::create_dir(&ws)?;
        fs::write(ws.join("keep.txt"), "alpha\nbeta\n")?;
        fs::write(ws.join("remove.txt"), "bye\n")?;
        let root = test_root(&ws, SessionId::new(fresh()))?;
        let redactor = SecretRedactor::new();

        // 1. ReadOnlyPlan -> 0 mutations.
        let ops_ro = vec![BatchFileOp::Create {
            rel_path: "sub/new.txt".into(),
            content: "hello\n".into(),
        }];
        assert!(matches!(
            root.execute_patch_batch(
                CoreMode::ReadOnlyPlan,
                PatchApproval::None,
                &redactor,
                &ops_ro,
                &BatchExecOptions {
                    journal_dir: Some(jdir.clone()),
                    crash_point: None
                },
            ),
            Err(Error::Denied)
        ));
        assert!(!ws.join("sub/new.txt").exists());

        // 2. Preflight failure on 2nd op (duplicate/missing) -> 0 files published.
        let bad_batch = vec![
            BatchFileOp::Create {
                rel_path: "a/first.txt".into(),
                content: "ok\n".into(),
            },
            BatchFileOp::Delete {
                rel_path: "does_not_exist.txt".into(),
            },
        ];
        assert!(
            root.execute_patch_batch(
                CoreMode::WorkspaceAuto,
                PatchApproval::Human,
                &redactor,
                &bad_batch,
                &BatchExecOptions {
                    journal_dir: Some(jdir.clone()),
                    crash_point: None
                },
            )
            .is_err()
        );
        assert!(!ws.join("a/first.txt").exists());

        // 3. Crash after Prepared -> reopen twice -> rolled back (all-old) & idempotent!
        let mixed = vec![
            BatchFileOp::Create {
                rel_path: "nested/created.txt".into(),
                content: "fresh\n".into(),
            },
            BatchFileOp::Modify {
                rel_path: "keep.txt".into(),
                hunks: vec![PatchHunk {
                    old_start_hint: None,
                    old_lines: vec!["beta".into()],
                    new_lines: vec!["BETA2".into()],
                    anchor_hashes: vec![],
                }],
            },
            BatchFileOp::Delete {
                rel_path: "remove.txt".into(),
            },
        ];
        assert!(matches!(
            root.execute_patch_batch(
                CoreMode::WorkspaceAuto,
                PatchApproval::Human,
                &redactor,
                &mixed,
                &BatchExecOptions {
                    journal_dir: Some(jdir.clone()),
                    crash_point: Some(BatchCrashPoint::AfterJournalPrepared),
                },
            ),
            Err(Error::OutcomeUnknown)
        ));
        assert_eq!(
            root.recover_patch_journal(&jdir)?,
            RecoveryOutcome::RolledBack
        );
        assert_eq!(root.recover_patch_journal(&jdir)?, RecoveryOutcome::Clean);
        assert!(!ws.join("nested/created.txt").exists());
        assert_eq!(fs::read_to_string(ws.join("keep.txt"))?, "alpha\nbeta\n");
        assert!(ws.join("remove.txt").exists());

        // 4. Crash MidPublish (after file 1) -> reopen twice -> rolled forward (all-new) & idempotent!
        assert!(matches!(
            root.execute_patch_batch(
                CoreMode::WorkspaceAuto,
                PatchApproval::Human,
                &redactor,
                &mixed,
                &BatchExecOptions {
                    journal_dir: Some(jdir.clone()),
                    crash_point: Some(BatchCrashPoint::MidPublish { after_files: 1 }),
                },
            ),
            Err(Error::OutcomeUnknown)
        ));
        assert_eq!(
            root.recover_patch_journal(&jdir)?,
            RecoveryOutcome::RolledForward
        );
        assert_eq!(root.recover_patch_journal(&jdir)?, RecoveryOutcome::Clean);
        assert_eq!(
            fs::read_to_string(ws.join("nested/created.txt"))?,
            "fresh\n"
        );
        assert_eq!(fs::read_to_string(ws.join("keep.txt"))?, "alpha\nBETA2\n");
        assert!(!ws.join("remove.txt").exists());

        // 5. External drift during MidPublish -> PausedConflict preserves BOTH sides, second reopen idempotent!
        fs::write(ws.join("c1.txt"), "old1\n")?;
        fs::write(ws.join("c2.txt"), "old2\n")?;
        let drift_ops = vec![
            BatchFileOp::Modify {
                rel_path: "c1.txt".into(),
                hunks: vec![PatchHunk {
                    old_start_hint: None,
                    old_lines: vec!["old1".into()],
                    new_lines: vec!["new1".into()],
                    anchor_hashes: vec![],
                }],
            },
            BatchFileOp::Modify {
                rel_path: "c2.txt".into(),
                hunks: vec![PatchHunk {
                    old_start_hint: None,
                    old_lines: vec!["old2".into()],
                    new_lines: vec!["new2".into()],
                    anchor_hashes: vec![],
                }],
            },
        ];
        assert!(matches!(
            root.execute_patch_batch(
                CoreMode::WorkspaceAuto,
                PatchApproval::Human,
                &redactor,
                &drift_ops,
                &BatchExecOptions {
                    journal_dir: Some(jdir.clone()),
                    crash_point: Some(BatchCrashPoint::MidPublish { after_files: 1 }),
                },
            ),
            Err(Error::OutcomeUnknown)
        ));
        fs::write(ws.join("c2.txt"), "EXTERNAL_USER_EDIT\n")?;
        let first_rec = root.recover_patch_journal(&jdir)?;
        let RecoveryOutcome::PausedConflict { backups } = first_rec else {
            return Err(Error::Invalid);
        };
        assert!(!backups.is_empty());
        assert_eq!(
            fs::read_to_string(ws.join("c2.txt"))?,
            "EXTERNAL_USER_EDIT\n"
        );
        let second_rec = root.recover_patch_journal(&jdir)?;
        assert_eq!(
            second_rec,
            RecoveryOutcome::PausedConflict {
                backups: backups.clone()
            }
        );
        assert_eq!(
            fs::read_to_string(ws.join("c2.txt"))?,
            "EXTERNAL_USER_EDIT\n"
        );
        assert!(fs::read_to_string(&backups[0])?.contains("new2"));
        // Conflict-paused workspace MUST refuse ordinary managed read & chunked read (`INV-ADE-05`)!
        assert!(matches!(
            root.read_managed_text("c1.txt", &jdir),
            Err(Error::Stale)
        ));
        assert!(matches!(
            root.read_file_chunk_with_journal("c1.txt", 0, 1024, Some(&jdir)),
            Err(Error::Stale)
        ));
        assert_eq!(
            fs::read_to_string(ws.join("c2.txt"))?,
            "EXTERNAL_USER_EDIT\n"
        );

        // 5. Mid-publish crash followed immediately by ordinary read_file_chunk_with_journal
        // (WITHOUT calling recover_patch_journal manually!) observes strictly consistent state!
        let tmp2 = tempfile::tempdir_in("/tmp")?;
        let ws2 = tmp2.path().join("ws2");
        let jdir2 = tmp2.path().join("j2");
        fs::create_dir(&ws2)?;
        fs::write(ws2.join("m1.txt"), "old1\n")?;
        fs::write(ws2.join("m2.txt"), "old2\n")?;
        let root2 = test_root(&ws2, SessionId::new(fresh()))?;
        let crash_auto = root2.execute_patch_batch(
            hex_core::SessionPermissionMode::WorkspaceAuto,
            hex_core::patch_engine::PatchApproval::Human,
            &redactor,
            &[
                BatchFileOp::Modify {
                    rel_path: "m1.txt".into(),
                    hunks: vec![PatchHunk {
                        old_start_hint: None,
                        old_lines: vec!["old1".into()],
                        new_lines: vec!["new1".into()],
                        anchor_hashes: vec![],
                    }],
                },
                BatchFileOp::Modify {
                    rel_path: "m2.txt".into(),
                    hunks: vec![PatchHunk {
                        old_start_hint: None,
                        old_lines: vec!["old2".into()],
                        new_lines: vec!["new2".into()],
                        anchor_hashes: vec![],
                    }],
                },
            ],
            &BatchExecOptions {
                journal_dir: Some(jdir2.clone()),
                crash_point: Some(BatchCrashPoint::MidPublish { after_files: 1 }),
            },
        );
        assert!(crash_auto.is_err());
        let QueryResponse::WorkspaceFileChunk {
            chunk_base64: b1, ..
        } = root2.read_file_chunk_with_journal("m1.txt", 0, 1024, Some(&jdir2))?
        else {
            return Err(Error::Invalid);
        };
        let QueryResponse::WorkspaceFileChunk {
            chunk_base64: b2, ..
        } = root2.read_file_chunk_with_journal("m2.txt", 0, 1024, Some(&jdir2))?
        else {
            return Err(Error::Invalid);
        };
        let v1 = String::from_utf8(crate::assets::chunks::decode_base64(&b1)?)
            .map_err(|_| Error::Invalid)?;
        let v2 = String::from_utf8(crate::assets::chunks::decode_base64(&b2)?)
            .map_err(|_| Error::Invalid)?;
        assert!(
            (v1 == "old1\n" && v2 == "old2\n") || (v1 == "new1\n" && v2 == "new2\n"),
            "ordinary reader must never see mixed batch: m1={v1:?} m2={v2:?}"
        );
        Ok(())
    }

    #[test]
    fn v414_chunked_source_before_lease() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let ws = tmp.path().join("ws");
        fs::create_dir(&ws)?;
        let sid = SessionId::new(fresh());
        let root = test_root(&ws, sid.clone())?;
        let store = ChunkedUploadStore::new();
        let text = format!(
            "QA413-manual-pause-1798701560167\n{}\nfetch('/api/fail?token=secret123')",
            sha("v414")
        );
        let save = |body: &str, expected: Option<Sha256Hex>| -> Result<_> {
            let CommandResponse::WorkspaceFileWriteBegun { upload_id, .. } = store.begin(
                sid.clone(),
                &root,
                "pause.txt",
                body.len() as u64,
                expected.clone(),
                1000,
            )?
            else {
                return Err(Error::Invalid);
            };
            store.append(
                &sid,
                &upload_id,
                0,
                &crate::assets::chunks::base64(body.as_bytes())?,
                1001,
            )?;
            store.commit_with_conflict_dir(ChunkedCommitRequest {
                session_id: &sid,
                root: &root,
                upload_id: &upload_id,
                expected_sha256: expected,
                content_sha256: &Sha256Hex::new(sha(body)),
                conflict_dir: &tmp.path().join("conflicts"),
                now_ms: 1002,
            })
        };
        save(&text, None)?;
        let path = ws.join("pause.txt");
        let old = path.metadata()?;
        let QueryResponse::WorkspaceFileChunk { sha256, .. } =
            root.read_file_chunk("pause.txt", 0, MAX_FILE_CHUNK_BYTES)?
        else {
            return Err(Error::Invalid);
        };
        assert_eq!(sha256.as_str(), sha(&text));
        assert!(matches!(
            save("sk-test-marker", Some(sha256)),
            Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
        ));
        let now = path.metadata()?;
        assert_eq!((old.dev(), old.ino()), (now.dev(), now.ino()));
        assert_eq!(fs::read_to_string(path)?, text);
        assert_eq!(ws.read_dir()?.count(), 1);
        Ok(())
    }
    #[test]
    fn inv_ade_26_and_27_two_mib_chunked_roundtrip_bounds_and_cas_race() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let ws = tmp.path().join("ws");
        let conflicts = tmp.path().join("conflicts");
        fs::create_dir(&ws)?;
        let sid_a = SessionId::new(fresh());
        let sid_b = SessionId::new(fresh());
        let root_a = test_root(&ws, sid_a.clone())?;
        let store = ChunkedUploadStore::new();

        // 1. Exact 2 MiB (2,097,152 B) roundtrip succeeds; 2,097,153 B rejected!
        let max_len = MAX_CHUNKED_FILE_BYTES as usize;
        let big = "a".repeat(max_len);
        let big_sha = Sha256Hex::new(sha(&big));
        assert!(
            store
                .begin(
                    sid_a.clone(),
                    &root_a,
                    "big.txt",
                    MAX_CHUNKED_FILE_BYTES + 1,
                    None,
                    1000
                )
                .is_err()
        );

        let CommandResponse::WorkspaceFileWriteBegun { upload_id, .. } = store.begin(
            sid_a.clone(),
            &root_a,
            "big.txt",
            MAX_CHUNKED_FILE_BYTES,
            None,
            1000,
        )?
        else {
            return Err(Error::Invalid);
        };
        // Cross-session append rejected!
        let first_b64 =
            crate::assets::chunks::base64(&big.as_bytes()[..MAX_FILE_CHUNK_BYTES as usize])?;
        assert!(matches!(
            store.append(&sid_b, &upload_id, 0, &first_b64, 1001),
            Err(Error::Denied)
        ));
        // Out-of-order offset rejected!
        assert!(
            store
                .append(&sid_a, &upload_id, 32_768, &first_b64, 1001)
                .is_err()
        );

        let mut off = 0u64;
        for chunk in big.as_bytes().chunks(MAX_FILE_CHUNK_BYTES as usize) {
            let b64 = crate::assets::chunks::base64(chunk)?;
            store.append(&sid_a, &upload_id, off, &b64, 1002)?;
            off += chunk.len() as u64;
        }
        // Duplicate chunk after full offset rejected!
        assert!(
            store
                .append(&sid_a, &upload_id, 0, &first_b64, 1003)
                .is_err()
        );
        let committed = store.commit_with_conflict_dir(ChunkedCommitRequest {
            session_id: &sid_a,
            root: &root_a,
            upload_id: &upload_id,
            expected_sha256: None,
            content_sha256: &big_sha,
            conflict_dir: &conflicts,
            now_ms: 1004,
        })?;
        assert!(matches!(
            committed,
            CommandResponse::WorkspaceFileWriteCommitted { bytes_written, .. }
                if bytes_written.get() == MAX_CHUNKED_FILE_BYTES
        ));

        // Read back full 2 MiB via chunked reader and verify every frame <= 65,536 B!
        let mut rebuilt = Vec::new();
        let mut r_off = 0u64;
        loop {
            let resp = root_a.read_file_chunk("big.txt", r_off, MAX_FILE_CHUNK_BYTES)?;
            let frame = ServerFrame::QueryResult {
                request_id: RequestId::new("req-2mib"),
                result: resp.clone(),
            };
            assert!(validate_uds_frame_size(&frame)? <= MAX_UDS_FRAME_BYTES);
            let QueryResponse::WorkspaceFileChunk {
                chunk_base64,
                sha256,
                eof,
                ..
            } = resp
            else {
                return Err(Error::Invalid);
            };
            assert_eq!(sha256, big_sha);
            let part = crate::assets::chunks::decode_base64(&chunk_base64)?;
            rebuilt.extend_from_slice(&part);
            r_off += part.len() as u64;
            if eof {
                break;
            }
        }
        assert_eq!(rebuilt.len(), max_len);
        assert_eq!(sha_bytes(&rebuilt), big_sha.as_str());

        // 2. Exact serialized UDS frame boundary: 65,536 B PASS, 65,537 B REJECT!
        let sample_chunk = root_a.read_file_chunk("big.txt", 0, MAX_FILE_CHUNK_BYTES)?;
        let base_frame = ServerFrame::QueryResult {
            request_id: RequestId::new(String::new()),
            result: sample_chunk.clone(),
        };
        let base_len = serde_json::to_vec(&base_frame)
            .map_err(|_| Error::Invalid)?
            .len();
        let pad = MAX_UDS_FRAME_BYTES.saturating_sub(base_len);
        let exact_ok = ServerFrame::QueryResult {
            request_id: RequestId::new("r".repeat(pad)),
            result: sample_chunk.clone(),
        };
        assert_eq!(
            serde_json::to_vec(&exact_ok)
                .map_err(|_| Error::Invalid)?
                .len(),
            MAX_UDS_FRAME_BYTES
        );
        assert_eq!(validate_uds_frame_size(&exact_ok)?, MAX_UDS_FRAME_BYTES);
        let exact_over = ServerFrame::QueryResult {
            request_id: RequestId::new("r".repeat(pad + 1)),
            result: sample_chunk,
        };
        assert_eq!(
            serde_json::to_vec(&exact_over)
                .map_err(|_| Error::Invalid)?
                .len(),
            MAX_UDS_FRAME_BYTES + 1
        );
        assert!(matches!(
            validate_uds_frame_size(&exact_over),
            Err(Error::Rpc(ErrorCode::InvalidFrame))
        ));

        // 3. Cross-chunk UTF-8 valid succeeds; invalid UTF-8 rejected with 0 writes!
        let utf8_text = "prefix-界-suffix";
        let split_at = 8; // splits 3-byte '界' across two chunks!
        let CommandResponse::WorkspaceFileWriteBegun {
            upload_id: u_ok, ..
        } = store.begin(
            sid_a.clone(),
            &root_a,
            "utf8.txt",
            utf8_text.len() as u64,
            None,
            2000,
        )?
        else {
            return Err(Error::Invalid);
        };
        let b1 = crate::assets::chunks::base64(&utf8_text.as_bytes()[..split_at])?;
        let b2 = crate::assets::chunks::base64(&utf8_text.as_bytes()[split_at..])?;
        store.append(&sid_a, &u_ok, 0, &b1, 2001)?;
        store.append(&sid_a, &u_ok, split_at as u64, &b2, 2002)?;
        store.commit_with_conflict_dir(ChunkedCommitRequest {
            session_id: &sid_a,
            root: &root_a,
            upload_id: &u_ok,
            expected_sha256: None,
            content_sha256: &Sha256Hex::new(sha(utf8_text)),
            conflict_dir: &conflicts,
            now_ms: 2003,
        })?;
        assert_eq!(fs::read_to_string(ws.join("utf8.txt"))?, utf8_text);

        let bad_utf8: [u8; 4] = [b'a', 0xff, 0xfe, b'b'];
        let CommandResponse::WorkspaceFileWriteBegun {
            upload_id: u_bad, ..
        } = store.begin(sid_a.clone(), &root_a, "bad_utf8.txt", 4, None, 2010)?
        else {
            return Err(Error::Invalid);
        };
        let bad_b64 = crate::assets::chunks::base64(&bad_utf8)?;
        store.append(&sid_a, &u_bad, 0, &bad_b64, 2011)?;
        assert!(
            store
                .commit_with_conflict_dir(ChunkedCommitRequest {
                    session_id: &sid_a,
                    root: &root_a,
                    upload_id: &u_bad,
                    expected_sha256: None,
                    content_sha256: &Sha256Hex::new(sha_bytes(&bad_utf8)),
                    conflict_dir: &conflicts,
                    now_ms: 2012,
                })
                .is_err()
        );
        assert!(!ws.join("bad_utf8.txt").exists());

        // 4. Expiry cleanup clears stale staging!
        let _ = store.begin(sid_a.clone(), &root_a, "expire.txt", 4, None, 3000)?;
        assert_eq!(store.active_count(), 1);
        store.purge_expired(3000 + UPLOAD_TTL_MS + 1);
        assert_eq!(store.active_count(), 0);

        // 5. INV-ADE-27: Concurrent CAS race against same baseline -> strictly 1 ok + 1 Conflict + backup!
        fs::write(ws.join("shared.txt"), "base_v1\n")?;
        let base_sha = Sha256Hex::new(sha("base_v1\n"));
        let store_arc = std::sync::Arc::new(ChunkedUploadStore::new());
        let barrier = std::sync::Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for idx in 0..2u8 {
            let st = std::sync::Arc::clone(&store_arc);
            let bar = std::sync::Arc::clone(&barrier);
            let r = root_a.clone();
            let sid = sid_a.clone();
            let b_sha = base_sha.clone();
            let cdir = conflicts.clone();
            handles.push(thread::spawn(
                move || -> (WorkspaceUploadId, String, Result<CommandResponse>) {
                    let body = format!("writer_{idx}_content\n");
                    let Ok(CommandResponse::WorkspaceFileWriteBegun { upload_id, .. }) = st.begin(
                        sid.clone(),
                        &r,
                        "shared.txt",
                        body.len() as u64,
                        Some(b_sha.clone()),
                        5000,
                    ) else {
                        return (WorkspaceUploadId::new("err"), body, Err(Error::Invalid));
                    };
                    let Ok(b64) = crate::assets::chunks::base64(body.as_bytes()) else {
                        return (upload_id, body, Err(Error::Invalid));
                    };
                    if let Err(e) = st.append(&sid, &upload_id, 0, &b64, 5001) {
                        return (upload_id, body, Err(e));
                    }
                    bar.wait();
                    let res = st.commit_with_conflict_dir(ChunkedCommitRequest {
                        session_id: &sid,
                        root: &r,
                        upload_id: &upload_id,
                        expected_sha256: Some(b_sha),
                        content_sha256: &Sha256Hex::new(sha(&body)),
                        conflict_dir: &cdir,
                        now_ms: 5002,
                    });
                    (upload_id, body, res)
                },
            ));
        }
        let mut ok_count = 0usize;
        let mut conflict_count = 0usize;
        for h in handles {
            let (uid, body, res) = h.join().map_err(|_| Error::Stopped)?;
            match res {
                Ok(_) => ok_count += 1,
                Err(Error::Stale) => {
                    conflict_count += 1;
                    let backup = store_arc.conflict_backup_for(&uid).ok_or(Error::Invalid)?;
                    assert_eq!(fs::read_to_string(&backup)?, body);
                }
                Err(other) => return Err(other),
            }
        }
        assert_eq!(ok_count, 1);
        assert_eq!(conflict_count, 1);

        // 6. Immutable Begin CAS baseline: Commit may NEVER swap or inject expected_sha256,
        // and losing candidate bytes are durably preserved (and fail-closed on backup error!).
        let live_shared = fs::read_to_string(ws.join("shared.txt"))?;
        let live_sha = Sha256Hex::new(sha(&live_shared));
        let CommandResponse::WorkspaceFileWriteBegun {
            upload_id: u_swap, ..
        } = store.begin(
            sid_a.clone(),
            &root_a,
            "shared.txt",
            8,
            Some(Sha256Hex::new("0".repeat(64))),
            6000,
        )?
        else {
            return Err(Error::Invalid);
        };
        let body_swap = "swapped\n";
        let swap_b64 = crate::assets::chunks::base64(body_swap.as_bytes())?;
        store.append(&sid_a, &u_swap, 0, &swap_b64, 6001)?;
        // Fault-injection: obstructed conflict_dir fails closed AND preserves staged upload!
        let obstructed_dir = tmp.path().join("obstructed-conflicts");
        fs::write(&obstructed_dir, "blocker")?;
        assert!(matches!(
            store.commit_with_conflict_dir(ChunkedCommitRequest {
                session_id: &sid_a,
                root: &root_a,
                upload_id: &u_swap,
                expected_sha256: Some(live_sha.clone()),
                content_sha256: &Sha256Hex::new(sha(body_swap)),
                conflict_dir: &obstructed_dir,
                now_ms: 6002,
            }),
            Err(Error::Denied)
        ));
        assert_eq!(store.active_count(), 1);
        assert!(store.conflict_backup_for(&u_swap).is_none());
        // Retry against healthy conflict_dir: durably preserves exact bytes and retires staging!
        assert!(matches!(
            store.commit_with_conflict_dir(ChunkedCommitRequest {
                session_id: &sid_a,
                root: &root_a,
                upload_id: &u_swap,
                expected_sha256: Some(live_sha),
                content_sha256: &Sha256Hex::new(sha(body_swap)),
                conflict_dir: &conflicts,
                now_ms: 6003,
            }),
            Err(Error::Stale)
        ));
        assert_eq!(store.active_count(), 0);
        let swap_backup = store.conflict_backup_for(&u_swap).ok_or(Error::Invalid)?;
        assert_eq!(fs::read_to_string(&swap_backup)?, body_swap);
        assert_eq!(fs::read_to_string(ws.join("shared.txt"))?, live_shared);

        // 7. Per-reader snapshot isolation + fail-closed missing/EOF/evicted bindings (`INV-ADE-26`):
        let v1_body = "d".repeat(70_000);
        let v2_body = "e".repeat(70_000);
        fs::write(ws.join("drift.txt"), &v1_body)?;
        let reader_1 = uuid::Uuid::now_v7();
        let reader_2 = uuid::Uuid::now_v7();
        let QueryResponse::WorkspaceFileChunk { eof: eof0, .. } =
            root_a.read_file_chunk_for_reader(reader_1, "drift.txt", 0, MAX_FILE_CHUNK_BYTES)?
        else {
            return Err(Error::Invalid);
        };
        assert!(!eof0);
        // Mutate file to V2 while reader_1 is mid-read; reader_2 starts at offset 0 (V2).
        fs::write(ws.join("drift.txt"), &v2_body)?;
        let QueryResponse::WorkspaceFileChunk { eof: r2_eof0, .. } =
            root_a.read_file_chunk_for_reader(reader_2, "drift.txt", 0, MAX_FILE_CHUNK_BYTES)?
        else {
            return Err(Error::Invalid);
        };
        assert!(!r2_eof0);
        // reader_1 MUST fail closed with Conflict (reader_2 did NOT overwrite reader_1's binding!).
        assert!(matches!(
            root_a.read_file_chunk_for_reader(
                reader_1,
                "drift.txt",
                u64::from(MAX_FILE_CHUNK_BYTES),
                MAX_FILE_CHUNK_BYTES
            ),
            Err(Error::Stale)
        ));
        // reader_2 finishes reading V2 cleanly to EOF!
        let mut r2_off = u64::from(MAX_FILE_CHUNK_BYTES);
        loop {
            let QueryResponse::WorkspaceFileChunk {
                chunk_bytes, eof, ..
            } = root_a.read_file_chunk_for_reader(
                reader_2,
                "drift.txt",
                r2_off,
                MAX_FILE_CHUNK_BYTES,
            )?
            else {
                return Err(Error::Invalid);
            };
            r2_off += u64::from(chunk_bytes);
            if eof {
                break;
            }
        }
        assert_eq!(r2_off, v2_body.len() as u64);
        // Post-EOF and never-bound `offset > 0` MUST fail closed (`Error::Stale`)!
        assert!(matches!(
            root_a.read_file_chunk_for_reader(
                reader_2,
                "drift.txt",
                u64::from(MAX_FILE_CHUNK_BYTES),
                MAX_FILE_CHUNK_BYTES
            ),
            Err(Error::Stale)
        ));
        assert!(matches!(
            root_a.read_file_chunk_for_reader(
                uuid::Uuid::now_v7(),
                "drift.txt",
                u64::from(MAX_FILE_CHUNK_BYTES),
                MAX_FILE_CHUNK_BYTES
            ),
            Err(Error::Stale)
        ));
        // Capacity eviction (`> MAX_READ_SNAPSHOTS`): evicted reader `offset > 0` fails closed!
        let reader_victim = uuid::Uuid::now_v7();
        let _ = root_a.read_file_chunk_for_reader(
            reader_victim,
            "drift.txt",
            0,
            MAX_FILE_CHUNK_BYTES,
        )?;
        for _ in 0..MAX_READ_SNAPSHOTS {
            let _ = root_a.read_file_chunk_for_reader(
                uuid::Uuid::now_v7(),
                "drift.txt",
                0,
                MAX_FILE_CHUNK_BYTES,
            )?;
        }
        assert!(matches!(
            root_a.read_file_chunk_for_reader(
                reader_victim,
                "drift.txt",
                u64::from(MAX_FILE_CHUNK_BYTES),
                MAX_FILE_CHUNK_BYTES
            ),
            Err(Error::Stale)
        ));
        Ok(())
    }
}
