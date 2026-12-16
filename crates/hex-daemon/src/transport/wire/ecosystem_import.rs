//! Read-only external ecosystem scanner (`ScanEcosystemConfigs`) and gated importer
//! (`ApplyEcosystemImport`) with 100% secret stripping and host-approval verification.

mod apply;

use super::*;
use hex_core::{
    HexignoreState, PrivacyShield, SecretRedactor,
    ecosystem_import::{
        EcosystemCandidate, EcosystemDiffStatus as CoreDiff, EcosystemItemKind as CoreKind,
        EcosystemSourceKind as CoreSource, MAX_ECOSYSTEM_CONFIG_BYTES, compute_ecosystem_diff,
        normalize_ecosystem_item, parse_claude_mcp_json, parse_codex_config_toml,
        parse_cursor_mcp_json,
    },
    slash_commands::MAX_SLASH_TEMPLATE_BYTES,
};
use nix::{
    dir::Dir,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) const DIR_FLAGS: OFlag = OFlag::from_bits_truncate(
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

pub(super) struct ScannedItem {
    pub(super) proto: EcosystemImportItem,
    pub(super) candidate: EcosystemCandidate,
    pub(super) command_body: Option<String>,
}

pub(super) fn open_root(path: &Path) -> Option<File> {
    let canon = path.canonicalize().ok()?;
    let m = canon.symlink_metadata().ok()?;
    (m.is_dir() && !m.file_type().is_symlink())
        .then(|| File::open(&canon).ok())
        .flatten()
}

pub(super) fn open_subpath(root: &File, segments: &[&str]) -> Option<File> {
    let mut cur = root.try_clone().ok()?;
    for seg in segments {
        let next = File::from(openat(&cur, *seg, DIR_FLAGS, Mode::empty()).ok()?);
        if !next.metadata().ok()?.is_dir() {
            return None;
        }
        cur = next;
    }
    Some(cur)
}

pub(super) fn read_safe_file(
    root: &File,
    segments: &[&str],
    name: &str,
    max_bytes: usize,
) -> Option<String> {
    let dir = open_subpath(root, segments)?;
    let st = fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).ok()?;
    let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
    if kind != SFlag::S_IFREG
        || st.st_nlink != 1
        || st.st_size < 0
        || (st.st_size as usize) > max_bytes
    {
        return None;
    }
    let file = File::from(openat(&dir, name, FILE_FLAGS, Mode::empty()).ok()?);
    let m = file.metadata().ok()?;
    if !m.is_file() || m.nlink() != 1 || m.len() > max_bytes as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    (&file)
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > max_bytes || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub(super) fn safe_public_name(raw: &str) -> String {
    let clean_name: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .take(96)
        .collect();
    if clean_name.trim().is_empty() {
        "imported-item".to_owned()
    } else {
        clean_name
    }
}

fn open_workspace_for_scan(
    k: &Kernel,
    s: &Session,
    scope: &WorkspaceScopeId,
) -> Result<(PathBuf, PrivacyShield)> {
    let _owner = k.owner(s, None, Some(scope.clone()))?;
    let path = k.directory(scope)?;
    if path.iter().any(|p| p.eq_ignore_ascii_case(".git"))
        || path.canonicalize().map_err(|_| Error::Denied)? != path
        || !workspace::allowed(&path)?
    {
        return Err(Error::Denied);
    }
    let fd = File::open(&path).map_err(|_| Error::Denied)?;
    let shield = workspace_policy::load_shield_at_dir(&fd);
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    Ok((path, shield))
}

fn scan_workspace_commands(
    wfd: &File,
    shield: &PrivacyShield,
    red: &SecretRedactor,
    out: &mut Vec<(EcosystemCandidate, Option<String>)>,
) {
    let Some(dir) = open_subpath(wfd, &[".claude", "commands"]) else {
        return;
    };
    let Ok(mut rd) = Dir::openat(&dir, ".", DIR_FLAGS, Mode::empty()) else {
        return;
    };
    let mut names: Vec<String> = rd
        .iter()
        .flatten()
        .filter_map(|e| e.file_name().to_str().ok().map(str::to_owned))
        .filter(|n| n.ends_with(".md"))
        .collect();
    names.sort();
    for name in names.into_iter().take(64) {
        if !shield
            .evaluate(&format!(".claude/commands/{name}"), false)
            .is_allowed()
        {
            continue;
        }
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if let Some(raw) = read_safe_file(&dir, &[], &name, MAX_SLASH_TEMPLATE_BYTES) {
            let body = if red.inspect(&raw).is_ok() {
                raw
            } else {
                red.redact_for_diagnostic(&raw)
            };
            let cand = normalize_ecosystem_item(
                CoreSource::WorkspaceLocal,
                CoreKind::SlashCommand,
                stem,
                &format!("Workspace slash command /{stem}"),
                &body,
                red,
            );
            out.push((cand, Some(body)));
        }
    }
}

fn scan_sources(
    home: Option<&Path>,
    ws: Option<(&Path, &PrivacyShield)>,
    red: &SecretRedactor,
) -> Vec<(EcosystemCandidate, Option<String>)> {
    let mut out = Vec::new();
    let mut push = |list: Vec<EcosystemCandidate>| {
        out.extend(list.into_iter().map(|c| (c, None)));
    };
    if let Some(hfd) = home.and_then(open_root) {
        if let Some(t) = read_safe_file(&hfd, &[], ".claude.json", MAX_ECOSYSTEM_CONFIG_BYTES)
            && let Ok(c) = parse_claude_mcp_json(CoreSource::ClaudeCode, &t, red)
        {
            push(c);
        }
        if let Some(t) = read_safe_file(
            &hfd,
            &[".claude"],
            "settings.json",
            MAX_ECOSYSTEM_CONFIG_BYTES,
        ) && let Ok(c) = parse_claude_mcp_json(CoreSource::ClaudeCode, &t, red)
        {
            push(c);
        }
        if let Some(t) =
            read_safe_file(&hfd, &[".codex"], "config.toml", MAX_ECOSYSTEM_CONFIG_BYTES)
            && let Ok(c) = parse_codex_config_toml(&t, red)
        {
            push(c);
        }
        if let Some(t) = read_safe_file(&hfd, &[".cursor"], "mcp.json", MAX_ECOSYSTEM_CONFIG_BYTES)
            && let Ok(c) = parse_cursor_mcp_json(CoreSource::Cursor, &t, red)
        {
            push(c);
        }
    }
    if let Some((ws_path, shield)) = ws
        && let Some(wfd) = open_root(ws_path)
    {
        if shield.evaluate(".mcp.json", false).is_allowed()
            && let Some(t) = read_safe_file(&wfd, &[], ".mcp.json", MAX_ECOSYSTEM_CONFIG_BYTES)
            && let Ok(c) = parse_claude_mcp_json(CoreSource::WorkspaceLocal, &t, red)
        {
            push(c);
        }
        if shield.evaluate(".cursor/mcp.json", false).is_allowed()
            && let Some(t) =
                read_safe_file(&wfd, &[".cursor"], "mcp.json", MAX_ECOSYSTEM_CONFIG_BYTES)
            && let Ok(c) = parse_cursor_mcp_json(CoreSource::WorkspaceLocal, &t, red)
        {
            push(c);
        }
        scan_workspace_commands(&wfd, shield, red, &mut out);
    }
    out
}

impl Kernel {
    fn scan_internal(
        &self,
        s: &Session,
        scope: &Option<WorkspaceScopeId>,
    ) -> Result<(Vec<ScannedItem>, Option<String>)> {
        let red = SecretRedactor::new();
        let ws = scope
            .as_ref()
            .map(|id| open_workspace_for_scan(self, s, id))
            .transpose()?;
        let home = self.host.home_dir();
        let ws_ref = ws.as_ref().map(|(p, sh)| (p.as_path(), sh));
        let raw_items = scan_sources(home.as_deref(), ws_ref, &red);
        let (mut seen_ids, mut cands, mut bodies) = (HashSet::new(), Vec::new(), HashMap::new());
        for (c, body) in raw_items {
            if seen_ids.insert(c.item_id.clone()) {
                if let Some(b) = body {
                    bodies.insert(c.item_id.clone(), b);
                }
                cands.push(c);
            }
        }
        let data_root = crate::upgrade::data_root(&self.store.root).to_path_buf();
        let sc = scope.clone();
        let existing = self
            .store
            .db
            .call(move |db| apply::existing_items(db, &sc, &data_root))?;
        let mut diffs = compute_ecosystem_diff(cands, &existing);
        diffs.sort_by(|a, b| a.candidate.item_id.cmp(&b.candidate.item_id));
        let (mut items, mut conflicts, mut dup_names, mut multi) = (
            Vec::with_capacity(diffs.len()),
            0usize,
            HashSet::new(),
            false,
        );
        for d in diffs {
            conflicts += usize::from(d.diff_status == CoreDiff::Conflict);
            multi |= !dup_names.insert((d.candidate.kind, d.candidate.name.to_ascii_lowercase()));
            let body = bodies.remove(&d.candidate.item_id);
            let proto = EcosystemImportItem {
                item_id: d.candidate.item_id.clone(),
                source: apply::map_source(d.candidate.source),
                kind: apply::map_kind(d.candidate.kind),
                name: safe_public_name(&d.candidate.name),
                diff_status: apply::map_diff(d.diff_status),
                redacted_secret_keys: d.candidate.redacted_secret_keys.clone(),
                summary: audit::sanitize_text(&d.candidate.summary, 256, &red),
            };
            items.push(ScannedItem {
                proto,
                candidate: d.candidate,
                command_body: body,
            });
        }
        let hint = (conflicts > 0 || multi).then(|| {
            format!(
                "Detected {conflicts} conflict(s) across external configs; review duplicates before overwrite."
            )
        });
        Ok((items, hint))
    }

    pub(super) fn scan_ecosystem_configs(
        &self,
        s: &Session,
        workspace_scope_id: Option<WorkspaceScopeId>,
    ) -> Result<R> {
        let (scanned, ai_conflict_hint) = self.scan_internal(s, &workspace_scope_id)?;
        Ok(R::EcosystemScanResult {
            items: scanned.into_iter().map(|i| i.proto).collect(),
            ai_conflict_hint,
            scanned_at_ms: now()?,
        })
    }

    pub(super) fn apply_ecosystem_import(
        &self,
        s: &Session,
        workspace_scope_id: Option<WorkspaceScopeId>,
        selected_item_ids: Vec<String>,
        overwrite_conflicts: bool,
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    ) -> Result<A> {
        valid(
            !selected_item_ids.is_empty()
                && selected_item_ids.len() <= MAX_ECOSYSTEM_SELECTED_ITEMS,
        )?;
        let mut uniq = HashSet::with_capacity(selected_item_ids.len());
        valid(selected_item_ids.iter().all(|id| uniq.insert(id.as_str())))?;
        let (scanned, _) = self.scan_internal(s, &workspace_scope_id)?;
        let mut selected = Vec::with_capacity(selected_item_ids.len());
        let mut selected_proto = Vec::with_capacity(selected_item_ids.len());
        for want in &selected_item_ids {
            let item = scanned
                .iter()
                .find(|i| &i.proto.item_id == want)
                .ok_or(Error::Denied)?;
            selected_proto.push(item.proto.clone());
            selected.push(item);
        }
        let required = overwrite_conflicts
            || selected_proto.iter().any(|i| {
                i.kind == EcosystemItemKind::McpServer
                    || i.diff_status == EcosystemDiffStatus::Conflict
            });
        if required {
            let receipt = host_approval_receipt_id.ok_or(Error::Denied)?;
            self.approve_ecosystem_import(
                s,
                &receipt,
                &workspace_scope_id,
                &selected_item_ids,
                overwrite_conflicts,
                &selected_proto,
            )?;
        }
        apply::persist_selected(
            self,
            workspace_scope_id,
            selected,
            overwrite_conflicts,
            required,
        )
    }
}
