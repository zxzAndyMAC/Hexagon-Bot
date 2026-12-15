//! Unified diff parser converting Shadow Git output into wire `DiffFileEntry`
//! records paired 1-to-1 with `hex_core::patch_engine::PatchHunk` entries.

use hex_core::patch_engine::PatchHunk;
use hex_protocol::{DiffFileEntry, DiffHunk, DiffLine, DiffLineKind};

/// Parsed file diff pairing wire presentation hunks with exact reverse-patch hunks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedFileDiff {
    pub entry: DiffFileEntry,
    pub patch_hunks: Vec<PatchHunk>,
}

struct HunkBuilder {
    header: String,
    old_start: u32,
    cur_old: u32,
    cur_new: u32,
    lines: Vec<DiffLine>,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
}

struct FileBuilder {
    rel_path: String,
    binary: bool,
    added_lines: u32,
    removed_lines: u32,
    hunks: Vec<DiffHunk>,
    patch_hunks: Vec<PatchHunk>,
    active_hunk: Option<HunkBuilder>,
}

impl FileBuilder {
    fn new(rel_path: String) -> Self {
        Self {
            rel_path,
            binary: false,
            added_lines: 0,
            removed_lines: 0,
            hunks: Vec::new(),
            patch_hunks: Vec::new(),
            active_hunk: None,
        }
    }

    fn flush_hunk(&mut self, turn_id: &str) {
        let Some(hunk) = self.active_hunk.take() else {
            return;
        };
        let hunk_index = self.hunks.len();
        self.hunks.push(DiffHunk {
            hunk_id: format!("{turn_id}:{}:{hunk_index}", self.rel_path),
            header: hunk.header,
            lines: hunk.lines,
        });
        self.patch_hunks.push(PatchHunk {
            old_start_hint: Some(hunk.old_start.max(1) as usize),
            old_lines: hunk.old_lines,
            new_lines: hunk.new_lines,
            anchor_hashes: Vec::new(),
        });
    }

    fn finish(mut self, turn_id: &str) -> Option<ParsedFileDiff> {
        self.flush_hunk(turn_id);
        if self.rel_path.is_empty() {
            return None;
        }
        if self.binary {
            self.hunks.clear();
            self.patch_hunks.clear();
            self.added_lines = 0;
            self.removed_lines = 0;
        }
        Some(ParsedFileDiff {
            entry: DiffFileEntry {
                relative_path: self.rel_path,
                added_lines: self.added_lines,
                removed_lines: self.removed_lines,
                binary: self.binary,
                hunks: self.hunks,
                current_sha256: None,
            },
            patch_hunks: self.patch_hunks,
        })
    }
}

