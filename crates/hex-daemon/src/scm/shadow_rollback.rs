//! Atomic `setAside + finalizer` workspace rollback engine for `RevertTurnCheckpoint`.
//!
//! Pre-validates every affected path against `O_NOFOLLOW` and `PrivacyShield` before mutating
//! disk, stages removed/overwritten files in a private sibling `.hex-write-setaside-<uuid>`
//! directory on the same filesystem, and automatically compensates all prior steps on failure.

use super::shadow_io::{DIR_FLAGS, FILE_READ_FLAGS, load_workspace_shield, open_dir_nofollow};
use crate::{Error, Result};
use hex_core::PrivacyShield;
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::{Mode, SFlag, fstatat, mkdirat},
    unistd::{UnlinkatFlags, unlinkat},
};
use std::{
    fs::{File, Permissions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};
use uuid::Uuid;

/// Single file action in a `RevertTurnCheckpoint` rollback plan.
pub(crate) enum RollbackOp {
    RemoveCreated {
        rel_path: String,
    },
    RestoreFile {
        rel_path: String,
        bytes: Vec<u8>,
        executable: bool,
    },
}

impl RollbackOp {
    fn rel_path(&self) -> &str {
        match self {
            Self::RemoveCreated { rel_path } | Self::RestoreFile { rel_path, .. } => rel_path,
        }
    }
}

#[derive(Default)]
struct RollbackJournal {
    moved_created: Vec<(String, String)>,
    backed_up: Vec<(String, String, u32)>,
    created_missing: Vec<String>,
    created_dirs: Vec<String>,
}

struct TempRestoreGuard<'a> {
    dir: &'a File,
    name: String,
    armed: bool,
}

impl Drop for TempRestoreGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlinkat(self.dir, self.name.as_str(), UnlinkatFlags::NoRemoveDir);
        }
    }
}

/// Executes a `RevertTurnCheckpoint` rollback atomically using a private sibling
/// `.hex-write-setaside-<uuid>` staging directory and automatic compensation finalizer.
pub(crate) fn execute_setaside_rollback(
    workspace_root: &Path,
    ops: &[RollbackOp],
    max_file_bytes: u64,
    fault_at_step: Option<usize>,
) -> Result<Vec<String>> {
    let root_fd = open_dir_nofollow(workspace_root)?;
    let (shield, _) = load_workspace_shield(&root_fd)?;
    for op in ops {
        prevalidate_rollback_path(&root_fd, &shield, op.rel_path(), max_file_bytes)?;
    }

    let setaside_name = format!(".hex-write-setaside-{}", Uuid::now_v7());
    mkdirat(&root_fd, setaside_name.as_str(), Mode::S_IRWXU).map_err(|_| Error::Denied)?;
    let setaside_fd = match openat(&root_fd, setaside_name.as_str(), DIR_FLAGS, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(_) => {
            let _ = unlinkat(&root_fd, setaside_name.as_str(), UnlinkatFlags::RemoveDir);
            return Err(Error::Denied);
        }
    };

    let mut journal = RollbackJournal::default();
    let result = apply_rollback_ops(
        &root_fd,
        &setaside_fd,
        ops,
        max_file_bytes,
        fault_at_step,
        &mut journal,
    );
    match result {
        Ok(mut files) => {
            cleanup_setaside(&root_fd, &setaside_fd, &setaside_name);
            files.sort();
            Ok(files)
        }
        Err(err) => {
            compensate_rollback(&root_fd, &setaside_fd, &journal);
            cleanup_setaside(&root_fd, &setaside_fd, &setaside_name);
            Err(err)
        }
    }
}

fn prevalidate_rollback_path(
    root_fd: &File,
    shield: &PrivacyShield,
    rel_path: &str,
    max_file_bytes: u64,
) -> Result<()> {
    if !shield.evaluate(rel_path, false).is_allowed() {
        return Err(Error::Denied);
    }
    let mut ancestor = String::new();
    if let Some((parent_rel, _)) = rel_path.rsplit_once('/') {
        for seg in parent_rel.split('/') {
            if !ancestor.is_empty() {
                ancestor.push('/');
            }
            ancestor.push_str(seg);
            if !shield.evaluate(&ancestor, true).is_allowed() {
                return Err(Error::Denied);
            }
        }
    }

    let mut cur = root_fd.try_clone()?;
    let (parent_rel, leaf) = rel_path
        .rsplit_once('/')
        .map_or((None, rel_path), |(p, l)| (Some(p), l));
    if let Some(parent) = parent_rel {
        for seg in parent.split('/') {
            match openat(&cur, seg, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => cur = File::from(fd),
                Err(Errno::ENOENT) => return Ok(()),
                Err(_) => return Err(Error::Denied),
            }
        }
    }
    match fstatat(&cur, leaf, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
            if kind != SFlag::S_IFREG
                || st.st_nlink != 1
                || st.st_size < 0
                || (st.st_size as u64) > max_file_bytes
            {
                return Err(Error::Denied);
            }
            Ok(())
        }
        Err(Errno::ENOENT) => Ok(()),
        Err(_) => Err(Error::Denied),
    }
}

