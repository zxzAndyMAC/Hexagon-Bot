//! Only immutable Git trees are shared across turns. Reopen refs and rescan live files every time.
use super::{
    shadow_git::{ShadowGit, TURN_REF_PREFIX, turn_ref_name},
    shadow_io::{DIR_FLAGS, FILE_READ_FLAGS, git_object_oid, open_dir_nofollow},
};
use crate::{Error, Result};
use hex_core::ContentDigest;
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

pub(super) struct Entry {
    commit_hash: Option<ContentDigest>,
    tree_hash: Option<ContentDigest>,
    repo: RepoId,
    commit: String,
    tree: Tree,
}

static TREES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

impl Entry {
    pub(super) fn remember(self) {
        if self.tree.files.len() <= 65_536
            && let Ok(mut trees) = TREES.lock()
        {
            trees.retain(|e| e.repo != self.repo || e.commit != self.commit);
            trees.push_front(self);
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

    // Loose bytes are compared with a fingerprint taken around Git's full object read.
    fn checked_object(
        &self,
        objects: &File,
        oid: &str,
        kind: &str,
        known: Option<ContentDigest>,
    ) -> Result<Option<ContentDigest>> {
        valid_oid(oid)?;
        let loose = loose_digest(objects, oid)?;
        if let Some(actual) = loose
            && let Some(expected) = known
        {
            if actual != expected {
                return Err(Error::Denied);
            }
            return Ok(loose);
        }
        let idx = self.default_index();
        if loose.is_none() {
            let pack = subdir(objects, "pack")?.ok_or(Error::Denied)?;
            let mut entries = nix::dir::Dir::openat(&pack, ".", DIR_FLAGS, Mode::empty())
                .map_err(|_| Error::Denied)?;
            if !entries
                .iter()
                .any(|entry| entry.is_ok_and(|e| e.file_name().to_bytes().ends_with(b".pack")))
            {
                return Err(Error::Denied);
            }
            self.run(&idx, &["cat-file", "-e", oid])?;
        }
        let bytes = self.run_bytes(&idx, &["cat-file", kind, oid])?;
        if git_object_oid(kind, &bytes) != oid || loose_digest(objects, oid)? != loose {
            return Err(Error::Denied);
        }
        Ok(loose)
    }

    pub(super) fn verified_entry(
        &self,
        repo: RepoId,
        commit: &str,
        tree: &Tree,
        known: Option<&Entry>,
    ) -> Result<Entry> {
        let dir = self.repo_dir()?;
        let m = dir.metadata()?;
        if (m.dev(), m.ino()) != repo {
            return Err(Error::Denied);
        }
        let objects = subdir(&dir, "objects")?.ok_or(Error::Denied)?;
        let commit_hash = self.checked_object(
            &objects,
            commit,
            "commit",
            known.and_then(|e| e.commit_hash),
        )?;
        let tree_hash =
            self.checked_object(&objects, &tree.oid, "tree", known.and_then(|e| e.tree_hash))?;
        Ok(Entry {
            repo,
            commit: commit.to_owned(),
            tree: tree.clone(),
            commit_hash,
            tree_hash,
        })
    }

    fn latest_tree(&self, repo: RepoId, commit: &str) -> Result<Tree> {
        // Take the entry out before I/O. Failed verification leaves no reusable mapping.
        let cached = TREES.lock().ok().and_then(|mut trees| {
            let i = trees
                .iter()
                .position(|e| e.repo == repo && e.commit == commit)?;
            trees.remove(i)
        });
        let tree = if let Some(e) = &cached {
            e.tree.clone()
        } else {
            let oid = self
                .rev_parse_required(&format!("{commit}^{{tree}}"))
                .map_err(|_| Error::Denied)?;
            let files = Arc::new(self.read_tree_map(&oid)?);
            Tree { oid, files }
        };
        self.verified_entry(repo, commit, &tree, cached.as_ref())?
            .remember();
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

    fn read_ref(&self, dir: File, name: &str) -> Result<Option<String>> {
        let id = if name == LATEST_REF {
            None
        } else {
            let id = name.strip_prefix(TURN_REF_PREFIX).ok_or(Error::Denied)?;
            turn_ref_name(id).map_err(|_| Error::Denied)?;
            Some(id)
        };
        // Git may consult both namespaces even when a loose tip is present.
        let packed = match self.git_dir.join("packed-refs").symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Ok(m) if private_file(&m) => true,
            _ => return Err(Error::Denied),
        };
        let hex = subdir(&dir, "refs")?
            .map(|refs| subdir(&refs, "hex"))
            .transpose()?
            .flatten();
        let turns = hex
            .as_ref()
            .map(|h| subdir(h, "turns"))
            .transpose()?
            .flatten();
        let (parent, leaf) = match id {
            Some(id) => (turns, id),
            None => (hex, "latest"),
        };
        let file = match parent
            .map(|p| openat(&p, leaf, FILE_READ_FLAGS, Mode::empty()))
            .transpose()
        {
            Ok(Some(fd)) => File::from(fd),
            Ok(None) | Err(Errno::ENOENT) if packed => {
                let oid = self.rev_parse_optional(name)?;
                if let Some(value) = &oid {
                    valid_oid(value)?;
                }
                return Ok(oid);
            }
            Ok(None) | Err(Errno::ENOENT) => return Ok(None),
            _ => return Err(Error::Denied),
        };
        let m = file.metadata()?;
        if !private_file(&m) || m.len() > 64 {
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
}

fn private_file(m: &std::fs::Metadata) -> bool {
    m.is_file() && m.nlink() == 1 && m.uid() == geteuid().as_raw()
}

fn subdir(parent: &File, name: &str) -> Result<Option<File>> {
    match openat(parent, name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => {
            let dir = File::from(fd);
            if dir.metadata()?.uid() != geteuid().as_raw() {
                return Err(Error::Denied);
            }
            Ok(Some(dir))
        }
        Err(Errno::ENOENT) => Ok(None),
        Err(_) => Err(Error::Denied),
    }
}

fn loose_digest(objects: &File, oid: &str) -> Result<Option<ContentDigest>> {
    let Some(dir) = subdir(objects, &oid[..2])? else {
        return Ok(None);
    };
    let mut file = match openat(&dir, &oid[2..], FILE_READ_FLAGS, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::ENOENT) => return Ok(None),
        Err(_) => return Err(Error::Denied),
    };
    let m = file.metadata()?;
    if !private_file(&m) || m.len() == 0 {
        return Err(Error::Denied);
    }
    let mut hash = hex_core::hash::Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(Some(hash.finalize()));
        }
        hash.update(&buf[..n]);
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
        assert_eq!(counts("cold"), (7, 1));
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
        assert_eq!(counts("recreated miss"), (4, 0));
        assert!(store.capture_pre_turn()?.reused);
        assert_eq!(counts("recreated hit"), (0, 0));
        assert!(store.maintain_gc(true)?);
        counts("gc");
        assert!(!latest.exists());
        assert!(store.has_turn("edit")?);
        let packed = store.capture_pre_turn()?;
        assert_eq!(packed.commit_oid, post.commit_oid);
        assert!(!store.capture_post_turn("clean", &packed)?.changed);
        // Five ref queries plus existence and payload checks for both objects on Pre and Post.
        assert_eq!(counts("packed"), (13, 0));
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

#[cfg(test)]
mod fix10_tests;
