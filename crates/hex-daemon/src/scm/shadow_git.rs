//! Hardened, scrubbed-environment Git plumbing runner for hidden Shadow Checkpoints.
//!
//! Isolates every `git` invocation with `env_clear()`, explicit `GIT_DIR` / `GIT_WORK_TREE` /
//! `GIT_INDEX_FILE`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`, and mandatory
//! `-c core.hooksPath=/dev/null` flags so malicious workspace hooks or filters can never run.

use super::{
    shadow_cache::Tree,
    shadow_io::{
        load_workspace_shield, open_dir_nofollow, stream_vetted_files, write_info_exclude,
    },
    shadow_rollback::RollbackOp,
};
use crate::{Error, Result};
use hex_protocol::ErrorCode;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;

pub(crate) const TURN_REF_PREFIX: &str = "refs/hex/turns/";
pub(crate) const SUBJECT_PREFIX: &str = "hex:turn:";

const HARDENED_GIT_ARGS: [&str; 18] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.symlinks=false",
    "-c",
    "core.quotepath=false",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "credential.helper=",
];

/// RAII staging index path under `<shadow_git>` removed on drop.
pub(crate) struct TempIndex(pub(crate) PathBuf);

impl TempIndex {
    pub(crate) fn new(git_dir: &Path) -> Self {
        Self(git_dir.join(format!("index.tmp-{}", Uuid::now_v7())))
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Hardened Git plumbing executor pinned to a specific `(git_dir, workspace_root)` pair.
#[derive(Clone, Debug)]
pub(crate) struct ShadowGit {
    pub(crate) git_dir: PathBuf,
    pub(crate) workspace_root: PathBuf,
}

impl ShadowGit {
    pub(crate) fn default_index(&self) -> PathBuf {
        self.git_dir.join("index")
    }

    pub(crate) fn init_bare(&self) -> Result<()> {
        #[cfg(test)]
        super::shadow_cache::GIT.set(super::shadow_cache::GIT.get() + 1);
        let out = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&self.git_dir)
            .stdin(Stdio::null())
            .args(HARDENED_GIT_ARGS)
            .args(["init", "--bare", "--quiet"])
            .arg(&self.git_dir)
            .output()?;
        if !out.status.success() {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub(crate) fn command(&self, index_file: &Path) -> Command {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_WORK_TREE", &self.workspace_root)
            .env("GIT_INDEX_FILE", index_file)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Hexagon")
            .env("GIT_AUTHOR_EMAIL", "checkpoint@hexagon.local")
            .env("GIT_COMMITTER_NAME", "Hexagon")
            .env("GIT_COMMITTER_EMAIL", "checkpoint@hexagon.local")
            .current_dir(&self.git_dir)
            .stdin(Stdio::null())
            .args(HARDENED_GIT_ARGS);
        cmd
    }

    pub(crate) fn run(&self, index_file: &Path, args: &[&str]) -> Result<String> {
        let bytes = self.run_bytes(index_file, args)?;
        Ok(String::from_utf8(bytes)
            .map_err(|_| Error::Invalid)?
            .trim_end_matches('\n')
            .to_owned())
    }

    pub(crate) fn run_bytes(&self, index_file: &Path, args: &[&str]) -> Result<Vec<u8>> {
        #[cfg(test)]
        super::shadow_cache::GIT.set(super::shadow_cache::GIT.get() + 1);
        let out = self.command(index_file).args(args).output()?;
        if !out.status.success() {
            return Err(Error::Denied);
        }
        Ok(out.stdout)
    }

    pub(crate) fn run_stdin(
        &self,
        index_file: &Path,
        args: &[&str],
        payload: &[u8],
    ) -> Result<String> {
        #[cfg(test)]
        super::shadow_cache::GIT.set(super::shadow_cache::GIT.get() + 1);
        let mut child = self
            .command(index_file)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(payload)?;
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(Error::Denied);
        }
        Ok(String::from_utf8(out.stdout)
            .map_err(|_| Error::Invalid)?
            .trim_end_matches('\n')
            .to_owned())
    }

    pub(crate) fn rev_parse_optional(&self, rev: &str) -> Result<Option<String>> {
        #[cfg(test)]
        super::shadow_cache::GIT.set(super::shadow_cache::GIT.get() + 1);
        let out = self
            .command(&self.default_index())
            .args(["rev-parse", "--verify", "--quiet", rev])
            .output()?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8(out.stdout)
                .map_err(|_| Error::Invalid)?
                .trim_end_matches('\n')
                .to_owned(),
        ))
    }

