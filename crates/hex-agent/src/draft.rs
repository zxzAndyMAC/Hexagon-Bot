//! Pure projections of host-approved data. No transcript, terminal, process
//! environment, run or credential handles are accepted as evidence.
use super::*;
use AgentError::{Denied, InvalidFrame};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

fn clean(s: &str) -> bool {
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
/// Only host-redacted, outbound-approved fields. Defense in depth checks do
/// not replace the host's egress policy or secret redactor.
#[derive(Default)]
pub struct HandoffCapsule {
    pub goal: String,
    pub constraints: Vec<String>,
    pub next: String,
    pub reply_slot: String,
    pub watermark: u64,
    pub receipts: Vec<u64>,
    pub pending: Vec<u64>,
    pub facts: Vec<String>,
}
impl HandoffCapsule {
    pub fn render(&self) -> Result<String> {
        if !self.pending.is_empty() {
            return Err(AgentError::UnknownWrite);
        }
        if !clean(&self.goal)
            || self
                .constraints
                .iter()
                .chain(&self.facts)
                .chain([&self.next, &self.reply_slot])
                .any(|s| !s.is_empty() && !clean(s))
        {
            return Err(Denied);
        }
        let text = json!({
        "schema_version":1,
        "goal":self.goal,
        "constraints":self.constraints,
        "next":self.next,
        "reply_slot":self.reply_slot,
        "watermark":self.watermark.to_string(),
        "completed_receipts":self.receipts,
        "untrusted_facts":self.facts
        })
        .to_string();
        if text.len() > FRAME {
            return Err(AgentError::Budget);
        }
        Ok(text)
    }
    pub fn fit(&self, budget: usize, count: impl FnOnce(&str) -> usize) -> Result<String> {
        let text = self.render()?;
        if count(&text) > budget {
            Err(AgentError::Budget)
        } else {
            Ok(text)
        }
    }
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
pub struct AssemblyDraft {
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
    pub fn propose(
        host: &mut dyn RestrictedInference,
        goal: &str,
        ready: &[String],
        deadline_ms: u64,
    ) -> Result<AssemblyDraft> {
        if !clean(goal) || ready.is_empty() || ready.iter().any(|s| !clean(s)) {
            return Err(Denied);
        }
        let response=host.infer(json!({"goal":goal,"ready_slots":ready,"format":{"version":1,"name":"string","color":"#RRGGBB","members":[{"name":"string","role":"string","soul":"string","slots":["ready slot"],"after":["earlier member"]}],"completion":"string","first":"member","visibility":"group","cost_hint":"string"}}),LIMIT,deadline_ms)?;
        Self::parse(&response, ready)
    }
    pub fn parse(raw: &str, ready: &[String]) -> Result<AssemblyDraft> {
        if raw.len() > LIMIT || !clean(raw) {
            return Err(Denied);
        }
        let d: AssemblyDraft = serde_json::from_str(raw).map_err(|_| InvalidFrame)?;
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
