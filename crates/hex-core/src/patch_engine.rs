//! Pure zero-dependency four-level patch engine with fail-closed ambiguity checks,
//! optional hashline anchors, CRLF/LF preservation, and strict L1 single-hunk revert.

mod batch;
pub use batch::*;

use core::fmt;

const MAX_AMBIGUOUS_REPORTED_LINES: usize = 8;

const MATCH_LEVELS: [MatchLevel; 4] = [
    MatchLevel::Exact,
    MatchLevel::TrimEnd,
    MatchLevel::TrimBoth,
    MatchLevel::UnicodeNormalized,
];

/// Progressive matching strictness used while locating a hunk pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchLevel {
    Exact,
    TrimEnd,
    TrimBoth,
    UnicodeNormalized,
}

/// Single replacement hunk targeting a contiguous sequence of lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchHunk {
    pub old_start_hint: Option<usize>,
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
    pub anchor_hashes: Vec<(usize, [u8; 2])>,
}

/// Metadata recording where and how a hunk was applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedHunk {
    pub hunk_index: usize,
    pub start_line: usize,
    pub match_level: MatchLevel,
}

/// Successful result of atomic multi-hunk patch application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchApplyResult {
    pub content: String,
    pub applied_hunks: Vec<AppliedHunk>,
}

/// Fail-closed error returned by patch location, application, or revert operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchError {
    EmptyPattern,
    NoMatch {
        hunk_index: usize,
    },
    AmbiguousMatch {
        hunk_index: usize,
        level: MatchLevel,
        match_count: usize,
        first_lines: Vec<usize>,
    },
    HashlineMismatch {
        hunk_index: usize,
        line_index: usize,
    },
    OverlappingHunks {
        first_index: usize,
        second_index: usize,
    },
    RevertConflict {
        hunk_index: usize,
    },
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPattern => f.write_str("patch hunk pattern must not be empty"),
            Self::NoMatch { hunk_index } => write!(f, "patch hunk {hunk_index} did not match"),
            Self::AmbiguousMatch {
                hunk_index,
                level,
                match_count,
                first_lines,
            } => write!(
                f,
                "patch hunk {hunk_index} matched {match_count} sites at {level:?} ({first_lines:?})"
            ),
            Self::HashlineMismatch {
                hunk_index,
                line_index,
            } => {
                write!(
                    f,
                    "patch hunk {hunk_index} anchor mismatch at line {line_index}"
                )
            }
            Self::OverlappingHunks {
                first_index,
                second_index,
            } => {
                write!(f, "patch hunks {first_index} and {second_index} overlap")
            }
            Self::RevertConflict { hunk_index } => {
                write!(f, "patch hunk {hunk_index} revert conflict")
            }
        }
    }
}

impl std::error::Error for PatchError {}

/// Computes the 2-byte SHA-256 prefix digest of `line.trim_end()`.
#[must_use]
pub fn line_hash4(line: &str) -> [u8; 2] {
    let digest = crate::hash::sha256(line.trim_end().as_bytes());
    let bytes = digest.as_bytes();
    [bytes[0], bytes[1]]
}

/// Formats a line with its 1-based line number and 4-hex lowercase [`line_hash4`] tag.
#[must_use]
pub fn format_hashline(line_no_1based: usize, line: &str) -> String {
    let hash = line_hash4(line);
    format!("{line_no_1based}:{:02x}{:02x}|{line}", hash[0], hash[1])
}

