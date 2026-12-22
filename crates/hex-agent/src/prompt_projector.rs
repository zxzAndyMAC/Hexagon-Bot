#![forbid(unsafe_code)]

//! Native CLI/ACP protocol prompt projection, digest binding, and frame budget checks.

use crate::{AgentError, FRAME, Result, clean_conversation_text, clean_metadata_field};
use hex_core::{
    CODEX_ADDITIONAL_CONTEXT_MAX_BYTES, CompiledPrompt, ContentDigest, PromptCompileAudit,
    SecretRedactor, Sha256, UntrustedFragment, chunk_codex_additional_context, sha256,
};
use serde_json::{Map, Value, json};

/// Safe inline byte threshold for Claude CLI `--append-system-prompt <prompt>`.
pub const CLAUDE_APPEND_SYSTEM_PROMPT_MAX_BYTES: usize = 32_768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdditionalContextKind {
    Application,
    Untrusted,
}
impl AdditionalContextKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::Untrusted => "untrusted",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdditionalContextEntry {
    pub key: String,
    pub kind: AdditionalContextKind,
    pub value: String,
    pub name: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePromptPayload {
    pub system_instructions: Option<String>,
    pub user_message: String,
    pub additional_context: Vec<AdditionalContextEntry>,
    pub collaboration_mode_active: bool,
    pub audit: PromptCompileAudit,
}

impl NativePromptPayload {
    /// Cryptographic digest bound into `NativeHost::begin_turn`.
    #[must_use]
    pub fn turn_digest(&self) -> ContentDigest {
        self.turn_digest_for(&self.user_message)
    }

    #[must_use]
    pub fn turn_digest_for(&self, turn_prompt: &str) -> ContentDigest {
        if self.system_instructions.is_none() && self.additional_context.is_empty() {
            return sha256(turn_prompt.as_bytes());
        }
        let mut h = Sha256::new();
        h.update(b"hex-native-prompt-v2\0");
        if let Some(sys) = &self.system_instructions {
            h.update(sys.as_bytes());
        }
        h.update(b"\0");
        for e in &self.additional_context {
            let name = e.name.as_deref().unwrap_or("");
            for p in [e.key.as_str(), e.kind.as_str(), name, e.value.as_str()] {
                h.update(p.as_bytes());
                h.update(b"\x1f");
            }
            h.update(b"\x1e");
        }
        h.update(b"\0");
        h.update(turn_prompt.as_bytes());
        h.finalize()
    }

    /// Enforces Tier-1 secret/escape hygiene, chunk byte bounds, and total `FRAME` budget.
    pub fn validate(&self, redactor: &SecretRedactor) -> Result<()> {
        if !clean_conversation_text(&self.user_message, redactor) {
            return Err(AgentError::Denied);
        }
        let mut total = self.user_message.len();
        if let Some(sys) = &self.system_instructions {
            if !clean_conversation_text(sys, redactor) {
                return Err(AgentError::Denied);
            }
            total = total.saturating_add(sys.len());
        }
        for e in &self.additional_context {
            let bad_name = e
                .name
                .as_deref()
                .is_some_and(|n| !clean_metadata_field(n, redactor));
            if e.key.is_empty()
                || !clean_metadata_field(&e.key, redactor)
                || e.value.len() > CODEX_ADDITIONAL_CONTEXT_MAX_BYTES
                || !clean_conversation_text(&e.value, redactor)
                || bad_name
            {
                return Err(AgentError::Denied);
            }
            total = total.saturating_add(e.key.len() + e.value.len());
        }
        if total > FRAME {
            return Err(AgentError::Budget);
        }
        Ok(())
    }

    /// Encodes `additionalContext` as the Codex `turn/start` object map, or `None` when empty.
    #[must_use]
    pub fn codex_additional_context_json(&self) -> Option<Value> {
        if self.additional_context.is_empty() {
            return None;
        }
        let mut map = Map::with_capacity(self.additional_context.len());
        for e in &self.additional_context {
            let mut obj = json!({"kind": e.kind.as_str(), "value": e.value});
            if let Some(name) = &e.name {
                obj["name"] = Value::String(name.clone());
            }
            map.insert(e.key.clone(), obj);
        }
        Some(Value::Object(map))
    }

    /// Returns system instructions suitable for Claude `--append-system-prompt` (`<= 32 KiB`).
    #[must_use]
    pub fn claude_inline_system_prompt(&self) -> Option<&str> {
        let sys = self.system_instructions.as_deref()?;
        (sys.len() <= CLAUDE_APPEND_SYSTEM_PROMPT_MAX_BYTES).then_some(sys)
    }

