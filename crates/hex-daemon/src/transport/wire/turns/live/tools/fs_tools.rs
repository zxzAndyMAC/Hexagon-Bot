//! Read-only DirectLlm workspace primitives: `read_file` and `grep_files`.
//!
//! Enforces `PrivacyShield` (fail-closed on corrupt `.hexignore` + built-in secret patterns),
//! `O_NOFOLLOW` segment-by-segment FD traversal, `nlink == 1` regular-file verification,
//! bounded reads (`take`), output size caps, zero-ReDoS linear search/glob, and `SecretRedactor`
//! with active HTTP `self.secret` canary registration.

use super::{ToolExecCtx, check_ancestors_and_file, sanitize_for_model};
use crate::transport::wire::w3_work::files;
use hex_agent::live::ToolCallExecution;
use hex_core::{PrivacyShield, is_index_noise_dir, patch_engine::format_hashline};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    time::{Duration, Instant},
};

pub const READ_MAX_LINES: usize = 400;
pub const READ_MAX_BYTES: usize = 32 * 1024;
const READ_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

pub const GREP_MAX_FILES: usize = 2_000;
pub const GREP_MAX_FILE_BYTES: u64 = 1_048_576;
pub const GREP_MAX_MATCHES: usize = 100;
pub const GREP_MAX_OUTPUT_BYTES: usize = 16 * 1024;
pub const GREP_DEADLINE: Duration = Duration::from_secs(2);
const GREP_MAX_DEPTH: usize = 16;
const GREP_MAX_GLOB_LEN: usize = 128;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadFileArgs {
    rel_path: String,
    #[serde(default)]
    start_line: Option<u64>,
    #[serde(default)]
    line_count: Option<u64>,
    #[serde(default)]
    with_hashline: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrepFilesArgs {
    query: String,
    #[serde(default)]
    rel_dir: Option<String>,
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    max_results: Option<u64>,
}

pub(super) fn execute_read_file(ctx: &ToolExecCtx<'_>, args: &Value) -> ToolCallExecution {
    match read_file_inner(ctx, args) {
        Ok(content) => ToolCallExecution {
            content,
            is_error: false,
        },
        Err(msg) => ToolCallExecution {
            content: msg,
            is_error: true,
        },
    }
}

fn read_file_inner(ctx: &ToolExecCtx<'_>, args: &Value) -> std::result::Result<String, String> {
    let parsed: ReadFileArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid read_file arguments".to_owned())?;
    files::validate_rel_path(&parsed.rel_path)
        .map_err(|_| "Invalid or unsafe relative path".to_owned())?;
    let shield = ctx
        .root
        .shield()
        .map_err(|_| "Workspace root verification failed".to_owned())?;
    check_ancestors_and_file(&shield, &parsed.rel_path, false)?;

    let (parent_fd, file_name) = ctx
        .root
        .parent(&parsed.rel_path)
        .map_err(|_| "Blocked or inaccessible parent path".to_owned())?;
    let fd = openat(
        &parent_fd,
        file_name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| match e {
        Errno::ENOENT => "File not found".to_owned(),
        Errno::ELOOP => "Refused to follow symlink".to_owned(),
        _ => "Cannot open file".to_owned(),
    })?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(|_| "Cannot stat file".to_owned())?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err("Refused non-regular or hardlinked file".to_owned());
    }
    if meta.len() > READ_MAX_FILE_BYTES {
        return Err("File exceeds 2 MiB safe read cap".to_owned());
    }

    let start_line = parsed.start_line.unwrap_or(1).max(1) as usize;
    let max_lines = parsed
        .line_count
        .map(|n| (n as usize).clamp(1, READ_MAX_LINES))
        .unwrap_or(READ_MAX_LINES);

    let mut raw_bytes = Vec::new();
    (&file)
        .take(READ_MAX_FILE_BYTES + 1)
        .read_to_end(&mut raw_bytes)
        .map_err(|_| "Failed to read file".to_owned())?;
    if raw_bytes.len() as u64 > READ_MAX_FILE_BYTES {
        return Err("File exceeds 2 MiB safe read cap".to_owned());
    }
    let text = String::from_utf8(raw_bytes).map_err(|_| "File is not valid UTF-8".to_owned())?;

    let mut out = String::new();
    let mut emitted = 0usize;
    let mut truncated_bytes = false;
    let mut truncated_lines = false;
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if line_no < start_line {
            continue;
        }
        if emitted >= max_lines {
            truncated_lines = true;
            break;
        }
        let formatted = if parsed.with_hashline {
            format_hashline(line_no, line)
        } else {
            line.to_owned()
        };
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + formatted.len() > READ_MAX_BYTES {
            let rem = READ_MAX_BYTES.saturating_sub(out.len() + sep);
            if rem > 0 {
                if sep == 1 {
                    out.push('\n');
                }
                let cut = formatted.floor_char_boundary(rem);
                out.push_str(&formatted[..cut]);
            }
            truncated_bytes = true;
            break;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(&formatted);
        emitted += 1;
    }

    let safe = sanitize_for_model(&out, ctx.secret);
    let mut final_out = if safe.len() > READ_MAX_BYTES {
        safe[..safe.floor_char_boundary(READ_MAX_BYTES)].to_owned()
    } else {
        safe
    };
    if (truncated_lines || truncated_bytes) && final_out.len() + 32 <= READ_MAX_BYTES {
        final_out.push_str("\n[truncated]");
    }
    Ok(final_out)
}

