//! Primitive 4: `Group`, `GroupPolicy`, `UserWave` pure router, and `AssemblyDraft`.
//!
//! Enforces Z0-SPEC, Z0-QA P06, and Z0-AGENT F10 / M01:
//! - ID-based `@BotId` routing only (NEVER matches display names, eliminating cross-group
//!   or same-name misrouting `P06`).
//! - Three routing modes: `SmartRoute`, `MentionOnly`, `LeadBot(BotId)`.
//! - Atomic `max_bot_hops` budget (default 3) forbidding consecutive self-triggers and
//!   returning control to user upon exhaustion (`F10`); engine switchover consumes 0 hops.
//! - Membership version (`MemberVersion`) incremented on every join/leave; stale writes
//!   from departed or pre-rejoin versions are rejected (`P06`).
//! - `AssemblyDraft` revision CAS + idempotent confirmation (`M01`).

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::id::{BackendId, BotId, GroupId, IdGen, MemberVersion, Revision, UuidV7};

/// Default inter-bot handoff hop budget per [`UserWave`].
pub const DEFAULT_MAX_BOT_HOPS: u8 = 3;

/// Routing policy for a [`Group`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutingMode {
    /// Explicit `@BotId` mentions first; else up to 2 selected candidates; else deterministic primary bot.
    SmartRoute,
    /// Only respond to explicitly mentioned active members (`NoMention` otherwise).
    MentionOnly,
    /// Route to designated lead bot if it is an active member.
    LeadBot(BotId),
}

/// Group routing and anti-loop policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupPolicy {
    pub routing_mode: RoutingMode,
    pub max_bot_hops: u8,
}

impl Default for GroupPolicy {
    fn default() -> Self {
        Self {
            routing_mode: RoutingMode::SmartRoute,
            max_bot_hops: DEFAULT_MAX_BOT_HOPS,
        }
    }
}

/// Errors from [`Group`] membership or write verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupError {
    StaleMemberVersion {
        expected: MemberVersion,
        claimed: MemberVersion,
    },
    NotActiveMember(BotId),
    VersionOverflow,
}

impl fmt::Display for GroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleMemberVersion { expected, claimed } => write!(
                f,
                "stale member version: expected {}, claimed {}",
                expected.get(),
                claimed.get()
            ),
            Self::NotActiveMember(bot) => write!(f, "bot {bot} is not an active member"),
            Self::VersionOverflow => f.write_str("member version overflow"),
        }
    }
}

impl std::error::Error for GroupError {}

/// Primitive 4: free-form multi-Bot collaboration container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub member_version: MemberVersion,
    members: Vec<BotId>,
    pub policy: GroupPolicy,
    pub default_primary_bot: Option<BotId>,
}

impl Group {
    #[must_use]
    pub fn new(
        id: GroupId,
        name: impl Into<String>,
        initial_members: Vec<BotId>,
        policy: GroupPolicy,
    ) -> Self {
        let mut seen = BTreeSet::new();
        let mut members = Vec::new();
        for m in initial_members {
            if seen.insert(m) {
                members.push(m);
            }
        }
        let default_primary_bot = members.first().copied();
        Self {
            id,
            name: name.into(),
            member_version: MemberVersion::initial(),
            members,
            policy,
            default_primary_bot,
        }
    }

    #[must_use]
    pub fn members(&self) -> &[BotId] {
        &self.members
    }

    #[must_use]
    pub fn is_member(&self, bot_id: BotId) -> bool {
        self.members.contains(&bot_id)
    }

    /// Adds a member (or re-adds after leave) and bumps `member_version`.
    pub fn add_member(&mut self, bot_id: BotId) -> Result<MemberVersion, GroupError> {
        if !self.members.contains(&bot_id) {
            self.members.push(bot_id);
        }
        if self.default_primary_bot.is_none() {
            self.default_primary_bot = Some(bot_id);
        }
        self.member_version = self
            .member_version
            .next()
            .ok_or(GroupError::VersionOverflow)?;
        Ok(self.member_version)
    }

    /// Removes a member and bumps `member_version` so in-flight stale turns are blocked.
    pub fn remove_member(&mut self, bot_id: BotId) -> Result<MemberVersion, GroupError> {
        self.members.retain(|&m| m != bot_id);
        if self.default_primary_bot == Some(bot_id) {
            self.default_primary_bot = self.members.first().copied();
        }
        self.member_version = self
            .member_version
            .next()
            .ok_or(GroupError::VersionOverflow)?;
        Ok(self.member_version)
    }