/// Parses `git diff --no-ext-diff --no-textconv --unified=3 --no-renames` output.
#[must_use]
pub fn parse_unified_diff(turn_id: &str, diff_text: &str) -> Vec<ParsedFileDiff> {
    let mut files = Vec::new();
    let mut current: Option<FileBuilder> = None;

    for raw_line in diff_text.split('\n') {
        if raw_line.starts_with("diff --git ") {
            if let Some(prev) = current.take()
                && let Some(parsed) = prev.finish(turn_id)
            {
                files.push(parsed);
            }
            let guessed = parse_diff_git_path(raw_line).unwrap_or_default();
            current = Some(FileBuilder::new(guessed));
            continue;
        }

        let Some(file) = current.as_mut() else {
            continue;
        };

        if raw_line.starts_with("@@ ")
            && let Some((old_start, new_start)) = parse_hunk_header(raw_line)
        {
            file.flush_hunk(turn_id);
            file.active_hunk = Some(HunkBuilder {
                header: raw_line.strip_suffix('\r').unwrap_or(raw_line).to_owned(),
                old_start,
                cur_old: old_start,
                cur_new: new_start,
                lines: Vec::new(),
                old_lines: Vec::new(),
                new_lines: Vec::new(),
            });
            continue;
        }

        if let Some(hunk) = file.active_hunk.as_mut() {
            if raw_line.starts_with("\\ No newline at end of file") || raw_line.is_empty() {
                continue;
            }
            if let Some(body) = raw_line.strip_prefix(' ') {
                let text = body.strip_suffix('\r').unwrap_or(body).to_owned();
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(hunk.cur_old),
                    new_line: Some(hunk.cur_new),
                    text: text.clone(),
                });
                hunk.old_lines.push(text.clone());
                hunk.new_lines.push(text);
                hunk.cur_old = hunk.cur_old.saturating_add(1);
                hunk.cur_new = hunk.cur_new.saturating_add(1);
            } else if let Some(body) = raw_line.strip_prefix('-') {
                let text = body.strip_suffix('\r').unwrap_or(body).to_owned();
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    old_line: Some(hunk.cur_old),
                    new_line: None,
                    text: text.clone(),
                });
                hunk.old_lines.push(text);
                hunk.cur_old = hunk.cur_old.saturating_add(1);
                file.removed_lines = file.removed_lines.saturating_add(1);
            } else if let Some(body) = raw_line.strip_prefix('+') {
                let text = body.strip_suffix('\r').unwrap_or(body).to_owned();
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(hunk.cur_new),
                    text: text.clone(),
                });
                hunk.new_lines.push(text);
                hunk.cur_new = hunk.cur_new.saturating_add(1);
                file.added_lines = file.added_lines.saturating_add(1);
            }
            continue;
        }

        let trimmed = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(path) = trimmed.strip_prefix("+++ b/") {
            file.rel_path = path.to_owned();
        } else if let Some(path) = trimmed.strip_prefix("--- a/")
            && file.rel_path.is_empty()
        {
            file.rel_path = path.to_owned();
        } else if trimmed.starts_with("Binary files ") || trimmed == "GIT binary patch" {
            file.binary = true;
        }
    }

    if let Some(last) = current
        && let Some(parsed) = last.finish(turn_id)
    {
        files.push(parsed);
    }

    files
}

/// Converts a wire [`DiffHunk`] (e.g. from `w3_edits` fallback) into a [`PatchHunk`].
#[must_use]
pub fn patch_hunk_from_diff_hunk(hunk: &DiffHunk) -> PatchHunk {
    let mut old_lines = Vec::new();
    let mut new_lines = Vec::new();
    let mut old_start_hint = None;

    for line in &hunk.lines {
        let normalized = line
            .text
            .strip_suffix('\r')
            .unwrap_or(&line.text)
            .to_owned();
        match line.kind {
            DiffLineKind::Context => {
                if old_start_hint.is_none() {
                    old_start_hint = line.old_line.map(|n| n as usize);
                }
                old_lines.push(normalized.clone());
                new_lines.push(normalized);
            }
            DiffLineKind::Removed => {
                if old_start_hint.is_none() {
                    old_start_hint = line.old_line.map(|n| n as usize);
                }
                old_lines.push(normalized);
            }
            DiffLineKind::Added => {
                new_lines.push(normalized);
            }
        }
    }

    PatchHunk {
        old_start_hint,
        old_lines,
        new_lines,
        anchor_hashes: Vec::new(),
    }
}

fn parse_diff_git_path(line: &str) -> Option<String> {
    let trimmed = line.strip_suffix('\r').unwrap_or(line);
    let rest = trimmed.strip_prefix("diff --git a/")?;
    if rest.len() < 5 || !(rest.len() - 3).is_multiple_of(2) {
        return None;
    }
    let mid = (rest.len() - 3) / 2;
    if !rest.is_char_boundary(mid) || !rest.is_char_boundary(mid + 3) {
        return None;
    }
    if &rest[mid..mid + 3] == " b/" && rest[..mid] == rest[mid + 3..] {
        Some(rest[..mid].to_owned())
    } else {
        None
    }
}

fn parse_hunk_header(header: &str) -> Option<(u32, u32)> {
    let trimmed = header.strip_suffix('\r').unwrap_or(header);
    let rest = trimmed.strip_prefix("@@ -")?;
    let (old_spec, after_old) = rest.split_once(" +")?;
    let (new_spec, _) = after_old.split_once(" @@")?;
    let old_start = old_spec.split(',').next()?.parse::<u32>().ok()?;
    let new_start = new_spec.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}
