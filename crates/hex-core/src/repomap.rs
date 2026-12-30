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

fn declares(lang: RepoLanguage, token: &str, prev: &str) -> Option<&'static str> {
    use RepoLanguage::*;
    let words = match lang {
        Rust if token == "impl" => {
            return matches!(prev, "" | ";" | "}" | "{" | "]" | "unsafe").then_some("impl");
        }
        Rust if matches!(prev, "'" | "*" | "=" | ":" | "<" | ",") => return None,
        Rust => "fn struct enum trait type const static mod",
        JavaScript | TypeScript
            if !matches!(prev, "." | ":" | "=" | "return" | "new" | "import") =>
        {
            "function class interface type const let var enum"
        }
        Python => "class def",
        Swift => "func class struct protocol enum actor",
        Go => "func type",
        Cpp if !matches!(prev, "<" | ",") => "class struct namespace enum",
        ObjC if prev == "@" => "interface implementation protocol class",
        _ => return None,
    };
    words.split_ascii_whitespace().find(|&w| w == token)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LexicalBinding {
    TopLevel,
    Local { decl_index: usize },
}

pub struct ScopedOccurrence<'a> {
    pub word: &'a str,
    pub line: u32,
    pub column: u32,
    pub definition: bool,
    pub binding: LexicalBinding,
}

#[derive(PartialEq, Eq)]
enum ScopeKind {
    Top,
    Function,
    Block,
}

struct Scope<'a> {
    parent: usize,
    kind: ScopeKind,
    end: usize,
    bindings: BTreeMap<&'a str, usize>,
}

struct Token<'a> {
    text: &'a str,
    line: u32,
    col: u32,
    word: bool,
    next: usize,
}

