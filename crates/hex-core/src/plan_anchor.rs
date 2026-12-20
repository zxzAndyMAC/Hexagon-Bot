//! Host projection of a reviewed plan. The host verifies approval and evidence
//! provenance and persists changes by revision compare-and-swap.

use std::collections::BTreeSet;

use crate::{Revision, privacy_shield::is_zero_width_or_bidi};

pub const MAX_PLAN_ANCHOR_BYTES: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PlanVersion<'a> {
    pub scope_id: &'a str,
    pub session_id: &'a str,
    pub plan_id: &'a str,
    pub revision: Revision,
}

#[derive(Clone, Copy)]
pub struct PlanStep<'a> {
    pub step_id: &'a str,
    pub summary: &'a str,
    pub completed: bool,
    pub evidence: Option<&'a str>,
}

pub struct PlanCard<'a> {
    pub version: PlanVersion<'a>,
    pub approved: bool,
    pub title: &'a str,
    pub steps: Vec<PlanStep<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    Unapproved,
    Stale,
    Invalid,
    InvalidEvidence,
    InsufficientBudget,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlanAnchor<'a> {
    version: PlanVersion<'a>,
    text: String,
}

impl<'a> PlanAnchor<'a> {
    pub fn version(&self) -> PlanVersion<'a> {
        self.version
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

fn valid(s: &str) -> bool {
    !s.trim().is_empty()
        && s.chars()
            .all(|c| !c.is_control() && !is_zero_width_or_bidi(c))
}

fn valid_evidence(text: &str) -> bool {
    text.len() <= 1024 && valid(text) && crate::SecretRedactor::new().inspect(text).is_ok()
}

impl<'a> PlanCard<'a> {
    fn check(&self, current: PlanVersion<'_>) -> Result<(), PlanError> {
        if !self.approved {
            return Err(PlanError::Unapproved);
        }
        if self.version != current {
            return Err(PlanError::Stale);
        }
        if current.revision.get() == 0
            || ![current.scope_id, current.session_id, current.plan_id]
                .into_iter()
                .all(valid)
            || current.plan_id.len() > 128
            || !valid(self.title)
            || self.steps.is_empty()
        {
            return Err(PlanError::Invalid);
        }
        let mut seen = BTreeSet::new();
        for step in &self.steps {
            if !valid(step.step_id)
                || step.step_id.len() > 128
                || !seen.insert(step.step_id)
                || !valid(step.summary)
            {
                return Err(PlanError::Invalid);
            }
            if step.evidence.map_or(step.completed, |e| !valid_evidence(e)) {
                return Err(PlanError::InvalidEvidence);
            }
        }
        Ok(())
    }

    /// Returns true only for a new transition. No field changes on failure.
    pub fn update_step(
        &mut self,
        expected: PlanVersion<'_>,
        step_id: &str,
        completed: bool,
        evidence: &'a str,
    ) -> Result<bool, PlanError> {
        self.check(expected)?;
        if !valid_evidence(evidence) {
            return Err(PlanError::InvalidEvidence);
        }
        let Some(step) = self.steps.iter_mut().find(|s| s.step_id == step_id) else {
            return Err(PlanError::Invalid);
        };
        if step.completed == completed {
            return Ok(false);
        }
        self.version.revision = expected.revision.next().ok_or(PlanError::Stale)?;
        step.completed = completed;
        step.evidence = Some(evidence);
        Ok(true)
    }

    /// Render independently of the remaining budget so a smaller window cannot rewrite L1.
    pub fn anchor(
        &self,
        version: PlanVersion<'_>,
        budget: usize,
    ) -> Result<PlanAnchor<'a>, PlanError> {
        self.check(version)?;
        let version = self.version;
        let done = self.steps.iter().filter(|s| s.completed).count();
        let id = version.plan_id;
        let revision = version.revision.get();
        let total = self.steps.len();
        let mut text = format!("[approved plan {id} v{revision} {done}/{total}]\nGoal: ");
        let mut append = |value: &str| {
            let room = MAX_PLAN_ANCHOR_BYTES - text.len();
            text.push_str(&value[..value.floor_char_boundary(room)]);
            value.len() < room
        };
        if append(self.title.trim()) {
            for step in &self.steps {
                let mark = if step.completed { 'x' } else { ' ' };
                let label = format!("\n[{mark}] {} ", step.step_id);
                if !append(&label) || !append(step.summary.trim()) {
                    break;
                }
            }
        }
        if text.len() > budget {
            return Err(PlanError::InsufficientBudget);
        }
        Ok(PlanAnchor { version, text })
    }
}
