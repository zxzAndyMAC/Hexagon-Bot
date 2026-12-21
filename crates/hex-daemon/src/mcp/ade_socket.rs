//! Unified 52-byte short-root UDS binder (`/private/tmp/hx-m-<32hex>/s` on macOS) (`WD-FIX-H2`).
//! FD-anchored `open`/`openat`/`mkdirat`/`fstatat`/`fchmodat`/`unlinkat`; zero `TMPDIR`/`umask`.

use crate::{Error, Result};
use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, open, openat},
    sys::stat::{FchmodatFlags, Mode, SFlag, fchmodat, fstatat, mkdirat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fmt::Write as _,
    fs::File,
    io::Write as _,
    os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixListener},
    path::{Path, PathBuf},
};

pub(crate) const MAX_SUN_PATH_BYTES: usize = 103;
const SOCKET_LEAF: &str = "s";
const DIR_PREFIX: &str = "hx-m-";
const MAX_COLLISION_RETRIES: usize = 8;
const DIR_OPEN_FLAGS: OFlag = OFlag::from_bits_truncate(
    OFlag::O_RDONLY.bits()
        | OFlag::O_DIRECTORY.bits()
        | OFlag::O_NOFOLLOW.bits()
        | OFlag::O_CLOEXEC.bits(),
);

pub(crate) fn validate_sun_path(path: &Path) -> Result<()> {
    let b = path.as_os_str().as_bytes();
    (!b.is_empty() && !b.contains(&0) && b.len() <= MAX_SUN_PATH_BYTES)
        .then_some(())
        .ok_or(Error::Invalid)
}

/// Stage-tracked, identity-verified RAII guard owning one private `0o700` dir and its `s` socket.
pub(crate) struct SocketDirGuard {
    parent_tmp_fd: File,
    dir_fd: Option<File>,
    dir_name: String,
    socket_path: PathBuf,
    euid: u32,
    dir_id: Option<(u64, u64)>,
    socket_id: Option<(u64, u64)>,
    socket_removed: bool,
    dir_removed: bool,
}

fn open_dir_at(parent: &File, name: &str) -> Result<File> {
    let fd = openat(parent, name, DIR_OPEN_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?;
    Ok(File::from(fd))
}

fn lstat_verify(
    dir: &File,
    name: &str,
    want: (SFlag, u32, Option<(u64, u64)>, Option<u32>),
) -> Result<(u64, u64)> {
    let st = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
    let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
    let id = (st.st_dev as u64, st.st_ino);
    if kind != want.0
        || st.st_uid != want.1
        || want.2.is_some_and(|w| id != w)
        || want.3.is_some_and(|m| u32::from(st.st_mode & 0o7777) != m)
    {
        return Err(Error::Denied);
    }
    Ok(id)
}

impl SocketDirGuard {
    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket_path
    }
    fn dir_fd(&self) -> Result<&File> {
        self.dir_fd.as_ref().ok_or(Error::Denied)
    }
    fn verify_dir(&self) -> Result<()> {
        let want = self.dir_id.ok_or(Error::Denied)?;
        let spec = (SFlag::S_IFDIR, self.euid, Some(want), Some(0o700));
        lstat_verify(&self.parent_tmp_fd, &self.dir_name, spec).map(|_| ())
    }
    pub(crate) fn cleanup(&mut self) -> Result<()> {
        if self.dir_removed {
            return Ok(());
        }
        self.verify_dir()?;
        if !self.socket_removed {
            let (dir_fd, want) = (self.dir_fd()?, self.socket_id.ok_or(Error::Denied)?);
            let spec = (SFlag::S_IFSOCK, self.euid, Some(want), None);
            lstat_verify(dir_fd, SOCKET_LEAF, spec)?;
            unlinkat(dir_fd, SOCKET_LEAF, UnlinkatFlags::NoRemoveDir).map_err(|_| Error::Denied)?;
            self.socket_removed = true;
        }
        let rm = UnlinkatFlags::RemoveDir;
        unlinkat(&self.parent_tmp_fd, self.dir_name.as_str(), rm).map_err(|_| Error::Denied)?;
        self.dir_removed = true;
        Ok(())
    }
}