pub(super) fn execute_grep_files(ctx: &ToolExecCtx<'_>, args: &Value) -> ToolCallExecution {
    match grep_files_inner(ctx, args) {
        Ok(content) => ToolCallExecution {
            content,
            is_error: false,
        },
        Err(msg) => ToolCallExecution {
            content: msg,
            is_error: true,
        },
    }
}

struct GrepState<'a> {
    query: &'a str,
    glob: Option<&'a str>,
    shield: &'a PrivacyShield,
    secret: &'a [u8],
    max_matches: usize,
    deadline: Instant,
    files_scanned: usize,
    matches: usize,
    truncated: bool,
    output: String,
}

fn grep_files_inner(ctx: &ToolExecCtx<'_>, args: &Value) -> std::result::Result<String, String> {
    let parsed: GrepFilesArgs = serde_json::from_value(args.clone())
        .map_err(|_| "Invalid grep_files arguments".to_owned())?;
    if parsed.query.is_empty()
        || parsed.query.len() > 256
        || parsed.query.chars().any(|c| c.is_control())
    {
        return Err("Invalid grep query".to_owned());
    }
    if let Some(g) = &parsed.glob
        && (g.is_empty() || g.len() > GREP_MAX_GLOB_LEN || g.chars().any(|c| c.is_control()))
    {
        return Err("Invalid glob pattern".to_owned());
    }
    let shield = ctx
        .root
        .shield()
        .map_err(|_| "Workspace root verification failed".to_owned())?;
    if matches!(shield.state(), hex_core::HexignoreState::Error { .. }) {
        return Err("PrivacyShield fail-closed: invalid .hexignore".to_owned());
    }
    let rel_dir = parsed
        .rel_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".");
    if let Some(dir) = rel_dir {
        files::validate_rel_path(dir).map_err(|_| "Invalid rel_dir".to_owned())?;
        check_ancestors_and_file(&shield, dir, true)?;
    }
    let start_fd = ctx
        .root
        .dir(rel_dir)
        .map_err(|_| "Directory not found or forbidden".to_owned())?;

    let max_matches = parsed
        .max_results
        .map(|n| (n as usize).clamp(1, GREP_MAX_MATCHES))
        .unwrap_or(GREP_MAX_MATCHES);

    let mut state = GrepState {
        query: &parsed.query,
        glob: parsed.glob.as_deref(),
        shield: &shield,
        secret: ctx.secret,
        max_matches,
        deadline: Instant::now() + GREP_DEADLINE,
        files_scanned: 0,
        matches: 0,
        truncated: false,
        output: String::new(),
    };
    walk_grep(&start_fd, rel_dir.unwrap_or(""), 0, &mut state);
    if state.output.is_empty() {
        return Ok("No matches found.".to_owned());
    }
    if state.truncated && state.output.len() + 32 <= GREP_MAX_OUTPUT_BYTES {
        state.output.push_str("\n[grep truncated]");
    }
    Ok(state.output)
}

