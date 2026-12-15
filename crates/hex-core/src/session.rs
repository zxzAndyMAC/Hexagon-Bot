//! Primitive 5: `CanonicalSession`, `Turn`/`FinalizedTurn`, `BackendBinding`, and `HandoffCapsule`.
//!
//! Enforces Z0-SPEC, Z0-QA P04/P06/P08/P09/P10, and Z0-AGENT A07/F07/F08/F09:
//! - Algebraic sum `SessionTarget = DirectBot(BotId) | GroupChat(GroupId)` eliminates empty/dual targets.
//! - Monotonic `Seq` assigned strictly on commit; streaming drafts NEVER claim committed `Seq`,
//!   committing clears matching active drafts, and superseded partials NEVER merge into final text (`F08`).
//! - Dynamic `attach_workspace` / `switch_workspace` / `detach_workspace` without resetting session history.
//! - Read-only snapshot & `entries_since` queries guarantee 0 ghost executions (`P10`).
//! - `BackendBinding` checks `synced_through_seq == last_committed_seq_visible_to_bot` (`F09`).
//! - `HandoffCapsule` is pure data (0 `Authorized` permits, 0 secret/private reasoning bytes `A07`),
//!   hashes ALL `WorkspaceSnapshot` + metadata + receipt + payload fields in `compute_content_digest`,
//!   scans ALL text fields AND `payload_bytes` in `check_no_secrets`, distinguishes `Missing` vs
//!   `Corrupted` vs `UnsupportedSchemaVersion` (`P09`), and enforces goal non-truncation (`F07`).
//! - Typestate `ActiveTurn` -> `FinalizedTurn` enforces terminal Turn immutability at compile time.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::hash::{ContentDigest, Sha256};
use crate::id::{
    BackendId, BotId, CapsuleId, ExecutionEpoch, GroupId, Revision, Seq, SessionId, SoulRev,
    TurnId,
};
use crate::memory::{SecretFinding, SecretRedactor, WorkspaceScope};
use crate::time::TimestampMs;

/// Current canonical schema version for [`HandoffCapsule`] manifests.
pub const CAPSULE_SCHEMA_VERSION: u32 = 1;

/// Algebraic sum eliminating empty or dual session targets at compile time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SessionTarget {
    DirectBot(BotId),
    GroupChat(GroupId),
}

/// Logical author of a committed [`TimelineEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryAuthor {
    User,
    Bot(BotId),
    SystemNotice,
}

/// Whether a timeline record is an authoritative committed fact or a display-only copy (`P10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryRole {
    CommittedFact,
    DisplayOnlyCopy,
}

/// Authoritative committed timeline entry inside a [`CanonicalSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineEntry {
    pub seq: Seq,
    pub turn_id: Option<TurnId>,
    pub reply_slot: Option<String>,
    pub author: EntryAuthor,
    pub role: EntryRole,
    pub content: String,
    pub created_at: TimestampMs,
}

/// Diagnostic-only record of an interrupted streaming draft that was superseded by a switchover (`F08`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SupersededPartial {
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub epoch: ExecutionEpoch,
    pub reply_slot: String,
    pub diagnostic_text: String,
}

/// Policy governing how interrupted partial drafts are treated during handoff (`F08`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupersededPartialPolicy {
    /// Superseded partial drafts remain diagnostic-only and NEVER merge into final committed text.
    FoldedDiagnosticOnly,
}

/// Reason a native [`BackendBinding`] cannot be reused directly and must rebuild with a capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebuildReason {
    IdentityVersionMismatch,
    PermissionsChanged,
    VendorHasUncommittedDraft,
    BindingAheadOfCanonicalTimeline,
}

/// Decision produced by [`BackendBinding::check_resume_eligibility`] (`F09`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeDecision {
    ReuseNative,
    BackfillDelta {
        from_exclusive: Seq,
        to_inclusive: Seq,
    },
    RebuildWithCapsule {
        reason: RebuildReason,
    },
}

/// Native backend session cache entry (`Z0-SPEC`, `F09`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendBinding {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub backend_id: BackendId,
    pub identity_version: Revision,
    pub native_session_id: String,
    pub synced_through_seq: Seq,
}

impl BackendBinding {
    /// Checks whether a cached native backend session can be reused, needs incremental
    /// delta backfill, or must be discarded and rebuilt via [`HandoffCapsule`] (`F09`).
    #[must_use]
    pub fn check_resume_eligibility(
        &self,
        expected_identity: Revision,
        last_committed_seq_visible_to_bot: Seq,
        has_uncommitted_vendor_draft: bool,
        permissions_changed: bool,
    ) -> ResumeDecision {
        if self.identity_version != expected_identity {
            return ResumeDecision::RebuildWithCapsule {
                reason: RebuildReason::IdentityVersionMismatch,
            };
        }
        if permissions_changed {
            return ResumeDecision::RebuildWithCapsule {
                reason: RebuildReason::PermissionsChanged,
            };
        }
        if has_uncommitted_vendor_draft {
            return ResumeDecision::RebuildWithCapsule {
                reason: RebuildReason::VendorHasUncommittedDraft,
            };
        }
        if self.synced_through_seq > last_committed_seq_visible_to_bot {
            return ResumeDecision::RebuildWithCapsule {
                reason: RebuildReason::BindingAheadOfCanonicalTimeline,
            };
        }
        if self.synced_through_seq == last_committed_seq_visible_to_bot {
            return ResumeDecision::ReuseNative;
        }
        ResumeDecision::BackfillDelta {
            from_exclusive: self.synced_through_seq,
            to_inclusive: last_committed_seq_visible_to_bot,
        }
    }

