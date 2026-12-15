//! Trusted root-FD `.hexignore` PrivacyShield loader and on-demand bounded context policy snapshot.
use super::*;
use hex_core::{
    HexignoreState, MAX_HEXIGNORE_BYTES as CORE_MAX_HEXIGNORE_BYTES, PrivacyShield,
    is_index_noise_dir,
};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
};
use std::{fs::File, io::Read, os::unix::fs::MetadataExt, path::Path};

mod instructions;
use instructions::discover_instructions;

const MAX_SCAN_DEPTH: usize = 6;
const MAX_SCAN_ENTRIES: usize = 2048;

fn open_dir_fd_only(path: &Path) -> Result<File> {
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

/// Loads `.hexignore` from an already-validated workspace root directory FD fail-closed.
pub(super) fn load_shield_at_dir(root_fd: &File) -> PrivacyShield {
    let fd = match openat(
        root_fd,
        ".hexignore",
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return PrivacyShield::absent(),
        Err(Errno::ELOOP) => return PrivacyShield::fail_closed("symlink .hexignore is forbidden"),
        Err(err) => return PrivacyShield::fail_closed(format!("failed to open .hexignore: {err}")),
    };
    let file = File::from(fd);
    let Ok(meta) = file.metadata() else {
        return PrivacyShield::fail_closed("failed to stat .hexignore");
    };
    if !meta.is_file() || meta.nlink() != 1 {
        return PrivacyShield::fail_closed("non-regular or hardlinked .hexignore");
    }
    let limit = CORE_MAX_HEXIGNORE_BYTES as u64 + 1;
    let mut bytes = Vec::new();
    if (&file).take(limit).read_to_end(&mut bytes).is_err() {
        return PrivacyShield::fail_closed("failed to read .hexignore");
    }
    match PrivacyShield::from_hexignore_bytes(&bytes) {
        Ok(shield) => shield,
        Err(err) => PrivacyShield::fail_closed(err.to_string()),
    }
}

pub(super) fn open_scope_root(
    k: &Kernel,
    s: &Session,
    session_id: &SessionId,
    scope: &WorkspaceScopeId,
) -> Result<(File, PrivacyShield)> {
    let owner = match k.owner(s, Some(session_id.clone()), Some(scope.clone())) {
        Ok(owner) => owner,
        Err(Error::Denied | Error::Stale) => return Err(Error::Denied),
        Err(err) => return Err(err),
    };
    let generation = owner.generation.ok_or(Error::Denied)?;
    let path = k.directory(scope)?;
    if path.iter().any(|part| part.eq_ignore_ascii_case(".git"))
        || path.canonicalize().map_err(|_| Error::Denied)? != path
        || !workspace::allowed(&path)?
        || crate::memory::WorkspaceScope::resolve(Some(&path))?
            .id()
            .as_deref()
            != Some(scope.as_str())
    {
        return Err(Error::Denied);
    }
    let dir_fd = open_dir_fd_only(&path)?;
    let fd_fp = workspace::directory_fingerprint(&path, &dir_fd.metadata()?)?;
    let sid = session_id.clone();
    let scope_id = scope.clone();
    k.store.db.call(move |db| {
        workspace::check_session(db, sid.as_str(), &scope_id)?;
        turns::admission::open(db, &generation)?;
        if !workspace::selected(db, &scope_id, &generation, &fd_fp)?
            || db.query_row(
                "SELECT count(*) FROM workspace_paths WHERE generation=?",
                [&generation],
                |r| r.get::<_, u32>(0),
            )? != 1
        {
            return Err(Error::Denied);
        }
        Ok(())
    })?;
    let shield = load_shield_at_dir(&dir_fd);
    Ok((dir_fd, shield))
}

pub(super) fn shield_for_session(
    k: &Kernel,
    s: &Session,
    session_id: &SessionId,
) -> Result<PrivacyShield> {
    let sid = session_id.clone();
    let scope = k.store.db.call(move |db| {
        let summary = SessionSummary::get(db, &sid)?;
        Ok(summary.workspace.scope_id().cloned())
    })?;
    let Some(scope) = scope else {
        return Ok(PrivacyShield::absent());
    };
    let (_, shield) = open_scope_root(k, s, session_id, &scope)?;
    Ok(shield)
}

#[derive(Default)]
struct ScanCounters {
    visited: usize,
    shielded: u64,
    truncated: bool,
}

fn scan_shielded(
    dir: &File,
    shield: &PrivacyShield,
    prefix: &str,
    depth: usize,
    counts: &mut ScanCounters,
) -> Result<()> {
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
        if matches!(name, "." | "..") {
            continue;
        }
        names.push(name.to_owned());
    }
    names.sort();
    for name in names {
        if counts.visited >= MAX_SCAN_ENTRIES {
            counts.truncated = true;
            return Ok(());
        }
        counts.visited += 1;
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
        if shield.evaluate(&rel, is_dir).is_blocked() {
            counts.shielded = counts.shielded.saturating_add(1);
            continue;
        }
        if is_dir
            && depth < MAX_SCAN_DEPTH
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
            scan_shielded(&sub, shield, &rel, depth + 1, counts)?;
            if counts.truncated {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn to_wire_hexignore_status(state: &HexignoreState) -> HexignoreStatus {
    match state {
        HexignoreState::Absent => HexignoreStatus::Absent,
        HexignoreState::Active { rule_count } => HexignoreStatus::Active {
            rule_count: *rule_count,
        },
        HexignoreState::Error { reason } => HexignoreStatus::Error {
            reason: reason.clone(),
        },
    }
}

pub(super) fn load_session_instructions(
    k: &Kernel,
    s: &Session,
    session_id: &SessionId,
) -> Result<(u64, Option<String>)> {
    let sid = session_id.clone();
    let scope = k.store.db.call(move |db| {
        let summary = SessionSummary::get(db, &sid)?;
        Ok(summary.workspace.scope_id().cloned())
    })?;
    let Some(scope) = scope else {
        return Ok((0, None));
    };
    let (root_fd, shield) = match open_scope_root(k, s, session_id, &scope) {
        Ok(pair) => pair,
        Err(Error::Denied | Error::Stale) => return Ok((0, None)),
        Err(err) => return Err(err),
    };
    let discovered = discover_instructions(&root_fd, &shield)?;
    Ok((discovered.total_tokens, discovered.prompt_text))
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    let Q::GetWorkspaceContextPolicy { session_id } = q else {
        return Err(Error::Invalid);
    };
    let sid = session_id.clone();
    let scope = k.store.db.call(move |db| {
        let summary = SessionSummary::get(db, &sid)?;
        workspace::check(db, &summary)?;
        Ok(summary.workspace.scope_id().cloned())
    })?;
    let Some(scope_id) = scope else {
        return Ok(R::WorkspaceContextPolicy {
            policy: WorkspaceContextPolicySnapshot {
                session_id,
                workspace_scope_id: None,
                instruction_files: Vec::new(),
                total_instruction_tokens: SafeU64::ZERO,
                hexignore_status: HexignoreStatus::Absent,
                builtin_shield_active: true,
                shielded_entry_count: SafeU64::ZERO,
                scan_truncated: false,
            },
        });
    };
    let (root_fd, shield) = open_scope_root(k, s, &session_id, &scope_id)?;
    let discovered = discover_instructions(&root_fd, &shield)?;
    let mut counts = ScanCounters::default();
    scan_shielded(&root_fd, &shield, "", 1, &mut counts)?;
    Ok(R::WorkspaceContextPolicy {
        policy: WorkspaceContextPolicySnapshot {
            session_id,
            workspace_scope_id: Some(scope_id),
            instruction_files: discovered.files,
            total_instruction_tokens: safe(discovered.total_tokens)?,
            hexignore_status: to_wire_hexignore_status(shield.state()),
            builtin_shield_active: true,
            shielded_entry_count: safe(counts.shielded)?,
            scan_truncated: counts.truncated,
        },
    })
}
