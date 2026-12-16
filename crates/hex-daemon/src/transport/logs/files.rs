//! Resolve every managed component relative to an already-open parent.
//! No path input from an RPC is ever passed to open/unlink without validation.
use super::*;
use crate::auth::workspace;
use crate::transport::wire::safe;
use hex_protocol::*;
use nix::{
    dir::Dir,
    unistd::{UnlinkatFlags, unlinkat},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read},
    time::SystemTime,
};

const CAP: u64 = 50_000_000;
const FILES: usize = 7;
const SEGMENT: u64 = 8 * 1024 * 1024;
const CURRENT: &str = "current.jsonl";

fn names(dir: &File) -> Result<Vec<String>> {
    let mut reader = Dir::openat(
        dir,
        ".",
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| Error::Denied)?;
    let mut names = vec![];
    for entry in reader.iter() {
        let item = entry.map_err(|_| Error::Denied)?;
        let name = item.file_name().to_str().map_err(|_| Error::Invalid)?;
        if !matches!(name, "." | "..") {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}
struct Segment {
    parent: Arc<File>,
    name: String,
    scope: Option<WorkspaceScopeId>,
    len: u64,
    modified: SystemTime,
}
impl Segment {
    fn unlink(&self) -> Result<()> {
        file(&self.parent, &self.name, OFlag::O_RDONLY)?;
        unlinkat(
            self.parent.as_ref(),
            self.name.as_str(),
            UnlinkatFlags::NoRemoveDir,
        )
        .map_err(|_| Error::Denied)
    }
    fn selected(&self, filter: &Option<WorkspaceScopeId>) -> bool {
        filter.is_none() || filter == &self.scope
    }
}
fn managed(name: &str) -> bool {
    name == CURRENT || numbered(name, "part-")
}
fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|x| x.strip_suffix(".jsonl"))
        .is_some_and(|id| {
            Uuid::try_parse(id).is_ok_and(|v| v.get_version_num() == 7 && v.to_string() == id)
        })
}

#[derive(Default)]
struct Reserve {
    bytes: u64,
    files: usize,
}
impl Reserve {
    // Only the physical rotation budget includes inactive partitions.
    // No open/read of a file, no per-scope accounting or deletion.
    fn charge(&mut self, dir: &File, select: impl Fn(&str) -> bool) -> Result<()> {
        for name in names(dir)?.into_iter().filter(|s| select(s)) {
            let meta = nix::sys::stat::fstatat(
                dir,
                name.as_str(),
                nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
            )
            .map_err(|_| Error::Denied)?;
            self.bytes = self
                .bytes
                .saturating_add(meta.st_size.try_into().map_err(|_| Error::Denied)?);
            self.files += 1;
        }
        Ok(())
    }
}

