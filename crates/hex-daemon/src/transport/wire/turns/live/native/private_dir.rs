use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, open, openat},
    sys::stat::{Mode, fstatat, mkdirat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fs::File,
    io::{ErrorKind, Result},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const FLAGS: OFlag = OFlag::O_CLOEXEC
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK);

fn check(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(ErrorKind::PermissionDenied.into())
    }
}

fn directory(parent: &File, name: &str) -> Result<File> {
    Ok(openat(parent, name, FLAGS, Mode::empty())?.into())
}

fn id(file: &File) -> Result<(u64, u64)> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}

fn owned(file: &File, mode: u32) -> Result<()> {
    let m = file.metadata()?;
    check(m.uid() == geteuid().as_raw() && m.mode() & 0o7777 == mode)
}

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
        let run = File::from(open(&path, FLAGS, Mode::empty())?);
        let lock = File::from(openat(
            &run,
            "daemon.lock",
            FLAGS - OFlag::O_DIRECTORY,
            Mode::empty(),
        )?);
        let anchor = Self { run, lock };
        anchor.verify(&path)?;
        Ok(anchor)
    }

    pub(super) fn verify(&self, path: &Path) -> Result<()> {
        owned(&self.run, 0o700)?;
        owned(&self.lock, 0o600)?;
        let m = self.lock.metadata()?;
        let parent = path.symlink_metadata()?;
        let name = path.join("daemon.lock").symlink_metadata()?;
        check(
            m.is_file()
                && m.nlink() == 1
                && id(&self.run)? == (parent.dev(), parent.ino())
                && id(&self.lock)? == (name.dev(), name.ino()),
        )
    }

    pub(super) fn identity(&self) -> Result<[(u64, u64); 2]> {
        Ok([id(&self.run)?, id(&self.lock)?])
    }
}

fn temporary() -> Result<File> {
    let root = File::from(open("/", FLAGS, Mode::empty())?);
    let private = directory(&root, "private")?;
    let tmp = directory(&private, "tmp")?;
    for file in [&root, &private] {
        let m = file.metadata()?;
        check(m.uid() == 0 && m.mode() & 0o022 == 0)?;
    }
    let m = tmp.metadata()?;
    check(m.uid() == 0 && m.mode() & 0o7777 == 0o1777)?;
    Ok(tmp)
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
    use std::io::Write;
    let kind = error.kind();
    let _ = writeln!(
        std::io::stderr().lock(),
        "hex-daemon PRIVATE {step} {kind:?}"
    );
    #[cfg(test)]
    let _ = event(step, Some(kind));
}

fn named(parent: &File, name: &str) -> Result<(u64, u64)> {
    let s = fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
    check(
        s.st_mode & nix::libc::S_IFMT == nix::libc::S_IFDIR
            && s.st_uid == geteuid().as_raw()
            && s.st_mode & 0o7777 == 0o700
            && s.st_dev as u64 == id(parent)?.0,
    )?;
    Ok((s.st_dev as u64, s.st_ino))
}

struct Pin {
    identity: (u64, u64),
    fd: Option<File>,
}

impl Pin {
    fn capture(parent: &File, name: &str) -> Result<Self> {
        #[cfg(test)]
        event("capture", None)?;
        Ok(Self {
            identity: named(parent, name)?,
            fd: None,
        })
    }

    fn open(&mut self, parent: &File, name: &str, stage: &mut Stage) -> Result<()> {
        #[cfg(test)]
        event("open", None)?;
        self.fd = Some(directory(parent, name)?);
        self.verify(parent, name).inspect_err(|e| {
            *stage = Stage::Retained;
            report("open-identity", e);
        })
    }

    fn file(&self) -> Result<&File> {
        self.fd
            .as_ref()
            .ok_or_else(|| ErrorKind::InvalidData.into())
    }

    fn verify(&self, parent: &File, name: &str) -> Result<()> {
        if let Some(fd) = &self.fd {
            owned(fd, 0o700)?;
            check(id(fd)? == self.identity)?;
        }
        check(named(parent, name)? == self.identity)
    }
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
    tmp: File,
    name: String,
    home: Pin,
    codex: Option<Pin>,
    stage: Stage,
}

