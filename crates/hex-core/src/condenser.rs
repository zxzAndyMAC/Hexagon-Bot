//! Pure zero-dependency prompt-cache metrics, Stage-1 observation masking, and
//! dual-bounded spool summarization for Hexagon (`crates/hex-core`).
//! Reuses `crate::prompt_trigger`, `crate::telemetry::TokenCounts`, and `crate::id::Seq`.

mod semantic;
pub use semantic::*;

use crate::id::Seq;
use crate::markdown_export::strip_host_home_prefixes;
use crate::privacy_shield::is_zero_width_or_bidi;
use crate::prompt_trigger::{CacheRegressionSignal, PromptCacheKey, detect_cache_regression};
use crate::telemetry::TokenCounts;

/// Minimum estimated L0+L1 prefix token count before flagging a zero cache read as a regression.
pub const MIN_CACHEABLE_PREFIX_TOKENS: u32 = 1_024;
/// Context-budget utilization percentage that triggers a Stage-1 batch masking pass.
pub const STAGE1_MASK_THRESHOLD_PCT: u8 = 70;
/// Number of most-recent tool outputs unconditionally preserved verbatim.
pub const KEEP_RECENT_TOOL_OUTPUTS: usize = 6;
/// Tool outputs at or below this byte length are never masked.
pub const MASK_MIN_BYTES: usize = 1_024;

/// Byte threshold above which tool output is spooled and replaced with a bounded head/tail summary.
pub const SPOOL_THRESHOLD_BYTES: usize = 8_192;
/// Maximum leading lines preserved in a [`SpoolSummary`].
pub const SPOOL_HEAD_LINES: usize = 40;
/// Maximum trailing lines preserved in a [`SpoolSummary`].
pub const SPOOL_TAIL_LINES: usize = 40;
/// Hard upper bound on [`SpoolSummary::text`] byte length.
pub const SPOOL_SUMMARY_MAX_BYTES: usize = 4_096;
/// Hard upper bound on each half (head and tail) of a [`SpoolSummary`].
pub const SPOOL_HALF_MAX_BYTES: usize = 1_800;

const MAX_TOOL_NAME_BYTES: usize = 32;
const MAX_TARGET_LABEL_BYTES: usize = 64;
const MAX_SPOOL_REF_HEX_LEN: usize = 16;

/// Computes single-request prefix cache hit rate in basis points (`0..=10_000`).
///
/// Returns `None` when `cache_read` is absent or `eligible_input == 0` (never fabricates `0%`
/// and never divides by zero). Uses `u128` arithmetic so even `u64::MAX` counts never overflow.
#[must_use]
pub fn compute_cache_hit_rate_bps(counts: TokenCounts) -> Option<u16> {
    let cache_read = counts.cache_read?;
    let eligible_input: u128 = if counts.cache_read_included_in_input {
        match counts.input {
            Some(inp) => u128::from(inp.saturating_sub(counts.cache_write.unwrap_or(0))),
            None => u128::from(cache_read),
        }
    } else {
        u128::from(counts.input.unwrap_or(0)) + u128::from(cache_read)
    };
    if eligible_input == 0 {
        return None;
    }
    let clamped_read = u128::from(cache_read).min(eligible_input);
    let bps = (clamped_read * 10_000) / eligible_input;
    u16::try_from(bps).ok()
}

/// Evaluates prompt prefix cache regression while suppressing false positives when the
/// estimated L0+L1 prefix is below [`MIN_CACHEABLE_PREFIX_TOKENS`].
#[must_use]
pub fn evaluate_cache_regression(
    prev_key: &PromptCacheKey,
    curr_key: &PromptCacheKey,
    cache_read_tokens: u64,
    estimated_prefix_tokens: u32,
) -> CacheRegressionSignal {
    if estimated_prefix_tokens < MIN_CACHEABLE_PREFIX_TOKENS {
        return CacheRegressionSignal::CacheHitHealthy;
    }
    detect_cache_regression(prev_key, curr_key, cache_read_tokens)
}

/// Single L2 tool-output candidate evaluated by [`ObservationMasker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskCandidate {
    pub seq: Seq,
    pub tool_name: String,
    pub target_label: String,
    pub raw_text: String,
    pub spool_ref: Option<String>,
    pub retain_across_windows: bool,
}

/// Output entry produced by [`ObservationMasker`] for an L2 tool-output candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskedEntry {
    pub seq: Seq,
    pub text: String,
    pub was_masked: bool,
}

/// Result of a deterministic Stage-1 observation-masking pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskReport {
    pub entries: Vec<MaskedEntry>,
    pub masked_count: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
    pub masked_through_seq: Option<Seq>,
}

/// Zero-state Stage-1 batch observation masker with hysteresis watermark stability.
///
/// Operates exclusively on L2 tool-output entries and never touches `L0Frozen` or
/// `L1VersionedMemory`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObservationMasker;

