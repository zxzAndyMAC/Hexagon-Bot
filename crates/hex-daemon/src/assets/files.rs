use crate::{Error, Result};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::{Mode, fstatat, mkdirat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

const FLAGS: OFlag = OFlag::O_CLOEXEC
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK);

pub(super) fn directory(path: &Path) -> Result<File> {
    let mut dir = File::open("/")?;
    for part in path
        .strip_prefix("/")
        .map_err(|_| Error::Denied)?
        .components()
    {
        let Component::Normal(name) = part else {
            return Err(Error::Denied);
        };
        dir = File::from(
            openat(&dir, name, FLAGS | OFlag::O_DIRECTORY, Mode::empty())
                .map_err(|_| Error::Denied)?,
        );
    }
    Ok(dir)
}
pub(super) fn private(dir: &File, name: &str) -> Result<Arc<File>> {
    let parent = dir.metadata()?;
    if parent.uid() != geteuid().as_raw() || parent.mode() & 0o022 != 0 {
        return Err(Error::Denied);
    }
    match mkdirat(dir, name, Mode::S_IRWXU) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(_) => return Err(Error::Denied),
    }
    let file = File::from(
        openat(dir, name, FLAGS | OFlag::O_DIRECTORY, Mode::empty()).map_err(|_| Error::Denied)?,
    );
    let m = file.metadata()?;
    if m.uid() != geteuid().as_raw() || m.mode() & 0o077 != 0 {
        return Err(Error::Denied);
    }
    Ok(Arc::new(file))
}
pub(super) fn file(dir: &File, name: &str, flags: OFlag) -> Result<File> {
    let file = File::from(
        openat(dir, name, FLAGS | flags, Mode::from_bits_truncate(0o600))
            .map_err(|_| Error::Denied)?,
    );
    let m = file.metadata()?;
    if !m.is_file() || m.uid() != geteuid().as_raw() || m.mode() & 0o077 != 0 || m.nlink() != 1 {
        return Err(Error::Denied);
    }
    Ok(file)
}
pub(super) fn listing(dir: &File) -> Result<Dir> {
    Dir::openat(dir, ".", FLAGS | OFlag::O_DIRECTORY, Mode::empty()).map_err(|_| Error::Denied)
}
pub(super) fn digest(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn read(dir: &File, name: &str, len: u64, hash: &str) -> Result<Vec<u8>> {
    let f = file(dir, name, OFlag::O_RDONLY)?;
    verified(f, len, hash)
}
pub(super) fn verified(f: File, len: u64, hash: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(len as usize + 1);
    f.take(len + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len || digest(&bytes) != hash {
        return Err(Error::Denied);
    }
    Ok(bytes)
}

pub(super) struct Part {
    dir: Arc<File>,
    name: String,
    handle: File,
    unlinked: AtomicBool,
}
impl Drop for Part {
    fn drop(&mut self) {
        if !self.unlinked.load(Ordering::Relaxed) {
            let _ = self.unlink();
        }
    }
}
impl Part {
    pub fn unlink(&self) -> Result<()> {
        unlinkat(
            self.dir.as_ref(),
            self.name.as_str(),
            UnlinkatFlags::NoRemoveDir,
        )
        .map_err(|_| Error::Denied)?;
        self.unlinked.store(true, Ordering::Relaxed);
        Ok(())
    }
    pub fn new(dir: &Arc<File>, bytes: &[u8]) -> Result<Self> {
        let name = format!(".part-{}", Uuid::now_v7());
        // Take the lock at open so even a second store's startup sweep skips this part.
        let handle = file(
            dir,
            &name,
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_EXLOCK,
        )?;
        let mut part = Self {
            dir: dir.clone(),
            name,
            handle,
            unlinked: AtomicBool::new(false),
        };
        #[cfg(test)]
        super::lifecycle::pause_next_file_operation()?;
        part.handle.write_all(bytes)?;
        Ok(part)
    }
    pub fn append(&self, bytes: &[u8]) -> Result<()> {
        (&self.handle).write_all(bytes)?;
        Ok(())
    }
    pub fn verified(&self, len: u64, hash: &str) -> Result<Vec<u8>> {
        read(&self.dir, &self.name, len, hash)
    }
}
pub(super) fn publish(dir: &Arc<File>, bytes: &[u8]) -> Result<String> {
    let hash = digest(bytes);
    // Rename inside the same directory so a crash cannot leave a second hard link.
    match fstatat(dir.as_ref(), hash.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) {
        Err(Errno::ENOENT) => {
            let part = Part::new(dir, bytes)?;
            part.handle.sync_all()?;
            renameat(
                dir.as_ref(),
                part.name.as_str(),
                dir.as_ref(),
                hash.as_str(),
            )
            .map_err(|_| Error::Denied)?;
            part.unlinked.store(true, Ordering::Relaxed);
        }
        Ok(_) => {}
        Err(_) => return Err(Error::Denied),
    }
    read(dir, &hash, bytes.len() as u64, &hash)?;
    Ok(hash)
}
pub(super) fn sweep(dir: &File, age: Duration) -> Result<()> {
    #[cfg(test)]
    super::lifecycle::pause_next_file_operation()?;
    for item in listing(dir)?.iter() {
        let item = item.map_err(|_| Error::Denied)?;
        let Ok(name) = item.file_name().to_str() else {
            continue;
        };
        let Some(id) = name.strip_prefix(".part-") else {
            continue;
        };
        if !Uuid::try_parse(id).is_ok_and(|u| u.get_version_num() == 7 && u.to_string() == id) {
            continue;
        }
        let Ok(f) = file(dir, name, OFlag::O_RDONLY | OFlag::O_EXLOCK) else {
            continue;
        };
        if f.metadata()?.modified()?.elapsed().is_ok_and(|d| d >= age) {
            unlinkat(dir, name, UnlinkatFlags::NoRemoveDir).map_err(|_| Error::Denied)?;
        }
    }
    Ok(())
}
pub(super) fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
