//! Workspace Quick Open (`⌘P`), Code Search (`⇧⌘F`), and IDE Diagnostics wire handlers.
//! Enforces scope ownership, `CheckedRoot`, healthy `PrivacyShield`, `SecretRedactor`,
//! active-session hot-file boost, and `<= 48 KiB` single-frame payload ceiling.

use super::*;
use crate::{
    scm::open_dir_nofollow,
    search::{
        CODE_SEARCH_TIMEOUT, CodeSearchEngine, CodeSearchRequest, SearchFlightKey, SearchRegistry,
        WorkspaceArenaCache, arena_index::build_arena, code_search::search_workspace_code,
    },
};
use hex_core::{HexignoreState, PrivacyShield, SecretRedactor};
use std::{collections::HashSet, path::PathBuf, time::Instant};
use turns::live::tools::diagnostics::WorkspaceDiagnosticsStore;

struct SearchCtx {
    scope_id: WorkspaceScopeId,
    generation: String,
    root_path: PathBuf,
    shield: PrivacyShield,
}

fn load_ctx(
    k: &Kernel,
    s: &Session,
    sid: Option<SessionId>,
    sc: WorkspaceScopeId,
) -> Result<SearchCtx> {
    let gen_c = k
        .owner(s, sid.clone(), Some(sc.clone()))?
        .generation
        .ok_or(Error::Denied)?;
    let root_path = k.directory(&sc)?;
    let resolved = crate::memory::WorkspaceScope::resolve(Some(&root_path))?.id();
    let bad = root_path.iter().any(|p| p.eq_ignore_ascii_case(".git"))
        || root_path.canonicalize()? != root_path
        || !workspace::allowed(&root_path)?
        || resolved.as_deref() != Some(sc.as_str());
    if bad {
        return Err(Error::Denied);
    }
    let dir = open_dir_nofollow(&root_path)?;
    let fp = workspace::directory_fingerprint(&root_path, &dir.metadata()?)?;
    let shield = workspace_policy::load_shield_at_dir(&dir);
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    let (sc_c, gen_check) = (sc.clone(), gen_c.clone());
    k.store.db.call(move |db| {
        if let Some(ref sid) = sid {
            workspace::check_session(db, sid.as_str(), &sc_c)?;
            if SessionSummary::get(db, sid)?.archived {
                return Err(Error::Denied);
            }
        }
        turns::admission::open(db, &gen_check)?;
        if !workspace::selected(db, &sc_c, &gen_check, &fp)? {
            return Err(Error::Denied);
        }
        Ok(())
    })?;
    Ok(SearchCtx {
        scope_id: sc,
        generation: gen_c,
        root_path,
        shield,
    })
}

