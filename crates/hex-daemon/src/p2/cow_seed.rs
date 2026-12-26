use super::{directory, run_child, shield};
use crate::{Error, Result};
use hex_core::{CowSeedDecision, CowSeedInput, plan_cow_seed};
use nix::{
    dir::Dir,
    fcntl::{OFlag, openat},
    sys::{stat::Mode, statfs::fstatfs},
};
use std::{fs::File, os::unix::fs::MetadataExt, path::Path, process::Command};

fn scan(dir: &File, prefix: &str, dev: u64, out: &mut Vec<String>) -> Result<()> {
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
    let mut entries = Dir::openat(dir, ".", flags | OFlag::O_DIRECTORY, Mode::empty())
        .map_err(|_| Error::Denied)?;
    for e in entries.iter() {
        let e = e.map_err(|_| Error::Denied)?;
        let name = e.file_name().to_str().map_err(|_| Error::Invalid)?;
        if matches!(name, "." | "..") {
            continue;
        }
        if name.eq_ignore_ascii_case(".git") || out.len() >= 200_000 || prefix.len() > 4096 {
            return Err(Error::Denied);
        }
        let file = File::from(openat(dir, name, flags, Mode::empty()).map_err(|_| Error::Denied)?);
        let m = file.metadata()?;
        if m.dev() != dev {
            return Err(Error::Denied);
        }
        let rel = format!("{prefix}{name}");
        if m.is_dir() {
            let nested = format!("{rel}/");
            out.push(nested.clone());
            scan(&file, &nested, dev, out)?;
        } else if m.is_file() && m.nlink() == 1 {
            out.push(rel)
        } else {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

/// Under the exclusive checkout lease, publish only a verified, link-free staging tree.
pub fn seed_dependencies(source: &Path, target: &Path, name: &str) -> Result<CowSeedDecision> {
    use CowSeedDecision::*;
    if !matches!(name, "node_modules" | ".venv") {
        return Ok(BareOnly);
    }
    let dst = directory(target)?;
    let fs = fstatfs(&dst).map_err(|_| Error::Denied)?;
    let free = fs
        .blocks_available()
        .saturating_mul(u64::from(fs.block_size()));
    if free < hex_core::MIN_COW_FREE_BYTES {
        return Ok(PauseLowSpace);
    }
    let src = source.join(name);
    let dest = target.join(name);
    if dest.symlink_metadata().is_ok() || fs.filesystem_type_name() != "apfs" {
        return Ok(BareOnly);
    }
    let Ok(root) = directory(&src) else {
        return Ok(BareOnly);
    };
    let dev = root.metadata()?.dev();
    if dev != dst.metadata()?.dev() {
        return Ok(BareOnly);
    }
    let mut paths = vec![];
    if scan(&root, "", dev, &mut paths).is_err() {
        return Ok(BareOnly);
    }
    paths.sort();
    let entries: Vec<_> = paths.iter().map(String::as_str).collect();
    for policy in [shield(&directory(source)?)?, shield(&dst)?] {
        let decision = plan_cow_seed(&CowSeedInput {
            directory: name,
            macos_apfs: true,
            source_dev: dev,
            target_dev: dst.metadata()?.dev(),
            free_bytes: free,
            verified_entries: Some(&entries),
            shield: &policy,
        });
        if decision != Clone {
            return Ok(decision);
        }
    }
    let stage = tempfile::tempdir_in(target)?;
    let copy = stage.path().join(name);
    let mut cmd = Command::new("/usr/bin/nice");
    cmd.env_clear()
        .args(["-n", "15", "/bin/cp", "-cRp"])
        .arg(&src)
        .arg(&copy);
    run_child(cmd, false, 120, |_| Ok(()))?;
    let mut copied = vec![];
    scan(&directory(&copy)?, "", dev, &mut copied)?;
    copied.sort();
    if paths != copied
        || dest.symlink_metadata().is_ok()
        || directory(target)?.metadata()?.ino() != dst.metadata()?.ino()
    {
        return Err(Error::Stale);
    }
    std::fs::rename(copy, dest)?;
    Ok(Clone)
}
