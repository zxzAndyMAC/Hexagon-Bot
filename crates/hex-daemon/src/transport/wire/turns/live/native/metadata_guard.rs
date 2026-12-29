//! Post-turn detection only. Vendor sandboxes, callback denial and human pins remain mandatory.
use super::*;
use crate::hooks::registry;
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, fstatat},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
};
use w3_work::files::Root;

const MAX_FILES: usize = 256;
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
const FLAGS: OFlag = OFlag::O_CLOEXEC
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK);
#[derive(Default)]
enum SnapshotStatus {
    #[default]
    Incomplete,
    Complete,
}
#[derive(Default)]
pub(super) struct Snapshot {
    files: BTreeMap<String, registry::Pin>,
    status: SnapshotStatus,
    bytes: u64,
    dirs: BTreeMap<String, (u64, u64)>,
}

impl Snapshot {
    pub(super) fn capture(root: &Root) -> Self {
        let mut s = Self::default();
        if s.scan(root).is_ok() {
            s.status = SnapshotStatus::Complete;
        }
        s
    }

    fn scan(&mut self, root: &Root) -> Result<()> {
        let base = root.dir(None)?;
        for name in [".hexagon", ".mcp.json"] {
            match fstatat(&base, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
                Err(Errno::ENOENT) => continue,
                Err(_) => return Err(Error::Denied),
                Ok(_) => self.visit(&base, name, name.to_owned(), 0)?,
            }
        }
        root.dir(None).map(drop)
    }

    fn visit(&mut self, parent: &File, name: &str, path: String, depth: usize) -> Result<()> {
        require(depth <= 32 && path.len() <= 4096)?;
        let mut file =
            File::from(openat(parent, name, FLAGS, Mode::empty()).map_err(|_| Error::Denied)?);
        let m = file.metadata()?;
        if m.is_dir() {
            require(self.dirs.len() < MAX_FILES && path != ".mcp.json")?;
            self.dirs.insert(path.clone(), (m.dev(), m.ino()));
            let mut dir = Dir::openat(&file, ".", FLAGS | OFlag::O_DIRECTORY, Mode::empty())
                .map_err(|_| Error::Denied)?;
            for item in dir.iter() {
                let item = item.map_err(|_| Error::Denied)?;
                let child = item.file_name().to_str().map_err(|_| Error::Denied)?;
                if !matches!(child, "." | "..") {
                    self.visit(&file, child, format!("{path}/{child}"), depth + 1)?;
                }
            }
        } else {
            require(
                m.is_file()
                    && m.nlink() == 1
                    && path != ".hexagon"
                    && self.files.len() < MAX_FILES
                    && m.len() <= MAX_TOTAL_BYTES - self.bytes,
            )?;
            let mut hash = core::Sha256::new();
            let mut left = m.len();
            let mut buf = [0u8; 8192];
            while left > 0 {
                let len = left.min(buf.len() as u64) as usize;
                file.read_exact(&mut buf[..len])?;
                hash.update(&buf[..len]);
                left -= len as u64;
            }
            self.bytes += m.len();
            self.files
                .insert(path, (m.dev(), m.ino(), hash.finalize().to_hex()));
        }
        let live =
            fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
        let end = file.metadata()?;
        require(
            live.st_dev as u64 == m.dev()
                && live.st_ino == m.ino()
                && m.len() == end.len()
                && m.modified()? == end.modified()?,
        )
    }