    pub(crate) fn rev_parse_required(&self, rev: &str) -> Result<String> {
        self.rev_parse_optional(rev)?
            .ok_or(Error::Rpc(ErrorCode::NotFound))
    }

    pub(crate) fn lookup_blob(&self, commit_oid: &str, rel_path: &str) -> Result<(String, bool)> {
        let raw = self.run_bytes(
            &self.default_index(),
            &["ls-tree", "-z", commit_oid, "--", rel_path],
        )?;
        let record = raw
            .split(|&b| b == 0)
            .find(|s| !s.is_empty())
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let text = std::str::from_utf8(record).map_err(|_| Error::Invalid)?;
        let (meta, _) = text.split_once('\t').ok_or(Error::Invalid)?;
        let mut fields = meta.split_whitespace();
        let mode = fields.next().ok_or(Error::Invalid)?;
        let kind = fields.next().ok_or(Error::Invalid)?;
        let oid = fields.next().ok_or(Error::Invalid)?;
        if kind != "blob" {
            return Err(Error::Denied);
        }
        Ok((oid.to_owned(), mode == "100755"))
    }

    pub(crate) fn read_tree_map(&self, tree_oid: &str) -> Result<BTreeMap<String, (bool, String)>> {
        let raw = self.run_bytes(&self.default_index(), &["ls-tree", "-r", "-z", tree_oid])?;
        let mut map = BTreeMap::new();
        for record in raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            let text = std::str::from_utf8(record).map_err(|_| Error::Invalid)?;
            let (meta, rel_path) = text.split_once('\t').ok_or(Error::Invalid)?;
            let mut fields = meta.split_whitespace();
            let mode = fields.next().ok_or(Error::Invalid)?;
            let kind = fields.next().ok_or(Error::Invalid)?;
            let oid = fields.next().ok_or(Error::Invalid)?;
            if kind == "blob" {
                map.insert(rel_path.to_owned(), (mode == "100755", oid.to_owned()));
            }
        }
        Ok(map)
    }

    // Carry only the inverse of edits that survived the human interval unchanged.
    pub(crate) fn combined_tree(&self, previous: &str, next: &str) -> Result<String> {
        let before = self.read_tree_map(&format!("{previous}^1"))?;
        let after = self.read_tree_map(previous)?;
        let mut base = self.read_tree_map(next)?;
        base.retain(|path, entry| before.contains_key(path) || after.get(path) != Some(entry));
        for (path, original) in before {
            let post = after.get(&path);
            if post == Some(&original) || post != base.get(&path) {
                continue;
            }
            // A replacement directory or parent file also belongs to the intervening writer.
            let prefix = format!("{path}/");
            if base
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(p, _)| p.starts_with(&prefix))
                || path
                    .match_indices('/')
                    .any(|(i, _)| base.contains_key(&path[..i]))
            {
                continue;
            }
            base.insert(path, original);
        }
        self.write_map(&base)
    }

    fn write_map(&self, files: &BTreeMap<String, (bool, String)>) -> Result<String> {
        let mut info = Vec::new();
        for (path, (exec, oid)) in files {
            let mode = if *exec { "100755" } else { "100644" };
            write!(info, "{mode} {oid}\t{path}\0")?;
        }
        self.write_tree(&info)
    }

    pub(crate) fn replace_tree_file(
        &self,
        post_oid: &str,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<String> {
        let (_, executable) = self.lookup_blob(post_oid, rel_path)?;
        let index = TempIndex::new(&self.git_dir);
        self.run(&index.0, &["read-tree", post_oid])?;
        let new_blob_oid = self.run_stdin(
            &index.0,
            &["hash-object", "-w", "--no-filters", "--stdin"],
            bytes,
        )?;
        let mode = if executable { "100755" } else { "100644" };
        let mut entry = Vec::with_capacity(mode.len() + new_blob_oid.len() + rel_path.len() + 3);
        entry.extend_from_slice(mode.as_bytes());
        entry.push(b' ');
        entry.extend_from_slice(new_blob_oid.as_bytes());
        entry.push(b'\t');
        entry.extend_from_slice(rel_path.as_bytes());
        entry.push(0);
        self.run_stdin(&index.0, &["update-index", "-z", "--index-info"], &entry)?;
        self.run(&index.0, &["write-tree"])
    }

    pub(crate) fn capture_workspace_tree(
        &self,
        prev: Option<&Tree>,
        max_file_bytes: u64,
    ) -> Result<(Tree, Vec<String>)> {
        let root_fd = open_dir_nofollow(&self.workspace_root)?;
        let (shield, raw_hexignore) = load_workspace_shield(&root_fd)?;
        let mut files = BTreeMap::new();
        let mut all_matched = true;
        let default_idx = self.default_index();
        let skipped = stream_vetted_files(&root_fd, &shield, max_file_bytes, |file| {
            let unchanged = prev.is_some_and(|tree| {
                tree.files
                    .get(file.rel_path)
                    .is_some_and(|(exec, oid)| *exec == file.executable && oid == &file.blob_oid)
            });
            if !unchanged {
                all_matched = false;
                let written = self.run_stdin(
                    &default_idx,
                    &["hash-object", "-w", "--no-filters", "--stdin"],
                    file.bytes,
                )?;
                if written != file.blob_oid {
                    return Err(Error::Invalid);
                }
            }
            files.insert(file.rel_path.to_owned(), (file.executable, file.blob_oid));
            Ok(())
        })?;
        write_info_exclude(&self.git_dir, raw_hexignore.as_deref(), &skipped)?;
        if all_matched
            && let Some(tree) = prev
            && files.len() == tree.files.len()
        {
            return Ok((tree.clone(), skipped));
        }
        let oid = self.write_map(&files)?;
        Ok((
            Tree {
                oid,
                files: files.into(),
            },
            skipped,
        ))
    }

    fn write_tree(&self, info: &[u8]) -> Result<String> {
        let index = TempIndex::new(&self.git_dir);
        if !info.is_empty() {
            self.run_stdin(&index.0, &["update-index", "-z", "--index-info"], info)?;
        }
        self.run(&index.0, &["write-tree"])
    }

    pub(crate) fn list_turn_ref_entries(&self) -> Result<Vec<(u64, String)>> {
        let raw = self.run(
            &self.default_index(),
            &[
                "for-each-ref",
                "--format=%(refname)\t%(contents:subject)",
                TURN_REF_PREFIX,
            ],
        )?;
        let mut entries = Vec::new();
        for line in raw.lines() {
            if let Some((ref_name, subject)) = line.split_once('\t') {
                let seq = subject
                    .strip_prefix(SUBJECT_PREFIX)
                    .and_then(|rest| rest.split(':').next())
                    .and_then(|digits| digits.parse::<u64>().ok())
                    .unwrap_or(0);
                entries.push((seq, ref_name.to_owned()));
            }
        }
        Ok(entries)
    }

    pub(crate) fn build_rollback_ops(
        &self,
        pre_oid: &str,
        post_oid: &str,
        max_file_bytes: u64,
    ) -> Result<Vec<RollbackOp>> {
        let idx = self.default_index();
        let raw = self.run_bytes(
            &idx,
            &[
                "diff",
                "--name-status",
                "--no-renames",
                "-z",
                pre_oid,
                post_oid,
            ],
        )?;
        let parts: Vec<&[u8]> = raw.split(|&b| b == 0).filter(|s| !s.is_empty()).collect();
        let (pairs, rem) = parts.as_chunks::<2>();
        if !rem.is_empty() {
            return Err(Error::Invalid);
        }
        let mut ops = Vec::new();
        for &[status_bytes, path_bytes] in pairs {
            let status = std::str::from_utf8(status_bytes).map_err(|_| Error::Invalid)?;
            let rel_path = std::str::from_utf8(path_bytes)
                .map_err(|_| Error::Invalid)?
                .to_owned();
            match status {
                "A" => ops.push(RollbackOp::RemoveCreated { rel_path }),
                "M" | "D" => {
                    let (blob_oid, executable) = self.lookup_blob(pre_oid, &rel_path)?;
                    let bytes = self.run_bytes(&idx, &["cat-file", "blob", &blob_oid])?;
                    if (bytes.len() as u64) > max_file_bytes {
                        return Err(Error::Denied);
                    }
                    ops.push(RollbackOp::RestoreFile {
                        rel_path,
                        bytes,
                        executable,
                    });
                }
                _ => return Err(Error::Denied),
            }
        }
        Ok(ops)
    }
}

pub(crate) fn turn_ref_name(turn_id: &str) -> Result<String> {
    if turn_id.is_empty()
        || turn_id.len() > 128
        || turn_id.starts_with('-')
        || !turn_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::Invalid);
    }
    Ok(format!("{TURN_REF_PREFIX}{turn_id}"))
}
