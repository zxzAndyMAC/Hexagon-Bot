//! Only immutable Git trees are shared across turns. Reopen refs and rescan live files every time.
use super::{
    shadow_git::{ShadowGit, TURN_REF_PREFIX, turn_ref_name},
    shadow_io::{DIR_FLAGS, FILE_READ_FLAGS, open_dir_nofollow},
};
use crate::{Error, Result};
use nix::{errno::Errno, fcntl::openat, sys::stat::Mode, unistd::geteuid};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    sync::{Arc, Mutex},
};

pub(super) const LATEST_REF: &str = "refs/hex/latest";
const MAX_CACHED_TREES: usize = 8;
type RepoId = (u64, u64);
type Snapshot = (RepoId, Option<(String, Tree)>);

#[derive(Clone)]
pub(super) struct Tree {
    pub oid: String,
    pub files: Arc<BTreeMap<String, (bool, String)>>,
}

struct Entry {
    repo: RepoId,
    commit: String,
    tree: Tree,
}

static TREES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

impl Tree {
    pub(super) fn remember(&self, repo: RepoId, commit: &str) {
        if self.files.len() > 65_536 {
            return;
        }
        if let Ok(mut trees) = TREES.lock() {
            trees.retain(|e| e.repo != repo || e.commit != commit);
            trees.push_front(Entry {
                repo,
                commit: commit.to_owned(),
                tree: self.clone(),
            });
            trees.truncate(MAX_CACHED_TREES);
        }
    }
}

impl ShadowGit {
    fn repo_dir(&self) -> Result<File> {
        // Resolve platform aliases such as /tmp only above the private checkpoints directory.
        let checkpoints = self.git_dir.parent().ok_or(Error::Denied)?;
        let base = checkpoints.parent().ok_or(Error::Denied)?.canonicalize()?;
        let path = base
            .join("checkpoints")
            .join(self.git_dir.file_name().ok_or(Error::Denied)?);
        let dir = open_dir_nofollow(&path).map_err(|_| Error::Denied)?;
        let meta = dir.metadata()?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
            return Err(Error::Denied);
        }
        Ok(dir)
    }

    fn latest_tree(&self, repo: RepoId, commit: &str) -> Result<Tree> {
        if let Ok(mut trees) = TREES.lock()
            && let Some(i) = trees
                .iter()
                .position(|e| e.repo == repo && e.commit == commit)
            && let Some(entry) = trees.remove(i)
        {
            let tree = entry.tree.clone();
            trees.push_front(entry);
            return Ok(tree);
        }
        let oid = self.rev_parse_required(&format!("{commit}^{{tree}}"))?;
        let files = Arc::new(self.read_tree_map(&oid)?);
        let tree = Tree { oid, files };
        tree.remember(repo, commit);
        Ok(tree)
    }

    pub(super) fn snapshot(&self) -> Result<Snapshot> {
        let dir = self.repo_dir()?;
        let meta = dir.metadata()?;
        let repo = (meta.dev(), meta.ino());
        let Some(commit) = self.read_ref(dir, LATEST_REF)? else {
            return Ok((repo, None));
        };
        let tree = self.latest_tree(repo, &commit)?;
        Ok((repo, Some((commit, tree))))
    }

    pub(super) fn resolve_ref_optional(&self, name: &str) -> Result<Option<String>> {
        self.read_ref(self.repo_dir()?, name)
    }

    fn read_ref(&self, mut dir: File, name: &str) -> Result<Option<String>> {
        if name != LATEST_REF {
            let id = name.strip_prefix(TURN_REF_PREFIX).ok_or(Error::Denied)?;
            turn_ref_name(id).map_err(|_| Error::Denied)?;
        }

        let (parents, leaf) = name.rsplit_once('/').ok_or(Error::Denied)?;
        for part in parents.split('/') {
            match openat(&dir, part, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => dir = File::from(fd),
                Err(Errno::ENOENT) => return self.packed_ref(name),
                Err(_) => return Err(Error::Denied),
            }
        }
        let file = match openat(&dir, leaf, FILE_READ_FLAGS, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::ENOENT) => return self.packed_ref(name),
            Err(_) => return Err(Error::Denied),
        };
        let m = file.metadata()?;
        if !m.is_file() || m.nlink() != 1 || m.uid() != geteuid().as_raw() || m.len() > 64 {
            return Err(Error::Denied);
        }
        let mut text = String::new();
        file.take(65)
            .read_to_string(&mut text)
            .map_err(|_| Error::Denied)?;
        let oid = text.strip_suffix('\n').unwrap_or(&text);
        valid_oid(oid)?;
        Ok(Some(oid.to_owned()))
    }

    fn packed_ref(&self, name: &str) -> Result<Option<String>> {
        match self.git_dir.join("packed-refs").symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Ok(m) if m.is_file() && m.nlink() == 1 && m.uid() == geteuid().as_raw() => {
                let oid = self.rev_parse_optional(name)?;
                if let Some(value) = &oid {
                    valid_oid(value)?;
                }
                Ok(oid)
            }
            _ => Err(Error::Denied),
        }
    }
}