fn apply_rollback_ops(
    root_fd: &File,
    setaside_fd: &File,
    ops: &[RollbackOp],
    max_file_bytes: u64,
    fault_at_step: Option<usize>,
    journal: &mut RollbackJournal,
) -> Result<Vec<String>> {
    let mut step = 0_usize;
    let mut slot_seq = 0_usize;
    let mut reverted = Vec::with_capacity(ops.len());

    for op in ops {
        let RollbackOp::RemoveCreated { rel_path } = op else {
            continue;
        };
        let Some((parent, leaf)) = open_parent_if_exists(root_fd, rel_path)? else {
            reverted.push(rel_path.clone());
            continue;
        };
        match fstatat(&parent, leaf, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Err(Errno::ENOENT) => {
                reverted.push(rel_path.clone());
                continue;
            }
            Ok(st) => {
                let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
                if kind != SFlag::S_IFREG || st.st_nlink != 1 {
                    return Err(Error::Denied);
                }
            }
            Err(_) => return Err(Error::Denied),
        }
        if fault_at_step == Some(step) {
            return Err(Error::Io(std::io::Error::other("injected rollback fault")));
        }
        step += 1;
        let slot = format!("c-{slot_seq}");
        slot_seq += 1;
        renameat(&parent, leaf, setaside_fd, slot.as_str()).map_err(|_| Error::Denied)?;
        journal.moved_created.push((rel_path.clone(), slot));
        reverted.push(rel_path.clone());
    }

    for op in ops {
        let RollbackOp::RestoreFile {
            rel_path,
            bytes,
            executable,
        } = op
        else {
            continue;
        };
        let (parent, leaf) = ensure_parent_dirs(root_fd, rel_path, &mut journal.created_dirs)?;
        let live_mode = match fstatat(&parent, leaf, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) => {
                let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
                if kind != SFlag::S_IFREG
                    || st.st_nlink != 1
                    || st.st_size < 0
                    || (st.st_size as u64) > max_file_bytes
                {
                    return Err(Error::Denied);
                }
                let live_fd = openat(&parent, leaf, FILE_READ_FLAGS, Mode::empty())
                    .map_err(|_| Error::Denied)?;
                let live_file = File::from(live_fd);
                let live_meta = live_file.metadata()?;
                if !live_meta.is_file()
                    || live_meta.nlink() != 1
                    || live_meta.len() > max_file_bytes
                {
                    return Err(Error::Denied);
                }
                let live_mode = live_meta.mode() & 0o777;
                let mut live_bytes = Vec::with_capacity((live_meta.len() as usize).min(64 * 1024));
                (&live_file)
                    .take(max_file_bytes.saturating_add(1))
                    .read_to_end(&mut live_bytes)?;
                if (live_bytes.len() as u64) > max_file_bytes {
                    return Err(Error::Denied);
                }
                let slot = format!("b-{slot_seq}");
                slot_seq += 1;
                write_file_at(setaside_fd, &slot, &live_bytes, 0o600)?;
                journal.backed_up.push((rel_path.clone(), slot, live_mode));
                Some(live_mode)
            }
            Err(Errno::ENOENT) => None,
            Err(_) => return Err(Error::Denied),
        };
        if fault_at_step == Some(step) {
            return Err(Error::Io(std::io::Error::other("injected rollback fault")));
        }
        step += 1;
        let mode = restored_mode(*executable, live_mode);
        atomic_replace_at(&parent, leaf, bytes, mode)?;
        if live_mode.is_none() {
            journal.created_missing.push(rel_path.clone());
        }
        reverted.push(rel_path.clone());
    }

    Ok(reverted)
}

fn restored_mode(executable: bool, live_mode: Option<u32>) -> u32 {
    let git_mode = if executable { 0o755 } else { 0o644 };
    let Some(m) = live_mode else { return git_mode };
    // Git records executability, while the live file limits who may read or execute.
    let mask =
        0o700 | if m & 0o040 != 0 { 0o050 } else { 0 } | if m & 0o004 != 0 { 0o005 } else { 0 };
    git_mode & mask
}

