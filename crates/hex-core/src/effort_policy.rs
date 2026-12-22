//! Wave 3 model capability and reasoning effort validation (`EffortPolicy`).
//!
//! Cost model (fail-closed):
//! - False negative (hiding or rejecting an unverified effort setting and falling back to
//!   the model's default): costs one manual re-selection after capability discovery.
//! - False positive (sending an unsupported effort level/budget or misrepresenting an unsent
//!   level as applied): triggers provider 400 errors or silently lies to the user.
//!
//! Therefore `EffortCapability::Unknown` and `EffortCapability::Unsupported` reject every
//! non-default selection, receiving thinking text NEVER promotes `Unknown` to supported, and
//! [`TurnEffortView`] keeps `saved_default`, `next_turn_override`, and `actual_sent` strictly
//! separate.

use core::fmt;

use crate::id::Revision;
use crate::time::TimestampMs;

/// Discrete reasoning effort tier supported by level-based models.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffortLevel {
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

/// Compatibility alias for discrete reasoning effort tiers.
pub type ReasoningEffort = EffortLevel;

impl EffortLevel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    #[must_use]
    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "max" => Some(Self::Max),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "x-high" | "very_high" => Some(Self::XHigh),
            _ => None,
        }
    }
}

impl fmt::Display for EffortLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structural validation errors for [`EffortCapability`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortCapabilityError {
    EmptyAllowedLevels,
    DuplicateAllowedLevel(EffortLevel),
    DefaultLevelNotAllowed(EffortLevel),
    InvalidBudgetRange {
        min_tokens: u32,
        max_tokens: u32,
    },
    ZeroBudgetStep,
    DefaultBudgetOutOfRange {
        default_tokens: u32,
        min_tokens: u32,
        max_tokens: u32,
    },
    DefaultBudgetStepMisaligned {
        default_tokens: u32,
        min_tokens: u32,
        step_tokens: u32,
    },
}

impl fmt::Display for EffortCapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyAllowedLevels => f.write_str("effort levels list must not be empty"),
            Self::DuplicateAllowedLevel(lvl) => {
                write!(f, "duplicate effort level `{lvl}` in allowed levels")
            }
            Self::DefaultLevelNotAllowed(lvl) => {
                write!(f, "default effort level `{lvl}` is not in allowed levels")
            }
            Self::InvalidBudgetRange {
                min_tokens,
                max_tokens,
            } => write!(
                f,
                "invalid effort budget range: min {min_tokens} exceeds max {max_tokens}"
            ),
            Self::ZeroBudgetStep => f.write_str("effort budget step must be at least 1"),
            Self::DefaultBudgetOutOfRange {
                default_tokens,
                min_tokens,
                max_tokens,
            } => write!(
                f,
                "default effort budget {default_tokens} is outside [{min_tokens}, {max_tokens}]"
            ),
            Self::DefaultBudgetStepMisaligned {
                default_tokens,
                min_tokens,
                step_tokens,
            } => write!(
                f,
                "default effort budget {default_tokens} is not aligned with min {min_tokens} and step {step_tokens}"
            ),
        }
    }
}

impl std::error::Error for EffortCapabilityError {}

/// Verified reasoning-effort capability advertised for a model or driver seam.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EffortCapability {
    /// No verified evidence yet. Observing thinking text NEVER upgrades `Unknown`.
    #[default]
    Unknown,
    /// Verified as not supporting reasoning effort parameters.
    Unsupported,
    /// Discrete ordered effort levels.
    Levels {
        allowed: Vec<EffortLevel>,
        default: Option<EffortLevel>,
    },
    /// Token-budget reasoning effort with aligned step increments.
    Budget {
        min_tokens: u32,
        max_tokens: u32,
        step_tokens: u32,
        default_tokens: Option<u32>,
    },
}

impl EffortCapability {
    /// Constructs a validated `Levels` capability, deduplicating `allowed` while preserving order.
    pub fn levels(
        allowed: Vec<EffortLevel>,
        default: Option<EffortLevel>,
    ) -> Result<Self, EffortCapabilityError> {
        let mut deduped = Vec::with_capacity(allowed.len());
        for level in allowed {
            if !deduped.contains(&level) {
                deduped.push(level);
            }
        }
        let cap = Self::Levels {
            allowed: deduped,
            default,
        };
        cap.validate()?;
        Ok(cap)
    }

