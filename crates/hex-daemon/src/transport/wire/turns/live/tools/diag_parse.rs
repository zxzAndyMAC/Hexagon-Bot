//! Multi-language toolchain discovery, diagnostic parsers (7 toolchains),
//! line-shift-immune multiset diff, `PrivacyShield`/`SecretRedactor` sanitization,
//! bounded formatting, and offline `>= 8` error root-cause clustering.

use hex_core::{
    PrivacyShield, SecretRedactor,
    diag_budget::{
        DiagCacheWarmth, DiagToolchainKind, plan_toolchain_schedule, should_cluster_with_ai,
    },
    markdown_export::strip_host_home_prefixes,
};
use hex_protocol::{WorkspaceDiagSeverity, WorkspaceDiagToolchain, WorkspaceDiagnosticEntry};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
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
    JsTsFast {
        project_dir: PathBuf,
        rel_path: String,
    },
    PythonFast {
        project_dir: PathBuf,
        rel_path: String,
    },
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
    Go {
        module_dir: PathBuf,
        pkg_rel_dir: String,
    },
    Swift {
        package_dir: Option<PathBuf>,
        rel_path: String,
    },
}

impl ToolchainKind {
    #[must_use]
    pub const fn budget_kind(&self) -> DiagToolchainKind {
        match self {
            Self::JsTsFast { .. } => DiagToolchainKind::JsTsFast,
            Self::PythonFast { .. } => DiagToolchainKind::PythonFast,
            Self::Rust { .. } => DiagToolchainKind::Rust,
            Self::TypeScript { .. } => DiagToolchainKind::TypeScript,
            Self::Python { .. } => DiagToolchainKind::PythonType,
            Self::Go { .. } => DiagToolchainKind::Go,
            Self::Swift { .. } => DiagToolchainKind::Swift,
        }
    }

    #[must_use]
    pub fn base_dir<'a>(&'a self, workspace_root: &'a Path) -> &'a Path {
        match self {
            Self::JsTsFast { project_dir, .. }
            | Self::PythonFast { project_dir, .. }
            | Self::Python { project_dir, .. } => project_dir,
            Self::Rust { manifest_dir, .. } => manifest_dir,
            Self::TypeScript { tsconfig_dir } => tsconfig_dir,
            Self::Go { module_dir, .. } => module_dir,
            Self::Swift { package_dir, .. } => package_dir.as_deref().unwrap_or(workspace_root),
        }
    }
}

fn rel_from_base(workspace_root: &Path, base_dir: &Path, patched_rel_path: &str) -> String {
    let full = workspace_root.join(patched_rel_path);
    full.strip_prefix(base_dir)
        .ok()
        .and_then(Path::to_str)
        .filter(|s| !s.is_empty())
        .map_or_else(|| patched_rel_path.to_owned(), |s| s.replace('\\', "/"))
}