    /// Advances `synced_through_seq` after the backend acknowledges backfilled entries (`F09`).
    pub fn ack_backfill(&mut self, acked_through: Seq) -> Result<(), SessionError> {
        if acked_through < self.synced_through_seq {
            return Err(SessionError::BackfillRegressed {
                current: self.synced_through_seq,
                attempted: acked_through,
            });
        }
        self.synced_through_seq = acked_through;
        Ok(())
    }
}

/// Errors from [`CanonicalSession`] and [`HandoffCapsule`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionError {
    SeqOverflow,
    BackfillRegressed { current: Seq, attempted: Seq },
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SeqOverflow => f.write_str("canonical session seq overflow"),
            Self::BackfillRegressed { current, attempted } => write!(
                f,
                "backend binding backfill regressed: current {}, attempted {}",
                current.get(),
                attempted.get()
            ),
        }
    }
}

impl std::error::Error for SessionError {}

/// Immutable read-only snapshot of a [`CanonicalSession`] (`P10`: zero mutations / zero ghost executions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub session_id: SessionId,
    pub target: SessionTarget,
    pub workspace: WorkspaceScope,
    pub high_watermark: Seq,
    pub committed_count: usize,
    pub committed_entries: Vec<TimelineEntry>,
}

/// Primitive 5: `CanonicalSession` — the single source of truth timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalSession {
    pub id: SessionId,
    pub target: SessionTarget,
    pub workspace: WorkspaceScope,
    last_seq: Seq,
    committed: Vec<TimelineEntry>,
    active_drafts: BTreeMap<(BotId, TurnId, ExecutionEpoch), (String, String)>,
    superseded_partials: Vec<SupersededPartial>,
    bindings: BTreeMap<(BotId, BackendId), BackendBinding>,
    user_revisions_by_seq: BTreeMap<Seq, String>,
    active_plan_valid: bool,
}

impl CanonicalSession {
    #[must_use]
    pub fn new(id: SessionId, target: SessionTarget, workspace: WorkspaceScope) -> Self {
        Self {
            id,
            target,
            workspace,
            last_seq: Seq::ZERO,
            committed: Vec::new(),
            active_drafts: BTreeMap::new(),
            superseded_partials: Vec::new(),
            bindings: BTreeMap::new(),
            user_revisions_by_seq: BTreeMap::new(),
            active_plan_valid: true,
        }
    }

    pub fn attach_workspace(&mut self, scope: WorkspaceScope) {
        self.workspace = scope;
    }

    pub fn switch_workspace(&mut self, scope: WorkspaceScope) {
        self.workspace = scope;
    }

    pub fn detach_workspace(&mut self) {
        self.workspace = WorkspaceScope::Unbound;
    }

    #[must_use]
    pub const fn high_watermark(&self) -> Seq {
        self.last_seq
    }

    #[must_use]
    pub const fn is_plan_valid(&self) -> bool {
        self.active_plan_valid
    }

    /// Appends a streaming draft delta for `(bot_id, turn_id, epoch)`.
    ///
    /// Draft deltas NEVER claim a committed [`Seq`] and NEVER mutate committed history.
    pub fn append_draft_delta(
        &mut self,
        bot_id: BotId,
        turn_id: TurnId,
        epoch: ExecutionEpoch,
        reply_slot: impl Into<String>,
        delta: &str,
    ) {
        let entry = self
            .active_drafts
            .entry((bot_id, turn_id, epoch))
            .or_insert_with(|| (reply_slot.into(), String::new()));
        entry.1.push_str(delta);
    }

    #[must_use]
    pub fn active_draft_count(&self) -> usize {
        self.active_drafts.len()
    }

    /// Folds an interrupted streaming draft into diagnostic-only superseded history (`F08`).
    ///
    /// Returns the folded diagnostic text if a draft existed; the text is NEVER merged
    /// into any subsequent committed reply.
    pub fn fold_partial_as_superseded(
        &mut self,
        bot_id: BotId,
        turn_id: TurnId,
        epoch: ExecutionEpoch,
    ) -> Option<SupersededPartial> {
        let (reply_slot, diagnostic_text) = self.active_drafts.remove(&(bot_id, turn_id, epoch))?;
        let partial = SupersededPartial {
            bot_id,
            turn_id,
            epoch,
            reply_slot,
            diagnostic_text,
        };
        self.superseded_partials.push(partial.clone());
        Some(partial)
    }

    #[must_use]
    pub fn superseded_partials(&self) -> &[SupersededPartial] {
        &self.superseded_partials
    }

    /// Commits a logical entry to the canonical timeline, assigning a strictly monotonic [`Seq`].
    ///
    /// Clears any matching active drafts for that `(bot_id, turn_id)` or `reply_slot` without
    /// merging superseded partial drafts (`F08`, P2-2).
    pub fn commit_entry(
        &mut self,
        turn_id: Option<TurnId>,
        reply_slot: Option<String>,
        author: EntryAuthor,
        content: impl Into<String>,
        created_at: TimestampMs,
    ) -> Result<Seq, SessionError> {
        let next = self.last_seq.next().ok_or(SessionError::SeqOverflow)?;
        if let EntryAuthor::Bot(bot_id) = author {
            self.active_drafts.retain(|(b, t, _), (slot, _)| {
                let same_bot = *b == bot_id;
                let same_turn = turn_id.is_some_and(|tid| *t == tid);
                let same_slot = reply_slot.as_deref().is_some_and(|rs| slot == rs);
                !(same_bot && (same_turn || same_slot))
            });
        }
        let entry = TimelineEntry {
            seq: next,
            turn_id,
            reply_slot,
            author,
            role: EntryRole::CommittedFact,
            content: content.into(),
            created_at,
        };
        self.last_seq = next;
        self.committed.push(entry);
        Ok(next)
    }

