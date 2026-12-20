use super::*;
use hex_core::{MAX_HEXIGNORE_BYTES, PrivacyShield, scm_worktree::reclaim_status_allows};
use std::{collections::BTreeSet, io::Read, os::unix::fs::OpenOptionsExt};

const MAX_RECLAIM_WALK_ENTRIES: usize = 100_000;
const MAX_RECLAIM_WALK_DEPTH: usize = 32;
const REGENERABLE_BUILD_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".next",
    ".nuxt",
    "dist",
    "build",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".turbo",
    ".vite",
];

fn load_worktree_shield(root: &Path) -> Result<PrivacyShield> {
    let path = root.join(".hexignore");
    let meta = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PrivacyShield::absent()),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || path.canonicalize()? != path {
        return Err(Error::Denied);
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)?;
    let opened = file.metadata()?;
    if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) || !opened.is_file() {
        return Err(Error::Denied);
    }
    let mut bytes = Vec::new();
    file.take((MAX_HEXIGNORE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_HEXIGNORE_BYTES {
        return Err(Error::Denied);
    }
    let content = String::from_utf8(bytes).map_err(|_| Error::Denied)?;
    PrivacyShield::from_hexignore(&content).map_err(|_| Error::Denied)
}

fn is_sensitive_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(".env")
        || matches!(
            lower.as_str(),
            ".git" | ".hexignore" | ".gitignore" | ".htpasswd" | "auth.json"
        )
        || [
            "credential",
            "private_key",
            "password",
            "secret",
            "keychain",
            "api_key",
            "api_token",
        ]
        .iter()
        .any(|&marker| lower.contains(marker))
}

fn matches_keep_dir(trimmed_rel: &str, keep_dirs: &[String]) -> bool {
    for raw_keep in keep_dirs {
        let keep = raw_keep.trim_matches('/');
        if keep.is_empty() {
            continue;
        }
        if trimmed_rel == keep
            || trimmed_rel
                .strip_prefix(keep)
                .is_some_and(|rest| rest.starts_with('/'))
            || keep
                .strip_prefix(trimmed_rel)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            return true;
        }
    }
    false
}