/// Detects all applicable toolchains for `patched_rel_path`, ordered `Fast` before `Incremental`.
pub fn detect_toolchains(workspace_root: &Path, patched_rel_path: &str) -> Vec<ToolchainKind> {
    let target = workspace_root.join(patched_rel_path);
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    let start_dir = target.parent().unwrap_or(workspace_root);
    let mut found: BTreeMap<DiagToolchainKind, ToolchainKind> = BTreeMap::new();
    let mut cur = start_dir.to_path_buf();
    loop {
        if !cur.starts_with(workspace_root) {
            break;
        }
        if ext == "rs"
            && !found.contains_key(&DiagToolchainKind::Rust)
            && let Some(pkg) = parse_cargo_package_name(&cur.join("Cargo.toml"))
        {
            let has_lock =
                cur.join("Cargo.lock").is_file() || workspace_root.join("Cargo.lock").is_file();
            found.insert(
                DiagToolchainKind::Rust,
                ToolchainKind::Rust {
                    manifest_dir: cur.clone(),
                    package_name: pkg,
                    has_lock,
                },
            );
        }
        if matches!(ext, "ts" | "tsx" | "js" | "jsx" | "mts" | "cts") {
            if !found.contains_key(&DiagToolchainKind::JsTsFast)
                && (cur.join("package.json").is_file()
                    || cur.join("biome.json").is_file()
                    || cur.join("oxlintrc.json").is_file())
            {
                let rel = rel_from_base(workspace_root, &cur, patched_rel_path);
                found.insert(
                    DiagToolchainKind::JsTsFast,
                    ToolchainKind::JsTsFast {
                        project_dir: cur.clone(),
                        rel_path: rel,
                    },
                );
            }
            if !found.contains_key(&DiagToolchainKind::TypeScript)
                && cur.join("tsconfig.json").is_file()
            {
                found.insert(
                    DiagToolchainKind::TypeScript,
                    ToolchainKind::TypeScript {
                        tsconfig_dir: cur.clone(),
                    },
                );
            }
        }
        if ext == "py"
            && (cur.join("pyproject.toml").is_file()
                || cur.join("pyrightconfig.json").is_file()
                || cur.join("ruff.toml").is_file())
        {
            let rel = rel_from_base(workspace_root, &cur, patched_rel_path);
            found
                .entry(DiagToolchainKind::PythonFast)
                .or_insert_with(|| ToolchainKind::PythonFast {
                    project_dir: cur.clone(),
                    rel_path: rel.clone(),
                });
            if cur.join("pyproject.toml").is_file() || cur.join("pyrightconfig.json").is_file() {
                found
                    .entry(DiagToolchainKind::PythonType)
                    .or_insert_with(|| ToolchainKind::Python {
                        project_dir: cur.clone(),
                        rel_path: rel,
                    });
            }
        }
        if ext == "go"
            && !found.contains_key(&DiagToolchainKind::Go)
            && cur.join("go.mod").is_file()
        {
            let pkg_rel = start_dir
                .strip_prefix(&cur)
                .ok()
                .and_then(Path::to_str)
                .filter(|s| !s.is_empty())
                .map_or_else(|| ".".to_owned(), |s| format!("./{}", s.replace('\\', "/")));
            found.insert(
                DiagToolchainKind::Go,
                ToolchainKind::Go {
                    module_dir: cur.clone(),
                    pkg_rel_dir: pkg_rel,
                },
            );
        }
        if ext == "swift"
            && !found.contains_key(&DiagToolchainKind::Swift)
            && cur.join("Package.swift").is_file()
        {
            let rel = rel_from_base(workspace_root, &cur, patched_rel_path);
            found.insert(
                DiagToolchainKind::Swift,
                ToolchainKind::Swift {
                    package_dir: Some(cur.clone()),
                    rel_path: rel,
                },
            );
        }
        if cur == workspace_root {
            break;
        }
        let Some(parent) = cur.parent() else { break };
        cur = parent.to_path_buf();
    }
    if ext == "swift" && !found.contains_key(&DiagToolchainKind::Swift) {
        found.insert(
            DiagToolchainKind::Swift,
            ToolchainKind::Swift {
                package_dir: None,
                rel_path: patched_rel_path.to_owned(),
            },
        );
    }
    let detected_kinds: Vec<DiagToolchainKind> = found.keys().copied().collect();
    plan_toolchain_schedule(&detected_kinds, DiagCacheWarmth::Cold)
        .into_iter()
        .filter_map(|b| found.remove(&b.kind))
        .collect()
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
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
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

/// Parses structured IDE diagnostic entries for any of the 7 supported toolchains,
/// normalizing paths emitted relative to `kind.base_dir(workspace_root)` back to workspace-relative.
pub fn parse_diagnostic_entries(
    kind: &ToolchainKind,
    workspace_root: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let base = kind.base_dir(workspace_root);
    match kind {
        ToolchainKind::Rust { .. } => parse_rustc_entries_in(workspace_root, base, output),
        ToolchainKind::TypeScript { .. } => parse_tsc_entries_in(workspace_root, base, output),
        ToolchainKind::Python { .. } => parse_pyright_entries_in(workspace_root, base, output),
        ToolchainKind::JsTsFast { .. } => {
            parse_oxlint_or_biome_entries_in(workspace_root, base, output)
        }
        ToolchainKind::PythonFast { .. } => parse_ruff_entries_in(workspace_root, base, output),
        ToolchainKind::Go { .. } => parse_go_vet_entries_in(workspace_root, base, output),
        ToolchainKind::Swift { .. } => parse_swift_entries_in(workspace_root, base, output),
    }
}

pub fn entries_to_multiset(entries: &[WorkspaceDiagnosticEntry]) -> DiagMultiset {
    let mut bag = DiagMultiset::new();
    for e in entries {
        let severity = match e.severity {
            WorkspaceDiagSeverity::Error => DiagSeverity::Error,
            WorkspaceDiagSeverity::Warning => DiagSeverity::Warning,
            WorkspaceDiagSeverity::Info | WorkspaceDiagSeverity::Hint => continue,
        };
        let key = DiagKey {
            rel_path: e.rel_path.clone(),
            severity,
            code: e.code.clone().unwrap_or_default(),
            normalized_message: normalize_message(&e.message),
        };
        *bag.entry(key).or_insert(0) += 1;
    }
    bag
}

/// Normalizes `raw` (absolute or relative to `base_dir`) into a strict workspace-relative path.
/// Enforces component boundaries via `Path::strip_prefix` (rejecting sibling prefixes like
/// `/repo-evil/x.rs` and `..` escapes fail-closed).
pub(crate) fn normalize_rel_path(
    workspace_root: &Path,
    base_dir: &Path,
    raw: &str,
) -> Option<String> {
    let cleaned = raw.trim().replace('\\', "/");
    if cleaned.is_empty() || cleaned.contains('\0') {
        return None;
    }
    let path = Path::new(&cleaned);
    let ws_canon = workspace_root.canonicalize().ok();
    let rel_path: PathBuf = if path.is_absolute() {
        if let Ok(stripped) = path.strip_prefix(workspace_root) {
            stripped.to_path_buf()
        } else if let Some(ref canon) = ws_canon
            && let Ok(stripped) = path.strip_prefix(canon)
        {
            stripped.to_path_buf()
        } else {
            return None;
        }
    } else {
        let base_prefix = base_dir
            .strip_prefix(workspace_root)
            .ok()
            .or_else(|| {
                ws_canon
                    .as_deref()
                    .and_then(|c| base_dir.strip_prefix(c).ok())
            })
            .unwrap_or_else(|| Path::new(""));
        let candidate = path.strip_prefix(".").unwrap_or(path);
        if !base_prefix.as_os_str().is_empty()
            && candidate.starts_with(base_prefix)
            && !base_dir.join(candidate).exists()
        {
            candidate.to_path_buf()
        } else {
            base_prefix.join(candidate)
        }
    };
    let mut parts: Vec<&str> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(s) => parts.push(s.to_str()?),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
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

fn make_entry(
    root: &Path,
    base_dir: &Path,
    raw_path: &str,
    pos: (u32, u32, Option<(u32, u32)>),
    severity: WorkspaceDiagSeverity,
    toolchain: WorkspaceDiagToolchain,
    code_msg: (Option<String>, &str),
) -> Option<WorkspaceDiagnosticEntry> {
    let rel_path = normalize_rel_path(root, base_dir, raw_path)?;
    let (line, column, end) = pos;
    let (code, msg) = code_msg;
    Some(WorkspaceDiagnosticEntry {
        rel_path,
        line: line.max(1),
        column: column.max(1),
        end_line: end.map(|(l, _)| l.max(1)),
        end_column: end.map(|(_, c)| c.max(1)),
        severity,
        toolchain,
        code: code.filter(|c| !c.is_empty()),
        message: normalize_message(msg),
    })
}

#[cfg(test)]
pub fn parse_rustc_short(workspace_root: &Path, output: &str) -> DiagMultiset {
    entries_to_multiset(&parse_rustc_entries(workspace_root, output))
}

#[cfg(test)]
pub fn parse_rustc_entries(workspace_root: &Path, output: &str) -> Vec<WorkspaceDiagnosticEntry> {
    parse_rustc_entries_in(workspace_root, workspace_root, output)
}

pub fn parse_rustc_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((path_part, rest1)) = line.trim().split_once(':') else {
            continue;
        };
        let Some((ln_s, rest2)) = rest1.split_once(':') else {
            continue;
        };
        let Some((col_s, rest)) = rest2.split_once(':') else {
            continue;
        };
        let (Ok(ln), Ok(col)) = (ln_s.parse::<u32>(), col_s.parse::<u32>()) else {
            continue;
        };
        let rest = rest.trim_start();
        let (sev, tail) = if let Some(t) = rest.strip_prefix("error") {
            (WorkspaceDiagSeverity::Error, t)
        } else if let Some(t) = rest.strip_prefix("warning") {
            (WorkspaceDiagSeverity::Warning, t)
        } else {
            continue;
        };
        let (code, msg) = if let Some(b) = tail.strip_prefix('[')
            && let Some((c, after)) = b.split_once("]:")
        {
            (Some(c.trim().to_owned()), after.trim())
        } else if let Some(after) = tail.strip_prefix(':') {
            (None, after.trim())
        } else {
            continue;
        };
        if !msg.is_empty()
            && let Some(e) = make_entry(
                workspace_root,
                base_dir,
                path_part,
                (ln, col, None),
                sev,
                WorkspaceDiagToolchain::Rust,
                (code, msg),
            )
        {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
pub fn parse_tsc_entries(workspace_root: &Path, output: &str) -> Vec<WorkspaceDiagnosticEntry> {
    parse_tsc_entries_in(workspace_root, workspace_root, output)
}

pub fn parse_tsc_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((path_part, rest)) = line.trim().split_once('(') else {
            continue;
        };
        let Some((coords, after)) = rest.split_once("):") else {
            continue;
        };
        let Some((ln_s, col_s)) = coords.split_once(',') else {
            continue;
        };
        let (Ok(ln), Ok(col)) = (ln_s.parse::<u32>(), col_s.parse::<u32>()) else {
            continue;
        };
        let after = after.trim_start();
        let (sev, tail) = if let Some(t) = after.strip_prefix("error ") {
            (WorkspaceDiagSeverity::Error, t)
        } else if let Some(t) = after.strip_prefix("warning ") {
            (WorkspaceDiagSeverity::Warning, t)
        } else {
            continue;
        };
        let Some((code, msg)) = tail.split_once(':') else {
            continue;
        };
        let msg = msg.trim();
        if !msg.is_empty()
            && let Some(e) = make_entry(
                workspace_root,
                base_dir,
                path_part,
                (ln, col, None),
                sev,
                WorkspaceDiagToolchain::TypeScript,
                (Some(code.trim().to_owned()), msg),
            )
        {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
pub fn parse_pyright_entries(workspace_root: &Path, output: &str) -> Vec<WorkspaceDiagnosticEntry> {
    parse_pyright_entries_in(workspace_root, workspace_root, output)
}

pub fn parse_pyright_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(output) else {
        return Vec::new();
    };
    let Some(items) = val["generalDiagnostics"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let sev = match item["severity"].as_str().unwrap_or("") {
            "error" => WorkspaceDiagSeverity::Error,
            "warning" => WorkspaceDiagSeverity::Warning,
            "information" => WorkspaceDiagSeverity::Info,
            _ => continue,
        };
        let (Some(file), Some(msg)) = (item["file"].as_str(), item["message"].as_str()) else {
            continue;
        };
        let s_line = item["range"]["start"]["line"].as_u64().unwrap_or(0) as u32 + 1;
        let s_col = item["range"]["start"]["character"].as_u64().unwrap_or(0) as u32 + 1;
        let end = item["range"]["end"]["line"].as_u64().map(|l| {
            (
                l as u32 + 1,
                item["range"]["end"]["character"].as_u64().unwrap_or(0) as u32 + 1,
            )
        });
        if let Some(e) = make_entry(
            workspace_root,
            base_dir,
            file,
            (s_line, s_col, end),
            sev,
            WorkspaceDiagToolchain::PythonType,
            (item["rule"].as_str().map(str::to_owned), msg),
        ) {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
pub fn parse_oxlint_or_biome_entries(
    workspace_root: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    parse_oxlint_or_biome_entries_in(workspace_root, workspace_root, output)
}

/// Parses `oxlint --format=json` and `biome check --reporter=json` outputs.
pub fn parse_oxlint_or_biome_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(output) else {
        return Vec::new();
    };
    let Some(items) = val["diagnostics"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let sev = match item["severity"]
            .as_str()
            .unwrap_or("warning")
            .to_ascii_lowercase()
            .as_str()
        {
            "error" | "fatal" => WorkspaceDiagSeverity::Error,
            "warning" => WorkspaceDiagSeverity::Warning,
            "info" | "information" => WorkspaceDiagSeverity::Info,
            _ => WorkspaceDiagSeverity::Hint,
        };
        let file = item["filename"]
            .as_str()
            .or_else(|| item["location"]["path"]["file"].as_str())
            .or_else(|| item["location"]["path"].as_str());
        let msg = item["message"]
            .as_str()
            .or_else(|| item["description"].as_str());
        let (Some(file), Some(msg)) = (file, msg) else {
            continue;
        };
        let span = &item["labels"][0]["span"];
        let ln = span["line"]
            .as_u64()
            .or_else(|| item["location"]["start"]["line"].as_u64())
            .unwrap_or(1) as u32;
        let col = span["column"]
            .as_u64()
            .or_else(|| item["location"]["start"]["column"].as_u64())
            .unwrap_or(1) as u32;
        let code = item["code"]
            .as_str()
            .or_else(|| item["category"].as_str())
            .map(str::to_owned);
        if let Some(e) = make_entry(
            workspace_root,
            base_dir,
            file,
            (ln, col, None),
            sev,
            WorkspaceDiagToolchain::JsTsFast,
            (code, msg),
        ) {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
pub fn parse_ruff_entries(workspace_root: &Path, output: &str) -> Vec<WorkspaceDiagnosticEntry> {
    parse_ruff_entries_in(workspace_root, workspace_root, output)
}

/// Parses `ruff check --output-format=json` JSON array output.
pub fn parse_ruff_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(output)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let (Some(file), Some(msg)) = (item["filename"].as_str(), item["message"].as_str()) else {
            continue;
        };
        let ln = item["location"]["row"].as_u64().unwrap_or(1) as u32;
        let col = item["location"]["column"].as_u64().unwrap_or(1) as u32;
        let end = item["end_location"]["row"].as_u64().map(|r| {
            (
                r as u32,
                item["end_location"]["column"].as_u64().unwrap_or(1) as u32,
            )
        });
        let code = item["code"].as_str().map(str::to_owned);
        let sev = if code.as_deref().is_some_and(|c| c.starts_with(['E', 'F'])) {
            WorkspaceDiagSeverity::Error
        } else {
            WorkspaceDiagSeverity::Warning
        };
        if let Some(e) = make_entry(
            workspace_root,
            base_dir,
            file,
            (ln, col, end),
            sev,
            WorkspaceDiagToolchain::PythonFast,
            (code, msg),
        ) {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
pub fn parse_go_vet_entries(workspace_root: &Path, output: &str) -> Vec<WorkspaceDiagnosticEntry> {
    parse_go_vet_entries_in(workspace_root, workspace_root, output)
}

/// Parses real `go vet -json` stderr (skipping `# <pkg>` comment headers) and text fallback.
pub fn parse_go_vet_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let mut out = Vec::new();
    let json_only: String = output
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let de = serde_json::Deserializer::from_str(&json_only).into_iter::<serde_json::Value>();
    for val in de.flatten() {
        let Some(pkg_map) = val.as_object() else {
            continue;
        };
        for analyzers in pkg_map.values() {
            let Some(amap) = analyzers.as_object() else {
                continue;
            };
            for (analyzer, list) in amap {
                for item in list.as_array().into_iter().flatten() {
                    let (Some(posn), Some(msg)) = (item["posn"].as_str(), item["message"].as_str())
                    else {
                        continue;
                    };
                    let mut p = posn.rsplitn(3, ':');
                    let (c_s, l_s, f_s) = (p.next(), p.next(), p.next());
                    let (file, ln, col) = match (
                        f_s,
                        l_s.and_then(|v| v.parse().ok()),
                        c_s.and_then(|v| v.parse().ok()),
                    ) {
                        (Some(f), Some(l), Some(c)) => (f, l, c),
                        _ => (posn, 1, 1),
                    };
                    if let Some(e) = make_entry(
                        workspace_root,
                        base_dir,
                        file,
                        (ln, col, None),
                        WorkspaceDiagSeverity::Error,
                        WorkspaceDiagToolchain::Go,
                        (Some(analyzer.clone()), msg),
                    ) {
                        out.push(e);
                    }
                }
            }
        }
    }
    if out.is_empty() {
        for raw_line in output.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((file, rest1)) = line.split_once(':') else {
                continue;
            };
            if !file.ends_with(".go") {
                continue;
            }
            let Some((ln_s, rest2)) = rest1.split_once(':') else {
                continue;
            };
            let Ok(ln) = ln_s.parse::<u32>() else {
                continue;
            };
            let (col, msg) = match rest2.split_once(':') {
                Some((c_s, m)) if c_s.trim().parse::<u32>().is_ok() => {
                    (c_s.trim().parse::<u32>().unwrap_or(1), m.trim())
                }
                _ => (1, rest2.trim()),
            };
            if !msg.is_empty()
                && let Some(e) = make_entry(
                    workspace_root,
                    base_dir,
                    file,
                    (ln, col, None),
                    WorkspaceDiagSeverity::Error,
                    WorkspaceDiagToolchain::Go,
                    (None, msg),
                )
            {
                out.push(e);
            }
        }
    }
    out
}

#[cfg(test)]
pub fn parse_swift_entries(workspace_root: &Path, output: &str) -> Vec<WorkspaceDiagnosticEntry> {
    parse_swift_entries_in(workspace_root, workspace_root, output)
}

/// Parses `swift build` / `swiftc -typecheck` `path:line:col: error|warning: msg` output.
pub fn parse_swift_entries_in(
    workspace_root: &Path,
    base_dir: &Path,
    output: &str,
) -> Vec<WorkspaceDiagnosticEntry> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((path_part, rest1)) = line.trim().split_once(':') else {
            continue;
        };
        let Some((ln_s, rest2)) = rest1.split_once(':') else {
            continue;
        };
        let Some((col_s, rest)) = rest2.split_once(':') else {
            continue;
        };
        let (Ok(ln), Ok(col)) = (ln_s.parse::<u32>(), col_s.parse::<u32>()) else {
            continue;
        };
        let rest = rest.trim_start();
        let (sev, msg) = if let Some(m) = rest.strip_prefix("error:") {
            (WorkspaceDiagSeverity::Error, m.trim())
        } else if let Some(m) = rest.strip_prefix("warning:") {
            (WorkspaceDiagSeverity::Warning, m.trim())
        } else {
            continue;
        };
        if !msg.is_empty()
            && let Some(e) = make_entry(
                workspace_root,
                base_dir,
                path_part,
                (ln, col, None),
                sev,
                WorkspaceDiagToolchain::Swift,
                (None, msg),
            )
        {
            out.push(e);
        }
    }
    out
}

/// Filters via `PrivacyShield`, redacts secrets, sorts deterministically, and bounds to `max_bytes`.
pub fn sanitize_workspace_entries(
    entries: &[WorkspaceDiagnosticEntry],
    shield: &PrivacyShield,
    redactor: &SecretRedactor,
    max_bytes: usize,
) -> (Vec<WorkspaceDiagnosticEntry>, u32, u32, bool) {
    let mut clean: Vec<WorkspaceDiagnosticEntry> = Vec::new();
    for e in entries {
        if !crate::search::check_path_allowed(shield, &e.rel_path, false) {
            continue;
        }
        let msg = redact_text(&e.message, redactor);
        let code = e.code.as_deref().map(|c| redact_text(c, redactor));
        clean.push(WorkspaceDiagnosticEntry {
            rel_path: e.rel_path.clone(),
            line: e.line,
            column: e.column,
            end_line: e.end_line,
            end_column: e.end_column,
            severity: e.severity,
            toolchain: e.toolchain,
            code,
            message: msg,
        });
    }
    clean.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.column.cmp(&b.column))
            .then_with(|| a.message.cmp(&b.message))
    });
    let errors = clean
        .iter()
        .filter(|e| e.severity == WorkspaceDiagSeverity::Error)
        .count() as u32;
    let warnings = clean
        .iter()
        .filter(|e| e.severity == WorkspaceDiagSeverity::Warning)
        .count() as u32;
    let mut bounded = Vec::with_capacity(clean.len());
    let mut used = 0usize;
    let mut truncated = false;
    for item in clean {
        let sz = serde_json::to_vec(&item).map_or(max_bytes, |v| v.len()) + 2;
        if used.saturating_add(sz) > max_bytes {
            truncated = true;
            break;
        }
        used = used.saturating_add(sz);
        bounded.push(item);
    }
    (bounded, errors, warnings, truncated)
}

/// Deterministic offline root-cause cluster summary when `error_count >= 8` (`AI_DIAG_CLUSTER_THRESHOLD`).
pub fn deterministic_root_cause_summary(
    entries: &[WorkspaceDiagnosticEntry],
    redactor: &SecretRedactor,
) -> Option<String> {
    let errors: Vec<&WorkspaceDiagnosticEntry> = entries
        .iter()
        .filter(|e| e.severity == WorkspaceDiagSeverity::Error)
        .collect();
    if !should_cluster_with_ai(errors.len()) {
        return None;
    }
    let mut clusters: BTreeMap<String, usize> = BTreeMap::new();
    for e in &errors {
        let key = match e.code.as_deref() {
            Some(code) if !code.is_empty() => format!("{:?}:{code}", e.toolchain),
            _ => format!("{:?}:{}", e.toolchain, e.rel_path),
        };
        *clusters.entry(key).or_insert(0) += 1;
    }
    let mut ranked: Vec<(String, usize)> = clusters.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let top: Vec<String> = ranked
        .into_iter()
        .take(4)
        .map(|(k, n)| format!("{k} ({n})"))
        .collect();
    let raw = format!(
        "{} errors clustered across top root causes: {}",
        errors.len(),
        top.join(", ")
    );
    Some(redact_text(&raw, redactor))
}

fn severity_rank(s: WorkspaceDiagSeverity) -> u8 {
    match s {
        WorkspaceDiagSeverity::Error => 0,
        WorkspaceDiagSeverity::Warning => 1,
        WorkspaceDiagSeverity::Info => 2,
        WorkspaceDiagSeverity::Hint => 3,
    }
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

fn redact_text(raw: &str, redactor: &SecretRedactor) -> String {
    let stripped = strip_host_home_prefixes(raw);
    let redacted = if redactor.inspect(&stripped).is_ok() {
        stripped
    } else {
        redactor.redact_for_diagnostic(&stripped)
    };
    if redactor.inspect(&redacted).is_ok() {
        redacted
    } else {
        "[redacted diagnostic]".to_owned()
    }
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
