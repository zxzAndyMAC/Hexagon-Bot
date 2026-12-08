use super::{file_revision, EffectReceipt, NativeEffect};
use crate::tools::{agent_readable_repo_path, host, FsRead, ToolContext};
use std::path::Path;

/// R06 / ADR 0097. An unplaced or unverifiable successful read makes the whole
/// set unknown. Otherwise removing an uncovered path could newly qualify advice.
pub(crate) fn repository_read_paths(db: &crate::db::Db, ctx: &ToolContext) -> Option<Vec<String>> {
    use std::collections::BTreeMap;
    let version = || {
        db.conn()
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .ok()
    };
    let before = version()?;
    let root = ctx.activation_root_turn_id?;
    if !active_parent(db, ctx, root)? {
        return None;
    }
    // The result ledger also witnesses completed reads. A moved, deleted or
    // downgraded action cannot silently remove an uncovered file from the set.
    let inconsistent: bool = db.conn().query_row(
        "WITH reads AS (
             SELECT e.*, coalesce(json_extract(e.payload,'$.repository_read_witness'),e.payload) AS witness
             FROM events e WHERE e.project_id=?1 AND e.agent_id=?2 AND e.stage_run_id IS ?3 AND e.root_turn_id=?4
             AND e.kind='tool_result' AND coalesce(json_extract(e.execution_facts,'$.tool'),json_extract(e.payload,'$.tool'))='fs_read')
         SELECT EXISTS(SELECT 1 FROM reads e
         LEFT JOIN tool_actions a ON a.id=e.action_id AND a.project_id=e.project_id AND a.agent_id=e.agent_id
             AND a.stage_run_id IS e.stage_run_id AND a.request_id=e.request_event_id AND a.tool='fs_read'
         LEFT JOIN events q ON q.id=e.request_event_id AND q.project_id=e.project_id AND q.agent_id=e.agent_id
             AND q.stage_run_id IS e.stage_run_id AND q.root_turn_id=e.root_turn_id AND q.turn_id=e.turn_id
             AND json_extract(q.execution_facts,'$.envelope')=1
         LEFT JOIN events t ON t.id=q.turn_id AND t.kind='turn_started' AND t.root_turn_id=q.root_turn_id
         WHERE a.id IS NULL OR q.id IS NULL OR t.id IS NULL
             OR a.state IS NOT json_extract(e.witness,'$.state')
             OR (json_type(e.witness,'$.native_effect.effect.scope')='object' AND (
                 json_extract(e.witness,'$.native_effect.effect.scope.root') IS NOT e.root_turn_id
                 OR json_extract(e.witness,'$.native_effect.effect.scope.turn') IS NOT e.turn_id
                 OR json_extract(e.witness,'$.native_effect.effect.scope.child') IS NOT json_extract(t.execution_facts,'$.subagent'))))",
        rusqlite::params![ctx.project_id, ctx.agent_id, ctx.stage_run_id, root], |r| r.get(0)).ok()?;
    if inconsistent {
        return None;
    }
    // Collect from the action ledger, not just the surviving tool_result rows.
    // Read-only child scopes do not provide work-path authority to their parent.
    let mut query = db
        .conn()
        .prepare(
            "SELECT a.id, q.root_turn_id, json_extract(t.execution_facts,'$.subagent'), a.state,
          EXISTS(SELECT 1 FROM events e WHERE e.project_id=a.project_id AND e.agent_id=a.agent_id
            AND e.stage_run_id IS a.stage_run_id AND e.root_turn_id=q.root_turn_id AND e.turn_id=q.turn_id
            AND e.request_event_id=a.request_id AND e.action_id=a.id AND e.kind='tool_result')
        FROM tool_actions a LEFT JOIN events q ON q.id=a.request_id AND q.project_id=a.project_id
        AND q.agent_id=a.agent_id AND q.stage_run_id IS a.stage_run_id AND q.kind='system'
        AND json_extract(q.execution_facts,'$.envelope')=1
        LEFT JOIN events t ON t.id=q.turn_id AND t.root_turn_id=q.root_turn_id AND t.project_id=q.project_id
            AND t.agent_id=q.agent_id AND t.stage_run_id IS q.stage_run_id AND t.kind='turn_started'
        WHERE a.project_id=?1 AND a.agent_id=?2 AND a.stage_run_id IS ?3 AND a.tool='fs_read'
        AND a.request_id>?4 ORDER BY a.rowid",
        )
        .ok()?;
    let rows = query
        .query_map(
            rusqlite::params![ctx.project_id, ctx.agent_id, ctx.stage_run_id, root],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<bool>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            },
        )
        .ok()?;
    let mut observed = BTreeMap::new();
    for row in rows {
        let (id, owner, child, state, has_result) = row.ok()?;
        if owner != Some(root) || (state == "succeeded" && !has_result) {
            return None;
        }
        if child?
            || matches!(
                state.as_str(),
                "failed" | "denied" | "pending" | "authorized"
            )
        {
            continue;
        }
        if state != "succeeded" {
            return None;
        }
        let (path, version) = bound_read(db, ctx, root, &id)?;
        // A fresh read after an edit can repair an obsolete revision. A missing
        // or malformed receipt has already stopped collection above.
        let latest = observed.entry(path).or_insert_with(|| version.clone());
        if latest.event < version.event {
            *latest = version;
        }
    }
    for (path, read) in &observed {
        if version()? != before || !read.is_current(&ctx.repo_root, path)? {
            return None;
        }
    }
    // A later file may take time to hash. Confirm the earlier file versions
    // and the DB decisions once more before returning the complete set.
    for (path, read) in &observed {
        let target = ctx.repo_root.canonicalize().ok()?.join(path);
        let file = host::open_readonly(&target).ok()?;
        if file_revision(&file.metadata().ok()?) != read.revision {
            return None;
        }
    }
    (version()? == before).then(|| observed.into_keys().collect())
}

