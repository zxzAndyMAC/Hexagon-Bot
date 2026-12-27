//! One pinned snapshot for discovery, confirmation and the writer.
use super::*;
use rusqlite::OptionalExtension;

pub(in crate::transport::wire) fn snapshot(
    db: &Connection,
    id: &WorkspaceScopeId,
) -> Result<(HookWorkspaceApproval, Vec<Spec>)> {
    let root = workspace::persisted_roots(db, id)?
        .into_iter()
        .next()
        .ok_or(Error::Denied)?;
    let path = &root.canonical_path;
    require(
        workspace::fingerprint(path)? == root.directory
            && workspace::selected(db, id, &root.generation, &root.directory)?,
    )?;
    let snapshot = registry::read(path);
    let trusted = registry::trusted(db, id, snapshot.as_ref().ok().map(|(pin, _)| pin))?;
    let ((dev, ino, sha), bytes) = snapshot?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    let hooks = value
        .get("hooks")
        .unwrap_or(&value)
        .as_array()
        .ok_or(Error::Invalid)?;
    valid(hooks.len() <= MAX_USER_HOOKS)?;
    let scope = Scope::Workspace {
        workspace_scope_id: id.clone(),
    };
    let mut specs = vec![];
    let mut ids = vec![];
    for mut hook in hooks.iter().cloned() {
        let obj = hook.as_object_mut().ok_or(Error::Invalid)?;
        obj.entry("scope").or_insert(serde_json::json!(scope));
        let pre = obj.get("event").and_then(Value::as_str) == Some("pre_tool_use");
        obj.entry("on_failure").or_insert(Value::from(if pre {
            "fail_closed"
        } else {
            "fail_open"
        }));
        let spec: Spec = serde_json::from_value(hook).map_err(|_| Error::Invalid)?;
        valid(spec.scope == scope && !ids.contains(&spec.hook_id))?;
        // Untrusted repository entries must not impersonate editable local hooks.
        require(
            !db.prepare("SELECT 1 FROM user_hooks WHERE hook_id=? AND scope!='workspace'")?
                .exists([&spec.hook_id])?,
        )?;
        validate(&spec)?;
        ids.push(spec.hook_id.clone());
        specs.push(spec);
    }
    let mut pin = HookWorkspaceApproval {
        workspace_scope_id: id.clone(),
        rel_path: CONFIG.into(),
        dev: safe(dev)?,
        ino: safe(ino)?,
        sha256: sha.into(),
        status: WorkspaceConfigApprovalStatus::PendingApproval,
        approved_at_ms: None,
        approval_receipt_id: None,
        hook_ids: ids,
    };
    let record = db.query_row("SELECT approved_at_ms,approval_receipt_id FROM hook_workspace_approvals WHERE workspace_scope_id=? AND rel_path=? AND generation=?",
        params![id.as_str(),CONFIG,root.generation],|row|Ok((row.get::<_,Option<i64>>(0)?,row.get::<_,Option<String>>(1)?))).optional()?;
    if let Some((ts, receipt)) = record {
        if trusted {
            pin.status = WorkspaceConfigApprovalStatus::Approved;
            pin.approved_at_ms = ts.map(|n| safe(n as u64)).transpose()?;
            pin.approval_receipt_id = receipt.map(Into::into);
        } else {
            pin.status = WorkspaceConfigApprovalStatus::StaleDigest;
        }
    }
    Ok((pin, specs))
}

pub(in crate::transport::wire) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    let Q::ListUserHooks { workspace_scope_id } = q else {
        return Err(Error::Invalid);
    };
    let owner = k.owner(s, None, workspace_scope_id.clone())?;
    k.store.db.call(move|db|{
        let source=if let Some(id)=&workspace_scope_id {
            let generation=workspace::generation(db,id)?;
            require(owner.generation.as_ref()==Some(&generation))?;
            format!("workspace_ui:{generation}")
        }else{"user_global".to_owned()};
        let mut remaining = MAX_FRAME - 1024;
        let mut hooks=vec![];
        let mut workspace_approvals=vec![];
        let scopes=if let Some(scope)=&workspace_scope_id{
            vec![workspace::current(db,scope)?]
        }else{workspace::list(db)?};
        for scope in scopes {
            let Some(id)=scope.scope_id() else {continue};
            let (pin,specs)=match snapshot(db,id){
                Ok(view)=>view,
                Err(Error::Denied|Error::Stale|Error::Invalid|Error::Io(_))=>continue,
                Err(e)=>return Err(e),
            };
            let Some(left)=remaining.checked_sub(json(&pin)?.len()+1) else{continue};
            remaining=left;
            workspace_approvals.push(pin);
            if workspace_scope_id.is_some(){
                for spec in specs {
                    let Some(left)=remaining.checked_sub(json(&spec)?.len()+1) else{break};
                    remaining=left;
                    hooks.push(spec);
                }
            }
        }
        {
            let mut stmt=db.prepare("SELECT spec_json FROM user_hooks WHERE workspace_scope_id IS ? AND scope=? ORDER BY enabled DESC,updated_at_ms DESC,hook_id")?;
            for r in stmt.query_map(params![workspace_scope_id.as_ref().map(WorkspaceScopeId::as_str),source],|r|r.get::<_,String>(0))? {
                let spec:Spec=decode(r?)?;
                let Some(left)=remaining.checked_sub(json(&spec)?.len()+1) else{continue};
                remaining=left;
                hooks.push(spec);
            }
        }
        Ok(R::UserHookList{hooks,workspace_approvals})
    })
}