// Split only on commas at the current pattern depth. Initializers and type
// annotations can reference names, but cannot declare them as parameters.
fn bind_patterns(
    tokens: &[Token<'_>],
    mut i: usize,
    end: usize,
    object: bool,
    defs: &mut [Option<(usize, bool)>],
    binding: (usize, bool),
) {
    while i < end {
        if tokens[i].text == "," {
            i += 1;
            continue;
        }
        while i < end && matches!(tokens[i].text, "..." | "*" | "mut" | "&") {
            i += 1;
        }
        if object && i + 1 < end && tokens[i + 1].text == ":" {
            i += 2;
        }
        if i >= end {
            break;
        }
        let t = &tokens[i];
        if t.word {
            defs[i] = Some(binding);
        } else if matches!(t.text, "{" | "[") && t.next > i + 1 {
            bind_patterns(tokens, i + 1, t.next - 1, t.text == "{", defs, binding);
        }
        while i < end && tokens[i].text != "," {
            i = tokens[i].next;
        }
    }
}

impl RepoFile {
    pub fn scan_scoped_occurrences<'a>(
        path: &str,
        lang: RepoLanguage,
        mut s: &'a str,
        shield: &PrivacyShield,
    ) -> Option<Vec<ScopedOccurrence<'a>>> {
        use RepoLanguage::*;
        if s.len() > 256 * 1024 || s.contains('\0') || !shield.evaluate(path, false).is_allowed() {
            return None;
        }
        let mut tokens: Vec<Token<'a>> = Vec::new();
        let mut stack: Vec<usize> = vec![];
        let (mut line, mut col) = (0, 0);
        while !s.is_empty() {
            let c = s.chars().next()?;
            let ident = |ch: char| ch == '_' || ch == '$' || ch.is_alphanumeric();
            let word = ident(c) && !c.is_ascii_digit();
            let quote = quoted(s, lang, tokens.last().map_or("", |t| t.text));
            let n = quote.unwrap_or_else(|| {
                if word {
                    s.find(|ch| !ident(ch)).unwrap_or(s.len())
                } else if s.starts_with("...") {
                    3
                } else if s.starts_with("=>") || s.starts_with("->") {
                    2
                } else {
                    c.len_utf8()
                }
            });
            let (text, rest) = s.split_at(n);
            if quote.is_none() && !c.is_whitespace() {
                let i = tokens.len();
                if matches!(c, '(' | '[' | '{') {
                    if stack.len() >= 128 {
                        return None;
                    }
                    stack.push(i);
                } else if matches!(c, ')' | ']' | '}')
                    && let Some(open) = stack.pop()
                {
                    tokens[open].next = i + 1;
                }
                tokens.push(Token {
                    text,
                    line,
                    col,
                    word,
                    next: i + 1,
                });
            }
            for ch in text.chars() {
                if ch == '\n' {
                    line += 1;
                    col = 0;
                } else {
                    col += ch.len_utf16() as u32;
                }
            }
            s = rest;
        }
        let n = tokens.len();
        let at = |i: usize| tokens.get(i).map_or("", |t| t.text);
        let mut defs = vec![None; n];
        let mut functions = vec![None; n];
        let mut body = vec![false; n];
        for (i, t) in tokens.iter().enumerate() {
            let prev = at(i.wrapping_sub(1));
            if matches!(t.text, "let" | "const" | "var")
                && prev != "."
                && matches!(lang, JavaScript | TypeScript | Rust | Swift)
            {
                let mut end = i + 1;
                while end < n
                    && !matches!(at(end), ";" | "}" | ")")
                    && (tokens[end].line == t.line || at(end.wrapping_sub(1)) == ",")
                {
                    end = tokens[end].next;
                }
                bind_patterns(
                    &tokens,
                    i + 1,
                    end,
                    false,
                    &mut defs,
                    (i, t.text == "var" && lang != Swift),
                );
            } else if t.word && declares(lang, prev, at(i.wrapping_sub(2))).is_some() {
                defs[i].get_or_insert((i, false));
            }
            let single = t.word && at(i + 1) == "=>";
            if !single
                && (t.text != "("
                    || t.next == i + 1
                    || matches!(prev, "if" | "for" | "while" | "switch" | "with"))
            {
                continue;
            }
            let mut j = t.next;
            let python = lang == Python && at(i.wrapping_sub(2)) == "def";
            if (lang == TypeScript && at(j) == ":")
                || (matches!(lang, Python | Rust) && at(j) == "->")
            {
                while j < n && !matches!(at(j), "{" | ";" | "=>" | ")") && !(python && at(j) == ":")
                {
                    j = tokens[j].next;
                }
            }
            let arrow = at(j) == "=>";
            if arrow {
                j += 1;
            }
            let end = if python && at(j) == ":" {
                let indent = tokens[i - 2].col;
                j += 1;
                while j < n && (tokens[j].line == t.line || tokens[j].col > indent) {
                    j = tokens[j].next;
                }
                j
            } else if at(j) == "{" && (arrow || !prev.is_empty()) {
                body[j] = true;
                tokens[j].next
            } else if arrow {
                let start = j;
                while j < n
                    && !matches!(at(j), "," | ";" | ")" | "]" | "}")
                    && (tokens[j].line == tokens[start].line || matches!(at(j), "." | "+" | "-"))
                {
                    j = tokens[j].next;
                }
                j
            } else {
                continue;
            };
            functions[i] = Some(end);
            if single {
                defs[i] = Some((i, false));
            } else {
                bind_patterns(&tokens, i + 1, t.next - 1, false, &mut defs, (i, false));
            }
        }

        let mut scopes = vec![Scope {
            parent: 0,
            kind: ScopeKind::Top,
            end: n,
            bindings: BTreeMap::new(),
        }];
        let mut current = 0;
        let mut out = Vec::new();
        let mut owners = Vec::new();
        let mut locations = vec![0; n];
        for (i, t) in tokens.iter().enumerate() {
            while current != 0 && i >= scopes[current].end {
                current = scopes[current].parent;
            }
            if functions[i].is_some() || (t.text == "{" && !body[i] && lang != Python) {
                let (kind, end) = match functions[i] {
                    Some(end) => (ScopeKind::Function, end),
                    None => (ScopeKind::Block, t.next),
                };
                scopes.push(Scope {
                    parent: current,
                    kind,
                    end,
                    bindings: BTreeMap::new(),
                });
                current = scopes.len() - 1;
            }
            locations[i] = current;
            if !t.word || matches!(at(i.wrapping_sub(1)), "." | "->") {
                continue;
            }
            if defs[i].is_none() && at(i + 1) == ":" && matches!(at(i.wrapping_sub(1)), "{" | ",") {
                continue;
            }
            if lang == Python
                && at(i + 1) == "="
                && at(i + 2) != "="
                && (i == 0 || tokens[i - 1].line < t.line)
            {
                defs[i] = Some((i, false));
            }
            let mut owner = current;
            if let Some((site, hoist)) = defs[i] {
                owner = locations[site];
                while scopes[owner].kind == ScopeKind::Block && hoist {
                    owner = scopes[owner].parent;
                }
                scopes[owner].bindings.entry(t.text).or_insert(out.len());
            }
            owners.push(owner);
            out.push(ScopedOccurrence {
                word: t.text,
                line: t.line,
                column: t.col,
                definition: defs[i].is_some(),
                binding: LexicalBinding::TopLevel,
            });
        }
        for (occ, mut scope) in out.iter_mut().zip(owners) {
            while scope != 0 {
                if let Some(&decl_index) = scopes[scope].bindings.get(occ.word) {
                    occ.binding = LexicalBinding::Local { decl_index };
                    break;
                }
                scope = scopes[scope].parent;
            }
        }
        Some(out)
    }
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
        let (mut depth, mut prev, mut top_line) = (0u32, "", !s.starts_with([' ', '\t']));
        let mut declaration: Option<(&'static str, u32)> = None;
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
            let is_top = depth == 0 && (lang != Python || top_line);
            if !word {
                if declaration.is_some_and(|(_, d)| {
                    d == depth && matches!(c, '{' | '}' | ';' | '=' | ':' | ',')
                }) {
                    declaration = None;
                }
                match c {
                    '{' | '(' | '[' => depth += 1,
                    '}' | ')' | ']' => depth = depth.saturating_sub(1),
                    '<' if matches!(declaration, Some(("impl", _))) => depth += 1,
                    '>' if matches!(declaration, Some(("impl", _))) => {
                        depth = depth.saturating_sub(1)
                    }
                    _ => {}
                }
                if declaration.is_some_and(|(_, d)| depth < d) {
                    declaration = None;
                }
                if is_top
                    && lang == ObjC
                    && matches!(c, '-' | '+')
                    && s.trim_start().starts_with('(')
                {
                    declaration = Some(("method", depth));
                }
            } else if lang == Cpp && token == "class" && declaration == Some(("enum", depth)) {
                declaration = Some(("enum class", depth));
            } else if declaration == Some(("const", depth))
                && matches!((lang, token), (Rust, "fn") | (TypeScript, "enum"))
            {
                declaration = Some((if lang == Rust { "fn" } else { "enum" }, depth));
            } else if lang == Rust && declaration == Some(("static", depth)) && token == "mut" {
                declaration = Some(("static mut", depth));
            } else if let Some((kind, _)) = declaration.take_if(|(_, d)| *d == depth)
                && !(kind == "impl" && file.definitions.contains_key(token))
            {
                visit(token, line, col, true);
                if is_top {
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
                    file.lines.insert(token.into(), line + 1);
                    file.definitions.insert(token.into(), signature);
                }
            } else if declaration.is_none()
                && let Some(kind) = declares(lang, token, prev)
            {
                declaration = Some((kind, depth));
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

#[test]
fn inv_v410_sec6_02_nested_definitions_do_not_expand_map() -> Result<(), &'static str> {
    use RepoLanguage::*;
    for (lang, source) in [
        (Rust, "struct Top; impl Top { fn Nested() {} }"),
        (Swift, "struct Top { func Nested() {} }"),
        (Python, "class Top:\n    def Nested(self): pass"),
        (Cpp, "namespace Top { enum class Nested {}; }"),
        (Go, "func Top() { type Nested struct {} }"),
        (
            JavaScript,
            "function Top(){ const Nested=1; ({type:fake, type, other}); const [a,b]=arr; }",
        ),
        (
            TypeScript,
            "function Top(){ type Nested=number; const {type:fake}=value; }",
        ),
    ] {
        let mut names = vec![];
        let file = RepoFile::scan_identifiers(
            "source",
            lang,
            source,
            &PrivacyShield::absent(),
            |word, _, _, def| {
                if def {
                    names.push(word.to_owned());
                }
            },
        )
        .ok_or("scan")?;
        assert_eq!(names, ["Top", "Nested"], "{lang:?}");
        assert_eq!(file.definitions().len(), 1);
        let map = RepoMap::ui(&[&file], 600).ok_or("map")?;
        assert!(map.contains("Top") && !map.contains("Nested"));
    }
    for (lang, source) in [(Go, "func (x One) Two() {}"), (ObjC, "- (void)Two:(int)x;")] {
        let file =
            RepoFile::scan("source", lang, source, &PrivacyShield::absent()).ok_or("scan")?;
        assert!(file.definitions().contains_key("Two"));
    }
    Ok(())
}

#[test]
fn inv_v410_sec6_02_balanced_depth_seed_41006() -> Result<(), &'static str> {
    let mut seed = 41006_u32;
    for _ in 0..64 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let depth = 1 + (seed >> 26) as usize;
        let body = format!(
            "{}const local=1;{}const Top=2;",
            "{".repeat(depth),
            "}".repeat(depth)
        );
        let mut names = vec![];
        let file = RepoFile::scan_identifiers(
            "f.js",
            RepoLanguage::JavaScript,
            &body,
            &PrivacyShield::absent(),
            |name, _, _, def| {
                if def {
                    names.push(name.to_owned());
                }
            },
        )
        .ok_or("scan")?;
        assert_eq!(names, ["local", "Top"], "{seed}");
        assert_eq!(file.definitions().len(), 1);
        assert!(file.definitions().contains_key("Top"));
    }
    Ok(())
}