    /// Records a display-only copy (e.g. UI rendering cache) without assigning committed fact status (`P10`).
    pub fn append_display_copy(
        &mut self,
        turn_id: Option<TurnId>,
        reply_slot: Option<String>,
        author: EntryAuthor,
        content: impl Into<String>,
        created_at: TimestampMs,
    ) -> Result<Seq, SessionError> {
        let next = self.last_seq.next().ok_or(SessionError::SeqOverflow)?;
        self.last_seq = next;
        self.committed.push(TimelineEntry {
            seq: next,
            turn_id,
            reply_slot,
            author,
            role: EntryRole::DisplayOnlyCopy,
            content: content.into(),
            created_at,
        });
        Ok(next)
    }

    /// Records a user revision arriving at sequence `seq` (idempotent by `seq`; `F08`).
    ///
    /// Duplicate deliveries for the same `seq` are ignored, and any newly accepted user
    /// revision invalidates the prior execution plan (`active_plan_valid = false`).
    pub fn record_user_revision(&mut self, seq: Seq, revision_text: impl Into<String>) -> bool {
        if self.user_revisions_by_seq.contains_key(&seq) {
            return false;
        }
        self.user_revisions_by_seq.insert(seq, revision_text.into());
        self.active_plan_valid = false;
        true
    }

    #[must_use]
    pub fn user_revision_count(&self) -> usize {
        self.user_revisions_by_seq.len()
    }

    pub fn upsert_binding(&mut self, binding: BackendBinding) {
        self.bindings
            .insert((binding.bot_id, binding.backend_id), binding);
    }

    #[must_use]
    pub fn binding(&self, bot_id: BotId, backend_id: BackendId) -> Option<&BackendBinding> {
        self.bindings.get(&(bot_id, backend_id))
    }

    pub fn binding_mut(
        &mut self,
        bot_id: BotId,
        backend_id: BackendId,
    ) -> Option<&mut BackendBinding> {
        self.bindings.get_mut(&(bot_id, backend_id))
    }

    /// Pure read-only snapshot query (`P10`: taking `&self` guarantees 0 ghost executions).
    #[must_use]
    pub fn snapshot(&self) -> SessionSnapshot {
        let committed_entries: Vec<TimelineEntry> = self
            .committed
            .iter()
            .filter(|e| e.role == EntryRole::CommittedFact)
            .cloned()
            .collect();
        SessionSnapshot {
            session_id: self.id,
            target: self.target,
            workspace: self.workspace.clone(),
            high_watermark: self.last_seq,
            committed_count: committed_entries.len(),
            committed_entries,
        }
    }

    /// Pure read-only incremental backfill query (`since_seq` exclusive; `P10`, `F09`).
    /// Only returns `CommittedFact` entries — `DisplayOnlyCopy` records are never surfaced as facts.
    #[must_use]
    pub fn entries_since(&self, since_seq: Seq) -> Vec<&TimelineEntry> {
        self.committed
            .iter()
            .filter(|e| e.seq > since_seq && e.role == EntryRole::CommittedFact)
            .collect()
    }

    /// Returns the sequence numbers strictly inside `(from_exclusive, to_inclusive]` (`F09`).
    #[must_use]
    pub fn seqs_in_gap(from_exclusive: Seq, to_inclusive: Seq) -> Vec<Seq> {
        if to_inclusive <= from_exclusive {
            return Vec::new();
        }
        ((from_exclusive.get() + 1)..=to_inclusive.get())
            .map(Seq::new)
            .collect()
    }
}

/// Integrity manifest attached to a [`HandoffCapsule`] (`P09`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapsuleManifest {
    pub schema_version: u32,
    pub capsule_id: CapsuleId,
    pub session_id: SessionId,
    pub group_id: Option<GroupId>,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub source_epoch: ExecutionEpoch,
    pub high_watermark: Seq,
    pub policy_revision: Revision,
    pub content_digest: ContentDigest,
}

/// Summary of an already-committed tool call carried in a [`HandoffCapsule`] (read-only fact).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapsuleToolReceipt {
    pub action_slot: String,
    pub tool_name: String,
    pub summary: String,
    pub result_digest: ContentDigest,
}

/// Summary of a pending or uncertain effect carried in a [`HandoffCapsule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapsulePendingEffect {
    pub action_slot: String,
    pub tool_name: String,
    pub status_label: String,
}

/// Workspace context snapshot inside a [`HandoffCapsule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSnapshot {
    pub scope: WorkspaceScope,
    pub git_branch: Option<String>,
    pub git_head: Option<String>,
    pub dirty_files: Vec<String>,
}

/// Pure-data identity header inside a [`HandoffCapsule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapsuleIdentityHeader {
    pub bot_id: BotId,
    pub soul_rev: SoulRev,
    pub soul_markdown: String,
    pub memory_snippets: Vec<String>,
}

/// Verification failure distinguishing `Missing`, `Corrupted`, and `UnsupportedSchemaVersion` (`P09`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapsuleVerifyError {
    Missing,
    UnsupportedSchemaVersion {
        found: u32,
        supported: u32,
    },
    Corrupted {
        expected: ContentDigest,
        actual: ContentDigest,
    },
    SensitiveContentLeak,
}

impl fmt::Display for CapsuleVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("handoff capsule is missing"),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "unsupported capsule schema version {found} (supported {supported})"
            ),
            Self::Corrupted { expected, actual } => {
                write!(f, "corrupted capsule digest: expected {expected}, actual {actual}")
            }
            Self::SensitiveContentLeak => {
                f.write_str("handoff capsule contains redacted secret or private reasoning material")
            }
        }
    }
}

