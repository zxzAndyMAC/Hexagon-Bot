//! Immutable tracked L0 files supply L1. Edited files and task seeds affect only L3.
use crate::{ContentDigest, MemoryId, PrivacyShield, Revision, Sha256, sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoLanguage {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Go,
    Swift,
    ObjC,
    Cpp,
}

#[derive(Clone, Debug)]
pub struct RepoFile {
    path: String,
    digest: ContentDigest,
    lang: RepoLanguage,
    definitions: BTreeMap<String, String>,
    references: BTreeMap<String, u16>,
    lines: BTreeMap<String, u32>,
}

fn quoted(s: &str, lang: RepoLanguage, prev: &str) -> Option<usize> {
    use RepoLanguage::*;
    if lang == Python && s.starts_with('#') || lang != Python && s.starts_with("//") {
        return Some(s.find('\n').unwrap_or(s.len()));
    }
    if lang != Python && s.starts_with("/*") {
        let (mut depth, mut i) = (1, 2);
        while i < s.len() - 1 && depth > 0 {
            match &s.as_bytes()[i..i + 2] {
                b"/*" => {
                    depth += 1;
                    i += 2;
                }
                b"*/" => {
                    depth -= 1;
                    i += 2;
                }
                _ => i += 1,
            }
        }
        return Some(if depth == 0 { i } else { s.len() });
    }
    if lang == Cpp
        && let Some(raw) = s.strip_prefix("R\"")
        && let Some((tag, _)) = raw.split_once('(')
        && tag.len() <= 16
    {
        let end = format!("){tag}\"");
        return Some(s.find(&end).map_or(s.len(), |i| i + end.len()));
    }
    let raw = match lang {
        Rust => s.strip_prefix("br").or_else(|| s.strip_prefix('r')),
        Swift if s.starts_with('#') => Some(s),
        _ => None,
    };
    if let Some(r) = raw
        && r.trim_start_matches('#').starts_with('"')
    {
        let hashes = &r[..r.len() - r.trim_start_matches('#').len()];
        let start = s.len() - r.len() + hashes.len() + 1;
        let end = format!("\"{hashes}");
        return Some(
            s[start..]
                .find(&end)
                .map_or(s.len(), |i| start + i + end.len()),
        );
    }
    let ch = s.as_bytes()[0];
    let regex = ch == b'/'
        && matches!(lang, TypeScript | JavaScript)
        && matches!(prev, "" | "=" | "(" | "," | ":" | "return" | "=>");
    if !regex && !matches!(ch, b'"' | b'\'' | b'\x60') {
        return None;
    }
    if lang == Rust
        && ch == b'\''
        && let Some(c) = s[1..].chars().next()
        && c != '\\'
        && !s[1 + c.len_utf8()..].starts_with('\'')
    {
        return None;
    }
    let triple = matches!(lang, Python | Swift) && s.as_bytes().starts_with(&[ch; 3]);
    let n = if triple { 3 } else { 1 };
    let (mut escape, mut class) = (false, false);
    for (i, &b) in s.as_bytes().iter().enumerate().skip(n) {
        if escape {
            escape = false;
        } else if b == b'\\' && (lang != Go || ch != b'\x60') {
            escape = true;
        } else if regex && b == b'[' {
            class = true;
        } else if regex && b == b']' {
            class = false;
        } else if !class && s.as_bytes()[i..].starts_with(&[ch; 3][..n]) {
            return Some(i + n);
        }
    }
    Some(s.len())
}

fn declares(lang: RepoLanguage, token: &str, visible: bool, prev: &str) -> bool {
    use RepoLanguage::*;
    let words = match lang {
        Rust if visible => "fn struct enum trait type const mod",
        Rust if matches!(prev, "" | ";" | "}" | "]" | "unsafe") => "impl",
        JavaScript | TypeScript if !matches!(prev, "." | "=" | "return" | "new" | "import") => {
            "function class interface type const let var enum"
        }
        Python => "class def",
        Swift if visible => "func class struct protocol enum actor",
        Go => "func type",
        Cpp if !matches!(prev, "<" | ",") => "class struct namespace enum",
        ObjC if prev == "@" => "interface implementation protocol class",
        _ => return false,
    };
    words.split_ascii_whitespace().any(|w| w == token)
}

impl RepoFile {
    /// The host supplies a readable, no-follow, gitignore-filtered UTF-8 file.
    pub fn scan(path: &str, lang: RepoLanguage, s: &str, shield: &PrivacyShield) -> Option<Self> {
        Self::scan_identifiers(path, lang, s, shield, |_, _, _, _| {})
    }

    /// Visit lexical identifiers with zero-based line, UTF-16 column and definition flag.
    pub fn scan_identifiers(
        path: &str,
        lang: RepoLanguage,
        mut s: &str,
        shield: &PrivacyShield,
        mut visit: impl FnMut(&str, u32, u32, bool),
    ) -> Option<Self> {
        use RepoLanguage::*;
        if s.len() > 256 * 1024 || s.contains('\0') || !shield.evaluate(path, false).is_allowed() {
            return None;
        }
        let mut file = Self {
            path: path.into(),
            lang,
            digest: sha256(s.as_bytes()),
            definitions: BTreeMap::new(),
            references: BTreeMap::new(),
            lines: BTreeMap::new(),
        };
        let (mut depth, mut prev, mut visible, mut top_line) =
            (0u32, "", false, !s.starts_with([' ', '\t']));
        let mut declaration = None;
        let (mut line, mut col, mut previous) = (0, 0, s);
        while !s.is_empty() {
            if let Some(n) = quoted(s, lang, prev) {
                s = &s[n..];
                continue;
            }
            let c = s.chars().next()?;
            if c.is_whitespace() {
                s = &s[c.len_utf8()..];
                if c == '\n' {
                    top_line = !s.starts_with([' ', '\t']);
                    if lang == Python {
                        declaration = None;
                    }
                }
                continue;
            }
            let ident = |c: char| c == '_' || c == '$' || c.is_alphanumeric();
            let word = ident(c) && !c.is_ascii_digit();
            let n = if word {
                s.find(|x| !ident(x)).unwrap_or(s.len())
            } else {
                c.len_utf8()
            };
            for ch in previous[..previous.len() - s.len()].chars() {
                if ch == '\n' {
                    line += 1;
                    col = 0;
                } else {
                    col += ch.len_utf16() as u32;
                }
            }
            previous = s;
            let (token, rest) = s.split_at(n);
            s = rest;
            let top = depth == 0 && (lang != Python || top_line);
            if !word {
                match c {
                    '{' | '(' | '[' => depth += 1,
                    '}' | ')' | ']' => depth = depth.saturating_sub(1),
                    '<' if declaration == Some("impl") => depth += 1,
                    '>' if declaration == Some("impl") => depth = depth.saturating_sub(1),
                    _ => {}
                }
                if top && matches!(c, '{' | ';' | '=') {
                    declaration = None;
                    visible = false;
                }
                if top && lang == ObjC && matches!(c, '-' | '+') && s.trim_start().starts_with('(')
                {
                    declaration = Some("method");
                }
            } else if top && lang == Cpp && token == "class" && declaration == Some("enum") {
                declaration = Some("enum class");
            } else if top
                && declaration == Some("const")
                && matches!((lang, token), (Rust, "fn") | (TypeScript, "enum"))
            {
                declaration = Some(token);
            } else if top && let Some(kind) = declaration.take() {
                let mut signature = format!("{kind} {token}");
                // Keep short parameter lists only when free of literals and comments.
                let tail = s.trim_start();
                if tail.starts_with('(')
                    && let Some(end) = tail.as_bytes().iter().take(128).position(|&b| b == b')')
                    && tail[1..end]
                        .chars()
                        .all(|v| ident(v) || " :,.&*?[]".contains(v))
                {
                    signature.push_str(&tail[..=end]);
                }
                visit(token, line, col, true);
                file.lines.insert(token.into(), line + 1);
                file.definitions.insert(token.into(), signature);
                visible = false;
            } else if top
                && matches!(
                    (lang, token),
                    (Rust, "pub")
                        | (Swift, "public" | "open")
                        | (JavaScript | TypeScript, "export")
                )
            {
                visible = true;
            } else if top && declares(lang, token, visible, prev) {
                declaration = Some(token);
            } else if word {
                visit(token, line, col, false);
                let count = file.references.entry(token.into()).or_default();
                *count = count.saturating_add(1);
            }
            prev = token;
        }
        Some(file)
    }

    pub fn definitions(&self) -> &BTreeMap<String, String> {
        &self.definitions
    }
    pub fn references(&self) -> &BTreeMap<String, u16> {
        &self.references
    }
}

#[derive(Default)]
struct Csr {
    offsets: Vec<u32>,
    targets: Vec<u32>,
    weights: Vec<u16>,
}

impl Csr {
    fn build(files: &[&RepoFile]) -> Option<Self> {
        let mut defs = BTreeMap::<_, Vec<u32>>::new();
        for (i, f) in files.iter().enumerate() {
            for name in f.definitions.keys() {
                defs.entry(name).or_default().push(u32::try_from(i).ok()?);
            }
        }
        let mut g = Self::default();
        g.offsets.push(0);
        for (i, f) in files.iter().enumerate() {
            let mut edges = BTreeMap::<_, u16>::new();
            for (name, &n) in &f.references {
                for &j in defs.get(name).into_iter().flatten() {
                    if i != j as usize {
                        let weight = edges.entry(j).or_default();
                        *weight = weight.saturating_add(n);
                    }
                }
            }
            for (j, w) in edges {
                g.targets.push(j);
                g.weights.push(w);
            }
            g.offsets.push(u32::try_from(g.targets.len()).ok()?);
        }
        Some(g)
    }

    fn row(&self, i: usize) -> std::ops::Range<usize> {
        self.offsets[i] as usize..self.offsets[i + 1] as usize
    }

    fn rank(&self, seeds: &[bool]) -> Vec<f64> {
        let n = seeds.iter().filter(|&&x| x).count().max(1) as f64;
        let teleport: Vec<_> = seeds
            .iter()
            .map(|&x| if x { 1.0 / n } else { 0.0 })
            .collect();
        let mut rank = teleport.clone();
        for _ in 0..20 {
            let mut next = vec![0.0; seeds.len()];
            let mut restart = 0.15;
            for (i, &score) in rank.iter().enumerate() {
                let row = self.row(i);
                let sum: f64 = row.clone().map(|k| f64::from(self.weights[k])).sum();
                if row.is_empty() {
                    restart += 0.85 * score;
                }
                for k in row {
                    next[self.targets[k] as usize] +=
                        0.85 * score * f64::from(self.weights[k]) / sum;
                }
            }
            for (v, p) in next.iter_mut().zip(&teleport) {
                *v += restart * p;
            }
            rank = next;
        }
        rank
    }

    fn order(&self, files: &[&RepoFile], task: Option<&BTreeSet<&str>>) -> Vec<usize> {
        let seeds: Vec<_> = files
            .iter()
            .map(|f| task.is_none_or(|t| t.contains(f.path.as_str())))
            .collect();
        let mut keep = seeds.clone();
        for i in 0..files.len() {
            for k in self.row(i) {
                let j = self.targets[k] as usize;
                keep[i] |= seeds[j];
                keep[j] |= seeds[i];
            }
        }
        let scores = self.rank(&seeds);
        let mut order: Vec<_> = (0..files.len()).filter(|&i| keep[i]).collect();
        order.sort_by(|&a, &b| {
            scores[b]
                .total_cmp(&scores[a])
                .then_with(|| files[a].path.cmp(&files[b].path))
        });
        order
    }

    fn render(&self, files: &[&RepoFile], task: Option<&BTreeSet<&str>>) -> String {
        let lines = self.order(files, task).into_iter().flat_map(|i| {
            let path = files[i].path.replace('<', "‹").replace('>', "›");
            files[i]
                .definitions
                .values()
                .map(move |def| format!("{path}: {def}"))
        });
        crate::prompt_engine::pack_repo_lines(lines, task.is_some())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoMap {
    pub tracked_tree_digest: ContentDigest,
    entry: (MemoryId, Revision, ContentDigest),
    l1: String,
    l3: String,
}

impl RepoMap {
    /// Preserve ranked model memory separately from clickable editor locations.
    pub fn ui(files: &[&RepoFile], budget: u32) -> Option<String> {
        let order = Csr::build(files)?.order(files, None);
        let mut text = String::new();
        for i in order {
            let file = files[i];
            for (name, sig) in &file.definitions {
                let row = format!("{}:{}: {sig}", file.path, file.lines.get(name)?);
                if crate::prompt_engine::estimate_tokens(&row) > budget {
                    continue;
                }
                let old = text.len();
                if old > 0 {
                    text.push('\n');
                }
                text.push_str(&row);
                if crate::prompt_engine::estimate_tokens(&text) > budget {
                    text.truncate(old);
                    return Some(text);
                }
            }
        }
        Some(text)
    }

    /// The tracked tree digest is computed over canonical path order, never
    /// over an editor buffer, personalized seeds, or opportunistic LSP results.
    pub fn build(
        head: &str,
        tracked: &[RepoFile],
        edits: &[RepoFile],
        mentioned: &[&str],
    ) -> Option<Self> {
        let mut index: BTreeMap<_, _> = tracked.iter().map(|f| (f.path.as_str(), f)).collect();
        if index.len() != tracked.len() || head.is_empty() {
            return None;
        }
        let files: Vec<_> = index.values().copied().collect();
        let mut tree = Sha256::new();
        for f in &files {
            tree.update_len_prefixed(f.path.as_bytes());
            tree.update(&[f.lang as u8]);
            tree.update(f.digest.as_bytes());
        }
        let tracked_tree_digest = tree.finalize();
        let entry = crate::prompt_engine::repo_memory_version(head, tracked_tree_digest)?;
        let graph = Csr::build(&files)?;
        let l1 = graph.render(&files, None);
        let mut seeds: BTreeSet<_> = mentioned.iter().copied().collect();
        for f in edits {
            seeds.insert(f.path.as_str());
            index.insert(&f.path, f);
        }
        let l3 = if seeds.is_empty() {
            String::new()
        } else if edits.is_empty() {
            graph.render(&files, Some(&seeds))
        } else {
            let live: Vec<_> = index.values().copied().collect();
            Csr::build(&live)?.render(&live, Some(&seeds))
        };
        Some(Self {
            tracked_tree_digest,
            entry,
            l1,
            l3,
        })
    }

    pub fn entry_version(&self) -> (MemoryId, Revision, ContentDigest) {
        self.entry
    }
    pub fn l1(&self) -> &str {
        &self.l1
    }
    /// Warm semantic details remain in the untrusted, per-turn segment.
    pub fn set_dynamic_tail(&mut self, tail: &str) {
        if tail.starts_with(&self.l3) && crate::prompt_engine::estimate_tokens(tail) <= 400 {
            self.l3 = tail.to_owned();
        }
    }
    pub fn l3(&self) -> &str {
        &self.l3
    }
}
