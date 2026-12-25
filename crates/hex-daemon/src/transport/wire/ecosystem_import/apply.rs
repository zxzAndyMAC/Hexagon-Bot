//! Approved ecosystem item persistence (dormant MCP servers & redacted commands).

use super::{DIR_FLAGS, ScannedItem, open_root, open_subpath, read_safe_file, safe_public_name};
use crate::transport::wire::*;
use hex_core::{
    SecretRedactor,
    ecosystem_import::{
        EcosystemCandidate, EcosystemDiffStatus as CoreDiff, EcosystemItemKind as CoreKind,
        EcosystemSourceKind as CoreSource, ExistingEcosystemItem, SanitizedMcpServer,
    },
    harness_primitives::DEFAULT_MCP_IDLE_TIMEOUT_MS,
    slash_commands::MAX_SLASH_TEMPLATE_BYTES,
};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, open, openat, renameat},
    sys::stat::{Mode, SFlag, fstatat},
    unistd::{UnlinkatFlags, unlinkat},
};
use std::{collections::BTreeSet, fs::File, io::Write, path::Path};

pub(super) fn map_source(s: CoreSource) -> EcosystemSourceKind {
    match s {
        CoreSource::ClaudeCode => EcosystemSourceKind::ClaudeCode,
        CoreSource::Codex => EcosystemSourceKind::Codex,
        CoreSource::Cursor => EcosystemSourceKind::Cursor,
        CoreSource::WorkspaceLocal => EcosystemSourceKind::WorkspaceLocal,
    }
}

pub(super) fn map_kind(k: CoreKind) -> EcosystemItemKind {
    match k {
        CoreKind::McpServer => EcosystemItemKind::McpServer,
        CoreKind::Skill => EcosystemItemKind::Skill,
        CoreKind::RuleFile => EcosystemItemKind::RuleFile,
        CoreKind::SlashCommand => EcosystemItemKind::SlashCommand,
    }
}

pub(super) fn map_diff(d: CoreDiff) -> EcosystemDiffStatus {
    match d {
        CoreDiff::New => EcosystemDiffStatus::New,
        CoreDiff::Conflict => EcosystemDiffStatus::Conflict,
        CoreDiff::AlreadyExists => EcosystemDiffStatus::AlreadyExists,
    }
}

fn valid_cmd_filename(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn mcp_fingerprint(reg: &multiplexer::approved::Registration) -> String {
    let mut keys: BTreeSet<String> = BTreeSet::new();
    let (cmd, args, url): (Option<String>, Vec<String>, Option<String>) = match &reg.transport {
        McpServerTransportSpec::Stdio {
            command,
            args,
            env_keys,
        } => {
            keys.extend(env_keys.iter().cloned());
            (Some(command.clone()), args.clone(), None)
        }
        McpServerTransportSpec::StreamableHttp { endpoint_url } => {
            (None, Vec::new(), Some(endpoint_url.clone()))
        }
    };
    for r in &reg.summary.secret_refs {
        if let Some(k) = r.redacted_label.rsplit([':', '/']).next()
            && !k.is_empty()
        {
            keys.insert(k.to_owned());
        }
    }
    let key_vec: Vec<String> = keys.into_iter().collect();
    let src = format!(
        "mcp|{}|{cmd:?}|{args:?}|{url:?}|{key_vec:?}",
        reg.summary.name
    );
    hex_core::sha256(src.as_bytes()).to_hex()
}

pub(super) fn existing_items(
    db: &Connection,
    scope: &Option<WorkspaceScopeId>,
    data_root: &Path,
) -> Result<Vec<ExistingEcosystemItem>> {
    let mut out = Vec::new();
    for reg in multiplexer::approved::registered(db, scope)? {
        out.push(ExistingEcosystemItem {
            kind: CoreKind::McpServer,
            name: reg.summary.name.clone(),
            fingerprint: mcp_fingerprint(&reg),
        });
    }
    if let Some(dfd) = open_root(data_root)
        && let Some(cdir) = open_subpath(&dfd, &["commands"])
        && let Ok(mut rd) = Dir::openat(&cdir, ".", DIR_FLAGS, Mode::empty())
    {
        for e in rd.iter().flatten() {
            if let Ok(name) = e.file_name().to_str()
                && let Some(stem) = name.strip_suffix(".md")
                && let Some(body) = read_safe_file(&cdir, &[], name, MAX_SLASH_TEMPLATE_BYTES)
            {
                out.push(ExistingEcosystemItem {
                    kind: CoreKind::SlashCommand,
                    name: stem.to_owned(),
                    fingerprint: hex_core::sha256(body.as_bytes()).to_hex(),
                });
            }
        }
    }
    Ok(out)
}

fn has_bad_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
}

