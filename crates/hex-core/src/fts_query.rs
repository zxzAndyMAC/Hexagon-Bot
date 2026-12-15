//! Zero-dependency SQLite FTS5 query sanitizer, CJK index normalizer, and UTF-16 highlighter.
//!
//! Security & correctness invariants:
//! - Every CJK / Kana / Hangul character is isolated with spaces on both index and query sides
//!   so SQLite FTS5 `unicode61` matches 1-character, 2-character, and N-character terms across
//!   all 7 locales without relying on `trigram`.
//! - Every searchable token is wrapped in double quotes with internal `"` escaped as `""`,
//!   neutralizing raw FTS5 operators (`AND`, `OR`, `NOT`, `NEAR`, `:`, `^`, `*`, `(`, `)`).
//! - Highlight snippets emit strictly plain text plus validated UTF-16 code-unit ranges
//!   compatible with JavaScript `String.prototype.slice` (zero raw HTML, zero surrogate splits).

use core::cmp::Reverse;
use core::fmt;

/// Maximum UTF-8 character count permitted in an FTS5 search query.
pub const MAX_FTS_QUERY_CHARS: usize = 256;

/// Maximum searchable tokens retained from a single FTS5 search query.
pub const MAX_FTS_QUERY_TOKENS: usize = 12;

/// Default maximum character count for generated plain-text highlight snippets.
pub const DEFAULT_SNIPPET_MAX_CHARS: usize = 240;

/// Error returned when an FTS5 search query violates hard input bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FtsQueryError {
    QueryTooLong {
        max_chars: usize,
        actual_chars: usize,
    },
}

impl fmt::Display for FtsQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QueryTooLong {
                max_chars,
                actual_chars,
            } => write!(
                f,
                "search query exceeds maximum length ({actual_chars} > {max_chars} characters)"
            ),
        }
    }
}

impl std::error::Error for FtsQueryError {}

/// Sanitized FTS5 `MATCH` output produced by [`sanitize_fts5_query`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SanitizedFtsQuery {
    Empty,
    Match {
        fts_match_expr: String,
        highlight_terms: Vec<String>,
    },
}

/// Half-open UTF-16 code-unit highlight range `[start_utf16, end_utf16)` inside a plain-text
/// snippet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextHighlightRange {
    pub start_utf16: u32,
    pub end_utf16: u32,
}

impl TextHighlightRange {
    /// Returns `true` iff `start_utf16 < end_utf16`, both offsets lie within `text`'s UTF-16
    /// code-unit length, and neither offset splits a UTF-16 surrogate pair.
    #[must_use]
    pub fn is_valid_for_text(self, text: &str) -> bool {
        let start = self.start_utf16 as usize;
        let end = self.end_utf16 as usize;
        if start >= end {
            return false;
        }
        let mut utf16_pos = 0usize;
        let mut start_aligned = start == 0;
        let mut end_aligned = false;
        for ch in text.chars() {
            utf16_pos += ch.len_utf16();
            if utf16_pos == start {
                start_aligned = true;
            }
            if utf16_pos == end {
                end_aligned = true;
            }
        }
        start_aligned && end_aligned && end <= utf16_pos
    }
}

/// Normalizes text for SQLite FTS5 `unicode61` indexing by isolating every CJK, Kana, and
/// Hangul character with single spaces while preserving Latin, accented, and code tokens.
#[must_use]
pub fn normalize_for_fts_index(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if is_cjk_char(ch) {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push(ch);
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        }
    }
    out
}