    /// Verifies that `bot_id` is currently an active member at the exact `member_version` (`P06`).
    pub fn verify_member_write(
        &self,
        bot_id: BotId,
        claimed_version: MemberVersion,
    ) -> Result<(), GroupError> {
        if claimed_version != self.member_version {
            return Err(GroupError::StaleMemberVersion {
                expected: self.member_version,
                claimed: claimed_version,
            });
        }
        if !self.is_member(bot_id) {
            return Err(GroupError::NotActiveMember(bot_id));
        }
        Ok(())
    }

    /// Validates an untrusted AI routing proposal against active membership and `member_version` (D35-4).
    ///
    /// Fail-closed cost model:
    /// - False negative (rejecting a stale or invalid AI suggestion and falling back to deterministic
    ///   primary routing): costs one user retry or manual `@mention`.
    /// - False positive (dispatching to a departed/unknown bot or letting `handoff_order` smuggle
    ///   an unselected bot): breaks membership isolation (`P06`) and triggers unrequested bot runs.
    pub fn validate_ai_route_decision(
        &self,
        decision: &AiRouteDecisionInput,
        max_active_bots: usize,
    ) -> Result<ValidatedAiRouteDecision, AiRouteValidationError> {
        if decision.member_version != self.member_version {
            return Err(AiRouteValidationError::MemberVersionMismatch {
                expected: self.member_version,
                claimed: decision.member_version,
            });
        }
        if max_active_bots == 0 {
            return Err(AiRouteValidationError::ZeroMaxActiveBots);
        }

        let mut seen_valid = BTreeSet::new();
        let mut valid_candidates = Vec::new();
        let mut seen_rejected = BTreeSet::new();
        let mut rejected_unknown_ids = Vec::new();

        for &id in &decision.selected_bot_ids {
            if self.is_member(id) {
                if seen_valid.insert(id) {
                    valid_candidates.push(id);
                }
            } else if seen_rejected.insert(id) {
                rejected_unknown_ids.push(id);
            }
        }

        if valid_candidates.is_empty() {
            return Err(AiRouteValidationError::NoValidCandidates);
        }

        let truncated_count = valid_candidates.len().saturating_sub(max_active_bots);
        valid_candidates.truncate(max_active_bots);

        let selected_set: BTreeSet<BotId> = valid_candidates.iter().copied().collect();
        let mut seen_handoff = BTreeSet::new();
        let mut handoff_order = Vec::new();
        for &id in &decision.handoff_order {
            if selected_set.contains(&id) {
                if seen_handoff.insert(id) {
                    handoff_order.push(id);
                }
            } else if !self.is_member(id) && seen_rejected.insert(id) {
                rejected_unknown_ids.push(id);
            }
        }

        Ok(ValidatedAiRouteDecision {
            member_version: self.member_version,
            selected_bot_ids: valid_candidates,
            rationale: decision.rationale.trim().to_owned(),
            handoff_order,
            truncated_count,
            rejected_unknown_ids,
        })
    }
}

/// Explicit reply target selector for multi-bot group messages (D35-4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReplyTarget {
    #[default]
    Smart,
    All,
    SingleBot(BotId),
}

/// Untrusted AI smart-routing proposal parsed from background utility model output (D35-4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiRouteDecisionInput {
    pub member_version: MemberVersion,
    pub selected_bot_ids: Vec<BotId>,
    pub rationale: String,
    pub handoff_order: Vec<BotId>,
}

/// Fail-closed validation errors returned by [`Group::validate_ai_route_decision`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiRouteValidationError {
    MemberVersionMismatch {
        expected: MemberVersion,
        claimed: MemberVersion,
    },
    ZeroMaxActiveBots,
    NoValidCandidates,
}

impl fmt::Display for AiRouteValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MemberVersionMismatch { expected, claimed } => write!(
                f,
                "AI route member version mismatch: expected {}, claimed {}",
                expected.get(),
                claimed.get()
            ),
            Self::ZeroMaxActiveBots => f.write_str("max_active_bots must be at least 1"),
            Self::NoValidCandidates => {
                f.write_str("AI route contained no active group member candidates")
            }
        }
    }
}

