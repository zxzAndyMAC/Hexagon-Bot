//! Immutable indexes scoped by store and workspace. Never hold their lock across an exec.
use super::*;
use crate::auth::workspace;
use hex_core::user_hooks::{HookIndex, HookScope, OnFailure, UserToolHookSpec};
use hex_protocol::{
    UserHookEvent as Event, UserHookFailurePolicy as Failure, UserHookScope as Scope,
    UserToolHookSpec as Spec,
};
use nix::fcntl::{OFlag, open, openat};
use nix::sys::stat::Mode;
use rusqlite::{Connection, OptionalExtension};
use std::{collections::HashMap, fs::File, io::Read, os::unix::fs::MetadataExt};

pub(crate) const CONFIG: &str = ".hexagon/hooks.json";
pub(crate) type Pin = (u64, u64, String);

pub(crate) fn read(path: &Path) -> Result<(Pin, Vec<u8>)> {
    let dir = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let root = open(path, dir, Mode::empty()).map_err(|_| Error::Denied)?;
    let parent = openat(&root, ".hexagon", dir, Mode::empty()).map_err(|_| Error::Denied)?;
    let fd = openat(
        &parent,
        "hooks.json",
        OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| Error::Denied)?;
    let file = File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Error::Denied);
    }
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(Error::Denied);
    }
    Ok((
        (meta.dev(), meta.ino(), hex_core::sha256(&bytes).to_hex()),
        bytes,
    ))
}

pub(crate) fn compile(s: &Spec) -> Result<UserToolHookSpec> {
    let mut spec = UserToolHookSpec::new(
        &s.hook_id,
        match s.event {
            Event::PreToolUse => HookEvent::PreToolUse,
            Event::PostToolUse => HookEvent::PostToolUse,
        },
        &s.command,
    );
    spec.scope = match s.scope {
        Scope::UserGlobal => HookScope::UserGlobal,
        Scope::Workspace { .. } => HookScope::Workspace,
    };
    spec.tool_matcher_glob = s.tool_matcher_glob.clone();
    spec.path_matcher_glob = s.path_matcher_glob.clone();
    spec.args = s.args.clone();
    spec.timeout_ms = s.timeout_ms;
    spec.enabled = s.enabled;
    spec.on_failure = match s.on_failure {
        Failure::FailOpen => OnFailure::FailOpen,
        Failure::FailClosed => OnFailure::FailClosed,
    };
    spec.run_async = s.run_async;
    spec.expected_digest = s
        .expected_digest
        .as_ref()
        .map(|d| d.as_str().parse().map_err(|_| Error::Invalid))
        .transpose()?;
    Ok(spec)
}

type Scopes = HashMap<(Option<WorkspaceScopeId>, Option<String>), Arc<HookIndex>>;
static INDEXES: RwLock<std::collections::BTreeMap<PathBuf, Scopes>> =
    RwLock::new(std::collections::BTreeMap::new());

pub(crate) fn load(db: &Connection) -> Result<Scopes> {
    let mut grouped: HashMap<_, Vec<_>> = HashMap::new();
    let mut stmt =
        db.prepare("SELECT scope,spec_json FROM user_hooks WHERE enabled=1 ORDER BY hook_id")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (source, body) = row?;
        let s: Spec = serde_json::from_str(&body).map_err(|_| Error::Invalid)?;
        let key = match &s.scope {
            Scope::UserGlobal if source == "user_global" => (None, None),
            Scope::Workspace { workspace_scope_id } => {
                let gen_id = if source == "workspace" {
                    None
                } else {
                    Some(
                        source
                            .strip_prefix("workspace_ui:")
                            .ok_or(Error::Denied)?
                            .to_owned(),
                    )
                };
                (Some(workspace_scope_id.clone()), gen_id)
            }
            _ => return Err(Error::Denied),
        };
        grouped.entry(key).or_default().push(compile(&s)?);
    }
    grouped
        .into_iter()
        .map(|(key, specs)| {
            Ok((
                key,
                Arc::new(HookIndex::compile(specs).map_err(|_| Error::Invalid)?),
            ))
        })
        .collect()
}