/// Normalizes typographic Unicode dashes, curly quotes, and special spaces to ASCII
/// while preserving all other characters (including CJK and emoji), then applies `trim()`.
#[must_use]
pub fn normalize_unicode_ascii(s: &str) -> String {
    let mapped: String = s
        .chars()
        .map(|c| match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{2018}'..='\u{201B}' => '\'',
            '\u{201C}'..='\u{201F}' => '"',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect();
    mapped.trim().to_owned()
}

/// Locates `pattern` within `lines` using strict L1 -> L2 -> L3 -> L4 progression.
pub fn seek_sequence(
    lines: &[&str],
    pattern: &[&str],
    start_hint: Option<usize>,
) -> Result<(usize, MatchLevel), PatchError> {
    locate_hunk(lines, pattern, start_hint, &[], 0)
}

/// Atomically validates and applies all `hunks` against `original`, preserving the
/// document's dominant line ending (`\r\n` vs `\n`) and trailing newline.
pub fn apply_hunks(original: &str, hunks: &[PatchHunk]) -> Result<PatchApplyResult, PatchError> {
    if hunks.is_empty() {
        return Ok(PatchApplyResult {
            content: original.to_owned(),
            applied_hunks: Vec::new(),
        });
    }

    let doc = split_document(original);
    let mut located = Vec::with_capacity(hunks.len());
    for (hunk_index, hunk) in hunks.iter().enumerate() {
        let pattern: Vec<&str> = hunk.old_lines.iter().map(String::as_str).collect();
        let (start, match_level) = locate_hunk(
            &doc.lines,
            &pattern,
            hunk.old_start_hint,
            &hunk.anchor_hashes,
            hunk_index,
        )?;
        located.push((start, start + pattern.len(), hunk_index, match_level));
    }

    located.sort_by_key(|&(start, end, hunk_index, _)| (start, end, hunk_index));
    for pair in located.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(PatchError::OverlappingHunks {
                first_index: pair[0].2,
                second_index: pair[1].2,
            });
        }
    }

    let mut out_lines: Vec<String> = doc.lines.iter().map(|line| (*line).to_owned()).collect();
    for &(start, end, hunk_index, _) in located.iter().rev() {
        out_lines.splice(start..end, hunks[hunk_index].new_lines.iter().cloned());
    }

    let mut applied_hunks: Vec<AppliedHunk> = located
        .iter()
        .map(|&(start, _, hunk_index, match_level)| AppliedHunk {
            hunk_index,
            start_line: start + 1,
            match_level,
        })
        .collect();
    applied_hunks.sort_by_key(|item| item.hunk_index);

    Ok(PatchApplyResult {
        content: doc.join(&out_lines),
        applied_hunks,
    })
}

/// Reverts a single applied hunk using strict L1 [`MatchLevel::Exact`] unique matching only.
pub fn revert_single_hunk(current: &str, hunk: &PatchHunk) -> Result<String, PatchError> {
    let doc = split_document(current);
    let pat_len = hunk.new_lines.len();
    if pat_len == 0 || pat_len > doc.lines.len() {
        return Err(PatchError::RevertConflict { hunk_index: 0 });
    }
    let pattern: Vec<&str> = hunk.new_lines.iter().map(String::as_str).collect();
    let matches = scan_matches_at_level(&doc.lines, &pattern, MatchLevel::Exact);
    if matches.len() != 1 {
        return Err(PatchError::RevertConflict { hunk_index: 0 });
    }
    let mut out_lines: Vec<String> = doc.lines.iter().map(|line| (*line).to_owned()).collect();
    out_lines.splice(
        matches[0]..matches[0] + pat_len,
        hunk.old_lines.iter().cloned(),
    );
    Ok(doc.join(&out_lines))
}

struct SplitDocument<'a> {
    lines: Vec<&'a str>,
    line_ending: &'static str,
    has_trailing_newline: bool,
}

impl SplitDocument<'_> {
    fn join(&self, lines: &[String]) -> String {
        if lines.is_empty() {
            return String::new();
        }
        let mut out = lines.join(self.line_ending);
        if self.has_trailing_newline {
            out.push_str(self.line_ending);
        }
        out
    }
}

fn locate_hunk(
    lines: &[&str],
    pattern: &[&str],
    start_hint: Option<usize>,
    anchor_hashes: &[(usize, [u8; 2])],
    hunk_index: usize,
) -> Result<(usize, MatchLevel), PatchError> {
    if pattern.is_empty() {
        return Err(PatchError::EmptyPattern);
    }
    if pattern.len() > lines.len() {
        return Err(PatchError::NoMatch { hunk_index });
    }

    for level in MATCH_LEVELS {
        let matches = scan_matches_at_level(lines, pattern, level);
        if matches.is_empty() {
            continue;
        }
        let surviving = if anchor_hashes.is_empty() {
            matches
        } else {
            filter_by_anchors(lines, pattern.len(), &matches, anchor_hashes, hunk_index)?
        };
        if surviving.len() == 1 {
            return Ok((surviving[0], level));
        }
        if let Some(target_idx) = start_hint
            .and_then(|hint| hint.checked_sub(1))
            .filter(|idx| surviving.contains(idx))
        {
            return Ok((target_idx, level));
        }
        return Err(PatchError::AmbiguousMatch {
            hunk_index,
            level,
            match_count: surviving.len(),
            first_lines: surviving
                .iter()
                .take(MAX_AMBIGUOUS_REPORTED_LINES)
                .map(|pos| pos + 1)
                .collect(),
        });
    }
    Err(PatchError::NoMatch { hunk_index })
}

