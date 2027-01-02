//! Zero-pollution hidden Shadow Git checkpoint store under `<v2_root>/checkpoints/<hash32>.git`.
//!
//! Operates identically on plain non-Git directories and Git repositories without writing any
//! `.git` or `.hexagon` artifacts into the user workspace.

use super::{
    shadow_cache::LATEST_REF,
    shadow_diff::{ParsedFileDiff, parse_unified_diff},
    shadow_git::{SUBJECT_PREFIX, ShadowGit, turn_ref_name},
    shadow_io::{
        dir_size_bytes, ensure_private_dir, load_workspace_shield, open_dir_nofollow,
        stream_vetted_files,
    },
    shadow_rollback::{RollbackOp, execute_setaside_rollback},
};
use crate::{Error, Result};
use hex_protocol::ErrorCode;
use std::{
    io::ErrorKind,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Hard per-file ingestion cap (`10 MiB`). Larger files are skipped and reported transparently.
pub const MAX_SHADOW_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Maximum turn checkpoint refs retained per workspace before pruning oldest refs.
pub const MAX_TURN_REFS: usize = 64;
/// Shadow object-store size threshold (`256 MiB`) triggering bounded idle `git gc --prune=now`.
pub const GC_THRESHOLD_BYTES: u64 = 256 * 1024 * 1024;

/// Pre-turn workspace tree capture result (zero-copy reused when tree is unchanged).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowPreTurnCapture {
    pub commit_oid: String,
    pub tree_oid: String,
    pub reused: bool,
    pub skipped_paths: Vec<String>,
}

/// Post-turn capture result recording whether the workspace changed and its turn commit OID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowPostTurnCapture {
    pub changed: bool,
    pub turn_commit_oid: Option<String>,
    pub tree_oid: String,
    pub skipped_paths: Vec<String>,
}

/// Per-workspace hidden bare Shadow Git checkpoint store.
#[derive(Clone, Debug)]
pub struct ShadowCheckpointStore {
    git: ShadowGit,
    max_turn_refs: usize,
    gc_threshold_bytes: u64,
}

impl ShadowCheckpointStore {
    /// Computes deterministic `<v2_root>/checkpoints/<scope_sha256_32>.git` for `workspace_root`.
    pub fn repo_path(v2_root: &Path, workspace_root: &Path) -> Result<PathBuf> {
        let canonical = workspace_root.canonicalize()?;
        if !canonical.symlink_metadata()?.is_dir() {
            return Err(Error::Denied);
        }
        let digest = hex_core::hash::sha256(canonical.as_os_str().as_bytes()).to_hex();
        Ok(v2_root
            .join("checkpoints")
            .join(format!("{}.git", &digest[..32])))
    }

    /// Opens or initializes the hidden `0700` bare shadow Git repository for `workspace_root`.
    pub fn open(v2_root: &Path, workspace_root: &Path) -> Result<Self> {
        let canonical = workspace_root.canonicalize()?;
        let _ = open_dir_nofollow(&canonical)?;
        ensure_private_dir(&v2_root.join("checkpoints"))?;
        let git_dir = Self::repo_path(v2_root, &canonical)?;
        ensure_private_dir(&git_dir)?;
        let store = Self {
            git: ShadowGit {
                git_dir,
                workspace_root: canonical,
            },
            max_turn_refs: MAX_TURN_REFS,
            gc_threshold_bytes: GC_THRESHOLD_BYTES,
        };
        if !store.git.git_dir.join("HEAD").exists() {
            store.git.init_bare()?;
            ensure_private_dir(&store.git.git_dir)?;
        }
        Ok(store)
    }

