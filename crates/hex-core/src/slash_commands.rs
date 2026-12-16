//! Pure zero-I/O custom Markdown slash-command frontmatter parser and
//! single-pass `$ARGUMENTS` / `$1..$9` expander with hard 24 KiB output budget.

use core::fmt;

use crate::hash::{ContentDigest, sha256};
use crate::markdown_export::strip_host_home_prefixes;
use crate::memory::{SecretFinding, SecretRedactor};
use crate::privacy_shield::is_zero_width_or_bidi;

pub const MAX_SLASH_TEMPLATE_BYTES: usize = 16 * 1024;
pub const MAX_EXPANDED_SLASH_PROMPT_BYTES: usize = 24 * 1024;

/// Read-only metadata extracted from optional leading YAML frontmatter.
/// All non-allowlisted keys are explicitly ignored (zero privilege escalation).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlashCommandFrontmatter {
    pub description: Option<String>,
    pub argument_hint: Option<String>,
    pub ignored_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSlashCommand {
    pub frontmatter: SlashCommandFrontmatter,
    pub body: String,
    pub content_digest: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedSlashPrompt {
    pub prompt: String,
    pub content_digest: ContentDigest,
    pub redacted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashCommandError {
    TemplateTooLarge { bytes: usize, max_bytes: usize },
    UnterminatedFrontmatter,
    OutputTooLarge { max_bytes: usize },
    SecretDetected(SecretFinding),
}

impl fmt::Display for SlashCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SlashCommandError {}

fn sanitize_meta_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let unquoted = if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let stripped = strip_host_home_prefixes(unquoted);
    let cleaned: String = stripped
        .chars()
        .map(|c| {
            if c.is_control() || is_zero_width_or_bidi(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

/// Parses optional leading YAML frontmatter (`---`) extracting ONLY `description` and `argument-hint`.
pub fn parse_slash_command_markdown(raw: &str) -> Result<ParsedSlashCommand, SlashCommandError> {
    if raw.len() > MAX_SLASH_TEMPLATE_BYTES {
        return Err(SlashCommandError::TemplateTooLarge {
            bytes: raw.len(),
            max_bytes: MAX_SLASH_TEMPLATE_BYTES,
        });
    }
    let content_digest = sha256(raw.as_bytes());
    let after_open = if let Some(rest) = raw.strip_prefix("---\r\n") {
        Some(rest)
    } else {
        raw.strip_prefix("---\n")
    };
    let Some(fm_region) = after_open else {
        return Ok(ParsedSlashCommand {
            frontmatter: SlashCommandFrontmatter::default(),
            body: raw.to_owned(),
            content_digest,
        });
    };

    let mut fm = SlashCommandFrontmatter::default();
    let mut offset = 0usize;
    let mut closed_end: Option<usize> = None;
    for chunk in fm_region.split_inclusive('\n') {
        let line = chunk.trim_end_matches(['\r', '\n']);
        offset += chunk.len();
        if line == "---" || line == "..." {
            closed_end = Some(offset);
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        match key.as_str() {
            "description" => fm.description = sanitize_meta_value(raw_val),
            "argument-hint" => fm.argument_hint = sanitize_meta_value(raw_val),
            _ if !key.is_empty() => fm.ignored_keys.push(key),
            _ => {}
        }
    }
    let Some(body_start) = closed_end else {
        return Err(SlashCommandError::UnterminatedFrontmatter);
    };
    Ok(ParsedSlashCommand {
        frontmatter: fm,
        body: fm_region[body_start..].to_owned(),
        content_digest,
    })
}

/// Tokenizes raw slash arguments for `$1..$9` respecting quotes without panicking on arbitrary UTF-8.
#[must_use]
pub fn tokenize_slash_arguments(raw_arguments: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = raw_arguments.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some('"') => {
                if ch == '\\'
                    && let Some(&next) = chars.peek()
                    && matches!(next, '"' | '\\')
                {
                    let _ = chars.next();
                    cur.push(next);
                } else if ch == '"' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            _ => {
                if ch.is_whitespace() {
                    if in_token {
                        args.push(core::mem::take(&mut cur));
                        in_token = false;
                    }
                } else if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_token = true;
                } else {
                    cur.push(ch);
                    in_token = true;
                }
            }
        }
    }
    if in_token {
        args.push(cur);
    }
    args
}

fn push_bounded(out: &mut String, piece: &str) -> Result<(), SlashCommandError> {
    if out.len().saturating_add(piece.len()) > MAX_EXPANDED_SLASH_PROMPT_BYTES {
        return Err(SlashCommandError::OutputTooLarge {
            max_bytes: MAX_EXPANDED_SLASH_PROMPT_BYTES,
        });
    }
    out.push_str(piece);
    Ok(())
}

/// Performs single-pass left-to-right `$ARGUMENTS` and `$1..$9` substitution with
/// incremental 24 KiB cap enforcement, home-prefix stripping, and fail-closed redaction.
pub fn expand_slash_command(
    parsed: &ParsedSlashCommand,
    raw_arguments: &str,
    redactor: &SecretRedactor,
) -> Result<ExpandedSlashPrompt, SlashCommandError> {
    let positional = tokenize_slash_arguments(raw_arguments);
    let body = parsed.body.as_str();
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len().min(MAX_EXPANDED_SLASH_PROMPT_BYTES));
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'$' {
            if body[i + 1..].starts_with("ARGUMENTS") {
                let after = i + 1 + "ARGUMENTS".len();
                let boundary = bytes
                    .get(after)
                    .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
                if boundary {
                    push_bounded(&mut out, raw_arguments)?;
                    i = after;
                    continue;
                }
            }
            if let Some(&digit @ b'1'..=b'9') = bytes.get(i + 1) {
                let after = i + 2;
                let boundary = bytes.get(after).is_none_or(|b| !b.is_ascii_digit());
                if boundary {
                    let idx = usize::from(digit - b'1');
                    if let Some(val) = positional.get(idx) {
                        push_bounded(&mut out, val)?;
                    }
                    i = after;
                    continue;
                }
            }
            push_bounded(&mut out, "$")?;
            i += 1;
            continue;
        }
        let next_dollar = body[i..].find('$').map_or(bytes.len(), |rel| i + rel);
        push_bounded(&mut out, &body[i..next_dollar])?;
        i = next_dollar;
    }

    let stripped = strip_host_home_prefixes(&out);
    if stripped.len() > MAX_EXPANDED_SLASH_PROMPT_BYTES {
        return Err(SlashCommandError::OutputTooLarge {
            max_bytes: MAX_EXPANDED_SLASH_PROMPT_BYTES,
        });
    }
    let (prompt, redacted) = if redactor.inspect(&stripped).is_ok() {
        (stripped, false)
    } else {
        let cleaned = redactor.redact_for_diagnostic(&stripped);
        if let Err(finding) = redactor.inspect(&cleaned) {
            return Err(SlashCommandError::SecretDetected(finding));
        }
        if cleaned.len() > MAX_EXPANDED_SLASH_PROMPT_BYTES {
            return Err(SlashCommandError::OutputTooLarge {
                max_bytes: MAX_EXPANDED_SLASH_PROMPT_BYTES,
            });
        }
        (cleaned, true)
    };
    Ok(ExpandedSlashPrompt {
        prompt,
        content_digest: parsed.content_digest,
        redacted,
    })
}

/// Convenience helper parsing Markdown frontmatter and expanding arguments in one step.
pub fn expand_slash_markdown(
    raw_markdown: &str,
    raw_arguments: &str,
    redactor: &SecretRedactor,
) -> Result<ExpandedSlashPrompt, SlashCommandError> {
    let parsed = parse_slash_command_markdown(raw_markdown)?;
    expand_slash_command(&parsed, raw_arguments, redactor)
}
