//! Strictly read-only bounded workspace prestudy (`<= 64` files, `<= 16K` tokens, `<= 15s`).
//! Enforces `O_NOFOLLOW` root FD traversal, `.hexignore` `PrivacyShield`, and `SecretRedactor`.

use crate::{Error, Result};
use hex_agent::live::TurnCancel;
use hex_core::{
    HexignoreState, MAX_HEXIGNORE_BYTES, PrivacyShield, SecretRedactor, is_index_noise_dir,
};
use hex_protocol::{HIRING_PRESTUDY_TIMEOUT_SECS, PreStudyStatus};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};

pub const MAX_PRESTUDY_FILES: usize = 64;
pub const MAX_PRESTUDY_TOKENS: u32 = 16_000;
const MAX_SINGLE_FILE_BYTES: u64 = 16 * 1024;
const MAX_SCAN_DEPTH: usize = 5;
const MAX_DISCOVERED_ENTRIES: usize = 4_096;

pub(crate) struct PreStudyReport {
    pub status: PreStudyStatus,
    pub capsule_body: String,
    pub summary: String,
}

#[derive(Clone, Eq, PartialEq)]
struct CandidateFile {
    priority: u8,
    rel_path: String,
}

impl Ord for CandidateFile {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| self.rel_path.cmp(&other.rel_path))
    }
}

impl PartialOrd for CandidateFile {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Scans an already 5-gate authorized canonical workspace directory read-only.
pub(crate) fn scan_workspace(
    workspace_path: &Path,
    cancel: &TurnCancel,
    deadline_override: Option<Duration>,
) -> Result<PreStudyReport> {
    let deadline = deadline_override
        .unwrap_or_else(|| Duration::from_secs(u64::from(HIRING_PRESTUDY_TIMEOUT_SECS)));
    let started = Instant::now();
    let root_fd = open_dir_nofollow(workspace_path)?;
    let shield = load_hexignore(&root_fd);
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }

    let mut scan = ScanCtx {
        shield: &shield,
        started,
        deadline,
        cancel,
        out: Vec::new(),
        hit_cap: false,
    };
    collect_files(&root_fd, "", 0, &mut scan)?;
    let mut discovered = scan.out;
    let hit_discovery_cap = scan.hit_cap;

    if discovered.is_empty() {
        return Ok(PreStudyReport {
            status: PreStudyStatus::EmptyWorkspace,
            capsule_body: "Workspace is empty; proceeding directly with role-intent interview."
                .into(),
            summary: "Empty workspace (0 readable files)".into(),
        });
    }

    discovered.sort();
    let total_seen = discovered.len() as u32;
    let redactor = SecretRedactor::new();
    let mut capsule = String::from("# Workspace Pre-Study Capsule\n");
    let mut scanned = 0u32;
    let mut used_tokens = estimate_tokens(&capsule);
    let mut truncated = hit_discovery_cap;

    for entry in &discovered {
        if cancel.is_cancelled() {
            return Err(Error::Stopped);
        }
        if started.elapsed() >= deadline || (scanned as usize) >= MAX_PRESTUDY_FILES {
            truncated = true;
            break;
        }
        let Some(content) = read_regular_utf8(&root_fd, &entry.rel_path)? else {
            continue;
        };
        let sanitized = if redactor.inspect(&content).is_ok() {
            content
        } else {
            let redacted = redactor.redact_for_diagnostic(&content);
            if redactor.inspect(&redacted).is_err() {
                continue;
            }
            redacted
        };
        let section = format!("\n## {}\n{}\n", entry.rel_path, sanitized.trim());
        let sec_tokens = estimate_tokens(&section);
        if used_tokens.saturating_add(sec_tokens) > MAX_PRESTUDY_TOKENS {
            let remaining = MAX_PRESTUDY_TOKENS.saturating_sub(used_tokens);
            if remaining > 64 {
                let budget_bytes = (remaining as usize).saturating_mul(2);
                let end = section.floor_char_boundary(section.len().min(budget_bytes));
                let partial = &section[..end];
                if redactor.inspect(partial).is_ok() {
                    capsule.push_str(partial);
                    used_tokens = used_tokens.saturating_add(estimate_tokens(partial));
                    scanned = scanned.saturating_add(1);
                }
            }
            truncated = true;
            break;
        }
        capsule.push_str(&section);
        used_tokens = used_tokens.saturating_add(sec_tokens);
        scanned = scanned.saturating_add(1);
    }