impl Drop for SocketDirGuard {
    fn drop(&mut self) {
        if !self.dir_removed
            && let Err(err) = self.cleanup()
        {
            let _ = writeln!(std::io::stderr(), "ade-socket drop failed: {err}");
        }
    }
}

fn open_verified_tmp_root() -> Result<(File, PathBuf)> {
    let chk = |fd: &File, mask: u32, want: u32| -> Result<()> {
        let m = fd.metadata()?;
        (m.is_dir() && m.uid() == 0 && (m.mode() & mask) == want)
            .then_some(())
            .ok_or(Error::Denied)
    };
    let root = File::from(open("/", DIR_OPEN_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?);
    chk(&root, 0, 0)?;
    #[cfg(target_os = "macos")]
    let (parent, tmp_path) = {
        let p = open_dir_at(&root, "private")?;
        chk(&p, 0o002, 0)?;
        (p, PathBuf::from("/private/tmp"))
    };
    #[cfg(not(target_os = "macos"))]
    let (parent, tmp_path) = (root, PathBuf::from("/tmp"));
    let tmp = open_dir_at(&parent, "tmp")?;
    chk(&tmp, 0o7777, 0o1777)?;
    Ok((tmp, tmp_path))
}

fn random_dir_name() -> Result<String> {
    let (mut raw, rng) = ([0u8; 16], SystemRandom::new());
    rng.fill(&mut raw).map_err(|_| Error::Stopped)?;
    let mut name = String::with_capacity(DIR_PREFIX.len() + 32);
    name.push_str(DIR_PREFIX);
    for b in raw {
        let _ = write!(name, "{b:02x}");
    }
    Ok(name)
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum BindStage {
    BeforePin,
    AfterMkdir,
    BeforeBind,
    BeforeChmod,
    BeforePublish,
}

#[cfg(test)]
type StageFn<'a> = Option<&'a mut dyn FnMut(BindStage, &Path) -> Result<()>>;

#[cfg(test)]
fn fire(on: &mut StageFn<'_>, s: BindStage, dir: &Path) -> Result<()> {
    on.as_mut().map_or(Ok(()), |f| f(s, dir))
}

fn bind_in_verified_parent(
    parent_tmp_fd: File,
    parent_path: &Path,
    mut next_name: Option<&mut dyn FnMut(usize) -> Result<String>>,
    #[cfg(test)] mut on_stage: StageFn<'_>,
) -> Result<(UnixListener, SocketDirGuard)> {
    let euid = geteuid().as_raw();
    let mut created = None;
    for attempt in 0..MAX_COLLISION_RETRIES {
        let name = match &mut next_name {
            Some(f) => f(attempt)?,
            None => random_dir_name()?,
        };
        match mkdirat(&parent_tmp_fd, name.as_str(), Mode::S_IRWXU) {
            Ok(()) => {
                created = Some(name);
                break;
            }
            Err(Errno::EEXIST) => continue,
            Err(_) => return Err(Error::Denied),
        }
    }
    let dir_name = created.ok_or(Error::Exhausted)?;
    let dir_path = parent_path.join(&dir_name);
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforePin, &dir_path)?;
    let pin = (SFlag::S_IFDIR, euid, None, Some(0o700));
    let dir_id = lstat_verify(&parent_tmp_fd, &dir_name, pin).ok();
    let mut guard = SocketDirGuard {
        parent_tmp_fd,
        dir_fd: None,
        socket_path: dir_path.join(SOCKET_LEAF),
        dir_name,
        euid,
        dir_id,
        socket_id: None,
        socket_removed: true,
        dir_removed: false,
    };
    #[cfg(test)]
    fire(&mut on_stage, BindStage::AfterMkdir, &dir_path)?;
    let pinned = guard.dir_id.ok_or(Error::Denied)?;
    let dir_fd = open_dir_at(&guard.parent_tmp_fd, &guard.dir_name)?;
    let dm = dir_fd.metadata()?;
    let dm_ok = dm.is_dir() && dm.uid() == euid && (dm.mode() & 0o7777) == 0o700;
    if !dm_ok || (dm.dev(), dm.ino()) != pinned {
        return Err(Error::Denied);
    }
    guard.dir_fd = Some(dir_fd);
    validate_sun_path(&guard.socket_path)?;
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforeBind, &dir_path)?;
    guard.verify_dir()?;
    let listener = UnixListener::bind(&guard.socket_path)?;
    let pre = (SFlag::S_IFSOCK, euid, None, None);
    let sock_id = lstat_verify(guard.dir_fd()?, SOCKET_LEAF, pre)?;
    guard.socket_id = Some(sock_id);
    guard.socket_removed = false;
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforeChmod, &dir_path)?;
    let m600 = Mode::from_bits_truncate(0o600);
    let nf = FchmodatFlags::NoFollowSymlink;
    fchmodat(guard.dir_fd()?, SOCKET_LEAF, m600, nf).map_err(|_| Error::Denied)?;
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforePublish, &dir_path)?;
    guard.verify_dir()?;
    let post = (SFlag::S_IFSOCK, euid, Some(sock_id), Some(0o600));
    lstat_verify(guard.dir_fd()?, SOCKET_LEAF, post)?;
    listener.set_nonblocking(true)?;
    Ok((listener, guard))
}

