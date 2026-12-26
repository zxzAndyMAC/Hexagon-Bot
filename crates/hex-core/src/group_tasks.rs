#![forbid(unsafe_code)]
//! Pure lifecycle, quotas and fail-closed validators for collaborative group tasks.

use core::fmt;
use std::collections::BTreeSet;

use crate::memory::{SecretFinding, SecretRedactor};
use crate::privacy_shield::{
    PrivacyBlockReason, PrivacyDecision, PrivacyShield, is_zero_width_or_bidi,
};

pub const MAX_ACTIVE_TASKS_PER_GROUP: usize = 128;
pub const MAX_TOTAL_TASKS_PER_GROUP: usize = 500;
pub const MAX_COMMENTS_PER_TASK: usize = 200;
pub const MAX_TASK_TITLE_BYTES: usize = 200;
pub const MAX_TASK_DONE_MEANS_BYTES: usize = 1_024;
pub const MAX_TASK_COMMENT_BYTES: usize = 2_048;
pub const MAX_TASK_LINKED_REL_PATHS: usize = 16;
pub const MAX_TASK_LINKED_REL_PATH_BYTES: usize = 256;
pub const MAX_TASK_PAGE_LIMIT: u32 = 50;
pub const MAX_TASK_PAGE_BYTES: usize = 45 * 1_024;

/// Lifecycle state for a collaborative group task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GroupTaskStatus {
    #[default]
    Planned,
    InProgress,
    Waiting,
    NeedsYou,
    Done,
    Cancelled,
}

impl GroupTaskStatus {
    #[must_use]
    pub const fn is_active(self) -> bool {
        !self.is_closed()
    }

    #[must_use]
    pub const fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    /// Closed tasks can only stay closed or reopen to Planned or InProgress.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Planned | Self::InProgress | Self::Waiting | Self::NeedsYou => true,
            Self::Done => matches!(next, Self::Done | Self::Planned | Self::InProgress),
            Self::Cancelled => matches!(next, Self::Cancelled | Self::Planned | Self::InProgress),
        }
    }
}

/// Priority tier for a collaborative group task.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GroupTaskPriority {
    Low,
    #[default]
    Medium,
    High,
}

/// Author category for a collaborative task comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupTaskCommentAuthorKind {
    User,
    Bot,
    System,
}

/// Point-in-time task counts for a group used to enforce hard quota boundaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GroupTaskCounts {
    pub active_tasks: usize,
    pub total_tasks: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseActor {
    Bot,
    Human,
}