impl ObservationMasker {
    /// Applies Stage-1 batch observation masking with hysteresis watermark stability.
    #[must_use]
    pub fn apply(
        candidates: &[MaskCandidate],
        used_tokens: u32,
        working_budget_tokens: u32,
        prior_masked_through_seq: Option<Seq>,
    ) -> MaskReport {
        mask_batch(
            candidates,
            used_tokens,
            working_budget_tokens,
            prior_masked_through_seq,
        )
    }

    /// Alias for [`mask_batch`] matching the canonical batch signature.
    #[must_use]
    pub fn mask_batch(
        candidates: &[MaskCandidate],
        used_tokens: u32,
        working_budget_tokens: u32,
        prior_masked_through_seq: Option<Seq>,
    ) -> MaskReport {
        mask_batch(
            candidates,
            used_tokens,
            working_budget_tokens,
            prior_masked_through_seq,
        )
    }
}

/// Deterministically masks older L2 tool outputs once context utilization reaches
/// [`STAGE1_MASK_THRESHOLD_PCT`], while re-applying placeholders solely behind
/// `prior_masked_through_seq` below threshold so L2 prefixes stay byte-stable across turns.
#[must_use]
pub fn mask_batch(
    candidates: &[MaskCandidate],
    used_tokens: u32,
    working_budget_tokens: u32,
    prior_masked_through_seq: Option<Seq>,
) -> MaskReport {
    let bytes_before = candidates
        .iter()
        .fold(0usize, |acc, c| acc.saturating_add(c.raw_text.len()));
    let threshold_reached = working_budget_tokens > 0
        && u64::from(used_tokens) * 100
            >= u64::from(working_budget_tokens) * u64::from(STAGE1_MASK_THRESHOLD_PCT);

    if !threshold_reached && prior_masked_through_seq.is_none() {
        return MaskReport {
            entries: candidates
                .iter()
                .map(|c| MaskedEntry {
                    seq: c.seq,
                    text: c.raw_text.clone(),
                    was_masked: false,
                })
                .collect(),
            masked_count: 0,
            bytes_before,
            bytes_after: bytes_before,
            masked_through_seq: None,
        };
    }

    let maskable_limit = candidates.len().saturating_sub(KEEP_RECENT_TOOL_OUTPUTS);
    let mut entries = Vec::with_capacity(candidates.len());
    let mut masked_count = 0usize;
    let mut bytes_after = 0usize;
    let mut new_max_masked_seq: Option<Seq> = None;

    for (idx, candidate) in candidates.iter().enumerate() {
        let protected = idx >= maskable_limit
            || candidate.retain_across_windows
            || candidate.raw_text.len() <= MASK_MIN_BYTES;
        let within_watermark =
            threshold_reached || prior_masked_through_seq.is_some_and(|w| candidate.seq <= w);

        if !protected && within_watermark {
            let placeholder = format_mask_placeholder(candidate);
            if placeholder.len() < candidate.raw_text.len() {
                bytes_after = bytes_after.saturating_add(placeholder.len());
                masked_count += 1;
                new_max_masked_seq = new_max_masked_seq.max(Some(candidate.seq));
                entries.push(MaskedEntry {
                    seq: candidate.seq,
                    text: placeholder,
                    was_masked: true,
                });
                continue;
            }
        }

        bytes_after = bytes_after.saturating_add(candidate.raw_text.len());
        entries.push(MaskedEntry {
            seq: candidate.seq,
            text: candidate.raw_text.clone(),
            was_masked: false,
        });
    }

    let masked_through_seq = if threshold_reached {
        prior_masked_through_seq.max(new_max_masked_seq)
    } else {
        prior_masked_through_seq
    };
    MaskReport {
        entries,
        masked_count,
        bytes_before,
        bytes_after,
        masked_through_seq,
    }
}

/// Bounded UTF-8 safe head/tail summary of a spooled tool output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpoolSummary {
    pub text: String,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub omitted_lines: usize,
    pub omitted_bytes: usize,
    pub spool_ref: String,
}

/// Decision returned by [`summarize_for_spool`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpoolDecision {
    Inline,
    Spooled(SpoolSummary),
}