fn walk_grep(dir: &File, prefix: &str, depth: usize, st: &mut GrepState<'_>) {
    if depth > GREP_MAX_DEPTH
        || st.truncated
        || st.files_scanned >= GREP_MAX_FILES
        || st.matches >= st.max_matches
        || Instant::now() >= st.deadline
    {
        st.truncated = true;
        return;
    }
    let Ok(mut reader) = Dir::openat(
        dir,
        ".",
        OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) else {
        return;
    };
    let mut names = Vec::new();
    for entry in reader.iter() {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | "..") {
            continue;
        }
        names.push(name.to_owned());
    }
    names.sort();

    for name in names {
        if st.truncated
            || st.files_scanned >= GREP_MAX_FILES
            || st.matches >= st.max_matches
            || Instant::now() >= st.deadline
        {
            st.truncated = true;
            return;
        }
        let Ok(meta) = fstatat(dir, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) else {
            continue;
        };
        let kind = SFlag::from_bits_truncate(meta.st_mode) & SFlag::S_IFMT;
        let is_dir = kind == SFlag::S_IFDIR;
        if !is_dir && (kind != SFlag::S_IFREG || meta.st_nlink != 1) {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if !st.shield.evaluate(&rel, is_dir).is_allowed() {
            continue;
        }
        if is_dir {
            if is_index_noise_dir(&name) || depth >= GREP_MAX_DEPTH {
                continue;
            }
            if let Ok(sub_fd) = openat(
                dir,
                name.as_str(),
                OFlag::O_RDONLY
                    | OFlag::O_DIRECTORY
                    | OFlag::O_NOFOLLOW
                    | OFlag::O_NONBLOCK
                    | OFlag::O_CLOEXEC,
                Mode::empty(),
            ) {
                walk_grep(&File::from(sub_fd), &rel, depth + 1, st);
            }
            continue;
        }
        if let Some(pat) = st.glob
            && !linear_glob_match(pat, &rel)
            && !linear_glob_match(pat, &name)
        {
            continue;
        }
        st.files_scanned += 1;
        grep_single_file(dir, &name, &rel, st);
    }
}

fn grep_single_file(dir: &File, name: &str, rel: &str, st: &mut GrepState<'_>) {
    let Ok(fd) = openat(
        dir,
        name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) else {
        return;
    };
    let file = File::from(fd);
    let Ok(meta) = file.metadata() else { return };
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > GREP_MAX_FILE_BYTES {
        return;
    }
    let reader = BufReader::new((&file).take(GREP_MAX_FILE_BYTES + 1));
    let mut read_bytes = 0u64;
    for (idx, line_res) in reader.lines().enumerate() {
        if Instant::now() >= st.deadline || st.matches >= st.max_matches {
            st.truncated = true;
            return;
        }
        let Ok(line) = line_res else { return };
        read_bytes = read_bytes.saturating_add(line.len() as u64 + 1);
        if read_bytes > GREP_MAX_FILE_BYTES {
            return;
        }
        if !line.contains(st.query) {
            continue;
        }
        let snippet = sanitize_for_model(&line, st.secret);
        let entry = format!("{}:{}:{}\n", rel, idx + 1, snippet);
        if st.output.len() + entry.len() > GREP_MAX_OUTPUT_BYTES {
            st.truncated = true;
            return;
        }
        st.output.push_str(&entry);
        st.matches += 1;
    }
}

/// Non-backtracking iterative linear wildcard matcher (`*` and `?` only; zero ReDoS).
pub fn linear_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}
