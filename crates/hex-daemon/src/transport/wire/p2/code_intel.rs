use super::*;
use engines::{lsp_mux as lsp, repomap_service as repo, verify_pulse as pulse};
use hex_core::prompt_engine::estimate_tokens;

fn map(
    store: &Store,
    scope: &WorkspaceScopeId,
    root: &Path,
    paths: &[&str],
) -> Result<repo::Snapshot> {
    let host = mux(store)?;
    let mut maps = store.p2.maps.lock().map_err(|_| Error::Stopped)?;
    if !maps.contains_key(root) {
        if maps.len() >= 2 {
            maps.clear();
        }
        maps.insert(root.to_owned(), RepoMapService::new(root, scope.as_str())?);
    }
    maps.get_mut(root)
        .ok_or(Error::Stale)?
        .build(&connect(store)?, &host, paths)
}

fn language(lang: lsp::LspLanguageId) -> LspLanguageId {
    use lsp::LspLanguageId as L;
    match lang {
        L::Rust => LspLanguageId::Rust,
        L::TypeScript => LspLanguageId::TypeScript,
        L::Go => LspLanguageId::Go,
        L::Python => LspLanguageId::Python,
        L::Cpp => LspLanguageId::Cpp,
        L::Swift => LspLanguageId::Swift,
    }
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    let (scope, rel, position, kind) = match q {
        Q::GetLspHostStatus => {
            let mut instances = vec![];
            let ts = now()?;
            for (root, lang, rss, age) in mux(&k.store)?.status()? {
                let scope = WorkspaceScopeId::new(
                    crate::memory::WorkspaceScope::resolve(Some(&root))?
                        .id()
                        .ok_or(Error::Denied)?,
                );
                require(k.directory(&scope)? == root)?;
                instances.push(LspInstanceSummary {
                    workspace_scope_id: scope,
                    language_id: language(lang),
                    state: LspInstanceState::Warm,
                    rss_bytes: safe(rss)?,
                    effective_ttl_ms: safe(lsp::idle_ttl(rss).as_millis() as u64)?,
                    last_used_at_ms: Some(safe(ts.get().saturating_sub(age.as_millis() as u64))?),
                });
            }
            let bytes = k.store.db.call(|db| {
                Ok(db.query_row(
                    "SELECT coalesce(sum(approx_bytes),0) FROM lsp_symbol_cache",
                    [],
                    |r| r.get::<_, u32>(0),
                )?)
            })?;
            return Ok(R::LspHostStatus {
                status: LspHostStatus {
                    max_live_lsps: lsp::MAX_LIVE_LSPS as u32,
                    active_count: instances.len() as u32,
                    instances,
                    symbol_cache_bytes: SafeU64::from_u32(bytes),
                    updated_at_ms: ts,
                },
            });
        }
        Q::GetRepoMap {
            workspace_scope_id,
            session_id,
            mentioned_paths,
        } => {
            valid(mentioned_paths.len() <= MAX_REPO_MAP_MENTIONED_PATHS)?;
            let owner = k.owner(s, session_id.clone(), Some(workspace_scope_id.clone()))?;
            let path = k.directory(&workspace_scope_id)?;
            let refs: Vec<_> = mentioned_paths.iter().map(String::as_str).collect();
            let snap = map(&k.store, &workspace_scope_id, &path, &refs)?;
            require(
                owner == k.owner(s, session_id, Some(workspace_scope_id.clone()))?
                    && k.directory(&workspace_scope_id)? == path,
            )?;
            let segment = |kind, content: &str| RepoMapSegment {
                kind,
                content: content.into(),
                estimated_tokens: estimate_tokens(content),
                file_count: content.lines().filter(|l| l.contains(": ")).count() as u32,
            };
            let static_segment = segment(RepoMapSegmentKind::StaticL1, snap.map.l1());
            let dynamic_segment = (!snap.l3_tail.is_empty())
                .then(|| segment(RepoMapSegmentKind::DynamicL3, &snap.l3_tail));
            return Ok(R::RepoMapSnapshot {
                snapshot: RepoMapSnapshot {
                    workspace_scope_id,
                    head_oid: snap.head,
                    tracked_tree_digest: Some(Sha256Hex::new(
                        snap.map.tracked_tree_digest.to_hex(),
                    )),
                    total_estimated_tokens: static_segment.estimated_tokens
                        + dynamic_segment.as_ref().map_or(0, |v| v.estimated_tokens),
                    static_segment,
                    dynamic_segment,
                    used_warm_lsp: snap.used_warm_lsp,
                    generated_at_ms: now()?,
                },
            });
        }
        Q::GetVerifyPulse { session_id } => {
            let sid = session_id.clone();
            let scope = k
                .store
                .db
                .call(move |db| Ok(SessionSummary::get(db, &sid)?.workspace.scope_id().cloned()))?;
            let envelope = scope
                .and_then(|id| k.store.p2.pulses.lock().ok()?.get(&id)?.current.clone())
                .filter(|v| v.session_id == session_id);
            return Ok(R::VerifyPulse { envelope });
        }
        Q::GetShadowPrecompactStatus { session_id, bot_id } => {
            return context::speculative::shadow_status(k, session_id, bot_id);
        }
        Q::LspGotoDefinition {
            workspace_scope_id,
            rel_path,
            position,
        } => (
            workspace_scope_id,
            rel_path,
            position,
            lsp::Query::Definition,
        ),
        Q::LspHover {
            workspace_scope_id,
            rel_path,
            position,
        } => (workspace_scope_id, rel_path, position, lsp::Query::Hover),
        Q::LspFindReferences {
            workspace_scope_id,
            rel_path,
            position,
            include_declaration,
        } => (
            workspace_scope_id,
            rel_path,
            position,
            if include_declaration {
                lsp::Query::References
            } else {
                lsp::Query::ReferencesOnly
            },
        ),
        _ => return Err(Error::Invalid),
    };
    let root = k.directory(&scope)?;
    let (_, lang) = repo::language(&rel).ok_or(Error::Invalid)?;
    let hover = matches!(kind, lsp::Query::Hover);
    let v = mux(&k.store)?
        .query(
            &root,
            scope.as_str(),
            lang,
            &rel,
            (position.line, position.character),
            kind,
        )?
        .unwrap_or_default();
    require(k.directory(&scope)? == root)?;
    let red = k.store.p2.redactor()?;
    if hover {
        let items = &v["contents"];
        let mut text = items
            .as_array()
            .map_or(std::slice::from_ref(items), Vec::as_slice)
            .iter()
            .filter_map(|v| v.as_str().or_else(|| v["value"].as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        text.truncate(text.floor_char_boundary(MAX_LSP_HOVER_BYTES / 2));
        require(red.inspect(&text).is_ok())?;
        return Ok(R::LspHoverResult {
            workspace_scope_id: scope,
            result: LspHoverResult {
                rel_path: rel,
                position,
                contents_markdown: (!text.is_empty()).then_some(text),
                range: serde_json::from_value(v["range"].clone()).ok(),
                language_id: Some(language(lang)),
            },
        });
    }
    let fd = crate::scm::open_dir_nofollow(&root)?;
    let shield = engines::shield(&fd)?;
    let mut locations = vec![];
    let mut bytes = 0;
    let mut truncated = false;
    for item in v.as_array().map_or(std::slice::from_ref(&v), Vec::as_slice) {
        let Some(uri) = item["uri"].as_str().or_else(|| item["targetUri"].as_str()) else {
            continue;
        };
        let Some(path) = lsp::local_path(uri, &root) else {
            continue;
        };
        if !crate::search::check_path_allowed(&shield, &path, false)
            || !crate::search::fs_walk::verify_regular_nofollow(&fd, &path)
            || red.inspect(&path).is_err()
        {
            continue;
        }
        let range = item.get("range").unwrap_or(&item["targetSelectionRange"]);
        let Ok(range) = serde_json::from_value(range.clone()) else {
            continue;
        };
        let location = LspLocation {
            rel_path: path,
            range,
            preview: None,
        };
        bytes += json(&location)?.len() + 1;
        if locations.len() >= MAX_LSP_LOCATIONS || bytes > MAX_FRAME - 1024 {
            truncated = true;
            break;
        }
        locations.push(location);
    }
    Ok(R::LspLocations {
        workspace_scope_id: scope,
        locations,
        truncated,
    })
}

#[derive(Default)]
pub(super) struct Window {
    engine: pulse::VerifyPulse,
    current: Option<VerifyPulseEnvelope>,
    envelope: Option<hex_core::VerifyPulseEnvelope>,
    path: String,
}
#[derive(Default, Clone)]
pub(in crate::transport::wire) struct Extras {
    pub map: Option<hex_core::RepoMap>,
    pub pulse: Option<hex_core::VerifyPulseEnvelope>,
}
pub(in crate::transport::wire) fn extras(
    store: &Store,
    root: &w3_work::files::Root,
    goal: &str,
) -> Extras {
    let mut paths: Vec<_> = goal
        .split_whitespace()
        .map(|s| s.trim_matches(['`', '"', ',', '@']))
        .filter(|s| repo::language(s).is_some())
        .take(63)
        .collect();
    let (path, pulse) = store
        .p2
        .pulses
        .lock()
        .ok()
        .and_then(|m| {
            let w = m.get(&root.scope)?;
            Some((
                w.path.clone(),
                w.envelope.clone().filter(|_| {
                    w.current
                        .as_ref()
                        .is_some_and(|v| v.session_id == root.session)
                }),
            ))
        })
        .unwrap_or_default();
    if !path.is_empty() {
        paths.push(&path);
    }
    let map = map(store, &root.scope, root.path(), &paths)
        .ok()
        .map(|s| s.map);
    Extras { map, pulse }
}

use crate::pty::proc_host::ManagedProcHost;

pub(in crate::transport::wire) struct Edit {
    scope: WorkspaceScopeId,
    sid: SessionId,
    turn: hex_core::TurnId,
    generation: u64,
    round: u64,
    started: Instant,
    web: u64,
}
impl Edit {
    pub(in crate::transport::wire) fn begin(
        store: &Store,
        scope: &WorkspaceScopeId,
        sid: &SessionId,
        turn: &TurnId,
        path: &str,
    ) -> Result<Self> {
        let started = Instant::now();
        // Multiple patch calls from one provider response are a single repair round.
        let round = repair_round(store, turn)?;
        let web = browser::incremental(store, sid, scope, u64::MAX)?
            .map(|v| v.0)
            .unwrap_or_default();
        let mut windows = store.p2.pulses.lock().map_err(|_| Error::Stopped)?;
        if windows.len() >= 64 && !windows.contains_key(scope) {
            return Err(Error::Exhausted);
        }
        let w = windows.entry(scope.clone()).or_default();
        w.path = path.into();
        let generation = w.engine.edit(
            now()?.get(),
            pulse::Runtime {
                server: Some((ManagedProcHost::global(), sid)),
                browser: None,
            },
        )?;
        Ok(Self {
            scope: scope.clone(),
            sid: sid.clone(),
            turn: turn.as_str().parse().map_err(|_| Error::Invalid)?,
            generation,
            round,
            started,
            web,
        })
    }
    pub(in crate::transport::wire) fn finish(
        self,
        store: &Store,
        delta: Vec<WorkspaceDiagnosticEntry>,
        red: &hex_core::SecretRedactor,
    ) -> Result<(String, bool)> {
        let Self {
            scope,
            sid,
            turn,
            generation,
            round,
            started,
            web,
        } = self;
        let host = ManagedProcHost::global();
        let active = web > 0
            || !host.list_processes(&sid)?.is_empty()
            || browser::incremental(store, &sid, &scope, u64::MAX)?.is_some();
        std::thread::sleep(
            std::time::Duration::from_millis(hex_core::diag_budget::DIAG_DEBOUNCE_MS)
                .saturating_sub(started.elapsed()),
        );
        let ts = now()?.get();
        let deadline = store
            .p2
            .pulses
            .lock()
            .map_err(|_| Error::Stopped)?
            .get_mut(&scope)
            .ok_or(Error::Stale)?
            .engine
            .compiled(generation, ts, delta, active)?;
        if deadline > ts {
            std::thread::sleep(std::time::Duration::from_millis(deadline - ts));
        }
        let snapshot = browser::incremental(store, &sid, &scope, web)?;
        let mut windows = store.p2.pulses.lock().map_err(|_| Error::Stopped)?;
        let window = windows.get_mut(&scope).ok_or(Error::Stale)?;
        let ts = now()?;
        let pulse = window.engine.finish(
            generation,
            ts.get(),
            turn,
            round,
            pulse::Runtime {
                server: Some((host, &sid)),
                browser: snapshot.as_ref().map(|v| &v.1),
            },
            red,
        )?;
        let event = pulse.project(&sid, &scope, ts)?;
        let stop = pulse.stop.is_some();
        let body = if event.cards.is_empty() {
            String::new()
        } else {
            pulse.envelope.render()
        };
        window.envelope = Some(pulse.envelope);
        window.current = Some(event.clone());
        drop(windows);
        store.db.write(move |db| {
            if event.cards.is_empty() {
                db.execute(
                    "DELETE FROM wire_records WHERE kind='VerifyAlert' AND id=?",
                    [sid.as_str()],
                )?;
            } else {
                db.execute(
                    "INSERT OR REPLACE INTO wire_records VALUES('VerifyAlert',?,'true')",
                    [sid.as_str()],
                )?;
            }
            emit(db, &sid, |seq| StreamDeltaEvent::VerifyPulseUpdated {
                session_id: sid.clone(),
                envelope: Box::new(event),
                seq,
            })
        })?;
        Ok((body, stop))
    }
}