    /// Constructs a validated `Budget` capability.
    pub fn budget(
        min_tokens: u32,
        max_tokens: u32,
        step_tokens: u32,
        default_tokens: Option<u32>,
    ) -> Result<Self, EffortCapabilityError> {
        let cap = Self::Budget {
            min_tokens,
            max_tokens,
            step_tokens,
            default_tokens,
        };
        cap.validate()?;
        Ok(cap)
    }

    /// Validates structural invariants of this capability.
    pub fn validate(&self) -> Result<(), EffortCapabilityError> {
        match self {
            Self::Unknown | Self::Unsupported => Ok(()),
            Self::Levels { allowed, default } => {
                if allowed.is_empty() {
                    return Err(EffortCapabilityError::EmptyAllowedLevels);
                }
                for (idx, level) in allowed.iter().enumerate() {
                    if allowed[..idx].contains(level) {
                        return Err(EffortCapabilityError::DuplicateAllowedLevel(*level));
                    }
                }
                if let Some(def) = default
                    && !allowed.contains(def)
                {
                    return Err(EffortCapabilityError::DefaultLevelNotAllowed(*def));
                }
                Ok(())
            }
            Self::Budget {
                min_tokens,
                max_tokens,
                step_tokens,
                default_tokens,
            } => {
                if min_tokens > max_tokens {
                    return Err(EffortCapabilityError::InvalidBudgetRange {
                        min_tokens: *min_tokens,
                        max_tokens: *max_tokens,
                    });
                }
                if *step_tokens == 0 {
                    return Err(EffortCapabilityError::ZeroBudgetStep);
                }
                if let Some(def) = default_tokens {
                    if def < min_tokens || def > max_tokens {
                        return Err(EffortCapabilityError::DefaultBudgetOutOfRange {
                            default_tokens: *def,
                            min_tokens: *min_tokens,
                            max_tokens: *max_tokens,
                        });
                    }
                    if !(*def - *min_tokens).is_multiple_of(*step_tokens) {
                        return Err(EffortCapabilityError::DefaultBudgetStepMisaligned {
                            default_tokens: *def,
                            min_tokens: *min_tokens,
                            step_tokens: *step_tokens,
                        });
                    }
                }
                Ok(())
            }
        }
    }

    /// Receiving thinking/reasoning output text NEVER promotes `Unknown` or `Unsupported`
    /// into a configurable effort capability.
    #[must_use]
    pub fn on_thinking_text_observed(&self, _thinking_text: &str) -> Self {
        self.clone()
    }
}

/// User or slot effort selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EffortSelection {
    #[default]
    ModelDefault,
    Level(EffortLevel),
    BudgetTokens(u32),
}

/// Validated effort value ready to be encoded or left to model default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolvedEffort {
    UseModelDefault,
    Level(EffortLevel),
    BudgetTokens(u32),
}

/// Rejection reasons returned by [`EffortPolicy::validate_selection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortValidationError {
    InvalidCapability(EffortCapabilityError),
    CapabilityUnknown,
    EffortUnsupported,
    ModeMismatch,
    LevelNotAllowed {
        requested: EffortLevel,
        allowed: Vec<EffortLevel>,
    },
    BudgetOutOfRange {
        requested: u32,
        min_tokens: u32,
        max_tokens: u32,
    },
    BudgetStepMisaligned {
        requested: u32,
        min_tokens: u32,
        step_tokens: u32,
    },
}

