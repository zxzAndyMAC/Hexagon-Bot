//! Pure projections of host-approved data. No transcript, terminal, process
//! environment, run or credential handles are accepted as evidence.
use super::*;
use AgentError::{Denied, InvalidFrame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

/// Maximum byte length of a single structured metadata field (slot/name/role/scope/cost_hint).
/// Prevents prompt-injection payloads or raw blobs from being stuffed into metadata slots.
const METADATA_FIELD_MAX_BYTES: usize = 256;

/// Tier-1 conversation text hygiene check (W32B2 §3.1 / Unhobbling U4).
///
/// Used for all conversation and prompt bodies (`render()`, `StructuredPrompt` L0/L1/L2/L3).
/// Fail-closed asymmetry: false negatives leak secrets or terminal escape sequences; false
/// positives hobble normal coding discussions (URLs, env vars, `password_hash`, paths).
/// Delegates secret detection to `SecretRedactor` (patterns + high-entropy + canaries) while
/// rejecting empty/blank text and illegal control characters (`\0`, `\x1b`, non-TAB/CR/LF controls).
pub fn clean_conversation_text(text: &str, redactor: &SecretRedactor) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return false;
    }
    redactor.inspect(text).is_ok()
}

/// Workspace source-code hygiene check for untrusted file/folder attachments and context.
///
/// Enforces the same non-empty and control-character checks as `clean_conversation_text`,
/// delegating secret detection to `SecretRedactor::inspect_workspace_source` so benign
/// source literals (e.g. `const token = 'abc12345';`) pass while canaries, PEM keys, known
/// prefixes, JWTs, Bearer/Basic headers, URL credentials, and high-entropy secrets fail closed.
pub fn clean_workspace_source_text(text: &str, redactor: &SecretRedactor) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return false;
    }
    redactor.inspect_workspace_source(text).is_ok()
}

/// Tier-2 structured metadata field hygiene check (W32B2 §3.1).
///
/// Used strictly for structured metadata slots (`HandoffCapsule.reply_slot`,
/// `BotComposeWithAi` name/role/slots/cost_hint, `MemoryDistiller` scope).
/// Enforces Tier-1 plus rejects URLs, data URIs, single-line `UPPER_SNAKE=` env dumps,
/// host user home paths, newlines, and oversized metadata values.
pub fn clean_metadata_field(text: &str, redactor: &SecretRedactor) -> bool {
    if text.len() > METADATA_FIELD_MAX_BYTES || !clean_conversation_text(text, redactor) {
        return false;
    }
    if text.contains(['\n', '\r']) {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if ["://", "data:text/", "/users/", "/home/", "c:\\users\\"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return false;
    }
    !text.split_whitespace().any(|word| {
        word.split_once('=').is_some_and(|(key, _)| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
                && key.bytes().any(|b| b.is_ascii_uppercase())
        })
    })
}

/// Shared fail-closed verification for `HandoffCapsule` (used by `render`, `from_capsule`, and native turns).
pub fn validate_capsule(c: &HandoffCapsule, redactor: &SecretRedactor) -> Result<()> {
    if !c.pending_effects.is_empty() {
        return Err(AgentError::UnknownWrite);
    }
    hex_core::verify_capsule(Some(c), redactor).map_err(|_| Denied)?;
    let identity = &c.identity_header;
    if !clean_conversation_text(&c.goal, redactor)
        || (!c.reply_slot.is_empty() && !clean_metadata_field(&c.reply_slot, redactor))
        || c.constraints
            .iter()
            .chain(&c.decisions)
            .chain(&identity.memory_snippets)
            .chain([&identity.soul_markdown, &c.timeline_digest])
            .chain(
                c.completed_tool_receipts
                    .iter()
                    .flat_map(|r| [&r.action_slot, &r.tool_name, &r.summary]),
            )
            .any(|s| !s.is_empty() && !clean_conversation_text(s, redactor))
    {
        return Err(Denied);
    }
    Ok(())
}