impl std::error::Error for CapsuleVerifyError {}

/// Budget rejection proving the user's goal is NEVER silently truncated (`F07`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapsuleBudgetError {
    pub required_tokens: u32,
    pub available_budget: u32,
    pub goal_truncated: bool,
}

/// Parameter bundle for [`HandoffCapsule::build`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffCapsuleInput {
    pub capsule_id: CapsuleId,
    pub session_id: SessionId,
    pub group_id: Option<GroupId>,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub source_epoch: ExecutionEpoch,
    pub high_watermark: Seq,
    pub policy_revision: Revision,
    pub goal: String,
    pub constraints: Vec<String>,
    pub reply_slot: String,
    pub workspace_snapshot: WorkspaceSnapshot,
    pub decisions: Vec<String>,
    pub completed_tool_receipts: Vec<CapsuleToolReceipt>,
    pub pending_effects: Vec<CapsulePendingEffect>,
    pub timeline_digest: String,
    pub identity_header: CapsuleIdentityHeader,
    pub payload_bytes: Vec<u8>,
}

/// Pure-data cross-engine `HandoffCapsule`.
///
/// Security invariant (`A07`): contains ZERO `Authorized` permits, ZERO `SecretHandle`/`CredentialRef`,
/// and ZERO private reasoning or secret bytes across all fields including `payload_bytes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffCapsule {
    pub manifest: CapsuleManifest,
    pub goal: String,
    pub constraints: Vec<String>,
    pub reply_slot: String,
    pub workspace_snapshot: WorkspaceSnapshot,
    pub decisions: Vec<String>,
    pub completed_tool_receipts: Vec<CapsuleToolReceipt>,
    pub pending_effects: Vec<CapsulePendingEffect>,
    pub timeline_digest: String,
    pub identity_header: CapsuleIdentityHeader,
    pub superseded_partial_policy: SupersededPartialPolicy,
    /// Optional structured attachment payload (e.g. 80 KiB regression payload for `P09`).
    pub payload_bytes: Vec<u8>,
}

impl HandoffCapsule {
    /// Constructs a sealed [`HandoffCapsule`] with a verified SHA-256 content digest.
    #[must_use]
    pub fn build(input: HandoffCapsuleInput) -> Self {
        let mut capsule = Self {
            manifest: CapsuleManifest {
                schema_version: CAPSULE_SCHEMA_VERSION,
                capsule_id: input.capsule_id,
                session_id: input.session_id,
                group_id: input.group_id,
                bot_id: input.bot_id,
                turn_id: input.turn_id,
                source_epoch: input.source_epoch,
                high_watermark: input.high_watermark,
                policy_revision: input.policy_revision,
                content_digest: ContentDigest::from_bytes([0u8; 32]),
            },
            goal: input.goal,
            constraints: input.constraints,
            reply_slot: input.reply_slot,
            workspace_snapshot: input.workspace_snapshot,
            decisions: input.decisions,
            completed_tool_receipts: input.completed_tool_receipts,
            pending_effects: input.pending_effects,
            timeline_digest: input.timeline_digest,
            identity_header: input.identity_header,
            superseded_partial_policy: SupersededPartialPolicy::FoldedDiagnosticOnly,
            payload_bytes: input.payload_bytes,
        };
        capsule.manifest.content_digest = capsule.compute_content_digest();
        capsule
    }

