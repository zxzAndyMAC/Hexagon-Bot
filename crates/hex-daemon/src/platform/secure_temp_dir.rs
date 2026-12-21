//! FD-anchored `O_NOFOLLOW` secure temp dir RAII primitive (zero `TMPDIR`/`umask`).
//! Root-owned `/private/tmp` (macOS) or `/tmp` `0o1777`, CSPRNG prefix, `(dev, ino)` pin.
#![forbid(unsafe_code)]

use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, open, openat},
    sys::stat::{Mode, SFlag, fstatat, mkdirat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fmt::Display,
    fs::File,
    io::{self, ErrorKind, Write as _},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub const MAX_COLLISION_RETRIES: usize = 8;
pub const DIR_OPEN_FLAGS: OFlag = OFlag::O_CLOEXEC
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK);

pub fn check(ok: bool) -> io::Result<()> {
    ok.then_some(())
        .ok_or_else(|| ErrorKind::PermissionDenied.into())
}
pub fn report_stderr(tag: &'static str, step: &'static str, detail: impl Display) {
    let _ = writeln!(io::stderr().lock(), "hex-daemon {tag} {step} {detail}");
}
pub fn open_dir_at(parent: &File, name: &str) -> io::Result<File> {
    Ok(openat(parent, name, DIR_OPEN_FLAGS, Mode::empty())?.into())
}
pub fn file_id(file: &File) -> io::Result<(u64, u64)> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino()))
}
pub fn verify_owned(file: &File, mode: u32) -> io::Result<()> {
    let m = file.metadata()?;
    check(m.uid() == geteuid().as_raw() && m.mode() & 0o7777 == mode)
}
pub fn lstat_entry(
    parent: &File,
    name: &str,
    kind: SFlag,
    want_id: Option<(u64, u64)>,
    want_mode: Option<u32>,
) -> io::Result<(u64, u64)> {
    let s = fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
    let id = (s.st_dev as u64, s.st_ino);
    check(
        (SFlag::from_bits_truncate(s.st_mode) & SFlag::S_IFMT) == kind
            && s.st_uid == geteuid().as_raw()
            && want_id.is_none_or(|w| id == w)
            && want_mode.is_none_or(|m| u32::from(s.st_mode & 0o7777) == m)
            && id.0 == file_id(parent)?.0,
    )?;
    Ok(id)
}
pub fn lstat_dir(parent: &File, name: &str, want: Option<(u64, u64)>) -> io::Result<(u64, u64)> {
    lstat_entry(parent, name, SFlag::S_IFDIR, want, Some(0o700))
}
pub fn verify_pinned(
    parent: &File,
    name: &str,
    id: Option<(u64, u64)>,
    fd: Option<&File>,
) -> io::Result<()> {
    let want = id.ok_or(ErrorKind::PermissionDenied)?;
    if let Some(fd) = fd {
        verify_owned(fd, 0o700)?;
        check(file_id(fd)? == want)?;
    }
    lstat_dir(parent, name, Some(want)).map(|_| ())
}
pub fn verify_regular_file(parent: &File, name: &str, mode: u32) -> io::Result<File> {
    let fl = DIR_OPEN_FLAGS - OFlag::O_DIRECTORY;
    let file = File::from(openat(parent, name, fl, Mode::empty())?);
    verify_owned(&file, mode)?;
    let (m, n) = (
        file.metadata()?,
        fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW)?,
    );
    check(m.is_file() && m.nlink() == 1 && (m.dev(), m.ino()) == (n.st_dev as u64, n.st_ino))?;
    Ok(file)
}
pub fn is_absent(parent: &File, name: &str) -> io::Result<()> {
    check(matches!(
        fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW),
        Err(Errno::ENOENT)
    ))
}
pub fn open_verified_tmp_root() -> io::Result<(File, PathBuf)> {
    let chk = |fd: &File, mask: u32, want: u32| -> io::Result<()> {
        let m = fd.metadata()?;
        check(m.is_dir() && m.uid() == 0 && (m.mode() & mask) == want)
    };
    let root = File::from(open("/", DIR_OPEN_FLAGS, Mode::empty())?);
    chk(&root, 0o022, 0)?;
    #[cfg(target_os = "macos")]
    let (parent, tmp_path) = {
        let private = open_dir_at(&root, "private")?;
        chk(&private, 0o022, 0)?;
        (private, PathBuf::from("/private/tmp"))
    };
    #[cfg(not(target_os = "macos"))]
    let (parent, tmp_path) = (root, PathBuf::from("/tmp"));
    let tmp = open_dir_at(&parent, "tmp")?;
    chk(&tmp, 0o7777, 0o1777)?;
    Ok((tmp, tmp_path))
}
pub fn random_bytes() -> io::Result<[u8; 16]> {
    let mut b = [0u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| io::Error::other("csprng unavailable"))?;
    Ok(b)
}
pub fn format_dir_name(prefix: &str, bytes: [u8; 16]) -> String {
    format!("{prefix}{:032x}", u128::from_be_bytes(bytes))
}

