//! Workspace directory-tree CRUD, trash, drop-import budget, and `KeepBoth` naming policy
//! (`INV-V38-TREE-01`, `INV-V38-DROP-01`, `INV-V38-DROP-02`).

use core::fmt;

pub const MAX_TRASH_DESCENDANT_SCAN: usize = 1_000;
pub const MAX_DROP_TOP_LEVEL_ITEMS: usize = 128;
pub const MAX_DROP_RECURSION_DEPTH: usize = 16;
pub const MAX_DROP_TOTAL_FILES: usize = 500;
pub const MAX_DROP_SINGLE_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_DROP_BATCH_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const DROP_STREAM_COPY_CHUNK_BYTES: usize = 64 * 1024;
const MAX_SEGMENT_BYTES: usize = 255;
const MAX_KEEP_BOTH_ATTEMPTS: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TreePolicyError {
    EmptyPath,
    AbsolutePathForbidden,
    BackslashForbidden,
    ForbiddenCharacter,
    InvalidSegment,
    SegmentTooLong,
    ProtectedGitPath,
    IdenticalRenameTarget,
    RenameIntoDescendant,
    RootTrashForbidden,
    DropTopLevelLimitExceeded,
    DropDepthLimitExceeded,
    DropFileCountLimitExceeded,
    DropSingleFileTooLarge,
    DropBatchTotalTooLarge,
    KeepBothExhausted,
}
impl fmt::Display for TreePolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "workspace tree policy violation: {self:?}")
    }
}
impl std::error::Error for TreePolicyError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropBatchBudgetInput {
    pub top_level_items: usize,
    pub max_depth: usize,
    pub total_files: usize,
    pub max_single_file_bytes: u64,
    pub total_bytes: u64,
}

/// Validates a workspace-relative POSIX path, rejecting traversal, absolute/drive paths,
/// backslashes, control/bidi/zero-width chars, `>255B` segments, and case-insensitive `.git`.
pub fn validate_workspace_rel_path(
    rel_path: &str,
    allow_empty_root: bool,
) -> Result<String, TreePolicyError> {
    use TreePolicyError as E;
    if rel_path.is_empty() {
        return allow_empty_root.then(String::new).ok_or(E::EmptyPath);
    }
    let b = rel_path.as_bytes();
    if rel_path.contains('\\') {
        return Err(E::BackslashForbidden);
    }
    if rel_path.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return Err(E::AbsolutePathForbidden);
    }
    if rel_path.chars().any(|c| {
        c == '\0' || c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    }) {
        return Err(E::ForbiddenCharacter);
    }
    for seg in rel_path.split('/') {
        if matches!(seg, "" | "." | "..") {
            return Err(E::InvalidSegment);
        }
        if seg.len() > MAX_SEGMENT_BYTES {
            return Err(E::SegmentTooLong);
        }
        if seg.eq_ignore_ascii_case(".git") {
            return Err(E::ProtectedGitPath);
        }
    }
    Ok(rel_path.to_owned())
}

/// Validates a rename/move pair, rejecting identical targets and ancestor-into-descendant cycles.
pub fn validate_rename_operation(from_rel: &str, to_rel: &str) -> Result<(), TreePolicyError> {
    let from = validate_workspace_rel_path(from_rel, false)?;
    let to = validate_workspace_rel_path(to_rel, false)?;
    if from == to {
        return Err(TreePolicyError::IdenticalRenameTarget);
    }
    let desc = to.len() > from.len()
        && to.is_char_boundary(from.len())
        && to.as_bytes().get(from.len()) == Some(&b'/')
        && to[..from.len()].eq_ignore_ascii_case(&from);
    (!desc)
        .then_some(())
        .ok_or(TreePolicyError::RenameIntoDescendant)
}

/// Validates a trash request, forbidding workspace root and `.git/**`.
pub fn validate_trash_operation(rel_path: &str) -> Result<(), TreePolicyError> {
    if rel_path.is_empty() || rel_path == "." {
        Err(TreePolicyError::RootTrashForbidden)
    } else {
        validate_workspace_rel_path(rel_path, false).map(|_| ())
    }
}

#[must_use]
pub fn has_ancestor_inode_cycle(
    source_dev_ino: (u64, u64),
    target_ancestors: &[(u64, u64)],
) -> bool {
    target_ancestors.contains(&source_dev_ino)
}

/// Verifies all five hard external drop-import batch budgets (`INV-V38-DROP-02`).
pub fn check_drop_batch_budget(i: &DropBatchBudgetInput) -> Result<(), TreePolicyError> {
    use TreePolicyError as E;
    if i.top_level_items > MAX_DROP_TOP_LEVEL_ITEMS {
        Err(E::DropTopLevelLimitExceeded)
    } else if i.max_depth > MAX_DROP_RECURSION_DEPTH {
        Err(E::DropDepthLimitExceeded)
    } else if i.total_files > MAX_DROP_TOTAL_FILES {
        Err(E::DropFileCountLimitExceeded)
    } else if i.max_single_file_bytes > MAX_DROP_SINGLE_FILE_BYTES {
        Err(E::DropSingleFileTooLarge)
    } else if i.total_bytes > MAX_DROP_BATCH_TOTAL_BYTES {
        Err(E::DropBatchTotalTooLarge)
    } else {
        Ok(())
    }
}

/// Deterministically produces the first case-insensitively non-colliding `name (n).ext` (`n >= 1`),
/// strictly `<= 255` UTF-8 bytes without splitting multibyte chars and never producing `.git`.
pub fn next_keep_both_name<F>(
    base_name: &str,
    is_dir: bool,
    mut exists: F,
) -> Result<String, TreePolicyError>
where
    F: FnMut(&str) -> bool,
{
    if base_name.contains('/') {
        return Err(TreePolicyError::InvalidSegment);
    }
    let full = validate_workspace_rel_path(base_name, false)?;
    let (raw_stem, ext) = match (!is_dir).then(|| full.rfind('.')).flatten() {
        Some(dot) if dot > 0 && dot + 1 < full.len() => (&full[..dot], &full[dot..]),
        _ => (full.as_str(), ""),
    };
    let stem = strip_counter(raw_stem);
    for n in 1..=MAX_KEEP_BOTH_ATTEMPTS {
        let sfx = format!(" ({n})");
        let over = sfx.len().saturating_add(ext.len());
        let p = if over < MAX_SEGMENT_BYTES {
            truncate_utf8(stem, MAX_SEGMENT_BYTES - over)
        } else {
            ""
        };
        let cand = if p.is_empty() {
            let cut = truncate_utf8(&full, MAX_SEGMENT_BYTES.saturating_sub(sfx.len()));
            format!("{cut}{sfx}")
        } else {
            format!("{p}{sfx}{ext}")
        };
        if cand.len() <= MAX_SEGMENT_BYTES && !cand.eq_ignore_ascii_case(".git") && !exists(&cand) {
            return Ok(cand);
        }
    }
    Err(TreePolicyError::KeepBothExhausted)
}

fn strip_counter(stem: &str) -> &str {
    let Some((p, d)) = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) else {
        return stem;
    };
    let ok = !p.is_empty()
        && !d.is_empty()
        && d.bytes().all(|b| b.is_ascii_digit())
        && !matches!(p, "." | "..")
        && !p.eq_ignore_ascii_case(".git");
    if ok { p } else { stem }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