/// None means the source could not be queried. A successful empty query is
/// Some(0), or Some(true) when there is no last linked turn.
#[derive(Default)]
pub struct GroupTaskCloseSnapshot {
    pub active_child_turns: Option<usize>,
    pub unresolved_needs_you: Option<usize>,
    pub unresolved_ask_wizards: Option<usize>,
    pub unresolved_failed_branches: Option<usize>,
    pub blocking_open_prs: Option<usize>,
    pub last_linked_turn_completed: Option<bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum GroupTaskCloseBlockReason {
    ActiveChildTurns { count: usize },
    UnresolvedNeedsYou { count: usize },
    UnresolvedAskWizards { count: usize },
    UnresolvedFailedBranches { count: usize },
    BlockingOpenPrs { count: usize },
    LastLinkedTurnNotCompleted,
    DependencyQueryFailed { source: &'static str },
    Denied,
}

/// The same validated reason must accompany the close as an audit comment.
pub fn evaluate_close_guard(
    s: &GroupTaskCloseSnapshot,
    actor: CloseActor,
    force_reason: Option<&str>,
) -> Result<(), Vec<GroupTaskCloseBlockReason>> {
    use GroupTaskCloseBlockReason::*;
    if let Some(reason) = force_reason
        && (actor == CloseActor::Bot
            || validate_comment_body(reason, &SecretRedactor::new()).is_err())
    {
        return Err(vec![Denied]);
    }
    let mut blocked = Vec::new();
    let mut check = |source, count, reason: fn(usize) -> GroupTaskCloseBlockReason| match count {
        None => blocked.push(DependencyQueryFailed { source }),
        Some(n) if n != 0 && force_reason.is_none() => blocked.push(reason(n)),
        _ => {}
    };
    check("child_turns", s.active_child_turns, |count| ActiveChildTurns { count });
    check("needs_you", s.unresolved_needs_you, |count| UnresolvedNeedsYou { count });
    check("ask_wizards", s.unresolved_ask_wizards, |count| UnresolvedAskWizards { count });
    check("failed_branches", s.unresolved_failed_branches, |count| UnresolvedFailedBranches {
        count,
    });
    check("open_prs", s.blocking_open_prs, |count| BlockingOpenPrs { count });
    check("last_linked_turn", s.last_linked_turn_completed.map(|ok| usize::from(!ok)), |_| {
        LastLinkedTurnNotCompleted
    });
    if blocked.is_empty() { Ok(()) } else { Err(blocked) }
}

/// Coarse error category for clean mapping onto transport protocol error codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupTaskErrorCategory {
    InvalidArgument,
    Conflict,
    QuotaExhausted,
    SecretRedactionBlocked,
    PrivacyShieldBlocked,
}

/// Fail-closed validation, concurrency, quota, and security error for group tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupTaskError {
    EmptyTitle,
    TitleTooLong { max_bytes: usize, actual_bytes: usize },
    DoneMeansTooLong { max_bytes: usize, actual_bytes: usize },
    EmptyComment,
    CommentTooLong { max_bytes: usize, actual_bytes: usize },
    DisallowedCharacter { field: &'static str },
    TooManyLinkedPaths { max_paths: usize, actual_paths: usize },
    LinkedPathTooLong { index: usize, max_bytes: usize, actual_bytes: usize },
    DuplicateLinkedPath { index: usize },
    LinkedPathBlocked { index: usize, reason: PrivacyBlockReason },
    SecretDetected { field: &'static str, finding: SecretFinding },
    InvalidStatusTransition { from: GroupTaskStatus, to: GroupTaskStatus },
    ActiveTaskQuotaExhausted { max_active: usize },
    TotalTaskQuotaExhausted { max_total: usize },
    CommentQuotaExhausted { max_comments: usize },
    InvalidRevision { current_rev: u64 },
    RevisionConflict { expected_rev: u64, current_rev: u64 },
    RevisionOverflow,
}

impl GroupTaskError {
    #[must_use]
    pub const fn category(&self) -> GroupTaskErrorCategory {
        match self {
            Self::EmptyTitle
            | Self::TitleTooLong { .. }
            | Self::DoneMeansTooLong { .. }
            | Self::EmptyComment
            | Self::CommentTooLong { .. }
            | Self::DisallowedCharacter { .. }
            | Self::TooManyLinkedPaths { .. }
            | Self::LinkedPathTooLong { .. }
            | Self::DuplicateLinkedPath { .. }
            | Self::LinkedPathBlocked { reason: PrivacyBlockReason::InvalidPath, .. } => {
                GroupTaskErrorCategory::InvalidArgument
            }
            Self::LinkedPathBlocked { reason: PrivacyBlockReason::SecretInPath, .. }
            | Self::SecretDetected { .. } => GroupTaskErrorCategory::SecretRedactionBlocked,
            Self::LinkedPathBlocked { .. } => GroupTaskErrorCategory::PrivacyShieldBlocked,
            Self::InvalidStatusTransition { .. }
            | Self::InvalidRevision { .. }
            | Self::RevisionConflict { .. }
            | Self::RevisionOverflow => GroupTaskErrorCategory::Conflict,
            Self::ActiveTaskQuotaExhausted { .. }
            | Self::TotalTaskQuotaExhausted { .. }
            | Self::CommentQuotaExhausted { .. } => GroupTaskErrorCategory::QuotaExhausted,
        }
    }
}

impl fmt::Display for GroupTaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "group task error: {self:?}")
    }
}