pub(crate) fn install(db: &Connection, index: Scopes) -> Result<()> {
    let path = PathBuf::from(db.path().ok_or(Error::Invalid)?);
    let mut all = INDEXES.write().map_err(|_| Error::Stopped)?;
    if index.is_empty() {
        all.remove(&path);
    } else {
        all.insert(path, index);
    }
    HAS_HOOKS.store(!all.is_empty() || CUSTOM.get().is_some(), Ordering::Relaxed);
    Ok(())
}

pub(super) fn indexes(store: &Store, req: &HookEvalRequest) -> Result<Vec<Arc<HookIndex>>> {
    let store_path = store.actor().db_path().to_owned();
    let scope = req.workspace_scope_id.clone();
    let root = req.workspace_path.clone();
    // Read on the same actor that publishes committed replacements, so a new
    // approval can never validate a previous snapshot's commands.
    store.actor().call(move |db| {
        let all = INDEXES.read().map_err(|_| Error::Stopped)?;
        let Some(index) = all.get(&store_path) else {
            return Ok(vec![]);
        };
        let mut selected: Vec<_> = index.get(&(None, None)).cloned().into_iter().collect();
        let Some(id) = scope else { return Ok(selected) };
        let generation = workspace::generation(db, &id)?;
        let pinned = index.get(&(Some(id.clone()), None)).cloned();
        let manual = index
            .get(&(Some(id.clone()), Some(generation.clone())))
            .cloned();
        drop(all);
        if pinned.is_some() || manual.is_some() {
            let path = root.ok_or(Error::Denied)?;
            if !workspace::selected(db, &id, &generation, &workspace::fingerprint(&path)?)? {
                return Err(Error::Denied);
            }
            if pinned.is_some() && !trusted(db, &id, read(&path).ok().map(|(pin, _)| pin).as_ref())?
            {
                return Err(Error::Denied);
            }
            selected.extend(pinned);
            selected.extend(manual);
        }
        Ok(selected)
    })
}

pub(crate) fn trusted(db: &Connection, id: &WorkspaceScopeId, pin: Option<&Pin>) -> Result<bool> {
    let generation = workspace::generation(db, id)?;
    let approved: Option<Pin> = db
        .query_row(
            "SELECT dev,ino,sha256 FROM hook_workspace_approvals
         WHERE workspace_scope_id=? AND rel_path=? AND status='approved' AND generation=?",
            [id.as_str(), CONFIG, &generation],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get(2)?,
                ))
            },
        )
        .optional()?;
    let Some(expected) = approved else {
        return Ok(false);
    };
    if pin == Some(&expected) {
        return Ok(true);
    }
    db.execute(
        "UPDATE hook_workspace_approvals SET status='stale_digest'
         WHERE workspace_scope_id=? AND rel_path=? AND status='approved' AND generation=?",
        [id.as_str(), CONFIG, &generation],
    )?;
    Ok(false)
}

pub(crate) fn paths<'a>(v: &'a serde_json::Value, out: &mut Vec<Option<&'a str>>) {
    use serde_json::Value;
    match v {
        Value::Object(map) => {
            for (k, item) in map {
                if matches!(
                    k.as_str(),
                    "path"
                        | "rel_path"
                        | "rel_dir"
                        | "cwd_rel"
                        | "file_path"
                        | "filePath"
                        | "DirectoryPath"
                        | "AbsolutePath"
                        | "TargetFile"
                        | "SearchPath"
                        | "SearchDirectory"
                ) && let Some(path) = item.as_str()
                    && !matches!(path, "." | "./")
                {
                    out.push(Some(path));
                }
                paths(item, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                paths(item, out)
            }
        }
        _ => {}
    }
}
