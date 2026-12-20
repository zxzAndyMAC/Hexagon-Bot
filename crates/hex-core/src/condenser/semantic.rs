//! The host generates summaries, counts rendered tokens and verifies provenance.
//! Only the compressible JSON is returned. The L1 plan stays with the caller.

use core::cmp::Reverse;

use super::MaskCandidate;
use crate::lite_format::{ConfigVal, parse_json};
use crate::plan_anchor::PlanAnchor;
use crate::{ContextPriorityLayer, MemoryScope, PrivacyShield, SecretRedactor, Seq, TimestampMs};

pub const MAX_SUMMARY_BYTES: usize = 4096;
pub const MAX_MEMORY_TOKENS: u32 = 2048;

/// Capture before generation and compare again under the host commit guard.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SummaryContext<'a> {
    pub scope_id: &'a str,
    pub session_id: &'a str,
    pub bot_id: &'a str,
    pub workspace_generation: u64,
    pub through_seq: Seq,
    pub masked_through_seq: Option<Seq>,
    pub anchor: Option<&'a PlanAnchor<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryError {
    Stale,
    Invalid,
    TooLarge,
    Sensitive,
}

/// Validate the serialized JSON itself. Use the returned bytes verbatim, including
/// escapes and whitespace. approved_plan_ref is the approved ID, or "" without a plan.
pub fn validate_summary<'a>(
    json: &'a str,
    captured: SummaryContext<'_>,
    current: SummaryContext<'_>,
    shield: &PrivacyShield,
    redactor: &SecretRedactor,
) -> Result<&'a str, SummaryError> {
    if captured != current {
        return Err(SummaryError::Stale);
    }
    let plan_id = match current.anchor {
        Some(anchor) => {
            let version = anchor.version();
            if version.scope_id != current.scope_id || version.session_id != current.session_id {
                return Err(SummaryError::Stale);
            }
            version.plan_id
        }
        None => "",
    };
    if json.len() > MAX_SUMMARY_BYTES {
        return Err(SummaryError::TooLarge);
    }
    let Ok(ConfigVal::Obj(fields)) = parse_json(json) else {
        return Err(SummaryError::Invalid);
    };
    let check = |field: &ConfigVal| match field {
        ConfigVal::Str(text) if redactor.inspect(text).is_err() => Err(SummaryError::Sensitive),
        ConfigVal::Str(text) if !text.trim().is_empty() => Ok(()),
        _ => Err(SummaryError::Invalid),
    };
    if fields.len() != 6 {
        return Err(SummaryError::Invalid);
    }
    check(fields.get("goal").ok_or(SummaryError::Invalid)?)?;
    let Some(ConfigVal::Str(reference)) = fields.get("approved_plan_ref") else {
        return Err(SummaryError::Invalid);
    };
    if reference != plan_id {
        return Err(SummaryError::Stale);
    }
    for key in [
        "architecture_decisions",
        "touched_files",
        "verified_tests",
        "open_issues",
    ] {
        let Some(ConfigVal::Arr(values)) = fields.get(key) else {
            return Err(SummaryError::Invalid);
        };
        for value in values {
            check(value)?;
            if key == "touched_files"
                && let ConfigVal::Str(path) = value
                && shield.evaluate(path, false).is_blocked()
            {
                return Err(SummaryError::Sensitive);
            }
        }
    }
    Ok(json)
}

/// Supply one live, visible entry per ID. Cost includes its rendered separators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryCandidate<'a> {
    pub id: &'a str,
    pub scope: MemoryScope,
    pub pinned: bool,
    pub updated_at: TimestampMs,
    pub tokens: u32,
}

/// Keep the highest-priority prefix. Zero cost is unmeasured and cannot enter L1.
#[must_use]
pub fn select_memories(mut items: Vec<MemoryCandidate<'_>>) -> Vec<MemoryCandidate<'_>> {
    items.sort_unstable_by_key(|item| {
        let priority = if item.pinned {
            u8::MAX
        } else {
            ContextPriorityLayer::from_memory_scope(item.scope).rank()
        };
        (
            Reverse(priority),
            Reverse(item.updated_at),
            item.id,
            item.scope,
            item.tokens,
        )
    });
    let mut remaining = MAX_MEMORY_TOKENS;
    for (index, item) in items.iter().enumerate() {
        if item.tokens == 0 || item.tokens > remaining {
            items.truncate(index);
            break;
        }
        remaining -= item.tokens;
    }
    items
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservationKind {
    Ordinary,
    HumanDiffComment,
    KeyFailureDiagnostic,
    ApprovedPlanReceipt,
    HumanDecision,
}

impl MaskCandidate {
    /// Combine host-classified receipts without clearing an earlier protection.
    pub fn retain_observation(&mut self, kind: ObservationKind) {
        self.retain_across_windows |= kind != ObservationKind::Ordinary;
    }
}