/// Validates a `HandoffCapsule` fail-closed and compiles it into a clean natural-Markdown IR.
pub fn render_capsule_payload(
    c: &HandoffCapsule,
    redactor: &SecretRedactor,
    include_workspace_rules: bool,
) -> Result<hex_core::CompiledPrompt> {
    validate_capsule(c, redactor)?;
    let identity = &c.identity_header;
    let workspace_bound = !matches!(
        c.workspace_snapshot.scope,
        hex_core::WorkspaceScope::Unbound
    );
    let has_custom = !hex_core::is_placeholder_soul(&identity.soul_markdown)
        || !identity.memory_snippets.is_empty()
        || c.manifest.group_id.is_some();
    let scenario = if has_custom {
        hex_core::PromptScenario::CustomBotOrGroup
    } else if workspace_bound {
        hex_core::PromptScenario::BoundWorkspace
    } else {
        hex_core::PromptScenario::UnboundChat
    };
    let permission_guidance = c
        .constraints
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ws_rules: Vec<&str> = c
        .constraints
        .iter()
        .skip(1)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let workspace_instructions = (!ws_rules.is_empty()).then(|| ws_rules.join("\n\n"));
    let completed_receipts = c
        .completed_tool_receipts
        .iter()
        .map(|r| (r.tool_name.clone(), r.summary.clone()))
        .collect::<Vec<_>>();
    let include_history = !c.timeline_digest.trim().is_empty()
        || !c.decisions.is_empty()
        || !completed_receipts.is_empty();
    let input = hex_core::PromptCompileInput {
        scenario,
        runtime_info_override: None,
        workspace_bound,
        soul_markdown: Some(identity.soul_markdown.clone()),
        memory_snippets: identity.memory_snippets.clone(),
        workspace_instructions,
        include_workspace_rules,
        permission_guidance,
        ade_tools_enabled: false,
        plan_anchor: None,
        persona_overlay: None,
        include_history,
        timeline_digest: (!c.timeline_digest.trim().is_empty()).then(|| c.timeline_digest.clone()),
        decisions: c.decisions.clone(),
        completed_receipts,
        group_room_history: Vec::new(),
        untrusted_fragments: Vec::new(),
        user_message: c.goal.clone(),
    };
    let compiled = hex_core::compile_prompt(&input);
    let total_bytes = compiled.audit.system_bytes + compiled.audit.user_bytes;
    if total_bytes > FRAME {
        return Err(AgentError::Budget);
    }
    Ok(compiled)
}

/// Render an allowlist only as clean natural Markdown (never machine JSON envelopes).
/// Native payload bytes, process state and raw paths are never projected into a prompt.
pub fn render(c: &HandoffCapsule, redactor: &SecretRedactor) -> Result<String> {
    let compiled = render_capsule_payload(c, redactor, true)?;
    let text = hex_core::render_fallback_markdown(&compiled);
    if text.len() > FRAME {
        return Err(AgentError::Budget);
    }
    Ok(text)
}