fn scan(dir: File, scope: Option<WorkspaceScopeId>, list: &mut Vec<Segment>) -> Result<()> {
    let parent = Arc::new(dir);
    for name in names(&parent)? {
        if !managed(&name) {
            continue;
        }
        let meta = file(&parent, &name, OFlag::O_RDONLY)?.metadata()?;
        list.push(Segment {
            parent: parent.clone(),
            name,
            scope: scope.clone(),
            len: meta.len(),
            modified: meta.modified()?,
        });
    }
    Ok(())
}
// Old dispatch records have no binding generation. Even if their session
// still exists, a new grant must never retroactively authorize them. Move
// the whole mixed segment atomically, before the first trim or RPC. Never
// rewrite history or trust a partial/unknown row as proof of global scope.
fn quarantine_legacy(global: &File) -> Result<()> {
    for name in names(global)?.into_iter().filter(|n| managed(n)) {
        let input = file(global, &name, OFlag::O_RDONLY)?;
        let mut left = input.metadata()?.len();
        let mut input = BufReader::new(input);
        let mut buf = Vec::new();
        while left > 0 && left <= SEGMENT {
            buf.clear();
            let n = (&mut input).take(4096).read_until(b'\n', &mut buf)?;
            if buf.last() != Some(&b'\n')
                || !serde_json::from_slice::<Line>(&buf)
                    .is_ok_and(|row| !matches!(row.component, Component::Dispatch))
            {
                break;
            }
            left = left.checked_sub(n as u64).ok_or(Error::Denied)?;
        }
        if left > 0 {
            let archive = format!("legacy-{}.jsonl", Uuid::now_v7());
            nix::fcntl::renameat(global, name.as_str(), global, archive.as_str())
                .map_err(|_| Error::Denied)?;
        }
    }
    Ok(())
}
impl Logs {
    pub(super) fn reopen(&self) -> Result<()> {
        match self.path.join("logs").symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        quarantine_legacy(&sub(&sub(&self.base, "logs")?, "global")?)?;
        let mut reserve = Reserve::default();
        trim(self.inventory(Some(&mut reserve))?, 0, None, reserve)
    }
    fn list(&self) -> Result<Vec<Segment>> {
        self.inventory(None)
    }
    fn inventory(&self, mut reserve: Option<&mut Reserve>) -> Result<Vec<Segment>> {
        let root = sub(&self.base, "logs")?;
        let allowed = self.store.db.call(|db| workspace::list(db))?;
        let mut list = vec![];
        let global = sub(&root, "global")?;
        if let Some(budget) = reserve.as_deref_mut() {
            budget.charge(&global, |name| numbered(name, "legacy-"))?;
        }
        scan(global, None, &mut list)?;
        let ws = sub(&root, "workspaces")?;
        for name in names(&ws)? {
            let id = WorkspaceScopeId::new(&name);
            if workspace::describe(&name).is_ok() {
                // Validate the directory itself even when inactive. Never
                // open archived content through status, trim or an all-filter.
                let dir = sub(&ws, &name)?;
                if allowed.iter().any(|w| w.scope_id() == Some(&id)) {
                    scan(dir, Some(id), &mut list)?;
                } else if let Some(budget) = reserve.as_deref_mut() {
                    budget.charge(&dir, managed)?;
                }
            }
        }
        list.sort_by_key(|s| s.modified);
        Ok(list)
    }
    pub(super) fn write(&self, row: Line, source: Source<'_>) -> Result<()> {
        let bytes = row.encode()?;
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        if !self.enabled() && matches!(row.level, Level::Debug) {
            return Ok(());
        }
        let root = sub(&self.base, "logs")?;
        // Same lock order as binding_change. The native grant is tied to
        // an exact directory and generation, not the public memory hash.
        let native;
        let scope = match source {
            Source::Native(f) => {
                native = WorkspaceScopeId::new(
                    workspace::native(&self.store, f.session)?.ok_or(Error::Denied)?,
                );
                workspace::describe(native.as_str())?;
                if self.store.current(f.session, f.turn, f.bot)? != f {
                    return Err(Error::Denied);
                }
                Some(&native)
            }
            Source::Wire(Some(id)) => {
                let key = row.session_id.ok_or(Error::Denied)?.to_string();
                let scope = id.clone();
                self.store
                    .db
                    .call(move |db| workspace::check_session(db, &key, &scope))?;
                Some(id)
            }
            Source::Wire(None) => None,
        };
        let dir = match scope {
            Some(id) => sub(&sub(&root, "workspaces")?, id.as_str())?,
            None => sub(&root, "global")?,
        };
        let mut reserve = Reserve::default();
        let mut list = self.inventory(Some(&mut reserve))?;
        if let Some(seg) = list
            .iter_mut()
            .find(|s| s.scope.as_ref() == scope && s.name == CURRENT)
            && seg.len + bytes.len() as u64 > SEGMENT
        {
            let name = format!("part-{}.jsonl", Uuid::now_v7());
            nix::fcntl::renameat(&dir, CURRENT, &dir, name.as_str()).map_err(|_| Error::Denied)?;
            seg.name = name;
        }
        trim(list, bytes.len() as u64, scope, reserve)?;
        file(
            &dir,
            CURRENT,
            OFlag::O_WRONLY | OFlag::O_APPEND | OFlag::O_CREAT,
        )?
        .write_all(&bytes)?;
        Ok(())
    }
    pub(in crate::transport) fn status(&self) -> Result<DebugLogStatus> {
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        let mut global = 0;
        let mut total = 0;
        let mut by_scope = BTreeMap::<String, (u64, u32)>::new();
        for seg in self.list()? {
            total += seg.len;
            if let Some(id) = seg.scope {
                let item = by_scope.entry(id.into_inner()).or_default();
                item.0 += seg.len;
                item.1 += 1;
            } else {
                global += seg.len;
            }
        }
        let mut workspaces = vec![];
        let mut labels = self.store.db.call(|db| workspace::labels(db))?;
        for (id, (len, file_count)) in by_scope {
            let display_name = labels.remove(&id).ok_or(Error::Denied)?;
            let scope = WorkspaceScopeId::new(id);
            workspaces.push(WorkspaceDebugLogUsage {
                display_name,
                workspace_scope_id: scope,
                bytes: safe(len)?,
                file_count,
            });
        }
        Ok(DebugLogStatus {
            enabled: self.enabled(),
            total_bytes: safe(total)?,
            max_bytes: safe(CAP)?,
            global_bytes: safe(global)?,
            workspaces,
        })
    }
    pub(in crate::transport) fn toggle(
        &self,
        store: &crate::transport::Store,
        enabled: bool,
    ) -> Result<CommandResponse> {
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        store.db.write(move |db| {
            db.execute(
                "INSERT OR REPLACE INTO wire_settings VALUES(1,?)",
                [enabled],
            )?;
            Ok(())
        })?;
        self.enabled.store(enabled, Ordering::Release);
        Ok(CommandResponse::DebugLoggingUpdated { enabled })
    }
    pub(in crate::transport) fn clear_stats(
        &self,
        filter: Option<WorkspaceScopeId>,
    ) -> Result<(u64, u32)> {
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        if let Some(id) = filter.clone() {
            self.store.db.call(move |db| workspace::current(db, &id))?;
        }
        let (mut freed, mut removed) = (0u64, 0u32);
        for seg in self.list()?.iter().filter(|s| s.selected(&filter)) {
            seg.unlink()?;
            freed = freed.saturating_add(seg.len);
            removed = removed.saturating_add(1);
        }
        Ok((freed, removed))
    }
    pub(in crate::transport) fn clear(
        &self,
        filter: Option<WorkspaceScopeId>,
    ) -> Result<CommandResponse> {
        let (freed, _) = self.clear_stats(filter)?;
        Ok(CommandResponse::DebugLogsCleared {
            freed_bytes: safe(freed)?,
        })
    }
    pub(in crate::transport) fn export(
        &self,
        filter: Option<WorkspaceScopeId>,
    ) -> Result<CommandResponse> {
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        if let Some(id) = filter.clone() {
            self.store.db.call(move |db| workspace::current(db, &id))?;
        }
        let list = self.list()?;
        let exports = sub(&self.base, "exports")?;
        let name = format!("diagnostics-{}.jsonl", Uuid::now_v7());
        let mut out = file(
            &exports,
            &name,
            OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_WRONLY,
        )?;
        let result = (|| {
            let mut total = 0;
            for seg in list.iter().filter(|s| s.selected(&filter)) {
                let mut input = BufReader::new(file(&seg.parent, &seg.name, OFlag::O_RDONLY)?);
                let mut buf = vec![];
                let mut read = 0;
                while read < seg.len {
                    buf.clear();
                    let n = (&mut input).take(4096).read_until(b'\n', &mut buf)?;
                    if n == 0 || buf.last() != Some(&b'\n') {
                        return Err(Error::Denied);
                    }
                    read += n as u64;
                    // Reconstruct from the closed schema. Reject unknown fields, forged
                    // extra lines, opaque data or a redaction finding; never copy raw bytes.
                    let line: Line = serde_json::from_slice(&buf).map_err(|_| Error::Denied)?;
                    // Deserializing a UUID normalizes case and separators. Inspect
                    // the original bytes too, before canonicalizing for export.
                    hex_core::SecretRedactor::new()
                        .inspect_bytes(&buf)
                        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                    if seg.scope.is_none() && matches!(line.component, Component::Dispatch) {
                        return Err(Error::Denied);
                    }
                    let bytes = line.encode()?;
                    total += bytes.len() as u64;
                    if total > CAP {
                        return Err(Error::Denied);
                    }
                    out.write_all(&bytes)?;
                }
            }
            out.sync_all()?;
            Ok(CommandResponse::DebugBundleExported {
                archive_path: self
                    .path
                    .join("exports")
                    .join(&name)
                    .to_str()
                    .ok_or(Error::Denied)?
                    .into(),
                bytes: safe(total)?,
                redacted: true,
            })
        })();
        if result.is_err() {
            let _ = unlinkat(&exports, name.as_str(), UnlinkatFlags::NoRemoveDir);
        }
        result
    }
}
fn trim(
    list: Vec<Segment>,
    extra: u64,
    scope: Option<&WorkspaceScopeId>,
    reserve: Reserve,
) -> Result<()> {
    if extra > 0 && (reserve.files >= FILES || reserve.bytes.saturating_add(extra) > CAP) {
        return Err(Error::Denied);
    }
    let mut size = list
        .iter()
        .fold(reserve.bytes.saturating_add(extra), |n, s| {
            n.saturating_add(s.len)
        });
    let mut count = reserve.files
        + list.len()
        + usize::from(
            extra > 0
                && !list
                    .iter()
                    .any(|s| s.scope.as_ref() == scope && s.name == CURRENT),
        );
    for seg in list {
        if count <= FILES && size <= CAP {
            break;
        }
        if extra > 0 && seg.scope.as_ref() == scope && seg.name == CURRENT {
            continue;
        }
        seg.unlink()?;
        size -= seg.len;
        count -= 1;
    }
    if extra > 0 && (count > FILES || size > CAP) {
        return Err(Error::Denied);
    }
    Ok(())
}