    /// Computes a canonical length-prefixed SHA-256 digest over ALL capsule fields
    /// including every [`WorkspaceSnapshot`] field (`scope`, `display_name`, `git_branch`,
    /// `git_head`, `dirty_files`), receipts, pending effects, and `payload_bytes`.
    #[must_use]
    pub fn compute_content_digest(&self) -> ContentDigest {
        let mut h = Sha256::new();
        h.update(b"hex-handoff-capsule-v1\0");
        h.update(&self.manifest.schema_version.to_be_bytes());
        h.update(self.manifest.capsule_id.as_uuid().as_bytes());
        h.update(self.manifest.session_id.as_uuid().as_bytes());
        if let Some(gid) = self.manifest.group_id {
            h.update(&[1]);
            h.update(gid.as_uuid().as_bytes());
        } else {
            h.update(&[0]);
        }
        h.update(self.manifest.bot_id.as_uuid().as_bytes());
        h.update(self.manifest.turn_id.as_uuid().as_bytes());
        h.update(&self.manifest.source_epoch.get().to_be_bytes());
        h.update(&self.manifest.high_watermark.get().to_be_bytes());
        h.update(&self.manifest.policy_revision.get().to_be_bytes());

        h.update_len_prefixed(self.goal.as_bytes());
        h.update(&(self.constraints.len() as u64).to_be_bytes());
        for c in &self.constraints {
            h.update_len_prefixed(c.as_bytes());
        }
        h.update_len_prefixed(self.reply_slot.as_bytes());

        // Hash ALL WorkspaceSnapshot fields (P0-3).
        match &self.workspace_snapshot.scope {
            WorkspaceScope::Unbound => {
                h.update(&[0]);
            }
            WorkspaceScope::GitRepo {
                scope_id,
                display_name,
            } => {
                h.update(&[1]);
                h.update(scope_id.digest().as_bytes());
                h.update_len_prefixed(display_name.as_bytes());
            }
            WorkspaceScope::Directory {
                scope_id,
                display_name,
            } => {
                h.update(&[2]);
                h.update(scope_id.digest().as_bytes());
                h.update_len_prefixed(display_name.as_bytes());
            }
        }
        if let Some(branch) = &self.workspace_snapshot.git_branch {
            h.update(&[1]);
            h.update_len_prefixed(branch.as_bytes());
        } else {
            h.update(&[0]);
        }
        if let Some(head) = &self.workspace_snapshot.git_head {
            h.update(&[1]);
            h.update_len_prefixed(head.as_bytes());
        } else {
            h.update(&[0]);
        }
        h.update(&(self.workspace_snapshot.dirty_files.len() as u64).to_be_bytes());
        for file in &self.workspace_snapshot.dirty_files {
            h.update_len_prefixed(file.as_bytes());
        }

        h.update(&(self.decisions.len() as u64).to_be_bytes());
        for d in &self.decisions {
            h.update_len_prefixed(d.as_bytes());
        }
        h.update(&(self.completed_tool_receipts.len() as u64).to_be_bytes());
        for r in &self.completed_tool_receipts {
            h.update_len_prefixed(r.action_slot.as_bytes());
            h.update_len_prefixed(r.tool_name.as_bytes());
            h.update_len_prefixed(r.summary.as_bytes());
            h.update(r.result_digest.as_bytes());
        }
        h.update(&(self.pending_effects.len() as u64).to_be_bytes());
        for p in &self.pending_effects {
            h.update_len_prefixed(p.action_slot.as_bytes());
            h.update_len_prefixed(p.tool_name.as_bytes());
            h.update_len_prefixed(p.status_label.as_bytes());
        }
        h.update_len_prefixed(self.timeline_digest.as_bytes());
        h.update(self.identity_header.bot_id.as_uuid().as_bytes());
        h.update(&self.identity_header.soul_rev.get().to_be_bytes());
        h.update_len_prefixed(self.identity_header.soul_markdown.as_bytes());
        h.update(&(self.identity_header.memory_snippets.len() as u64).to_be_bytes());
        for m in &self.identity_header.memory_snippets {
            h.update_len_prefixed(m.as_bytes());
        }
        let policy_tag = match self.superseded_partial_policy {
            SupersededPartialPolicy::FoldedDiagnosticOnly => 1u8,
        };
        h.update(&[policy_tag]);
        h.update_len_prefixed(&self.payload_bytes);
        h.finalize()
    }

    /// Checks whether required goal/fact tokens fit in the target backend's input budget (`F07`).
    /// Never truncates the goal; returns `Err` with `goal_truncated = false` if over budget.
    pub fn check_budget(
        &self,
        required_tokens: u32,
        next_input_budget: u32,
    ) -> Result<(), CapsuleBudgetError> {
        if required_tokens > next_input_budget {
            Err(CapsuleBudgetError {
                required_tokens,
                available_budget: next_input_budget,
                goal_truncated: false,
            })
        } else {
            Ok(())
        }
    }

    /// Verifies that no secrets or registered canaries leaked into ANY capsule text field
    /// OR `payload_bytes` (`A07`, P0-3).
    pub fn check_no_secrets(&self, redactor: &SecretRedactor) -> Result<(), CapsuleVerifyError> {
        let mut fields: Vec<&str> = vec![
            &self.goal,
            &self.reply_slot,
            &self.timeline_digest,
            &self.identity_header.soul_markdown,
        ];
        match &self.workspace_snapshot.scope {
            WorkspaceScope::Unbound => {}
            WorkspaceScope::GitRepo { display_name, .. }
            | WorkspaceScope::Directory { display_name, .. } => {
                fields.push(display_name);
            }
        }
        if let Some(branch) = &self.workspace_snapshot.git_branch {
            fields.push(branch);
        }
        if let Some(head) = &self.workspace_snapshot.git_head {
            fields.push(head);
        }
        for file in &self.workspace_snapshot.dirty_files {
            fields.push(file);
        }
        for c in &self.constraints {
            fields.push(c);
        }
        for d in &self.decisions {
            fields.push(d);
        }
        for r in &self.completed_tool_receipts {
            fields.push(&r.action_slot);
            fields.push(&r.tool_name);
            fields.push(&r.summary);
        }
        for p in &self.pending_effects {
            fields.push(&p.action_slot);
            fields.push(&p.tool_name);
            fields.push(&p.status_label);
        }
        for m in &self.identity_header.memory_snippets {
            fields.push(m);
        }
        for text in fields {
            if redactor.inspect(text).is_err() {
                return Err(CapsuleVerifyError::SensitiveContentLeak);
            }
        }
        if !self.payload_bytes.is_empty() && redactor.inspect_bytes(&self.payload_bytes).is_err() {
            return Err(CapsuleVerifyError::SensitiveContentLeak);
        }
        Ok(())
    }

