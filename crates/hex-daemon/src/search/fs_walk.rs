//! `O_NOFOLLOW` workspace walker, `.gitignore` loader, glob matcher, hardened `git ls-files`,
//! trusted `rg` verification, and camelCase-aligned Stage-1 subsequence scorer.

use crate::{Error, Result};
use hex_core::{
    HexignoreState, MAX_HEXIGNORE_BYTES, PrivacyShield, gitignore_matcher::GitignoreMatcher,
    is_index_noise_dir,
};
use nix::{
    dir::Dir,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
    unistd::geteuid,
};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

/// Validates every ancestor directory and leaf against `PrivacyShield` fail-closed.
pub fn check_path_allowed(shield: &PrivacyShield, rel_path: &str, is_dir: bool) -> bool {
    if matches!(shield.state(), HexignoreState::Error { .. })
        || rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || rel_path.contains(['\\', ':', '\0'])
    {
        return false;
    }
    let (mut anc, mut segs) = (String::new(), rel_path.split('/').peekable());
    while let Some(seg) = segs.next() {
        if matches!(seg, "" | "." | "..") || seg.eq_ignore_ascii_case(".git") {
            return false;
        }
        if !anc.is_empty() {
            anc.push('/');
        }
        anc.push_str(seg);
        let d = segs.peek().is_some() || is_dir;
        if !shield.evaluate(&anc, d).is_allowed() {
            return false;
        }
    }
    true
}

/// Verifies every intermediate directory and leaf via `O_NOFOLLOW` (`nlink == 1` regular file).
pub(crate) fn verify_regular_nofollow(root_fd: &File, rel_path: &str) -> bool {
    let fl = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let (mut parts, mut owned) = (rel_path.split('/').peekable(), None::<File>);
    while let Some(seg) = parts.next() {
        let cur = owned.as_ref().unwrap_or(root_fd);
        let Ok(st) = fstatat(cur, seg, AtFlags::AT_SYMLINK_NOFOLLOW) else {
            return false;
        };
        let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
        if parts.peek().is_none() {
            return kind == SFlag::S_IFREG && st.st_nlink == 1;
        }
        if kind != SFlag::S_IFDIR {
            return false;
        }
        let Ok(fd) = openat(cur, seg, fl, Mode::empty()) else {
            return false;
        };
        owned = Some(File::from(fd));
    }
    false
}