pub(crate) fn bind_ade_mcp_socket() -> Result<(UnixListener, SocketDirGuard)> {
    let (tmp_fd, tmp_path) = open_verified_tmp_root()?;
    #[cfg(test)]
    return bind_in_verified_parent(tmp_fd, &tmp_path, None, None);
    #[cfg(not(test))]
    bind_in_verified_parent(tmp_fd, &tmp_path, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn dfd(p: &Path) -> Result<File> {
        let fd = open(p, DIR_OPEN_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?;
        Ok(File::from(fd))
    }
    fn bind_at(b: &Path, name: &str) -> Result<(UnixListener, SocketDirGuard)> {
        let mut f = |_| Ok(name.to_owned());
        bind_in_verified_parent(dfd(b)?, b, Some(&mut f), None)
    }
    fn f_st(
        b: &Path,
        n: &str,
        st: BindStage,
        a: &mut dyn FnMut(&Path) -> Result<()>,
    ) -> Result<()> {
        let mut f = |_| Ok(n.to_owned());
        let mut on = |s, d: &Path| if s == st { a(d) } else { Ok(()) };
        assert!(bind_in_verified_parent(dfd(b)?, b, Some(&mut f), Some(&mut on)).is_err());
        Ok(())
    }
    #[test]
    fn sun_path_early_pin_fault_injection_and_stage_tracked_cleanup() -> Result<()> {
        use BindStage::{AfterMkdir, BeforeBind, BeforeChmod, BeforePin, BeforePublish};
        let tmp = tempfile::tempdir_in("/tmp")?;
        let b = tmp.path().canonicalize()?;
        let n = MAX_SUN_PATH_BYTES - b.as_os_str().as_bytes().len() - 3;
        let (n103, n104) = ("a".repeat(n), "b".repeat(n + 1));
        assert_eq!(b.join(&n103).join("s").as_os_str().as_bytes().len(), 103);
        let (_l, mut g) = bind_at(&b, &n103)?;
        assert!(g.cleanup().is_ok() && !b.join(&n103).exists() && g.cleanup().is_ok());
        assert!(bind_at(&b, &n104).is_err() && !b.join(&n104).exists());
        assert!(validate_sun_path(Path::new(std::ffi::OsStr::from_bytes(b"/tmp/\0/s"))).is_err());
        let (occ, sym) = (b.join("hx-m-occ"), b.join("hx-m-sym"));
        fs::write(&occ, b"foreign")?;
        symlink(&occ, &sym)?;
        let mut seq = |i: usize| Ok(["hx-m-occ", "hx-m-sym", "hx-m-ok"][i.min(2)].into());
        let (_l2, mut g2) = bind_in_verified_parent(dfd(&b)?, &b, Some(&mut seq), None)?;
        assert!(fs::read(&occ)? == b"foreign" && sym.symlink_metadata()?.is_symlink());
        g2.cleanup()?;
        let (lu, mut gu) = bind_at(&b, "hx-m-unp")?;
        drop(lu);
        gu.dir_id = None;
        assert!(gu.cleanup().is_err() && b.join("hx-m-unp").exists());
        drop(gu);
        assert!(b.join("hx-m-unp").exists());
        fs::remove_dir_all(b.join("hx-m-unp"))?;
        let stages = [
            ("mk", AfterMkdir),
            ("b", BeforeBind),
            ("c", BeforeChmod),
            ("p", BeforePublish),
        ];
        for (tag, st) in stages {
            f_st(&b, tag, st, &mut |_| Err(Error::Denied))?;
            assert!(!b.join(tag).exists());
        }
        let m755 = Mode::from_bits_truncate(0o755);
        let nf = FchmodatFlags::NoFollowSymlink;
        f_st(&b, "bp-m", BeforePin, &mut |_| {
            fchmodat(dfd(&b)?, "bp-m", m755, nf).map_err(|_| Error::Denied)
        })?;
        assert_eq!(b.join("bp-m").symlink_metadata()?.mode() & 0o7777, 0o755);
        f_st(&b, "mk-s", AfterMkdir, &mut |d| {
            fs::remove_dir(d)?;
            symlink(&occ, d).map_err(Into::into)
        })?;
        assert!(b.join("mk-s").symlink_metadata()?.is_symlink() && fs::read(&occ)? == b"foreign");
        // (b) Same UID + same 0700 mode BUT different (dev, ino): never deleted, returns Err.
        f_st(&b, "mk-0700", AfterMkdir, &mut |d| {
            fs::remove_dir(d)?;
            mkdirat(dfd(&b)?, "mk-0700", Mode::S_IRWXU).map_err(|_| Error::Denied)?;
            fs::write(d.join("k"), b"same-mode").map_err(Into::into)
        })?;
        assert_eq!(fs::read(b.join("mk-0700/k"))?, b"same-mode");
        f_st(&b, "pb", BeforeBind, &mut |d| {
            fs::remove_dir(d)?;
            fs::write(d, b"pb").map_err(Into::into)
        })?;
        assert_eq!(fs::read(b.join("pb"))?, b"pb");
        f_st(&b, "pp", BeforePublish, &mut |d| {
            fs::remove_file(d.join("s"))?;
            fs::write(d.join("s"), b"pp").map_err(Into::into)
        })?;
        assert_eq!(fs::read(b.join("pp/s"))?, b"pp");
        let (la, mut ga) = bind_at(&b, "stg-a")?;
        drop(la);
        let sa = ga.socket_path().to_path_buf();
        fs::remove_file(&sa)?;
        fs::write(&sa, b"keep-a")?;
        assert!(ga.cleanup().is_err() && ga.cleanup().is_err() && fs::read(&sa)? == b"keep-a");
        let (lb, mut gb) = bind_at(&b, "stg-b")?;
        drop(lb);
        let extra = b.join("stg-b/extra");
        fs::write(&extra, b"blk")?;
        assert!(gb.cleanup().is_err() && !gb.socket_path().exists() && gb.cleanup().is_err());
        fs::remove_file(&extra)?;
        assert!(gb.cleanup().is_ok() && !b.join("stg-b").exists() && gb.cleanup().is_ok());
        Ok(())
    }
}
