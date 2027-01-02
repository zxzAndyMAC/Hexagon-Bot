//! Trusted `O_NOFOLLOW` filesystem I/O, `.hexignore` fail-closed loading,
//! `<shadow_git>/info/exclude` generation, and vetted regular-file walking.

use crate::{Error, Result};
use hex_core::{MAX_HEXIGNORE_BYTES, PrivacyShield, is_index_noise_dir};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
    unistd::geteuid,
};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path},
};
use uuid::Uuid;

const MAX_WALK_DEPTH: usize = 64;

pub(crate) const DIR_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK)
    .union(OFlag::O_CLOEXEC);

pub(crate) const FILE_READ_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK)
    .union(OFlag::O_CLOEXEC);

const STATIC_EXCLUDE_RULES: &str = "\
# Managed by Hexagon Shadow Checkpoint - do not edit manually
.git/
.git/**
target/
node_modules/
.venv/
dist/
build/
.next/
.hexagon/
.ssh/
.gnupg/
.aws/
.kube/
.docker/
.azure/
.gcloud/
.1password/
.env
.env.*
.npmrc
.netrc
.pypirc
.yarnrc
.yarnrc.yml
.git-credentials
.pgpass
.my.cnf
credentials.json
service-account.json
secrets.yaml
secrets.yml
secrets.json
master.key
credentials.yml.enc
terraform.tfstate
terraform.tfstate.backup
id_rsa*
id_ed25519*
id_ecdsa*
id_dsa*
*.pem
*.key
*.p12
*.pfx
*.jks
*.keystore
*.kdbx
*.ovpn
*.ppk
*.age
*.gpg
*.asc
.hex-write-*
";

/// Single vetted regular file yielded during streaming workspace walk (`<= 10 MiB` buffer).
pub(crate) struct VettedFile<'a> {
    pub rel_path: &'a str,
    pub executable: bool,
    pub blob_oid: String,
    pub bytes: &'a [u8],
}

/// Hash the exact Git object header and uncompressed payload.
pub(crate) fn git_object_oid(kind: &str, bytes: &[u8]) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    let header = format!("{kind} {}\0", bytes.len());
    ctx.update(header.as_bytes());
    ctx.update(bytes);
    let digest = ctx.finish();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(40);
    for &byte in digest.as_ref() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Creates (if absent) and verifies a private `0700`, non-symlink, user-owned directory.
pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {
            if let Some(parent) = path.parent()
                && let Ok(dir) = File::open(parent)
            {
                #[cfg(test)]
                super::shadow_cache::SYNCS.set(super::shadow_cache::SYNCS.get() + 1);
                let _ = dir.sync_all();
            }
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    let meta = path.symlink_metadata()?;
    if meta.file_type().is_symlink()
        || !meta.is_dir()
        || meta.uid() != geteuid().as_raw()
        || meta.mode() & 0o777 != 0o700
    {
        return Err(Error::Denied);
    }
    Ok(())
}

/// Opens an absolute canonical directory path component-by-component with `O_NOFOLLOW`.
pub(crate) fn open_dir_nofollow(path: &Path) -> Result<File> {
    if !path.is_absolute() || path.canonicalize()? != path {
        return Err(Error::Denied);
    }
    let mut dir = File::open("/")?;
    for comp in path
        .strip_prefix("/")
        .map_err(|_| Error::Denied)?
        .components()
    {
        let Component::Normal(name) = comp else {
            return Err(Error::Denied);
        };
        let fd = openat(&dir, name, DIR_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?;
        dir = File::from(fd);
    }
    Ok(dir)
}

/// Loads `.hexignore` from a validated workspace root FD. Any symlink, hardlink,
/// oversized, non-UTF-8, or malformed `.hexignore` fails closed (`Error::Denied`).
pub(crate) fn load_workspace_shield(root_fd: &File) -> Result<(PrivacyShield, Option<String>)> {
    let fd = match openat(root_fd, ".hexignore", FILE_READ_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok((PrivacyShield::absent(), None)),
        Err(_) => return Err(Error::Denied),
    };
    let file = File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_HEXIGNORE_BYTES as u64 {
        return Err(Error::Denied);
    }
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_HEXIGNORE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_HEXIGNORE_BYTES {
        return Err(Error::Denied);
    }
    let text = String::from_utf8(bytes).map_err(|_| Error::Denied)?;
    let shield = PrivacyShield::from_hexignore(&text).map_err(|_| Error::Denied)?;
    Ok((shield, Some(text)))
}

/// Refreshes `<shadow_git>/info/exclude` atomically with security, noise, `.hexignore`,
/// and skipped-path rules.
pub(crate) fn write_info_exclude(
    git_dir: &Path,
    raw_hexignore: Option<&str>,
    skipped_paths: &[String],
) -> Result<()> {
    let info_dir = git_dir.join("info");
    match fs::DirBuilder::new().mode(0o700).create(&info_dir) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    let meta = info_dir.symlink_metadata()?;
    if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != geteuid().as_raw() {
        return Err(Error::Denied);
    }

    let mut body = String::from(STATIC_EXCLUDE_RULES);
    if let Some(hexignore) = raw_hexignore {
        body.push_str("# Workspace .hexignore\n");
        for line in hexignore.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                body.push_str(trimmed);
                body.push('\n');
            }
        }
    }
    if !skipped_paths.is_empty() {
        body.push_str("# Skipped symlinks and oversized files\n");
        for rel in skipped_paths {
            if !rel.chars().any(char::is_control) {
                body.push('/');
                body.push_str(rel);
                body.push('\n');
            }
        }
    }

    let dir = nix::fcntl::open(&info_dir, DIR_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?;
    let mut bytes = Vec::new();
    if let Ok(fd) = openat(&dir, "exclude", FILE_READ_FLAGS, Mode::empty())
        && let file = File::from(fd)
        && let Ok(m) = file.metadata()
        && m.is_file()
        && m.nlink() == 1
        && m.uid() == geteuid().as_raw()
        && m.mode() & 0o777 == 0o600
        && m.len() == body.len() as u64
        && file.take(m.len() + 1).read_to_end(&mut bytes).is_ok()
        && bytes == body.as_bytes()
    {
        return Ok(());
    }

    let temp_path = info_dir.join(format!(".exclude-{}", Uuid::now_v7()));
    let mut tmp = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(&temp_path)?;
    if let Err(err) = tmp.write_all(body.as_bytes()).and_then(|()| {
        #[cfg(test)]
        super::shadow_cache::SYNCS.set(super::shadow_cache::SYNCS.get() + 1);
        tmp.sync_all()
    }) {
        let _ = fs::remove_file(&temp_path);
        return Err(err.into());
    }
    drop(tmp);
    fs::rename(&temp_path, info_dir.join("exclude"))?;
    Ok(())
}

struct WalkCtx<'a> {
    shield: &'a PrivacyShield,
    max_file_bytes: u64,
    skipped_paths: Vec<String>,
}

/// Streams vetted workspace regular files one at a time (`nlink == 1`, `<= max_file_bytes`,
/// allowed by `PrivacyShield`) with peak memory bounded to a single file buffer.
pub(crate) fn stream_vetted_files<F>(
    root_fd: &File,
    shield: &PrivacyShield,
    max_file_bytes: u64,
    mut on_file: F,
) -> Result<Vec<String>>
where
    F: FnMut(VettedFile<'_>) -> Result<()>,
{
    let mut ctx = WalkCtx {
        shield,
        max_file_bytes,
        skipped_paths: Vec::new(),
    };
    walk_dir(root_fd, "", 0, &mut ctx, &mut on_file)?;
    ctx.skipped_paths.sort();
    ctx.skipped_paths.dedup();
    Ok(ctx.skipped_paths)
}

fn walk_dir<F>(
    dir: &File,
    prefix: &str,
    depth: usize,
    ctx: &mut WalkCtx<'_>,
    on_file: &mut F,
) -> Result<()>
where
    F: FnMut(VettedFile<'_>) -> Result<()>,
{
    let mut reader = Dir::openat(dir, ".", DIR_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?;
    let mut names = Vec::new();
    for item in reader.iter() {
        let Ok(entry) = item else { continue };
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | "..") {
            continue;
        }
        names.push(name.to_owned());
    }
    names.sort();

    for name in names {
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(st) = fstatat(dir, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) else {
            continue;
        };
        let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
        match kind {
            SFlag::S_IFLNK => ctx.skipped_paths.push(rel),
            SFlag::S_IFDIR => {
                if name == ".git"
                    || name == ".venv"
                    || is_index_noise_dir(&name)
                    || ctx.shield.evaluate(&rel, true).is_blocked()
                {
                    continue;
                }
                if depth >= MAX_WALK_DEPTH {
                    ctx.skipped_paths.push(rel);
                    continue;
                }
                if let Ok(sub_fd) = openat(dir, name.as_str(), DIR_FLAGS, Mode::empty()) {
                    let sub = File::from(sub_fd);
                    walk_dir(&sub, &rel, depth + 1, ctx, on_file)?;
                }
            }
            SFlag::S_IFREG => {
                if ctx.shield.evaluate(&rel, false).is_blocked() {
                    continue;
                }
                if st.st_nlink != 1 || st.st_size < 0 || (st.st_size as u64) > ctx.max_file_bytes {
                    ctx.skipped_paths.push(rel);
                    continue;
                }
                let fd = match openat(dir, name.as_str(), FILE_READ_FLAGS, Mode::empty()) {
                    Ok(fd) => fd,
                    Err(Errno::ELOOP) => {
                        ctx.skipped_paths.push(rel);
                        continue;
                    }
                    Err(_) => continue,
                };
                let file = File::from(fd);
                let meta = file.metadata()?;
                if !meta.is_file() || meta.nlink() != 1 || meta.len() > ctx.max_file_bytes {
                    ctx.skipped_paths.push(rel);
                    continue;
                }
                let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
                (&file)
                    .take(ctx.max_file_bytes.saturating_add(1))
                    .read_to_end(&mut bytes)?;
                if (bytes.len() as u64) > ctx.max_file_bytes {
                    ctx.skipped_paths.push(rel);
                    continue;
                }
                let blob_oid = git_object_oid("blob", &bytes);
                on_file(VettedFile {
                    rel_path: &rel,
                    executable: meta.mode() & 0o111 != 0,
                    blob_oid,
                    bytes: &bytes,
                })?;
            }
            _ => ctx.skipped_paths.push(rel),
        }
    }
    Ok(())
}

/// Computes total regular-file bytes under `path` without following symlinks.
pub(crate) fn dir_size_bytes(path: &Path) -> Result<u64> {
    let mut total = 0_u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for item in entries {
            let Ok(entry) = item else { continue };
            let entry_path = entry.path();
            let Ok(meta) = entry_path.symlink_metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry_path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}
