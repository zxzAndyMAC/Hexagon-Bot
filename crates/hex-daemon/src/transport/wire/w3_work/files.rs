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
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
};

const LIMIT: usize = 48 * 1024;
pub(super) fn sha(text: &str) -> String {
    hex_core::sha256(text.as_bytes()).to_hex()
}

fn component(name: &str) -> Result<()> {
    valid(
        !name.is_empty()
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\', ':'])
            && !name
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}')),
    )?;
    let lower = name.to_lowercase();
    if matches!(
        lower.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | ".hexagon"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".kube"
            | ".npmrc"
            | ".netrc"
    ) || lower.starts_with(".env")
        || lower.starts_with(".hex-write-")
        || lower.ends_with(".pem")
    {
        return Err(Error::Denied);
    }
    inspect(name)
}
fn content(text: &str) -> Result<()> {
    valid(
        text.len() <= LIMIT
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
    )?;
    inspect(text)
}
pub(super) fn validate(path: &str, text: &str) -> Result<()> {
    valid(path.len() <= 1024)?;
    for part in path.split('/') {
        component(part)?;
    }
    content(text)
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
pub(super) struct Root {
    pub session: SessionId,
    pub scope: WorkspaceScopeId,
    pub generation: String,
    pub directory: String,
    path: PathBuf,
}

impl Root {
    pub fn selected(k: &Kernel, s: &Session, scope: WorkspaceScopeId) -> Result<Self> {
        let id = scope.clone();
        let session=k.store.db.call(move|db|{
            let mut stmt=db.prepare("SELECT id FROM workspace_sessions JOIN workspace_bindings USING(generation) WHERE scope=? LIMIT 2")?;
            let ids=stmt.query_map([id.as_str()],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let [id]=ids.as_slice() else {return Err(Error::Denied)};
            Ok(SessionId::new(id))
        })?;
        Self::load(k, s, session, scope)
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
    fn dir(&self, rel: Option<&str>) -> Result<File> {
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
    fn parent<'a>(&self, path: &'a str) -> Result<(File, &'a str)> {
        validate(path, "")?;
        let (dir, name) = path
            .rsplit_once('/')
            .map_or((None, path), |(dir, n)| (Some(dir), n));
        Ok((self.dir(dir)?, name))
    }
    pub fn list(self, k: &Kernel, rel: Option<String>, max: Option<u32>) -> Result<R> {
        let max = max.unwrap_or(128).min(512) as usize;
        valid(max > 0)?;
        k.store.db.call(move |db| {
            self.check(db)?;
            let path = rel.as_deref().filter(|v| !v.is_empty());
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
                if component(name).is_err() {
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
    pub fn text(&self, path: &str) -> Result<String> {
        let (dir, name) = self.parent(path)?;
        contents(&open(&dir, name, OFlag::O_RDONLY)?)
    }
    pub fn read(self, k: &Kernel, path: String, max: Option<u32>) -> Result<R> {
        k.store.db.call(move |db| {
            self.check(db)?;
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
            self.replace(&path, &text, expected.as_ref().map(|v| v.as_str()))?;
            Ok(A::WorkspaceFileWritten {
                result: WorkspaceFileWriteResult {
                    rel_path: path,
                    sha256: sha(&text).into(),
                    bytes_written: safe(text.len() as u64)?,
                },
            })
        })
    }
    pub fn replace(&self, path: &str, text: &str, expected: Option<&str>) -> Result<()> {
        validate(path, text)?;
        let (dir, _) = self.parent(path)?;
        let temp = format!(".hex-write-{}", fresh());
        let mut file = open(
            &dir,
            &temp,
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL,
        )?;
        let staged = (|| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            let (parent, target) = self.parent(path)?;
            if dir.metadata()?.ino() != parent.metadata()?.ino()
                || dir.metadata()?.dev() != parent.metadata()?.dev()
            {
                return Err(Error::Denied);
            }
            let staged = file.metadata()?;
            let entry = fstatat(&dir, temp.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW)
                .map_err(|_| Error::Denied)?;
            require(
                staged.nlink() == 1
                    && entry.st_ino == staged.ino()
                    && entry.st_dev as u64 == staged.dev(),
            )?;
            if let Some(digest) = expected {
                let old = open(&parent, target, OFlag::O_RDONLY).map_err(|_| Error::Stale)?;
                old.try_lock().map_err(|_| Error::Stale)?;
                let meta = old.metadata()?;
                require(meta.mode() & 0o222 != 0 && sha(&contents(&old)?) == digest)?;
                file.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
                let live = fstatat(&parent, target, AtFlags::AT_SYMLINK_NOFOLLOW)
                    .map_err(|_| Error::Stale)?;
                require(live.st_ino == meta.ino() && live.st_dev as u64 == meta.dev())?;
                renameat(&dir, temp.as_str(), &parent, target).map_err(|_| Error::Stale)?;
            } else {
                linkat(&dir, temp.as_str(), &parent, target, AtFlags::empty())
                    .map_err(|_| Error::Stale)?;
            }
            Ok(())
        })();
        if staged.is_err() || expected.is_none() {
            unlinkat(&dir, temp.as_str(), UnlinkatFlags::NoRemoveDir)
                .map_err(|_| Error::OutcomeUnknown)?;
        }
        staged?;
        if self.text(path).as_deref().ok() != Some(text) {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }
}
fn contents(mut file: &File) -> Result<String> {
    let meta = file.metadata()?;
    valid(meta.is_file() && meta.nlink() == 1 && meta.len() <= LIMIT as u64)?;
    let mut bytes = Vec::new();
    (&mut file).take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let text = String::from_utf8(bytes).map_err(|_| Error::Invalid)?;
    content(&text)?;
    Ok(text)
}
