//! Fail-closed `.tar.zst` extractor for signed `Hexagon.app/` upgrade bundles.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::{fd::AsFd, unix::fs::OpenOptionsExt};
use std::path::{Path, PathBuf};

use hex_telemetry::zstd_stream::BoundedZstdDecoder;
use nix::{
    errno::Errno,
    fcntl::{OFlag, openat},
    sys::stat::{Mode, fchmod, mkdirat},
    unistd::symlinkat,
};

use super::verify::{validate_archive_path, validate_archive_symlink, verify_extracted_symlinks};
use crate::{Error, Result};

pub const MAX_SINGLE_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_TOTAL_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 16_384;
pub const MAX_PAX_RECORD_BYTES: usize = 64 * 1024;
pub const MAX_LONG_NAME_BYTES: usize = 4_096;
pub const ROOT_APP_DIR: &str = "Hexagon.app";

const TAR_BLOCK: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractSummary {
    pub entries_extracted: usize,
    pub total_bytes: u64,
    pub app_root: PathBuf,
}

#[derive(Default)]
struct Pax {
    path: Option<String>,
    link: Option<String>,
    size: Option<u64>,
}

/// Extracts a `.tar.zst` archive at `archive_path` into `dest_dir/Hexagon.app`.
pub fn extract_tar_zst_app_bundle(archive_path: &Path, dest_dir: &Path) -> Result<ExtractSummary> {
    let f = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(archive_path)?;
    extract_tar_zst_reader(f, dest_dir)
}

/// Extracts a `.tar.zst` stream into `dest_dir/Hexagon.app`, cleaning partial output on error.
pub fn extract_tar_zst_reader<R: Read>(reader: R, dest_dir: &Path) -> Result<ExtractSummary> {
    crate::upgrade::private(dest_dir)?;
    let app_root = dest_dir.join(ROOT_APP_DIR);
    if app_root.symlink_metadata().is_ok() {
        fs::remove_dir_all(&app_root).or_else(|_| fs::remove_file(&app_root))?;
    }
    let res = extract_inner(reader, dest_dir);
    if res.is_err() {
        let _ = fs::remove_dir_all(&app_root).or_else(|_| fs::remove_file(&app_root));
    }
    res
}