    /// Builds a deterministic, fail-closed sanitized [`HandoffCapsule`] for cross-engine switchover.
    ///
    /// Enforces:
    /// 1. Non-empty goal (`EmptyGoal`);
    /// 2. Zero unverified CoT or vendor reasoning signatures across every field and `payload_bytes`
    ///    (`UnverifiedReasoningRejected`);
    /// 3. Zero secrets or synthetic canaries across every field and `payload_bytes` via
    ///    [`SecretRedactor`] (`SecretDetected`);
    /// 4. Optional input token budget check without silently truncating the goal (`BudgetExceeded`);
    /// 5. Sealed SHA-256 manifest guaranteed to satisfy [`verify_capsule`].
    pub fn build_sanitized_cross_engine(
        req: StructuredHandoffRequest,
        redactor: &SecretRedactor,
    ) -> Result<Self, HandoffSanitizeError> {
        if req.summary.goal.trim().is_empty() {
            return Err(HandoffSanitizeError::EmptyGoal);
        }
        if req.contains_unverified_reasoning {
            return Err(HandoffSanitizeError::UnverifiedReasoningRejected);
        }

        let mut text_fields: Vec<&str> = vec![
            &req.summary.goal,
            &req.reply_slot,
            &req.timeline_digest,
            &req.identity_header.soul_markdown,
        ];
        for item in &req.summary.change_summary {
            text_fields.push(item);
        }
        for item in &req.summary.open_questions {
            text_fields.push(item);
        }
        for item in &req.summary.constraints {
            text_fields.push(item);
        }
        match &req.workspace_snapshot.scope {
            WorkspaceScope::Unbound => {}
            WorkspaceScope::GitRepo { display_name, .. }
            | WorkspaceScope::Directory { display_name, .. } => {
                text_fields.push(display_name);
            }
        }
        if let Some(branch) = &req.workspace_snapshot.git_branch {
            text_fields.push(branch);
        }
        if let Some(head) = &req.workspace_snapshot.git_head {
            text_fields.push(head);
        }
        for file in &req.workspace_snapshot.dirty_files {
            text_fields.push(file);
        }
        for receipt in &req.completed_tool_receipts {
            text_fields.push(&receipt.action_slot);
            text_fields.push(&receipt.tool_name);
            text_fields.push(&receipt.summary);
        }
        for pending in &req.pending_effects {
            text_fields.push(&pending.action_slot);
            text_fields.push(&pending.tool_name);
            text_fields.push(&pending.status_label);
        }
        for snippet in &req.identity_header.memory_snippets {
            text_fields.push(snippet);
        }

        // Check unverified CoT / vendor thinking signatures across every field and payload.
        for text in &text_fields {
            if contains_unverified_reasoning_marker(text) {
                return Err(HandoffSanitizeError::UnverifiedReasoningRejected);
            }
        }
        if !req.payload_bytes.is_empty() {
            let lossy = String::from_utf8_lossy(&req.payload_bytes);
            if contains_unverified_reasoning_marker(&lossy) {
                return Err(HandoffSanitizeError::UnverifiedReasoningRejected);
            }
        }

        // Fail-closed secret & canary inspection across every field and payload.
        for text in &text_fields {
            if let Err(finding) = redactor.inspect(text) {
                return Err(HandoffSanitizeError::SecretDetected(finding));
            }
        }
        if !req.payload_bytes.is_empty()
            && let Err(finding) = redactor.inspect_bytes(&req.payload_bytes)
        {
            return Err(HandoffSanitizeError::SecretDetected(finding));
        }

        // Encode structured summary items deterministically into capsule decisions and re-scan
        // formatted strings so a canary spanning the `"change: "` / `"open_question: "` prefix
        // can NEVER slip past build and fail `verify_capsule`.
        let mut decisions = Vec::with_capacity(
            req.summary
                .change_summary
                .len()
                .saturating_add(req.summary.open_questions.len()),
        );
        for change in &req.summary.change_summary {
            decisions.push(format!("change: {change}"));
        }
        for question in &req.summary.open_questions {
            decisions.push(format!("open_question: {question}"));
        }
        for formatted in &decisions {
            if contains_unverified_reasoning_marker(formatted) {
                return Err(HandoffSanitizeError::UnverifiedReasoningRejected);
            }
            if let Err(finding) = redactor.inspect(formatted) {
                return Err(HandoffSanitizeError::SecretDetected(finding));
            }
        }

        if let Some(available) = req.max_budget_tokens {
            let mut total_bytes: u64 = 0;
            for text in &text_fields {
                total_bytes = total_bytes.saturating_add(text.len() as u64);
            }
            total_bytes = total_bytes.saturating_add(req.payload_bytes.len() as u64);
            let required_u64 = total_bytes.div_ceil(4);
            let required = u32::try_from(required_u64).unwrap_or(u32::MAX);
            if required > available {
                return Err(HandoffSanitizeError::BudgetExceeded {
                    required,
                    available,
                });
            }
        }

        let capsule = Self::build(HandoffCapsuleInput {
            capsule_id: req.capsule_id,
            session_id: req.session_id,
            group_id: req.group_id,
            bot_id: req.bot_id,
            turn_id: req.turn_id,
            source_epoch: req.source_epoch,
            high_watermark: req.high_watermark,
            policy_revision: req.policy_revision,
            goal: req.summary.goal,
            constraints: req.summary.constraints,
            reply_slot: req.reply_slot,
            workspace_snapshot: req.workspace_snapshot,
            decisions,
            completed_tool_receipts: req.completed_tool_receipts,
            pending_effects: req.pending_effects,
            timeline_digest: req.timeline_digest,
            identity_header: req.identity_header,
            payload_bytes: req.payload_bytes,
        });

        // Defense-in-depth post-build verification guaranteeing `verify_capsule` succeeds.
        if capsule.check_no_secrets(redactor).is_err() {
            return Err(HandoffSanitizeError::SecretDetected(
                SecretFinding::CanaryMarker,
            ));
        }

        Ok(capsule)
    }
}

/// Structured cross-engine handoff summary carried inside a sanitized [`HandoffCapsule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuredHandoffSummary {
    pub goal: String,
    pub change_summary: Vec<String>,
    pub open_questions: Vec<String>,
    pub constraints: Vec<String>,
}