    if redactor.inspect(&capsule).is_err() {
        capsule = redactor.redact_for_diagnostic(&capsule);
    }
    let status = if truncated || scanned < total_seen {
        PreStudyStatus::Truncated {
            scanned,
            total_seen,
        }
    } else {
        PreStudyStatus::Completed {
            scanned_files: scanned,
            estimated_tokens: used_tokens,
        }
    };
    let summary = match &status {
        PreStudyStatus::Completed {
            scanned_files,
            estimated_tokens,
        } => format!("Studied {scanned_files} files (~{estimated_tokens} tokens)"),
        PreStudyStatus::Truncated {
            scanned,
            total_seen,
        } => format!("Studied {scanned}/{total_seen} priority files (bounded <=16K tokens)"),
        _ => "Workspace pre-study finished".into(),
    };
    Ok(PreStudyReport {
        status,
        capsule_body: capsule,
        summary,
    })
}

fn open_dir_nofollow(path: &Path) -> Result<File> {
    let mut dir = File::open("/")?;
    for part in path.strip_prefix("/").map_err(|_| Error::Denied)?.iter() {
        let name = part.to_str().ok_or(Error::Denied)?;
        let fd = openat(
            &dir,
            name,
            OFlag::O_RDONLY
                | OFlag::O_DIRECTORY
                | OFlag::O_NOFOLLOW
                | OFlag::O_NONBLOCK
                | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| Error::Denied)?;
        dir = File::from(fd);
    }
    Ok(dir)
}

fn load_hexignore(root_fd: &File) -> PrivacyShield {
    let fd = match openat(
        root_fd,
        ".hexignore",
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return PrivacyShield::absent(),
        Err(_) => return PrivacyShield::fail_closed("blocked unsafe .hexignore"),
    };
    let file = File::from(fd);
    let Ok(meta) = file.metadata() else {
        return PrivacyShield::fail_closed("failed to stat .hexignore");
    };
    if !meta.is_file() || meta.nlink() != 1 {
        return PrivacyShield::fail_closed("non-regular or hardlinked .hexignore");
    }
    let mut bytes = Vec::new();
    if (&file)
        .take(MAX_HEXIGNORE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return PrivacyShield::fail_closed("failed to read .hexignore");
    }
    PrivacyShield::from_hexignore_bytes(&bytes)
        .unwrap_or_else(|err| PrivacyShield::fail_closed(err.to_string()))
}

struct ScanCtx<'a> {
    shield: &'a PrivacyShield,
    started: Instant,
    deadline: Duration,
    cancel: &'a TurnCancel,
    out: Vec<CandidateFile>,
    hit_cap: bool,
}

