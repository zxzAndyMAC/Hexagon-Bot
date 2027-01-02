//! Pure zero-I/O sanitized Markdown session exporter and UTF-8 safe chunk slicer.
//!
//! Host home prefixes are stripped to `<home>/`, only workspace display names and safe
//! metadata are rendered, a post-render [`SecretRedactor::inspect`] pass enforces fail-closed
//! redaction, and [`slice_markdown_chunk`] chunks strictly on UTF-8 character boundaries.

use core::fmt::{self, Write as _};

use crate::hash::sha256;
use crate::memory::SecretRedactor;
use crate::privacy_shield::is_zero_width_or_bidi;

pub const MIN_EXPORT_CHUNK_BYTES: usize = 4;
pub const MAX_EXPORT_CHUNK_BYTES: usize = 32_768;
pub const MAX_SUGGESTED_FILENAME_LEN: usize = 64;

const FALLBACK_EXPORT_FILENAME: &str = "session-export.md";

/// Speaker category for an exported timeline message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportMessageSpeaker {
    User,
    Assistant,
    System,
}

impl ExportMessageSpeaker {
    const fn default_label(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Assistant => "Assistant",
            Self::System => "System",
        }
    }
}

/// Safe metadata-only summary of an attachment referenced by an exported message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportAttachmentSummary {
    pub display_name: String,
    pub kind_label: String,
}

/// Optional single-line tool execution summary included only when explicitly requested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportToolSummary {
    pub tool_name: String,
    pub summary: String,
}

/// Single sanitized message input for Markdown rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportMessage {
    pub seq: u64,
    pub speaker: ExportMessageSpeaker,
    pub speaker_name: String,
    pub timestamp_label: String,
    pub text: String,
    pub attachments: Vec<ExportAttachmentSummary>,
    pub tool_summaries: Vec<ExportToolSummary>,
}

/// Full read-only export payload passed into [`render_sanitized_markdown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownExportInput {
    pub session_title: String,
    pub workspace_display_name: Option<String>,
    pub include_tool_summaries: bool,
    pub messages: Vec<ExportMessage>,
}

/// Complete sanitized Markdown artifact ready for deterministic UTF-8 chunking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedMarkdown {
    pub suggested_filename: String,
    pub content_sha256: String,
    pub total_bytes: u64,
    pub markdown: String,
}

/// Single UTF-8 safe byte-offset slice returned by [`slice_markdown_chunk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownChunkSlice {
    pub offset: u64,
    pub total_bytes: u64,
    pub markdown_chunk: String,
    pub next_offset: Option<u64>,
    pub done: bool,
}

/// Error returned when slicing a Markdown export chunk with invalid bounds or UTF-8 offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownExportError {
    InvalidMaxBytes { min_bytes: usize, actual_bytes: u64 },
    OffsetOutOfRange { offset: u64, total_bytes: u64 },
    InvalidUtf8Boundary { offset: u64 },
}

impl fmt::Display for MarkdownExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMaxBytes {
                min_bytes: m,
                actual_bytes: a,
            } => write!(f, "max_bytes {a} < {m}"),
            Self::OffsetOutOfRange {
                offset: o,
                total_bytes: t,
            } => write!(f, "offset {o} out of range ({t}B)"),
            Self::InvalidUtf8Boundary { offset: o } => write!(f, "offset {o} not UTF-8 boundary"),
        }
    }
}

impl std::error::Error for MarkdownExportError {}