impl fmt::Display for EffortValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCapability(err) => write!(f, "invalid effort capability: {err}"),
            Self::CapabilityUnknown => {
                f.write_str("effort capability is unknown; only model default is allowed")
            }
            Self::EffortUnsupported => {
                f.write_str("model does not support configurable reasoning effort")
            }
            Self::ModeMismatch => {
                f.write_str("effort selection mode does not match model capability mode")
            }
            Self::LevelNotAllowed { requested, .. } => {
                write!(f, "effort level `{requested}` is not allowed by model")
            }
            Self::BudgetOutOfRange {
                requested,
                min_tokens,
                max_tokens,
            } => write!(
                f,
                "effort budget {requested} is outside allowed range [{min_tokens}, {max_tokens}]"
            ),
            Self::BudgetStepMisaligned {
                requested,
                min_tokens,
                step_tokens,
            } => write!(
                f,
                "effort budget {requested} is not aligned to min {min_tokens} with step {step_tokens}"
            ),
        }
    }
}

impl std::error::Error for EffortValidationError {}

/// Source of verified model capability metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CapabilityProvenanceSource {
    ProviderCatalog,
    SessionNegotiated,
    VerifiedDriverWhitelist,
    ManualOverride,
}

/// Provenance record attached to a [`ModelCapabilitySpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CapabilityProvenance {
    pub source: CapabilityProvenanceSource,
    pub observed_at: TimestampMs,
    pub capability_rev: Revision,
}

/// Structured model capability specification used for cascading selection and validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCapabilitySpec {
    pub model_id: String,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub supports_tools: Option<bool>,
    pub supports_vision: Option<bool>,
    pub effort: EffortCapability,
    pub provenance: CapabilityProvenance,
    pub capability_rev: Revision,
}

/// Alias matching protocol/domain descriptor terminology.
pub type ModelDescriptor = ModelCapabilitySpec;

/// Outcome of recomputing an effort selection after switching models or backends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSwitchEffortDecision {
    Retained(ResolvedEffort),
    InvalidatedRequiresReselection {
        previous: EffortSelection,
        reason: EffortValidationError,
        fallback_default: ResolvedEffort,
    },
}

/// Explicit separation of persisted default, next-turn override, and actually sent effort.
///
/// An unsent selection is NEVER reported as applied (`actual_sent` stays `None` until the
/// outbound dispatch records the actual encoded parameter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnEffortView {
    saved_default: EffortSelection,
    next_turn_override: Option<EffortSelection>,
    actual_sent: Option<ResolvedEffort>,
}

impl TurnEffortView {
    #[must_use]
    pub const fn new(saved_default: EffortSelection) -> Self {
        Self {
            saved_default,
            next_turn_override: None,
            actual_sent: None,
        }
    }

    #[must_use]
    pub const fn with_next_turn_override(
        mut self,
        next_turn_override: Option<EffortSelection>,
    ) -> Self {
        self.next_turn_override = next_turn_override;
        self
    }

    pub fn set_next_turn_override(&mut self, next_turn_override: Option<EffortSelection>) {
        self.next_turn_override = next_turn_override;
    }

    /// Records the effort actually encoded and sent on the wire for this turn.
    pub fn record_actual_sent(&mut self, resolved: ResolvedEffort) {
        self.actual_sent = Some(resolved);
    }

    #[must_use]
    pub const fn saved_default(&self) -> EffortSelection {
        self.saved_default
    }

    #[must_use]
    pub const fn next_turn_override(&self) -> Option<EffortSelection> {
        self.next_turn_override
    }

    /// Returns the selection intended for the next outbound turn without claiming it was sent.
    #[must_use]
    pub const fn planned_selection(&self) -> EffortSelection {
        match self.next_turn_override {
            Some(selection) => selection,
            None => self.saved_default,
        }
    }

    #[must_use]
    pub const fn actual_sent(&self) -> Option<ResolvedEffort> {
        self.actual_sent
    }

    #[must_use]
    pub const fn has_been_sent(&self) -> bool {
        self.actual_sent.is_some()
    }
}

/// Pure policy engine for capability intersection, selection validation, and model switching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffortPolicy;

