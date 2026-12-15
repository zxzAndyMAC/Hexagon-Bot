//! Pure deterministic MCP tool schema compaction (`<= 8_000 B`), lazy-exposure threshold
//! (`64_000 B`), and zero-jitter relevance ranking for `tool_search`.

use crate::hash::{ContentDigest, sha256};

/// Hard UTF-8 serialized JSON byte cap per compacted MCP tool specification.
pub const MAX_MCP_TOOL_SPEC_BYTES: usize = 8_000;
/// Aggregate byte threshold above which sessions switch to static `[tool_search, mcp_invoke]`.
pub const MAX_MCP_TOTAL_EXPOSURE_BYTES: usize = 64_000;
/// Monotonic upper bound on tools anchored into a single session via `tool_search`.
pub const MAX_SESSION_ANCHORED_MCP_TOOLS: usize = 16;
/// Default and maximum number of tools returned per `tool_search` query (`1..=5`).
pub const MCP_TOOL_SEARCH_DEFAULT_LIMIT: usize = 5;

const ENVELOPE_FIXED_BYTES: usize = 147;
const MAX_ID_ESCAPED_BYTES: usize = 256;
const MAX_DESC_ESCAPED_BYTES: usize = 1_024;
const TRUNCATED_SCHEMA_WRAPPER_BYTES: usize = 47;
const MAX_QUERY_TOKENS: usize = 32;

/// Raw cached MCP tool definition input for deterministic compaction and lazy search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawMcpToolSpec {
    pub server_id: String,
    pub tool_name: String,
    pub description: String,
    pub input_schema_json: String,
    pub schema_sha256: ContentDigest,
}
impl RawMcpToolSpec {
    #[must_use]
    pub fn new(
        server_id: impl Into<String>,
        tool_name: impl Into<String>,
        description: impl Into<String>,
        input_schema_json: impl Into<String>,
    ) -> Self {
        let input_schema_json = input_schema_json.into();
        let schema_sha256 = sha256(input_schema_json.as_bytes());
        Self {
            server_id: server_id.into(),
            tool_name: tool_name.into(),
            description: description.into(),
            input_schema_json,
            schema_sha256,
        }
    }
}

/// Compacted MCP tool specification guaranteed to serialize within [`MAX_MCP_TOOL_SPEC_BYTES`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactedMcpToolSpec {
    pub server_id: String,
    pub tool_name: String,
    pub description: String,
    pub input_schema_json: String,
    pub schema_sha256: ContentDigest,
    pub serialized_bytes: usize,
    pub truncated: bool,
}
impl CompactedMcpToolSpec {
    #[must_use]
    pub fn to_compact_json(&self) -> String {
        let mut out = String::with_capacity(self.serialized_bytes.min(MAX_MCP_TOOL_SPEC_BYTES));
        out.push_str("{\"server_id\":\"");
        append_json_escaped(&mut out, &self.server_id);
        out.push_str("\",\"tool_name\":\"");
        append_json_escaped(&mut out, &self.tool_name);
        out.push_str("\",\"description\":\"");
        append_json_escaped(&mut out, &self.description);
        out.push_str("\",\"input_schema\":");
        out.push_str(&self.input_schema_json);
        out.push_str(",\"schema_sha256\":\"");
        out.push_str(&self.schema_sha256.to_hex());
        out.push_str("\"}");
        out
    }
}

/// Deterministically compacts an MCP tool spec to `<= MAX_MCP_TOOL_SPEC_BYTES (8_000)` on safe
/// UTF-8 character boundaries while preserving the original `schema_sha256`.
#[must_use]
pub fn compact_mcp_tool_spec(spec: &RawMcpToolSpec) -> CompactedMcpToolSpec {
    let (server_id, esc_server, s_trunc) =
        truncate_for_json_budget(&spec.server_id, MAX_ID_ESCAPED_BYTES, false);
    let (tool_name, esc_tool, t_trunc) =
        truncate_for_json_budget(&spec.tool_name, MAX_ID_ESCAPED_BYTES, false);

    let remaining = MAX_MCP_TOOL_SPEC_BYTES
        .saturating_sub(ENVELOPE_FIXED_BYTES)
        .saturating_sub(esc_server)
        .saturating_sub(esc_tool);
    let (description, esc_desc, d_trunc) = truncate_for_json_budget(
        &spec.description,
        MAX_DESC_ESCAPED_BYTES.min(remaining / 4),
        true,
    );

    let schema_budget = remaining.saturating_sub(esc_desc);
    let raw_schema = spec.input_schema_json.trim();
    let (input_schema_json, j_trunc) = if raw_schema.is_empty() {
        ("{}".to_owned(), false)
    } else if raw_schema.len() <= schema_budget && is_single_balanced_json_object(raw_schema) {
        (raw_schema.to_owned(), false)
    } else {
        let cap = schema_budget.saturating_sub(TRUNCATED_SCHEMA_WRAPPER_BYTES);
        let (preview, _, _) = truncate_for_json_budget(raw_schema, cap, false);
        let mut w =
            String::with_capacity(TRUNCATED_SCHEMA_WRAPPER_BYTES.saturating_add(preview.len()));
        w.push_str("{\"type\":\"object\",\"truncated\":true,\"preview\":\"");
        append_json_escaped(&mut w, &preview);
        w.push_str("\"}");
        (w, true)
    };

    let mut compacted = CompactedMcpToolSpec {
        server_id,
        tool_name,
        description,
        input_schema_json,
        schema_sha256: spec.schema_sha256,
        serialized_bytes: 0,
        truncated: s_trunc || t_trunc || d_trunc || j_trunc,
    };
    compacted.serialized_bytes = compacted.to_compact_json().len();
    compacted
}