impl std::error::Error for GroupTaskError {}

fn check_text_common(
    text: &str,
    field: &'static str,
    allow_multiline: bool,
    redactor: &SecretRedactor,
) -> Result<(), GroupTaskError> {
    let bad_char = text.chars().any(|c| {
        is_zero_width_or_bidi(c)
            || (c.is_control() && (!allow_multiline || !matches!(c, '\n' | '\r' | '\t')))
    });
    if bad_char {
        return Err(GroupTaskError::DisallowedCharacter { field });
    }
    redactor.inspect(text).map_err(|finding| GroupTaskError::SecretDetected { field, finding })
}

/// Validates a task title (trimmed non-empty, `<= 200 B`, zero control/bidi chars, no secrets).
pub fn validate_task_title(title: &str, redactor: &SecretRedactor) -> Result<(), GroupTaskError> {
    if title.trim().is_empty() {
        return Err(GroupTaskError::EmptyTitle);
    }
    if title.len() > MAX_TASK_TITLE_BYTES {
        return Err(GroupTaskError::TitleTooLong {
            max_bytes: MAX_TASK_TITLE_BYTES,
            actual_bytes: title.len(),
        });
    }
    check_text_common(title, "title", false, redactor)
}

/// Validates a task's `done_means` (`<= 1,024 B`, allows `\n`/`\r`/`\t`, no secrets).
pub fn validate_done_means(
    done_means: &str,
    redactor: &SecretRedactor,
) -> Result<(), GroupTaskError> {
    if done_means.len() > MAX_TASK_DONE_MEANS_BYTES {
        return Err(GroupTaskError::DoneMeansTooLong {
            max_bytes: MAX_TASK_DONE_MEANS_BYTES,
            actual_bytes: done_means.len(),
        });
    }
    check_text_common(done_means, "done_means", true, redactor)
}

/// Validates a comment body (trimmed non-empty, `<= 2,048 B`, allows `\n`/`\r`/`\t`, no secrets).
pub fn validate_comment_body(body: &str, redactor: &SecretRedactor) -> Result<(), GroupTaskError> {
    if body.trim().is_empty() {
        return Err(GroupTaskError::EmptyComment);
    }
    if body.len() > MAX_TASK_COMMENT_BYTES {
        return Err(GroupTaskError::CommentTooLong {
            max_bytes: MAX_TASK_COMMENT_BYTES,
            actual_bytes: body.len(),
        });
    }
    check_text_common(body, "comment_body", true, redactor)
}

/// Validates linked workspace-relative paths against count, length, deduplication, and [`PrivacyShield`].
pub fn validate_linked_rel_paths(
    paths: &[String],
    shield: &PrivacyShield,
) -> Result<(), GroupTaskError> {
    if paths.len() > MAX_TASK_LINKED_REL_PATHS {
        return Err(GroupTaskError::TooManyLinkedPaths {
            max_paths: MAX_TASK_LINKED_REL_PATHS,
            actual_paths: paths.len(),
        });
    }
    let mut seen = BTreeSet::new();
    for (index, path) in paths.iter().enumerate() {
        if path.len() > MAX_TASK_LINKED_REL_PATH_BYTES {
            return Err(GroupTaskError::LinkedPathTooLong {
                index,
                max_bytes: MAX_TASK_LINKED_REL_PATH_BYTES,
                actual_bytes: path.len(),
            });
        }
        if !seen.insert(path.as_str()) {
            return Err(GroupTaskError::DuplicateLinkedPath { index });
        }
        if let PrivacyDecision::Blocked(reason) = shield.evaluate(path, false) {
            return Err(GroupTaskError::LinkedPathBlocked { index, reason });
        }
    }
    Ok(())
}

