//! In-memory preflight only. The host pins root and target identities, checks
//! links and aliases, rechecks CAS under the write lease, journals intent and
//! publishes or recovers the entire batch before releasing readers.

use super::{PatchError, PatchHunk, apply_hunks};
use crate::{
    ContentDigest, PrivacyBlockReason, PrivacyShield, SecretRedactor, SessionPermissionMode,
    Sha256, ToolPermissionVerdict, ToolRiskClass, sha256,
};

pub const MAX_PATCH_FILES: usize = 16;

#[derive(Clone, Copy)]
pub enum PatchOp<'a> {
    Create(&'a str),
    Modify {
        base: &'a str,
        hunks: &'a [PatchHunk],
    },
    Delete {
        base: &'a str,
    },
}

/// Verified by the host for this exact request and target. Never deserialize from tool input.
#[derive(Clone, Copy)]
pub enum PatchApproval {
    None,
    Scoped,
    Human,
}

#[derive(Clone, Copy)]
pub struct PatchFile<'a> {
    pub path: &'a str,
    pub op: PatchOp<'a>,
    /// None means confirmed absent. A failed read must abort before preflight.
    pub current: Option<&'a str>,
    pub approval: PatchApproval,
}

pub struct PreparedFile<'a> {
    pub path: &'a str,
    /// None requires exclusive creation.
    pub baseline: Option<ContentDigest>,
    /// None requests deletion.
    pub content: Option<String>,
}

pub struct PreparedBatch<'a> {
    /// Persist only on successful host commit, bound to scope and idempotency key.
    pub receipt: ContentDigest,
    pub changes: Vec<PreparedFile<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchError {
    FileCount,
    Permission,
    Privacy(PrivacyBlockReason),
    ProtectedPath,
    OverlappingTargets,
    Conflict,
    InvalidContent,
    Hunk {
        file_index: usize,
        error: PatchError,
    },
}

fn permitted(mode: SessionPermissionMode, file: &PatchFile<'_>) -> bool {
    let risk = match file.op {
        PatchOp::Delete { .. } => ToolRiskClass::DestructiveMutation,
        _ => ToolRiskClass::WorkspaceWrite,
    };
    match mode.evaluate_tool_risk(risk, false) {
        ToolPermissionVerdict::AutoAllow => true,
        ToolPermissionVerdict::RequireScopedApproval => {
            matches!(file.approval, PatchApproval::Scoped | PatchApproval::Human)
        }
        ToolPermissionVerdict::RequireHumanApproval => {
            matches!(file.approval, PatchApproval::Human)
        }
        ToolPermissionVerdict::DenyReadOnlyPlan => false,
    }
}

fn check_targets(
    mode: SessionPermissionMode,
    shield: &PrivacyShield,
    redactor: &SecretRedactor,
    files: &[PatchFile<'_>],
) -> Result<(), BatchError> {
    if !(1..=MAX_PATCH_FILES).contains(&files.len()) {
        return Err(BatchError::FileCount);
    }
    let mut targets = Vec::<String>::new();
    for file in files {
        if !permitted(mode, file) {
            return Err(BatchError::Permission);
        }
        if let Some(reason) = shield.evaluate(file.path, false).block_reason() {
            return Err(BatchError::Privacy(reason));
        }
        if redactor.inspect(file.path).is_err() {
            return Err(BatchError::Privacy(PrivacyBlockReason::SecretInPath));
        }
        let path = file.path.to_lowercase();
        if path.split('/').any(|part| part == ".hexignore") {
            return Err(BatchError::ProtectedPath);
        }
        let overlaps = |a: &str, b: &str| {
            a.strip_prefix(b)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if targets
            .iter()
            .any(|p| overlaps(&path, p) || overlaps(p, &path))
        {
            return Err(BatchError::OverlappingTargets);
        }
        targets.push(path);
    }
    Ok(())
}

fn check_text(text: &str, redactor: &SecretRedactor) -> Result<(), BatchError> {
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        || redactor.inspect_workspace_source(text).is_err()
    {
        return Err(BatchError::InvalidContent);
    }
    Ok(())
}

/// Supply the effective mode after ancestor, organization and tool restrictions.
/// A retry needs the host's committed receipt AND every postimage intact. Merely
/// finding an identical file or an absent delete target never proves a commit.
pub fn preflight_patch_batch<'a>(
    mode: SessionPermissionMode,
    shield: &PrivacyShield,
    redactor: &SecretRedactor,
    files: &[PatchFile<'a>],
    committed: Option<ContentDigest>,
) -> Result<PreparedBatch<'a>, BatchError> {
    check_targets(mode, shield, redactor, files)?;
    let mut changes = Vec::with_capacity(files.len());
    let mut digest = Sha256::new();
    digest.update(b"hex-patch-batch-v1\0");
    for (file_index, file) in files.iter().enumerate() {
        let base = match file.op {
            PatchOp::Create(_) => None,
            PatchOp::Modify { base, .. } | PatchOp::Delete { base } => Some(base),
        };
        if committed.is_none() && file.current != base {
            return Err(BatchError::Conflict);
        }
        if let Some(text) = base {
            check_text(text, redactor)?;
        }
        let content = match file.op {
            PatchOp::Create(text) => {
                check_text(text, redactor)?;
                Some(text.to_owned())
            }
            PatchOp::Modify { base, hunks } => {
                if hunks.is_empty() {
                    return Err(BatchError::Hunk {
                        file_index,
                        error: PatchError::EmptyPattern,
                    });
                }
                let applied = apply_hunks(base, hunks)
                    .map_err(|error| BatchError::Hunk { file_index, error })?;
                check_text(&applied.content, redactor)?;
                Some(applied.content)
            }
            PatchOp::Delete { .. } => None,
        };
        if committed.is_some() && file.current != content.as_deref() {
            return Err(BatchError::Conflict);
        }
        digest.update_len_prefixed(file.path.as_bytes());
        for image in [base, content.as_deref()] {
            digest.update(&[u8::from(image.is_some())]);
            if let Some(text) = image {
                digest.update_len_prefixed(text.as_bytes());
            }
        }
        if committed.is_none() && base != content.as_deref() {
            changes.push(PreparedFile {
                path: file.path,
                baseline: base.map(|s| sha256(s.as_bytes())),
                content,
            });
        }
    }
    let receipt = digest.finalize();
    if committed.is_some_and(|previous| previous != receipt) {
        return Err(BatchError::Conflict);
    }
    Ok(PreparedBatch { receipt, changes })
}