impl EffortPolicy {
    /// Intersects two [`EffortCapability`] declarations across catalog, driver, and session layers.
    #[must_use]
    pub fn intersect(a: &EffortCapability, b: &EffortCapability) -> EffortCapability {
        if a.validate().is_err() || b.validate().is_err() {
            return EffortCapability::Unsupported;
        }
        match (a, b) {
            (EffortCapability::Unsupported, _) | (_, EffortCapability::Unsupported) => {
                EffortCapability::Unsupported
            }
            (EffortCapability::Unknown, _) | (_, EffortCapability::Unknown) => {
                EffortCapability::Unknown
            }
            (
                EffortCapability::Levels {
                    allowed: a_allowed,
                    default: a_def,
                },
                EffortCapability::Levels {
                    allowed: b_allowed,
                    default: b_def,
                },
            ) => intersect_levels(a_allowed, *a_def, b_allowed, *b_def),
            (
                EffortCapability::Budget {
                    min_tokens: a_min,
                    max_tokens: a_max,
                    step_tokens: a_step,
                    default_tokens: a_def,
                },
                EffortCapability::Budget {
                    min_tokens: b_min,
                    max_tokens: b_max,
                    step_tokens: b_step,
                    default_tokens: b_def,
                },
            ) => intersect_budgets(
                BudgetRange {
                    min_tokens: *a_min,
                    max_tokens: *a_max,
                    step_tokens: *a_step,
                    default_tokens: *a_def,
                },
                BudgetRange {
                    min_tokens: *b_min,
                    max_tokens: *b_max,
                    step_tokens: *b_step,
                    default_tokens: *b_def,
                },
            ),
            (EffortCapability::Levels { .. }, EffortCapability::Budget { .. })
            | (EffortCapability::Budget { .. }, EffortCapability::Levels { .. }) => {
                EffortCapability::Unsupported
            }
        }
    }

    /// Intersects a slice of capability sources; an empty slice yields `Unknown` (no evidence).
    #[must_use]
    pub fn intersect_all(capabilities: &[EffortCapability]) -> EffortCapability {
        let Some((first, rest)) = capabilities.split_first() else {
            return EffortCapability::Unknown;
        };
        let mut acc = if first.validate().is_ok() {
            first.clone()
        } else {
            EffortCapability::Unsupported
        };
        for next in rest {
            acc = Self::intersect(&acc, next);
        }
        acc
    }

    /// Validates an [`EffortSelection`] against an effective [`EffortCapability`].
    pub fn validate_selection(
        effective: &EffortCapability,
        selection: &EffortSelection,
    ) -> Result<ResolvedEffort, EffortValidationError> {
        effective
            .validate()
            .map_err(EffortValidationError::InvalidCapability)?;

        if matches!(selection, EffortSelection::ModelDefault) {
            return Ok(ResolvedEffort::UseModelDefault);
        }

        match effective {
            EffortCapability::Unknown => Err(EffortValidationError::CapabilityUnknown),
            EffortCapability::Unsupported => Err(EffortValidationError::EffortUnsupported),
            EffortCapability::Levels { allowed, .. } => match selection {
                EffortSelection::ModelDefault => Ok(ResolvedEffort::UseModelDefault),
                EffortSelection::Level(level) => {
                    if allowed.contains(level) {
                        Ok(ResolvedEffort::Level(*level))
                    } else {
                        Err(EffortValidationError::LevelNotAllowed {
                            requested: *level,
                            allowed: allowed.clone(),
                        })
                    }
                }
                EffortSelection::BudgetTokens(_) => Err(EffortValidationError::ModeMismatch),
            },
            EffortCapability::Budget {
                min_tokens,
                max_tokens,
                step_tokens,
                ..
            } => match selection {
                EffortSelection::ModelDefault => Ok(ResolvedEffort::UseModelDefault),
                EffortSelection::BudgetTokens(requested) => {
                    if requested < min_tokens || requested > max_tokens {
                        return Err(EffortValidationError::BudgetOutOfRange {
                            requested: *requested,
                            min_tokens: *min_tokens,
                            max_tokens: *max_tokens,
                        });
                    }
                    if !(*requested - *min_tokens).is_multiple_of(*step_tokens) {
                        return Err(EffortValidationError::BudgetStepMisaligned {
                            requested: *requested,
                            min_tokens: *min_tokens,
                            step_tokens: *step_tokens,
                        });
                    }
                    Ok(ResolvedEffort::BudgetTokens(*requested))
                }
                EffortSelection::Level(_) => Err(EffortValidationError::ModeMismatch),
            },
        }
    }

