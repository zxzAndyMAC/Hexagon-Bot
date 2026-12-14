//! Pure projections of host-approved data. No transcript, terminal, process
//! environment, run or credential handles are accepted as evidence.
use super::*;
use AgentError::{Denied, InvalidFrame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

pub(crate) fn clean(s: &str) -> bool {
    if SecretRedactor::new().inspect(s).is_err() {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    !s.split_whitespace().any(|w| {
        w.split_once('=').is_some_and(|(key, _)| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c == b'_' || c.is_ascii_digit())
        })
    }) && !s.trim().is_empty()
        && !s.contains(['\0', '\x1b'])
        && ![
            "://",
            "data:text/",
            "token:",
            "access_token",
            "api_key",
            "apikey",
            "credential",
            "bearer ",
            "sk-",
            "api-key",
            "password",
            "token=",
            "secret",
            "private key",
            "authorization:",
            "path=",
            "/users/",
            "/home/",
        ]
        .iter()
        .any(|m| lower.contains(m))
}
/// Render an allowlist only. Native payload bytes, process state and raw paths
/// are never projected into a prompt. Verify even fields we do not render.
pub fn render(c: &HandoffCapsule, redactor: &SecretRedactor) -> Result<String> {
    if !c.pending_effects.is_empty() {
        return Err(AgentError::UnknownWrite);
    }
    hex_core::verify_capsule(Some(c), redactor).map_err(|_| Denied)?;
    let identity = &c.identity_header;
    if !clean(&c.goal)
        || c.constraints
            .iter()
            .chain(&c.decisions)
            .chain(&identity.memory_snippets)
            .chain([&identity.soul_markdown, &c.reply_slot, &c.timeline_digest])
            .chain(
                c.completed_tool_receipts
                    .iter()
                    .flat_map(|r| [&r.action_slot, &r.tool_name, &r.summary]),
            )
            .any(|s| !s.is_empty() && !clean(s))
    {
        return Err(Denied);
    }
    let receipts:Vec<_>=c.completed_tool_receipts.iter().map(|r|json!({
        "slot":r.action_slot,"tool":r.tool_name,"summary":r.summary,"digest":r.result_digest.to_string()
    })).collect();
    let text=json!({"schema_version":c.manifest.schema_version,"goal":c.goal,
        "constraints":c.constraints,"reply_slot":c.reply_slot,"watermark":c.manifest.high_watermark.get().to_string(),
        "completed_receipts":receipts,"decisions":c.decisions,"timeline_digest":c.timeline_digest,
        "soul":identity.soul_markdown,"memory":identity.memory_snippets}).to_string();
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
        if !clean(goal) || ready.is_empty() || ready.iter().any(|s| !clean(s)) {
            return Err(Denied);
        }
        let response=host.infer(json!({"goal":goal,"ready_slots":ready,"format":{"version":1,"name":"string","color":"#RRGGBB","members":[{"name":"string","role":"string","soul":"string","slots":["ready slot"],"after":["earlier member"]}],"completion":"string","first":"member","visibility":"group","cost_hint":"string"}}),LIMIT,deadline_ms)?;
        Self::parse(&response, ready)
    }
    pub fn parse(raw: &str, ready: &[String]) -> Result<DraftResponse> {
        if raw.len() > LIMIT || !clean(raw) {
            return Err(Denied);
        }
        let d: DraftResponse = serde_json::from_str(raw).map_err(|_| InvalidFrame)?;
        if d.version != 1
            || !matches!(d.visibility.as_str(), "private" | "group")
            || !clean(&d.name)
            || !clean(&d.completion)
            || !clean(&d.cost_hint)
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
            if !clean(&m.name)
                || !clean(&m.role)
                || !clean(&m.soul)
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
        if !clean(scope) {
            return Err(Denied);
        }
        let safe: BTreeMap<_, _> = evidence
            .iter()
            .filter(|e| {
                clean(&e.fact)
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
                || !clean(&m.claim)
                || !clean(&m.conditions)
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
        if self.scope != scope_ref
            || !provenance.verified
            || self.evidence_refs.is_empty()
            || provenance.evidence_refs
                != self
                    .evidence_refs
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
            || !clean(&self.claim)
            || !clean(&self.conditions)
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