fn collect_files(dir: &File, prefix: &str, depth: usize, ctx: &mut ScanCtx<'_>) -> Result<()> {
    if ctx.cancel.is_cancelled() {
        return Err(Error::Stopped);
    }
    if ctx.started.elapsed() >= ctx.deadline || ctx.out.len() >= MAX_DISCOVERED_ENTRIES {
        ctx.hit_cap = true;
        return Ok(());
    }
    let Ok(mut reader) = Dir::openat(
        dir,
        ".",
        OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) else {
        return Ok(());
    };
    let mut names = Vec::new();
    for entry in reader.iter() {
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | ".." | ".git") {
            continue;
        }
        names.push(name.to_owned());
    }
    names.sort();

    for name in names {
        if ctx.cancel.is_cancelled() {
            return Err(Error::Stopped);
        }
        if ctx.started.elapsed() >= ctx.deadline || ctx.out.len() >= MAX_DISCOVERED_ENTRIES {
            ctx.hit_cap = true;
            return Ok(());
        }
        let Ok(st) = fstatat(dir, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) else {
            continue;
        };
        let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
        let is_dir = kind == SFlag::S_IFDIR;
        if !is_dir && (kind != SFlag::S_IFREG || st.st_nlink != 1) {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if !ctx.shield.evaluate(&rel, is_dir).is_allowed() {
            continue;
        }
        if is_dir {
            if depth < MAX_SCAN_DEPTH
                && !is_index_noise_dir(&name)
                && let Ok(sub_fd) = openat(
                    dir,
                    name.as_str(),
                    OFlag::O_RDONLY
                        | OFlag::O_DIRECTORY
                        | OFlag::O_NOFOLLOW
                        | OFlag::O_NONBLOCK
                        | OFlag::O_CLOEXEC,
                    Mode::empty(),
                )
            {
                let sub = File::from(sub_fd);
                collect_files(&sub, &rel, depth + 1, ctx)?;
            }
        } else if let Some(priority) = file_priority(&rel, &name) {
            ctx.out.push(CandidateFile {
                priority,
                rel_path: rel,
            });
        }
    }
    Ok(())
}

fn file_priority(rel: &str, name: &str) -> Option<u8> {
    const MANIFESTS: &[&str] = &[
        "README.md",
        "AGENTS.md",
        "CLAUDE.md",
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "go.mod",
        "Makefile",
    ];
    const EXTS: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "py", "go", "swift", "m", "sql", "md", "toml", "json",
        "yaml", "yml",
    ];
    if MANIFESTS.contains(&name) {
        return Some(0);
    }
    if rel.starts_with("docs/") && name.ends_with(".md") {
        return Some(1);
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e)?;
    EXTS.contains(&ext).then_some(2)
}

fn read_regular_utf8(root_fd: &File, rel_path: &str) -> Result<Option<String>> {
    let mut parts = rel_path.split('/').peekable();
    let mut cur = root_fd.try_clone()?;
    while let Some(part) = parts.next() {
        let is_last = parts.peek().is_none();
        let flags = if is_last {
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC
        } else {
            OFlag::O_RDONLY
                | OFlag::O_DIRECTORY
                | OFlag::O_NOFOLLOW
                | OFlag::O_NONBLOCK
                | OFlag::O_CLOEXEC
        };
        let Ok(fd) = openat(&cur, part, flags, Mode::empty()) else {
            return Ok(None);
        };
        cur = File::from(fd);
    }
    let meta = cur.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() == 0 {
        return Ok(None);
    }
    let mut buf = Vec::new();
    cur.take(MAX_SINGLE_FILE_BYTES).read_to_end(&mut buf)?;
    if buf.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8(buf).ok())
}

fn estimate_tokens(text: &str) -> u32 {
    text.chars()
        .map(|c| if c.is_ascii() { 1u32 } else { 4u32 })
        .fold(0u32, u32::saturating_add)
        .div_ceil(4)
}

pub(crate) fn resolve_for_session(
    auth_path: Option<&Path>,
    has_workspaces: bool,
    cancel: &TurnCancel,
) -> Result<(PreStudyStatus, Option<String>, Option<String>)> {
    if let Some(path) = auth_path {
        let r = scan_workspace(path, cancel, None)?;
        Ok((r.status, Some(r.summary), Some(r.capsule_body)))
    } else if !has_workspaces {
        Ok((PreStudyStatus::SkippedNoWorkspace, None, None))
    } else {
        Ok((PreStudyStatus::SkippedNotSelected, None, None))
    }
}

pub(crate) fn validate_role_intent(raw: String) -> Result<String> {
    let role = raw.trim().to_owned();
    if role.is_empty()
        || role.len() > hex_protocol::MAX_HIRING_ROLE_INTENT_BYTES
        || role.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(Error::Invalid);
    }
    Ok(role)
}

pub(crate) fn validate_opt_text(s: Option<&str>, max: usize) -> Result<()> {
    if let Some(v) = s
        && (v.len() > max || v.chars().any(|c| c.is_control() && c != '\n'))
    {
        return Err(Error::Invalid);
    }
    Ok(())
}
