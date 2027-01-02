//! D61 lightweight Chat <-> Native CLI lease watermark, Tier 0 manifest validation,
//! and incremental `hex-telemetry` / 3-path exit reconciliation helpers.

use crate::platform::Agent;
use crate::pty::{
    capture_bounded_git_diff_stat, capture_git_head, capture_rules_fingerprints,
    collect_watchable_transcripts,
};
use crate::{Error, Result};
use hex_core::cli_interop::{
    CliManifest, DistillationInput, ExitFacts, ExitPlan, distillation_input, reconcile_exit,
    validate_cli_manifest,
};
use hex_core::{ContentDigest, SecretRedactor, SessionPermissionMode};
use hex_protocol::*;
use hex_telemetry::local::{Checkpoint, Cursor, Scanner, Source, Stamp};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

pub use crate::pty::{
    BoundedTailRing, CliSpawnSpec, parse_or_fallback_distill, verify_executable_sha256,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedStamp(u64, u64, u128, #[serde(default)] u64);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedCursor(String, SavedStamp, u64, String, Option<SavedStamp>);

/// Durable pre-switch snapshot recorded before spawning a D61 CLI PTY owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreSwitchWatermark {
    pub canonical_root: String,
    pub git_head: Option<String>,
    pub telemetry_source: Option<String>,
    pub cursors: Vec<SavedCursor>,
    #[serde(default)]
    pub skipped_transcripts: Vec<PathBuf>,
    #[serde(default)]
    skipped_files: Vec<(u64, u64)>,
    #[serde(default)]
    pub auth_config_fingerprints: Vec<(String, String)>,
    pub rules_fingerprints: Vec<(String, String)>,
    pub permission_mode: String,
    pub is_claude: bool,
    pub tier_zero: bool,
    pub backend_kind: String,
}

/// Pure exit-reconciliation evaluation computed after `waitpid` confirms teardown.
pub struct ReconcileOutcome {
    pub facts: ExitFacts,
    pub plan: ExitPlan,
    pub detected_turns: u32,
    pub config_changed: bool,
    pub telemetry_notes: Vec<String>,
    pub distillation: DistillationInput,
    pub backend_kind: String,
}

#[must_use]
pub fn resolve_agent(name: &str) -> Option<Agent> {
    match name {
        "codex" => Some(Agent::Codex),
        "claude" => Some(Agent::Claude),
        "opencode" => Some(Agent::OpenCode),
        "devin" => Some(Agent::Devin),
        "agy" => Some(Agent::Agy),
        "gemini" => Some(Agent::Gemini),
        _ => None,
    }
}

fn core_m<'a>(
    m: &'a CliAdapterManifest,
    sha: ContentDigest,
    nr: &'a [&'a str],
    rr: &'a [&'a str],
    er: &'a [&'a str],
) -> CliManifest<'a> {
    CliManifest {
        bin_path: &m.bin_path,
        bin_sha256: sha,
        new_args: nr,
        resume_args: rr,
        env_allowlist: er,
        session_id_regex: m.session_id_regex.as_deref().unwrap_or("^[A-Za-z0-9_-]+$"),
        transcript_glob: m
            .transcript_glob
            .as_deref()
            .unwrap_or("transcripts/*.jsonl"),
        supports_slash_escape: m.supports_slash_escape,
    }
}