impl std::error::Error for AiRouteValidationError {}

/// Validated, active-member-whitelisted AI route decision (D35-4).
///
/// Fields are private so callers can only obtain instances via [`Group::validate_ai_route_decision`]
/// or [`validate_ai_route_decision`], guaranteeing:
/// - `1 <= selected_bot_ids.len() <= max_active_bots`, deduplicated and active at `member_version`;
/// - `handoff_order` is strictly a deduplicated subset of `selected_bot_ids`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedAiRouteDecision {
    member_version: MemberVersion,
    selected_bot_ids: Vec<BotId>,
    rationale: String,
    handoff_order: Vec<BotId>,
    truncated_count: usize,
    rejected_unknown_ids: Vec<BotId>,
}

impl ValidatedAiRouteDecision {
    #[must_use]
    pub const fn member_version(&self) -> MemberVersion {
        self.member_version
    }

    #[must_use]
    pub fn selected_bot_ids(&self) -> &[BotId] {
        &self.selected_bot_ids
    }

    #[must_use]
    pub fn rationale(&self) -> &str {
        &self.rationale
    }

    #[must_use]
    pub fn handoff_order(&self) -> &[BotId] {
        &self.handoff_order
    }

    #[must_use]
    pub const fn truncated_count(&self) -> usize {
        self.truncated_count
    }

    #[must_use]
    pub fn rejected_unknown_ids(&self) -> &[BotId] {
        &self.rejected_unknown_ids
    }
}

/// Standalone alias for [`Group::validate_ai_route_decision`].
pub fn validate_ai_route_decision(
    group: &Group,
    decision: &AiRouteDecisionInput,
    max_active_bots: usize,
) -> Result<ValidatedAiRouteDecision, AiRouteValidationError> {
    group.validate_ai_route_decision(decision, max_active_bots)
}

/// Explicit reason a [`ReplyTarget`] routing call did not dispatch (D35-4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyUnroutedReason {
    GroupMismatch,
    EmptyGroup,
    TargetBotNotMember(BotId),
    NoMention,
    MentionedBotsNotMembers,
    LeadBotNotMember,
}

/// Provenance of recipients chosen by [`UserWave::route_with_reply_target`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyRouteSource {
    BroadcastAll,
    SingleTarget,
    ExplicitMention,
    AiSmartRoute,
    DeterministicFallback,
}

/// Output of [`UserWave::route_with_reply_target`] (additive alongside [`RouteDecision`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyRouteDecision {
    Dispatch {
        recipients: Vec<BotId>,
        member_version: MemberVersion,
        source: ReplyRouteSource,
        rationale: Option<String>,
        handoff_order: Vec<BotId>,
        ai_fallback_reason: Option<AiRouteValidationError>,
    },
    Unrouted(ReplyUnroutedReason),
}

/// Explicit reason why a user message did not dispatch to any Bot (never silently dropped; `P06`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnroutedReason {
    GroupMismatch,
    EmptyGroup,
    NoMention,
    MentionedBotsNotMembers,
    LeadBotNotMember,
}

/// Deterministic output of routing a user message inside a [`Group`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteDecision {
    Dispatch {
        recipients: Vec<BotId>,
        member_version: MemberVersion,
        via_explicit_mention: bool,
    },
    Unrouted(UnroutedReason),
}

/// Control ownership of a [`UserWave`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveControl {
    Active,
    ReturnedToUser,
}

/// Rejection reason for a bot-to-bot handoff mention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffRejectReason {
    GroupMismatch,
    WaveReturnedToUser,
    SelfTriggerForbidden,
    StaleMemberVersion,
    SenderNotMember,
    TargetNotMember,
}

/// Outcome of a bot-to-bot `@BotId` handoff attempt inside a [`UserWave`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotHandoffDecision {
    Dispatch { target_bot: BotId, hop_number: u8 },
    BudgetExhaustedReturnToUser { hops_used: u8 },
    Rejected(HandoffRejectReason),
}

/// Per-user-message routing wave enforcing atomic `max_bot_hops` and anti-loop rules (`F10`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserWave {
    pub wave_id: UuidV7,
    pub group_id: GroupId,
    pub member_version: MemberVersion,
    pub max_bot_hops: u8,
    pub hops_used: u8,
    pub last_speaker: Option<BotId>,
    pub control: WaveControl,
}

