//! Lazy single-buffer Arena path index for `⌘P` Quick Open (`INV-P1-SEARCH-01..03`).

use super::{
    fs_walk::{fast_subseq_score, git_ls_files_filtered, walk_nofollow_files},
    truncate_chars,
};
use crate::{Error, Result};
use hex_core::{
    HexignoreState, PrivacyShield,
    fuzzy_match::{FuzzyMatcher, FuzzyRankKey, MAX_FUZZY_QUERY_CHARS, cmp_fuzzy_rank},
};
use hex_protocol::{MAX_QUICK_OPEN_LIMIT, QuickOpenFileHit, TextHighlightRange, WorkspaceScopeId};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::Path,
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

pub const MAX_ARENA_ENTRIES: usize = 50_000;
pub const MAX_ARENA_BYTES: usize = 6 * 1024 * 1024;
pub const MAX_ARENA_WORKSPACES: usize = 8;
pub const ARENA_IDLE_TTL: Duration = Duration::from_secs(120);
const MAX_WALK_DEPTH: usize = 32;

#[derive(Clone, Copy, Debug)]
struct ArenaEntry {
    offset: u32,
    len: u16,
    basename_off: u16,
}

/// Compact contiguous path index (`8 B/entry + UTF-8 path bytes <= MAX_ARENA_BYTES`).
#[derive(Clone, Debug, Default)]
pub struct WorkspaceArena {
    buf: String,
    entries: Vec<ArenaEntry>,
    truncated: bool,
}