/// Validates a Tier 0 `CliAdapterManifest` via `hex_core::cli_interop::validate_cli_manifest`.
pub fn validate_protocol_manifest(m: &CliAdapterManifest, sha: ContentDigest) -> Result<()> {
    let inv = || {
        Error::Public(
            ErrorCode::ValidationFailed,
            "Check the CLI identifier and manifest field limits.",
        )
    };
    let len = serde_json::to_vec(m).map_err(|_| inv())?.len();
    let ok = !m.manifest_id.is_empty()
        && m.manifest_id.len() <= 64
        && m.manifest_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        && !m.display_name.trim().is_empty()
        && m.display_name.len() <= 128
        && len <= MAX_CLI_MANIFEST_JSON_BYTES
        && m.new_args.len() <= MAX_CLI_MANIFEST_ARGS
        && m.resume_args.len() <= MAX_CLI_MANIFEST_ARGS
        && m.env_allowlist.len() <= MAX_CLI_MANIFEST_ENV_KEYS;
    if !ok {
        return Err(inv());
    }
    let nr: Vec<&str> = m.new_args.iter().map(String::as_str).collect();
    let rr: Vec<&str> = m.resume_args.iter().map(String::as_str).collect();
    let er: Vec<&str> = m.env_allowlist.iter().map(String::as_str).collect();
    validate_cli_manifest(&core_m(m, sha, &nr, &rr, &er), &[(&m.bin_path, sha)]).map_err(|err| {
        use hex_core::cli_interop::CliManifestError::*;
        Error::Public(
            ErrorCode::ValidationFailed,
            match err {
                Binary => "Use an absolute executable path with a matching SHA-256 digest.",
                Arguments => {
                    "Use literal arguments and exactly one {session_id} in resume arguments."
                }
                Environment => "Only LANG and LC_ALL are supported.",
                SessionPattern => "Use a supported session ID pattern such as ^[A-Za-z0-9_-]+$.",
                Transcript => "Use a safe workspace-relative transcript glob.",
            },
        )
    })
}

fn canonical_root(root: &Path) -> Result<PathBuf> {
    let cwd = root.canonicalize()?;
    (cwd == root && cwd.is_dir())
        .then_some(cwd)
        .ok_or(Error::Denied)
}

/// Builds a direct-exec PTY spawn spec for one of the 5 built-in native CLIs.
pub fn build_native_cli_spec(
    agent: Agent,
    bin: &Path,
    nid: Option<&str>,
    root: &Path,
    home: &Path,
) -> Result<CliSpawnSpec> {
    if agent == Agent::Devin {
        return Err(Error::Public(
            ErrorCode::Unsupported,
            hex_agent::live::devin_acp::DEVIN_UNSUPPORTED_REASON,
        ));
    }
    let cwd = canonical_root(root)?;
    let args = match nid {
        Some(id) => {
            let ok = (1..=256).contains(&id.len())
                && !id.starts_with('-')
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                && SecretRedactor::new().inspect(id).is_ok();
            if !ok {
                return Err(Error::Rpc(ErrorCode::ValidationFailed));
            }
            let flag = match agent {
                Agent::Codex => "resume",
                Agent::Claude | Agent::Gemini => "--resume",
                Agent::Agy => "--conversation",
                Agent::OpenCode => "-s",
                Agent::Devin => return Err(Error::Rpc(ErrorCode::Unsupported)),
            };
            vec![flag.into(), id.into()]
        }
        None => Vec::new(),
    };
    Ok(CliSpawnSpec {
        program: bin.canonicalize()?,
        args,
        cwd,
        home: Some(home.to_path_buf()),
        env_allowlist: Vec::new(),
        title: format!("cli:{}", agent.binary()),
    })
}

/// Builds a direct-exec PTY spawn spec for a validated Tier 0 declarative CLI manifest.
pub fn build_tier0_cli_spec(
    m: &CliAdapterManifest,
    sha: ContentDigest,
    nid: Option<&str>,
    root: &Path,
) -> Result<CliSpawnSpec> {
    validate_protocol_manifest(m, sha)?;
    let cwd = canonical_root(root)?;
    let nr: Vec<&str> = m.new_args.iter().map(String::as_str).collect();
    let rr: Vec<&str> = m.resume_args.iter().map(String::as_str).collect();
    let er: Vec<&str> = m.env_allowlist.iter().map(String::as_str).collect();
    let cm = core_m(m, sha, &nr, &rr, &er);
    let args = match nid {
        Some(id) => {
            if !cm.valid_session_id(id) {
                return Err(Error::Rpc(ErrorCode::ValidationFailed));
            }
            m.resume_args
                .iter()
                .map(|a| {
                    if a == "{session_id}" {
                        id.into()
                    } else {
                        a.clone()
                    }
                })
                .collect()
        }
        None => m.new_args.clone(),
    };
    Ok(CliSpawnSpec {
        program: PathBuf::from(&m.bin_path),
        args,
        cwd,
        home: None,
        env_allowlist: m.env_allowlist.clone(),
        title: format!("cli:{}", m.manifest_id),
    })
}