    /// Recomputes an effort selection after switching to a target model with `next_effective`.
    #[must_use]
    pub fn recompute_on_model_switch(
        previous: &EffortSelection,
        next_effective: &EffortCapability,
    ) -> ModelSwitchEffortDecision {
        match Self::validate_selection(next_effective, previous) {
            Ok(resolved) => ModelSwitchEffortDecision::Retained(resolved),
            Err(reason) => ModelSwitchEffortDecision::InvalidatedRequiresReselection {
                previous: *previous,
                reason,
                fallback_default: ResolvedEffort::UseModelDefault,
            },
        }
    }
}

fn intersect_levels(
    a_allowed: &[EffortLevel],
    a_def: Option<EffortLevel>,
    b_allowed: &[EffortLevel],
    b_def: Option<EffortLevel>,
) -> EffortCapability {
    let mut allowed = Vec::new();
    for &level in a_allowed {
        if b_allowed.contains(&level) && !allowed.contains(&level) {
            allowed.push(level);
        }
    }
    if allowed.is_empty() {
        return EffortCapability::Unsupported;
    }
    let default = if a_def == b_def {
        a_def.filter(|d| allowed.contains(d))
    } else {
        a_def
            .filter(|d| allowed.contains(d))
            .or_else(|| b_def.filter(|d| allowed.contains(d)))
    };
    EffortCapability::Levels { allowed, default }
}

#[derive(Clone, Copy)]
struct BudgetRange {
    min_tokens: u32,
    max_tokens: u32,
    step_tokens: u32,
    default_tokens: Option<u32>,
}

fn extended_gcd(a: i128, b: i128) -> (i128, i128, i128) {
    let mut old_r = a;
    let mut r = b;
    let mut old_s = 1i128;
    let mut s = 0i128;
    let mut old_t = 0i128;
    let mut t = 1i128;
    while r != 0 {
        let q = old_r / r;
        let next_r = old_r - q * r;
        old_r = r;
        r = next_r;
        let next_s = old_s - q * s;
        old_s = s;
        s = next_s;
        let next_t = old_t - q * t;
        old_t = t;
        t = next_t;
    }
    (old_r, old_s, old_t)
}