/// Identity-pinned, stage-tracked RAII guard owning one private `0o700` directory.
pub struct SecureTempDir {
    parent_fd: File,
    path: PathBuf,
    name: String,
    dir_id: Option<(u64, u64)>,
    dir_fd: Option<File>,
    removed: bool,
    retained: bool,
    tag: &'static str,
}

impl SecureTempDir {
    pub fn mkdir_unique_in(
        parent_fd: File,
        parent_path: &Path,
        tag: &'static str,
        max_attempts: usize,
        mut next_name: impl FnMut(usize) -> io::Result<String>,
    ) -> io::Result<Option<Self>> {
        for attempt in 0..max_attempts {
            let name = next_name(attempt)?;
            match mkdirat(&parent_fd, name.as_str(), Mode::S_IRWXU) {
                Ok(()) => {
                    let path = parent_path.join(&name);
                    let (dir_id, dir_fd, removed, retained) = (None, None, false, false);
                    return Ok(Some(Self {
                        parent_fd,
                        path,
                        name,
                        dir_id,
                        dir_fd,
                        removed,
                        retained,
                        tag,
                    }));
                }
                Err(Errno::EEXIST) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(None)
    }
    pub fn pin(&mut self) -> io::Result<(u64, u64)> {
        let id = lstat_dir(&self.parent_fd, &self.name, None)?;
        self.dir_id = Some(id);
        Ok(id)
    }
    pub fn open(&mut self) -> io::Result<&File> {
        check(self.dir_id.is_some())?;
        self.dir_fd = Some(open_dir_at(&self.parent_fd, &self.name)?);
        self.verify().inspect_err(|_| self.retained = true)?;
        self.dir_fd()
    }
    pub fn verify(&self) -> io::Result<()> {
        verify_pinned(
            &self.parent_fd,
            &self.name,
            self.dir_id,
            self.dir_fd.as_ref(),
        )
    }
    pub fn verify_root(&self) -> io::Result<()> {
        check(file_id(&open_verified_tmp_root()?.0)? == file_id(&self.parent_fd)?)
    }
    pub fn remove_dir(&mut self) -> io::Result<()> {
        if self.removed {
            return Ok(());
        }
        check(!self.retained)?;
        self.verify()?;
        unlinkat(
            &self.parent_fd,
            self.name.as_str(),
            UnlinkatFlags::RemoveDir,
        )?;
        self.removed = true;
        Ok(())
    }
    pub fn parent_and_name(&self) -> (&File, &str) {
        (&self.parent_fd, &self.name)
    }
    pub fn dir_fd(&self) -> io::Result<&File> {
        self.dir_fd
            .as_ref()
            .ok_or_else(|| ErrorKind::InvalidData.into())
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn is_removed(&self) -> bool {
        self.removed
    }
    pub fn disarm(&mut self, removed: bool) {
        self.removed |= removed;
        self.retained |= !removed;
    }
    #[cfg(test)]
    pub(crate) fn clear_pin_for_test(&mut self) {
        self.dir_id = None;
    }
}

impl Drop for SecureTempDir {
    fn drop(&mut self) {
        if !self.removed
            && !self.retained
            && let Err(err) = self.remove_dir()
        {
            report_stderr(self.tag, "drop-remove", format_args!("{:?}", err.kind()));
        }
    }
}