/// Runs on a host worker with tools disabled and separate usage accounting.
pub trait RestrictedInference {
    fn infer(&mut self, request: Value, limit_bytes: usize, deadline_ms: u64) -> Result<String>;
}
const LIMIT: usize = 64 * 1024;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub name: String,
    pub role: String,
    pub soul: String,
    pub slots: Vec<String>,
    pub after: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DraftResponse {
    pub version: u8,
    pub name: String,
    pub color: String,
    pub members: Vec<Member>,
    pub completion: String,
    pub first: String,
    pub visibility: String,
    pub cost_hint: String,
}
pub struct BotComposeWithAi;
impl BotComposeWithAi {
    /// Translate only opaque, ready backend IDs. Keep presentation and dependency
    /// fields alongside the core draft rather than manufacturing a routing policy.
    pub fn compose(
        host: &mut dyn RestrictedInference,
        goal: &str,
        backends: &[AgentBackend],
        now: LogicalTime,
        deadline_ms: u64,
        draft_id: hex_core::UuidV7,
        policy: hex_core::GroupPolicy,
    ) -> Result<(hex_core::AssemblyDraft, DraftResponse)> {
        if now.as_u64() >= deadline_ms {
            return Err(AgentError::Timeout);
        }
        let mut ready = vec![];
        let mut ids = BTreeMap::new();
        for b in backends.iter().filter(|b| b.is_dispatch_ready(now)) {
            let name = format!("slot{}", ready.len());
            if ids.values().any(|id| *id == b.id) {
                return Err(AgentError::Conflict);
            }
            ids.insert(name.clone(), b.id);
            ready.push(name);
        }
        let d = Self::propose(host, goal, &ready, deadline_ms)?;
        let bots = d
            .members
            .iter()
            .map(|m| {
                Ok(hex_core::DraftBotSpec {
                    display_name: m.name.clone(),
                    color_tag: d.color.clone(),
                    soul_markdown: m.soul.clone(),
                    backend_chain: m
                        .slots
                        .iter()
                        .map(|s| ids.get(s).copied().ok_or(Denied))
                        .collect::<Result<_>>()?,
                })
            })
            .collect::<Result<_>>()?;
        Ok((
            hex_core::AssemblyDraft::new(draft_id, &d.name, bots, policy),
            d,
        ))
    }
    pub fn propose(
        host: &mut dyn RestrictedInference,
        goal: &str,
        ready: &[String],
        deadline_ms: u64,
    ) -> Result<DraftResponse> {
        let redactor = SecretRedactor::new();
        if !clean_conversation_text(goal, &redactor)
            || ready.is_empty()
            || ready.iter().any(|s| !clean_metadata_field(s, &redactor))
        {
            return Err(Denied);
        }
        let response=host.infer(json!({"goal":goal,"ready_slots":ready,"format":{"version":1,"name":"string","color":"#RRGGBB","members":[{"name":"string","role":"string","soul":"string","slots":["ready slot"],"after":["earlier member"]}],"completion":"string","first":"member","visibility":"group","cost_hint":"string"}}),LIMIT,deadline_ms)?;
        Self::parse(&response, ready)
    }
    pub fn parse(raw: &str, ready: &[String]) -> Result<DraftResponse> {
        let redactor = SecretRedactor::new();
        if raw.len() > LIMIT || !clean_conversation_text(raw, &redactor) {
            return Err(Denied);
        }
        let d: DraftResponse = serde_json::from_str(raw).map_err(|_| InvalidFrame)?;
        if d.version != 1
            || !matches!(d.visibility.as_str(), "private" | "group")
            || !clean_metadata_field(&d.name, &redactor)
            || !clean_conversation_text(&d.completion, &redactor)
            || !clean_metadata_field(&d.cost_hint, &redactor)
            || d.color.len() != 7
            || !d
                .color
                .strip_prefix('#')
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(InvalidFrame);
        }
        let mut names = HashSet::new();
        for m in &d.members {
            if !clean_metadata_field(&m.name, &redactor)
                || !clean_metadata_field(&m.role, &redactor)
                || !clean_conversation_text(&m.soul, &redactor)
                || m.slots.is_empty()
                || m.slots.iter().any(|s| !ready.contains(s))
                || m.slots.iter().collect::<HashSet<_>>().len() != m.slots.len()
                || m.after.iter().any(|n| !names.contains(n))
                || !names.insert(m.name.clone())
            {
                return Err(Denied);
            }
        }
        if !names.contains(&d.first) {
            return Err(InvalidFrame);
        }
        Ok(d)
    }
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceRole {
    Failure,
    VerifiedFix,
    ExplicitUser,
    Success,
    ThirdParty,
    Unsupported,
}
#[derive(Serialize)]
pub struct Evidence {
    pub id: u64,
    pub role: EvidenceRole,
    pub fact: String,
    pub task: u64,
}
#[derive(Deserialize, PartialEq, Eq)]
pub enum Kind {
    Pitfall,
    Preference,
    Practice,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryCandidate {
    pub kind: Kind,
    pub scope: String,
    pub claim: String,
    pub conditions: String,
    pub evidence_refs: Vec<u64>,
}
pub struct MemoryDistiller;
impl MemoryDistiller {
    pub fn extract(
        host: &mut dyn RestrictedInference,
        scope: &str,
        evidence: &[Evidence],
        deadline_ms: u64,
    ) -> Result<Vec<MemoryCandidate>> {
        let redactor = SecretRedactor::new();
        if !clean_metadata_field(scope, &redactor) {
            return Err(Denied);
        }
        let safe: BTreeMap<_, _> = evidence
            .iter()
            .filter(|e| {
                clean_conversation_text(&e.fact, &redactor)
                    && !matches!(e.role, EvidenceRole::ThirdParty | EvidenceRole::Unsupported)
            })
            .map(|e| (e.id, e))
            .collect();
        if safe.is_empty() {
            return Ok(vec![]);
        }
        let raw=host.infer(json!({"scope":scope,"evidence":safe,"format":[{"kind":"Pitfall|Preference|Practice","scope":"current","claim":"string","conditions":"string","evidence_refs":["numeric event ID"]}]}),LIMIT,deadline_ms)?;
        if raw.len() > LIMIT {
            return Err(AgentError::TooLarge);
        }
        let mut items: Vec<MemoryCandidate> =
            serde_json::from_str(&raw).map_err(|_| InvalidFrame)?;
        let mut seen = HashSet::new();
        items.retain(|m| {
            if m.scope != scope
                || !clean_conversation_text(&m.claim, &redactor)
                || !clean_conversation_text(&m.conditions, &redactor)
                || m.evidence_refs.iter().any(|id| !safe.contains_key(id))
            {
                return false;
            }
            let ev = || m.evidence_refs.iter().filter_map(|id| safe.get(id));
            let supported = match m.kind {
                Kind::Pitfall => ev().any(|e| {
                    e.role == EvidenceRole::Failure
                        && ev().any(|fix| {
                            fix.task == e.task
                                && fix.id > e.id
                                && fix.role == EvidenceRole::VerifiedFix
                        })
                }),
                Kind::Preference => ev().any(|e| e.role == EvidenceRole::ExplicitUser),
                Kind::Practice => ev().any(|e| e.role == EvidenceRole::Success),
            };
            supported && seen.insert(m.claim.trim().to_lowercase())
        });
        Ok(items)
    }
}

/// After host review, bind the candidate to the independently resolved target
/// and verified evidence. Return an entry for MemoryLedger::add_entry. Never
/// infer global scope or grant trust from a model's response.
impl MemoryCandidate {
    pub fn reviewed_entry(
        &self,
        scope_ref: &str,
        scope: hex_core::MemoryScope,
        provenance: hex_core::MemoryProvenance,
        id: hex_core::MemoryId,
        now: hex_core::TimestampMs,
        confidence_bps: hex_core::BasisPoints,
    ) -> Result<hex_core::MemoryEntry> {
        use hex_core::{MemoryKind, MemoryScope, ProvenanceTrust};
        let redactor = SecretRedactor::new();
        if self.scope != scope_ref
            || !provenance.verified
            || self.evidence_refs.is_empty()
            || provenance.evidence_refs
                != self
                    .evidence_refs
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
            || !clean_conversation_text(&self.claim, &redactor)
            || !clean_conversation_text(&self.conditions, &redactor)
        {
            return Err(Denied);
        }
        let kind = match (&self.kind, scope, provenance.trust) {
            (Kind::Preference, MemoryScope::UserPreference, ProvenanceTrust::UserExplicit) => {
                MemoryKind::Preference
            }
            (
                Kind::Pitfall,
                MemoryScope::Workspace(_) | MemoryScope::BotExperience(_),
                ProvenanceTrust::VerifiedFixLoop,
            ) => MemoryKind::Pitfall,
            (
                Kind::Practice,
                MemoryScope::Workspace(_) | MemoryScope::BotExperience(_),
                ProvenanceTrust::VerifiedFixLoop,
            ) => MemoryKind::Recipe,
            _ => return Err(Denied),
        };
        Ok(hex_core::MemoryEntry {
            id,
            scope,
            kind,
            source: hex_core::MemorySource::AutoDistilled,
            content: format!("{}\n{}", self.conditions, self.claim),
            provenance,
            confidence_bps,
            pinned: false,
            revision: hex_core::Revision::initial(),
            supersedes: None,
            created_at: now,
            tombstoned_at: None,
        })
    }
}