fn is_known_regenerable_file(build_dir: &str, rel_inside: &str, file_name: &str) -> bool {
    if is_sensitive_filename(file_name) {
        return false;
    }
    let lower_name = file_name.to_ascii_lowercase();
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    // Reject backup/editor/database/private-key files unconditionally in every build directory.
    if matches!(
        ext.as_deref(),
        Some(
            "bak"
                | "orig"
                | "swp"
                | "swo"
                | "save"
                | "old"
                | "note"
                | "notes"
                | "pem"
                | "key"
                | "p12"
                | "pfx"
                | "sqlite"
                | "sqlite3"
                | "db"
                | "csv"
                | "docx"
                | "pdf"
        )
    ) {
        return false;
    }
    match build_dir {
        "target" => {
            if matches!(
                lower_name.as_str(),
                "cachedir.tag" | ".rustc_info.json" | ".cargo-lock" | "invoked.timestamp"
            ) {
                return true;
            }
            if matches!(
                ext.as_deref(),
                Some(
                    "d" | "rlib"
                        | "rmeta"
                        | "o"
                        | "a"
                        | "so"
                        | "dylib"
                        | "dll"
                        | "exe"
                        | "pdb"
                        | "bc"
                        | "ll"
                        | "mir"
                        | "bin"
                        | "json"
                        | "toml"
                        | "lock"
                        | "class"
                        | "jar"
                        | "war"
                        | "pom"
                        | "stamp"
                        | "dep"
                        | "wasm"
                        | "js"
                        | "ts"
                        | "map"
                        | "css"
                        | "html"
                        | "rs"
                        | "c"
                        | "h"
                        | "inc"
                )
            ) {
                return true;
            }
            // Extensionless Cargo binaries / fingerprint markers only inside known Cargo subdirs.
            ext.is_none()
                && !file_name.starts_with('.')
                && rel_inside.split('/').any(|seg| {
                    matches!(
                        seg,
                        "debug"
                            | "release"
                            | "deps"
                            | "build"
                            | "incremental"
                            | ".fingerprint"
                            | "examples"
                    )
                })
        }
        "node_modules" => {
            if matches!(
                lower_name.as_str(),
                ".package-lock.json"
                    | ".modules.yaml"
                    | ".yarn-integrity"
                    | "license"
                    | "notice"
                    | "changelog"
            ) {
                return true;
            }
            // Require files inside a package or metadata subdir (reject loose top-level files).
            rel_inside.contains('/')
                && matches!(
                    ext.as_deref(),
                    Some(
                        "js" | "mjs"
                            | "cjs"
                            | "ts"
                            | "mts"
                            | "cts"
                            | "jsx"
                            | "tsx"
                            | "json"
                            | "map"
                            | "node"
                            | "wasm"
                            | "css"
                            | "scss"
                            | "less"
                            | "svg"
                            | "png"
                            | "woff"
                            | "woff2"
                            | "ttf"
                            | "eot"
                            | "md"
                            | "txt"
                            | "yml"
                            | "yaml"
                            | "flow"
                            | "html"
                            | "xml"
                            | "sh"
                            | "cmd"
                            | "ps1"
                    )
                )
        }
        "build" | "dist" | ".next" | ".nuxt" | ".vite" | ".turbo" => {
            if matches!(
                lower_name.as_str(),
                "build_id" | "cachedir.tag" | "trace" | "package.json"
            ) {
                return true;
            }
            matches!(
                ext.as_deref(),
                Some(
                    "js" | "mjs"
                        | "cjs"
                        | "ts"
                        | "jsx"
                        | "tsx"
                        | "css"
                        | "scss"
                        | "map"
                        | "html"
                        | "json"
                        | "wasm"
                        | "svg"
                        | "png"
                        | "jpg"
                        | "jpeg"
                        | "webp"
                        | "ico"
                        | "woff"
                        | "woff2"
                        | "ttf"
                        | "gz"
                        | "br"
                        | "zst"
                        | "hash"
                        | "log"
                        | "tsbuildinfo"
                        | "rsc"
                        | "meta"
                        | "bin"
                        | "o"
                        | "a"
                        | "so"
                        | "dylib"
                        | "class"
                        | "jar"
                        | "pyc"
                        | "pyo"
                        | "whl"
                )
            )
        }
        "__pycache__" => matches!(ext.as_deref(), Some("pyc" | "pyo")),
        ".pytest_cache" => {
            matches!(lower_name.as_str(), "cachedir.tag" | "readme.md")
                || (rel_inside.starts_with("v/") && !file_name.starts_with('.'))
        }
        ".venv" => {
            matches!(lower_name.as_str(), "pyvenv.cfg" | "cachedir.tag")
                || rel_inside.split('/').any(|seg| {
                    matches!(
                        seg,
                        "bin"
                            | "lib"
                            | "lib64"
                            | "include"
                            | "share"
                            | "Scripts"
                            | "Lib"
                            | "Include"
                    )
                }) && matches!(
                    ext.as_deref(),
                    Some(
                        "py" | "pyc"
                            | "pyo"
                            | "pyi"
                            | "pth"
                            | "so"
                            | "dylib"
                            | "dll"
                            | "pyd"
                            | "json"
                            | "toml"
                            | "cfg"
                            | "ini"
                            | "txt"
                            | "dist-info"
                            | "egg-info"
                            | "sh"
                            | "csh"
                            | "fish"
                            | "ps1"
                            | "bat"
                    ) | None
                )
        }
        _ => false,
    }
}