/// Returns `(total_bytes > MAX_MCP_TOTAL_EXPOSURE_BYTES, total_bytes)` over compacted specs.
#[must_use]
pub fn requires_mcp_lazy_search(specs: &[CompactedMcpToolSpec]) -> (bool, usize) {
    let total = specs
        .iter()
        .fold(0usize, |acc, s| acc.saturating_add(s.serialized_bytes));
    (total > MAX_MCP_TOTAL_EXPOSURE_BYTES, total)
}

/// Deterministic zero-dependency relevance ranker for `tool_search` (`limit` clamped to `1..=5`).
#[must_use]
pub fn rank_mcp_tools(query: &str, catalog: &[CompactedMcpToolSpec], limit: usize) -> Vec<usize> {
    if catalog.is_empty() {
        return Vec::new();
    }
    let norm_query = query.trim().to_lowercase();
    let query_tokens = tokenize_unique(&norm_query);
    if norm_query.is_empty() && query_tokens.is_empty() {
        return Vec::new();
    }

    let clamped = limit.clamp(1, MCP_TOOL_SEARCH_DEFAULT_LIMIT);
    let mut scored: Vec<(usize, u64)> = catalog
        .iter()
        .enumerate()
        .filter_map(|(i, spec)| {
            let s = score_tool(&norm_query, &query_tokens, spec);
            (s > 0).then_some((i, s))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| catalog[a.0].server_id.cmp(&catalog[b.0].server_id))
            .then_with(|| catalog[a.0].tool_name.cmp(&catalog[b.0].tool_name))
            .then_with(|| a.0.cmp(&b.0))
    });
    scored.truncate(clamped);
    scored.into_iter().map(|(i, _)| i).collect()
}

fn score_tool(norm_query: &str, query_tokens: &[String], spec: &CompactedMcpToolSpec) -> u64 {
    let name_l = spec.tool_name.to_lowercase();
    let srv_l = spec.server_id.to_lowercase();
    let desc_l = spec.description.to_lowercase();

    let mut score: u64 = 0;
    if !norm_query.is_empty() {
        let qualified = norm_query
            .split_once([':', '/'])
            .is_some_and(|(s, t)| s == srv_l && t == name_l);
        if name_l == norm_query || qualified {
            score = score.saturating_add(10_000);
        } else if name_l.starts_with(norm_query) {
            score = score.saturating_add(2_500);
        }
    }
    for q in query_tokens {
        if has_token(&name_l, q, false) {
            score = score.saturating_add(1_000);
        } else if has_token(&name_l, q, true) {
            score = score.saturating_add(400);
        } else if name_l.contains(q.as_str()) {
            score = score.saturating_add(150);
        }
        if has_token(&srv_l, q, true) {
            score = score.saturating_add(120);
        }
        if has_token(&desc_l, q, false) {
            score = score.saturating_add(60);
        } else if has_token(&desc_l, q, true) {
            score = score.saturating_add(25);
        }
    }
    score
}

fn has_token(text: &str, q: &str, allow_stem: bool) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).any(|t| {
        !t.is_empty()
            && (t == q
                || (allow_stem
                    && (t.starts_with(q) || (q.len() >= 3 && t.len() >= 3 && q.starts_with(t)))))
    })
}

fn tokenize_unique(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|p| !p.is_empty())
    {
        let owned = part.to_lowercase();
        if !out.contains(&owned) {
            out.push(owned);
            if out.len() >= MAX_QUERY_TOKENS {
                break;
            }
        }
    }
    out
}

const fn json_escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

fn truncate_for_json_budget(s: &str, max_bytes: usize, ellipsis: bool) -> (String, usize, bool) {
    let total: usize = s
        .chars()
        .fold(0usize, |a, c| a.saturating_add(json_escaped_char_len(c)));
    if total <= max_bytes {
        return (s.to_owned(), total, false);
    }
    let tail = if ellipsis && max_bytes >= 3 {
        "..."
    } else {
        ""
    };
    let cap = max_bytes.saturating_sub(tail.len());
    let (mut used, mut end) = (0usize, 0usize);
    for (idx, ch) in s.char_indices() {
        let step = json_escaped_char_len(ch);
        if used.saturating_add(step) > cap {
            break;
        }
        used = used.saturating_add(step);
        end = idx.saturating_add(ch.len_utf8());
    }
    let mut out = String::with_capacity(end.saturating_add(tail.len()));
    out.push_str(&s[..end]);
    out.push_str(tail);
    (out, used.saturating_add(tail.len()), true)
}

fn is_single_balanced_json_object(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'{' || bytes[bytes.len() - 1] != b'}' {
        return false;
    }
    let (mut stack, mut in_str, mut esc) = (Vec::new(), false, false);
    for (idx, &b) in bytes.iter().enumerate() {
        if b < 0x20 {
            return false;
        }
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' | b'[' => stack.push(b),
            b'}' | b']' => {
                let open = if b == b'}' { b'{' } else { b'[' };
                if stack.pop() != Some(open) || (stack.is_empty() && idx + 1 < bytes.len()) {
                    return false;
                }
            }
            _ => {}
        }
    }
    !in_str && !esc && stack.is_empty()
}

fn append_json_escaped(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let b = c as u8;
                out.push_str("\\u00");
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
            c => out.push(c),
        }
    }
}