/// Returns [`SpoolDecision::Inline`] for outputs `<= 8 KiB`, or a dual-bounded
/// (`<= 40` head/tail lines and `<= 1,800 B` per half, total `<= 4,096 B`) UTF-8 safe
/// [`SpoolSummary`] for larger outputs.
#[must_use]
pub fn summarize_for_spool(raw: &str, short_ref: &str) -> SpoolDecision {
    if raw.len() <= SPOOL_THRESHOLD_BYTES {
        return SpoolDecision::Inline;
    }

    let spool_ref = sanitize_spool_ref(Some(short_ref));
    let total_bytes = raw.len();
    let total_lines = count_lines(raw);

    let head_limit = head_line_boundary(raw, SPOOL_HEAD_LINES).min(SPOOL_HALF_MAX_BYTES);
    let head_end = floor_char_boundary(raw, head_limit);
    let head_raw = &raw[..head_end];

    let rem = &raw[head_end..];
    let tail_line_start = tail_line_boundary(rem, SPOOL_TAIL_LINES);
    let tail_byte_floor = rem.len().saturating_sub(SPOOL_HALF_MAX_BYTES);
    let tail_start = ceil_char_boundary(rem, tail_line_start.max(tail_byte_floor));

    let omitted_slice = &rem[..tail_start];
    let omitted_bytes = omitted_slice.len();
    let omitted_lines = count_lines(omitted_slice);
    let tail_raw = &rem[tail_start..];

    let head_display = head_raw.strip_suffix('\n').unwrap_or(head_raw);
    let tail_display = tail_raw.strip_prefix('\n').unwrap_or(tail_raw);
    let banner = format!(
        "... [omitted {omitted_lines} lines / {omitted_bytes} bytes; total {total_lines} lines, {total_bytes} bytes; spool={spool_ref}] ..."
    );

    let mut text = format!("{head_display}\n{banner}\n{tail_display}");
    if text.len() > SPOOL_SUMMARY_MAX_BYTES {
        text.truncate(floor_char_boundary(&text, SPOOL_SUMMARY_MAX_BYTES));
    }

    SpoolDecision::Spooled(SpoolSummary {
        text,
        total_lines,
        total_bytes,
        omitted_lines,
        omitted_bytes,
        spool_ref,
    })
}

fn format_mask_placeholder(candidate: &MaskCandidate) -> String {
    let tool = sanitize_tool_name(&candidate.tool_name);
    let target = sanitize_target_label(&candidate.target_label);
    let lines = count_lines(&candidate.raw_text);
    let ref_tag = sanitize_spool_ref(candidate.spool_ref.as_deref());
    if target.is_empty() {
        format!("[masked: {tool}, {lines} lines, spool={ref_tag}]")
    } else {
        format!("[masked: {tool} {target}, {lines} lines, spool={ref_tag}]")
    }
}

fn sanitize_tool_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() || is_zero_width_or_bidi(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_TOOL_NAME_BYTES {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "tool".to_owned()
    } else {
        out
    }
}

fn sanitize_target_label(raw: &str) -> String {
    let normalized = collapse_leading_slashes(raw.trim());
    let home_stripped = strip_host_home_prefixes(normalized);
    let mut cleaned = String::with_capacity(home_stripped.len().min(MAX_TARGET_LABEL_BYTES));
    let mut prev_space = false;
    for ch in home_stripped.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' || ch == ' ' {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if !ch.is_control() && !is_zero_width_or_bidi(ch) {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let stripped = strip_absolute_prefix(cleaned.trim());
    let end = floor_char_boundary(stripped, MAX_TARGET_LABEL_BYTES);
    stripped[..end].trim_end().to_owned()
}

fn collapse_leading_slashes(s: &str) -> &str {
    if s.starts_with("//") {
        let rest = s.trim_start_matches('/');
        let keep = s.len().saturating_sub(rest.len()).saturating_sub(1);
        &s[keep..]
    } else {
        s
    }
}

fn strip_absolute_prefix(s: &str) -> &str {
    let bytes = s.as_bytes();
    if s.starts_with("/Users/") || s.starts_with("/home/") {
        return "<home>";
    }
    if bytes.len() >= 9
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
        && bytes[3..8].eq_ignore_ascii_case(b"users")
        && (bytes[8] == b'\\' || bytes[8] == b'/')
    {
        return match s[9..].find(['/', '\\']) {
            Some(pos) => s[9 + pos + 1..].trim_start_matches(['/', '\\']),
            None => "<home>",
        };
    }
    let after_drive = if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if s[2..].starts_with("<home>") {
            return &s[2..];
        }
        if bytes[2] == b'\\' || bytes[2] == b'/' {
            &s[3..]
        } else {
            s
        }
    } else {
        s
    };
    after_drive.trim_start_matches(['/', '\\'])
}

fn sanitize_spool_ref(raw: Option<&str>) -> String {
    match raw {
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()) => {
            s[..s.len().min(MAX_SPOOL_REF_HEX_LEN)].to_ascii_lowercase()
        }
        _ => "inline".to_owned(),
    }
}

fn count_lines(text: &str) -> usize {
    text.lines().count()
}

fn head_line_boundary(text: &str, max_lines: usize) -> usize {
    let mut lines_seen = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            lines_seen += 1;
            if lines_seen >= max_lines {
                return idx + 1;
            }
        }
    }
    text.len()
}

fn tail_line_boundary(rem: &str, max_lines: usize) -> usize {
    let bytes = rem.as_bytes();
    let search_end = if bytes.last() == Some(&b'\n') {
        bytes.len().saturating_sub(1)
    } else {
        bytes.len()
    };
    let mut newlines_seen = 0usize;
    for idx in (0..search_end).rev() {
        if bytes[idx] == b'\n' {
            newlines_seen += 1;
            if newlines_seen >= max_lines {
                return idx + 1;
            }
        }
    }
    0
}

fn floor_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}