impl UserWave {
    #[must_use]
    pub fn start(group: &Group, id_gen: &mut dyn IdGen) -> Self {
        Self {
            wave_id: id_gen.next_uuid_v7(),
            group_id: group.id,
            member_version: group.member_version,
            max_bot_hops: group.policy.max_bot_hops,
            hops_used: 0,
            last_speaker: None,
            control: WaveControl::Active,
        }
    }

    /// Pure ID-based user-message router (never matches display names; `P06`).
    #[must_use]
    pub fn route_user_message(
        &self,
        group: &Group,
        explicit_mentions: &[BotId],
        smart_candidates: &[BotId],
    ) -> RouteDecision {
        if group.id != self.group_id {
            return RouteDecision::Unrouted(UnroutedReason::GroupMismatch);
        }
        if group.members().is_empty() {
            return RouteDecision::Unrouted(UnroutedReason::EmptyGroup);
        }

        let valid_mentions = dedupe_active_members(group, explicit_mentions);

        match group.policy.routing_mode {
            RoutingMode::MentionOnly => {
                if explicit_mentions.is_empty() {
                    RouteDecision::Unrouted(UnroutedReason::NoMention)
                } else if valid_mentions.is_empty() {
                    RouteDecision::Unrouted(UnroutedReason::MentionedBotsNotMembers)
                } else {
                    RouteDecision::Dispatch {
                        recipients: valid_mentions,
                        member_version: group.member_version,
                        via_explicit_mention: true,
                    }
                }
            }
            RoutingMode::LeadBot(lead_id) => {
                if !explicit_mentions.is_empty() {
                    if valid_mentions.is_empty() {
                        RouteDecision::Unrouted(UnroutedReason::MentionedBotsNotMembers)
                    } else {
                        RouteDecision::Dispatch {
                            recipients: valid_mentions,
                            member_version: group.member_version,
                            via_explicit_mention: true,
                        }
                    }
                } else if !group.is_member(lead_id) {
                    RouteDecision::Unrouted(UnroutedReason::LeadBotNotMember)
                } else {
                    RouteDecision::Dispatch {
                        recipients: vec![lead_id],
                        member_version: group.member_version,
                        via_explicit_mention: false,
                    }
                }
            }
            RoutingMode::SmartRoute => {
                if !explicit_mentions.is_empty() {
                    if valid_mentions.is_empty() {
                        return RouteDecision::Unrouted(UnroutedReason::MentionedBotsNotMembers);
                    }
                    return RouteDecision::Dispatch {
                        recipients: valid_mentions,
                        member_version: group.member_version,
                        via_explicit_mention: true,
                    };
                }
                let mut selected = dedupe_active_members(group, smart_candidates);
                selected.truncate(2);
                if !selected.is_empty() {
                    return RouteDecision::Dispatch {
                        recipients: selected,
                        member_version: group.member_version,
                        via_explicit_mention: false,
                    };
                }
                if let Some(primary) = group
                    .default_primary_bot
                    .filter(|&id| group.is_member(id))
                    .or_else(|| group.members().first().copied())
                {
                    RouteDecision::Dispatch {
                        recipients: vec![primary],
                        member_version: group.member_version,
                        via_explicit_mention: false,
                    }
                } else {
                    RouteDecision::Unrouted(UnroutedReason::EmptyGroup)
                }
            }
        }
    }