    /// Opens an existing shadow repository without creating directories if none exists yet.
    pub fn open_existing(v2_root: &Path, workspace_root: &Path) -> Result<Option<Self>> {
        let canonical = workspace_root.canonicalize()?;
        let git_dir = Self::repo_path(v2_root, &canonical)?;
        match git_dir.join("HEAD").symlink_metadata() {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
            Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
                return Err(Error::Denied);
            }
            Ok(_) => {}
        }
        ensure_private_dir(&v2_root.join("checkpoints"))?;
        ensure_private_dir(&git_dir)?;
        Ok(Some(Self {
            git: ShadowGit {
                git_dir,
                workspace_root: canonical,
            },
            max_turn_refs: MAX_TURN_REFS,
            gc_threshold_bytes: GC_THRESHOLD_BYTES,
        }))
    }

    #[must_use]
    pub fn git_dir(&self) -> &Path {
        &self.git.git_dir
    }

    #[must_use]
    pub const fn with_max_turn_refs(mut self, max_turn_refs: usize) -> Self {
        self.max_turn_refs = max_turn_refs;
        self
    }

    #[must_use]
    pub const fn with_gc_threshold_bytes(mut self, gc_threshold_bytes: u64) -> Self {
        self.gc_threshold_bytes = gc_threshold_bytes;
        self
    }

    /// Captures the pre-turn workspace tree, zero-copy reusing `refs/hex/latest` when unchanged.
    pub fn capture_pre_turn(&self) -> Result<ShadowPreTurnCapture> {
        let (repo, latest) = self.git.snapshot()?;
        let (capture, skipped_paths) = self
            .git
            .capture_workspace_tree(latest.as_ref().map(|(_, tree)| tree), MAX_SHADOW_FILE_BYTES)?;
        let tree_oid = capture.oid.clone();
        if let Some((latest_commit, latest_tree)) = latest
            && latest_tree.oid == tree_oid
        {
            return Ok(ShadowPreTurnCapture {
                commit_oid: latest_commit,
                tree_oid,
                reused: true,
                skipped_paths,
            });
        }
        let idx = self.git.default_index();
        let commit_oid = self
            .git
            .run(&idx, &["commit-tree", &tree_oid, "-m", "hex:pre-turn"])?;
        let entry = self.git.verified_entry(repo, &commit_oid, &capture, None)?;
        self.git
            .run(&idx, &["update-ref", LATEST_REF, &commit_oid])?;
        entry.remember();
        Ok(ShadowPreTurnCapture {
            commit_oid,
            tree_oid,
            reused: false,
            skipped_paths,
        })
    }

    /// Captures the post-turn workspace tree. Emits zero commits when unchanged; otherwise commits
    /// under `refs/hex/turns/<turn_id>` and prunes refs exceeding the 64-ref quota.
    pub fn capture_post_turn(
        &self,
        turn_id: &str,
        pre: &ShadowPreTurnCapture,
    ) -> Result<ShadowPostTurnCapture> {
        let ref_name = turn_ref_name(turn_id)?;
        let (repo, snapshot) = self.git.snapshot()?;
        let (latest, tree) = snapshot.ok_or(Error::Stale)?;
        let previous = self.git.resolve_ref_optional(&ref_name)?;
        // A standalone patch tool can report several times against one original pre-image.
        if latest != pre.commit_oid {
            if previous.as_ref() != Some(&latest)
                || self.git.rev_parse_required(&format!("{latest}^1"))? != pre.commit_oid
            {
                return Err(Error::Stale);
            }
        } else if tree.oid != pre.tree_oid {
            return Err(Error::Stale);
        }
        let (capture, skipped_paths) = self
            .git
            .capture_workspace_tree(Some(&tree), MAX_SHADOW_FILE_BYTES)?;
        let tree_oid = capture.oid.clone();
        if tree_oid == pre.tree_oid
            && latest == pre.commit_oid
            && previous.as_ref().is_none_or(|old| old == &latest)
        {
            return Ok(ShadowPostTurnCapture {
                changed: previous.is_some(),
                turn_commit_oid: previous,
                tree_oid,
                skipped_paths,
            });
        }
        let idx = self.git.default_index();
        let entries = self.git.list_turn_ref_entries()?;
        let seq = entries
            .iter()
            .map(|(seq, _)| *seq)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let subject = format!("{SUBJECT_PREFIX}{seq:020}:{turn_id}");
        // Replay the inverse of the previous segment on this segment's starting
        // tree. Intervening writes are now on both sides, never owned by the turn.
        let mut base = pre.commit_oid.clone();
        if let Some(previous) = previous.as_ref().filter(|_| latest == pre.commit_oid) {
            let combined = self.git.combined_tree(previous, &pre.commit_oid)?;
            if combined == tree_oid {
                let remove =
                    format!("delete {ref_name} {previous}\nverify {LATEST_REF} {latest}\n");
                self.git
                    .run_stdin(&idx, &["update-ref", "--stdin"], remove.as_bytes())?;
                return Ok(ShadowPostTurnCapture {
                    changed: false,
                    turn_commit_oid: None,
                    tree_oid,
                    skipped_paths,
                });
            }
            base = self
                .git
                .run(&idx, &["commit-tree", &combined, "-m", "hex:pre-turn"])?;
        }
        let post_oid = self.git.run(
            &idx,
            &["commit-tree", &tree_oid, "-p", &base, "-m", &subject],
        )?;
        let entry = self.git.verified_entry(repo, &post_oid, &capture, None)?;
        // Check both old tips and publish together. Only validated refs and Git OIDs enter stdin.
        let update = match previous {
            Some(old) => format!("update {ref_name} {post_oid} {old}"),
            None => format!("create {ref_name} {post_oid}"),
        };
        self.git.run_stdin(
            &idx,
            &["update-ref", "--stdin"],
            format!("{update}\nupdate {LATEST_REF} {post_oid} {latest}\n").as_bytes(),
        )?;
        entry.remember();
        if entries.len() >= self.max_turn_refs {
            self.prune_excess_turn_refs()?;
        }
        Ok(ShadowPostTurnCapture {
            changed: true,
            turn_commit_oid: Some(post_oid),
            tree_oid,
            skipped_paths,
        })
    }

    /// Returns `true` when `refs/hex/turns/<turn_id>` exists in this shadow store.
    pub fn has_turn(&self, turn_id: &str) -> Result<bool> {
        let name = turn_ref_name(turn_id)?;
        self.git.resolve_ref_optional(LATEST_REF)?;
        Ok(self.git.resolve_ref_optional(&name)?.is_some())
    }

    /// Lists all active `refs/hex/turns/*` ref names ordered oldest-to-newest.
    pub fn list_turn_refs(&self) -> Result<Vec<String>> {
        let mut items = self.git.list_turn_ref_entries()?;
        items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        Ok(items.into_iter().map(|(_, name)| name).collect())
    }

    /// Computes unified diff hunks and 1-to-1 `PatchHunk` entries for `turn_id`.
    pub fn diff_turn(&self, turn_id: &str) -> Result<Vec<ParsedFileDiff>> {
        let (pre_oid, post_oid, _) = self.turn_endpoints(turn_id)?;
        let raw = self.git.run_bytes(
            &self.git.default_index(),
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--unified=3",
                "--no-renames",
                &pre_oid,
                &post_oid,
            ],
        )?;
        Ok(parse_unified_diff(turn_id, &String::from_utf8_lossy(&raw)))
    }

    /// Surgically updates only `rel_path` in `refs/hex/turns/<turn_id>` without scanning or
    /// absorbing unrelated workspace edits or later turns.
    pub fn update_turn_post_file(
        &self,
        turn_id: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<bool> {
        let ref_name = turn_ref_name(turn_id)?;
        let (pre_oid, post_oid, was_latest) = self.turn_endpoints(turn_id)?;
        let pre_tree = self
            .git
            .rev_parse_required(&format!("{pre_oid}^{{tree}}"))?;
        let new_tree = self.git.replace_tree_file(&post_oid, rel_path, bytes)?;
        let idx = self.git.default_index();
        let subject = self
            .git
            .run(&idx, &["log", "-1", "--format=%s", &post_oid])
            .unwrap_or_else(|_| format!("{SUBJECT_PREFIX}{:020}:{turn_id}", 0));
        let new_post = self.git.run(
            &idx,
            &["commit-tree", &new_tree, "-p", &pre_oid, "-m", &subject],
        )?;
        self.git.run(&idx, &["update-ref", &ref_name, &new_post])?;
        if was_latest {
            self.git.run(&idx, &["update-ref", LATEST_REF, &new_post])?;
        }
        Ok(new_tree != pre_tree)
    }

    /// Atomically reverts every file touched by `turn_id` using `setAside + finalizer`.
    pub fn revert_turn_checkpoint(&self, turn_id: &str) -> Result<Vec<String>> {
        self.revert_turn_checkpoint_with_fault(turn_id, None)
    }

    /// Like [`Self::revert_turn_checkpoint`] with an injectable step fault index for recovery tests.
    pub fn revert_turn_checkpoint_with_fault(
        &self,
        turn_id: &str,
        fault_at_step: Option<usize>,
    ) -> Result<Vec<String>> {
        let ref_name = turn_ref_name(turn_id)?;
        let (pre_oid, post_oid, was_latest) = self.turn_endpoints(turn_id)?;
        let ops = self
            .git
            .build_rollback_ops(&pre_oid, &post_oid, MAX_SHADOW_FILE_BYTES)?;
        if ops.is_empty() {
            return Err(Error::Rpc(ErrorCode::NotFound));
        }
        // A writer may have replaced a touched file while the wizard released the lease.
        let paths = ops
            .iter()
            .map(|op| match op {
                RollbackOp::RemoveCreated { rel_path }
                | RollbackOp::RestoreFile { rel_path, .. } => rel_path.as_str(),
            })
            .collect::<std::collections::BTreeSet<_>>();
        let post = self.git.read_tree_map(&post_oid)?;
        let root = open_dir_nofollow(&self.git.workspace_root)?;
        let (shield, _) = load_workspace_shield(&root)?;
        let mut live = std::collections::BTreeMap::new();
        let skipped = stream_vetted_files(&root, &shield, MAX_SHADOW_FILE_BYTES, |file| {
            if paths.contains(file.rel_path) {
                live.insert(file.rel_path.to_owned(), (file.executable, file.blob_oid));
            }
            Ok(())
        })?;
        if paths.iter().any(|p| post.get(*p) != live.get(*p))
            || skipped.iter().any(|p| paths.contains(p.as_str()))
        {
            return Err(Error::Denied);
        }
        let reverted = execute_setaside_rollback(
            &self.git.workspace_root,
            &ops,
            MAX_SHADOW_FILE_BYTES,
            fault_at_step,
        )?;
        let idx = self.git.default_index();
        self.git.run(&idx, &["update-ref", "-d", &ref_name])?;
        if was_latest {
            self.git.run(&idx, &["update-ref", LATEST_REF, &pre_oid])?;
        }
        Ok(reverted)
    }

    /// Runs bounded `git gc --prune=now` only during idle maintenance or when objects exceed cap.
    pub fn maintain_gc(&self, force: bool) -> Result<bool> {
        let objects_size = dir_size_bytes(&self.git.git_dir.join("objects"))?;
        if !force && objects_size <= self.gc_threshold_bytes {
            return Ok(false);
        }
        self.prune_excess_turn_refs()?;
        self.git
            .run(&self.git.default_index(), &["gc", "--prune=now", "--quiet"])?;
        Ok(true)
    }

    // The hunk facade calls diff_turn before replacing the live file.
    fn turn_endpoints(&self, turn_id: &str) -> Result<(String, String, bool)> {
        let post_oid = self
            .git
            .resolve_ref_optional(&turn_ref_name(turn_id)?)?
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let pre_oid = self.git.rev_parse_required(&format!("{post_oid}^1"))?;
        let (_, latest) = self.git.snapshot()?;
        let (tip, _) = latest.ok_or(Error::Denied)?;
        let was_latest = tip == post_oid;
        Ok((pre_oid, post_oid, was_latest))
    }

    fn prune_excess_turn_refs(&self) -> Result<()> {
        let mut entries = self.git.list_turn_ref_entries()?;
        if entries.len() <= self.max_turn_refs {
            return Ok(());
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let drop_count = entries.len().saturating_sub(self.max_turn_refs);
        let idx = self.git.default_index();
        for (_, ref_name) in entries.into_iter().take(drop_count) {
            self.git.run(&idx, &["update-ref", "-d", &ref_name])?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn intervening_overlapping_writer_cannot_be_attributed_to_resumed_turn() -> Result<()> {
    let home = tempfile::tempdir()?;
    let repo = tempfile::tempdir()?;
    let root = repo.path().canonicalize()?;
    let id = uuid::Uuid::now_v7().to_string();
    let store = ShadowCheckpointStore::open(home.path(), &root)?;
    let first = store.capture_pre_turn()?;
    std::fs::write(root.join("one"), "original")?;
    store.capture_post_turn(&id, &first)?;
    std::fs::write(root.join("one"), "outside change")?;
    let second = store.capture_pre_turn()?;
    std::fs::write(root.join("two"), "mine")?;
    use std::os::unix::fs::MetadataExt;
    let inode = root.join("one").metadata()?.ino();
    assert!(store.capture_post_turn(&id, &second)?.changed);
    assert_eq!(store.revert_turn_checkpoint(&id)?, ["two"]);
    assert!(!root.join("two").exists());
    assert_eq!(root.join("one").metadata()?.ino(), inode);
    assert_eq!(std::fs::read_to_string(root.join("one"))?, "outside change");
    Ok(())
}