/// Replaces `/Users/<user>/`, `/home/<user>/`, and `[A-Za-z]:\Users\<user>\` with `<home>/`.
#[must_use]
pub fn strip_host_home_prefixes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = match_home_prefix(text, i) {
            out.push_str("<home>");
            if matches!(bytes[after - 1], b'/' | b'\\') {
                out.push('/');
            }
            i = after;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Builds a deterministic, filesystem-safe `.md` filename (`<= 64` bytes, pure ASCII slug).
#[must_use]
pub fn suggested_export_filename(title: &str) -> String {
    let stripped = strip_host_home_prefixes(title);
    let max_stem = MAX_SUGGESTED_FILENAME_LEN - 3;
    let mut stem = String::with_capacity(max_stem);
    let mut prev_dash = true;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() {
            if stem.len() >= max_stem {
                break;
            }
            stem.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && stem.len() < max_stem {
            stem.push('-');
            prev_dash = true;
        }
    }
    let clean = stem.trim_end_matches('-');
    if clean.is_empty() {
        FALLBACK_EXPORT_FILENAME.to_owned()
    } else {
        format!("{clean}.md")
    }
}

/// Renders a read-only Markdown transcript guaranteed to pass `redactor.inspect` fail-closed.
#[must_use]
pub fn render_sanitized_markdown(
    input: &MarkdownExportInput,
    redactor: &SecretRedactor,
) -> RenderedMarkdown {
    let clean_title = sanitize_inline(&input.session_title, redactor);
    let heading_title = if clean_title.is_empty() {
        "Untitled Session".to_owned()
    } else {
        clean_title
    };
    let suggested_filename = suggested_export_filename(&heading_title);

    let mut md = format!("# {heading_title}\n");
    if let Some(ws) = input.workspace_display_name.as_deref() {
        let clean_ws = sanitize_inline(ws, redactor);
        if !clean_ws.is_empty() {
            let _ = writeln!(md, "\n- Workspace: {clean_ws}");
        }
    }
    for msg in &input.messages {
        append_message(&mut md, msg, input.include_tool_summaries, redactor);
    }

    let markdown = enforce_post_render_redaction(md, redactor);
    let content_sha256 = sha256(markdown.as_bytes()).to_hex();
    let total_bytes = markdown.len() as u64;
    RenderedMarkdown {
        suggested_filename,
        content_sha256,
        total_bytes,
        markdown,
    }
}

fn append_message(
    md: &mut String,
    msg: &ExportMessage,
    include_tools: bool,
    redactor: &SecretRedactor,
) {
    let speaker_raw = sanitize_inline(&msg.speaker_name, redactor);
    let speaker = if speaker_raw.is_empty() {
        msg.speaker.default_label()
    } else {
        speaker_raw.as_str()
    };
    let ts = sanitize_inline(&msg.timestamp_label, redactor);
    let _ = match ts.is_empty() {
        true => writeln!(md, "\n## #{} {speaker}", msg.seq),
        false => writeln!(md, "\n## #{} {speaker} ({ts})", msg.seq),
    };
    let body = sanitize_multiline(&msg.text, redactor);
    if !body.is_empty() {
        let _ = writeln!(md, "\n{body}");
    }
    if !msg.attachments.is_empty() {
        md.push('\n');
        for att in &msg.attachments {
            let name = sanitize_inline(&att.display_name, redactor);
            let kind = sanitize_inline(&att.kind_label, redactor);
            let display = if name.is_empty() {
                "attachment"
            } else {
                name.as_str()
            };
            let _ = match kind.is_empty() {
                true => writeln!(md, "- Attachment: {display}"),
                false => writeln!(md, "- Attachment: {display} ({kind})"),
            };
        }
    }
    if include_tools && !msg.tool_summaries.is_empty() {
        md.push('\n');
        for tool in &msg.tool_summaries {
            let name = sanitize_inline(&tool.tool_name, redactor);
            let summary = sanitize_inline(&tool.summary, redactor);
            let label = if name.is_empty() {
                "tool"
            } else {
                name.as_str()
            };
            let _ = writeln!(md, "- Tool ({label}): {summary}");
        }
    }
}

/// Slices a deterministic UTF-8 valid chunk from `markdown` at byte `offset` within `max_bytes`.
pub fn slice_markdown_chunk(
    markdown: &str,
    offset: u64,
    max_bytes: Option<u64>,
) -> Result<MarkdownChunkSlice, MarkdownExportError> {
    let effective_max = match max_bytes {
        Some(n) if n < MIN_EXPORT_CHUNK_BYTES as u64 => {
            return Err(MarkdownExportError::InvalidMaxBytes {
                min_bytes: MIN_EXPORT_CHUNK_BYTES,
                actual_bytes: n,
            });
        }
        Some(n) => n.min(MAX_EXPORT_CHUNK_BYTES as u64) as usize,
        None => MAX_EXPORT_CHUNK_BYTES,
    };

    let total_bytes = markdown.len() as u64;
    if markdown.is_empty() {
        return if offset == 0 {
            Ok(MarkdownChunkSlice {
                offset: 0,
                total_bytes: 0,
                markdown_chunk: String::new(),
                next_offset: None,
                done: true,
            })
        } else {
            Err(MarkdownExportError::OffsetOutOfRange {
                offset,
                total_bytes: 0,
            })
        };
    }
    if offset >= total_bytes {
        return Err(MarkdownExportError::OffsetOutOfRange {
            offset,
            total_bytes,
        });
    }
    let start = offset as usize;
    if !markdown.is_char_boundary(start) {
        return Err(MarkdownExportError::InvalidUtf8Boundary { offset });
    }
    let mut end = start.saturating_add(effective_max).min(markdown.len());
    while end > start && !markdown.is_char_boundary(end) {
        end -= 1;
    }
    let done = end == markdown.len();
    Ok(MarkdownChunkSlice {
        offset,
        total_bytes,
        markdown_chunk: markdown[start..end].to_owned(),
        next_offset: (!done).then_some(end as u64),
        done,
    })
}

fn match_home_prefix(text: &str, i: usize) -> Option<usize> {
    let rest = &text[i..];
    let bytes = rest.as_bytes();
    let (prefix_len, sep, allow_slash_after_scheme) = if rest.starts_with("/Users/") {
        (7, b'/', true)
    } else if rest.starts_with("/home/") {
        (6, b'/', true)
    } else if bytes.len() >= 9
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
        && bytes[3..8].eq_ignore_ascii_case(b"users")
        && bytes[8] == b'\\'
    {
        (9, b'\\', false)
    } else {
        return None;
    };
    if i > 0 {
        let prev = text.as_bytes()[i - 1];
        if prev.is_ascii_alphanumeric()
            || prev == b'_'
            || (allow_slash_after_scheme && prev == b'/' && !text[..i].ends_with("://"))
        {
            return None;
        }
    }
    let user_start = i + prefix_len;
    let mut user_len = 0usize;
    for ch in text[user_start..].chars() {
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | '"' | '\'' | '`' | ')' | ']' | '}' | '>' | ';' | ','
            )
        {
            break;
        }
        user_len += ch.len_utf8();
    }
    let sep_pos = user_start + user_len;
    (user_len > 0).then_some(sep_pos + usize::from(text.as_bytes().get(sep_pos) == Some(&sep)))
}

