//! Zero-allocation Smith-Waterman subsequence fuzzy matcher (`INV-P1-SEARCH-01`).

use core::cmp::Ordering;

pub use crate::fts_query::TextHighlightRange;

pub const MAX_FUZZY_QUERY_CHARS: usize = 128;
pub const MAX_FUZZY_PATH_CHARS: usize = 4_096;
pub const RECENT_TURN_BOOST_SCORE: i32 = 24;
const NEG_INF: i32 = i32::MIN / 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatchResult {
    pub score: i32,
    pub highlights: Vec<TextHighlightRange>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FuzzyRankKey<'a> {
    pub score: i32,
    pub rel_path: &'a str,
    pub recent_boost: bool,
}

/// Strict deterministic total order: `(effective_score DESC, basename_len ASC, rel_path ASC)`.
#[must_use]
pub fn cmp_fuzzy_rank(a: &FuzzyRankKey<'_>, b: &FuzzyRankKey<'_>) -> Ordering {
    let eff = |k: &FuzzyRankKey<'_>| {
        i64::from(k.score) + i64::from(k.recent_boost) * i64::from(RECENT_TURN_BOOST_SCORE)
    };
    let blen = |p: &str| p.rsplit(['/', '\\']).next().map_or(p.len(), str::len);
    eff(b)
        .cmp(&eff(a))
        .then_with(|| blen(a.rel_path).cmp(&blen(b.rel_path)))
        .then_with(|| a.rel_path.cmp(b.rel_path))
        .then_with(|| b.recent_boost.cmp(&a.recent_boost))
}

/// Reusable scratch-backed matcher (zero heap allocations after warmup in `match_path_into`).
#[derive(Clone, Debug, Default)]
pub struct FuzzyMatcher {
    query: Vec<(char, char)>,
    path: Vec<(char, char)>,
    p_utf16: Vec<u32>,
    bonus: Vec<i32>,
    prev: Vec<i32>,
    curr: Vec<i32>,
    parent: Vec<u16>,
    matched: Vec<usize>,
}

impl FuzzyMatcher {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_capacity(max_query: usize, max_path: usize) -> Self {
        let q = max_query.min(MAX_FUZZY_QUERY_CHARS);
        let p = max_path.min(MAX_FUZZY_PATH_CHARS);
        Self {
            query: Vec::with_capacity(q),
            path: Vec::with_capacity(p),
            p_utf16: Vec::with_capacity(p.saturating_add(1)),
            bonus: Vec::with_capacity(p),
            prev: Vec::with_capacity(p),
            curr: Vec::with_capacity(p),
            parent: Vec::with_capacity(q.saturating_mul(p)),
            matched: Vec::with_capacity(q),
        }
    }

    #[must_use]
    pub fn match_path(&mut self, query: &str, path: &str) -> Option<FuzzyMatchResult> {
        let mut highlights = Vec::new();
        let score = self.match_path_into(query, path, &mut highlights)?;
        Some(FuzzyMatchResult { score, highlights })
    }