fn source_meta(name: &str) -> Option<(Source, &'static str)> {
    match name {
        "claude" => Some((Source::Claude, ".claude/projects")),
        "codex" => Some((Source::Codex, ".codex/sessions")),
        "gemini" => Some((Source::Gemini, ".gemini/tmp")),
        "opencode" => Some((Source::OpenCode, ".local/share/opencode")),
        "antigravity" | "agy" => Some((Source::Antigravity, ".gemini/antigravity")),
        _ => None,
    }
}

// Only fixed, non-secret settings paths. Never follow a symlinked config directory.
fn config_fingerprints(home: &Path, name: &str) -> Vec<(String, String)> {
    let rel = match name {
        "claude" => ".claude/settings.json",
        "codex" => ".codex/config.toml",
        "gemini" => ".gemini/settings.json",
        "agy" | "antigravity" => ".gemini/antigravity-cli/settings.json",
        "opencode" => ".config/opencode/opencode.json",
        _ => return Vec::new(),
    };
    let mut path = home.to_owned();
    let mut stamp = String::from("missing");
    for component in Path::new(rel).components() {
        path.push(component);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => continue,
            Ok(meta) if meta.is_file() && path == home.join(rel) => {
                let Some(mtime) = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                else {
                    return Vec::new();
                };
                stamp = format!("{}:{}", meta.len(), mtime.as_nanos());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            _ => return Vec::new(),
        }
    }
    vec![(rel.into(), stamp)]
}

pub fn capture_watermark(
    root: &Path,
    home: &Path,
    agent: Option<Agent>,
    tier_zero: bool,
    perm: SessionPermissionMode,
    cache: &Path,
) -> Result<PreSwitchWatermark> {
    let canon = root.canonicalize()?;
    let src_name = agent.and_then(|a| (a != Agent::Devin).then(|| a.binary()));
    let mut cursors = Vec::new();
    let mut skipped_transcripts = Vec::new();
    let mut skipped_files = Vec::new();
    let save = |s: Stamp| {
        SavedStamp(
            s.inode,
            s.size,
            s.modified
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
            s.device,
        )
    };
    if let Some((_, rel)) = src_name.and_then(source_meta) {
        for (p, identity) in collect_watchable_transcripts(&home.join(rel), cache) {
            if let Ok(c) = p.canonicalize()
                && let Ok(cur) = hex_telemetry::local::watermark_cursor(&c, cache)
                && (cur.stamp.device, cur.stamp.inode) == identity
            {
                cursors.push(SavedCursor(
                    c.display().to_string(),
                    save(cur.stamp),
                    cur.offset,
                    ContentDigest::from_bytes(cur.anchor).to_hex(),
                    cur.wal.map(save),
                ));
            } else {
                // A missing baseline must never turn an existing transcript into a new one.
                skipped_transcripts.push(p);
                skipped_files.push(identity);
            }
        }
    }
    Ok(PreSwitchWatermark {
        canonical_root: canon.display().to_string(),
        git_head: capture_git_head(&canon),
        telemetry_source: src_name.map(str::to_owned),
        cursors,
        skipped_transcripts,
        skipped_files,
        auth_config_fingerprints: config_fingerprints(home, src_name.unwrap_or_default()),
        rules_fingerprints: capture_rules_fingerprints(&canon),
        permission_mode: format!("{perm:?}"),
        is_claude: agent == Some(Agent::Claude),
        tier_zero,
        backend_kind: agent.map_or_else(|| "tier0".into(), |a| a.binary().into()),
    })
}