    /// Pure [`ReplyTarget`]-aware router (D35-4; additive alongside [`Self::route_user_message`]).
    ///
    /// Override vs policy semantics:
    /// - [`ReplyTarget::All`] and [`ReplyTarget::SingleBot`] are explicit user overrides (still
    ///   strictly gated by `group.id`, `group.member_version`, and active membership).
    /// - [`ReplyTarget::Smart`] honors `group.policy.routing_mode`:
    ///   - Explicit `@BotId` mentions take priority (all-invalid mentions fail closed per `P06`).
    ///   - With no explicit mentions, [`RoutingMode::MentionOnly`] ALWAYS returns
    ///     `Unrouted(ReplyUnroutedReason::NoMention)` (even when an AI decision is supplied).
    ///   - [`RoutingMode::LeadBot`] uses a validated AI decision when supplied, else falls back
    ///     to the active lead bot (or fails closed with `LeadBotNotMember` if departed).
    ///   - [`RoutingMode::SmartRoute`] uses a validated AI decision when supplied, else falls back
    ///     deterministically to the primary active member.
    #[must_use]
    pub fn route_with_reply_target(
        &self,
        group: &Group,
        reply_target: ReplyTarget,
        explicit_mentions: &[BotId],
        ai_decision: Option<&AiRouteDecisionInput>,
        max_active_bots: usize,
    ) -> ReplyRouteDecision {
        if group.id != self.group_id {
            return ReplyRouteDecision::Unrouted(ReplyUnroutedReason::GroupMismatch);
        }
        if group.members().is_empty() {
            return ReplyRouteDecision::Unrouted(ReplyUnroutedReason::EmptyGroup);
        }

        match reply_target {
            ReplyTarget::All => ReplyRouteDecision::Dispatch {
                recipients: group.members().to_vec(),
                member_version: group.member_version,
                source: ReplyRouteSource::BroadcastAll,
                rationale: None,
                handoff_order: Vec::new(),
                ai_fallback_reason: None,
            },
            ReplyTarget::SingleBot(target_id) => {
                if !group.is_member(target_id) {
                    return ReplyRouteDecision::Unrouted(ReplyUnroutedReason::TargetBotNotMember(
                        target_id,
                    ));
                }
                ReplyRouteDecision::Dispatch {
                    recipients: vec![target_id],
                    member_version: group.member_version,
                    source: ReplyRouteSource::SingleTarget,
                    rationale: None,
                    handoff_order: Vec::new(),
                    ai_fallback_reason: None,
                }
            }
            ReplyTarget::Smart => {
                if !explicit_mentions.is_empty() {
                    let valid_mentions = dedupe_active_members(group, explicit_mentions);
                    if valid_mentions.is_empty() {
                        return ReplyRouteDecision::Unrouted(
                            ReplyUnroutedReason::MentionedBotsNotMembers,
                        );
                    }
                    return ReplyRouteDecision::Dispatch {
                        recipients: valid_mentions,
                        member_version: group.member_version,
                        source: ReplyRouteSource::ExplicitMention,
                        rationale: None,
                        handoff_order: Vec::new(),
                        ai_fallback_reason: None,
                    };
                }

                if matches!(group.policy.routing_mode, RoutingMode::MentionOnly) {
                    return ReplyRouteDecision::Unrouted(ReplyUnroutedReason::NoMention);
                }

                let mut ai_fallback_reason = None;
                if let Some(ai) = ai_decision {
                    match group.validate_ai_route_decision(ai, max_active_bots) {
                        Ok(ValidatedAiRouteDecision {
                            member_version,
                            selected_bot_ids,
                            rationale,
                            handoff_order,
                            ..
                        }) => {
                            let rationale = (!rationale.is_empty()).then_some(rationale);
                            return ReplyRouteDecision::Dispatch {
                                recipients: selected_bot_ids,
                                member_version,
                                source: ReplyRouteSource::AiSmartRoute,
                                rationale,
                                handoff_order,
                                ai_fallback_reason: None,
                            };
                        }
                        Err(err) => {
                            ai_fallback_reason = Some(err);
                        }
                    }
                }

                match group.policy.routing_mode {
                    RoutingMode::MentionOnly => {
                        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::NoMention)
                    }
                    RoutingMode::LeadBot(lead_id) => {
                        if !group.is_member(lead_id) {
                            return ReplyRouteDecision::Unrouted(
                                ReplyUnroutedReason::LeadBotNotMember,
                            );
                        }
                        ReplyRouteDecision::Dispatch {
                            recipients: vec![lead_id],
                            member_version: group.member_version,
                            source: ReplyRouteSource::DeterministicFallback,
                            rationale: None,
                            handoff_order: Vec::new(),
                            ai_fallback_reason,
                        }
                    }
                    RoutingMode::SmartRoute => {
                        let fallback_bot = group
                            .default_primary_bot
                            .filter(|&id| group.is_member(id))
                            .or_else(|| group.members().first().copied());
                        match fallback_bot {
                            Some(bot_id) => ReplyRouteDecision::Dispatch {
                                recipients: vec![bot_id],
                                member_version: group.member_version,
                                source: ReplyRouteSource::DeterministicFallback,
                                rationale: None,
                                handoff_order: Vec::new(),
                                ai_fallback_reason,
                            },
                            None => ReplyRouteDecision::Unrouted(ReplyUnroutedReason::EmptyGroup),
                        }
                    }
                }
            }
        }
    }

    /// Evaluates a bot-to-bot `@BotId` mention, enforcing single-bot self-trigger ban,
    /// membership version verification, and atomic `max_bot_hops` budget (`F10`).
    ///
    /// Note: engine switchover inside a Bot's own Turn does NOT invoke this method and
    /// therefore consumes 0 hops.
    pub fn route_bot_handoff(
        &mut self,
        group: &Group,
        from_bot: BotId,
        target_bot: BotId,
        claimed_member_version: MemberVersion,
    ) -> BotHandoffDecision {
        if group.id != self.group_id {
            return BotHandoffDecision::Rejected(HandoffRejectReason::GroupMismatch);
        }
        if self.control == WaveControl::ReturnedToUser {
            return BotHandoffDecision::Rejected(HandoffRejectReason::WaveReturnedToUser);
        }
        if claimed_member_version != group.member_version {
            return BotHandoffDecision::Rejected(HandoffRejectReason::StaleMemberVersion);
        }
        if !group.is_member(from_bot) {
            return BotHandoffDecision::Rejected(HandoffRejectReason::SenderNotMember);
        }
        if !group.is_member(target_bot) {
            return BotHandoffDecision::Rejected(HandoffRejectReason::TargetNotMember);
        }
        if from_bot == target_bot {
            return BotHandoffDecision::Rejected(HandoffRejectReason::SelfTriggerForbidden);
        }
        if self.hops_used >= self.max_bot_hops {
            self.control = WaveControl::ReturnedToUser;
            return BotHandoffDecision::BudgetExhaustedReturnToUser {
                hops_used: self.hops_used,
            };
        }
        self.hops_used += 1;
        self.last_speaker = Some(from_bot);
        BotHandoffDecision::Dispatch {
            target_bot,
            hop_number: self.hops_used,
        }
    }
}