fn build_mcp_transport(
    cand: &EcosystemCandidate,
    srv: &SanitizedMcpServer,
    red: &SecretRedactor,
) -> Result<(McpServerTransportSpec, Vec<SecretRefDescriptor>)> {
    valid(
        !srv.name.trim().is_empty()
            && srv.name.len() <= 128
            && !has_bad_chars(&srv.name)
            && cand.redacted_secret_keys.len() <= 32,
    )?;
    clean_service_name(&srv.name, 128)?;
    let transport = if let Some(ref cmd) = srv.command {
        valid(
            !cmd.trim().is_empty()
                && cmd.len() <= 1024
                && !has_bad_chars(cmd)
                && srv.args.len() <= 128
                && srv.env_placeholders.len() <= 64,
        )?;
        red.inspect(cmd)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        for arg in &srv.args {
            valid(arg.len() <= 2048 && !has_bad_chars(arg))?;
            red.inspect(arg)
                .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        }
        let mut env_keys = Vec::with_capacity(srv.env_placeholders.len());
        for p in &srv.env_placeholders {
            valid(
                (1..=128).contains(&p.key.len())
                    && !p.key.as_bytes()[0].is_ascii_digit()
                    && p.key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            )?;
            env_keys.push(p.key.clone());
        }
        McpServerTransportSpec::Stdio {
            command: cmd.clone(),
            args: srv.args.clone(),
            env_keys,
        }
    } else if let Some(ref url) = srv.url {
        valid(url.len() <= 2048 && !has_bad_chars(url) && !url.contains('#'))?;
        red.inspect(url)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        let base_url = url.split_once('?').map_or(url.as_str(), |(u, _)| u);
        valid(
            base_url.starts_with("https://") || hex_agent::provider_loopback::is_loopback(base_url),
        )?;
        hex_agent::provider_url::preview(hex_agent::Api::OpenAiChat, base_url)
            .map_err(|_| Error::Invalid)?;
        McpServerTransportSpec::StreamableHttp {
            endpoint_url: url.clone(),
        }
    } else {
        return Err(Error::Invalid);
    };
    let name_part = audit::truncate_utf8(&safe_public_name(&srv.name), 48);
    let mut refs = Vec::with_capacity(cand.redacted_secret_keys.len());
    for key in &cand.redacted_secret_keys {
        valid(
            !key.is_empty()
                && key.len() <= 64
                && !has_bad_chars(key)
                && !key.chars().any(|c| matches!(c, ':' | '/' | '\\')),
        )?;
        let lbl = format!("keychain:mcp/{name_part}/{key}");
        valid(lbl.len() <= 128 && !has_bad_chars(&lbl))?;
        red.inspect(&lbl)
            .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        refs.push(SecretRefDescriptor {
            scheme: SecretRefScheme::Keychain,
            redacted_label: lbl,
            credential_handle_id: None,
        });
    }
    Ok((transport, refs))
}

fn check_regular_target(dir: &File, target: &str) -> Result<bool> {
    match fstatat(dir, target, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let kind = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
            if kind != SFlag::S_IFREG || st.st_nlink != 1 {
                return Err(Error::Denied);
            }
            Ok(true)
        }
        Err(Errno::ENOENT) => Ok(false),
        Err(_) => Err(Error::Denied),
    }
}