fn prove_regenerable_subtree(
    root: &Path,
    raw_entry: &str,
    shield: &PrivacyShield,
    keep_dirs: &[String],
) -> Result<bool> {
    let trimmed = raw_entry.trim_end_matches('/');
    let rel = Path::new(trimmed);
    if trimmed.is_empty()
        || rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Ok(false);
    }
    if matches_keep_dir(trimmed, keep_dirs) {
        return Ok(false);
    }
    let dir_part = if raw_entry.ends_with('/') {
        trimmed
    } else {
        let Some((parent, _)) = trimmed.rsplit_once('/') else {
            return Ok(false);
        };
        parent
    };
    let Some((build_idx, build_dir)) = dir_part
        .split('/')
        .enumerate()
        .find(|(_, seg)| REGENERABLE_BUILD_DIRS.contains(seg))
    else {
        return Ok(false);
    };
    let target = root.join(rel);
    let meta = match target.symlink_metadata() {
        Ok(m) => m,
        Err(_) => return Ok(false),
    };
    if meta.file_type().is_symlink() {
        return Ok(false);
    }
    let is_dir = meta.is_dir();
    if is_dir != raw_entry.ends_with('/') {
        return Ok(false);
    }
    if !shield.evaluate(trimmed, is_dir).is_allowed()
        || trimmed.split('/').any(is_sensitive_filename)
    {
        return Ok(false);
    }
    if !is_dir {
        let rel_inside = trimmed
            .split('/')
            .skip(build_idx + 1)
            .collect::<Vec<_>>()
            .join("/");
        let Some(name) = Path::new(trimmed).file_name().and_then(|n| n.to_str()) else {
            return Ok(false);
        };
        return Ok(is_known_regenerable_file(build_dir, &rel_inside, name));
    }
    let initial_inside = trimmed
        .split('/')
        .skip(build_idx + 1)
        .collect::<Vec<_>>()
        .join("/");
    let mut stack: Vec<(PathBuf, String, String, usize)> =
        vec![(target, trimmed.to_owned(), initial_inside, 0)];
    let mut visited = 0usize;
    while let Some((dir_path, rel_prefix, inside_prefix, depth)) = stack.pop() {
        if depth > MAX_RECLAIM_WALK_DEPTH {
            return Ok(false);
        }
        let entries = match fs::read_dir(&dir_path) {
            Ok(iter) => iter,
            Err(_) => return Ok(false),
        };
        for item in entries {
            visited = visited.saturating_add(1);
            if visited > MAX_RECLAIM_WALK_ENTRIES {
                return Ok(false);
            }
            let Ok(entry) = item else {
                return Ok(false);
            };
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                return Ok(false);
            };
            if is_sensitive_filename(name) {
                return Ok(false);
            }
            let child_path = entry.path();
            let Ok(child_meta) = child_path.symlink_metadata() else {
                return Ok(false);
            };
            if child_meta.file_type().is_symlink() {
                return Ok(false);
            }
            let child_is_dir = child_meta.is_dir();
            let child_rel = format!("{rel_prefix}/{name}");
            if matches_keep_dir(&child_rel, keep_dirs)
                || !shield.evaluate(&child_rel, child_is_dir).is_allowed()
            {
                return Ok(false);
            }
            let child_inside = if inside_prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{inside_prefix}/{name}")
            };
            if child_is_dir {
                stack.push((child_path, child_rel, child_inside, depth + 1));
            } else if !is_known_regenerable_file(build_dir, &child_inside, name) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Evaluates `git status --porcelain --untracked-files=all --ignored --ignore-submodules=none`
