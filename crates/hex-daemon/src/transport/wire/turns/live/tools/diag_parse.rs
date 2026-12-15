//! Toolchain discovery, compiler diagnostic parsing, line-shift-immune multiset diff,
//! and bounded sanitized formatting for post-edit diagnostics.

use hex_core::{SecretRedactor, markdown_export::strip_host_home_prefixes};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const MAX_DIAG_ITEMS: usize = 20;
pub const MAX_DIAG_BYTES: usize = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagSeverity {
    Error,
    Warning,
}

impl DiagSeverity {
    fn tag(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// Line- and column-number-free diagnostic fingerprint for line-shift immunity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiagKey {
    pub rel_path: String,
    pub severity: DiagSeverity,
    pub code: String,
    pub normalized_message: String,
}

pub type DiagMultiset = BTreeMap<DiagKey, usize>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolchainKind {
    Rust {
        manifest_dir: PathBuf,
        package_name: String,
        has_lock: bool,
    },
    TypeScript {
        tsconfig_dir: PathBuf,
    },
    Python {
        project_dir: PathBuf,
        rel_path: String,
    },
}

/// Walks upward from `patched_rel_path` strictly inside `workspace_root` to detect a toolchain.
pub fn detect_toolchain(workspace_root: &Path, patched_rel_path: &str) -> Option<ToolchainKind> {
    let target = workspace_root.join(patched_rel_path);
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let start_dir = target.parent().unwrap_or(workspace_root);
    let mut cur = start_dir.to_path_buf();
    loop {
        if !cur.starts_with(workspace_root) {
            break;
        }
        if ext == "rs"
            && let Some(pkg) = parse_cargo_package_name(&cur.join("Cargo.toml"))
        {
            let has_lock =
                cur.join("Cargo.lock").is_file() || workspace_root.join("Cargo.lock").is_file();
            return Some(ToolchainKind::Rust {
                manifest_dir: cur,
                package_name: pkg,
                has_lock,
            });
        }
        if matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mts" | "cts")
            && cur.join("tsconfig.json").is_file()
        {
            return Some(ToolchainKind::TypeScript { tsconfig_dir: cur });
        }
        if ext == "py"
            && (cur.join("pyproject.toml").is_file() || cur.join("pyrightconfig.json").is_file())
        {
            return Some(ToolchainKind::Python {
                project_dir: cur,
                rel_path: patched_rel_path.to_owned(),
            });
        }
        if cur == workspace_root {
            break;
        }
        let Some(parent) = cur.parent() else { break };
        cur = parent.to_path_buf();
    }
    None
}

fn parse_cargo_package_name(manifest: &Path) -> Option<String> {
    let text = fs::read_to_string(manifest).ok()?;
    let mut in_package = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some(rest) = line.strip_prefix("name") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let val = rest.trim().trim_matches('"').trim_matches('\'');
        if !val.is_empty()
            && val
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Some(val.to_owned());
        }
    }
    None
}

pub fn parse_diagnostics(
    kind: &ToolchainKind,
    workspace_root: &Path,
    output: &str,
) -> DiagMultiset {
    match kind {
        ToolchainKind::Rust { .. } => parse_rustc_short(workspace_root, output),
        ToolchainKind::TypeScript { .. } => parse_tsc_output(workspace_root, output),
        ToolchainKind::Python { .. } => parse_pyright_json(workspace_root, output),
    }
}

fn normalize_rel_path(workspace_root: &Path, raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let root_str = workspace_root.to_string_lossy().replace('\\', "/");
    let stripped = trimmed
        .strip_prefix(&root_str)
        .map(|s| s.trim_start_matches('/'))
        .unwrap_or(&trimmed);
    stripped.trim_start_matches("./").to_owned()
}

fn normalize_message(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len().min(256));
    let mut prev_space = true;
    for ch in msg.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.len() >= 240 {
            break;
        }
    }
    out.trim().to_owned()
}

/// Parses `path:line:col: error[E0308]: message` / `path:line:col: warning: message`.
pub fn parse_rustc_short(workspace_root: &Path, output: &str) -> DiagMultiset {
    let mut bag = DiagMultiset::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((path_part, after_path)) = trimmed.split_once(':') else {
            continue;
        };
        let Some((line_part, after_line)) = after_path.split_once(':') else {
            continue;
        };
        let Some((col_part, rest)) = after_line.split_once(':') else {
            continue;
        };
        if !line_part.chars().all(|c| c.is_ascii_digit())
            || !col_part.chars().all(|c| c.is_ascii_digit())
            || line_part.is_empty()
            || col_part.is_empty()
        {
            continue;
        }
        let rest = rest.trim_start();
        let (severity, tail) = if let Some(t) = rest.strip_prefix("error") {
            (DiagSeverity::Error, t)
        } else if let Some(t) = rest.strip_prefix("warning") {
            (DiagSeverity::Warning, t)
        } else {
            continue;
        };
        let (code, msg) = if let Some(bracketed) = tail.strip_prefix('[')
            && let Some((c, after)) = bracketed.split_once("]:")
        {
            (c.trim().to_owned(), after.trim())
        } else if let Some(after) = tail.strip_prefix(':') {
            (String::new(), after.trim())
        } else {
            continue;
        };
        if msg.is_empty() {
            continue;
        }
        let key = DiagKey {
            rel_path: normalize_rel_path(workspace_root, path_part),
            severity,
            code,
            normalized_message: normalize_message(msg),
        };
        *bag.entry(key).or_insert(0) += 1;
    }
    bag
}

