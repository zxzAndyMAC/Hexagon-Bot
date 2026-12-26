#![forbid(unsafe_code)]
//! In-memory transitions only. Persist the state and drafts together before
//! notifying waiters; an expired wizard belongs to the durable NeedsYou flow.

use crate::{PrivacyShield, SecretRedactor, SessionId, WorkspaceScopeId};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub struct QuestionOption {
    pub option_id: String,
    pub label: String,
    pub recommended: bool,
}

#[derive(Clone)]
pub struct Question {
    pub question_id: String,
    pub prompt: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
    pub allow_custom_text: bool,
    pub context_refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftAnswer {
    pub selected: Vec<String>,
    /// None preserves prior text on a selection change. Some("") clears it.
    pub custom_text: Option<String>,
    pub use_custom: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardState {
    Pending,
    Drafted,
    Submitted,
    ExpiredToNeedsYou,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardError {
    InvalidQuestion,
    InvalidAnswer,
    InvalidDeadline,
    WrongOwner,
    Closed,
    Incomplete,
}

pub struct AskWizard {
    wizard_id: String,
    questions: Vec<Question>,
    drafts: BTreeMap<String, DraftAnswer>,
    state: WizardState,
    expires_at_ms: u64,
}

fn clean(text: &str) -> bool {
    !text.trim().is_empty() && SecretRedactor::new().inspect(text).is_ok()
}

impl AskWizard {
    pub fn new(
        wizard_id: &str,
        questions: Vec<Question>,
        now_ms: u64,
        timeout_ms: Option<u64>,
    ) -> Result<Self, WizardError> {
        let mut ids = BTreeSet::new();
        if wizard_id.trim().is_empty() || !(1..=4).contains(&questions.len()) {
            return Err(WizardError::InvalidQuestion);
        }
        for q in &questions {
            let mut options = BTreeSet::new();
            if !clean(&q.question_id)
                || !ids.insert(&q.question_id)
                || !clean(&q.prompt)
                || !(2..=4).contains(&q.options.len())
                || q.options.iter().any(|o| {
                    !clean(&o.option_id) || !options.insert(&o.option_id) || !clean(&o.label)
                })
                || q.context_refs.iter().any(|r| !clean(r))
            {
                return Err(WizardError::InvalidQuestion);
            }
        }
        let expires_at_ms = now_ms
            .checked_add(timeout_ms.unwrap_or(300_000))
            .filter(|end| *end > now_ms)
            .ok_or(WizardError::InvalidDeadline)?;
        Ok(Self {
            wizard_id: wizard_id.into(),
            questions,
            drafts: BTreeMap::new(),
            state: WizardState::Pending,
            expires_at_ms,
        })
    }

    pub fn state(&self) -> WizardState {
        self.state
    }
    pub fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }
    pub fn draft(&self, id: &str) -> Option<&DraftAnswer> {
        self.drafts.get(id)
    }
    pub fn drafts(&self) -> &BTreeMap<String, DraftAnswer> {
        &self.drafts
    }

    fn active(&self) -> bool {
        matches!(self.state, WizardState::Pending | WizardState::Drafted)
    }

    pub fn expire(&mut self, now_ms: u64) -> bool {
        if self.active() && now_ms >= self.expires_at_ms {
            self.state = WizardState::ExpiredToNeedsYou;
            return true;
        }
        false
    }

    pub fn cancel(&mut self) -> bool {
        if !self.active() {
            return false;
        }
        self.state = WizardState::Cancelled;
        true
    }

    fn check(&mut self, id: &str, now_ms: u64) -> Result<(), WizardError> {
        if self.wizard_id != id {
            return Err(WizardError::WrongOwner);
        }
        if self.expire(now_ms) || !self.active() {
            return Err(WizardError::Closed);
        }
        Ok(())
    }

    pub fn save(
        &mut self,
        wizard_id: &str,
        question_id: &str,
        mut draft: DraftAnswer,
        now_ms: u64,
    ) -> Result<(), WizardError> {
        self.check(wizard_id, now_ms)?;
        let q = self
            .questions
            .iter()
            .find(|q| q.question_id == question_id)
            .ok_or(WizardError::WrongOwner)?;
        if draft.custom_text.is_none() {
            draft.custom_text = self.draft(question_id).and_then(|d| d.custom_text.clone());
        }
        let mut chosen = BTreeSet::new();
        if (!q.allow_custom_text && (draft.use_custom || draft.custom_text.is_some()))
            || draft
                .custom_text
                .as_deref()
                .is_some_and(|t| SecretRedactor::new().inspect(t).is_err())
            || draft.selected.len() > q.options.len()
            || (!q.multi_select && draft.selected.len() + usize::from(draft.use_custom) > 1)
            || draft
                .selected
                .iter()
                .any(|id| !chosen.insert(id) || !q.options.iter().any(|o| &o.option_id == id))
        {
            return Err(WizardError::InvalidAnswer);
        }
        self.drafts.insert(question_id.into(), draft);
        self.state = WizardState::Drafted;
        Ok(())
    }

    pub fn submit(&mut self, wizard_id: &str, now_ms: u64) -> Result<(), WizardError> {
        self.check(wizard_id, now_ms)?;
        if self.drafts.len() != self.questions.len()
            || self.drafts.values().any(|d| {
                if d.use_custom {
                    !d.custom_text.as_deref().is_some_and(clean)
                } else {
                    d.selected.is_empty()
                }
            })
        {
            return Err(WizardError::Incomplete);
        }
        self.state = WizardState::Submitted;
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct BubbleKey {
    pub parent_session_id: SessionId,
    pub child_task_id: String,
    pub bubble_epoch: u64,
    pub workspace_scope_id: WorkspaceScopeId,
    pub generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuestionBubbleKind {
    FactualClarification,
    ProductOrRiskDecision,
}
#[derive(Clone, Copy)]
pub enum BubbleActor<'a> {
    Human,
    ParentAgent { evidence_path: &'a str },
}
#[derive(Clone, Copy)]
pub enum Withdrawal {
    ChildCancelled,
    ChildCompleted,
    DirectAnswer,
}

pub struct QuestionBubble {
    key: BubbleKey,
    kind: QuestionBubbleKind,
    pending: bool,
}

impl QuestionBubble {
    pub fn new(key: BubbleKey, kind: QuestionBubbleKind) -> Self {
        Self {
            key,
            kind,
            pending: true,
        }
    }

    /// None retires an exhausted epoch permanently instead of recycling a key.
    pub fn epoch(&self) -> Option<u64> {
        self.key.bubble_epoch.checked_add(u64::from(!self.pending))
    }

    pub fn withdraw(&mut self, key: &BubbleKey, _cause: Withdrawal) -> bool {
        if !self.pending || key != &self.key {
            return false;
        }
        self.pending = false;
        true
    }

    /// Supply the authenticated caller and current workspace binding. The host
    /// verifies that a cited file was actually read in that binding.
    pub fn answer(
        &mut self,
        key: &BubbleKey,
        caller_session: SessionId,
        actor: BubbleActor<'_>,
    ) -> bool {
        if key.parent_session_id != caller_session || key.child_task_id.trim().is_empty() {
            return false;
        }
        if let BubbleActor::ParentAgent { evidence_path } = actor
            && (self.kind != QuestionBubbleKind::FactualClarification
                || evidence_path.trim().is_empty()
                || PrivacyShield::absent()
                    .evaluate(evidence_path, false)
                    .is_blocked())
        {
            return false;
        }
        self.withdraw(key, Withdrawal::DirectAnswer)
    }
}