/// Sanitizes an untrusted search query into a guaranteed-valid FTS5 `MATCH` expression.
///
/// Every token is double-quoted with `"` escaped as `""`; contiguous CJK runs are isolated
/// per character inside phrase quotes. Trailing prefix `*` is appended ONLY to the final
/// token when it is pure ASCII alphanumeric with length `>= 2`.
pub fn sanitize_fts5_query(raw: &str) -> Result<SanitizedFtsQuery, FtsQueryError> {
    let actual_chars = raw.chars().count();
    if actual_chars > MAX_FTS_QUERY_CHARS {
        return Err(FtsQueryError::QueryTooLong {
            max_chars: MAX_FTS_QUERY_CHARS,
            actual_chars,
        });
    }
    let cleaned = replace_controls_with_spaces(raw);
    let tokens: Vec<&str> = cleaned
        .split_whitespace()
        .filter(|tok| tok.chars().any(is_searchable_char))
        .take(MAX_FTS_QUERY_TOKENS)
        .collect();
    if tokens.is_empty() {
        return Ok(SanitizedFtsQuery::Empty);
    }

    let token_count = tokens.len();
    let mut fts_phrases = Vec::with_capacity(token_count);
    let mut highlight_terms = Vec::with_capacity(token_count);

    for (idx, tok) in tokens.into_iter().enumerate() {
        let is_last = idx + 1 == token_count;
        let normalized = normalize_for_fts_index(tok);
        let mut phrase = String::with_capacity(normalized.len() + 3);
        phrase.push('"');
        for ch in normalized.chars() {
            if ch == '"' {
                phrase.push('"');
                phrase.push('"');
            } else {
                phrase.push(ch);
            }
        }
        phrase.push('"');
        if is_last && is_prefix_eligible_ascii(tok) {
            phrase.push('*');
        }
        fts_phrases.push(phrase);

        let highlight = trim_non_searchable_edges(tok);
        if !highlight.is_empty() {
            highlight_terms.push(highlight.to_owned());
        }
    }

    Ok(SanitizedFtsQuery::Match {
        fts_match_expr: fts_phrases.join(" "),
        highlight_terms,
    })
}

/// Builds a plain-text excerpt of at most `max_chars` Unicode scalar values centered around
/// the first case-insensitive query match, together with sorted, non-overlapping UTF-16
/// highlight ranges safe for JavaScript slicing.
#[must_use]
pub fn build_highlight_snippet(
    content: &str,
    raw_query: &str,
    max_chars: usize,
) -> (String, Vec<TextHighlightRange>) {
    if max_chars == 0 || content.is_empty() {
        return (String::new(), Vec::new());
    }
    let content_chars: Vec<char> = content
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let terms = extract_highlight_terms(raw_query);

    let first_hit = find_first_match(&content_chars, &terms);
    let (win_start, win_end, prefix_ellipsis, suffix_ellipsis) =
        compute_excerpt_window(content_chars.len(), max_chars, first_hit);

    let mut snippet_chars = Vec::with_capacity(max_chars.min(content_chars.len() + 2));
    if prefix_ellipsis {
        snippet_chars.push('…');
    }
    snippet_chars.extend_from_slice(&content_chars[win_start..win_end]);
    if suffix_ellipsis {
        snippet_chars.push('…');
    }

    let body_offset = usize::from(prefix_ellipsis);
    let body_slice = &content_chars[win_start..win_end];
    let raw_ranges = find_all_matches(body_slice, &terms);
    let merged_char_ranges = merge_char_ranges(raw_ranges, body_offset);

    let mut utf16_offsets = Vec::with_capacity(snippet_chars.len() + 1);
    let mut acc: u32 = 0;
    utf16_offsets.push(0);
    for &ch in &snippet_chars {
        acc = acc.saturating_add(ch.len_utf16() as u32);
        utf16_offsets.push(acc);
    }

    let ranges = merged_char_ranges
        .into_iter()
        .filter_map(|(sc, ec)| {
            let start_utf16 = *utf16_offsets.get(sc)?;
            let end_utf16 = *utf16_offsets.get(ec)?;
            (start_utf16 < end_utf16).then_some(TextHighlightRange {
                start_utf16,
                end_utf16,
            })
        })
        .collect();

    let snippet: String = snippet_chars.into_iter().collect();
    (snippet, ranges)
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF66}'..='\u{FF9F}'
            | '\u{20000}'..='\u{2FA1F}'
            | '\u{30000}'..='\u{323AF}'
    )
}

fn is_searchable_char(c: char) -> bool {
    c.is_alphanumeric() || is_cjk_char(c)
}