fn intersect_budgets(a: BudgetRange, b: BudgetRange) -> EffortCapability {
    let lo = a.min_tokens.max(b.min_tokens);
    let hi = a.max_tokens.min(b.max_tokens);
    if lo > hi {
        return EffortCapability::Unsupported;
    }

    let a0 = i128::from(a.min_tokens);
    let b0 = i128::from(b.min_tokens);
    let sa = i128::from(a.step_tokens);
    let sb = i128::from(b.step_tokens);

    let (g, u, _) = extended_gcd(sa, sb);
    let diff = b0 - a0;
    if diff % g != 0 {
        return EffortCapability::Unsupported;
    }

    let sb_div_g = sb / g;
    let lcm = (sa / g) * sb;
    let t = ((diff / g) * u).rem_euclid(sb_div_g);
    let x0 = a0 + sa * t;

    let lo_i = i128::from(lo);
    let hi_i = i128::from(hi);
    let first = lo_i + (x0 - lo_i).rem_euclid(lcm);
    if first > hi_i {
        return EffortCapability::Unsupported;
    }

    let steps = (hi_i - first) / lcm;
    let last = first + steps * lcm;

    let (Ok(min_tokens), Ok(max_tokens)) = (u32::try_from(first), u32::try_from(last)) else {
        return EffortCapability::Unsupported;
    };
    let step_tokens = if min_tokens == max_tokens {
        match u32::try_from(lcm) {
            Ok(v) if v >= 1 => v,
            _ => 1,
        }
    } else {
        let Ok(v) = u32::try_from(lcm) else {
            return EffortCapability::Unsupported;
        };
        v
    };

    let fits = |cand: u32| -> bool {
        cand >= min_tokens && cand <= max_tokens && (cand - min_tokens).is_multiple_of(step_tokens)
    };
    let default_tokens = if a.default_tokens == b.default_tokens {
        a.default_tokens.filter(|&d| fits(d))
    } else {
        a.default_tokens
            .filter(|&d| fits(d))
            .or_else(|| b.default_tokens.filter(|&d| fits(d)))
    };

    EffortCapability::Budget {
        min_tokens,
        max_tokens,
        step_tokens,
        default_tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_never_promotes_from_thinking_text_and_rejects_explicit_selection() {
        let cap = EffortCapability::Unknown;
        assert_eq!(
            cap.on_thinking_text_observed("internal step-by-step reasoning"),
            EffortCapability::Unknown
        );
        assert_eq!(
            EffortPolicy::validate_selection(&cap, &EffortSelection::ModelDefault),
            Ok(ResolvedEffort::UseModelDefault)
        );
        assert_eq!(
            EffortPolicy::validate_selection(&cap, &EffortSelection::Level(EffortLevel::High)),
            Err(EffortValidationError::CapabilityUnknown)
        );
        assert_eq!(
            EffortPolicy::validate_selection(&cap, &EffortSelection::BudgetTokens(4096)),
            Err(EffortValidationError::CapabilityUnknown)
        );
    }

    #[test]
    fn levels_and_budget_intersection_and_model_switch_recompute() {
        let a = EffortCapability::levels(
            vec![
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
                EffortLevel::XHigh,
            ],
            Some(EffortLevel::Medium),
        );
        let b = EffortCapability::levels(
            vec![EffortLevel::Medium, EffortLevel::High],
            Some(EffortLevel::High),
        );
        assert!(a.is_ok() && b.is_ok());
        if let (Ok(cap_a), Ok(cap_b)) = (a, b) {
            let inter = EffortPolicy::intersect(&cap_a, &cap_b);
            assert_eq!(
                inter,
                EffortCapability::Levels {
                    allowed: vec![EffortLevel::Medium, EffortLevel::High],
                    default: Some(EffortLevel::Medium),
                }
            );
            assert_eq!(
                EffortPolicy::recompute_on_model_switch(
                    &EffortSelection::Level(EffortLevel::XHigh),
                    &inter
                ),
                ModelSwitchEffortDecision::InvalidatedRequiresReselection {
                    previous: EffortSelection::Level(EffortLevel::XHigh),
                    reason: EffortValidationError::LevelNotAllowed {
                        requested: EffortLevel::XHigh,
                        allowed: vec![EffortLevel::Medium, EffortLevel::High],
                    },
                    fallback_default: ResolvedEffort::UseModelDefault,
                }
            );
            assert_eq!(
                EffortPolicy::recompute_on_model_switch(
                    &EffortSelection::Level(EffortLevel::High),
                    &inter
                ),
                ModelSwitchEffortDecision::Retained(ResolvedEffort::Level(EffortLevel::High))
            );
        }
    }

    #[test]
    fn turn_effort_view_never_reports_unsent_selection_as_applied() {
        let mut view = TurnEffortView::new(EffortSelection::Level(EffortLevel::Medium))
            .with_next_turn_override(Some(EffortSelection::Level(EffortLevel::High)));
        assert_eq!(
            view.saved_default(),
            EffortSelection::Level(EffortLevel::Medium)
        );
        assert_eq!(
            view.next_turn_override(),
            Some(EffortSelection::Level(EffortLevel::High))
        );
        assert_eq!(
            view.planned_selection(),
            EffortSelection::Level(EffortLevel::High)
        );
        assert_eq!(view.actual_sent(), None);
        assert!(!view.has_been_sent());

        view.record_actual_sent(ResolvedEffort::Level(EffortLevel::High));
        assert_eq!(
            view.actual_sent(),
            Some(ResolvedEffort::Level(EffortLevel::High))
        );
        assert!(view.has_been_sent());
    }
}

#[test]
fn d58_max_wire() {
    assert_eq!(
        EffortLevel::parse_wire("max").map(EffortLevel::as_str),
        Some("max")
    );
}