fn extract_inner<R: Read>(reader: R, dest_dir: &Path) -> Result<ExtractSummary> {
    let mut zstd = BoundedZstdDecoder::for_upgrade_archive(reader)?;
    let root_fd = File::options()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(dest_dir)?;
    let (mut g_pax, mut n_pax) = (Pax::default(), Pax::default());
    let (mut gnu_name, mut gnu_link): (Option<String>, Option<String>) = (None, None);
    let (mut entries, mut total_bytes, mut seen_root, mut zeros) = (0usize, 0u64, false, 0u8);
    let mut symlinks: Vec<PathBuf> = Vec::new();
    let mut hdr = [0u8; TAR_BLOCK];

    while read_block(&mut zstd, &mut hdr)? {
        if hdr.iter().all(|&b| b == 0) {
            zeros += 1;
            if zeros >= 2 {
                break;
            }
            continue;
        }
        zeros = 0;
        verify_checksum(&hdr)?;
        let kind = hdr[156];
        let raw_size = parse_num(&hdr[124..136])?;
        let raw_mode = parse_num(&hdr[100..108])? as u32;
        if matches!(kind, b'x' | b'g') {
            if raw_size > MAX_PAX_RECORD_BYTES as u64 {
                return Err(Error::Denied);
            }
            let buf = read_padded(&mut zstd, raw_size as usize)?;
            parse_pax(&buf, if kind == b'g' { &mut g_pax } else { &mut n_pax })?;
            continue;
        }
        if matches!(kind, b'L' | b'K') {
            if raw_size > MAX_LONG_NAME_BYTES as u64 {
                return Err(Error::Denied);
            }
            let raw = read_padded(&mut zstd, raw_size as usize)?;
            let text = std::str::from_utf8(raw.split(|&b| b == 0).next().unwrap_or(&raw))
                .map_err(|_| Error::Invalid)?
                .to_owned();
            if kind == b'L' {
                gnu_name = Some(text);
            } else {
                gnu_link = Some(text);
            }
            continue;
        }
        let size = n_pax.size.take().or(g_pax.size).unwrap_or(raw_size);
        let name = gnu_name
            .take()
            .or_else(|| n_pax.path.take())
            .or_else(|| g_pax.path.clone())
            .unwrap_or_else(|| ustar_path(&hdr));
        let link = gnu_link
            .take()
            .or_else(|| n_pax.link.take())
            .or_else(|| g_pax.link.clone())
            .unwrap_or_else(|| c_str_lossy(&hdr[157..257]));
        entries = entries.checked_add(1).ok_or(Error::Denied)?;
        if entries > MAX_ARCHIVE_ENTRIES {
            return Err(Error::Denied);
        }
        let comps = validate_archive_path(&name, kind == b'5')?;
        seen_root = true;

        match kind {
            b'5' if size == 0 => {
                ensure_dirs(&root_fd, &comps, raw_mode)?;
            }
            b'0' | b'\0' if comps.len() >= 2 && size <= MAX_SINGLE_FILE_BYTES => {
                total_bytes = total_bytes.checked_add(size).ok_or(Error::Denied)?;
                if total_bytes > MAX_TOTAL_EXTRACTED_BYTES {
                    return Err(Error::Denied);
                }
                let (parents, leaf) = comps.split_at(comps.len() - 1);
                let dir = ensure_dirs(&root_fd, parents, 0o755)?;
                write_file(&mut zstd, &dir, &leaf[0], size, raw_mode)?;
            }
            b'2' if comps.len() >= 2 && size == 0 => {
                validate_archive_symlink(&comps, &link)?;
                let (parents, leaf) = comps.split_at(comps.len() - 1);
                let dir = ensure_dirs(&root_fd, parents, 0o755)?;
                symlinkat(link.as_str(), dir.as_fd(), leaf[0].as_str())
                    .map_err(|_| Error::Denied)?;
                symlinks.push(comps.iter().fold(dest_dir.to_path_buf(), |p, s| p.join(s)));
            }
            _ => return Err(Error::Denied),
        }
    }
    let app_root = dest_dir.join(ROOT_APP_DIR);
    if !seen_root {
        return Err(Error::Invalid);
    }
    verify_extracted_symlinks(&app_root, &symlinks)?;
    Ok(ExtractSummary {
        entries_extracted: entries,
        total_bytes,
        app_root,
    })
}

fn read_block<R: Read>(r: &mut R, buf: &mut [u8; TAR_BLOCK]) -> Result<bool> {
    let mut off = 0;
    while off < TAR_BLOCK {
        let n = r.read(&mut buf[off..])?;
        if n == 0 {
            return (off == 0).then_some(false).ok_or(Error::Invalid);
        }
        off += n;
    }
    Ok(true)
}

fn skip_pad<R: Read>(r: &mut R, size: u64) -> Result<()> {
    let rem = (size % TAR_BLOCK as u64) as usize;
    if rem != 0 {
        let mut pad = [0u8; TAR_BLOCK];
        r.read_exact(&mut pad[..TAR_BLOCK - rem])?;
    }
    Ok(())
}

fn read_padded<R: Read>(r: &mut R, size: usize) -> Result<Vec<u8>> {
    let mut data = vec![0u8; size];
    r.read_exact(&mut data)?;
    skip_pad(r, size as u64)?;
    Ok(data)
}

fn verify_checksum(hdr: &[u8; TAR_BLOCK]) -> Result<()> {
    let want = parse_num(&hdr[148..156])?;
    let sum: u64 = hdr
        .iter()
        .enumerate()
        .map(|(i, &b)| u64::from(if (148..156).contains(&i) { b' ' } else { b }))
        .sum();
    (sum == want).then_some(()).ok_or(Error::Invalid)
}

