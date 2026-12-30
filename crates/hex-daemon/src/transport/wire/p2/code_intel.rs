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
                file_count: content
                    .lines()
                    .filter_map(|l| l.split_once(':').map(|(p, _)| p))
                    .collect::<std::collections::BTreeSet<_>>()
                    .len() as u32,
            };
            let static_segment = segment(RepoMapSegmentKind::StaticL1, &snap.ui_static);
            let dynamic_segment = (!snap.ui_dynamic.is_empty())
                .then(|| segment(RepoMapSegmentKind::DynamicL3, &snap.ui_dynamic));
            return Ok(R::RepoMapSnapshot {
                snapshot: RepoMapSnapshot {
                    workspace_scope_id,
                    tracked_tree_digest: (!snap.head.is_empty())
                        .then(|| Sha256Hex::new(snap.map.tracked_tree_digest.to_hex())),
                    head_oid: snap.head,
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
    let (syntax, lang) = repo::language(&rel).ok_or(Error::Invalid)?;
    let hover = matches!(kind, lsp::Query::Hover);
    let answer = mux(&k.store)?.query(
        &root,
        scope.as_str(),
        lang,
        &rel,
        (position.line, position.character),
        kind,
    )?;
    let v = match answer.filter(|v| {
        !v.is_null()
            && !v.as_array().is_some_and(Vec::is_empty)
            && !v.as_object().is_some_and(serde_json::Map::is_empty)
            && (!hover || hover_text(v).any(|s| !s.trim().is_empty()))
    }) {
        Some(v) => v,
        None => lexical(&root, &rel, lang, position, kind)?,
    };
    require(k.directory(&scope)? == root)?;
    let fd = crate::scm::open_dir_nofollow(&root)?;
    let mut policy = repo::IndexPolicy::new(&fd)?;
    require(
        policy.allows(&root, &rel) && crate::search::fs_walk::verify_regular_nofollow(&fd, &rel),
    )?;
    let red = k.store.p2.redactor()?;
    if hover {
        let mut text = hover_text(&v).collect::<Vec<_>>().join("\n");
        text.truncate(text.floor_char_boundary(MAX_LSP_HOVER_BYTES / 2));
        require(red.inspect(&text).is_ok())?;
        return Ok(R::LspHoverResult {
            workspace_scope_id: scope,
            result: LspHoverResult {
                rel_path: rel,
                position,
                contents_markdown: (!text.is_empty()).then_some(text),
                range: serde_json::from_value(v["range"].clone()).ok(),
                language_id: Some(if syntax == hex_core::RepoLanguage::JavaScript {
                    LspLanguageId::JavaScript
                } else {
                    language(lang)
                }),
            },
        });
    }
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
        if !policy.allows(&root, &path)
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

fn hover_text(v: &serde_json::Value) -> impl Iterator<Item = &str> {
    let items = &v["contents"];
    items
        .as_array()
        .map_or(std::slice::from_ref(items), Vec::as_slice)
        .iter()
        .filter_map(|v| v.as_str().or_else(|| v["value"].as_str()))
}

// L0 uses the same lexer and language families as RepoMap.
fn lexical(
    root: &Path,
    rel: &str,
    target_lsp: lsp::LspLanguageId,
    pos: LspPosition,
    kind: lsp::Query,
) -> Result<serde_json::Value> {
    use crate::search::fs_walk;
    use hex_core::RepoFile;
    use serde_json::json;
    let fd = crate::scm::open_dir_nofollow(root)?;
    let mut policy = repo::IndexPolicy::new(&fd)?;
    require(policy.allows(root, rel) && fs_walk::verify_regular_nofollow(&fd, rel))?;
    let path = root.join(rel);
    let parent = crate::scm::open_dir_nofollow(path.parent().ok_or(Error::Denied)?)?;
    let name = path
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or(Error::Denied)?;
    let text =
        fs_walk::read_regular_utf8_nofollow(&parent, name, 256 * 1024).ok_or(Error::Denied)?;
    let range = |word: &str, line, character| LspRange {
        start: LspPosition { line, character },
        end: LspPosition {
            line,
            character: character + word.encode_utf16().count() as u32,
        },
    };
    let mut target = None;
    RepoFile::scan_identifiers(
        rel,
        repo::language(rel).ok_or(Error::Invalid)?.0,
        &text,
        &policy.shield,
        |w, l, c, _| {
            let r = range(w, l, c);
            if l == pos.line
                && ((c..r.end.character).contains(&pos.character)
                    || (target.is_none() && pos.character == r.end.character))
            {
                target = Some((w.to_owned(), r));
            }
        },
    )
    .ok_or(Error::Denied)?;
    let Some((symbol, selection)) = target else {
        return Ok(serde_json::Value::Null);
    };
    let shield = engines::shield(&fd)?;
    let mut hits = vec![];
    let mut local = vec![];
    let mut definitions = vec![];
    let mut remaining = 16usize * 1024 * 1024;
    let stopped = fs_walk::walk_nofollow_files(&fd, &shield, 64, |dir, name, other| {
        let Some((lang, family)) = repo::language(other) else {
            return true;
        };
        if family != target_lsp || !policy.allows(root, other) {
            return true;
        }
        let Some(source) = fs_walk::read_regular_utf8_nofollow(dir, name, 256 * 1024) else {
            return true;
        };
        let Some(left) = remaining.checked_sub(source.len()) else {
            return false;
        };
        remaining = left;
        if !source.contains(&symbol) {
            return true;
        }
        let Ok(uri) = lsp::uri(&root.join(other)) else {
            return true;
        };
        let mut declaration = None;
        let hits = if other == rel && matches!(kind, lsp::Query::Definition) {
            &mut local
        } else {
            &mut hits
        };
        let file = RepoFile::scan_identifiers(other, lang, &source, &shield, |w, l, c, def| {
            if w != symbol || hits.len() > MAX_LSP_LOCATIONS {
                return;
            }
            if match kind {
                lsp::Query::Hover if def => {
                    declaration.get_or_insert(l);
                    false
                }
                lsp::Query::Definition => def,
                lsp::Query::References => true,
                lsp::Query::ReferencesOnly => !def,
                _ => false,
            } {
                hits.push(json!({"uri":uri,"range":range(w,l,c)}));
            }
        });
        if matches!(kind, lsp::Query::Hover)
            && let Some(file) = file
            && let Some(sig) = file.definitions().get(&symbol).cloned().or_else(|| {
                let line = source.lines().nth(declaration? as usize)?.trim();
                hex_core::SecretRedactor::new()
                    .inspect_workspace_source(line)
                    .ok()?;
                Some(line.chars().take(200).collect())
            })
        {
            definitions.push((other.to_owned(), sig));
        }
        true
    });
    require(!stopped)?;
    if matches!(kind, lsp::Query::Hover) {
        let mut current = repo::IndexPolicy::new(&fd)?;
        let mut contents = Vec::new();
        definitions.sort_by_key(|(file, _)| file != rel);
        for (file, sig) in definitions {
            require(current.allows(root, &file) && fs_walk::verify_regular_nofollow(&fd, &file))?;
            contents.push(sig);
        }
        return Ok(json!({"contents":contents,"range":selection}));
    }
    local.extend(hits);
    Ok(serde_json::Value::Array(local))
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

#[test]
fn inv_v410_sec6_01_03_lexical_iife_utf16() -> Result<()> {
    use lsp::Query::*;
    let tmp = tempfile::tempdir_in("/tmp")?;
    let root = tmp.path().canonicalize()?;
    let mut lines = vec![""; 63];
    lines[1] = "const Fourier = (() => {";
    lines[6] = "  const rotate = ([x,y], angle) => [x,y];";
    lines[9] = "  function sample(stroke) {}";
    lines[34] = "    /*🐟*/          rotate(sample(x));";
    lines[43] = "  return {rotate};";
    lines[44] = "})();";
    lines[62] = "                                                Fourier;";
    std::fs::write(root.join("core.js"), lines.join("\n"))?;
    std::fs::write(root.join("a.js"), "function a(){ const rotate = 1; }")?;
    let lang = repo::language("core.js").ok_or(Error::Invalid)?.1;
    let query = |line, character, kind| {
        lexical(
            &root,
            "core.js",
            lang,
            LspPosition { line, character },
            kind,
        )
    };
    for (line, col, row, start) in [(35, 21, 7, 9), (35, 28, 10, 12), (63, 49, 2, 7)] {
        let hit = query(line - 1, col - 1, Definition)?;
        assert_eq!(hit[0]["uri"], lsp::uri(&root.join("core.js"))?);
        assert_eq!(
            hit[0]["range"]["start"],
            serde_json::json!({"line":row-1,"character":start-1})
        );
    }
    let refs = query(34, 20, ReferencesOnly)?;
    assert_eq!(refs.as_array().ok_or(Error::Invalid)?.len(), 2);
    assert_eq!(refs[0]["range"]["start"]["line"], 34);
    assert_eq!(refs[1]["range"]["start"]["line"], 43);
    let hover = query(34, 20, Hover)?;
    assert_eq!(hover["range"]["start"]["character"], 20);
    assert_eq!(hover["range"]["end"]["character"], 26);
    assert_eq!(hover["contents"][0], lines[6].trim());
    Ok(())
}