fn active_parent(db: &crate::db::Db, ctx: &ToolContext, root: i64) -> Option<bool> {
    let registered: String = db
        .conn()
        .query_row(
            "SELECT dir FROM projects WHERE id=?1",
            [&ctx.project_id],
            |row| row.get(0),
        )
        .ok()?;
    if Path::new(&registered).canonicalize().ok()? != ctx.repo_root.canonicalize().ok()?
        || ctx.subagent.is_some()
    {
        return Some(false);
    }
    db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events t WHERE t.id=?1 AND t.root_turn_id=?2
        AND t.project_id=?3 AND t.agent_id=?4 AND t.stage_run_id IS ?5 AND t.kind='turn_started'
        AND EXISTS(SELECT 1 FROM agents g WHERE g.project_id=t.project_id AND g.id=t.agent_id
        AND g.removed_at IS NULL AND g.status='active')
        AND json_extract(t.execution_facts,'$.subagent')=0 AND NOT EXISTS(SELECT 1 FROM events f WHERE f.turn_id=t.id
        AND f.kind IN ('turn_finished','turn_failed'))
        AND NOT EXISTS(SELECT 1 FROM events a WHERE a.project_id=t.project_id AND a.agent_id=t.agent_id
        AND a.id>?2 AND (a.kind IN ('agent_activated','fastpath_dispatched') OR
            (a.kind='turn_started' AND (a.root_turn_id IS NOT ?2
              OR coalesce(json_extract(a.execution_facts,'$.role'),'') NOT IN ('child','resume')
              OR (a.id>t.id AND json_extract(a.execution_facts,'$.role')='resume'))))))",
        rusqlite::params![ctx.trigger_turn_id?,root,ctx.project_id,ctx.agent_id,ctx.stage_run_id],|r|r.get(0)).ok()
}

#[derive(Clone)]
struct ObservedRead {
    event: i64,
    digest: String,
    revision: Option<String>,
}

impl ObservedRead {
    fn is_current(&self, root: &Path, path: &str) -> Option<bool> {
        let revision = self.revision.as_ref()?;
        let target = agent_readable_repo_path(root, path).ok()?;
        if target != root.canonicalize().ok()?.join(path) {
            return Some(false);
        }
        // The descriptor walk refuses symlinks and hard-link aliases. Hash the
        // pinned ordinary file without populating the agent's edit-read ledger.
        let mut file = host::open_readonly(&target).ok()?;
        Some(
            file_revision(&file.metadata().ok()?)? == *revision
                && host::fingerprint(&mut file).ok()? == self.digest
                && file_revision(&std::fs::metadata(&target).ok()?)? == *revision,
        )
    }
}

fn bound_read(
    db: &crate::db::Db,
    ctx: &ToolContext,
    root: i64,
    id: &str,
) -> Option<(String, ObservedRead)> {
    let action = crate::actions::get(db, &ctx.project_id, id).ok()?;
    if action.mcp_generation.is_some() {
        return None;
    }
    let mut query=db.conn().prepare("SELECT id,payload,turn_id FROM events WHERE project_id=?1 AND agent_id=?2
        AND stage_run_id IS ?3 AND root_turn_id=?4 AND request_event_id=?5 AND action_id=?6 AND kind='tool_result' LIMIT 2").ok()?;
    let mut results = query
        .query(rusqlite::params![
            ctx.project_id,
            ctx.agent_id,
            ctx.stage_run_id,
            root,
            action.request_id,
            id
        ])
        .ok()?;
    let result = results.next().ok()??;
    let event = result.get(0).ok()?;
    let raw: String = result.get(1).ok()?;
    let turn: i64 = result.get(2).ok()?;
    if results.next().ok()?.is_some() {
        return None;
    }
    // Mutable project spill pointers cannot attest a host effect.
    let payload = serde_json::from_str(&raw).ok()?;
    let receipt = EffectReceipt::from_repository_result(&ctx.repo_root, &action, &payload).ok()?;
    let NativeEffect::FileRead {
        path,
        digest,
        revision,
        scope,
    } = receipt.effect
    else {
        return None;
    };
    let revision = match scope {
        Some(scope) if scope.root == root && scope.turn == turn && !scope.child => revision,
        Some(_) => return None,
        // Pre-R06 receipts identify a path but confer no current-revision
        // eligibility. A fresh native read can supersede that known path.
        None => None,
    };
    let input = Path::new(action.input["path"].as_str()?);
    let canonical = ctx.repo_root.canonicalize().ok()?;
    let relative = if input.is_absolute() {
        input.strip_prefix(&canonical).ok()?
    } else {
        input
    };
    let allowed = |input: &serde_json::Value| {
        matches!(
            crate::permissions::evaluate(db, ctx, &FsRead, "fs_read", input),
            Ok(crate::permissions::Decision::Allow { .. })
        )
    };
    let normal = relative
        .components()
        .filter(|part| *part != std::path::Component::CurDir);
    let absolute = canonical.join(&path);
    if !normal.eq(Path::new(&path).components())
        || !allowed(&action.input)
        || !allowed(&serde_json::json!({"path": path}))
        || !allowed(&serde_json::json!({"path": absolute}))
    {
        return None;
    }
    Some((
        path,
        ObservedRead {
            event,
            digest,
            revision,
        },
    ))
}
