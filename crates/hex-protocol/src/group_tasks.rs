//! Persistent four-state collaborative group task board contracts (D31 + D42-2).
//!
//! Single source of truth:
//! - `group_tasks` is the sole persisted table for collaborative tasks and active-run projections.
//! - `active_tool_summary` and `started_at_ms` are read-only projections derived at query time
//!   from live active turns linked via `linked_turn_id`; clients MUST NEVER write them directly.
//! - External `AddGroupTaskComment` RPCs are always attributed server-side to
//!   `GroupTaskCommentAuthorKind::User`; clients MUST NEVER forge `Bot` or `System` comments.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{
    BotId, GroupId, GroupTaskCommentId, GroupTaskId, NeedsYouEntryId, SafeU64, SessionId, TurnId,
};

/// Maximum active (`planned` / `in_progress` / `needs_you`) tasks permitted per group.
pub const MAX_ACTIVE_GROUP_TASKS_PER_GROUP: u32 = 128;

/// Maximum total tasks (active + closed) permitted per group.
pub const MAX_GROUP_TASKS_PER_GROUP: u32 = 500;

/// Maximum comments permitted per task.
pub const MAX_GROUP_TASK_COMMENTS: u32 = 200;

/// Maximum UTF-8 byte length permitted for [`GroupTask::title`].
pub const MAX_GROUP_TASK_TITLE_BYTES: usize = 200;

/// Maximum UTF-8 byte length permitted for [`GroupTask::done_means`].
pub const MAX_GROUP_TASK_DONE_MEANS_BYTES: usize = 1_024;

/// Maximum UTF-8 byte length permitted for [`GroupTaskComment::body`].
pub const MAX_GROUP_TASK_COMMENT_BYTES: usize = 2_048;

/// Maximum UTF-8 byte length permitted for `UpdateGroupTask.force_reason` (P1-5 close guard).
pub const MAX_GROUP_TASK_FORCE_REASON_BYTES: usize = 512;

/// Maximum relative file paths linked to a single [`GroupTask`].
pub const MAX_GROUP_TASK_LINKED_PATHS: usize = 16;

/// Maximum UTF-8 byte length permitted for each linked relative path on [`GroupTask`].
pub const MAX_GROUP_TASK_LINKED_PATH_BYTES: usize = 256;

/// Maximum page size (`limit` / `comment_limit`) for paginated group task queries.
pub const MAX_GROUP_TASK_PAGE_LIMIT: u32 = 50;

/// Collaborative task lifecycle status
/// (`Planned` / `InProgress` / `Waiting` / `NeedsYou` / Closed [`Done` + `Cancelled`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GroupTaskStatus {
    #[default]
    Planned,
    InProgress,
    Waiting,
    NeedsYou,
    Done,
    Cancelled,
}

/// Actor attempting to close a [`GroupTask`] (P1-5 fail-closed close guard).
///
/// Security contract: `CloseActor::Bot` is NEVER permitted to force-override a blocked close.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CloseActor {
    Human,
    Bot,
}

/// Fail-closed close-guard blocking reasons preventing premature [`GroupTask`] closure (P1-5 §3.3).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupTaskCloseBlockReason {
    ActiveChildTurns { count: u32 },
    UnresolvedNeedsYou { count: u32 },
    UnresolvedAskWizards { count: u32 },
    UnresolvedFailedBranches { count: u32 },
    BlockingOpenPrs { count: u32 },
    LastLinkedTurnNotCompleted,
    DependencyQueryFailed { source: String },
}

impl GroupTaskStatus {
    /// Returns `true` when the task is in a terminal closed state (`Done` or `Cancelled`).
    #[must_use]
    pub const fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

/// Priority tier for a collaborative [`GroupTask`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GroupTaskPriority {
    Low,
    #[default]
    Medium,
    High,
}

/// Author category for a [`GroupTaskComment`].
///
/// Security contract: external RPC callers may only produce `User` comments; `Bot` and `System`
/// comments are emitted exclusively by the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GroupTaskCommentAuthorKind {
    User,
    Bot,
    System,
}

/// Persistent collaborative task record shared across group chat drawers and active-run monitors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GroupTask {
    pub task_id: GroupTaskId,
    pub group_id: GroupId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub title: String,
    #[serde(default)]
    pub done_means: String,
    pub status: GroupTaskStatus,
    #[serde(default)]
    pub priority: GroupTaskPriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_bot_id: Option<BotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_turn_id: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_needs_you_id: Option<NeedsYouEntryId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked_rel_paths: Vec<String>,
    pub rev: SafeU64,
    #[serde(default)]
    pub comment_count: u32,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    // Read-only D42-2 active-run projection fields (never persisted or client-writable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<SafeU64>,
}

/// Persisted comment entry attached to a [`GroupTask`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GroupTaskComment {
    pub comment_id: GroupTaskCommentId,
    pub task_id: GroupTaskId,
    pub author_kind: GroupTaskCommentAuthorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_bot_id: Option<BotId>,
    pub author_display: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_comment_id: Option<GroupTaskCommentId>,
    pub created_at_ms: SafeU64,
}

/// Mutation kind emitted on `StreamTopic::GroupTasks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GroupTaskChangeKind {
    Created,
    Updated,
    CommentAdded,
    Deleted,
}

/// Incremental append-only stream event delivered on `StreamTopic::GroupTasks` (`< 8 KiB`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GroupTaskChangedEvent {
    pub kind: GroupTaskChangeKind,
    pub task_id: GroupTaskId,
    pub group_id: GroupId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<GroupTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<GroupTaskComment>,
    pub updated_at_ms: SafeU64,
}
