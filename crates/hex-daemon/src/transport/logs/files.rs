//! Resolve every managed component relative to an already-open parent.
//! No path input from an RPC is ever passed to open/unlink without validation.
use super::*;
use crate::transport::wire::{safe, sessions::scope_id};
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
fn scan(dir: File, scope: Option<WorkspaceScopeId>, list: &mut Vec<Segment>) -> Result<()> {
    let parent = Arc::new(dir);
    for name in names(&parent)? {
        if name != CURRENT
            && !name
                .strip_prefix("part-")
                .and_then(|x| x.strip_suffix(".jsonl"))
                .is_some_and(|id| {
                    Uuid::try_parse(id)
                        .is_ok_and(|v| v.get_version_num() == 7 && v.to_string() == id)
                })
        {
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
impl Logs {
    pub(super) fn reopen(&self) -> Result<()> {
        if self.path.join("logs").symlink_metadata().is_ok() {
            trim(self.list()?, 0, None)?;
        }
        Ok(())
    }
    fn list(&self) -> Result<Vec<Segment>> {
        let root = sub(&self.base, "logs")?;
        let mut list = vec![];
        scan(sub(&root, "global")?, None, &mut list)?;
        let ws = sub(&root, "workspaces")?;
        for name in names(&ws)? {
            let id = WorkspaceScopeId::new(&name);
            if scope_id(&id).is_ok() {
                scan(sub(&ws, &name)?, Some(id), &mut list)?;
            }
        }
        list.sort_by_key(|s| s.modified);
        Ok(list)
    }
    pub(super) fn write(&self, row: Line, scope: Option<&WorkspaceScopeId>) -> Result<()> {
        let bytes = row.encode()?;
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        if !self.enabled() && matches!(row.level, Level::Debug) {
            return Ok(());
        }
        let root = sub(&self.base, "logs")?;
        let dir = match scope {
            Some(id) => {
                scope_id(id)?;
                sub(&sub(&root, "workspaces")?, id.as_str())?
            }
            None => sub(&root, "global")?,
        };
        let mut list = self.list()?;
        if let Some(seg) = list
            .iter_mut()
            .find(|s| s.scope.as_ref() == scope && s.name == CURRENT)
            && seg.len + bytes.len() as u64 > SEGMENT
        {
            let name = format!("part-{}.jsonl", Uuid::now_v7());
            nix::fcntl::renameat(&dir, CURRENT, &dir, name.as_str()).map_err(|_| Error::Denied)?;
            seg.name = name;
        }
        trim(list, bytes.len() as u64, scope)?;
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
        for (id, (len, file_count)) in by_scope {
            workspaces.push(WorkspaceDebugLogUsage {
                display_name: id[..12].to_string(),
                workspace_scope_id: id.into(),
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
    pub(in crate::transport) fn clear(
        &self,
        filter: Option<WorkspaceScopeId>,
    ) -> Result<CommandResponse> {
        if let Some(id) = &filter {
            scope_id(id)?;
        }
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        let mut freed = 0;
        for seg in self.list()?.iter().filter(|s| s.selected(&filter)) {
            seg.unlink()?;
            freed += seg.len;
        }
        Ok(CommandResponse::DebugLogsCleared {
            freed_bytes: safe(freed)?,
        })
    }
    pub(in crate::transport) fn export(
        &self,
        filter: Option<WorkspaceScopeId>,
    ) -> Result<CommandResponse> {
        if let Some(id) = &filter {
            scope_id(id)?;
        }
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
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
fn trim(list: Vec<Segment>, extra: u64, scope: Option<&WorkspaceScopeId>) -> Result<()> {
    let mut size = list.iter().map(|s| s.len).sum::<u64>() + extra;
    let mut count = list.len()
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
    Ok(())
}