impl WorkspaceArena {
    pub fn from_paths(paths: impl IntoIterator<Item = String>) -> Self {
        let (mut buf, mut entries, mut truncated) = (String::new(), Vec::new(), false);
        let esz = std::mem::size_of::<ArenaEntry>();
        for rel in paths {
            let next = buf.len() + rel.len() + (entries.len() + 1) * esz;
            if entries.len() >= MAX_ARENA_ENTRIES
                || next > MAX_ARENA_BYTES
                || buf.len() + rel.len() > u32::MAX as usize
            {
                truncated = true;
                break;
            }
            let (Ok(len), Ok(offset)) = (u16::try_from(rel.len()), u32::try_from(buf.len())) else {
                continue;
            };
            let basename_off = rel.rfind('/').map_or(0, |i| i + 1) as u16;
            buf.push_str(&rel);
            entries.push(ArenaEntry {
                offset,
                len,
                basename_off,
            });
        }
        buf.shrink_to_fit();
        entries.shrink_to_fit();
        Self {
            buf,
            entries,
            truncated,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    pub fn memory_bytes(&self) -> usize {
        self.buf.capacity() + self.entries.capacity() * std::mem::size_of::<ArenaEntry>()
    }
    pub fn path_at(&self, idx: usize) -> &str {
        self.entries
            .get(idx)
            .and_then(|e| {
                self.buf
                    .get(e.offset as usize..e.offset as usize + usize::from(e.len))
            })
            .unwrap_or("")
    }

    /// Ranks paths via camelCase/hot-aligned Stage-1 + exact `FuzzyMatcher` Stage-2.
    pub fn query(
        &self,
        raw: &str,
        limit: usize,
        recent: &HashSet<String>,
    ) -> Vec<QuickOpenFileHit> {
        let cap = limit.clamp(1, MAX_QUICK_OPEN_LIMIT as usize);
        let q = truncate_chars(raw.trim(), MAX_FUZZY_QUERY_CHARS);
        let mut m = FuzzyMatcher::with_capacity(q.chars().count().max(1), 256);
        let mut hl = Vec::with_capacity(16);
        let mut scored: Vec<(i32, u32, bool)> = Vec::new();
        if !q.is_empty() && q.is_ascii() {
            let qb: Vec<u8> = q.bytes().map(|b| b.to_ascii_lowercase()).collect();
            let (qo, bytes) = (q.as_bytes(), self.buf.as_bytes());
            let single = if recent.len() == 1 {
                recent.iter().next().map(String::as_bytes)
            } else {
                None
            };
            let mut pre = Vec::new();
            for (i, e) in self.entries.iter().enumerate() {
                let (s, end) = (e.offset as usize, e.offset as usize + usize::from(e.len));
                if let Some(sl) = bytes.get(s..end)
                    && let Some(fast) = fast_subseq_score(qo, &qb, sl, usize::from(e.basename_off))
                {
                    let hot = match single {
                        Some(path) => sl == path,
                        None => {
                            !recent.is_empty()
                                && self.buf.get(s..end).is_some_and(|p| recent.contains(p))
                        }
                    };
                    pre.push((fast + i32::from(hot) * 4_000, i as u32, hot));
                }
            }
            let s2 = (cap * 3).max(128);
            if pre.len() > s2 {
                pre.select_nth_unstable_by(s2, |a, b| b.0.cmp(&a.0));
                pre.truncate(s2);
            }
            for (_, i, h) in pre {
                if let Some(sc) = m.match_path_into(q, self.path_at(i as usize), &mut hl) {
                    scored.push((sc, i, h));
                }
            }
        } else {
            for i in 0..self.entries.len() {
                let p = self.path_at(i);
                let sc = if q.is_empty() {
                    Some(0)
                } else {
                    m.match_path_into(q, p, &mut hl)
                };
                if let Some(sc) = sc {
                    scored.push((sc, i as u32, recent.contains(p)));
                }
            }
        }
        let cmp = |a: &(i32, u32, bool), b: &(i32, u32, bool)| {
            cmp_fuzzy_rank(
                &FuzzyRankKey {
                    score: a.0,
                    rel_path: self.path_at(a.1 as usize),
                    recent_boost: a.2,
                },
                &FuzzyRankKey {
                    score: b.0,
                    rel_path: self.path_at(b.1 as usize),
                    recent_boost: b.2,
                },
            )
        };
        if scored.len() > cap {
            scored.select_nth_unstable_by(cap, cmp);
            scored.truncate(cap);
        }
        scored.sort_by(cmp);
        let mut hits = Vec::with_capacity(scored.len());
        for (score, idx, in_active_turn) in scored {
            let path = self.path_at(idx as usize);
            hl.clear();
            if !q.is_empty() {
                let _ = m.match_path_into(q, path, &mut hl);
            }
            let highlight_ranges = hl
                .iter()
                .map(|r| TextHighlightRange {
                    start_utf16: r.start_utf16,
                    end_utf16: r.end_utf16,
                })
                .collect();
            hits.push(QuickOpenFileHit {
                rel_path: path.to_owned(),
                score,
                highlight_ranges,
                in_active_turn,
            });
        }
        hits
    }
}

pub fn build_arena(root: &Path, shield: &PrivacyShield) -> Result<WorkspaceArena> {
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    let root_fd = crate::scm::open_dir_nofollow(root)?;
    let has_git = root
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| !m.file_type().is_symlink());
    if has_git && let Ok(paths) = try_git_ls_files(root, &root_fd, shield) {
        return Ok(WorkspaceArena::from_paths(paths));
    }
    let mut paths = Vec::new();
    walk_nofollow_files(&root_fd, shield, MAX_WALK_DEPTH, |_, _, rel| {
        paths.push(rel.to_owned());
        paths.len() < MAX_ARENA_ENTRIES
    });
    Ok(WorkspaceArena::from_paths(paths))
}

pub fn try_git_ls_files(
    root: &Path,
    root_fd: &File,
    shield: &PrivacyShield,
) -> Result<Vec<String>> {
    git_ls_files_filtered(root, root_fd, shield, MAX_ARENA_ENTRIES)
}

type CacheMap = HashMap<WorkspaceScopeId, (String, Arc<WorkspaceArena>, Instant)>;

fn evict_map(entries: &mut CacheMap, now: Instant, ttl: Duration) -> usize {
    let before = entries.len();
    entries.retain(|_, (_, _, ts)| now.saturating_duration_since(*ts) < ttl);
    before - entries.len()
}

/// Bounded LRU + active `15m` idle TTL Arena cache (`0 B` & `0` threads when idle).
pub struct WorkspaceArenaCache {
    ttl: Duration,
    inner: Arc<(Mutex<(CacheMap, bool)>, Condvar)>,
}

impl Default for WorkspaceArenaCache {
    fn default() -> Self {
        Self::with_ttl(ARENA_IDLE_TTL)
    }
}

impl WorkspaceArenaCache {
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            inner: Arc::new((Mutex::new((HashMap::new(), false)), Condvar::new())),
        }
    }
    pub fn global() -> &'static Self {
        static CACHE: OnceLock<WorkspaceArenaCache> = OnceLock::new();
        CACHE.get_or_init(Self::default)
    }
    pub fn get_or_build(
        &self,
        scope: &WorkspaceScopeId,
        generation: &str,
        now: Instant,
        builder: impl FnOnce() -> Result<WorkspaceArena>,
    ) -> Result<Arc<WorkspaceArena>> {
        {
            let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
            evict_map(&mut st.0, now, self.ttl);
            if let Some((g, arena, ts)) = st.0.get_mut(scope) {
                if g == generation {
                    *ts = now;
                    return Ok(Arc::clone(arena));
                }
                st.0.remove(scope);
            }
        }
        let built = Arc::new(builder()?);
        let mut st = self.inner.0.lock().map_err(|_| Error::Stopped)?;
        st.0.insert(
            scope.clone(),
            (generation.to_owned(), Arc::clone(&built), now),
        );
        while st.0.len() > MAX_ARENA_WORKSPACES {
            if let Some(k) = st.0.iter().min_by_key(|e| (e.1).2).map(|e| e.0.clone()) {
                st.0.remove(&k);
            }
        }
        if !st.1 {
            st.1 = true;
            let (inner, ttl) = (Arc::clone(&self.inner), self.ttl);
            if thread::Builder::new()
                .name("arena-ttl-reaper".into())
                .spawn(move || {
                    let Ok(mut s) = inner.0.lock() else { return };
                    loop {
                        let now = Instant::now();
                        evict_map(&mut s.0, now, ttl);
                        let Some(due) = s.0.values().map(|(_, _, ts)| *ts + ttl).min() else {
                            s.1 = false;
                            break;
                        };
                        let w = due
                            .saturating_duration_since(now)
                            .max(Duration::from_millis(1));
                        let Ok((g, _)) = inner.1.wait_timeout(s, w) else {
                            return;
                        };
                        s = g;
                    }
                })
                .is_err()
            {
                st.1 = false;
            }
        }
        self.inner.1.notify_all();
        Ok(built)
    }
    pub fn evict_expired(&self, now: Instant) -> usize {
        let Ok(mut st) = self.inner.0.lock() else {
            return 0;
        };
        let n = evict_map(&mut st.0, now, self.ttl);
        self.inner.1.notify_all();
        n
    }
    pub fn evict_workspace(&self, scope: &WorkspaceScopeId) -> bool {
        let Ok(mut st) = self.inner.0.lock() else {
            return false;
        };
        let ok = st.0.remove(scope).is_some();
        self.inner.1.notify_all();
        ok
    }
    pub fn total_memory_bytes(&self) -> usize {
        self.inner
            .0
            .lock()
            .map_or(0, |s| s.0.values().map(|(_, a, _)| a.memory_bytes()).sum())
    }
    pub fn cached_workspace_count(&self) -> usize {
        self.inner.0.lock().map_or(0, |s| s.0.len())
    }
    pub fn reaper_active(&self) -> bool {
        self.inner.0.lock().is_ok_and(|s| s.1)
    }
}

