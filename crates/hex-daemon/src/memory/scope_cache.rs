//! Deterministic non-Git 0-fork fast path and bounded Git stat-fingerprint scope cache.
use super::WorkspaceScope;
use std::{
    collections::HashMap,
    fs::Metadata,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ENTRIES: usize = 256;
const RACY_NS: i128 = 20_000_000;
type DirStamp = (u64, u64, u32);
type FileStamp = ((u64, u64, u32, u64), (i64, i64, i64, i64));

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Dir(DirStamp),
    File(FileStamp),
}

struct Entry {
    root_st: DirStamp,
    absent: Vec<PathBuf>,
    marker: (PathBuf, Marker),
    git: (PathBuf, DirStamp),
    commondir: Option<FileStamp>,
    common: (PathBuf, DirStamp),
    commondir_path: PathBuf,
    head_path: PathBuf,
    objects_path: PathBuf,
    refs_path: PathBuf,
    at: SystemTime,
    digest: [u8; 32],
}

static CACHE: OnceLock<RwLock<HashMap<PathBuf, Arc<Entry>>>> = OnceLock::new();

fn dir_st(m: &Metadata) -> Option<DirStamp> {
    (m.is_dir() && !m.file_type().is_symlink()).then(|| (m.dev(), m.ino(), m.mode()))
}
fn file_st(m: &Metadata) -> Option<FileStamp> {
    (m.is_file() && !m.file_type().is_symlink()).then(|| {
        let a = (m.dev(), m.ino(), m.mode(), m.size());
        (a, (m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec()))
    })
}
fn dir_at(p: &Path) -> Option<DirStamp> {
    dir_st(&p.symlink_metadata().ok()?)
}
fn file_at(p: &Path) -> Option<FileStamp> {
    file_st(&p.symlink_metadata().ok()?)
}
fn missing(p: &Path) -> bool {
    matches!(p.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
}
fn no_markers(p: &Path) -> bool {
    missing(&p.join(".git")) && missing(&p.join("HEAD"))
}
fn canon_eq(p: &Path) -> bool {
    p.canonicalize().ok().as_deref() == Some(p)
}
fn not_racy(s: FileStamp, at: SystemTime) -> bool {
    (|| -> Option<bool> {
        let c = at.duration_since(UNIX_EPOCH).ok()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let (ms, mn, cs, cn) = s.1;
        let ok = now >= c && (0..1_000_000_000).contains(&mn) && (0..1_000_000_000).contains(&cn);
        let cut = i128::try_from(c.as_nanos()).ok()? - RACY_NS;
        let ns = |sec, nsec| i128::from(sec) * 1_000_000_000 + i128::from(nsec);
        Some(ok && ns(ms, mn) < cut && ns(cs, cn) < cut)
    })()
    .unwrap_or(false)
}
pub(super) fn is_definitely_non_git(root: &Path) -> bool {
    root.ancestors().all(no_markers)
}
fn valid(root_meta: &Metadata, e: &Entry) -> bool {
    let marker_ok = match e.marker.1 {
        Marker::Dir(x) => dir_at(&e.marker.0) == Some(x),
        Marker::File(x) => file_at(&e.marker.0) == Some(x) && not_racy(x, e.at),
    };
    // Only the directory marker itself has a freshly canonicalized parent chain.
    let is_inline_git_dir = matches!(e.marker.1, Marker::Dir(_)) && e.common.0 == e.marker.0;
    let cd_ok = match e.commondir {
        None => missing(&e.commondir_path),
        Some(x) => file_at(&e.commondir_path) == Some(x) && not_racy(x, e.at),
    };
    dir_st(root_meta) == Some(e.root_st)
        && e.absent.iter().all(|a| no_markers(a))
        && marker_ok
        && (e.git.0 == e.marker.0 || (dir_at(&e.git.0) == Some(e.git.1) && canon_eq(&e.git.0)))
        && e.head_path.is_file()
        && cd_ok
        && (e.common.0 == e.git.0 || dir_at(&e.common.0) == Some(e.common.1))
        && (is_inline_git_dir || canon_eq(&e.common.0))
        && dir_at(&e.objects_path).is_some()
        && dir_at(&e.refs_path).is_some()
}
fn evict_if(root: &Path, expected: Option<&Arc<Entry>>) {
    if let Some(lock) = CACHE.get()
        && let Ok(mut m) = lock.write()
        && expected.is_none_or(|e| m.get(root).is_some_and(|cur| Arc::ptr_eq(cur, e)))
    {
        m.remove(root);
    }
}
pub(super) fn lookup(root: &Path, root_meta: &Metadata) -> Option<WorkspaceScope> {
    let entry = Arc::clone(CACHE.get()?.read().ok()?.get(root)?);
    if valid(root_meta, &entry) {
        return Some(WorkspaceScope::GitRepo(entry.digest));
    }
    evict_if(root, Some(&entry));
    None
}
pub(super) fn evict(root: &Path) {
    evict_if(root, None);
}
pub(super) fn store(
    root: &Path,
    marker: &Path,
    git: &Path,
    common: &Path,
    digest: [u8; 32],
    at: SystemTime,
) {
    let Some(entry) = (|| -> Option<Entry> {
        let (root_st, parent) = (dir_at(root)?, marker.parent()?);
        let (mut absent, mut found) = (Vec::new(), false);
        for a in root.ancestors() {
            if a == parent {
                found = true;
                break;
            }
            if !no_markers(a) {
                return None;
            }
            absent.push(a.to_path_buf());
        }
        let mm = found.then(|| marker.symlink_metadata().ok()).flatten()?;
        let m_st = dir_st(&mm)
            .map(Marker::Dir)
            .or_else(|| file_st(&mm).map(Marker::File))?;
        let head_path = git.join("HEAD");
        let commondir_path = git.join("commondir");
        let git_st =
            dir_at(git).filter(|_| head_path.is_file() && (git == marker || canon_eq(git)))?;
        let commondir = match commondir_path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Ok(m) => Some(file_st(&m)?),
            Err(_) => return None,
        };
        let objects_path = common.join("objects");
        let refs_path = common.join("refs");
        let c_st = dir_at(common).filter(|_| canon_eq(common))?;
        dir_at(&objects_path)?;
        dir_at(&refs_path)?;
        Some(Entry {
            commondir_path,
            head_path,
            objects_path,
            refs_path,
            root_st,
            absent,
            marker: (marker.to_path_buf(), m_st),
            git: (git.to_path_buf(), git_st),
            commondir,
            common: (common.to_path_buf(), c_st),
            at,
            digest,
        })
    })() else {
        evict(root);
        return;
    };
    let Ok(mut m) = CACHE.get_or_init(|| RwLock::new(HashMap::new())).write() else {
        return;
    };
    if m.len() >= MAX_ENTRIES
        && !m.contains_key(root)
        && let Some(old) = m.iter().min_by_key(|(_, v)| v.at).map(|(k, _)| k.clone())
    {
        m.remove(&old);
    }
    m.insert(root.to_path_buf(), Arc::new(entry));
}