fn load_recent_rel_paths(k: &Kernel, sid: Option<&SessionId>) -> HashSet<String> {
    let Some(sid) = sid.cloned() else {
        return HashSet::new();
    };
    let rows = k
        .store
        .db
        .call(move |db| {
            let mut stmt = db.prepare(
                "SELECT body FROM wire_timeline WHERE session=?1 ORDER BY seq DESC LIMIT 64",
            )?;
            let bodies = stmt
                .query_map([sid.as_str()], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(bodies)
        })
        .unwrap_or_default();
    let mut recent = HashSet::new();
    for raw in rows {
        let Ok(entry) = serde_json::from_str::<TimelineEntry>(&raw) else {
            continue;
        };
        match entry.kind {
            TimelineEntryKind::AssistantMessage { tool_receipts, .. } => {
                for r in tool_receipts {
                    match r.payload {
                        Some(ToolReceiptPayload::FileEdit { path, .. }) if !path.is_empty() => {
                            recent.insert(path);
                        }
                        Some(ToolReceiptPayload::Explore {
                            path: Some(path), ..
                        }) if !path.is_empty() => {
                            recent.insert(path);
                        }
                        _ => {}
                    }
                }
            }
            TimelineEntryKind::UserMessage { attachments, .. } => {
                for att in attachments {
                    if let MessageAttachment::FileRef { display_path, .. } = att
                        && !display_path.is_empty()
                    {
                        recent.insert(display_path);
                    }
                }
            }
            _ => {}
        }
    }
    recent
}

fn trim_hits(hits: &mut Vec<QuickOpenFileHit>) -> Result<()> {
    while json(hits)?.len() > MAX_V38_RESPONSE_PAYLOAD_BYTES - 512 && !hits.is_empty() {
        hits.pop();
    }
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    let resp = match q {
        Q::QuickOpenFiles {
            workspace_scope_id,
            query,
            limit,
            active_session_id,
        } => {
            if query.chars().count() > MAX_QUICK_OPEN_QUERY_CHARS {
                return Err(Error::Invalid);
            }
            let started = Instant::now();
            let ctx = load_ctx(k, s, active_session_id.clone(), workspace_scope_id)?;
            let recent = load_recent_rel_paths(k, active_session_id.as_ref());
            let arena = WorkspaceArenaCache::global().get_or_build(
                &ctx.scope_id,
                &ctx.generation,
                Instant::now(),
                || build_arena(&ctx.root_path, &ctx.shield),
            )?;
            let cap = limit.unwrap_or(50).clamp(1, MAX_QUICK_OPEN_LIMIT) as usize;
            let mut hits = arena.query(&query, cap, &recent);
            trim_hits(&mut hits)?;
            R::QuickOpenFileList {
                workspace_scope_id: ctx.scope_id,
                hits,
                indexed_files: arena.len() as u32,
                elapsed_ms: safe(started.elapsed().as_millis() as u64)?,
            }
        }
        Q::SearchWorkspaceCode {
            workspace_scope_id,
            query,
            is_regex,
            case_sensitive,
            include_glob,
            exclude_glob,
            max_matches,
        } => {
            let started = Instant::now();
            let ctx = load_ctx(k, s, None, workspace_scope_id)?;
            let req = CodeSearchRequest {
                root: &ctx.root_path,
                shield: &ctx.shield,
                query: &query,
                is_regex,
                case_sensitive,
                include_glob: include_glob.as_deref(),
                exclude_glob: exclude_glob.as_deref(),
                max_matches: max_matches.unwrap_or(100).clamp(1, MAX_CODE_SEARCH_MATCHES),
                flight_key: SearchFlightKey {
                    session_key: s.subject().to_string(),
                    scope_id: ctx.scope_id.clone(),
                },
                engine: CodeSearchEngine::Auto,
                timeout: CODE_SEARCH_TIMEOUT,
            };
            let res = search_workspace_code(SearchRegistry::global(), &req)?;
            R::WorkspaceCodeSearchResults {
                workspace_scope_id: ctx.scope_id,
                matches: res.matches,
                truncated: res.truncated,
                elapsed_ms: safe(started.elapsed().as_millis() as u64)?,
            }
        }
        Q::GetWorkspaceDiagnostics { workspace_scope_id } => {
            let ctx = load_ctx(k, s, None, workspace_scope_id)?;
            let store = WorkspaceDiagnosticsStore::global();
            store.register_changes(&ctx.scope_id, k.changes.clone());
            let redactor = SecretRedactor::new();
            let snapshot = store.snapshot_for(&ctx.scope_id, &ctx.shield, &redactor);
            R::WorkspaceDiagnostics { snapshot }
        }
        _ => return Err(Error::Invalid),
    };
    if json(&resp)?.len() > MAX_V38_RESPONSE_PAYLOAD_BYTES {
        return Err(Error::Rpc(ErrorCode::InvalidFrame));
    }
    Ok(resp)
}

/// Snapshot producer for `StreamTopic::WorkspaceDiagnostics { workspace_scope_id }`.
/// Enforces workspace scope authorization, `PrivacyShield` + `SecretRedactor`, and `<= 48 KiB`.
pub(super) fn diagnostics_snapshot(
    k: &Kernel,
    s: &Session,
    workspace_scope_id: &WorkspaceScopeId,
) -> Result<(SafeU64, StreamPayload)> {
    let ctx = load_ctx(k, s, None, workspace_scope_id.clone())?;
    let store = WorkspaceDiagnosticsStore::global();
    store.register_changes(&ctx.scope_id, k.changes.clone());
    let redactor = SecretRedactor::new();
    let snapshot = store.snapshot_for(&ctx.scope_id, &ctx.shield, &redactor);
    let rev = snapshot.revision;
    let payload = StreamPayload::WorkspaceDiagnostics { snapshot };
    if json(&payload)?.len() > MAX_V38_RESPONSE_PAYLOAD_BYTES {
        return Err(Error::Rpc(ErrorCode::InvalidFrame));
    }
    Ok((rev, payload))
}
