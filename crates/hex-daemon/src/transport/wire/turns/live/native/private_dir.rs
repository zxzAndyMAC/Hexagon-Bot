use super::secure_temp_dir::{
    self, DIR_OPEN_FLAGS, MAX_COLLISION_RETRIES, SecureTempDir, check, file_id, is_absent,
    lstat_dir, open_dir_at, open_verified_tmp_root, report_stderr, verify_owned, verify_pinned,
    verify_regular_file,
};
use nix::{
    dir::Dir,
    fcntl::{AtFlags, open, openat},
    sys::stat::{Mode, fstatat, mkdirat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use std::{
    fs::File,
    io::{ErrorKind, Result},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const DIR_PREFIX: &str = "hx-n-";

// The daemon already owns this lock across the entire lifetime of its database actor.
pub(super) struct Anchor {
    run: File,
    lock: File,
}

impl Anchor {
    pub(super) fn open(run: &Path, workspace: &Path) -> Result<Self> {
        check(run.symlink_metadata()?.is_dir())?;
        let path = run.canonicalize()?;
        check(!path.starts_with(workspace) && !workspace.starts_with(&path))?;
        let run = File::from(open(&path, DIR_OPEN_FLAGS, Mode::empty())?);
        let lock = verify_regular_file(&run, "daemon.lock", 0o600)?;
        let anchor = Self { run, lock };
        anchor.verify(&path)?;
        Ok(anchor)
    }
    pub(super) fn verify(&self, path: &Path) -> Result<()> {
        verify_owned(&self.run, 0o700)?;
        verify_owned(&self.lock, 0o600)?;
        let m = self.lock.metadata()?;
        let (p, n) = (
            path.symlink_metadata()?,
            path.join("daemon.lock").symlink_metadata()?,
        );
        check(
            m.is_file()
                && m.nlink() == 1
                && file_id(&self.run)? == (p.dev(), p.ino())
                && file_id(&self.lock)? == (n.dev(), n.ino()),
        )
    }
    pub(super) fn identity(&self) -> Result<[(u64, u64); 2]> {
        Ok([file_id(&self.run)?, file_id(&self.lock)?])
    }
}

#[cfg(test)]
type Hook = Box<dyn FnMut(&'static str, Option<ErrorKind>) -> Result<()>>;
#[cfg(test)]
thread_local! {
    pub(super) static HOOK: std::cell::RefCell<Option<Hook>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn event(step: &'static str, error: Option<ErrorKind>) -> Result<()> {
    HOOK.try_with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut()
            && let Some(hook) = slot.as_mut()
        {
            return hook(step, error);
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
}

fn report(step: &'static str, error: &std::io::Error) {
    let kind = error.kind();
    report_stderr("PRIVATE", step, format_args!("{kind:?}"));
    #[cfg(test)]
    let _ = event(step, Some(kind));
}

fn capture_step<T>(step: &'static str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    #[cfg(test)]
    if let Err(e) = event("capture", None) {
        report(step, &e);
        return Err(e);
    }
    f().inspect_err(|e| report(step, e))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Opening,
    Live,
    Inner,
    Outer,
    Removed,
    Retained,
}

pub(super) struct Private {
    dir: SecureTempDir,
    codex: Option<((u64, u64), Option<File>)>,
    stage: Stage,
}

impl Private {
    pub(super) fn new(codex: bool) -> Result<Self> {
        for _ in 0..MAX_COLLISION_RETRIES {
            if let Some(home) = Self::create(secure_temp_dir::random_bytes()?, codex)? {
                return Ok(home);
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }
    pub(super) fn create(bytes: [u8; 16], codex: bool) -> Result<Option<Self>> {
        let (tmp, tmp_path) = open_verified_tmp_root()?;
        let name = secure_temp_dir::format_dir_name(DIR_PREFIX, bytes);
        let Some(mut dir) =
            SecureTempDir::mkdir_unique_in(tmp, &tmp_path, "PRIVATE", 1, |_| Ok(name.clone()))?
        else {
            return Ok(None);
        };
        if let Err(e) = capture_step("home-identity", || dir.pin()) {
            dir.disarm(false);
            return Err(e);
        }
        let mut guard = Self {
            dir,
            codex: None,
            stage: Stage::Opening,
        };
        #[cfg(test)]
        event("open", None)?;
        if let Err(e) = guard.dir.open() {
            if guard.dir.dir_fd().is_ok() {
                guard.retain();
                report("open-identity", &e);
            }
            return Err(e);
        }
        guard.verify()?;
        if codex {
            let parent = guard.dir.dir_fd()?;
            mkdirat(parent, ".codex", Mode::S_IRWXU)?;
            let id = match capture_step("codex-identity", || lstat_dir(parent, ".codex", None)) {
                Ok(id) => id,
                Err(e) => {
                    guard.retain();
                    return Err(e);
                }
            };
            let slot = guard.codex.insert((id, None));
            #[cfg(test)]
            event("open", None)?;
            slot.1 = Some(open_dir_at(parent, ".codex")?);
            if let Err(e) = verify_pinned(parent, ".codex", Some(slot.0), slot.1.as_ref()) {
                guard.retain();
                report("open-identity", &e);
                return Err(e);
            }
            guard.verify()?;
        }
        guard.stage = Stage::Live;
        Ok(Some(guard))
    }
    pub(super) fn path(&self) -> PathBuf {
        self.dir.path().to_path_buf()
    }
    pub(super) fn verify(&self) -> Result<()> {
        self.dir.verify_root()?;
        self.verify_names().inspect_err(|e| report("verify", e))
    }
    fn verify_names(&self) -> Result<()> {
        self.dir.verify()?;
        if let Some((id, fd)) = &self.codex {
            verify_pinned(self.dir.dir_fd()?, ".codex", Some(*id), fd.as_ref())?;
        }
        Ok(())
    }
    fn codex_fd(&self) -> Result<Option<&File>> {
        self.codex
            .as_ref()
            .map(|(_, fd)| fd.as_ref().ok_or_else(|| ErrorKind::InvalidData.into()))
            .transpose()
    }
    pub(super) fn configured(&self) -> Result<()> {
        self.verify()?;
        if let Some(dir) = self.codex_fd()? {
            let _ = verify_regular_file(dir, "config.toml", 0o600)?;
        }
        Ok(())
    }
    pub(super) fn finish<T, E: From<std::io::Error>>(
        self,
        result: std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let cleanup = self.close();
        let reply = result?;
        cleanup?;
        Ok(reply)
    }
    pub(super) fn close(mut self) -> Result<()> {
        self.cleanup()
    }
    fn retain(&mut self) {
        self.stage = Stage::Retained;
        self.dir.disarm(false);
    }
    fn cleanup(&mut self) -> Result<()> {
        let result = self.remove();
        if let Err(error) = &result {
            let step = match self.stage {
                Stage::Opening | Stage::Live => "clear",
                Stage::Inner => "codex-remove",
                Stage::Outer => "home-remove",
                Stage::Removed => "home-postcheck",
                Stage::Retained => "retained",
            };
            report(step, error);
            if self.stage != Stage::Removed {
                self.retain();
            }
        }
        result
    }
    fn remove(&mut self) -> Result<()> {
        if self.stage == Stage::Live {
            self.verify()?;
            clear(self.dir.dir_fd()?, self.codex_fd()?)?;
            self.verify()?;
        }
        if self.codex.is_some() {
            self.stage = Stage::Inner;
            remove_empty(self.dir.dir_fd()?, ".codex", "codex-retry", || {
                self.verify_names()
            })?;
        }
        self.stage = Stage::Outer;
        let (parent, name) = self.dir.parent_and_name();
        remove_empty(parent, name, "home-retry", || {
            self.dir.verify()?;
            if self.codex.is_some() {
                is_absent(self.dir.dir_fd()?, ".codex")?;
            }
            Ok(())
        })?;
        self.dir.disarm(true);
        self.stage = Stage::Removed;
        #[cfg(test)]
        event("postcheck", None)?;
        let (parent, name) = self.dir.parent_and_name();
        is_absent(parent, name)
    }
}

fn remove_empty(
    parent: &File,
    name: &str,
    step: &'static str,
    verify: impl Fn() -> Result<()>,
) -> Result<()> {
    let unlink = || -> Result<()> {
        #[cfg(test)]
        event(step, None)?;
        Ok(unlinkat(parent, name, UnlinkatFlags::RemoveDir)?)
    };
    verify()?;
    if let Err(error) = unlink() {
        report(step, &error);
        verify()?;
        unlink()?;
    }
    Ok(())
}

impl Drop for Private {
    fn drop(&mut self) {
        if !matches!(self.stage, Stage::Removed | Stage::Retained) {
            let _ = self.cleanup();
        }
    }
}

pub(super) fn clear(parent: &File, codex: Option<&File>) -> Result<()> {
    let mut entries = Dir::openat(parent, ".", DIR_OPEN_FLAGS, Mode::empty())?;
    for entry in entries.iter() {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let stat = || fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW);
        let before = stat()?;
        check(before.st_uid == geteuid().as_raw() && before.st_dev as u64 == file_id(parent)?.0)?;
        if let Some(pinned) = codex.filter(|_| name.to_bytes() == b".codex") {
            check(file_id(pinned)? == (before.st_dev as u64, before.st_ino))?;
            clear(pinned, None)?;
            continue;
        }
        let flags = if before.st_mode & nix::libc::S_IFMT == nix::libc::S_IFDIR {
            let child = File::from(openat(parent, name, DIR_OPEN_FLAGS, Mode::empty())?);
            check(file_id(&child)? == (before.st_dev as u64, before.st_ino))?;
            clear(&child, None)?;
            UnlinkatFlags::RemoveDir
        } else {
            UnlinkatFlags::NoRemoveDir
        };
        let after = stat()?;
        check((before.st_dev, before.st_ino) == (after.st_dev, after.st_ino))?;
        unlinkat(parent, name, flags)?;
    }
    Ok(())
}
