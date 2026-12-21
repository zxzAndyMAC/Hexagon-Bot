//! One hiring session. The host owns route and workspace authorization, study budgets,
//! reviewer eligibility, and atomic persistence of the transition and command receipt.

use std::collections::BTreeSet;

use crate::persona_gate::PersonaOverlaySpec;
use crate::{
    BotId, ContentDigest, GroupId, Revision, SecretRedactor, UuidV7, WorkspaceScopeId,
    check_optimistic_rev,
};

pub const MAX_INTERVIEW_TURNS: u8 = 24;
pub const MAX_HIRING_SWAPS: u8 = 8;
pub const MAX_NEGATIVE_TAGS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiringState {
    Drafting,
    PreStudying,
    Interviewing,
    PeerReviewing,
    Offered,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreStudyStatus {
    SkippedNoWorkspace,
    SkippedNotSelected,
    Completed,
    EmptyWorkspace,
    Truncated { scanned: u32, total_seen: u32 },
}

#[derive(Clone, PartialEq, Eq)]
pub struct PreStudyCapsule {
    pub scope_id: WorkspaceScopeId,
    /// Complete host-rendered brief, including evidence and project constraints.
    pub body: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Offer {
    pub command_id: UuidV7,
    pub base_rev: Revision,
    pub avatar: Option<ContentDigest>,
    pub display_name: Option<String>,
    pub persona: Option<PersonaOverlaySpec>,
    pub work_soul_override: Option<String>,
    pub target_group_id: Option<GroupId>,
    pub import_interview_summary: bool,
}

pub enum HiringEvent<'a> {
    Start {
        scope_id: Option<WorkspaceScopeId>,
        has_workspaces: bool,
    },
    FinishPreStudy {
        status: PreStudyStatus,
        capsule: PreStudyCapsule,
    },
    SendInterviewTurn,
    SwapCandidate {
        negative_tags: &'a [&'a str],
    },
    RequestPeerReview {
        reviewer_bot_ids: &'a [BotId],
    },
    FinishPeerReview,
    ExtendOffer(&'a Offer),
    RejectOrCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiringError {
    Conflict,
    ValidationFailed,
    QuotaExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiringEffect {
    Applied,
    Replay,
}

#[derive(Clone, PartialEq, Eq)]
pub struct HiringFsm {
    state: HiringState,
    revision: Revision,
    scope_id: Option<WorkspaceScopeId>,
    status: Option<PreStudyStatus>,
    capsule: Option<PreStudyCapsule>,
    turns: u8,
    swaps: u8,
    tags: BTreeSet<String>,
    offer: Option<Offer>,
}

impl Default for HiringFsm {
    fn default() -> Self {
        Self {
            state: HiringState::Drafting,
            revision: Revision::initial(),
            scope_id: None,
            status: None,
            capsule: None,
            turns: 0,
            swaps: 0,
            tags: BTreeSet::new(),
            offer: None,
        }
    }
}

impl HiringFsm {
    pub fn state(&self) -> HiringState {
        self.state
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn prestudy_status(&self) -> Option<PreStudyStatus> {
        self.status
    }

    pub fn capsule(&self) -> Option<&PreStudyCapsule> {
        self.capsule.as_ref()
    }

    pub fn interview_turns(&self) -> u8 {
        self.turns
    }

    pub fn swap_count(&self) -> u8 {
        self.swaps
    }

    pub fn negative_tags(&self) -> &BTreeSet<String> {
        &self.tags
    }

    pub fn accepted_offer(&self) -> Option<&Offer> {
        self.offer.as_ref()
    }

    /// Supply eligible incumbents from the host independently of the requested IDs.
    /// Only an Applied offer may create a Bot. Replay reuses the existing receipt.
    pub fn apply(
        &mut self,
        event: HiringEvent<'_>,
        eligible: &[BotId],
    ) -> Result<HiringEffect, HiringError> {
        use HiringError::*;
        use HiringEvent::*;
        use HiringState::*;
        use PreStudyStatus::*;

        if let Some(accepted) = &self.offer {
            return match event {
                ExtendOffer(request) if request == accepted => Ok(HiringEffect::Replay),
                _ => Err(Conflict),
            };
        }
        let base = match &event {
            ExtendOffer(request) => request.base_rev,
            _ => self.revision,
        };
        let next = check_optimistic_rev(self.revision.get(), base.get()).map_err(|_| Conflict)?;
        match (self.state, event) {
            (Offered | Rejected, _) => return Err(Conflict),
            (_, RejectOrCancel) => {
                *self = Self {
                    state: Rejected,
                    ..Self::default()
                };
            }
            (
                Drafting,
                Start {
                    scope_id,
                    has_workspaces,
                },
            ) => {
                if let Some(scope) = scope_id {
                    if !has_workspaces {
                        return Err(ValidationFailed);
                    }
                    self.scope_id = Some(scope);
                    self.state = PreStudying;
                } else {
                    self.status = Some(if has_workspaces {
                        SkippedNotSelected
                    } else {
                        SkippedNoWorkspace
                    });
                    self.state = Interviewing;
                }
            }
            (PreStudying, FinishPreStudy { status, capsule }) => {
                let valid = match status {
                    Completed => !capsule.body.trim().is_empty(),
                    EmptyWorkspace => true,
                    Truncated {
                        scanned,
                        total_seen,
                    } => scanned <= 64 && scanned <= total_seen,
                    SkippedNoWorkspace | SkippedNotSelected => false,
                };
                if !valid
                    || self.scope_id != Some(capsule.scope_id)
                    || SecretRedactor::new().inspect(&capsule.body).is_err()
                {
                    return Err(ValidationFailed);
                }
                self.capsule = Some(capsule);
                self.status = Some(status);
                self.state = Interviewing;
            }
            (Interviewing, SendInterviewTurn) => {
                if self.turns >= MAX_INTERVIEW_TURNS {
                    return Err(QuotaExhausted);
                }
                self.turns += 1;
            }
            (Interviewing, SwapCandidate { negative_tags }) => {
                if self.swaps >= MAX_HIRING_SWAPS {
                    return Err(QuotaExhausted);
                }
                for tag in negative_tags {
                    if self.tags.len() == MAX_NEGATIVE_TAGS {
                        break;
                    }
                    let tag = tag.trim();
                    if !tag.is_empty()
                        && tag.len() <= 64
                        && SecretRedactor::new().inspect(tag).is_ok()
                    {
                        self.tags.insert(tag.to_owned());
                    }
                }
                self.swaps += 1;
                self.turns = 0;
            }
            (Interviewing, RequestPeerReview { reviewer_bot_ids }) => {
                if !(1..=3).contains(&reviewer_bot_ids.len()) {
                    return Err(ValidationFailed);
                }
                for (i, bot) in reviewer_bot_ids.iter().enumerate() {
                    if !eligible.contains(bot) || reviewer_bot_ids[..i].contains(bot) {
                        return Err(ValidationFailed);
                    }
                }
                self.state = PeerReviewing;
            }
            (PeerReviewing, FinishPeerReview) => self.state = Interviewing,
            (Interviewing | PeerReviewing, ExtendOffer(request)) => {
                let invalid = |text: &str| {
                    text.trim().is_empty() || SecretRedactor::new().inspect(text).is_err()
                };
                if request
                    .display_name
                    .as_deref()
                    .is_some_and(|name| name.len() > 64 || invalid(name))
                    || request.work_soul_override.as_deref().is_some_and(invalid)
                {
                    return Err(ValidationFailed);
                }
                self.offer = Some(request.clone());
                self.state = Offered;
            }
            _ => return Err(Conflict),
        }
        self.revision = Revision::new(next);
        Ok(HiringEffect::Applied)
    }
}

pub fn recover_after_restart(state: HiringState, has_prestudy_capsule: bool) -> HiringState {
    use HiringState::*;
    match state {
        PreStudying if !has_prestudy_capsule => Drafting,
        // Review is reachable only after interviewing, even for a workspace-free session.
        PreStudying | PeerReviewing => Interviewing,
        stable => stable,
    }
}