/// against `hexagon.json`'s `keep_ignored_dirs` (strict priority) and A2 [`reclaim_status_allows`]
/// after positively proving every candidate build-artifact subtree contains zero unknown user files.
///
/// Fail-closed (`INV-ADE-12`): any `keep_ignored_dirs` match, modified/staged/untracked source,
/// dirty submodule, `.env`, unknown user file inside a build dir (e.g., `build/notes.bak`),
/// symlink, or unreadable subtree returns `Ok(false)`.
pub fn check_reclaim_status_clean(root: &Path, status: &str) -> Result<bool> {
    if status.is_empty() {
        return Ok(true);
    }
    let repo_cfg = hooks::load_repo_setup_config(root)?;
    let shield = load_worktree_shield(root)?;
    let mut regenerable: BTreeSet<&str> = BTreeSet::new();
    for line in status.split_terminator('\n') {
        let Some(raw) = line.strip_prefix("!! ") else {
            return Ok(false);
        };
        if raw.is_empty()
            || raw.trim() != raw
            || raw.contains('"')
            || raw.contains(" -> ")
            || raw.chars().any(char::is_control)
        {
            return Ok(false);
        }
        if !prove_regenerable_subtree(root, raw, &shield, &repo_cfg.keep_ignored_dirs)? {
            return Ok(false);
        }
        regenerable.insert(raw);
    }
    Ok(reclaim_status_allows(status, &regenerable, &shield))
}
/// The implementation always performs rename itself. A fault injector can
/// force the stricter placement path or veto the syscall, never replace it.
pub trait RenameObserver {
    fn cross_volume(&self) -> bool {
        false
    }
    fn moved(&self) {}
    fn before_admin_rename(&self) -> std::io::Result<()> {
        Ok(())
    }
    fn before_rename(&self) -> std::io::Result<()> {
        Ok(())
    }
}
impl RenameObserver for () {}
// On macOS locked tempfile 3.27 uses renameatx_np(RENAME_EXCL).
// Cleanup must stay disabled even on error. On a filesystem without
// exclusive rename, its hard-link fallback cannot link directories.
fn move_exclusive(source: &Path, target: &Path) -> std::io::Result<()> {
    let mut owned = tempfile::TempPath::try_from_path(source)?;
    owned.disable_cleanup(true);
    owned.persist_noclobber(target).map_err(|e| e.error)
}
fn outside_git(path: &Path) -> Result<()> {
    for parent in path.ancestors() {
        match parent.join(".git").symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(Error::Denied),
        }
    }
    Ok(())
}
fn identity(path: &Path) -> Result<(String, String)> {
    let m = path.symlink_metadata()?;
    if !m.is_dir() || m.uid() != nix::unistd::geteuid().as_raw() || path.canonicalize()? != path {
        return Err(Error::Denied);
    }
    Ok((m.dev().to_string(), m.ino().to_string()))
}
impl Worktrees<'_> {
    /// A tombstone receipt refers to the old checkout ID, even after its
    /// pathname has been selected for a different worktree.
    pub fn lifecycle(&self, c: &Checkout) -> Result<WorktreeLifecycle> {
        if c.subject != self.session.subject()
            || c.session_generation != self.gate.local_generation(self.session)?
        {
            return Err(Error::Denied);
        }
        let id = c.spec.worktree_id().to_string();
        let history = self.db.db.call(move |db| {
            let row = db
                .query_row(
                    "SELECT tombstoned,reaped,coalesce(ready,1) FROM worktree_history
                 LEFT JOIN worktree_trash USING(id) WHERE id=?",
                    [&id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, Option<i64>>(1)?,
                            r.get::<_, i32>(2)?,
                        ))
                    },
                )
                .optional()?;
            let time = |v: i64| {
                u64::try_from(v)
                    .map(LogicalTime::new)
                    .map_err(|_| Error::Invalid)
            };
            use WorktreeLifecycle::*;
            match row {
                Some((_, _, -1)) => Err(Error::OutcomeUnknown),
                Some((_, Some(t), _)) => Ok(Some(Reaped {
                    reaped_at: time(t)?,
                })),
                Some((t, None, _)) => Ok(Some(TombstonedInTrash {
                    tombstoned_at: time(t)?,
                })),
                None => {
                    let pending: bool = db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM worktree_trash WHERE id=?)",
                        [id],
                        |r| r.get(0),
                    )?;
                    Ok(pending.then_some(Quiescing))
                }
            }
        })?;
        if let Some(state) = history {
            return Ok(state);
        }
        self.verify(c)?;
        Ok(WorktreeLifecycle::Active)
    }
    pub fn reclaim(&self, c: &Checkout, live: ReclaimPrecheck) -> Result<PathBuf> {
        self.reclaim_observed(c, live, &())
    }
    pub fn reclaim_observed(
        &self,
        c: &Checkout,
        live: ReclaimPrecheck,
        observer: &dyn RenameObserver,
    ) -> Result<PathBuf> {
        if c.spec.kind() != CheckoutKind::ManagedWorktree {
            return Err(Error::Denied);
        }
        self.mutate(c, GitMutationKind::Reclaim, Some(live), || {
            self.move_tree(c, observer)
        })
    }
    fn move_tree(&self, c: &Checkout, observer: &dyn RenameObserver) -> Result<PathBuf> {
        let id = c.spec.worktree_id().to_string();
        let key = id.clone();
        let (admin, admin_id, head, branch): (String, String, String, String) =
            self.db.db.call(move |db| {
                Ok(db.query_row(
                    "SELECT admin,admin_identity,head,branch FROM managed_worktrees WHERE id=?",
                    [key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?)
            })?;
        let admin = PathBuf::from(admin);
        let common = admin
            .parent()
            .and_then(Path::parent)
            .ok_or(Error::Invalid)?;
        let path = &c.path;
        let parent = path.parent().ok_or(Error::Invalid)?;
        let (dev, ino) = identity(path)?;
        let base = data_root(&self.db.root).canonicalize()?.join("trash");
        private(&base)?;
        let mut dest = base.join("worktrees");
        private(&dest)?;
        let cross = observer.cross_volume() || dest.metadata()?.dev() != path.metadata()?.dev();
        if cross {
            dest = parent.join(".hex-trash");
        }
        let validate_stage = || -> Result<()> {
            let validate = || -> Result<()> {
                private(parent)?;
                outside_git(parent)?;
                private(&dest)?;
                outside_git(&dest)?;
                if dest.canonicalize()? != dest || dest.metadata()?.dev().to_string() != dev {
                    return Err(Error::CrossVolumeRenameBlocked);
                }
                Ok(())
            };
            validate().map_err(|e| {
                if cross {
                    Error::CrossVolumeRenameBlocked
                } else {
                    e
                }
            })
        };
        validate_stage()?;
        let stage_identity = identity(&dest)?;
        let trash = dest.join(&id);
        let check_target = || -> Result<()> {
            match missing(&trash) {
                Ok(true) => Ok(()),
                _ if cross => Err(Error::CrossVolumeRenameBlocked),
                Ok(false) => Err(Error::Denied),
                Err(e) => Err(e),
            }
        };
        check_target()?;
        // Retain per-tree reflogs and private refs. Moving just this registration
        // frees the branch without pruning unrelated, possibly offline worktrees.
        let archive = common.join("hex-retired");
        private(&archive)?;
        let archive = archive.join(&id);
        if admin.parent() != Some(common.join("worktrees").as_path())
            || admin.canonicalize()? != admin
            || workspace::fingerprint(&admin)? != admin_id
            || crate::memory::path_digest(common)? != c.spec.common_dir_id().digest()
            || !path.join(".git").symlink_metadata()?.is_file()
            || git(path, &["rev-parse", "--absolute-git-dir"])? != text(&admin)?
            || fs::read_to_string(admin.join("gitdir"))?.trim_end() != text(&path.join(".git"))?
            || admin.join("locked").try_exists()?
            || admin.join("index.lock").try_exists()?
            || !missing(&archive)?
        {
            return Err(Error::Denied);
        }
        let record = (
            id.clone(),
            text(&trash)?.to_owned(),
            dev.clone(),
            ino.clone(),
            text(path)?.to_owned(),
            text(&admin)?.to_owned(),
            text(&archive)?.to_owned(),
        );
        self.db.db.write(move |db| {
            db.execute("INSERT INTO worktree_trash VALUES(?,?,?,?,?,?,?,0)", record)?;
            Ok(())
        })?;
        let result = (|| {
            observer.before_rename()?;
            self.verify(c)?;
            let status_output = git(
                path,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored",
                    "--ignore-submodules=none",
                ],
            )?;
            if git(path, &["rev-parse", "HEAD"])? != head
                || git(path, &["symbolic-ref", "--short", "HEAD"])? != branch
                || !check_reclaim_status_clean(path, &status_output)?
                || workspace::fingerprint(path)? != c.identity
                || workspace::fingerprint(&admin)? != admin_id
                || self.busy(c)?
            {
                return Err(Error::Denied);
            }
            validate_stage()?;
            check_target()?;
            if identity(&dest)? != stage_identity {
                return Err(if cross {
                    Error::CrossVolumeRenameBlocked
                } else {
                    Error::Denied
                });
            }
            move_exclusive(path, &trash).map_err(|e| {
                if cross && e.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::CrossVolumeRenameBlocked
                } else {
                    Error::Io(e)
                }
            })?;
            observer.moved();
            Ok(())
        })();
        if let Err(e) = result {
            self.db.forget_move(id)?;
            return match e {
                Error::Io(err) if err.raw_os_error() == Some(nix::libc::EXDEV) => {
                    Err(Error::CrossVolumeRenameBlocked)
                }
                _ => Err(e),
            };
        }
        // Re-check both objects after the namespace change. Never mark a swapped
        // directory reapable. A failed metadata move must not strand the branch.
        let original = (dev, ino);
        let intact = || {
            identity(&trash).is_ok_and(|observed| observed == original)
                && workspace::fingerprint(&admin).is_ok_and(|s| s == admin_id)
        };
        if !intact() {
            return Err(Error::OutcomeUnknown);
        }
        let moved = observer
            .before_admin_rename()
            .and_then(|_| move_exclusive(&admin, &archive));
        if let Err(error) = moved {
            // Only a fully proven rollback can be reported as a retryable
            // cross-device failure. Preserve the pending row on ambiguity.
            let rollback = || -> Result<()> {
                if !intact() || !missing(path)? || !missing(&archive)? {
                    return Err(Error::OutcomeUnknown);
                }
                move_exclusive(&trash, path)?;
                for dir in [parent, &dest] {
                    fs::File::open(dir)?.sync_all()?;
                }
                if identity(path)? != original
                    || !missing(&trash)?
                    || workspace::fingerprint(&admin)? != admin_id
                    || git(path, &["rev-parse", "--absolute-git-dir"])? != text(&admin)?
                    || fs::read_to_string(admin.join("gitdir"))?.trim_end()
                        != text(&path.join(".git"))?
                    || git(path, &["rev-parse", "HEAD"])? != head
                    || git(path, &["symbolic-ref", "--short", "HEAD"])? != branch
                {
                    return Err(Error::OutcomeUnknown);
                }
                self.db.forget_move(id.clone())
            };
            rollback().map_err(|_| Error::OutcomeUnknown)?;
            return Err(if error.raw_os_error() == Some(nix::libc::EXDEV) {
                Error::CrossVolumeRenameBlocked
            } else {
                Error::Io(error)
            });
        }
        for dir in [
            parent,
            &dest,
            archive.parent().ok_or(Error::Invalid)?,
            admin.parent().ok_or(Error::Invalid)?,
        ] {
            fs::File::open(dir)
                .and_then(|d| d.sync_all())
                .map_err(|_| Error::OutcomeUnknown)?;
        }
        self.db.finish_move(id).map_err(|_| Error::OutcomeUnknown)?;
        Ok(trash)
    }
}
fn missing(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}
struct Job {
    id: String,
    trash: PathBuf,
    dev: String,
    ino: String,
    source: PathBuf,
    admin: PathBuf,
    archive: PathBuf,
}
impl Job {
    fn validate(&self, root: &Path) -> Result<()> {
        let parent = self.trash.parent().ok_or(Error::Invalid)?;
        let local = self
            .source
            .parent()
            .ok_or(Error::Invalid)?
            .join(".hex-trash");
        if self.id.parse::<WorktreeId>().is_err()
            || parent.join(&self.id) != self.trash
            || (parent != local
                && parent != data_root(root).canonicalize()?.join("trash/worktrees"))
        {
            return Err(Error::Denied);
        }
        private(parent)?;
        outside_git(parent)?;
        if identity(&self.trash)? != (self.dev.clone(), self.ino.clone()) {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl Store {
    fn finish_move(&self, id: String) -> Result<()> {
        self.db.write(move |db| {
            db.execute(
                "INSERT INTO worktree_history(id,tombstoned) VALUES(?,?)",
                params![id, crate::upgrade::now()? as i64],
            )?;
            db.execute("UPDATE worktree_trash SET ready=1 WHERE id=?", [&id])?;
            db.execute(
                "DELETE FROM workspace_paths WHERE directory=(
                 SELECT directory FROM managed_worktrees WHERE id=?)",
                [&id],
            )?;
            db.execute("DELETE FROM managed_worktrees WHERE id=?", [id])?;
            Ok(())
        })
    }
    fn forget_move(&self, id: String) -> Result<()> {
        self.db.write(move |db| {
            db.execute("DELETE FROM worktree_trash WHERE id=?", [id])?;
            Ok(())
        })
    }
    fn jobs(&self, ready: bool, limit: i64, only: Option<String>) -> Result<Vec<Job>> {
        self.db.call(move |db| {
            let mut q = db.prepare(
                "SELECT id,trash_path,dev,ino,original,admin,archive
              FROM worktree_trash WHERE ready=?1 AND (?3 IS NULL OR id=?3) ORDER BY rowid LIMIT ?2",
            )?;
            let rows = q.query_map(params![ready, limit, only], |r| {
                Ok(Job {
                    id: r.get(0)?,
                    trash: PathBuf::from(r.get::<_, String>(1)?),
                    dev: r.get(2)?,
                    ino: r.get(3)?,
                    source: PathBuf::from(r.get::<_, String>(4)?),
                    admin: PathBuf::from(r.get::<_, String>(5)?),
                    archive: PathBuf::from(r.get::<_, String>(6)?),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }
    // Only called during exclusive boot. Pending rows never enter the reaper.
    // If a user replaced the source or metadata, leave all assets untouched.
    pub(crate) fn recover_moves(&self) -> Result<()> {
        for job in self.jobs(false, -1, None)? {
            let key = job.id.clone();
            let pin: String = self.db.call(move |db| {
                Ok(db.query_row(
                    "SELECT admin_identity FROM managed_worktrees WHERE id=?",
                    [key],
                    |r| r.get(0),
                )?)
            })?;
            if missing(&job.trash)? {
                if identity(&job.source).ok() == Some((job.dev, job.ino))
                    && workspace::fingerprint(&job.admin).is_ok_and(|v| v == pin)
                    && missing(&job.archive)?
                {
                    self.forget_move(job.id)?;
                }
                continue;
            }
            if job.validate(&self.root).is_err() {
                continue;
            }
            let archived = job.archive.parent().and_then(Path::parent);
            if job.admin.parent().and_then(Path::parent) != archived
                || job.archive.file_name() != Some(job.id.as_ref())
            {
                continue;
            }
            if missing(&job.admin)? && !missing(&job.archive)? {
                let m = job.archive.symlink_metadata()?;
                let expected = format!(
                    "{}:{}:{}",
                    m.dev(),
                    m.ino(),
                    crate::memory::path_digest(&job.admin)?
                );
                if m.is_dir() && job.archive.canonicalize()? == job.archive && expected == pin {
                    self.finish_move(job.id)?
                }
            } else if missing(&job.source)?
                && missing(&job.archive)?
                && workspace::fingerprint(&job.admin)? == pin
            {
                let parent = job.source.parent().ok_or(Error::Invalid)?;
                private(parent)?;
                outside_git(parent)?;
                if parent.canonicalize()? != parent {
                    continue;
                }
                move_exclusive(&job.trash, &job.source)?;
                fs::File::open(parent)?.sync_all()?;
                fs::File::open(job.trash.parent().ok_or(Error::Invalid)?)?.sync_all()?;
                self.forget_move(job.id)?;
            }
        }
        Ok(())
    }
    pub fn reap_worktrees(&self, limit: usize) -> Result<usize> {
        self.reap_selected(limit, None)
    }
    pub(crate) fn reap_selected(&self, limit: usize, only: Option<String>) -> Result<usize> {
        let reaper_guard = self.scm.reaper.lock().map_err(|_| Error::Stopped)?;
        let mut count = 0;
        for job in self.jobs(true, limit.min(16) as i64, only)? {
            if !missing(&job.trash)? {
                if job.validate(&self.root).is_err() {
                    // Quarantine a replacement instead of starving later jobs.
                    self.db.write(move |db| {
                        db.execute("UPDATE worktree_trash SET ready=-1 WHERE id=?", [job.id])?;
                        Ok(())
                    })?;
                    continue;
                }
                fs::remove_dir_all(&job.trash)?;
            }
            let now = crate::upgrade::now()?;
            let wt = job.id.parse::<WorktreeId>().map_err(|_| Error::Invalid)?;
            // Process-local plans vanish on restart. In that case the
            // durable tombstone is the only proof, never mint a new grant.
            let mut state = self
                .scm
                .state
                .lock_after(reaper_guard.token())
                .map_err(|_| Error::Stopped)?;
            if let Some(mut plan) = state.retired.remove(&wt) {
                plan.complete_reap(LogicalTime::new(now))
                    .map_err(|_| Error::Stale)?;
            }
            drop(state);
            self.db.write(move|db|{
                if db.execute(
                    "UPDATE worktree_history SET reaped=max(?,tombstoned) WHERE id=? AND reaped IS NULL",
                    params![now as i64,job.id],
                )?!=1{return Err(Error::Stale)}
                db.execute("DELETE FROM worktree_trash WHERE id=?",[job.id])?;
                Ok(())
            })?;
            count += 1;
        }
        Ok(count)
    }
}

pub(crate) struct Reaper(
    Option<std::thread::JoinHandle<()>>,
    std::sync::mpsc::Sender<()>,
);
impl Reaper {
    pub(crate) fn start(db: Store) -> Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::Builder::new()
            .name("worktree-reaper".into())
            .spawn(move || {
                // One item per tick. Never do recursive I/O under the actor or SCM lock.
                while matches!(
                    rx.recv_timeout(Duration::from_secs(5)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    let _ = db.reap_worktrees(1);
                }
            })?;
        Ok(Self(Some(h), tx))
    }
}
impl Drop for Reaper {
    fn drop(&mut self) {
        let _ = self.1.send(());
        if let Some(h) = self.0.take() {
            let _ = h.join();
        }
    }
}