    /// Empty/whitespace queries return `Some(0)` with empty highlights; overlong inputs return
    /// `None`. Emits sorted, non-overlapping UTF-16 ranges safe for surrogate pairs.
    pub fn match_path_into(
        &mut self,
        query: &str,
        path: &str,
        out: &mut Vec<TextHighlightRange>,
    ) -> Option<i32> {
        out.clear();
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Some(0);
        }
        self.load_inputs(trimmed, path)?;
        let (ql, pl) = (self.query.len(), self.path.len());
        let mut qi = 0usize;
        for &(_, pf) in &self.path {
            if qi < ql && pf == self.query[qi].1 {
                qi += 1;
            }
        }
        if ql > pl || qi < ql {
            return None;
        }
        self.run_dp(ql, pl);
        let best_j = (0..pl)
            .filter(|&j| self.prev[j] > NEG_INF)
            .max_by_key(|&j| self.prev[j])?;
        self.emit_highlights(ql, pl, best_j, out);
        self.prev.get(best_j).copied()
    }

    fn load_inputs(&mut self, trimmed: &str, path: &str) -> Option<()> {
        let fold = |c: char| {
            if c.is_ascii() {
                c.to_ascii_lowercase()
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        };
        self.query.clear();
        for ch in trimmed.chars() {
            if self.query.len() >= MAX_FUZZY_QUERY_CHARS {
                return None;
            }
            self.query.push((ch, fold(ch)));
        }
        self.path.clear();
        self.p_utf16.clear();
        self.bonus.clear();
        self.p_utf16.push(0);
        let (mut utf16, mut last_sep) = (0u32, None);
        for (i, ch) in path.chars().enumerate() {
            if i >= MAX_FUZZY_PATH_CHARS {
                return None;
            }
            if matches!(ch, '/' | '\\') {
                last_sep = Some(i);
            }
            self.path.push((ch, fold(ch)));
            utf16 = utf16.saturating_add(ch.len_utf16() as u32);
            self.p_utf16.push(utf16);
        }
        let base = last_sep.map_or(0, |i| i + 1);
        for (i, &(ch, _)) in self.path.iter().enumerate() {
            let edge = match i.checked_sub(1).map(|p| self.path[p].0) {
                None => 16,
                Some('/' | '\\') => 18,
                Some('-' | '_' | '.' | ' ') => 12,
                Some(p) if p.is_lowercase() && ch.is_uppercase() => 10,
                _ => 0,
            };
            self.bonus.push(edge + if i >= base { 8 } else { 0 });
        }
        Some(())
    }

    fn run_dp(&mut self, ql: usize, pl: usize) {
        self.prev.clear();
        self.prev.resize(pl, NEG_INF);
        self.curr.clear();
        self.curr.resize(pl, NEG_INF);
        self.parent.clear();
        self.parent.resize(ql.saturating_mul(pl), 0);
        let (q0o, q0f) = self.query[0];
        for j in 0..pl {
            if self.path[j].1 == q0f {
                let ex = i32::from(self.path[j].0 == q0o) * 2;
                self.prev[j] = 16 + ex + self.bonus[j] - (j as i32).min(12);
            }
        }
        for i in 1..ql {
            self.curr.fill(NEG_INF);
            let ((qo, qf), row_off) = (self.query[i], i * pl);
            let (mut gap_best, mut gap_k) = (NEG_INF, 0usize);
            for j in i..pl {
                if j >= 2 && self.prev[j - 2] > NEG_INF {
                    let cand = self.prev[j - 2] + (j - 2) as i32;
                    if cand > gap_best {
                        (gap_best, gap_k) = (cand, j - 2);
                    }
                }
                if self.path[j].1 != qf {
                    continue;
                }
                let (mut best, mut pred) = if self.prev[j - 1] > NEG_INF {
                    (self.prev[j - 1] + 14, j - 1)
                } else {
                    (NEG_INF, 0)
                };
                if gap_best > NEG_INF && gap_best - j as i32 - 1 > best {
                    (best, pred) = (gap_best - j as i32 - 1, gap_k);
                }
                if best > NEG_INF {
                    let ex = i32::from(self.path[j].0 == qo) * 2;
                    self.curr[j] = best + 16 + ex + self.bonus[j];
                    self.parent[row_off + j] = pred as u16;
                }
            }
            core::mem::swap(&mut self.prev, &mut self.curr);
        }
    }

    fn emit_highlights(
        &mut self,
        ql: usize,
        pl: usize,
        mut j: usize,
        out: &mut Vec<TextHighlightRange>,
    ) {
        self.matched.clear();
        for i in (0..ql).rev() {
            self.matched.push(j);
            if i > 0 {
                j = usize::from(self.parent[i * pl + j]);
            }
        }
        self.matched.reverse();
        let Some(&first) = self.matched.first() else {
            return;
        };
        let (mut start, mut end) = (first, first);
        let mut push = |s: usize, e: usize| {
            out.push(TextHighlightRange {
                start_utf16: self.p_utf16[s],
                end_utf16: self.p_utf16[e + 1],
            });
        };
        for &idx in &self.matched[1..] {
            if idx == end + 1 {
                end = idx;
            } else {
                push(start, end);
                (start, end) = (idx, idx);
            }
        }
        push(start, end);
    }
}
