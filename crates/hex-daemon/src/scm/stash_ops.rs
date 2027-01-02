#![forbid(unsafe_code)]
use super::{run_git_index, wt_guard::*};
use crate::{Error, Result};
use hex_core::{HexignoreState, PrivacyShield};
use hex_protocol::{ErrorCode, ProtocolError};
use nix::{
    fcntl::AtFlags,
    sys::stat::fstatat,
    unistd::{UnlinkatFlags::*, unlinkat},
};
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
    os::unix::fs::{FileExt, MetadataExt, PermissionsExt},
    path::Path,
    time::{Duration, Instant},
};

const TOP: &str = "stash@{0}";
struct Repo<'a> {
    root: &'a Path,
    start: Instant,
}
impl Repo<'_> {
    fn run(
        &self,
        args: &[&str],
        idx: Option<&Path>,
        data: Option<&[u8]>,
        file: Option<File>,
    ) -> Result<String> {
        String::from_utf8(self.bytes(args, idx, data, file)?).map_err(|_| Error::Denied)
    }
    fn bytes(
        &self,
        args: &[&str],
        idx: Option<&Path>,
        data: Option<&[u8]>,
        file: Option<File>,
    ) -> Result<Vec<u8>> {
        let left = Duration::from_secs(15)
            .checked_sub(self.start.elapsed())
            .ok_or(Error::Stale)?;
        let out = run_git_index(self.root, args, data, left, idx, file)?;
        if !out.success || out.stdout_truncated {
            return Err(Error::Stale);
        }
        Ok(out.stdout)
    }
    fn git(&self, args: &[&str]) -> Result<String> {
        Ok(self
            .run(args, None, None, None)?
            .trim_end_matches('\n')
            .into())
    }
    fn blob(&self, rel: &str) -> Result<(String, Metadata)> {
        let (file, meta) = open_rel_file_nofollow_with_stat(self.root, rel)?;
        let path = format!("--path={rel}");
        let blob = self.run(
            &["hash-object", "-w", &path, "--stdin"],
            None,
            None,
            Some(file.try_clone()?),
        )?;
        let oid = blob.trim();
        // The audited Git runner forbids external filters. Prove that checkout
        // reverses built-in conversion byte for byte on the same pinned file.
        let restored = self.bytes(&["cat-file", "--filters", &path, oid], None, None, None)?;
        if restored.len() as u64 != meta.len() {
            return Err(blocked());
        }
        let mut buf = [0; 8192];
        for (i, chunk) in restored.chunks(buf.len()).enumerate() {
            let offset = (i * buf.len()) as u64;
            file.read_exact_at(&mut buf[..chunk.len()], offset)?;
            if chunk != &buf[..chunk.len()] {
                return Err(blocked());
            }
        }
        if !same(&meta, &file.metadata()?) {
            return Err(Error::Stale);
        }
        Ok((oid.into(), meta))
    }
    fn snapshot(&self, rel: &str, data: &mut String) -> Result<(String, Metadata)> {
        let (oid, meta) = self.blob(rel)?;
        let mode = if meta.mode() & 0o100 == 0 {
            "100644"
        } else {
            "100755"
        };
        data.push_str(&format!("{mode} {oid}\t{rel}\0"));
        Ok((format!("{mode} blob {oid}"), meta))
    }
    fn tree(&self, idx: &Path) -> Result<String> {
        Ok(self
            .run(&["write-tree"], Some(idx), None, None)?
            .trim()
            .into())
    }
}

fn blocked() -> Error {
    Error::Protocol(Box::new(
        ProtocolError::new(
            ErrorCode::SecretRedactionBlocked,
            "A tracked change is protected or has an unsafe file type. Nothing was stashed.",
        )
        .with_details("stash_dirty_protected_file"),
    ))
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.size() == b.size()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
        && a.mode() == b.mode()
        && b.nlink() == 1
}

