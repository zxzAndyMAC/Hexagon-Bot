//! Safe read-only discovery of custom Markdown slash commands and skill templates
//! across `~/.hexagon/commands`, `~/.claude/commands`, `~/.agents/skills`, and bound workspaces.

use std::{collections::BTreeMap, fs::File, io::Read, os::unix::fs::MetadataExt, path::Path};

use hex_core::{
    PrivacyShield, SecretRedactor,
    slash_commands::{MAX_SLASH_TEMPLATE_BYTES, ParsedSlashCommand, parse_slash_command_markdown},
    strip_host_home_prefixes,
};
use hex_protocol::{AutonomyTier, Sha256Hex, SlashCommandEntry, SlashCommandSource};
use nix::{
    dir::Dir,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};

pub const MAX_COMMANDS_PER_SCOPE: usize = 64;
const MAX_DESC_BYTES: usize = 256;
const MAX_HINT_BYTES: usize = 128;

const DIR_FLAGS: OFlag = OFlag::from_bits_truncate(
    OFlag::O_RDONLY.bits()
        | OFlag::O_DIRECTORY.bits()
        | OFlag::O_NOFOLLOW.bits()
        | OFlag::O_NONBLOCK.bits()
        | OFlag::O_CLOEXEC.bits(),
);
const FILE_FLAGS: OFlag = OFlag::from_bits_truncate(
    OFlag::O_RDONLY.bits()
        | OFlag::O_NOFOLLOW.bits()
        | OFlag::O_NONBLOCK.bits()
        | OFlag::O_CLOEXEC.bits(),
);

#[derive(Clone, Debug)]
pub struct DiscoveredCommand {
    pub entry: SlashCommandEntry,
    pub parsed: ParsedSlashCommand,
}

fn open_root(path: &Path) -> Option<File> {
    let canon = path.canonicalize().ok()?;
    let meta = canon.symlink_metadata().ok()?;
    (meta.is_dir() && !meta.file_type().is_symlink())
        .then(|| File::open(&canon).ok())
        .flatten()
}

fn open_subpath(root: &File, segments: &[&str]) -> Option<File> {
    let mut cur = root.try_clone().ok()?;
    for seg in segments {
        let fd = openat(&cur, *seg, DIR_FLAGS, Mode::empty()).ok()?;
        let next = File::from(fd);
        if !next.metadata().ok()?.is_dir() {
            return None;
        }
        cur = next;
    }
    Some(cur)
}