fn dedupe_active_members(group: &Group, ids: &[BotId]) -> Vec<BotId> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for &id in ids {
        if group.is_member(id) && seen.insert(id) {
            out.push(id);
        }
    }
    out
}

/// Per-Bot specification proposed inside an AI-composed [`AssemblyDraft`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftBotSpec {
    pub display_name: String,
    pub color_tag: String,
    pub soul_markdown: String,
    pub backend_chain: Vec<BackendId>,
}

/// Result of confirming an [`AssemblyDraft`] (`M01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftConfirmation {
    pub group_id: GroupId,
    pub confirmed_revision: Revision,
    pub created_now: bool,
    pub auto_login: bool,
    pub auto_run: bool,
    pub opens_chat: bool,
}

/// Errors from editing or confirming an [`AssemblyDraft`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftError {
    StaleRevision {
        expected: Revision,
        actual: Revision,
    },
    EmptyDraftBots,
    DuplicateBotName(String),
    UnknownBackendReference(BackendId),
    RevisionOverflow,
}

impl fmt::Display for DraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision { expected, actual } => write!(
                f,
                "draft revision mismatch: expected {}, actual {}",
                expected.get(),
                actual.get()
            ),
            Self::EmptyDraftBots => f.write_str("assembly draft must contain at least one bot"),
            Self::DuplicateBotName(n) => write!(f, "duplicate bot name in draft: {n}"),
            Self::UnknownBackendReference(id) => {
                write!(f, "draft references unknown or unready backend {id}")
            }
            Self::RevisionOverflow => f.write_str("draft revision overflow"),
        }
    }
}

impl std::error::Error for DraftError {}

/// Editable AI-composed Bot/Group draft with revision CAS and idempotent confirmation (`M01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssemblyDraft {
    pub draft_id: UuidV7,
    pub revision: Revision,
    pub group_name: String,
    pub bots: Vec<DraftBotSpec>,
    pub policy: GroupPolicy,
    confirmations_by_rev: BTreeMap<Revision, GroupId>,
    total_groups_created: usize,
}

impl AssemblyDraft {
    #[must_use]
    pub fn new(
        draft_id: UuidV7,
        group_name: impl Into<String>,
        bots: Vec<DraftBotSpec>,
        policy: GroupPolicy,
    ) -> Self {
        Self {
            draft_id,
            revision: Revision::initial(),
            group_name: group_name.into(),
            bots,
            policy,
            confirmations_by_rev: BTreeMap::new(),
            total_groups_created: 0,
        }
    }