/// Checks whether creating a task with `initial_status` fits within group total and active quotas.
pub const fn check_create_quota(
    counts: GroupTaskCounts,
    initial_status: GroupTaskStatus,
) -> Result<(), GroupTaskError> {
    if counts.total_tasks >= MAX_TOTAL_TASKS_PER_GROUP {
        return Err(GroupTaskError::TotalTaskQuotaExhausted {
            max_total: MAX_TOTAL_TASKS_PER_GROUP,
        });
    }
    if initial_status.is_active() && counts.active_tasks >= MAX_ACTIVE_TASKS_PER_GROUP {
        return Err(GroupTaskError::ActiveTaskQuotaExhausted {
            max_active: MAX_ACTIVE_TASKS_PER_GROUP,
        });
    }
    Ok(())
}

/// Verifies a status transition and enforces active task quota when reopening a closed task.
pub const fn check_transition(
    from: GroupTaskStatus,
    to: GroupTaskStatus,
    counts: GroupTaskCounts,
) -> Result<(), GroupTaskError> {
    if !from.can_transition_to(to) {
        return Err(GroupTaskError::InvalidStatusTransition { from, to });
    }
    if from.is_closed() && to.is_active() && counts.active_tasks >= MAX_ACTIVE_TASKS_PER_GROUP {
        return Err(GroupTaskError::ActiveTaskQuotaExhausted {
            max_active: MAX_ACTIVE_TASKS_PER_GROUP,
        });
    }
    Ok(())
}

/// Verifies that appending one comment stays within the per-task comment ceiling (`200`).
pub const fn check_comment_quota(current_comment_count: usize) -> Result<(), GroupTaskError> {
    if current_comment_count >= MAX_COMMENTS_PER_TASK {
        return Err(GroupTaskError::CommentQuotaExhausted { max_comments: MAX_COMMENTS_PER_TASK });
    }
    Ok(())
}

/// Verifies an optimistic concurrency revision match (`current_rev >= 1`) and returns `current_rev + 1`.
pub const fn check_optimistic_rev(
    current_rev: u64,
    expected_rev: u64,
) -> Result<u64, GroupTaskError> {
    if current_rev < 1 {
        return Err(GroupTaskError::InvalidRevision { current_rev });
    }
    if expected_rev != current_rev {
        return Err(GroupTaskError::RevisionConflict { expected_rev, current_rev });
    }
    match current_rev.checked_add(1) {
        Some(next) => Ok(next),
        None => Err(GroupTaskError::RevisionOverflow),
    }
}

/// Bounded item and serialized-byte accumulator enforcing the `50`-item and `45 KiB` page caps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskPageBudget {
    max_items: usize,
    max_bytes: usize,
    accepted_count: usize,
    used_bytes: usize,
    has_more: bool,
}

impl TaskPageBudget {
    /// Creates a budget clamping `limit` into `1..=50` and capping `max_bytes` at `45 KiB`.
    #[must_use]
    pub fn new(limit: Option<u32>, max_bytes: usize) -> Self {
        let clamped_limit = limit.unwrap_or(MAX_TASK_PAGE_LIMIT).clamp(1, MAX_TASK_PAGE_LIMIT);
        Self {
            max_items: clamped_limit as usize,
            max_bytes: max_bytes.min(MAX_TASK_PAGE_BYTES),
            accepted_count: 0,
            used_bytes: 0,
            has_more: false,
        }
    }

    /// Attempts to accept one serialized item of size `item_bytes` into the current page.
    pub fn try_accept(&mut self, item_bytes: usize) -> bool {
        let within = !self.has_more
            && self.accepted_count < self.max_items
            && self.used_bytes.checked_add(item_bytes).is_some_and(|n| n <= self.max_bytes);
        if !within {
            self.has_more = true;
            return false;
        }
        self.accepted_count += 1;
        self.used_bytes += item_bytes;
        true
    }

    #[must_use]
    pub const fn max_items(&self) -> usize {
        self.max_items
    }
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }
    #[must_use]
    pub const fn accepted_count(&self) -> usize {
        self.accepted_count
    }
    #[must_use]
    pub const fn used_bytes(&self) -> usize {
        self.used_bytes
    }
    #[must_use]
    pub const fn has_more(&self) -> bool {
        self.has_more
    }
}