/// Input bundle for [`HandoffCapsule::build_sanitized_cross_engine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructuredHandoffRequest {
    pub capsule_id: CapsuleId,
    pub session_id: SessionId,
    pub group_id: Option<GroupId>,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub source_epoch: ExecutionEpoch,
    pub high_watermark: Seq,
    pub policy_revision: Revision,
    pub reply_slot: String,
    pub workspace_snapshot: WorkspaceSnapshot,
    pub summary: StructuredHandoffSummary,
    pub completed_tool_receipts: Vec<CapsuleToolReceipt>,
    pub pending_effects: Vec<CapsulePendingEffect>,
    pub timeline_digest: String,
    pub identity_header: CapsuleIdentityHeader,
    pub payload_bytes: Vec<u8>,
    pub contains_unverified_reasoning: bool,
    pub max_budget_tokens: Option<u32>,
}

/// Fail-closed rejection errors for [`HandoffCapsule::build_sanitized_cross_engine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffSanitizeError {
    SecretDetected(SecretFinding),
    UnverifiedReasoningRejected,
    EmptyGoal,
    BudgetExceeded { required: u32, available: u32 },
}

impl fmt::Display for HandoffSanitizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretDetected(finding) => {
                write!(f, "handoff capsule rejected: secret detected ({finding:?})")
            }
            Self::UnverifiedReasoningRejected => f.write_str(
                "handoff capsule rejected: unverified reasoning or vendor thinking signature",
            ),
            Self::EmptyGoal => f.write_str("handoff capsule rejected: goal must not be empty"),
            Self::BudgetExceeded {
                required,
                available,
            } => write!(
                f,
                "handoff capsule rejected: required {required} tokens exceeds available {available}"
            ),
        }
    }
}

impl std::error::Error for HandoffSanitizeError {}

fn contains_unverified_reasoning_marker(text: &str) -> bool {
    const MARKERS: &[&str] = &[
        "thinking_signature",
        "thinking-signature",
        "thinkingsignature",
        "encrypted_reasoning",
        "encrypted-reasoning",
        "encryptedreasoning",
        "reasoning_signature",
        "reasoning-signature",
        "reasoningsignature",
        "redacted_thinking",
        "redacted-thinking",
        "redactedthinking",
    ];
    let lower = text.to_ascii_lowercase();
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }

    // Parse XML-like `<` or `</` + optional ASCII whitespace + (`thinking` | `thought`)
    // followed by a tag delimiter (`>`, `/`, or ASCII whitespace).
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'/' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
            }
            let tail = &lower[j..];
            let matched_len = if tail.starts_with("thinking") {
                Some("thinking".len())
            } else if tail.starts_with("thought") {
                Some("thought".len())
            } else {
                None
            };
            if let Some(tag_len) = matched_len
                && let Some(&delim) = bytes.get(j + tag_len)
                && (delim == b'>' || delim == b'/' || delim.is_ascii_whitespace())
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Verifies an optional [`HandoffCapsule`], cleanly distinguishing `Missing`,
/// `UnsupportedSchemaVersion`, `Corrupted`, and `SensitiveContentLeak` (`P09`).
pub fn verify_capsule(
    maybe_capsule: Option<&HandoffCapsule>,
    redactor: &SecretRedactor,
) -> Result<(), CapsuleVerifyError> {
    let Some(capsule) = maybe_capsule else {
        return Err(CapsuleVerifyError::Missing);
    };
    if capsule.manifest.schema_version != CAPSULE_SCHEMA_VERSION {
        return Err(CapsuleVerifyError::UnsupportedSchemaVersion {
            found: capsule.manifest.schema_version,
            supported: CAPSULE_SCHEMA_VERSION,
        });
    }
    let actual = capsule.compute_content_digest();
    if actual != capsule.manifest.content_digest {
        return Err(CapsuleVerifyError::Corrupted {
            expected: capsule.manifest.content_digest,
            actual,
        });
    }
    capsule.check_no_secrets(redactor)
}

/// Terminal outcome of a Turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnTerminalOutcome {
    Completed,
    Cancelled,
    Failed,
}

/// Active typestate handle for an in-progress Turn.
///
/// Consuming `finalize(self, ...)` produces a [`FinalizedTurn`] which has NO advance method,
/// preventing terminal Turns from being advanced at compile time (`INV-01`):
///
/// ```compile_fail,E0599
/// use hex_core::{ActiveTurn, DeterministicIdGen, ExecutionEpoch, TurnId, TurnTerminalOutcome};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 5);
/// let active = ActiveTurn::start(TurnId::generate(&mut id_gen), ExecutionEpoch::initial());
/// let finalized = active.finalize(TurnTerminalOutcome::Completed);
/// let _ = finalized.advance_epoch();
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTurn {
    turn_id: TurnId,
    epoch: ExecutionEpoch,
    seen_epochs: BTreeSet<ExecutionEpoch>,
}

impl ActiveTurn {
    #[must_use]
    pub fn start(turn_id: TurnId, initial_epoch: ExecutionEpoch) -> Self {
        let mut seen_epochs = BTreeSet::new();
        seen_epochs.insert(initial_epoch);
        Self {
            turn_id,
            epoch: initial_epoch,
            seen_epochs,
        }
    }

    #[must_use]
    pub const fn turn_id(&self) -> TurnId {
        self.turn_id
    }

    #[must_use]
    pub const fn epoch(&self) -> ExecutionEpoch {
        self.epoch
    }

    /// Advances the execution epoch while the Turn is active.
    pub fn advance_epoch(&mut self) -> Option<ExecutionEpoch> {
        let next = self.epoch.next()?;
        self.epoch = next;
        self.seen_epochs.insert(next);
        Some(next)
    }

    /// Seals this Turn permanently into [`FinalizedTurn`], consuming `self`.
    #[must_use]
    pub fn finalize(self, outcome: TurnTerminalOutcome) -> FinalizedTurn {
        FinalizedTurn {
            turn_id: self.turn_id,
            final_epoch: self.epoch,
            outcome,
        }
    }
}