fn cleanup(root: &Path, path: &str, prior: &Metadata) -> Result<()> {
    let (dir, name) = walk_parent_dirs_nofollow(root, path, false)?.ok_or(Error::Stale)?;
    let st =
        fstatat(&dir, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Stale)?;
    if st.st_dev as u64 != prior.dev()
        || st.st_ino != prior.ino()
        || st.st_nlink != 1
        || u32::from(st.st_mode) != prior.mode()
        || st.st_size as u64 != prior.size()
        || st.st_mtime != prior.mtime()
        || st.st_mtime_nsec != prior.mtime_nsec()
    {
        return Err(Error::Stale);
    }
    unlinkat(&dir, name.as_str(), NoRemoveDir).map_err(|_| Error::Stale)?;
    let mut leaf = path;
    while let Some((parent, _)) = leaf.rsplit_once('/') {
        let Ok(Some((dir, name))) = walk_parent_dirs_nofollow(root, parent, false) else {
            break;
        };
        if unlinkat(&dir, name.as_str(), RemoveDir).is_err() {
            break;
        }
        leaf = parent;
    }
    Ok(())
}

fn conflict(count: usize) -> Error {
    Error::Protocol(Box::new(
        ProtocolError::new(
            ErrorCode::Conflict,
            "Stash saved. Review remaining changes before restoring.",
        )
        .with_details(format!("stash_ref={TOP};untracked_remaining={count}")),
    ))
}

