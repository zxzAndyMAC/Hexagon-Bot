//! Unified 52-byte short-root UDS binder (`/private/tmp/hx-m-<32hex>/s` on macOS) (`WD-FIX-H2`).
//! Thin wrapper over `platform::secure_temp_dir`: `<= 103B` UDS check, `fchmodat 0o600`, cleanup.

use crate::{
    Error, Result,
    platform::secure_temp_dir::{
        MAX_COLLISION_RETRIES, SecureTempDir, format_dir_name, lstat_entry, open_verified_tmp_root,
        random_bytes, report_stderr,
    },
};
use nix::{
    sys::stat::{FchmodatFlags, Mode, SFlag, fchmodat},
    unistd::{UnlinkatFlags, unlinkat},
};
use std::{
    fs::File,
    io,
    os::unix::{ffi::OsStrExt, net::UnixListener},
    path::{Path, PathBuf},
};

pub(crate) const MAX_SUN_PATH_BYTES: usize = 103;
const SOCKET_LEAF: &str = "s";
const DIR_PREFIX: &str = "hx-m-";

pub(crate) fn validate_sun_path(path: &Path) -> Result<()> {
    let b = path.as_os_str().as_bytes();
    (!b.is_empty() && !b.contains(&0) && b.len() <= MAX_SUN_PATH_BYTES)
        .then_some(())
        .ok_or(Error::Invalid)
}
fn denied<T, E>(res: std::result::Result<T, E>) -> Result<T> {
    res.map_err(|_| Error::Denied)
}
fn stat_socket(dir: &File, want: Option<(u64, u64)>, mode: Option<u32>) -> Result<(u64, u64)> {
    denied(lstat_entry(dir, SOCKET_LEAF, SFlag::S_IFSOCK, want, mode))
}

/// Stage-tracked, identity-verified RAII guard owning one private `0o700` dir and its `s` socket.
pub(crate) struct SocketDirGuard {
    dir: SecureTempDir,
    socket_path: PathBuf,
    socket_id: Option<(u64, u64)>,
    socket_removed: bool,
}

impl SocketDirGuard {
    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket_path
    }
    pub(crate) fn cleanup(&mut self) -> Result<()> {
        if self.dir.is_removed() {
            return Ok(());
        }
        denied(self.dir.verify())?;
        if !self.socket_removed {
            let (fd, want) = (
                denied(self.dir.dir_fd())?,
                self.socket_id.ok_or(Error::Denied)?,
            );
            stat_socket(fd, Some(want), None)?;
            denied(unlinkat(fd, SOCKET_LEAF, UnlinkatFlags::NoRemoveDir))?;
            self.socket_removed = true;
        }
        denied(self.dir.remove_dir())
    }
}

impl Drop for SocketDirGuard {
    fn drop(&mut self) {
        if !self.dir.is_removed()
            && let Err(err) = self.cleanup()
        {
            self.dir.disarm(false);
            report_stderr("ADE-SOCKET", "drop-failed", &err);
        }
    }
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
    let pick = |i| match &mut next_name {
        Some(f) => f(i).map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied)),
        None => Ok(format_dir_name(DIR_PREFIX, random_bytes()?)),
    };
    let mut dir = denied(SecureTempDir::mkdir_unique_in(
        parent_tmp_fd,
        parent_path,
        "ADE-SOCKET",
        MAX_COLLISION_RETRIES,
        pick,
    ))?
    .ok_or(Error::Exhausted)?;
    let dir_path = dir.path().to_path_buf();
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforePin, &dir_path)?;
    let _ = dir.pin();
    let mut guard = SocketDirGuard {
        socket_path: dir_path.join(SOCKET_LEAF),
        dir,
        socket_id: None,
        socket_removed: true,
    };
    #[cfg(test)]
    fire(&mut on_stage, BindStage::AfterMkdir, &dir_path)?;
    denied(guard.dir.open())?;
    validate_sun_path(&guard.socket_path)?;
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforeBind, &dir_path)?;
    denied(guard.dir.verify())?;
    let listener = UnixListener::bind(&guard.socket_path)?;
    let sock_id = stat_socket(denied(guard.dir.dir_fd())?, None, None)?;
    guard.socket_id = Some(sock_id);
    guard.socket_removed = false;
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforeChmod, &dir_path)?;
    let (m600, nf) = (
        Mode::from_bits_truncate(0o600),
        FchmodatFlags::NoFollowSymlink,
    );
    denied(fchmodat(denied(guard.dir.dir_fd())?, SOCKET_LEAF, m600, nf))?;
    #[cfg(test)]
    fire(&mut on_stage, BindStage::BeforePublish, &dir_path)?;
    denied(guard.dir.verify())?;
    stat_socket(denied(guard.dir.dir_fd())?, Some(sock_id), Some(0o600))?;
    listener.set_nonblocking(true)?;
    Ok((listener, guard))
}

pub(crate) fn bind_ade_mcp_socket() -> Result<(UnixListener, SocketDirGuard)> {
    let (tmp_fd, tmp_path) = denied(open_verified_tmp_root())?;
    #[cfg(test)]
    return bind_in_verified_parent(tmp_fd, &tmp_path, None, None);
    #[cfg(not(test))]
    bind_in_verified_parent(tmp_fd, &tmp_path, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::secure_temp_dir::DIR_OPEN_FLAGS;
    use nix::{fcntl::open, sys::stat::mkdirat};
    use std::{
        fs,
        os::unix::fs::{MetadataExt, symlink},
    };

    fn dfd(p: &Path) -> Result<File> {
        Ok(File::from(denied(open(p, DIR_OPEN_FLAGS, Mode::empty()))?))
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
        gu.dir.clear_pin_for_test();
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
        let (m755, nf) = (
            Mode::from_bits_truncate(0o755),
            FchmodatFlags::NoFollowSymlink,
        );
        f_st(&b, "bp-m", BeforePin, &mut |_| {
            denied(fchmodat(dfd(&b)?, "bp-m", m755, nf))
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
            denied(mkdirat(dfd(&b)?, "mk-0700", Mode::S_IRWXU))?;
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