    /// Clean natural Markdown Turn-1 prefix fallback when out-of-band system prompt is unavailable.
    #[must_use]
    pub fn format_turn1_fallback(&self, user_prompt: &str) -> String {
        match &self.system_instructions {
            Some(sys) if !sys.trim().is_empty() => format!("{sys}\n\n---\n\n{user_prompt}"),
            _ => user_prompt.to_owned(),
        }
    }
}

/// Projects a compiled prompt onto Codex `app-server` (`developerInstructions` + `additionalContext`).
pub fn project_codex(
    compiled: &CompiledPrompt,
    resume: bool,
    collaboration_mode_active: bool,
    redactor: &SecretRedactor,
) -> Result<NativePromptPayload> {
    let mut additional_context = Vec::new();
    let system_instructions = if resume {
        None
    } else if collaboration_mode_active {
        if let Some(sys) = compiled.system_instructions.as_deref() {
            push_chunks(
                &mut additional_context,
                "hex_ctx",
                sys,
                AdditionalContextKind::Application,
                None,
            );
        }
        None
    } else {
        compiled.system_instructions.clone()
    };
    for (idx, frag) in compiled.untrusted_fragments.iter().enumerate() {
        let prefix = format!("hex_untrusted_{:02}", idx + 1);
        let name = sanitize_label(&frag.label, redactor);
        let kind = AdditionalContextKind::Untrusted;
        push_chunks(&mut additional_context, &prefix, &frag.content, kind, name);
    }
    let mut audit = compiled.audit;
    audit.codex_chunks = additional_context.len();
    let payload = NativePromptPayload {
        system_instructions,
        user_message: compiled.user_message.clone(),
        additional_context,
        collaboration_mode_active,
        audit,
    };
    payload.validate(redactor)?;
    Ok(payload)
}

/// Projects a compiled prompt onto Claude Code stream-json (`--append-system-prompt`).
pub fn project_claude(
    compiled: &CompiledPrompt,
    resume: bool,
    redactor: &SecretRedactor,
) -> Result<NativePromptPayload> {
    project_non_codex(compiled, resume, redactor)
}

/// Projects a compiled prompt onto ACP (`session/new._meta.antigravity.systemPrompt.append`).
pub fn project_acp(
    compiled: &CompiledPrompt,
    resume: bool,
    redactor: &SecretRedactor,
) -> Result<NativePromptPayload> {
    project_non_codex(compiled, resume, redactor)
}

/// Projects a compiled prompt onto legacy one-shot CLI stdin fallback.
pub fn project_legacy_cli(
    compiled: &CompiledPrompt,
    redactor: &SecretRedactor,
) -> Result<NativePromptPayload> {
    project_non_codex(compiled, false, redactor)
}

fn push_chunks(
    out: &mut Vec<AdditionalContextEntry>,
    prefix: &str,
    text: &str,
    kind: AdditionalContextKind,
    name: Option<String>,
) {
    for c in chunk_codex_additional_context(prefix, text) {
        out.push(AdditionalContextEntry {
            key: c.key,
            kind,
            value: c.value,
            name: name.clone(),
        });
    }
}

fn project_non_codex(
    compiled: &CompiledPrompt,
    resume: bool,
    redactor: &SecretRedactor,
) -> Result<NativePromptPayload> {
    let mut audit = compiled.audit;
    audit.codex_chunks = 0;
    let payload = NativePromptPayload {
        system_instructions: (!resume)
            .then(|| compiled.system_instructions.clone())
            .flatten(),
        user_message: append_untrusted(&compiled.user_message, &compiled.untrusted_fragments),
        additional_context: Vec::new(),
        collaboration_mode_active: false,
        audit,
    };
    payload.validate(redactor)?;
    Ok(payload)
}

fn append_untrusted(user_message: &str, fragments: &[UntrustedFragment]) -> String {
    let mut out = user_message.to_owned();
    for frag in fragments {
        let content = frag.content.trim();
        if !content.is_empty() {
            let label = if frag.label.trim().is_empty() {
                "external"
            } else {
                frag.label.trim()
            };
            out.push_str(&format!(
                "\n\n<untrusted_context label=\"{label}\">\n{content}\n</untrusted_context>"
            ));
        }
    }
    out
}

fn sanitize_label(raw: &str, redactor: &SecretRedactor) -> Option<String> {
    let t = raw.trim();
    (!t.is_empty() && clean_metadata_field(t, redactor)).then(|| t.to_owned())
}