pub(super) fn push(
    root: &Path,
    shield: &PrivacyShield,
    include: bool,
    msg: &str,
) -> Result<Option<String>> {
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(blocked());
    }
    ensure_no_index_lock(root)?;
    let repo = Repo {
        root,
        start: Instant::now(),
    };
    if Path::new(&repo.git(&["rev-parse", "--show-toplevel"])?) != root {
        return Err(Error::Denied);
    }
    let head = repo
        .git(&["rev-parse", "--verify", "--quiet", "HEAD"])
        .map_err(|_| Error::Invalid)?;
    let index = repo.git(&["write-tree"])?;
    let status = repo.git(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=all",
    ])?;
    let mut tracked = BTreeMap::new();
    let mut candidates = Vec::new();
    for record in status.split_terminator('\0') {
        if let Some(rel) = record.strip_prefix("? ") {
            if include
                && validate_literal_rel_path(rel, shield).is_ok()
                && verify_rel_path_nofollow(root, rel, false, true).is_ok()
            {
                candidates.push(rel);
            }
            continue;
        }
        let row = record.strip_prefix("1 ").ok_or(Error::Stale)?;
        let mut fields = row.splitn(8, ' ');
        let xy = fields.next().ok_or(Error::Stale)?.as_bytes();
        let sub = fields.next();
        let modes = [fields.next(), fields.next(), fields.next()];
        let indexed = fields.nth(1).ok_or(Error::Stale)?;
        let rel = fields.next().ok_or(Error::Stale)?;
        if !matches!(xy, [b'.' | b'A' | b'M' | b'D', b'.' | b'M' | b'D'])
            || sub != Some("N...")
            || modes
                .iter()
                .any(|m| !matches!(*m, Some("000000" | "100644" | "100755")))
            || validate_literal_rel_path(rel, shield).is_err()
            || verify_rel_path_nofollow(root, rel, true, true).is_err()
        {
            return Err(blocked());
        }
        let deleted = xy.contains(&b'D');
        let meta = match root.join(rel).symlink_metadata() {
            Ok(m) if !deleted && m.is_file() && m.nlink() == 1 => Some(m),
            Err(e) if deleted && e.kind() == std::io::ErrorKind::NotFound => None,
            _ => return Err(Error::Stale),
        };
        // A staged-only path may have changed between status and our first stat.
        if let (b'.', Some(before)) = (xy[1], &meta) {
            let (oid, opened) = repo.blob(rel)?;
            if !same(before, &opened) || oid != indexed {
                return Err(Error::Stale);
            }
        }
        tracked.insert(rel, (xy[1], meta));
    }
    // Restoring attribute rules could change the checkout conversion itself.
    if tracked
        .keys()
        .chain(&candidates)
        .any(|rel| Path::new(rel).ends_with(".gitattributes"))
    {
        return Err(blocked());
    }
    if tracked.is_empty() && candidates.is_empty() {
        if include && status.split_terminator('\0').any(|s| s.starts_with("? ")) {
            return Err(Error::Public(
                ErrorCode::ValidationFailed,
                "Only protected or unsupported untracked files remain. Nothing was stashed.",
            ));
        }
        return Ok(None);
    }
    let temp = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let second = repo.git(&["commit-tree", &index, "-p", &head, "-m", "index"])?;
    let mut saved = BTreeMap::new();
    let mut data = String::new();
    for rel in candidates {
        let (entry, meta) = repo.snapshot(rel, &mut data)?;
        saved.insert(rel, (entry, meta));
    }
    let third = if saved.is_empty() {
        None
    } else {
        let u = temp.path().join("u.idx");
        repo.run(
            &["update-index", "-z", "--index-info"],
            Some(&u),
            Some(data.as_bytes()),
            None,
        )?;
        Some(repo.git(&["commit-tree", &repo.tree(&u)?, "-m", "untracked"])?)
    };
    let work = if tracked.is_empty() {
        index.clone()
    } else {
        let w = temp.path().join("w.idx");
        repo.run(&["read-tree", &index], Some(&w), None, None)?;
        data.clear();
        for (rel, (change, before)) in &tracked {
            match (change, before) {
                (b'.', _) => (),
                (b'D', None) => data.push_str(&format!("0 {}\t{rel}\0", "0".repeat(head.len()))),
                (b'M', Some(meta)) if same(meta, &repo.snapshot(rel, &mut data)?.1) => (),
                _ => return Err(Error::Stale),
            }
        }
        repo.run(
            &["update-index", "-z", "--index-info"],
            Some(&w),
            Some(data.as_bytes()),
            None,
        )?;
        repo.tree(&w)?
    };
    let mut args = vec!["commit-tree", &work, "-p", &head, "-p", &second, "-m", msg];
    if let Some(id) = &third {
        args.extend(["-p", id]);
    }
    let commit = repo.git(&args)?;
    repo.git(&["stash", "store", "-m", msg, &commit])?;
    if repo.git(&["rev-parse", "--verify", TOP])? != commit {
        return Err(Error::Stale);
    }
    if third.is_some() {
        let tree = repo.git(&["ls-tree", "-r", "-z", "stash@{0}^3"])?;
        let actual: BTreeMap<_, _> = tree
            .split_terminator('\0')
            .filter_map(|row| row.split_once('\t').map(|(v, k)| (k, v)))
            .collect();
        if actual.len() != saved.len()
            || saved
                .iter()
                .any(|(k, (v, _))| actual.get(k) != Some(&v.as_str()))
        {
            return Err(conflict(saved.len()));
        }
    }
    if repo.git(&["rev-parse", "HEAD"])? != head || repo.git(&["write-tree"])? != index {
        return Err(conflict(saved.len()));
    }
    if !tracked.is_empty() {
        if tracked.iter().any(|(path, (_, before))| {
            if verify_rel_path_nofollow(root, path, true, true).is_err() {
                return true;
            }
            match (before, root.join(path).symlink_metadata()) {
                (Some(m), Ok(n)) => !same(m, &n),
                (None, Err(e)) => e.kind() != std::io::ErrorKind::NotFound,
                _ => true,
            }
        }) {
            return Err(conflict(saved.len()));
        }
        // Limit restoration to verified dirty paths. A repository-wide hard reset can delete new obstructions.
        let mut paths = tracked.keys().copied().collect::<Vec<_>>().join("\0");
        paths.push('\0');
        repo.run(
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--no-recurse-submodules",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            None,
            Some(paths.as_bytes()),
            None,
        )
        .map_err(|_| conflict(saved.len()))?;
    }
    let remaining = saved
        .iter()
        .filter(|(k, (_, meta))| cleanup(root, k, meta).is_err())
        .count();
    if remaining > 0 {
        return Err(conflict(remaining));
    }
    Ok(Some(TOP.into()))
}

#[cfg(test)]
mod tests;