fn open_parent_if_exists<'a>(root_fd: &File, rel_path: &'a str) -> Result<Option<(File, &'a str)>> {
    let (parent_rel, leaf) = rel_path
        .rsplit_once('/')
        .map_or((None, rel_path), |(p, l)| (Some(p), l));
    let mut cur = root_fd.try_clone()?;
    if let Some(parent) = parent_rel {
        for seg in parent.split('/') {
            match openat(&cur, seg, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => cur = File::from(fd),
                Err(Errno::ENOENT) => return Ok(None),
                Err(_) => return Err(Error::Denied),
            }
        }
    }
    Ok(Some((cur, leaf)))
}

fn ensure_parent_dirs<'a>(
    root_fd: &File,
    rel_path: &'a str,
    created_dirs: &mut Vec<String>,
) -> Result<(File, &'a str)> {
    let (parent_rel, leaf) = rel_path
        .rsplit_once('/')
        .map_or((None, rel_path), |(p, l)| (Some(p), l));
    let mut cur = root_fd.try_clone()?;
    let mut acc = String::new();
    if let Some(parent) = parent_rel {
        for seg in parent.split('/') {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            match openat(&cur, seg, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => cur = File::from(fd),
                Err(Errno::ENOENT) => {
                    mkdirat(&cur, seg, Mode::from_bits_truncate(0o755))
                        .map_err(|_| Error::Denied)?;
                    created_dirs.push(acc.clone());
                    let fd =
                        openat(&cur, seg, DIR_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?;
                    cur = File::from(fd);
                }
                Err(_) => return Err(Error::Denied),
            }
        }
    }
    Ok((cur, leaf))
}

fn write_file_at(dir: &File, name: &str, bytes: &[u8], mode: u32) -> Result<()> {
    let fd = openat(
        dir,
        name,
        OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(|_| Error::Denied)?;
    let mut file = File::from(fd);
    file.set_permissions(Permissions::from_mode(mode))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn atomic_replace_at(dir: &File, leaf: &str, bytes: &[u8], mode: u32) -> Result<()> {
    let temp = format!(".hex-write-restore-{}", Uuid::now_v7());
    let mut guard = TempRestoreGuard {
        dir,
        name: temp.clone(),
        armed: true,
    };
    write_file_at(dir, &temp, bytes, mode)?;
    renameat(dir, temp.as_str(), dir, leaf).map_err(|_| Error::Denied)?;
    guard.armed = false;
    Ok(())
}

fn compensate_rollback(root_fd: &File, setaside_fd: &File, journal: &RollbackJournal) {
    for rel_path in journal.created_missing.iter().rev() {
        if let Ok(Some((parent, leaf))) = open_parent_if_exists(root_fd, rel_path) {
            let _ = unlinkat(&parent, leaf, UnlinkatFlags::NoRemoveDir);
        }
    }
    for dir_rel in journal.created_dirs.iter().rev() {
        if let Ok(Some((parent, leaf))) = open_parent_if_exists(root_fd, dir_rel) {
            let _ = unlinkat(&parent, leaf, UnlinkatFlags::RemoveDir);
        }
    }
    for (rel_path, slot, mode) in journal.backed_up.iter().rev() {
        if let Ok(Some((parent, leaf))) = open_parent_if_exists(root_fd, rel_path) {
            if let Ok(fd) = openat(setaside_fd, slot.as_str(), FILE_READ_FLAGS, Mode::empty()) {
                let _ = File::from(fd).set_permissions(Permissions::from_mode(*mode));
            }
            let _ = renameat(setaside_fd, slot.as_str(), &parent, leaf);
        }
    }
    for (rel_path, slot) in journal.moved_created.iter().rev() {
        if let Ok(Some((parent, leaf))) = open_parent_if_exists(root_fd, rel_path) {
            let _ = renameat(setaside_fd, slot.as_str(), &parent, leaf);
        }
    }
}

fn cleanup_setaside(root_fd: &File, setaside_fd: &File, setaside_name: &str) {
    if let Ok(mut reader) = Dir::openat(setaside_fd, ".", DIR_FLAGS, Mode::empty()) {
        for item in reader.iter() {
            let Ok(entry) = item else { continue };
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if !matches!(name, "." | "..") {
                let _ = unlinkat(setaside_fd, name, UnlinkatFlags::NoRemoveDir);
            }
        }
    }
    let _ = unlinkat(root_fd, setaside_name, UnlinkatFlags::RemoveDir);
}