fn valid_oid(oid: &str) -> Result<()> {
    if oid.len() == 40
        && oid
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        Ok(())
    } else {
        Err(Error::Denied)
    }
}
#[cfg(test)]
thread_local! {
    pub(super) static GIT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::{GIT, SYNCS};
    use crate::{Error, Result, scm::ShadowCheckpointStore};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn counts(phase: &str) -> (usize, usize) {
        let n = (GIT.replace(0), SYNCS.replace(0));
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{phase}: git={} sync={}", n.0, n.1);
        n
    }

    #[test]
    fn inv_v418_shadow_zero_fork_unchanged_and_detects_single_byte_mutation() -> Result<()> {
        let home = tempfile::tempdir()?;
        let repo = tempfile::tempdir()?;
        let file = repo.path().join("a");
        fs::write(&file, "a")?;
        let store = ShadowCheckpointStore::open(home.path(), repo.path())?;
        assert_eq!(counts("init"), (1, 2));
        let first = store.capture_pre_turn()?;
        assert_eq!(counts("cold"), (5, 1));
        let initial = store.git_dir().join("info/exclude").metadata()?;
        let store = ShadowCheckpointStore::open(home.path(), repo.path())?;
        let pre = store.capture_pre_turn()?;
        assert!(pre.reused && pre.commit_oid == first.commit_oid);
        assert!(!store.capture_post_turn("clean", &pre)?.changed);
        assert_eq!(counts("hot"), (0, 0));
        let hot = store.git_dir().join("info/exclude").metadata()?;
        assert_eq!(
            (initial.ino(), initial.modified()?),
            (hot.ino(), hot.modified()?)
        );
        fs::write(&file, "b")?;
        assert!(store.capture_post_turn("edit", &pre)?.changed);
        assert!(counts("edit").0 > 0);
        let post = store.capture_pre_turn()?;
        assert!(post.reused && post.commit_oid != first.commit_oid);
        assert_eq!(counts("post-hit"), (0, 0));
        let git = store.git_dir();
        let exclude = git.join("info/exclude");
        let body = fs::read(&exclude)?;
        fs::set_permissions(&exclude, fs::Permissions::from_mode(0o644))?;
        assert!(store.capture_pre_turn()?.reused);
        assert_eq!(exclude.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(counts("mode"), (0, 1));
        let mut corrupt = body.clone();
        corrupt[0] ^= 1;
        fs::write(&exclude, corrupt)?;
        assert!(store.capture_pre_turn()?.reused);
        assert_eq!(fs::read(&exclude)?, body);
        assert_eq!(counts("bytes"), (0, 1));
        fs::remove_file(&exclude)?;
        symlink(&file, &exclude)?;
        assert!(store.capture_pre_turn()?.reused);
        assert!(exclude.symlink_metadata()?.is_file());
        assert_eq!(fs::read(&file)?, b"b");
        assert_eq!(counts("exclude symlink"), (0, 1));

        let latest = git.join("refs/hex/latest");
        let saved = home.path().join("saved");
        for path in [
            "refs/hex/latest",
            "refs/hex",
            "refs",
            "refs/hex/turns",
            "refs/hex/turns/edit",
        ] {
            let path = git.join(path);
            fs::rename(&path, &saved)?;
            symlink(&saved, &path)?;
            assert!(matches!(
                store.capture_post_turn("edit", &post),
                Err(Error::Denied)
            ));
            fs::remove_file(&path)?;
            fs::rename(&saved, &path)?;
        }
        fs::hard_link(&latest, &saved)?;
        assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));
        fs::remove_file(&saved)?;
        assert_eq!(counts("ref rejection"), (0, 0));

        // Same OIDs, different directory identity. Only the second read may be hot.
        fs::rename(git, &saved)?;
        fs::create_dir(git)?;
        fs::set_permissions(git, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(&saved)? {
            let entry = entry?;
            fs::rename(entry.path(), git.join(entry.file_name()))?;
        }
        assert_eq!(store.capture_pre_turn()?.commit_oid, post.commit_oid);
        assert_eq!(counts("recreated miss"), (2, 0));
        assert!(store.capture_pre_turn()?.reused);
        assert_eq!(counts("recreated hit"), (0, 0));
        assert!(store.maintain_gc(true)?);
        counts("gc");
        assert!(!latest.exists());
        assert!(store.has_turn("edit")?);
        let packed = store.capture_pre_turn()?;
        assert_eq!(packed.commit_oid, post.commit_oid);
        assert!(!store.capture_post_turn("clean", &packed)?.changed);
        assert_eq!(counts("packed"), (4, 0));
        let refs = git.join("packed-refs");
        fs::remove_dir(&saved)?;
        fs::rename(&refs, &saved)?;
        symlink(&saved, &refs)?;
        assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));
        assert_eq!(counts("packed symlink"), (0, 0));
        fs::remove_file(&refs)?;
        fs::rename(&saved, &refs)?;
        let ignore = repo.path().join(".hexignore");
        symlink(&file, &ignore)?;
        assert!(matches!(store.capture_pre_turn(), Err(Error::Denied)));
        fs::remove_file(&ignore)?;
        fs::write(&ignore, "a\n")?;
        assert!(!store.capture_pre_turn()?.reused);
        fs::write(&file, "c")?;
        assert!(store.capture_pre_turn()?.reused);
        Ok(())
    }

    #[test]
    fn inv_v418_loose_ref_rejects_mutations_outside_lower_hex() -> Result<()> {
        let home = tempfile::tempdir()?;
        let repo = tempfile::tempdir()?;
        let store = ShadowCheckpointStore::open(home.path(), repo.path())?;
        let dir = store.git_dir().join("refs/hex/turns");
        fs::create_dir_all(&dir)?;
        let mut seed = 418_u32;
        for i in 0..256 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut oid = *b"0123456789abcdef0123456789abcdef01234567\n";
            oid[seed as usize % 40] = i as u8;
            fs::write(dir.join("check"), oid)?;
            let result = store.has_turn("check");
            if b"0123456789abcdef".contains(&(i as u8)) {
                assert!(result?);
            } else {
                assert!(matches!(result, Err(Error::Denied)));
            }
        }
        assert_eq!(counts("oid property"), (1, 2));
        Ok(())
    }
}
