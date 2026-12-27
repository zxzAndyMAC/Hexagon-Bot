pub use super::rpc_codec::read_frame;
use super::{
    directory,
    repomap_service::{IndexPolicy, SymbolRow},
    rpc_codec::{Reply, Rpc},
};
use crate::{Error, Result, search::fs_walk};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const MAX_LIVE_LSPS: usize = 2;
pub fn idle_ttl(rss_bytes: u64) -> Duration {
    Duration::from_secs(if rss_bytes > 1_610_612_736 { 60 } else { 180 })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LspLanguageId {
    Rust,
    TypeScript,
    Python,
    Go,
    Swift,
    Cpp,
}

impl LspLanguageId {
    fn names(self) -> (&'static str, &'static [&'static str]) {
        use LspLanguageId::*;
        match self {
            Rust => ("rust", &["rust-analyzer"]),
            TypeScript => ("typescript", &["typescript-language-server", "vtsls"]),
            Python => ("python", &["pyright-langserver"]),
            Go => ("go", &["gopls"]),
            Swift => ("swift", &["sourcekit-lsp"]),
            Cpp => ("cpp", &["clangd"]),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Query {
    Hover,
    Definition,
    References,
    ReferencesOnly,
    DocumentSymbols,
}

fn document_language(language: LspLanguageId, rel: &str) -> &'static str {
    if language == LspLanguageId::TypeScript {
        match rel.rsplit('.').next() {
            Some("js" | "mjs" | "cjs") => return "javascript",
            Some("jsx") => return "javascriptreact",
            Some("tsx") => return "typescriptreact",
            _ => {}
        }
    }
    language.names().0
}

fn command(root: &Path, language: LspLanguageId) -> Result<Option<(Command, std::fs::Metadata)>> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or(Error::Denied)?;
    let mut dirs = vec![
        home.join(".cargo/bin"),
        home.join("go/bin"),
        home.join(".volta/bin"),
        home.join(".local/bin"),
        home.join(".bun/bin"),
        home.join("Library/pnpm"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
    ];
    if let Ok(versions) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        let mut bins: Vec<_> = versions.flatten().map(|e| e.path().join("bin")).collect();
        bins.sort();
        dirs.extend(bins.into_iter().rev().take(8));
    }
    let dirs: Vec<_> = dirs
        .into_iter()
        .filter(|p| {
            p.is_absolute()
                && p.canonicalize().is_ok_and(|d| {
                    d == *p
                        && !d.starts_with(root)
                        && d.ancestors()
                            .take_while(|a| *a != home.parent().unwrap_or(&home))
                            .all(|a| {
                                a.symlink_metadata().is_ok_and(|m| {
                                    let forbidden =
                                        if a.starts_with(&home) { 0o022 } else { 0o002 };
                                    m.is_dir()
                                        && m.mode() & forbidden == 0
                                        && (m.uid() == 0
                                            || m.uid() == nix::unistd::geteuid().as_raw())
                                })
                            })
                        && !d.components().any(|c| c.as_os_str() == "node_modules")
                })
        })
        .collect();
    for name in language.names().1 {
        for dir in &dirs {
            let Some(bin) = fs_walk::verify_trusted_rg_binary(&dir.join(name), Some(root)) else {
                continue;
            };
            let m = bin.symlink_metadata()?;
            if m.mode() & 0o022 != 0
                || !m.is_file()
                || bin.components().any(|v| v.as_os_str() == ".bin")
                || !bin.starts_with(dir.canonicalize()?) && !bin.starts_with("/opt/homebrew/Cellar")
            {
                continue;
            }
            // rustup dispatches its tool proxies by argv[0].
            let bin = if language == LspLanguageId::Rust
                && bin.file_name().is_some_and(|n| n == "rustup")
            {
                dir.join(name)
            } else {
                bin
            };
            let mut cmd = Command::new(&bin);
            if matches!(language, LspLanguageId::TypeScript | LspLanguageId::Python) {
                cmd.arg("--stdio");
            }
            cmd.current_dir(root)
                .env_clear()
                .env("HOME", &home)
                .env(
                    "PATH",
                    std::env::join_paths(&dirs).map_err(|_| Error::Denied)?,
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            return Ok(Some((cmd, m)));
        }
    }
    Ok(None)
}

pub(crate) fn uri(path: &Path) -> Result<String> {
    use std::fmt::Write;
    let mut out = "file://".to_owned();
    for b in path.to_str().ok_or(Error::Invalid)?.bytes() {
        if b.is_ascii_alphanumeric() || b"-/._~".contains(&b) {
            out.push(char::from(b));
        } else {
            write!(&mut out, "%{b:02X}").map_err(|_| Error::Invalid)?;
        }
    }
    Ok(out)
}

struct Server {
    root: PathBuf,
    identity: (u64, u64),
    language: LspLanguageId,
    manifest: Option<PathBuf>,
    rpc: Rpc,
    used: Instant,
    pending: Option<SymbolRow>,
}
impl Server {
    fn start(
        root: &Path,
        identity: (u64, u64),
        language: LspLanguageId,
        manifest: Option<PathBuf>,
        (mut cmd, verified): (Command, std::fs::Metadata),
    ) -> Result<Self> {
        let stamp = |m: &std::fs::Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len());
        if stamp(&verified)
            != stamp(&std::fs::metadata(cmd.get_program()).map_err(|_| Error::Stale)?)
        {
            return Err(Error::Stale);
        }
        let mut rpc = Rpc::launch(&mut cmd)?;
        let end = Instant::now() + Duration::from_secs(15);
        let mut options =
            json!({"checkOnSave":false,"diagnostics":{"enable":false},"backgroundIndex":false});
        if let Some(path) = &manifest {
            options["linkedProjects"] = json!([path]);
        }
        let init = json!({"processId":std::process::id(),"rootUri":uri(root)?,
            "capabilities":{"textDocument":{"diagnostic":{"dynamicRegistration":false,"relatedDocumentSupport":false}}},
            "initializationOptions":options
        });
        let Reply::Result(reply) = rpc.request("initialize", &init, end)? else {
            return Err(Error::Invalid);
        };
        if !reply["capabilities"].is_object() {
            return Err(Error::Invalid);
        }
        rpc.notify("initialized", json!({}), end)?;
        Ok(Self {
            root: root.into(),
            identity,
            language,
            manifest,
            rpc,
            used: Instant::now(),
            pending: None,
        })
    }
    fn flush(&mut self, db: &Connection) -> Result<()> {
        if let Some(row) = &self.pending {
            row.save(db)?;
            self.pending = None;
        }
        Ok(())
    }
    fn rss(&self) -> u64 {
        let Ok(out) = Command::new("/bin/ps")
            .env_clear()
            .args(["-axo", "pgid=,rss="])
            .output()
        else {
            return u64::MAX;
        };
        if !out.status.success() {
            return u64::MAX;
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let mut cols = l.split_whitespace();
                (cols.next()?.parse::<i32>().ok() == self.rpc.group())
                    .then(|| cols.next()?.parse::<u64>().ok())
                    .flatten()
            })
            .sum::<u64>()
            .saturating_mul(1024)
    }
}
struct Pool {
    db: Connection,
    live: Vec<Server>,
    failed: Vec<((u64, u64), LspLanguageId, Instant)>,
    running: bool,
    closing: bool,
}
impl Pool {
    fn evict(&mut self, i: usize) -> Result<()> {
        let mut server = self.live.remove(i);
        let saved = server.flush(&self.db);
        let stopped = server.rpc.shutdown();
        saved.and(stopped)
    }
    fn reap(&mut self, now: Instant) -> Result<()> {
        for i in (0..self.live.len()).rev() {
            let s = &self.live[i];
            let age = now.saturating_duration_since(s.used);
            if age >= idle_ttl(0) || age >= idle_ttl(u64::MAX) && age >= idle_ttl(s.rss()) {
                self.evict(i)?;
            }
        }
        Ok(())
    }
}
static OWNED: AtomicBool = AtomicBool::new(false);
pub struct LspMuxHost(Arc<(Mutex<Pool>, Condvar)>);
impl LspMuxHost {
    /// One daemon-wide mux. Pass a dedicated connection to the initialized store.
    pub fn open(db: Connection) -> Result<Self> {
        if OWNED.swap(true, Ordering::AcqRel) {
            return Err(Error::Denied);
        }
        Ok(Self(Arc::new((
            Mutex::new(Pool {
                db,
                live: vec![],
                failed: vec![],
                running: false,
                closing: false,
            }),
            Condvar::new(),
        ))))
    }
    pub(crate) fn status(&self) -> Result<Vec<(PathBuf, LspLanguageId, u64, Duration)>> {
        let pool = self.0.0.lock().map_err(|_| Error::Stopped)?;
        Ok(pool
            .live
            .iter()
            .map(|s| (s.root.clone(), s.language, s.rss(), s.used.elapsed()))
            .collect())
    }
    pub fn groups(&self) -> Result<Vec<i32>> {
        Ok(self
            .0
            .0
            .lock()
            .map_err(|_| Error::Stopped)?
            .live
            .iter()
            .filter_map(|s| s.rpc.group())
            .collect())
    }
    pub fn reap_idle(&self, now: Instant) -> Result<()> {
        let result = self.0.0.lock().map_err(|_| Error::Stopped)?.reap(now);
        self.0.1.notify_all();
        result
    }
    fn timer(&self, pool: &mut Pool) -> Result<()> {
        if pool.running {
            return Ok(());
        }
        let inner = self.0.clone();
        std::thread::Builder::new()
            .name("lsp-reaper".into())
            .spawn(move || {
                let (lock, cv) = &*inner;
                let Ok(mut p) = lock.lock() else { return };
                while !p.closing && !p.live.is_empty() {
                    let wait = p
                        .live
                        .iter()
                        .map(|s| {
                            let ttl = if s.used.elapsed() < Duration::from_secs(60) {
                                60
                            } else {
                                180
                            };
                            Duration::from_secs(ttl)
                                .saturating_sub(s.used.elapsed())
                                .min(Duration::from_secs(60))
                        })
                        .min()
                        .unwrap_or_default();
                    let Ok((guard, _)) = cv.wait_timeout(p, wait) else {
                        return;
                    };
                    p = guard;
                    if !p.closing {
                        let _ = p.reap(Instant::now());
                    }
                }
                p.running = false;
            })?;
        pool.running = true;
        Ok(())
    }

    /// Document symbols are opportunistic and never start or refresh a server.
    pub fn query(
        &self,
        root: &Path,
        scope: &str,
        language: LspLanguageId,
        rel: &str,
        position: (u32, u32),
        query: Query,
    ) -> Result<Option<Value>> {
        let root = root.canonicalize()?;
        let fd = directory(&root)?;
        let mut policy = IndexPolicy::new(&fd)?;
        if !policy.allows(&root, rel) || !fs_walk::verify_regular_nofollow(&fd, rel) {
            return Err(Error::Denied);
        }
        let mut pool = self.0.0.lock().map_err(|_| Error::Stopped)?;
        let warm_only = matches!(query, Query::DocumentSymbols);
        let identity = crate::platform::secure_temp_dir::file_id(&fd)?;
        if let Some(i) = pool
            .live
            .iter()
            .position(|s| s.root == root && s.identity != identity)
        {
            pool.evict(i)?;
            return Err(Error::Stale);
        }
        let mut index = pool
            .live
            .iter()
            .position(|s| s.root == root && s.language == language);
        if index.is_none() && warm_only {
            return Ok(None);
        }
        let mut manifest = None;
        if language == LspLanguageId::Rust {
            // rel was validated component by component. Never search above the grant.
            for dir in Path::new(rel).ancestors().skip(1) {
                use nix::{errno::Errno, fcntl::AtFlags, sys::stat::fstatat};
                let parent = crate::scm::open_dir_nofollow(&root.join(dir))?;
                if matches!(
                    fstatat(&parent, "Cargo.toml", AtFlags::AT_SYMLINK_NOFOLLOW),
                    Err(Errno::ENOENT)
                ) {
                    continue;
                }
                let candidate = dir.join("Cargo.toml");
                let name = candidate.to_str().ok_or(Error::Invalid)?;
                if !policy.allows(&root, name) || !fs_walk::verify_regular_nofollow(&fd, name) {
                    return Err(Error::Denied);
                }
                manifest = Some(root.join(candidate));
                break;
            }
            if let Some(i) = index
                && pool.live[i].manifest != manifest
            {
                if warm_only {
                    return Ok(None);
                }
                pool.evict(i)?;
                index = None;
            }
        }
        let path = root.join(rel);
        let parent = crate::scm::open_dir_nofollow(path.parent().ok_or(Error::Invalid)?)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Error::Invalid)?;
        let meta = path.symlink_metadata()?;
        let text =
            fs_walk::read_regular_utf8_nofollow(&parent, name, 256 * 1024).ok_or(Error::Denied)?;
        let url = uri(&path)?;
        let mut s = if let Some(i) = index {
            pool.live.remove(i)
        } else {
            pool.failed
                .retain(|(_, _, at)| at.elapsed() < Duration::from_secs(60));
            if pool
                .failed
                .iter()
                .any(|&(id, lang, _)| id == identity && lang == language)
            {
                return Ok(None);
            }
            let Some(cmd) = command(&root, language)? else {
                return Ok(None);
            };
            if pool.live.len() >= MAX_LIVE_LSPS {
                pool.evict(0)?;
            }
            match Server::start(&root, identity, language, manifest, cmd) {
                Ok(server) => server,
                Err(Error::Invalid | Error::Io(_) | Error::Timeout | Error::Eof) => {
                    pool.failed.push((identity, language, Instant::now()));
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
        };
        self.timer(&mut pool)?;
        s.flush(&pool.db)?;
        let end = Instant::now() + Duration::from_secs(if warm_only { 2 } else { 15 });
        s.rpc.notify("textDocument/didOpen",json!({"textDocument":{"uri":url,"languageId":document_language(language,rel),"version":1,"text":text}}),end)?;
        let doc = json!({"uri":url});
        let mut params = json!({"textDocument":doc});
        if !warm_only {
            params["position"] = json!({"line":position.0,"character":position.1});
        }
        let method = match query {
            Query::Hover => "hover",
            Query::Definition => "definition",
            Query::References | Query::ReferencesOnly => {
                params["context"] = json!({"includeDeclaration":matches!(query,Query::References)});
                "references"
            }
            Query::DocumentSymbols => "documentSymbol",
        };
        // Keep didOpen and the warm process across transient indexing races.
        let method = format!("textDocument/{method}");
        let mut result = None;
        for attempt in 0..=3 {
            match s.rpc.request(&method, &params, end)? {
                Reply::Result(value) => {
                    result = Some(value);
                    break;
                }
                Reply::ContentModified | Reply::ServerCancelled => {
                    let delay = Duration::from_millis(40 << attempt);
                    if attempt == 3 || Instant::now() + delay >= end {
                        break;
                    }
                    std::thread::sleep(delay);
                }
            }
        }
        s.rpc
            .notify("textDocument/didClose", json!({"textDocument":doc}), end)?;
        if warm_only {
            if let Some(value) = &result {
                s.pending = SymbolRow::from_lsp(scope, rel, &meta, value)?;
            }
            pool.live.insert(index.ok_or(Error::Stale)?, s);
        } else {
            s.used = Instant::now();
            pool.live.push(s);
        }
        Ok(result)
    }
}
impl Drop for LspMuxHost {
    fn drop(&mut self) {
        {
            let mut p = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
            p.closing = true;
            self.0.1.notify_all();
            while !p.live.is_empty() {
                let _ = p.evict(0);
            }
        }
        OWNED.store(false, Ordering::Release);
    }
}

pub(crate) fn local_path(uri: &str, root: &Path) -> Option<String> {
    let mut raw = uri.strip_prefix("file://")?.bytes();
    let mut path = vec![];
    while let Some(b) = raw.next() {
        path.push(if b == b'%' {
            let pair = [raw.next()?, raw.next()?];
            u8::from_str_radix(std::str::from_utf8(&pair).ok()?, 16).ok()?
        } else {
            b
        });
    }
    let path = PathBuf::from(String::from_utf8(path).ok()?);
    let rel = path.strip_prefix(root).ok()?.to_str()?;
    rel.split('/')
        .all(|p| !matches!(p, "" | ".." | "."))
        .then(|| rel.into())
}
