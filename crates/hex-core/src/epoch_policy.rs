//! Context-epoch rotation policy, 4-lever snooze/anti-thrash, and clause-scoped polarity guard.

pub const DEFAULT_COMPACTION_LIMIT: u32 = 3;
pub const MIN_COMPACTION_LIMIT: u32 = 1;
pub const MAX_COMPACTION_LIMIT: u32 = 20;
pub const SNOOZE_COMPACTION_STEP: u32 = 1;
pub const DEFAULT_THRESHOLD_PCT: u8 = 70;
pub const MIN_THRESHOLD_PCT: u8 = 50;
pub const MAX_THRESHOLD_PCT: u8 = 90;
pub const SNOOZE_PCT_STEP: u8 = 10;
pub const SNOOZE_PCT_CAP: u8 = 95;
pub const SNOOZE_TURN_STEP: u64 = 10;
pub const MIN_AUTO_ROTATE_TURN_GAP: u64 = 3;
pub const CACHE_TTL_IDLE_MS: u64 = 300_000;
pub const IDLE_MILESTONE_MIN_PCT: u8 = 50;
pub const MIN_INTENT_CONFIDENCE_BPS: u16 = 6_000;
pub const DIRECT_EXECUTE_CONFIDENCE_BPS: u16 = 8_500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EpochInheritMode {
    #[default]
    HandoffCapsule,
    MemoryOnly,
    CleanSlate,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EpochPolicyAction {
    #[default]
    Remind,
    AutoRotate,
    ManualOnly,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EpochRotationPolicy {
    pub compaction_limit: Option<u32>,
    pub threshold_pct: Option<u8>,
    pub turn_limit: Option<u16>,
    pub milestone_remind: bool,
    pub action: EpochPolicyAction,
    pub default_inherit_mode: EpochInheritMode,
}
impl Default for EpochRotationPolicy {
    fn default() -> Self {
        Self {
            compaction_limit: Some(DEFAULT_COMPACTION_LIMIT),
            threshold_pct: None,
            turn_limit: None,
            milestone_remind: true,
            action: EpochPolicyAction::Remind,
            default_inherit_mode: EpochInheritMode::HandoffCapsule,
        }
    }
}
impl EpochRotationPolicy {
    #[must_use]
    pub fn normalized(mut self) -> Self {
        let clamp_c = |n: u32| n.clamp(MIN_COMPACTION_LIMIT, MAX_COMPACTION_LIMIT);
        let clamp_p = |p: u8| p.clamp(MIN_THRESHOLD_PCT, MAX_THRESHOLD_PCT);
        self.compaction_limit = self.compaction_limit.map(clamp_c);
        self.threshold_pct = self.threshold_pct.map(clamp_p);
        self.turn_limit = self.turn_limit.filter(|&l| l > 0);
        self
    }
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.compaction_limit
            .is_none_or(|n| (MIN_COMPACTION_LIMIT..=MAX_COMPACTION_LIMIT).contains(&n))
            && self
                .threshold_pct
                .is_none_or(|p| (MIN_THRESHOLD_PCT..=MAX_THRESHOLD_PCT).contains(&p))
            && self.turn_limit.is_none_or(|l| l >= 1)
    }
}
/// Strict precedence: `SingleCommand > RoomOverride > GlobalDefault`.
#[must_use]
pub fn resolve_effective_policy(
    global: EpochRotationPolicy,
    room: Option<EpochRotationPolicy>,
    single: Option<EpochRotationPolicy>,
) -> EpochRotationPolicy {
    single.or(room).unwrap_or(global).normalized()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnoozeWindow {
    pub snoozed_until_pct: u8,
    pub snoozed_until_turn: u64,
    pub snoozed_until_compaction: Option<u32>,
}
#[must_use]
pub fn compute_snooze(pct: u8, turn: u64) -> SnoozeWindow {
    SnoozeWindow {
        snoozed_until_pct: pct.saturating_add(SNOOZE_PCT_STEP).min(SNOOZE_PCT_CAP),
        snoozed_until_turn: turn.saturating_add(SNOOZE_TURN_STEP),
        snoozed_until_compaction: None,
    }
}
#[must_use]
pub fn compute_snooze_with_compaction(pct: u8, turn: u64, compaction_count: u32) -> SnoozeWindow {
    let mut w = compute_snooze(pct, turn);
    w.snoozed_until_compaction = Some(compaction_count.saturating_add(SNOOZE_COMPACTION_STEP));
    w
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyTriggerReason {
    CompactionLimit,
    UsageThreshold,
    TurnLimit,
    PlanCompleted,
    CacheExpiredIdle,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EpochTriggerInput {
    pub compaction_count: u32,
    pub used_pct: u8,
    pub turns_in_epoch: u64,
    pub current_turn: u64,
    pub idle_ms: u64,
    pub plan_completed: bool,
    pub is_turn_idle: bool,
    pub has_unknown_side_effect: bool,
    pub has_pending_approval: bool,
    pub snooze: Option<SnoozeWindow>,
    pub last_auto_rotate_turn: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyTriggerOutcome {
    NoAction,
    SuppressedBySnooze,
    SuppressedAntiThrash,
    DeferUntilSafe,
    SuggestReminder {
        reason: PolicyTriggerReason,
    },
    ExecuteAutoRotate {
        inherit_mode: EpochInheritMode,
        reason: PolicyTriggerReason,
    },
}
/// Evaluates the 4-lever policy with snooze, anti-thrash, and fail-closed safety guards.
#[must_use]
pub fn evaluate_policy_trigger(
    policy: &EpochRotationPolicy,
    s: &EpochTriggerInput,
) -> PolicyTriggerOutcome {
    use {EpochPolicyAction as Act, PolicyTriggerOutcome::*, PolicyTriggerReason::*};
    let (p, u, t) = (policy.normalized(), s.used_pct, s.current_turn);
    let hard = match (p.compaction_limit, p.threshold_pct, p.turn_limit) {
        (Some(lim), _, _) if s.compaction_count >= lim => Some(CompactionLimit),
        (_, Some(th), _) if u >= th => Some(UsageThreshold),
        (_, _, Some(lim)) if s.turns_in_epoch >= u64::from(lim) => Some(TurnLimit),
        _ => None,
    };
    let idle_ok = s.idle_ms > CACHE_TTL_IDLE_MS && u >= IDLE_MILESTONE_MIN_PCT;
    let ms = match (p.milestone_remind, s.plan_completed, idle_ok) {
        (true, true, _) => Some(PlanCompleted),
        (true, false, true) => Some(CacheExpiredIdle),
        _ => None,
    };
    let unsafe_now = !s.is_turn_idle || s.has_unknown_side_effect || s.has_pending_approval;
    let thrash = s
        .last_auto_rotate_turn
        .is_some_and(|l| t - t.min(l) < MIN_AUTO_ROTATE_TURN_GAP);
    let effective = hard.or(ms);
    let snoozed = s.snooze.is_some_and(|w| match effective {
        Some(CompactionLimit) => w
            .snoozed_until_compaction
            .is_some_and(|until| s.compaction_count < until),
        _ => u < w.snoozed_until_pct && t < w.snoozed_until_turn,
    });
    let m = p.default_inherit_mode;
    match (p.action, hard, effective) {
        (Act::ManualOnly, _, _) | (_, _, None) => NoAction,
        (Act::AutoRotate, Some(_), _) if unsafe_now => DeferUntilSafe,
        (Act::AutoRotate, Some(_), _) if thrash => SuppressedAntiThrash,
        (Act::AutoRotate, Some(reason), _) => ExecuteAutoRotate {
            inherit_mode: m,
            reason,
        },
        (_, _, Some(_)) if snoozed => SuppressedBySnooze,
        (_, _, Some(reason)) => SuggestReminder { reason },
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntentPolarity {
    Command,
    Negated,
    MetaDiscussion,
    Question,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlIntentAction {
    None,
    Rotate,
    SetPolicy,
    Undo,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PolicyTargetScope {
    SingleDirect,
    SingleBot,
    SelectedBots(usize),
    WholeRoom,
    Global,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntentTriggerSource {
    UserNaturalLanguage,
    AgentTool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntentDecision {
    IgnoreAsNormalMessage,
    ExecuteInlineWithUndo,
    SuggestInlineConfirm,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlIntentInput<'a> {
    pub raw_text: Option<&'a str>,
    pub polarity: IntentPolarity,
    pub action: ControlIntentAction,
    pub scope: PolicyTargetScope,
    pub inherit_mode: EpochInheritMode,
    pub trigger_source: IntentTriggerSource,
    pub policy_action: EpochPolicyAction,
    pub confidence_bps: u16,
    pub is_turn_idle: bool,
    pub has_unknown_side_effect: bool,
}

const TARGETS: &str = "新会话|会话|上下文|轮换|撤销|session|context|rotation|undo";
const VERBS: &str = "开|换|切|清|重开|重置|start|new|rotate|reset|fresh";
const NEG: &str = "别换|不要换|别切|不要切|别开|不要开|不用开|不需要开|不需要切|不用切|不用换|不需要换|别清|不要清|别重置|不要重置|别撤销|不要撤销|保持当前|保留当前|继续当前|不要轮换|别轮换|don't |do not |dont |no new |keep current |keep the current |stay in this |avoid rotat|never rotat";
const META: &str = "产品规格|需求规格|技术规格|设计文档|规格文档|架构文档|讨论一下|为什么|失败|排查|write a spec|write a design|product spec|design doc|discuss |why did|fail|debug ";
const Q_MARK: &str = "怎么|如何|什么是|能不能|支持|吗|how do i |how do we |how to |how can |how does |can we |could we |can you explain|could you explain|what is |what's |is it possible|does hexagon support";
/// Clause-scoped, session-object-bound bilingual polarity guard (normalizes curly quotes).
#[must_use]
pub fn guard_utterance_polarity(raw_text: &str, proposed: IntentPolarity) -> IntentPolarity {
    use IntentPolarity::*;
    if proposed != Command {
        return proposed;
    }
    let norm = raw_text.trim().replace(['’', '‘'], "'");
    let lo = norm
        .to_ascii_lowercase()
        .replace(" and ", ",")
        .replace(" then ", ",");
    let has = |c: &str, ms: &str| ms.split('|').any(|m| c.contains(m));
    let (mut lead, mut hit) = (false, None);
    let clauses = lo
        .split(['，', ',', '。', '.', ';', '；', '\n'])
        .map(str::trim);
    for (idx, c) in clauses.filter(|c| !c.is_empty()).enumerate() {
        if has(c, TARGETS) {
            let (n, m, q) = (has(c, NEG), has(c, META), has(c, Q_MARK));
            match (n, m, q) {
                (true, _, _) => return Negated,
                (_, true, _) if !(idx > 0 && lead) => hit = hit.or(Some(MetaDiscussion)),
                (_, _, true) if !(idx > 0 && lead) => hit = hit.or(Some(Question)),
                (false, false, false) if idx == 0 && has(c, VERBS) => lead = true,
                _ => {}
            }
        }
    }
    hit.unwrap_or(Command)
}
/// Risk-tiered control-intent decision machine (`0%` false execution on non-commands).
#[must_use]
pub fn decide_control_intent(i: &ControlIntentInput<'_>) -> IntentDecision {
    use IntentDecision::*;
    use {ControlIntentAction as A, EpochInheritMode as M, PolicyTargetScope as T};
    let g = guard_utterance_polarity;
    let eff = i.raw_text.map_or(i.polarity, |t| g(t, i.polarity));
    let low = i.confidence_bps < MIN_INTENT_CONFIDENCE_BPS;
    if i.action == A::None || eff != IntentPolarity::Command || low {
        return IgnoreAsNormalMessage;
    }
    let single = matches!(i.scope, T::SingleDirect | T::SingleBot);
    let idle = i.is_turn_idle;
    let lossless = matches!(i.inherit_mode, M::HandoffCapsule | M::MemoryOnly);
    let ok = i.confidence_bps >= DIRECT_EXECUTE_CONFIDENCE_BPS && !i.has_unknown_side_effect;
    let user = i.trigger_source == IntentTriggerSource::UserNaturalLanguage;
    let auto = i.policy_action == EpochPolicyAction::AutoRotate;
    match (ok, i.action) {
        (true, A::Rotate) if single && lossless && idle && (user || auto) => ExecuteInlineWithUndo,
        (true, A::Undo) if user && single && idle => ExecuteInlineWithUndo,
        (true, A::SetPolicy) if user && i.scope != T::Global => ExecuteInlineWithUndo,
        _ => SuggestInlineConfirm,
    }
}

/// The long OpenAI profiles share an evaluation horizon, not an expiry time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderCacheProfile {
    Anthropic5m,
    Anthropic1h,
    OpenAiInMemory,
    OpenAi30m,
    OpenAi12h,
    OpenAi24h,
    GeminiImplicit5m,
    GeminiExplicit60m,
}

impl ProviderCacheProfile {
    pub const fn effective_ttl_ms(self) -> u64 {
        use ProviderCacheProfile::*;
        match self {
            Anthropic5m | OpenAiInMemory | GeminiImplicit5m => CACHE_TTL_IDLE_MS,
            OpenAi30m => 1_800_000,
            Anthropic1h | GeminiExplicit60m => 3_600_000,
            OpenAi12h => 43_200_000,
            OpenAi24h => 86_400_000,
        }
    }

    pub const fn read_multiplier_bps(self) -> u16 {
        1_000
    }

    pub fn trigger_at_ms(self) -> u64 {
        self.effective_ttl_ms()
            .min(Self::OpenAi12h.effective_ttl_ms())
            * 9
            / 10
    }
}

/// Compared within the same session and bot at enqueue, write and promotion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowAnchor {
    pub source_through_seq: u64,
    pub workspace_generation: u64,
    pub approved_plan_fp: crate::ContentDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreCompactClockInput {
    pub profile: ProviderCacheProfile,
    pub idle_ms: u64,
    pub cached_prefix_tokens: u64,
    pub used_pct: u8,
    pub session_archived: bool,
    pub has_unfinished_plan: bool,
    pub workspace_window_open: bool,
    pub last_user_activity_age_ms: u64,
    pub is_turn_idle: bool,
    pub has_unknown_side_effect: bool,
    pub has_pending_approval: bool,
    pub spend_guard_triggered: bool,
    pub preempted: bool,
    pub expected: ShadowAnchor,
    pub current: ShadowAnchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowClockDecision {
    Skip,
    Cancel,
    DiscardDrift,
    Allow,
}

/// Re-evaluate under the host's write transaction before storing a draft.
#[must_use]
pub fn evaluate_shadow_precompact_clock(i: &PreCompactClockInput) -> ShadowClockDecision {
    use ShadowClockDecision::*;
    if i.preempted || !i.is_turn_idle {
        return Cancel;
    }
    if i.expected != i.current {
        return DiscardDrift;
    }
    let ttl = i.profile.effective_ttl_ms();
    let eligible = match i.profile {
        ProviderCacheProfile::OpenAi12h | ProviderCacheProfile::OpenAi24h => {
            i.cached_prefix_tokens >= 64_000
        }
        _ => (CACHE_TTL_IDLE_MS..=7_200_000).contains(&ttl),
    };
    let returning = !i.session_archived
        && (i.has_unfinished_plan
            || i.workspace_window_open
            || i.last_user_activity_age_ms <= 86_400_000);
    if eligible
        && (i.profile.trigger_at_ms()..ttl).contains(&i.idle_ms)
        && (i.cached_prefix_tokens >= 32_000 || (55..=100).contains(&i.used_pct))
        && returning
        && !i.has_unknown_side_effect
        && !i.has_pending_approval
        && !i.spend_guard_triggered
    {
        Allow
    } else {
        Skip
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowResume {
    KeepHotPrefix,
    DiscardDrift,
    Promote,
}

#[must_use]
pub fn resume_shadow_draft(
    now_ms: u64,
    cache_expires_at_ms: u64,
    draft: ShadowAnchor,
    current: ShadowAnchor,
) -> ShadowResume {
    if now_ms < cache_expires_at_ms {
        ShadowResume::KeepHotPrefix
    } else if draft != current {
        ShadowResume::DiscardDrift
    } else {
        ShadowResume::Promote
    }
}