/// Immutable terminal Turn handle; exposes only read-only inspection and cannot be advanced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalizedTurn {
    turn_id: TurnId,
    final_epoch: ExecutionEpoch,
    outcome: TurnTerminalOutcome,
}

impl FinalizedTurn {
    #[must_use]
    pub const fn turn_id(self) -> TurnId {
        self.turn_id
    }

    #[must_use]
    pub const fn final_epoch(self) -> ExecutionEpoch {
        self.final_epoch
    }

    #[must_use]
    pub const fn outcome(self) -> TurnTerminalOutcome {
        self.outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    fn sample_capsule_input(id_gen: &mut DeterministicIdGen, payload: Vec<u8>) -> HandoffCapsuleInput {
        HandoffCapsuleInput {
            capsule_id: CapsuleId::generate(id_gen),
            session_id: SessionId::generate(id_gen),
            group_id: None,
            bot_id: BotId::generate(id_gen),
            turn_id: TurnId::generate(id_gen),
            source_epoch: ExecutionEpoch::new(1),
            high_watermark: Seq::new(4),
            policy_revision: Revision::initial(),
            goal: "Fix build cleanly".to_owned(),
            constraints: vec!["no unsafe".to_owned()],
            reply_slot: "m1".to_owned(),
            workspace_snapshot: WorkspaceSnapshot {
                scope: WorkspaceScope::from_git_common_dir("/repos/hex/.git", "hex"),
                git_branch: Some("main".to_owned()),
                git_head: Some("abcdef123456".to_owned()),
                dirty_files: vec!["src/lib.rs".to_owned()],
            },
            decisions: Vec::new(),
            completed_tool_receipts: Vec::new(),
            pending_effects: Vec::new(),
            timeline_digest: "digest".to_owned(),
            identity_header: CapsuleIdentityHeader {
                bot_id: BotId::generate(id_gen),
                soul_rev: SoulRev::initial(),
                soul_markdown: "be concise".to_owned(),
                memory_snippets: Vec::new(),
            },
            payload_bytes: payload,
        }
    }

    #[test]
    fn capsule_hashes_workspace_snapshot_and_scans_payload_and_pending_effects() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 9);
        let mut redactor = SecretRedactor::new();
        redactor.register_canary("HEX-CAPSULE-CANARY");
        assert_eq!(verify_capsule(None, &redactor), Err(CapsuleVerifyError::Missing));

        let mut capsule = HandoffCapsule::build(sample_capsule_input(&mut id_gen, vec![0xAB; 80 * 1024]));
        assert!(verify_capsule(Some(&capsule), &redactor).is_ok());

        // Mutating git_branch MUST fail verify_capsule with Corrupted (P0-3)
        let mut bad_branch = capsule.clone();
        bad_branch.workspace_snapshot.git_branch = Some("evil-branch".to_owned());
        assert!(matches!(
            verify_capsule(Some(&bad_branch), &redactor),
            Err(CapsuleVerifyError::Corrupted { .. })
        ));

        // Mutating dirty_files MUST fail verify_capsule with Corrupted (P0-3)
        let mut bad_dirty = capsule.clone();
        bad_dirty.workspace_snapshot.dirty_files.push("extra.rs".to_owned());
        assert!(matches!(
            verify_capsule(Some(&bad_dirty), &redactor),
            Err(CapsuleVerifyError::Corrupted { .. })
        ));

        // Hiding canary in payload_bytes MUST fail verify_capsule with SensitiveContentLeak (P0-3)
        let mut payload_leak_input = sample_capsule_input(&mut id_gen, b"\x00\xffHEX-CAPSULE-CANARY\x00".to_vec());
        let payload_leak = HandoffCapsule::build(payload_leak_input.clone());
        assert_eq!(
            verify_capsule(Some(&payload_leak), &redactor),
            Err(CapsuleVerifyError::SensitiveContentLeak)
        );

        // Hiding secret in pending_effects[].status_label MUST fail verify_capsule (P0-3)
        payload_leak_input.payload_bytes.clear();
        payload_leak_input.pending_effects.push(CapsulePendingEffect {
            action_slot: "s1".to_owned(),
            tool_name: "http".to_owned(),
            status_label: "failed with sk-ant-12345678".to_owned(),
        });
        let pending_leak = HandoffCapsule::build(payload_leak_input);
        assert_eq!(
            verify_capsule(Some(&pending_leak), &redactor),
            Err(CapsuleVerifyError::SensitiveContentLeak)
        );

        // Unsupported schema version
        capsule.manifest.schema_version = 99;
        assert_eq!(
            verify_capsule(Some(&capsule), &redactor),
            Err(CapsuleVerifyError::UnsupportedSchemaVersion {
                found: 99,
                supported: CAPSULE_SCHEMA_VERSION
            })
        );
    }

    #[test]
    fn commit_entry_clears_matching_active_draft() -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 12);
        let bot = BotId::generate(&mut id_gen);
        let turn = TurnId::generate(&mut id_gen);
        let mut session = CanonicalSession::new(
            SessionId::generate(&mut id_gen),
            SessionTarget::DirectBot(bot),
            WorkspaceScope::Unbound,
        );
        session.append_draft_delta(bot, turn, ExecutionEpoch::new(1), "m1", "draft");
        assert_eq!(session.active_draft_count(), 1);
        let _ = session.commit_entry(
            Some(turn),
            Some("m1".to_owned()),
            EntryAuthor::Bot(bot),
            "final",
            TimestampMs::new(10),
        )?;
        assert_eq!(session.active_draft_count(), 0);
        Ok(())
    }
}