/// Reads a regular UTF-8 file (`O_NOFOLLOW | O_NONBLOCK`, `nlink == 1`, no NUL, bounded).
pub(crate) fn read_regular_utf8_nofollow(dir: &File, name: &str, max_bytes: u64) -> Option<String> {
    let fl = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file = File::from(openat(dir, name, fl, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > max_bytes {
        return None;
    }
    let mut raw = Vec::new();
    (&file).take(max_bytes + 1).read_to_end(&mut raw).ok()?;
    (raw.len() as u64 <= max_bytes && !raw.contains(&0))
        .then(|| String::from_utf8(raw).ok())
        .flatten()
}

/// Iterative `O_NOFOLLOW` walker enforcing `PrivacyShield > .hexignore > .gitignore`.
pub(crate) fn walk_nofollow_files(
    root_fd: &File,
    shield: &PrivacyShield,
    max_depth: usize,
    mut on_file: impl FnMut(&File, &str, &str) -> bool,
) -> bool {
    let gi = read_regular_utf8_nofollow(root_fd, ".gitignore", MAX_HEXIGNORE_BYTES as u64)
        .and_then(|t| GitignoreMatcher::parse(&t).ok());
    let fl = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let Ok(dup) = openat(root_fd, ".", fl, Mode::empty()) else {
        return false;
    };
    let mut stack = vec![(File::from(dup), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let Ok(mut rd) = Dir::openat(&dir, ".", fl, Mode::empty()) else {
            continue;
        };
        let mut names: Vec<String> = rd
            .iter()
            .flatten()
            .filter_map(|e| e.file_name().to_str().ok().map(str::to_owned))
            .filter(|n| n != "." && n != "..")
            .collect();
        names.sort();
        let mut subdirs = Vec::new();
        for name in names {
            let Ok(st) = fstatat(&dir, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) else {
                continue;
            };
            let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
            let is_dir = kind == SFlag::S_IFDIR;
            if !is_dir && (kind != SFlag::S_IFREG || st.st_nlink != 1) {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let allow = check_path_allowed(shield, &rel, is_dir)
                && gi.as_ref().is_none_or(|g| g.allows(shield, &rel, is_dir));
            if !allow {
                continue;
            }
            if is_dir {
                if depth < max_depth
                    && !is_index_noise_dir(&name)
                    && let Ok(sub) = openat(&dir, name.as_str(), fl, Mode::empty())
                {
                    subdirs.push((File::from(sub), rel, depth + 1));
                }
            } else if !on_file(&dir, &name, &rel) {
                return true;
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
    false
}

pub(crate) fn git_ls_files_filtered(
    root: &Path,
    root_fd: &File,
    shield: &PrivacyShield,
    max_entries: usize,
) -> Result<Vec<String>> {
    crate::scm::audit_wt_git_config(root)?;
    let args = ["ls-files", "-co", "--exclude-standard", "-z"];
    let out = crate::scm::run_git_bounded(root, &args, None, Duration::from_secs(5))?;
    if !out.success {
        return Err(Error::Denied);
    }
    let slice = if out.stdout_truncated {
        &out.stdout[..out.stdout.iter().rposition(|&b| b == 0).unwrap_or(0)]
    } else {
        &out.stdout[..]
    };
    Ok(slice
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter(|r| check_path_allowed(shield, r, false) && verify_regular_nofollow(root_fd, r))
        .take(max_entries)
        .map(str::to_owned)
        .collect())
}

pub(crate) fn verify_trusted_rg_binary(path: &Path, ws: Option<&Path>) -> Option<PathBuf> {
    let canon = path.is_absolute().then(|| path.canonicalize().ok())??;
    if ws
        .and_then(|r| r.canonicalize().ok())
        .is_some_and(|w| canon.starts_with(&w))
    {
        return None;
    }
    let m = fs::metadata(&canon).ok()?;
    let (mode, uid, me) = (m.permissions().mode(), m.uid(), geteuid().as_raw());
    (m.is_file() && (mode & 0o111) != 0 && (mode & 0o002) == 0 && (uid == 0 || uid == me))
        .then_some(canon)
}

pub(crate) fn glob_matches_path(pattern: &str, rel_path: &str) -> bool {
    let pat = pattern.trim_start_matches("./");
    let seg_eq = |a: &str, b: &str| {
        let (pc, tc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        wc(&pc, &tc, |&c| c == '*', |&x, &y| x == '?' || x == y)
    };
    if pat.contains('/') {
        let (p, t): (Vec<&str>, Vec<&str>) =
            (pat.split('/').collect(), rel_path.split('/').collect());
        wc(&p, &t, |s| *s == "**", |a, b| seg_eq(a, b))
    } else {
        seg_eq(pat, rel_path.rsplit('/').next().unwrap_or(rel_path))
    }
}

fn wc<P, T>(p: &[P], t: &[T], star: impl Fn(&P) -> bool, eq: impl Fn(&P, &T) -> bool) -> bool {
    let (mut pi, mut ti, mut sp) = (0, 0, None::<(usize, usize)>);
    while ti < t.len() {
        if pi < p.len() && star(&p[pi]) {
            (sp, pi) = (Some((pi, ti)), pi + 1);
        } else if pi < p.len() && eq(&p[pi], &t[ti]) {
            (pi, ti) = (pi + 1, ti + 1);
        } else if let Some((s, idx)) = sp {
            (pi, ti, sp) = (s + 1, idx + 1, Some((s, idx + 1)));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(star)
}

/// Fast single-pass ASCII subsequence scorer aligned with `FuzzyMatcher` weights.
pub(crate) fn fast_subseq_score(qo: &[u8], qlo: &[u8], p: &[u8], base: usize) -> Option<i32> {
    let (ql, plen) = (qlo.len(), p.len());
    let (mut qi, mut score, mut prev, mut i) = (0usize, 0i32, usize::MAX - 1, 0usize);
    let (mut lo, mut hi) = (qlo[0], qlo[0].to_ascii_uppercase());
    while i < plen {
        let b = p[i];
        if b == lo || b == hi {
            let edge = if i == 0 {
                16
            } else {
                match p[i - 1] {
                    b'/' | b'\\' => 18,
                    b'-' | b'_' | b'.' | b' ' => 12,
                    c if c.is_ascii_lowercase() && b.is_ascii_uppercase() => 10,
                    _ => 0,
                }
            };
            let contig = if prev + 1 == i { 14 } else { 0 };
            let b_bon = if i >= base { 8 } else { 0 } + if b == qo[qi] { 2 } else { 0 };
            score += 16 + edge + contig + b_bon;
            (prev, qi) = (i, qi + 1);
            if qi == ql {
                return Some(score - (plen as i32) / 4);
            }
            (lo, hi) = (qlo[qi], qlo[qi].to_ascii_uppercase());
        }
        i += 1;
    }
    None
}