fn list_names(dir: &File) -> Vec<String> {
    let Ok(mut r) = Dir::openat(dir, ".", DIR_FLAGS, Mode::empty()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = r
        .iter()
        .flatten()
        .filter_map(|e| e.file_name().to_str().ok().map(str::to_owned))
        .filter(|n| !matches!(n.as_str(), "." | ".."))
        .collect();
    out.sort();
    out
}

fn read_regular_bounded(dir: &File, name: &str) -> Option<String> {
    let st = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).ok()?;
    let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
    if kind != SFlag::S_IFREG
        || st.st_nlink != 1
        || st.st_size < 0
        || (st.st_size as usize) > MAX_SLASH_TEMPLATE_BYTES
    {
        return None;
    }
    let file = File::from(openat(dir, name, FILE_FLAGS, Mode::empty()).ok()?);
    let m = file.metadata().ok()?;
    if !m.is_file() || m.nlink() != 1 || m.len() > MAX_SLASH_TEMPLATE_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_SLASH_TEMPLATE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_SLASH_TEMPLATE_BYTES || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn valid_cmd_stem(stem: &str) -> bool {
    (1..=64).contains(&stem.len())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
}

fn sanitize_meta(raw: &str, max_bytes: usize, red: &SecretRedactor) -> String {
    let flat: String = strip_host_home_prefixes(raw)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let safe = if red.inspect(&cleaned).is_ok() {
        cleaned
    } else {
        let r = red.redact_for_diagnostic(&cleaned);
        if red.inspect(&r).is_ok() {
            r
        } else {
            "[REDACTED]".to_owned()
        }
    };
    if safe.len() <= max_bytes {
        return safe;
    }
    let mut end = 0usize;
    for (idx, ch) in safe.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    safe[..end].to_owned()
}

fn build_discovered(
    stem: &str,
    source: SlashCommandSource,
    raw: &str,
    red: &SecretRedactor,
) -> Option<DiscoveredCommand> {
    let parsed = parse_slash_command_markdown(raw).ok()?;
    let command = format!("/{}", stem.to_ascii_lowercase());
    let desc_raw = parsed
        .frontmatter
        .description
        .as_deref()
        .unwrap_or("Custom slash command");
    let description = sanitize_meta(desc_raw, MAX_DESC_BYTES, red);
    let argument_hint = parsed
        .frontmatter
        .argument_hint
        .as_deref()
        .map(|h| sanitize_meta(h, MAX_HINT_BYTES, red))
        .filter(|h| !h.is_empty());
    let content_digest = Sha256Hex::new(parsed.content_digest.to_hex());
    Some(DiscoveredCommand {
        entry: SlashCommandEntry {
            command,
            source,
            description,
            argument_hint,
            content_digest,
            min_autonomy: AutonomyTier::L0,
        },
        parsed,
    })
}

fn scan_markdown_dir(
    root: &File,
    segments: &[&str],
    rel_prefix: Option<&str>,
    shield: Option<&PrivacyShield>,
    source: SlashCommandSource,
    red: &SecretRedactor,
    out: &mut BTreeMap<String, DiscoveredCommand>,
) {
    let Some(dir) = open_subpath(root, segments) else {
        return;
    };
    let mut count = 0usize;
    for name in list_names(&dir) {
        if count >= MAX_COMMANDS_PER_SCOPE {
            break;
        }
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if !valid_cmd_stem(stem) {
            continue;
        }
        if let (Some(sh), Some(pref)) = (shield, rel_prefix) {
            let rel = format!("{pref}/{name}");
            if !sh.evaluate(&rel, false).is_allowed() {
                continue;
            }
        }
        let Some(raw) = read_regular_bounded(&dir, &name) else {
            continue;
        };
        if let Some(cmd) = build_discovered(stem, source, &raw, red) {
            out.insert(cmd.entry.command.clone(), cmd);
            count += 1;
        }
    }
}

fn scan_skills_dir(
    root: &File,
    segments: &[&str],
    rel_prefix: Option<&str>,
    shield: Option<&PrivacyShield>,
    red: &SecretRedactor,
    out: &mut BTreeMap<String, DiscoveredCommand>,
) {
    let Some(dir) = open_subpath(root, segments) else {
        return;
    };
    let mut count = 0usize;
    for skill_name in list_names(&dir) {
        if count >= MAX_COMMANDS_PER_SCOPE {
            break;
        }
        if !valid_cmd_stem(&skill_name) {
            continue;
        }
        if let (Some(sh), Some(pref)) = (shield, rel_prefix) {
            let rel = format!("{pref}/{skill_name}/SKILL.md");
            if !sh.evaluate(&rel, false).is_allowed() {
                continue;
            }
        }
        let Some(sub) = open_subpath(&dir, &[&skill_name]) else {
            continue;
        };
        let Some(raw) = read_regular_bounded(&sub, "SKILL.md") else {
            continue;
        };
        if let Some(cmd) = build_discovered(&skill_name, SlashCommandSource::Skill, &raw, red) {
            out.insert(cmd.entry.command.clone(), cmd);
            count += 1;
        }
    }
}

/// Discovers slash commands in ascending precedence order:
/// global skills -> global commands -> daemon commands -> workspace skills -> workspace commands.
pub fn discover(
    data_root: &Path,
    home_dir: Option<&Path>,
    workspace: Option<(&Path, &PrivacyShield)>,
) -> Vec<DiscoveredCommand> {
    let red = SecretRedactor::new();
    let mut map = BTreeMap::new();
    if let Some(home) = home_dir
        && let Some(hfd) = open_root(home)
    {
        scan_skills_dir(&hfd, &[".agents", "skills"], None, None, &red, &mut map);
        scan_markdown_dir(
            &hfd,
            &[".claude", "commands"],
            None,
            None,
            SlashCommandSource::GlobalCommand,
            &red,
            &mut map,
        );
        scan_markdown_dir(
            &hfd,
            &[".hexagon", "commands"],
            None,
            None,
            SlashCommandSource::GlobalCommand,
            &red,
            &mut map,
        );
    }
    if let Some(dfd) = open_root(data_root) {
        scan_markdown_dir(
            &dfd,
            &["commands"],
            None,
            None,
            SlashCommandSource::GlobalCommand,
            &red,
            &mut map,
        );
    }
    if let Some((ws_path, shield)) = workspace
        && let Some(wfd) = open_root(ws_path)
    {
        scan_skills_dir(
            &wfd,
            &[".agents", "skills"],
            Some(".agents/skills"),
            Some(shield),
            &red,
            &mut map,
        );
        scan_markdown_dir(
            &wfd,
            &[".claude", "commands"],
            Some(".claude/commands"),
            Some(shield),
            SlashCommandSource::WorkspaceCommand,
            &red,
            &mut map,
        );
        scan_markdown_dir(
            &wfd,
            &[".hexagon", "commands"],
            Some(".hexagon/commands"),
            Some(shield),
            SlashCommandSource::WorkspaceCommand,
            &red,
            &mut map,
        );
    }
    map.into_values().collect()
}