fn parse_num(field: &[u8]) -> Result<u64> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        if field.first() == Some(&0xFF) {
            return Err(Error::Invalid);
        }
        let mut v = u64::from(field[0] & 0x7F);
        for &b in &field[1..] {
            v = v
                .checked_shl(8)
                .and_then(|x| x.checked_add(u64::from(b)))
                .ok_or(Error::Invalid)?;
        }
        return Ok(v);
    }
    let s = std::str::from_utf8(field.split(|&b| b == 0).next().unwrap_or(&[]))
        .map_err(|_| Error::Invalid)?
        .trim();
    if s.is_empty() {
        Ok(0)
    } else {
        u64::from_str_radix(s, 8).map_err(|_| Error::Invalid)
    }
}

fn parse_pax(mut rest: &[u8], out: &mut Pax) -> Result<()> {
    while !rest.is_empty() {
        let sp = rest.iter().position(|&b| b == b' ').ok_or(Error::Invalid)?;
        let len: usize = std::str::from_utf8(&rest[..sp])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Invalid)?;
        if len <= sp + 2 || len > rest.len() || rest[len - 1] != b'\n' {
            return Err(Error::Invalid);
        }
        let (k, v) = std::str::from_utf8(&rest[sp + 1..len - 1])
            .map_err(|_| Error::Invalid)?
            .split_once('=')
            .ok_or(Error::Invalid)?;
        match k {
            "path" => out.path = Some(v.to_owned()),
            "linkpath" => out.link = Some(v.to_owned()),
            "size" => out.size = Some(v.parse::<u64>().map_err(|_| Error::Invalid)?),
            _ => {}
        }
        rest = &rest[len..];
    }
    Ok(())
}

fn c_str_lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b.split(|&x| x == 0).next().unwrap_or(b)).into_owned()
}

fn ustar_path(hdr: &[u8; TAR_BLOCK]) -> String {
    let (name, prefix) = (c_str_lossy(&hdr[0..100]), c_str_lossy(&hdr[345..500]));
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}/{name}")
    }
}

fn ensure_dirs(root: &File, comps: &[String], leaf_mode: u32) -> Result<File> {
    let mut cur = root.try_clone()?;
    for (idx, seg) in comps.iter().enumerate() {
        let bits = if idx + 1 == comps.len() {
            (leaf_mode & 0o755) | 0o700
        } else {
            0o755
        };
        match mkdirat(
            cur.as_fd(),
            seg.as_str(),
            Mode::from_bits_truncate(bits as u16),
        ) {
            Ok(()) | Err(Errno::EEXIST) => {}
            Err(_) => return Err(Error::Denied),
        }
        let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        cur = File::from(
            openat(cur.as_fd(), seg.as_str(), flags, Mode::empty()).map_err(|_| Error::Denied)?,
        );
    }
    Ok(cur)
}

fn write_file<R: Read>(
    r: &mut R,
    parent: &File,
    name: &str,
    size: u64,
    raw_mode: u32,
) -> Result<()> {
    let flags =
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut file = File::from(
        openat(parent.as_fd(), name, flags, Mode::from_bits_truncate(0o600))
            .map_err(|_| Error::Denied)?,
    );
    let (mut rem, mut buf) = (size, [0u8; 32 * 1024]);
    while rem > 0 {
        let take = (rem as usize).min(buf.len());
        let n = r.read(&mut buf[..take])?;
        if n == 0 {
            return Err(Error::Invalid);
        }
        file.write_all(&buf[..n])?;
        rem -= n as u64;
    }
    skip_pad(r, size)?;
    let mode = Mode::from_bits_truncate((raw_mode & 0o755) as u16);
    fchmod(file.as_fd(), mode).map_err(|_| Error::Denied)
}