    pub(super) fn reconcile(self, run: &NativeRun, root: &Root) -> Result<()> {
        let after = Self::capture(root);
        use SnapshotStatus::Complete;
        let incomplete = !matches!((self.status, after.status), (Complete, Complete));
        fn changed<'a, T: Eq>(
            a: &'a BTreeMap<String, T>,
            b: &'a BTreeMap<String, T>,
        ) -> impl Iterator<Item = &'a String> {
            a.keys().chain(b.keys()).filter(|p| a.get(*p) != b.get(*p))
        }
        let mut paths: BTreeSet<_> = changed(&self.files, &after.files)
            .chain(changed(&self.dirs, &after.dirs))
            .cloned()
            .collect();
        if paths.is_empty() && !incomplete {
            return Ok(());
        }
        let (scope, sid) = (root.scope.clone(), root.session.clone());
        let turn = run.lane.active.turn_id.clone();
        let started = run.lane.active.summary.started_at_ms.get() as i64;
        let store = &run.rt.store;
        let _boundary = store.mcp.boundary.write().map_err(|_| Error::Stopped)?;
        let (generation, binding_generation) = (root.generation.clone(), run.binding.generation);
        let ids = store.db.write(move |db| {
            let id = scope.as_str();
            if !incomplete && workspace::generation(db, &scope).ok().as_ref() == Some(&generation) {
                for receipt in tools::approval_broker::settled_receipts_for_turn(db, &sid, &turn)? {
                    let Some(exact) = approved_skill_targets(&receipt, binding_generation) else { continue };
                    for path in exact.split(", ") {
                        if !after.files.contains_key(path) { continue; }
                        paths.remove(path);
                        for dir in Path::new(path).ancestors().skip(1).filter_map(Path::to_str) {
                            if !self.dirs.contains_key(dir) && after.dirs.contains_key(dir) {
                                paths.remove(dir);
                            }
                        }
                    }
                }
            }
            // An approval attests only the exact inode and digest, never a path alone.
            for (table, path) in [
                ("hook_workspace_approvals", registry::CONFIG),
                ("mcp_workspace_approvals", ".mcp.json"),
            ] {
                let sql = format!("SELECT EXISTS(SELECT 1 FROM {table}
                    WHERE workspace_scope_id=? AND rel_path=? AND status='approved'
                    AND approval_receipt_id IS NOT NULL AND approved_at_ms>=? AND dev=? AND ino=? AND sha256=?)");
                if !incomplete && let Some((dev, ino, sha)) = after.files.get(path)
                    && db.query_row(&sql, rusqlite::params![id, path, started, *dev as i64, *ino as i64, sha],
                        |r| r.get::<_, bool>(0))? {
                    paths.remove(path);
                }
            }
            if paths.is_empty() && !incomplete { return Ok(Vec::new()); }
            let red = core::SecretRedactor::new();
            let changed: Vec<_> = paths.iter().map(|p| red.redact_for_diagnostic(p)).collect();
            let audit = json(&serde_json::json!({
                "workspace":scope,"session":sid,"turn":turn,"incomplete":incomplete,"paths":changed
            }))?;
            db.execute("INSERT INTO wire_records(kind,id,body) VALUES('NativeMetadataReview',?,?)",
                rusqlite::params![fresh(), audit])?;
            let mut session = SessionSummary::get(db, &sid)?;
            let reason = if incomplete { "integrity scan incomplete" } else { "unexpected file changes" };
            sessions::append(db, &mut session, TimelineEntryKind::SystemNotice {
                code: None, severity: NoticeSeverity::Alert,
                message: format!("Review workspace metadata before continuing ({reason}). Check .hexagon and MCP configuration, then verify Skill and Hook approvals."),
            })?;
            if workspace::generation(db, &scope).ok().as_ref() != Some(&generation) {
                return Ok(Vec::new());
            }
            let ids = db.prepare("SELECT server_id FROM mcp_servers
                WHERE workspace_scope_id=? AND server_id LIKE 'ws-%'")?
                .query_map([id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            registry::trusted(db, &scope, after.files.get(registry::CONFIG))?;
            if paths.contains(".mcp.json") || (incomplete && !after.files.contains_key(".mcp.json")) {
                db.execute("UPDATE mcp_workspace_approvals SET status='stale_digest'
                    WHERE workspace_scope_id=? AND status='approved'", [id])?;
                db.execute("UPDATE mcp_servers SET enabled=0, revocation_epoch=revocation_epoch+1
                    WHERE workspace_scope_id=? AND server_id LIKE 'ws-%' AND enabled=1", [id])?;
            }
            // Skills are reread every turn. Remove only the workspace auto-refresh exemption.
            db.execute("UPDATE wire_records SET body=json_remove(body,'$.had_lifecycle_hook')
                WHERE kind='Binding' AND json_extract(body,'$.scope.workspace_scope_id')=?
                AND COALESCE(json_extract(body,'$.created'),0)=0", [id])?;
            registry::install(db, registry::load(db)?)?;
            Ok(ids)
        })?;
        run.rt.changes.notify();
        for id in ids {
            store.mcp.invalidate_external(&id)?;
        }
        Ok(())
    }
}