/// Evaluates all 3 exit-reconciliation paths from verified post-exit host facts.
pub fn evaluate_exit_reconciliation(
    wm_json: Option<&str>,
    root: &Path,
    home: &Path,
    cache: &Path,
    raw_tail: &str,
    perm: SessionPermissionMode,
) -> Result<ReconcileOutcome> {
    let wm: PreSwitchWatermark =
        serde_json::from_str(wm_json.unwrap_or("{}")).map_err(|_| Error::Invalid)?;
    let red = SecretRedactor::new();
    let safe_tail = raw_tail
        .lines()
        .map(|l| red.redact_for_diagnostic(l))
        .collect::<Vec<_>>()
        .join("\n");
    let diff = capture_bounded_git_diff_stat(root, wm.git_head.as_deref());
    let dist = distillation_input(&safe_tail, &diff, &red);
    let (tel_turns, tel_notes) = scan_delta(&wm, home, cache);
    let t0 = u32::from(
        wm.tier_zero && (!dist.diff_stat.trim().is_empty() || !dist.pty_tail.trim().is_empty()),
    );
    let detected = tel_turns.max(t0);
    let cwd_ok = matches!(
        (Path::new(&wm.canonical_root).canonicalize(), root.canonicalize()),
        (Ok(e), Ok(a)) if a.starts_with(&e)
    );
    let drift = wm.is_claude
        && (capture_rules_fingerprints(root) != wm.rules_fingerprints
            || format!("{perm:?}") != wm.permission_mode);
    let facts = ExitFacts {
        cwd_in_binding: cwd_ok,
        head_verified: wm.git_head.is_none() || capture_git_head(root).is_some(),
        new_turns: Some(detected as usize),
        tier_zero: wm.tier_zero,
        claude_rules_or_permissions_changed: drift,
    };
    let plan = reconcile_exit(facts).ok_or(Error::Denied)?;
    let post = config_fingerprints(home, &wm.backend_kind);
    Ok(ReconcileOutcome {
        config_changed: !wm.auth_config_fingerprints.is_empty()
            && !post.is_empty()
            && wm.auth_config_fingerprints != post,
        facts,
        plan,
        detected_turns: detected,
        telemetry_notes: tel_notes,
        distillation: dist,
        backend_kind: wm.backend_kind,
    })
}

fn scan_delta(wm: &PreSwitchWatermark, home: &Path, cache: &Path) -> (u32, Vec<String>) {
    let Some((src, rel)) = wm.telemetry_source.as_deref().and_then(source_meta) else {
        return (0, Vec::new());
    };
    let mut cp = Checkpoint::default();
    cp.skipped
        .extend(wm.skipped_files.iter().map(|&(dev, ino)| (src, dev, ino)));
    let mk = |&SavedStamp(inode, size, ns, device): &SavedStamp| Stamp {
        device,
        inode,
        size,
        modified: UNIX_EPOCH + Duration::from_nanos(ns as u64),
    };
    for s in &wm.cursors {
        let Ok(anchor) = s.3.parse::<ContentDigest>() else {
            return (0, Vec::new());
        };
        let k = *hex_core::sha256(Path::new(&s.0).as_os_str().as_encoded_bytes()).as_bytes();
        cp.cursors.insert(
            (src, k),
            Cursor {
                stamp: mk(&s.1),
                offset: s.2,
                anchor: *anchor.as_bytes(),
                wal: s.4.as_ref().map(mk),
            },
        );
    }
    let (mut scanner, mut turns, mut notes) = (Scanner::restore(cp), 0u32, Vec::new());
    for (p, _) in collect_watchable_transcripts(&home.join(rel), cache) {
        if !wm.skipped_transcripts.contains(&p)
            && let Ok(c) = p.canonicalize()
            && let Ok(ch) = scanner.scan_delta(src, &c, cache)
        {
            turns = turns.saturating_add(ch.len() as u32);
            for item in ch.iter().take(MAX_CLI_RECONCILE_ITEMS) {
                let c = item.entry.counts;
                notes.push(format!(
                    "{} delta: in={} out={} cache_read={}",
                    wm.backend_kind, c.input, c.output, c.read
                ));
            }
        }
    }
    (turns, notes)
}
