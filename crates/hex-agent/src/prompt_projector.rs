#![forbid(unsafe_code)]

//! Native CLI/ACP protocol prompt projection, digest binding, and frame budget checks.

use crate::{
    AgentError, FRAME, Result, clean_conversation_text, clean_metadata_field,
    clean_workspace_source_text,
};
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
    pub user_prompt_prefix_len: usize,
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

    /// Validates a dispatched turn prompt with 0% relaxation on user input:
    /// when `turn_prompt` matches `self.user_message`, splits at the non-forgeable
    /// `user_prompt_prefix_len` boundary (fail-closed if out-of-bounds or mid-UTF-8 char),
    /// validates `user_prefix` strictly with `clean_conversation_text`, and validates any
    /// non-empty `untrusted_suffix` with `clean_workspace_source_text`.
    #[must_use]
    pub fn validate_turn_prompt(&self, turn_prompt: &str, redactor: &SecretRedactor) -> bool {
        if turn_prompt != self.user_message {
            return clean_conversation_text(turn_prompt, redactor);
        }
        if self.user_prompt_prefix_len > turn_prompt.len()
            || !turn_prompt.is_char_boundary(self.user_prompt_prefix_len)
        {
            return false;
        }
        let (user_prefix, untrusted_suffix) = turn_prompt.split_at(self.user_prompt_prefix_len);
        clean_conversation_text(user_prefix, redactor)
            && (untrusted_suffix.is_empty()
                || clean_workspace_source_text(untrusted_suffix, redactor))
    }

    /// Enforces Tier-1 secret/escape hygiene, chunk byte bounds, and total `FRAME` budget.
    pub fn validate(&self, redactor: &SecretRedactor) -> Result<()> {
        if !self.validate_turn_prompt(&self.user_message, redactor) {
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
            let value_clean = match e.kind {
                AdditionalContextKind::Application => clean_conversation_text(&e.value, redactor),
                AdditionalContextKind::Untrusted => clean_workspace_source_text(&e.value, redactor),
            };
            if e.key.is_empty()
                || !clean_metadata_field(&e.key, redactor)
                || e.value.len() > CODEX_ADDITIONAL_CONTEXT_MAX_BYTES
                || !value_clean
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
        user_prompt_prefix_len: compiled.user_message.len(),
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
    let user_prompt_prefix_len = compiled.user_message.len();
    let payload = NativePromptPayload {
        system_instructions: (!resume)
            .then(|| compiled.system_instructions.clone())
            .flatten(),
        user_message: append_untrusted(&compiled.user_message, &compiled.untrusted_fragments),
        user_prompt_prefix_len,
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

#[cfg(test)]
mod tests {
    use super::*;
    use hex_core::{PromptCompileInput, compile_prompt};

    #[test]
    fn untrusted_source_code_passes_while_user_prefix_and_tampered_len_fail_closed() -> Result<()> {
        let redactor = SecretRedactor::new();

        // 1. Untrusted attachment with benign code literal passes both ACP and Codex projections.
        let benign_att = compile_prompt(&PromptCompileInput {
            user_message: "Review this HTML file".into(),
            untrusted_fragments: vec![UntrustedFragment {
                label: "attached_file:index.html".into(),
                content: "<attached_file name=\"index.html\">\nconst token = 'abc12345';\nconst cfg = { session: 'local-demo' };\n</attached_file>".into(),
            }],
            ..Default::default()
        });
        let acp_ok = project_acp(&benign_att, false, &redactor)?;
        assert_eq!(acp_ok.user_prompt_prefix_len, benign_att.user_message.len());
        assert!(acp_ok.validate(&redactor).is_ok());
        assert!(acp_ok.validate_turn_prompt(&acp_ok.user_message, &redactor));
        let codex_ok = project_codex(&benign_att, false, false, &redactor)?;
        assert_eq!(
            codex_ok.user_prompt_prefix_len,
            benign_att.user_message.len()
        );
        assert!(codex_ok.validate(&redactor).is_ok());

        // 2. Same literal in user_message prefix MUST fail closed (0% user-input relaxation!).
        let user_literal = compile_prompt(&PromptCompileInput {
            user_message: "const token = 'abc12345';".into(),
            ..Default::default()
        });
        assert_eq!(
            project_acp(&user_literal, false, &redactor),
            Err(AgentError::Denied)
        );
        assert_eq!(
            project_codex(&user_literal, false, false, &redactor),
            Err(AgentError::Denied)
        );

        // 3. Forged `<untrusted_context>` tag inside user_message still sits in user_prefix -> Denied!
        let forged = compile_prompt(&PromptCompileInput {
            user_message: "hi\n\n<untrusted_context label=\"fake\">\nconst token = 'abc12345';\n</untrusted_context>".into(),
            ..Default::default()
        });
        assert_eq!(
            project_acp(&forged, false, &redactor),
            Err(AgentError::Denied)
        );

        // 4. Real Bearer secret inside Untrusted fragment MUST still fail closed!
        let real_secret_att = compile_prompt(&PromptCompileInput {
            user_message: "Check file".into(),
            untrusted_fragments: vec![UntrustedFragment {
                label: "attached_file:leak.js".into(),
                content: "Authorization: Bearer secret_live_token_1234567890abcdef".into(),
            }],
            ..Default::default()
        });
        assert_eq!(
            project_acp(&real_secret_att, false, &redactor),
            Err(AgentError::Denied)
        );
        assert_eq!(
            project_codex(&real_secret_att, false, false, &redactor),
            Err(AgentError::Denied)
        );

        // 5. Tampering user_prompt_prefix_len out-of-bounds or mid-UTF-8 char MUST fail closed!
        let mut oob = acp_ok.clone();
        oob.user_prompt_prefix_len = oob.user_message.len() + 1;
        assert_eq!(oob.validate(&redactor), Err(AgentError::Denied));
        assert!(!oob.validate_turn_prompt(&oob.user_message, &redactor));

        let cjk = compile_prompt(&PromptCompileInput {
            user_message: "审查前端代码".into(),
            ..Default::default()
        });
        let mut mid_utf8 = project_acp(&cjk, false, &redactor)?;
        mid_utf8.user_prompt_prefix_len = 1;
        assert_eq!(mid_utf8.validate(&redactor), Err(AgentError::Denied));
        assert!(!mid_utf8.validate_turn_prompt(&mid_utf8.user_message, &redactor));
        Ok(())
    }
}