fn sanitize_inline(raw: &str, redactor: &SecretRedactor) -> String {
    let stripped = strip_host_home_prefixes(raw);
    let flat: String = stripped
        .chars()
        .map(|c| {
            if c.is_control() || is_zero_width_or_bidi(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if redactor.inspect(&collapsed).is_ok() {
        collapsed
    } else {
        redactor.redact_for_diagnostic(&collapsed)
    }
}

fn sanitize_multiline(raw: &str, redactor: &SecretRedactor) -> String {
    let stripped = strip_host_home_prefixes(raw);
    let cleaned: String = stripped
        .chars()
        .filter(|&c| !is_zero_width_or_bidi(c) && (!c.is_control() || matches!(c, '\n' | '\t')))
        .collect();
    if redactor.inspect(&cleaned).is_ok() {
        return cleaned;
    }
    let mut redacted_lines = Vec::new();
    let mut in_pem = false;
    for line in cleaned.split('\n') {
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin ") && lower.contains("private key-----") {
            in_pem = true;
            redacted_lines.push("[REDACTED]".to_owned());
            continue;
        }
        if in_pem {
            if lower.contains("-----end ") && lower.contains("private key-----") {
                in_pem = false;
            }
            continue;
        }
        redacted_lines.push(if redactor.inspect(line).is_ok() {
            line.to_owned()
        } else {
            redactor.redact_for_diagnostic(line)
        });
    }
    let joined = redacted_lines.join("\n");
    if redactor.inspect(&joined).is_ok() {
        joined
    } else {
        redactor.redact_for_diagnostic(&joined)
    }
}

fn enforce_post_render_redaction(markdown: String, redactor: &SecretRedactor) -> String {
    if redactor.inspect(&markdown).is_ok() {
        return markdown;
    }
    let fallback = sanitize_multiline(&markdown, redactor);
    if redactor.inspect(&fallback).is_ok() {
        fallback
    } else {
        "[REDACTED]\n".to_owned()
    }
}