fn is_prefix_eligible_ascii(tok: &str) -> bool {
    tok.len() >= 2 && tok.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn replace_controls_with_spaces(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn trim_non_searchable_edges(tok: &str) -> &str {
    tok.trim_matches(|c: char| !is_searchable_char(c))
}

fn extract_highlight_terms(raw_query: &str) -> Vec<Vec<char>> {
    let bounded: String = raw_query
        .chars()
        .take(MAX_FTS_QUERY_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut folded_terms = Vec::new();
    for tok in bounded
        .split_whitespace()
        .filter(|t| t.chars().any(is_searchable_char))
        .take(MAX_FTS_QUERY_TOKENS)
    {
        let core_term = trim_non_searchable_edges(tok);
        let folded: Vec<char> = core_term.chars().flat_map(char::to_lowercase).collect();
        if !folded.is_empty() && !folded_terms.contains(&folded) {
            folded_terms.push(folded);
        }
    }
    folded_terms
}

fn build_folded_with_origin(chars: &[char]) -> (Vec<char>, Vec<usize>) {
    let mut folded = Vec::with_capacity(chars.len());
    let mut origin = Vec::with_capacity(chars.len());
    for (idx, &ch) in chars.iter().enumerate() {
        for lc in ch.to_lowercase() {
            folded.push(lc);
            origin.push(idx);
        }
    }
    (folded, origin)
}

fn find_first_match(chars: &[char], terms: &[Vec<char>]) -> Option<(usize, usize)> {
    if chars.is_empty() || terms.is_empty() {
        return None;
    }
    let (folded, origin) = build_folded_with_origin(chars);
    let mut best: Option<(usize, usize)> = None;
    for needle in terms {
        if needle.is_empty() || needle.len() > folded.len() {
            continue;
        }
        for start in 0..=folded.len() - needle.len() {
            if folded[start..start + needle.len()] == needle[..] {
                let sc = origin[start];
                let ec = origin[start + needle.len() - 1] + 1;
                let replace = match best {
                    None => true,
                    Some((bs, be)) => sc < bs || (sc == bs && ec > be),
                };
                if replace {
                    best = Some((sc, ec));
                }
                break;
            }
        }
    }
    best
}

fn find_all_matches(chars: &[char], terms: &[Vec<char>]) -> Vec<(usize, usize)> {
    if chars.is_empty() || terms.is_empty() {
        return Vec::new();
    }
    let (folded, origin) = build_folded_with_origin(chars);
    let mut hits = Vec::new();
    for needle in terms {
        if needle.is_empty() || needle.len() > folded.len() {
            continue;
        }
        let mut pos = 0usize;
        while pos + needle.len() <= folded.len() {
            if folded[pos..pos + needle.len()] == needle[..] {
                let sc = origin[pos];
                let ec = origin[pos + needle.len() - 1] + 1;
                hits.push((sc, ec));
                pos += needle.len();
            } else {
                pos += 1;
            }
        }
    }
    hits
}

fn merge_char_ranges(mut ranges: Vec<(usize, usize)>, offset: usize) -> Vec<(usize, usize)> {
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges.sort_by_key(|&(s, e)| (s, Reverse(e)));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        if s >= e {
            continue;
        }
        let shifted_s = s + offset;
        let shifted_e = e + offset;
        if let Some(last) = merged.last_mut()
            && shifted_s <= last.1
        {
            if shifted_e > last.1 {
                last.1 = shifted_e;
            }
        } else {
            merged.push((shifted_s, shifted_e));
        }
    }
    merged
}

fn compute_excerpt_window(
    total_chars: usize,
    max_chars: usize,
    first_hit: Option<(usize, usize)>,
) -> (usize, usize, bool, bool) {
    if total_chars <= max_chars {
        return (0, total_chars, false, false);
    }
    if max_chars <= 2 {
        let start = first_hit
            .map(|(s, _)| s.min(total_chars - max_chars))
            .unwrap_or(0);
        return (start, start + max_chars, false, false);
    }
    let mut start = first_hit
        .map(|(s, _)| s.saturating_sub(max_chars / 3))
        .unwrap_or(0);
    let mut prefix = start > 0;
    let avail_after_prefix = max_chars - usize::from(prefix);
    if start + avail_after_prefix >= total_chars {
        start = total_chars.saturating_sub(avail_after_prefix);
        prefix = start > 0;
        let final_budget = max_chars - usize::from(prefix);
        start = total_chars.saturating_sub(final_budget);
        return (start, total_chars, prefix, false);
    }
    let content_budget = avail_after_prefix.saturating_sub(1);
    let end = (start + content_budget).min(total_chars);
    (start, end, prefix, end < total_chars)
}
