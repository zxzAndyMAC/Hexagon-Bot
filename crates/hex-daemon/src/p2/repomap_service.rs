use super::{
    directory,
    lsp_mux::{LspLanguageId as L, LspMuxHost, Query},
    shield,
};
use crate::{
    Error, Result,
    scm::{self, cat_file_pool::CatFileBatchPool},
    search::fs_walk,
};
use hex_core::{
    RepoFile, RepoLanguage as Lang, RepoMap, SecretRedactor, prompt_engine::estimate_tokens,
};
use rusqlite::{Connection, params};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::Metadata,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_FILE: u64 = 256 * 1024;
fn modified(m: &Metadata) -> i64 {
    m.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(m.mtime_nsec())
}

pub(super) struct SymbolRow {
    scope: String,
    path: String,
    mtime: i64,
    len: u64,
    tier: &'static str,
    symbols: String,
    refs: String,
}
impl SymbolRow {
    pub fn from_lsp(scope: &str, path: &str, m: &Metadata, v: &Value) -> Result<Option<Self>> {
        let Some(list) = v.as_array() else {
            return Ok(None);
        };
        let redactor = SecretRedactor::new();
        let names: BTreeMap<_, _> = list
            .iter()
            .filter_map(|s| {
                let name = s["name"].as_str()?;
                let detail = s["detail"].as_str().unwrap_or_default();
                let sig = format!("{name} {detail}");
                (sig.len() <= 200
                    && !sig.contains(['<', '>'])
                    && !sig.chars().any(char::is_control)
                    && redactor.inspect(&sig).is_ok())
                .then_some((name, sig))
            })
            .take(256)
            .collect();
        Ok(Some(Self {
            scope: scope.into(),
            path: path.into(),
            mtime: modified(m),
            len: m.len(),
            tier: "l1_lsp",
            symbols: serde_json::to_string(&names).map_err(|_| Error::Invalid)?,
            refs: "{}".into(),
        }))
    }
    pub fn save(&self, db: &Connection) -> Result<()> {
        let bytes = self.scope.len() + self.path.len() + self.symbols.len() + self.refs.len() + 96;
        let tx = db.unchecked_transaction()?;
        tx.execute("INSERT INTO lsp_symbol_cache VALUES (?,?,?,?,?,?,?,?,CAST(unixepoch('subsec')*1000 AS INTEGER))
            ON CONFLICT(workspace_scope_id,rel_path) DO UPDATE SET
            mtime_ns=excluded.mtime_ns,byte_len=excluded.byte_len,source_tier=excluded.source_tier,
            symbols_json=excluded.symbols_json,refs_json=excluded.refs_json,approx_bytes=excluded.approx_bytes,updated_at_ms=excluded.updated_at_ms
            WHERE excluded.source_tier='l1_lsp' OR mtime_ns!=excluded.mtime_ns OR byte_len!=excluded.byte_len",
            params![self.scope,self.path,self.mtime,super::sql_int(self.len)?,self.tier,self.symbols,self.refs,super::sql_int(bytes as u64)?])?;
        if tx.query_row(
            "SELECT SUM(approx_bytes)>=2097152 FROM lsp_symbol_cache",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute("DELETE FROM lsp_symbol_cache WHERE rowid IN
                (SELECT id FROM (SELECT rowid id,SUM(approx_bytes) OVER
                (ORDER BY updated_at_ms DESC, rowid DESC) used FROM lsp_symbol_cache) WHERE used>1677721)",[])?;
        }
        tx.commit()?;
        Ok(())
    }
}
pub(crate) fn language(rel: &str) -> Option<(Lang, L)> {
    Some(match Path::new(rel).extension()?.to_str()? {
        "rs" => (Lang::Rust, L::Rust),
        "ts" | "tsx" => (Lang::TypeScript, L::TypeScript),
        "js" | "jsx" | "mjs" => (Lang::JavaScript, L::TypeScript),
        "go" => (Lang::Go, L::Go),
        "py" => (Lang::Python, L::Python),
        "swift" => (Lang::Swift, L::Swift),
        "cc" | "cpp" | "cxx" | "hpp" | "h" | "c" => (Lang::Cpp, L::Cpp),
        _ => return None,
    })
}

struct Entry {
    stamp: (u64, i64, u64),
    live: RepoFile,
}
pub struct RepoMapService {
    root: PathBuf,
    scope: String,
    cache: BTreeMap<String, Entry>,
    base: BTreeMap<String, (String, RepoFile)>,
}
pub struct Snapshot {
    pub head: String,
    pub used_warm_lsp: bool,
    pub map: RepoMap,
    pub rescanned: usize,
    pub l3_tail: String,
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = scm::run_git_bounded(root, args, None, Duration::from_secs(5))?;
    if !out.success || out.stdout_truncated {
        return Err(Error::Denied);
    }
    String::from_utf8(out.stdout).map_err(|_| Error::Invalid)
}

impl RepoMapService {
    pub fn new(root: &Path, scope: &str) -> Result<Self> {
        directory(root)?;
        Ok(Self {
            root: root.into(),
            scope: scope.into(),
            cache: BTreeMap::new(),
            base: BTreeMap::new(),
        })
    }
    pub fn build(
        &mut self,
        db: &Connection,
        mux: &LspMuxHost,
        mentioned: &[&str],
    ) -> Result<Snapshot> {
        let fd = directory(&self.root)?;
        let shield = shield(&fd)?;
        let head = git(&self.root, &["rev-parse", "--verify", "HEAD"])?;
        let head = head.trim();
        hex_core::scm_worktree::validate_cat_file_spec(head).map_err(|_| Error::Invalid)?;
        let tree = git(&self.root, &["ls-tree", "-rlz", head])?;
        let tracked: BTreeMap<_, _> = tree
            .split_terminator('\0')
            .filter_map(|row| {
                let (meta, path) = row.split_once('\t')?;
                let mut cols = meta.split_whitespace();
                if !matches!(cols.next()?, "100644" | "100755") || cols.next()? != "blob" {
                    return None;
                }
                let oid = cols.next()?;
                (cols.next()?.parse::<u64>().ok()? <= MAX_FILE).then_some((path, oid))
            })
            .collect();
        let git_dir = scm::resolve_git_dir(&self.root)?;
        let blobs = CatFileBatchPool::default();
        let mut next = BTreeMap::new();
        let mut scanned = 0;
        let mut failure = None;
        fs_walk::walk_nofollow_files(&fd, &shield, 64, |dir, name, rel| {
            let Some((lang, _)) = language(rel) else {
                return true;
            };
            let result = (|| -> Result<()> {
                use nix::{
                    fcntl::{OFlag, openat},
                    sys::stat::Mode,
                };
                let file = std::fs::File::from(
                    openat(
                        dir,
                        name,
                        OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC | OFlag::O_RDONLY,
                        Mode::empty(),
                    )
                    .map_err(|_| Error::Denied)?,
                );
                let m = file.metadata()?;
                if !m.is_file() || m.nlink() != 1 || m.len() > MAX_FILE {
                    return Ok(());
                }
                let stamp = (m.ino(), modified(&m), m.len());
                let old = self.cache.remove(rel);
                let live = if let Some(ref hit) = old
                    && hit.stamp == stamp
                {
                    hit.live.clone()
                } else {
                    let Some(text) = fs_walk::read_regular_utf8_nofollow(dir, name, MAX_FILE)
                    else {
                        return Ok(());
                    };
                    let Some(live) = RepoFile::scan(rel, lang, &text, &shield) else {
                        return Ok(());
                    };
                    scanned += 1;
                    SymbolRow {
                        scope: self.scope.clone(),
                        path: rel.into(),
                        mtime: stamp.1,
                        len: stamp.2,
                        tier: "l0_lexer",
                        symbols: serde_json::to_string(live.definitions())
                            .map_err(|_| Error::Invalid)?,
                        refs: serde_json::to_string(live.references())
                            .map_err(|_| Error::Invalid)?,
                    }
                    .save(db)?;
                    live
                };
                next.insert(rel.to_owned(), Entry { stamp, live });
                Ok(())
            })();
            failure = result.err();
            failure.is_none()
        });
        if let Some(err) = failure {
            return Err(err);
        }
        self.cache = next;
        let ignore = fs_walk::read_regular_utf8_nofollow(
            &fd,
            ".gitignore",
            hex_core::MAX_HEXIGNORE_BYTES as u64,
        )
        .and_then(|text| hex_core::gitignore_matcher::GitignoreMatcher::parse(&text).ok());
        // HEAD includes paths that are currently deleted, oversized or being replaced.
        let mut base = BTreeMap::new();
        for (rel, oid) in tracked {
            let Some((lang, _)) = language(rel) else {
                continue;
            };
            if !fs_walk::check_path_allowed(&shield, rel, false)
                || ignore
                    .as_ref()
                    .is_some_and(|gi| !gi.allows(&shield, rel, false))
                || Path::new(rel).ancestors().skip(1).any(|p| {
                    p.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(hex_core::is_index_noise_dir)
                        || ignore.as_ref().is_some_and(|g| {
                            !p.as_os_str().is_empty()
                                && !g.allows(&shield, p.to_str().unwrap_or_default(), true)
                        })
                })
            {
                continue;
            }
            if let Some(hit) = self.base.remove(rel).filter(|(id, _)| id == oid) {
                base.insert(rel.to_owned(), hit);
                continue;
            }
            let blob = blobs
                .read_blob(&git_dir, oid, &shield, None)?
                .ok_or(Error::Stale)?;
            if let Some(file) = std::str::from_utf8(&blob.bytes)
                .ok()
                .and_then(|s| RepoFile::scan(rel, lang, s, &shield))
            {
                base.insert(rel.to_owned(), (oid.to_owned(), file));
            }
        }
        self.base = base;
        let base: Vec<_> = self.base.values().map(|(_, b)| b.clone()).collect();
        let edits: Vec<_> = self
            .cache
            .iter()
            .filter(|(k, _)| mentioned.contains(&k.as_str()))
            .map(|(_, v)| v.live.clone())
            .collect();
        let mut map = RepoMap::build(head, &base, &edits, mentioned).ok_or(Error::Invalid)?;
        let mut used_warm_lsp = false;
        let mut tail = map.l3().to_owned();
        for &rel in mentioned.iter().take(8) {
            if let Some(entry) = self.cache.get(rel)
                && let Some((_, lang)) = language(rel)
                && let Ok(Some(value)) = mux.query(
                    &self.root,
                    &self.scope,
                    lang,
                    rel,
                    (0, 0),
                    Query::DocumentSymbols,
                )
                && let Some(list) = value.as_array()
            {
                used_warm_lsp = true;
                for item in list {
                    if let Some(name) = item["name"].as_str()
                        && entry.live.definitions().contains_key(name)
                        && let Some(detail) = item["detail"].as_str().filter(|s| {
                            s.len() < 160
                                && !s.contains(['<', '>', '\n', '\r'])
                                && SecretRedactor::new().inspect(s).is_ok()
                        })
                    {
                        let line = format!("\n{name} {detail}");
                        if estimate_tokens(&format!("{tail}{line}")) <= 380 {
                            tail.push_str(&line);
                        }
                    }
                }
            }
        }
        map.set_dynamic_tail(&tail);
        Ok(Snapshot {
            head: head.into(),
            used_warm_lsp,
            map,
            rescanned: scanned,
            l3_tail: tail,
        })
    }
}