#[test]
fn inv_v411_sec11_scopes_seed_41111() -> Result<(), &'static str> {
    use RepoLanguage::*;
    let mut seed = 41111_u32;
    for _ in 0..32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        for (lang, src) in [
            (JavaScript, "const f = ({q: x = init}, [y]) => ({x}); x;"),
            (
                TypeScript,
                "class A { draw(x: Type = init) { return x; } } x;",
            ),
            (JavaScript, "function f(){ if(true){var x = 1;} x; } x;"),
            (JavaScript, "function f(){ {let x = 1; x;} } x;"),
            (Python, "def f(x: Type = init):\n    return x\nx"),
            (JavaScript, "const f = x => x; x;"),
        ] {
            let src = src.replace("x", &format!("x{seed}"));
            let occ =
                RepoFile::scan_scoped_occurrences("demo", lang, &src, &PrivacyShield::absent())
                    .ok_or("scan")?;
            let xs: Vec<_> = occ
                .iter()
                .enumerate()
                .filter(|(_, o)| o.word.starts_with('x'))
                .collect();
            assert_eq!(xs.len(), 3, "{src}");
            assert_eq!(
                xs[0].1.binding,
                LexicalBinding::Local {
                    decl_index: xs[0].0
                }
            );
            assert_eq!(xs[1].1.binding, xs[0].1.binding, "{src}");
            assert_eq!(xs[2].1.binding, LexicalBinding::TopLevel);
            assert!(
                !occ.iter()
                    .any(|o| matches!(o.word, "q" | "Type" | "init") && o.definition)
            );
        }
    }
    Ok(())
}