fn scan_matches_at_level(lines: &[&str], pattern: &[&str], level: MatchLevel) -> Vec<usize> {
    match level {
        MatchLevel::Exact => scan_by(lines, pattern, |a, b| a == b),
        MatchLevel::TrimEnd => scan_by(lines, pattern, |a, b| a.trim_end() == b.trim_end()),
        MatchLevel::TrimBoth => scan_by(lines, pattern, |a, b| a.trim() == b.trim()),
        MatchLevel::UnicodeNormalized => {
            let norm_pat: Vec<String> = pattern
                .iter()
                .copied()
                .map(normalize_unicode_ascii)
                .collect();
            let norm_lines: Vec<String> =
                lines.iter().copied().map(normalize_unicode_ascii).collect();
            let pat_len = pattern.len();
            (0..=lines.len() - pat_len)
                .filter(|&pos| norm_lines[pos..pos + pat_len] == norm_pat[..])
                .collect()
        }
    }
}

fn scan_by(lines: &[&str], pattern: &[&str], eq: fn(&str, &str) -> bool) -> Vec<usize> {
    let pat_len = pattern.len();
    (0..=lines.len() - pat_len)
        .filter(|&pos| {
            lines[pos..pos + pat_len]
                .iter()
                .zip(pattern)
                .all(|(a, b)| eq(a, b))
        })
        .collect()
}

fn filter_by_anchors(
    lines: &[&str],
    pat_len: usize,
    matches: &[usize],
    anchor_hashes: &[(usize, [u8; 2])],
    hunk_index: usize,
) -> Result<Vec<usize>, PatchError> {
    if let Some(&(rel_idx, _)) = anchor_hashes.iter().find(|&&(idx, _)| idx >= pat_len) {
        return Err(PatchError::HashlineMismatch {
            hunk_index,
            line_index: rel_idx,
        });
    }
    let mut surviving = Vec::new();
    let mut first_fail = None;
    for &pos in matches {
        match anchor_hashes
            .iter()
            .find(|&&(rel_idx, expected)| line_hash4(lines[pos + rel_idx]) != expected)
        {
            None => surviving.push(pos),
            Some(&(rel_idx, _)) => {
                let _ = first_fail.get_or_insert(rel_idx);
            }
        }
    }
    if surviving.is_empty() {
        return Err(PatchError::HashlineMismatch {
            hunk_index,
            line_index: first_fail.unwrap_or(0),
        });
    }
    Ok(surviving)
}

fn split_document(text: &str) -> SplitDocument<'_> {
    if text.is_empty() {
        return SplitDocument {
            lines: Vec::new(),
            line_ending: "\n",
            has_trailing_newline: false,
        };
    }
    let crlf = text.matches("\r\n").count();
    let total_lf = text.bytes().filter(|&b| b == b'\n').count();
    let line_ending = if crlf > total_lf - crlf { "\r\n" } else { "\n" };
    let (body, has_trailing_newline) = if let Some(stripped) = text.strip_suffix("\r\n") {
        (stripped, true)
    } else if let Some(stripped) = text.strip_suffix('\n') {
        (stripped, true)
    } else {
        (text, false)
    };
    let mut lines = Vec::new();
    let mut rest = body;
    while let Some(pos) = rest.find('\n') {
        let raw_line = &rest[..pos];
        lines.push(raw_line.strip_suffix('\r').unwrap_or(raw_line));
        rest = &rest[pos + 1..];
    }
    lines.push(rest);
    SplitDocument {
        lines,
        line_ending,
        has_trailing_newline,
    }
}
