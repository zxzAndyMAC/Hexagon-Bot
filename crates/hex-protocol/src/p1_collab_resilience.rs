//! ADE-CORE-P1B/P1C collaboration & resilience contracts:
//! - P1-5: In-turn multi-question `AskWizardView` (`ask_question`) & child `QuestionBubbleView`
//! - P1-6A: Honest per-backend [`BackendExecutionReadiness`]

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{
    BotId, GroupTaskId, NeedsYouEntryId, SafeU64, SessionId, TurnId, UuidV7, WorkspaceScopeId,
};

/// Maximum questions permitted in a single in-turn [`AskWizardView`] (`1..=4`).
pub const MAX_ASK_WIZARD_QUESTIONS: usize = 4;

/// Minimum options required per [`AskWizardQuestion`] (`2..=4`).
pub const MIN_ASK_WIZARD_OPTIONS: usize = 2;

/// Maximum options permitted per [`AskWizardQuestion`] (`2..=4`).
pub const MAX_ASK_WIZARD_OPTIONS: usize = 4;

/// Maximum UTF-8 byte length permitted for wizard prompt / custom answer text (`2 KiB`).
pub const MAX_ASK_WIZARD_TEXT_BYTES: usize = 2_048;

/// Maximum UTF-8 byte length permitted for a [`AskWizardQuestion::header`] (`160` B).
pub const MAX_ASK_WIZARD_HEADER_BYTES: usize = 160;

/// Maximum UTF-8 byte length permitted for [`QuestionBubbleView`] question / answer text (`2 KiB`).
pub const MAX_QUESTION_BUBBLE_TEXT_BYTES: usize = 2_048;

/// Maximum relative file evidence references attached to a wizard question or bubble (`8`).
pub const MAX_WIZARD_CONTEXT_REFS: usize = 8;

/// Relative workspace file reference providing grounded context for a question or bubble answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct WizardContextRef {
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Selectable answer option inside an [`AskWizardQuestion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AskWizardOption {
    pub option_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub recommended: bool,
}

/// Single structured question inside an in-turn [`AskWizardView`] (2-4 options).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AskWizardQuestion {
    pub question_id: String,
    pub header: String,
    pub prompt: String,
    pub options: Vec<AskWizardOption>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub allow_custom_text: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_refs: Vec<WizardContextRef>,
}

/// Five-state lifecycle of an in-turn [`AskWizardView`] (`ask_wizards` table).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AskWizardState {
    #[default]
    Pending,
    Drafted,
    Submitted,
    ExpiredToNeedsYou,
    Cancelled,
}

impl AskWizardState {
    /// Returns `true` when the wizard is in a terminal state (`Submitted`, `ExpiredToNeedsYou`, or `Cancelled`).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Submitted | Self::ExpiredToNeedsYou | Self::Cancelled
        )
    }
}

/// Per-question persisted draft or final submitted answer keyed by `(wizard_id, question_id)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AskWizardDraftAnswer {
    pub question_id: String,
    #[serde(default)]
    pub selected_option_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_text: Option<String>,
}

/// Authoritative snapshot of an in-turn multi-question wizard (`ask_wizards` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AskWizardView {
    pub wizard_id: UuidV7,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<BotId>,
    #[serde(default)]
    pub state: AskWizardState,
    pub questions: Vec<AskWizardQuestion>,
    #[serde(default)]
    pub draft_answers: Vec<AskWizardDraftAnswer>,
    pub created_at_ms: SafeU64,
    pub expires_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_you_item_id: Option<NeedsYouEntryId>,
}

/// Routing tier for a child-task [`QuestionBubbleView`].
///
/// - `FactualClarification`: parent agent may inspect the repo and reply with file evidence.
/// - `ProductOrRiskDecision`: MUST escalate directly to the human owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum QuestionBubbleKind {
    FactualClarification,
    ProductOrRiskDecision,
}

/// Lifecycle state of a child-task [`QuestionBubbleView`] (`question_bubbles` table).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum QuestionBubbleState {
    #[default]
    Pending,
    AnsweredByParent,
    AnsweredByHuman,
    Dismissed,
    Superseded,
}

impl QuestionBubbleState {
    /// Returns `true` when the bubble is no longer awaiting an answer.
    #[must_use]
    pub const fn is_resolved(self) -> bool {
        !matches!(self, Self::Pending)
    }
}

/// Persisted child-task question bubble keyed idempotently by `(parent_session_id, child_task_id, bubble_epoch)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuestionBubbleView {
    pub bubble_id: UuidV7,
    pub parent_session_id: SessionId,
    pub child_task_id: GroupTaskId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub bubble_epoch: SafeU64,
    pub kind: QuestionBubbleKind,
    #[serde(default)]
    pub state: QuestionBubbleState,
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_refs: Vec<WizardContextRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_text: Option<String>,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
}

/// Honest local execution readiness projected onto [`crate::backend_telemetry::AgentBackendStatus`] (P1-6A).
///
/// Orthogonal to D09 3-axis UI state and [`crate::backend_telemetry::BackendDispatchReadiness`]:
/// prevents unverified or upstream-blocked engines (e.g. Devin shared daemon) from falsely showing `Ready`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendExecutionReadiness {
    Ready,
    AuthRequired { login_hint: String },
    InstallRequired,
    Experimental { caveat: String },
    UnsupportedUpstream { reason: String },
}