impl Private {
    pub(super) fn new(codex: bool) -> Result<Self> {
        let rng = SystemRandom::new();
        for _ in 0..8 {
            let mut bytes = [0; 16];
            rng.fill(&mut bytes).map_err(|_| ErrorKind::Other)?;
            if let Some(home) = Self::create(bytes, codex)? {
                return Ok(home);
            }
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    pub(super) fn create(bytes: [u8; 16], codex: bool) -> Result<Option<Self>> {
        let tmp = temporary()?;
        let name = format!("hx-n-{:032x}", u128::from_be_bytes(bytes));
        match mkdirat(&tmp, name.as_str(), Mode::S_IRWXU) {
            Ok(()) => {}
            Err(Errno::EEXIST) => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let home = Pin::capture(&tmp, &name).inspect_err(|e| report("home-identity", e))?;
        let mut guard = Self {
            tmp,
            name,
            home,
            codex: None,
            stage: Stage::Opening,
        };
        guard.home.open(&guard.tmp, &guard.name, &mut guard.stage)?;
        guard.verify()?;
        if codex {
            let parent = guard.home.file()?;
            mkdirat(parent, ".codex", Mode::S_IRWXU)?;
            let pin = Pin::capture(parent, ".codex").inspect_err(|e| {
                guard.stage = Stage::Retained;
                report("codex-identity", e);
            })?;
            guard
                .codex
                .insert(pin)
                .open(parent, ".codex", &mut guard.stage)?;
            guard.verify()?;
        }
        guard.stage = Stage::Live;
        Ok(Some(guard))
    }

    pub(super) fn path(&self) -> PathBuf {
        Path::new("/private/tmp").join(&self.name)
    }

    pub(super) fn verify(&self) -> Result<()> {
        check(id(&temporary()?)? == id(&self.tmp)?)?;
        self.verify_names().inspect_err(|e| report("verify", e))
    }

    fn verify_names(&self) -> Result<()> {
        self.home.verify(&self.tmp, &self.name)?;
        if let Some(pin) = &self.codex {
            pin.verify(self.home.file()?, ".codex")?;
        }
        Ok(())
    }

    pub(super) fn configured(&self) -> Result<()> {
        self.verify()?;
        if let Some(pin) = &self.codex {
            let dir = pin.file()?;
            let config = File::from(openat(
                dir,
                "config.toml",
                FLAGS - OFlag::O_DIRECTORY,
                Mode::empty(),
            )?);
            owned(&config, 0o600)?;
            let m = config.metadata()?;
            let named = fstatat(dir, "config.toml", AtFlags::AT_SYMLINK_NOFOLLOW)?;
            check(
                m.is_file()
                    && m.nlink() == 1
                    && (m.dev(), m.ino()) == (named.st_dev as u64, named.st_ino),
            )?;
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
                self.stage = Stage::Retained;
            }
        }
        result
    }

    fn remove(&mut self) -> Result<()> {
        // Before handoff there can be no owned payload. Never recurse into an
        // unverified directory, or require another descriptor to roll back.
        if self.stage == Stage::Live {
            self.verify()?;
            let codex = self.codex.as_ref().map(Pin::file).transpose()?;
            clear(self.home.file()?, codex)?;
            self.verify()?;
        }
        if self.codex.is_some() {
            self.stage = Stage::Inner;
            let home = self.home.file()?;
            remove_empty(home, ".codex", "codex-retry", || self.verify_names())?;
        }
        self.stage = Stage::Outer;
        remove_empty(&self.tmp, &self.name, "home-retry", || {
            self.home.verify(&self.tmp, &self.name)?;
            if self.codex.is_some() {
                absent(self.home.file()?, ".codex")?;
            }
            Ok(())
        })?;
        self.stage = Stage::Removed;
        #[cfg(test)]
        event("postcheck", None)?;
        absent(&self.tmp, &self.name)
    }
}

fn absent(parent: &File, name: &str) -> Result<()> {
    check(matches!(
        fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW),
        Err(Errno::ENOENT)
    ))
}

fn remove_empty(
    parent: &File,
    name: &str,
    step: &'static str,
    verify: impl Fn() -> Result<()>,
) -> Result<()> {
    // Retry only the pending rmdir, never traversal or an already removed name.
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

fn clear(parent: &File, codex: Option<&File>) -> Result<()> {
    let mut entries = Dir::openat(parent, ".", FLAGS, Mode::empty())?;
    for entry in entries.iter() {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let stat = || fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW);
        let before = stat()?;
        check(before.st_uid == geteuid().as_raw() && before.st_dev as u64 == id(parent)?.0)?;
        if let Some(pinned) = codex.filter(|_| name.to_bytes() == b".codex") {
            check(id(pinned)? == (before.st_dev as u64, before.st_ino))?;
            clear(pinned, None)?;
            continue;
        }
        let flags = if before.st_mode & nix::libc::S_IFMT == nix::libc::S_IFDIR {
            let child = File::from(openat(parent, name, FLAGS, Mode::empty())?);
            check(id(&child)? == (before.st_dev as u64, before.st_ino))?;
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
