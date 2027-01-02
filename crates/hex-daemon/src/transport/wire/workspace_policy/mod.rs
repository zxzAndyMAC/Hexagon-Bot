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
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

mod cache;
mod instructions;
pub(in crate::transport::wire) use cache::{
    FastSessionInstructions, evict_session as evict_session_hint,
    try_fast as try_fast_session_instructions,
};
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

fn open_scope_root_meta(
    k: &Kernel,
    s: &Session,
    session_id: &SessionId,
    scope: &WorkspaceScopeId,
) -> Result<(File, String, PathBuf, String)> {
    let owner = match k.owner(s, Some(session_id.clone()), Some(scope.clone())) {
        Ok(owner) => owner,
        Err(Error::Denied | Error::Stale) => return Err(Error::Denied),
        Err(err) => return Err(err),
    };
    let path = k.active_skill_path(&owner)?;
    let generation = owner.generation.ok_or(Error::Denied)?;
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
    let gen_check = generation.clone();
    let fp_check = fd_fp.clone();
    k.store.db.call(move |db| {
        workspace::check_session(db, sid.as_str(), &scope_id)?;
        turns::admission::open(db, &gen_check)?;
        if resources::active_root(db, &scope_id, &gen_check)?.directory != fp_check {
            return Err(Error::Denied);
        }
        Ok(())
    })?;
    Ok((dir_fd, generation, path, fd_fp))
}

pub(super) fn open_scope_root(
    k: &Kernel,
    s: &Session,
    session_id: &SessionId,
    scope: &WorkspaceScopeId,
) -> Result<(File, PrivacyShield)> {
    let (dir_fd, _, _, _) = open_scope_root_meta(k, s, session_id, scope)?;
    let shield = load_shield_at_dir(&dir_fd);
    Ok((dir_fd, shield))
}

pub(in crate::transport::wire) enum FastDbCheck {
    ConfirmedIdle,
    ConfirmedNeedsCompact(String),
    Drift,
}

/// Only for a root just verified on disk by probe_hit. Compare the first
/// persisted_roots row in scope order, even if an older root matches.
pub(super) fn confirm_session_db(
    db: &Connection,
    sid: &SessionId,
    scope: &WorkspaceScopeId,
    generation: &str,
    dir_fp: &str,
    path: &Path,
) -> Result<FastDbCheck> {
    use rusqlite::OptionalExtension;
    let Some(path) = path.to_str() else {
        return Ok(FastDbCheck::Drift);
    };
    let mut stmt = db.prepare_cached(
        "SELECT
            json_extract(s.body, '$.workspace.scope_id') = ?2,
            coalesce(json_extract(s.body, '$.is_running'), 0),
            coalesce(json_extract(s.body, '$.archived'), 0),
            coalesce(json_extract(s.body, '$.last_seq'), 0),
            EXISTS(SELECT 1 FROM workspace_sessions JOIN workspace_bindings USING(generation)
                   WHERE id=?1 AND scope=?2 AND generation=?3),
            NOT EXISTS(SELECT 1 FROM wire_records WHERE kind='Closing' AND id=?3),
            (SELECT r.generation = ?3 AND r.directory = ?4 AND r.canonical_path = ?5
             FROM workspace_bindings b
             JOIN workspace_paths p ON p.generation = b.generation
             JOIN workspace_path_roots r
               ON r.generation = p.generation AND r.directory = p.directory
             WHERE b.scope = ?2
             ORDER BY r.selected_at_ms DESC, r.rowid DESC LIMIT 1),
            s.body
         FROM wire_records s WHERE s.kind='SessionSummary' AND s.id=?1",
    )?;
    let row = stmt
        .query_row(
            rusqlite::params![sid.as_str(), scope.as_str(), generation, dir_fp, path],
            |r| {
                Ok((
                    r.get::<_, Option<bool>>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, Option<bool>>(6)?,
                    r.get::<_, String>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((scope_ok, running, archived, last_seq, bound, open, selected, body)) = row else {
        return Ok(FastDbCheck::Drift);
    };
    if scope_ok != Some(true) || !bound || !open || selected != Some(true) {
        return Ok(FastDbCheck::Drift);
    }
    if running || archived || last_seq <= 0 {
        return Ok(FastDbCheck::ConfirmedIdle);
    }
    Ok(FastDbCheck::ConfirmedNeedsCompact(body))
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
        cache::evict_session(k, session_id);
        return Ok((0, None));
    };
    let (root_fd, generation, path, dir_fp) = match open_scope_root_meta(k, s, session_id, &scope) {
        Ok(tuple) => tuple,
        Err(Error::Denied | Error::Stale) => {
            cache::evict_session(k, session_id);
            return Ok((0, None));
        }
        Err(err) => return Err(err),
    };
    let cached_at = SystemTime::now();
    let stamps_before = cache::snapshot_stamps(&root_fd);
    let shield = load_shield_at_dir(&root_fd);
    let discovered = discover_instructions(&root_fd, &shield)?;
    let stamps_after = cache::snapshot_stamps(&root_fd);
    let clean_discovery = !matches!(shield.state(), HexignoreState::Error { .. })
        && discovered.files.iter().all(|f| {
            !matches!(
                f.status,
                InstructionFileStatus::BlockedUnsafeFile
                    | InstructionFileStatus::BlockedSecretRedaction
            )
        });
    if clean_discovery
        && let (Some(before), Some(after)) = (stamps_before, stamps_after)
        && before == after
    {
        cache::store(
            k,
            session_id,
            (scope, generation, path, dir_fp),
            before,
            cached_at,
            (discovered.total_tokens, discovered.prompt_text.as_deref()),
        );
    } else {
        cache::evict(k, session_id, Some((&scope, &generation, &dir_fp)));
    }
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