fn write_imported_command(
    data_root: &Path,
    name: &str,
    body: &str,
    overwrite: bool,
) -> Result<bool> {
    valid(valid_cmd_filename(name))?;
    let dir_path = data_root.join("commands");
    crate::upgrade::private(&dir_path)?;
    let dir = File::from(open(&dir_path, DIR_FLAGS, Mode::empty()).map_err(|_| Error::Denied)?);
    let target = format!("{name}.md");
    if check_regular_target(&dir, &target)? {
        let same =
            read_safe_file(&dir, &[], &target, MAX_SLASH_TEMPLATE_BYTES).is_some_and(|cur| {
                hex_core::sha256(cur.as_bytes()) == hex_core::sha256(body.as_bytes())
            });
        if same || !overwrite {
            return Ok(false);
        }
    }
    let tmp_name = format!(".{name}.{}.tmp", fresh());
    let flags =
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut tmp = File::from(
        openat(
            &dir,
            tmp_name.as_str(),
            flags,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(|_| Error::Denied)?,
    );
    if let Err(e) = tmp.write_all(body.as_bytes()).and_then(|()| tmp.sync_all()) {
        let _ = unlinkat(&dir, tmp_name.as_str(), UnlinkatFlags::NoRemoveDir);
        return Err(e.into());
    }
    drop(tmp);
    if check_regular_target(&dir, &target).is_err()
        || renameat(&dir, tmp_name.as_str(), &dir, target.as_str()).is_err()
    {
        let _ = unlinkat(&dir, tmp_name.as_str(), UnlinkatFlags::NoRemoveDir);
        return Err(Error::Denied);
    }
    dir.sync_all()?;
    Ok(true)
}

pub(super) fn persist_selected(
    k: &Kernel,
    workspace_scope_id: Option<WorkspaceScopeId>,
    selected: Vec<&ScannedItem>,
    overwrite_conflicts: bool,
    required: bool,
) -> Result<A> {
    let red = SecretRedactor::new();
    let data_root = crate::upgrade::data_root(&k.store.root).to_path_buf();
    let (mut prepared_mcp, mut prepared_cmds) = (Vec::new(), Vec::new());
    for item in selected {
        let keys: Vec<String> = item
            .proto
            .redacted_secret_keys
            .iter()
            .map(|k2| format!("{}:{k2}", item.proto.name))
            .collect();
        if let Some(ref srv) = item.candidate.mcp_server {
            let (transport, refs) = build_mcp_transport(&item.candidate, srv, &red)?;
            prepared_mcp.push((
                srv.name.clone(),
                item.candidate.fingerprint.clone(),
                transport,
                refs,
                keys,
            ));
        } else if let Some(ref body) = item.command_body {
            valid(valid_cmd_filename(&item.candidate.name))?;
            prepared_cmds.push((item.candidate.name.clone(), body.clone(), keys));
        }
    }
    let sc = workspace_scope_id;
    let (mut imported_count, mut skipped_count, mut pending_keychain_bindings) =
        k.store.db.write(move |db| {
            let (mut imp, mut skip, mut pending) = (0u32, 0u32, Vec::new());
            for (name, cand_fp, transport, secret_refs, keys) in prepared_mcp {
                let existing = multiplexer::approved::registered(db, &sc)?;
                if let Some(old) = existing
                    .into_iter()
                    .find(|o| o.summary.name.eq_ignore_ascii_case(&name))
                {
                    if mcp_fingerprint(&old) == cand_fp || !overwrite_conflicts {
                        skip = skip.saturating_add(1);
                        continue;
                    }
                    old.delete(db)?;
                }
                let idle = Some(safe(DEFAULT_MCP_IDLE_TIMEOUT_MS)?);
                let rss = Some(safe(256 * 1024 * 1024)?);
                let fp = hex_core::sha256(
                    json(&(&name, &transport, &sc, false, idle, rss, &secret_refs))?.as_bytes(),
                );
                let server = McpServerSummary {
                    server_id: fresh().into(),
                    name,
                    server_fingerprint: fp.to_hex().into(),
                    workspace_scope_id: sc.clone(),
                    enabled: false,
                    shared_across_sessions: false,
                    state: McpServerState::Dormant,
                    cached_tool_count: 0,
                    cached_tools: vec![],
                    idle_timeout_ms: safe(DEFAULT_MCP_IDLE_TIMEOUT_MS)?,
                    scale_to_zero_remaining_ms: None,
                    observed_rss_bytes: SafeU64::ZERO,
                    max_rss_bytes: safe(256 * 1024 * 1024)?,
                    spawn_count: SafeU64::ZERO,
                    secret_refs,
                    lazy_search_active: false,
                    exposed_schema_bytes: None,
                };
                multiplexer::approved::insert(db, transport, server)?;
                pending.extend(keys);
                imp = imp.saturating_add(1);
            }
            Ok((imp, skip, pending))
        })?;
    for (name, body, keys) in prepared_cmds {
        if write_imported_command(&data_root, &name, &body, overwrite_conflicts)? {
            imported_count = imported_count.saturating_add(1);
            pending_keychain_bindings.extend(keys);
        } else {
            skipped_count = skipped_count.saturating_add(1);
        }
    }
    let detail = format!(
        "imported={imported_count} skipped={skipped_count} pending_keys={}",
        pending_keychain_bindings.len()
    );
    let sev = if required {
        NeedsYouSeverity::High
    } else {
        NeedsYouSeverity::Info
    };
    k.store.db.write(move |db| {
        audit::append(
            db,
            AuditEventCategory::EcosystemImport,
            sev,
            None,
            "Ecosystem config imported",
            &detail,
            "imported",
        )
        .map(drop)
    })?;
    k.changes.notify();
    Ok(A::EcosystemImported {
        imported_count,
        skipped_count,
        pending_keychain_bindings,
    })
}