#[test]
fn recent_paths_preserve_full_hash_ranking_and_highlights() {
    let arena = WorkspaceArena::from_paths(
        ["b/note.rs", "a/note.rs", "图/note.rs"]
            .into_iter()
            .map(str::to_owned)
            .chain((0..180).map(|i| format!("dir{i:03}/item.rs"))),
    );
    let ties = arena.query("note", 2, &HashSet::new());
    assert_eq!(ties.len(), 2);
    assert_eq!(ties[0].score, ties[1].score);
    assert_eq!(ties[0].rel_path, "a/note.rs");
    assert_eq!(ties[1].rel_path, "b/note.rs");

    for recent in [
        HashSet::new(),
        HashSet::from(["b/note.rs".to_owned()]),
        HashSet::from(["B/note.rs".to_owned()]),
        HashSet::from(["图/note.rs".to_owned()]),
        HashSet::from(["dir179/item.rs".to_owned()]),
        HashSet::from(["a/note.rs".to_owned(), "b/note.rs".to_owned()]),
    ] {
        // Absent entries force the original hash lookup without changing membership.
        let mut reference = recent.clone();
        reference.extend(["missing-a".to_owned(), "missing-b".to_owned()]);
        for (query, limit) in [("note", 3), ("item", 1), ("rs", 50), ("图", 3), ("", 4)] {
            let hits = arena.query(query, limit, &recent);
            assert_eq!(hits, arena.query(query, limit, &reference));
            for hit in hits {
                assert_eq!(hit.in_active_turn, recent.contains(&hit.rel_path));
            }
        }
    }
}