    /// Edits the draft with optimistic revision CAS; bumps revision so older confirms fail (`M01`).
    pub fn edit(
        &mut self,
        expected_revision: Revision,
        new_group_name: impl Into<String>,
        new_bots: Vec<DraftBotSpec>,
        new_policy: GroupPolicy,
    ) -> Result<Revision, DraftError> {
        if self.revision != expected_revision {
            return Err(DraftError::StaleRevision {
                expected: expected_revision,
                actual: self.revision,
            });
        }
        let next_rev = self.revision.next().ok_or(DraftError::RevisionOverflow)?;
        self.group_name = new_group_name.into();
        self.bots = new_bots;
        self.policy = new_policy;
        self.revision = next_rev;
        Ok(next_rev)
    }

    /// Confirms the draft against the current revision and ready backend catalog.
    ///
    /// - Stale `expected_revision` fails with `DraftError::StaleRevision`.
    /// - Repeated confirmations for the same current revision are idempotent and return
    ///   the exact same [`GroupId`] (`created_groups == 1`, `M01`).
    /// - Never triggers `auto_login` or `auto_run`; always sets `opens_chat = true`.
    pub fn confirm(
        &mut self,
        expected_revision: Revision,
        ready_backends: &BTreeSet<BackendId>,
        id_gen: &mut dyn IdGen,
    ) -> Result<DraftConfirmation, DraftError> {
        if self.revision != expected_revision {
            return Err(DraftError::StaleRevision {
                expected: expected_revision,
                actual: self.revision,
            });
        }
        if let Some(&existing_group_id) = self.confirmations_by_rev.get(&expected_revision) {
            return Ok(DraftConfirmation {
                group_id: existing_group_id,
                confirmed_revision: expected_revision,
                created_now: false,
                auto_login: false,
                auto_run: false,
                opens_chat: true,
            });
        }

        if self.bots.is_empty() {
            return Err(DraftError::EmptyDraftBots);
        }
        let mut names = BTreeSet::new();
        for bot in &self.bots {
            if !names.insert(bot.display_name.clone()) {
                return Err(DraftError::DuplicateBotName(bot.display_name.clone()));
            }
            for &backend_id in &bot.backend_chain {
                if !ready_backends.contains(&backend_id) {
                    return Err(DraftError::UnknownBackendReference(backend_id));
                }
            }
        }

        let group_id = GroupId::generate(id_gen);
        self.confirmations_by_rev
            .insert(expected_revision, group_id);
        self.total_groups_created += 1;
        Ok(DraftConfirmation {
            group_id,
            confirmed_revision: expected_revision,
            created_now: true,
            auto_login: false,
            auto_run: false,
            opens_chat: true,
        })
    }

    #[must_use]
    pub const fn created_groups_count(&self) -> usize {
        self.total_groups_created
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    #[test]
    fn user_wave_enforces_max_hops_and_bans_self_trigger() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 10);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);
        let group = Group::new(
            GroupId::generate(&mut id_gen),
            "Dev Group",
            vec![bot_a, bot_b],
            GroupPolicy::default(),
        );
        let mut wave = UserWave::start(&group, &mut id_gen);
        let mv = group.member_version;

        assert_eq!(
            wave.route_bot_handoff(&group, bot_a, bot_a, mv),
            BotHandoffDecision::Rejected(HandoffRejectReason::SelfTriggerForbidden)
        );
        assert_eq!(
            wave.route_bot_handoff(&group, bot_a, bot_b, mv),
            BotHandoffDecision::Dispatch {
                target_bot: bot_b,
                hop_number: 1
            }
        );
        assert_eq!(
            wave.route_bot_handoff(&group, bot_b, bot_a, mv),
            BotHandoffDecision::Dispatch {
                target_bot: bot_a,
                hop_number: 2
            }
        );
        assert_eq!(
            wave.route_bot_handoff(&group, bot_a, bot_b, mv),
            BotHandoffDecision::Dispatch {
                target_bot: bot_b,
                hop_number: 3
            }
        );
        assert_eq!(
            wave.route_bot_handoff(&group, bot_b, bot_a, mv),
            BotHandoffDecision::BudgetExhaustedReturnToUser { hops_used: 3 }
        );
        assert_eq!(wave.control, WaveControl::ReturnedToUser);
    }
}