/// Parses `path(line,col): error TS2322: message`.
pub fn parse_tsc_output(workspace_root: &Path, output: &str) -> DiagMultiset {
    let mut bag = DiagMultiset::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((path_part, rest)) = trimmed.split_once('(') else {
            continue;
        };
        let Some((coords, after)) = rest.split_once("):") else {
            continue;
        };
        let Some((ln, col)) = coords.split_once(',') else {
            continue;
        };
        if ln.is_empty()
            || col.is_empty()
            || !ln.chars().all(|c| c.is_ascii_digit())
            || !col.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        let after = after.trim_start();
        let (severity, tail) = if let Some(t) = after.strip_prefix("error ") {
            (DiagSeverity::Error, t)
        } else if let Some(t) = after.strip_prefix("warning ") {
            (DiagSeverity::Warning, t)
        } else {
            continue;
        };
        let Some((code, msg)) = tail.split_once(':') else {
            continue;
        };
        let msg = msg.trim();
        if msg.is_empty() {
            continue;
        }
        let key = DiagKey {
            rel_path: normalize_rel_path(workspace_root, path_part),
            severity,
            code: code.trim().to_owned(),
            normalized_message: normalize_message(msg),
        };
        *bag.entry(key).or_insert(0) += 1;
    }
    bag
}

/// Parses Pyright `--outputjson` payload.
pub fn parse_pyright_json(workspace_root: &Path, output: &str) -> DiagMultiset {
    let mut bag = DiagMultiset::new();
    let Ok(val) = serde_json::from_str::<serde_json::Value>(output) else {
        return bag;
    };
    let Some(items) = val["generalDiagnostics"].as_array() else {
        return bag;
    };
    for item in items {
        let severity = match item["severity"].as_str().unwrap_or("") {
            "error" => DiagSeverity::Error,
            "warning" => DiagSeverity::Warning,
            _ => continue,
        };
        let Some(file) = item["file"].as_str() else {
            continue;
        };
        let Some(msg) = item["message"].as_str() else {
            continue;
        };
        let code = item["rule"].as_str().unwrap_or("").to_owned();
        let key = DiagKey {
            rel_path: normalize_rel_path(workspace_root, file),
            severity,
            code,
            normalized_message: normalize_message(msg),
        };
        *bag.entry(key).or_insert(0) += 1;
    }
    bag
}

/// Computes line-shift-immune multiset delta and formats `<post_edit_diagnostics>...</post_edit_diagnostics>`.
pub fn format_diagnostic_delta(
    baseline: Option<&DiagMultiset>,
    post: &DiagMultiset,
    patched_files: &BTreeSet<String>,
    redactor: &SecretRedactor,
) -> Option<String> {
    let mut entries: Vec<(&DiagKey, usize)> = Vec::new();
    match baseline {
        Some(base) => {
            for (k, &count) in post {
                let delta = count.saturating_sub(base.get(k).copied().unwrap_or(0));
                if delta > 0 {
                    entries.push((k, delta));
                }
            }
        }
        None => {
            for (k, &count) in post {
                if count > 0 && patched_files.contains(&k.rel_path) {
                    entries.push((k, count));
                }
            }
        }
    }
    if entries.is_empty() {
        return None;
    }
    entries.sort_by(|(a, _), (b, _)| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| {
                (!patched_files.contains(&a.rel_path)).cmp(&(!patched_files.contains(&b.rel_path)))
            })
            .then_with(|| a.rel_path.cmp(&b.rel_path))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.normalized_message.cmp(&b.normalized_message))
    });

    const OPEN: &str = "<post_edit_diagnostics>\n";
    const CLOSE: &str = "</post_edit_diagnostics>";
    let mut body = String::from(OPEN);
    if baseline.is_none() {
        body.push_str("[diagnostics: file-scoped, baseline unavailable]\n");
    }
    let mut emitted = 0usize;
    for (key, delta) in entries {
        if emitted >= MAX_DIAG_ITEMS {
            break;
        }
        let raw_line = if key.code.is_empty() {
            format!(
                "- {} [{}]: {} (x{})\n",
                key.rel_path,
                key.severity.tag(),
                key.normalized_message,
                delta
            )
        } else {
            format!(
                "- {} [{} {}]: {} (x{})\n",
                key.rel_path,
                key.severity.tag(),
                key.code,
                key.normalized_message,
                delta
            )
        };
        let sanitized = sanitize_diag_line(&raw_line, redactor);
        if body.len() + sanitized.len() + CLOSE.len() > MAX_DIAG_BYTES {
            let avail = MAX_DIAG_BYTES.saturating_sub(body.len() + CLOSE.len() + 4);
            if avail > 16 {
                let end = sanitized.floor_char_boundary(avail);
                body.push_str(&sanitized[..end]);
                body.push_str("...\n");
            }
            break;
        }
        body.push_str(&sanitized);
        emitted += 1;
    }
    if emitted == 0 {
        return None;
    }
    body.push_str(CLOSE);
    Some(body)
}

fn sanitize_diag_line(raw: &str, redactor: &SecretRedactor) -> String {
    let stripped = strip_host_home_prefixes(raw);
    let redacted = if redactor.inspect(&stripped).is_ok() {
        stripped
    } else {
        redactor.redact_for_diagnostic(&stripped)
    };
    if redactor.inspect(&redacted).is_ok() {
        redacted
    } else {
        "- [redacted diagnostic]\n".to_owned()
    }
}
