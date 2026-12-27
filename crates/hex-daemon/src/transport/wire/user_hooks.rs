//! Local hook management. Repository pins and individually reviewed workspace hooks have distinct origins.
use super::*;
use crate::hooks::registry::{self, CONFIG};
use hex_protocol::{UserHookEvent as Event, UserHookScope as Scope, UserToolHookSpec as Spec};
use rusqlite::params;
use serde_json::Value;
pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS user_hooks(
            hook_id TEXT PRIMARY KEY,
            scope TEXT NOT NULL,
            workspace_scope_id TEXT,
            event TEXT NOT NULL CHECK(event IN ('pre_tool_use','post_tool_use')),
            on_failure TEXT NOT NULL CHECK(on_failure IN ('fail_closed','fail_open')),
            timeout_ms INTEGER NOT NULL DEFAULT 5000 CHECK(timeout_ms BETWEEN 100 AND 30000),
            enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
            spec_json TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS hook_workspace_approvals(
            workspace_scope_id TEXT NOT NULL,
            rel_path TEXT NOT NULL,
            dev INTEGER NOT NULL,
            ino INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending_approval'
                CHECK(status IN ('pending_approval','approved','stale_digest','rejected')),
            approved_at_ms INTEGER,
            approval_receipt_id TEXT,
            hook_ids_json TEXT NOT NULL DEFAULT '[]',
            PRIMARY KEY(workspace_scope_id, rel_path)
        );",
    )?;
    if !db
        .prepare(
            "SELECT 1 FROM pragma_table_info('hook_workspace_approvals') WHERE name='generation'",
        )?
        .exists([])?
    {
        db.execute_batch("ALTER TABLE hook_workspace_approvals ADD COLUMN generation TEXT")?;
    }
    registry::install(db, registry::load(db)?)
}

mod discovery;
pub(super) use discovery::{query, snapshot};

fn validate(s: &Spec) -> Result<()> {
    let text =
        |v: &str, n| !v.trim().is_empty() && v.len() <= n && !v.chars().any(char::is_control);
    valid(
        text(&s.hook_id, 128)
            && text(&s.command, 512)
            && text(&s.tool_matcher_glob, 256)
            && s.path_matcher_glob
                .as_ref()
                .is_none_or(|p| text(p, 256) && !p.contains(".."))
            && s.args.len() <= MAX_HOOK_ARGS
            && s.args
                .iter()
                .all(|a| a.len() <= 512 && !a.chars().any(char::is_control))
            && s.description.as_ref().is_none_or(|d| text(d, 512))
            && (!s.command.contains('/') || s.command.starts_with('/'))
            && (s.expected_digest.is_none() || s.command.starts_with('/')),
    )?;
    for item in [&s.hook_id, &s.command, &s.tool_matcher_glob]
        .into_iter()
        .chain(&s.args)
        .chain(&s.description)
        .chain(&s.path_matcher_glob)
    {
        hex_core::SecretRedactor::new()
            .inspect(item)
            .map_err(|_| Error::Denied)?;
    }
    let mut spec = registry::compile(s)?;
    spec.enabled = true;
    hex_core::HookIndex::compile(vec![spec]).map_err(|_| Error::Invalid)?;
    Ok(())
}

fn save(db: &Connection, s: &Spec, manual: Option<&str>) -> Result<()> {
    validate(s)?;
    let (scope, id) = match &s.scope {
        Scope::UserGlobal => ("user_global", None),
        Scope::Workspace { workspace_scope_id } => ("workspace", Some(workspace_scope_id.as_str())),
    };
    let source = manual.map(|g| format!("workspace_ui:{g}"));
    let scope = source.as_deref().unwrap_or(scope);
    let event = if s.event == Event::PreToolUse {
        "pre_tool_use"
    } else {
        "post_tool_use"
    };
    let policy = if s.on_failure == UserHookFailurePolicy::FailOpen {
        "fail_open"
    } else {
        "fail_closed"
    };
    let changed=db.execute("INSERT INTO user_hooks VALUES(?,?,?,?,?,?,?,?,?)
        ON CONFLICT(hook_id) DO UPDATE SET scope=excluded.scope,event=excluded.event,on_failure=excluded.on_failure,
        timeout_ms=excluded.timeout_ms,enabled=excluded.enabled,spec_json=excluded.spec_json,updated_at_ms=max(user_hooks.updated_at_ms+1,excluded.updated_at_ms)
        WHERE user_hooks.workspace_scope_id IS excluded.workspace_scope_id
        AND (user_hooks.scope=excluded.scope OR (user_hooks.scope GLOB 'workspace_ui:*' AND excluded.scope GLOB 'workspace_ui:*'))",
        params![s.hook_id,scope,id,event,policy,s.timeout_ms,s.enabled,json(s)?,now()?.get() as i64])?;
    require(changed == 1)?;
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM user_hooks WHERE workspace_scope_id IS ?",
        [id],
        |r| r.get(0),
    )?;
    valid(count <= MAX_USER_HOOKS as i64)
}

fn approve(
    db: &Connection,
    mut pin: HookWorkspaceApproval,
    specs: Vec<Spec>,
    receipt: ApprovalReceiptId,
) -> Result<A> {
    let id = &pin.workspace_scope_id;
    let generation = workspace::generation(db, id)?;
    db.execute(
        "DELETE FROM user_hooks WHERE scope='workspace' AND workspace_scope_id=?",
        [id.as_str()],
    )?;
    for spec in &specs {
        save(db, spec, None)?;
    }
    let ts = now()?;
    db.execute("INSERT OR REPLACE INTO hook_workspace_approvals
        (workspace_scope_id,rel_path,dev,ino,sha256,status,approved_at_ms,approval_receipt_id,hook_ids_json,generation)
        VALUES(?,?,?,?,?,'approved',?,?,?,?)",params![id.as_str(),CONFIG,pin.dev.get() as i64,pin.ino.get() as i64,pin.sha256.as_str(),ts.get() as i64,receipt.as_str(),json(&pin.hook_ids)?,generation])?;
    pin.status = WorkspaceConfigApprovalStatus::Approved;
    pin.approved_at_ms = Some(ts);
    pin.approval_receipt_id = Some(receipt);
    Ok(A::WorkspaceHookConfigApproved { approval: pin })
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    if let C::SynthesizeUserHookDraft {
        prompt,
        workspace_scope_id,
    } = c
    {
        valid(!prompt.trim().is_empty() && prompt.len() <= MAX_HOOK_SYNTHESIS_PROMPT_BYTES)?;
        clean_catalog_text(&prompt, MAX_HOOK_SYNTHESIS_PROMPT_BYTES, true)?;
        let draft = Spec {
            hook_id: fresh(),
            scope: workspace_scope_id.map_or(Scope::UserGlobal, |workspace_scope_id| {
                Scope::Workspace { workspace_scope_id }
            }),
            event: Event::PreToolUse,
            tool_matcher_glob: "*".into(),
            path_matcher_glob: None,
            command: String::new(),
            args: vec![],
            timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
            on_failure: UserHookFailurePolicy::FailClosed,
            run_async: false,
            enabled: false,
            expected_digest: None,
            description: Some(prompt.chars().take(120).collect()),
        };
        return Ok(A::UserHookDraftSynthesized {
            result: Box::new(UserHookDraftSynthesisResult {
                draft,
                rationale: "Disabled draft for review".into(),
                warnings: vec!["Choose a trusted executable before enabling.".into()],
            }),
        });
    }
    k.authorize(s, s.subject(), Op::Run)?;
    k.authorize(s, s.subject(), Op::Write)?;
    let workspace_id = match &c {
        C::UpsertUserHook {
            spec:
                Spec {
                    scope: Scope::Workspace { workspace_scope_id },
                    ..
                },
            ..
        }
        | C::ApproveWorkspaceHookConfig {
            workspace_scope_id, ..
        } => Some(workspace_scope_id.clone()),
        C::DeleteUserHook { hook_id } => {
            let id = hook_id.clone();
            k.store.db.call(move|db| Ok(db.query_row("SELECT workspace_scope_id FROM user_hooks WHERE hook_id=? AND scope!='workspace'",
                [id], |r|r.get::<_,Option<String>>(0)).map_err(|_|Error::Denied)?.map(WorkspaceScopeId::new)))?
        }
        _ => None,
    };
    let mut c = c;
    let proof = match &mut c {
        C::UpsertUserHook {
            spec,
            host_approval_receipt_id: None,
        } if !spec.enabled => None,
        C::UpsertUserHook {
            host_approval_receipt_id,
            ..
        }
        | C::ApproveWorkspaceHookConfig {
            host_approval_receipt_id,
            ..
        } => {
            let id = host_approval_receipt_id.take().ok_or(Error::Denied)?;
            Some((k.take_grant(s, &id)?, id))
        }
        _ => None,
    };
    let owner = k.owner(s, None, workspace_id)?;
    k.store.db.call(move |db| {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(id)=&owner.scope {
            require(owner.generation==Some(workspace::generation(&tx,id)?))?;
        }
        let mut pinned = None;
        if let Some((grant, id)) = proof {
            if let C::ApproveWorkspaceHookConfig {
                workspace_scope_id, ..
            } = &c
            {
                let (pin, specs) = snapshot(&tx, workspace_scope_id)?;
                grant.check_pin(&pin)?;
                pinned = Some((pin, specs, id));
            }
            grant.consume(&tx, &c)?;
        }
        let ack = match c {
            C::UpsertUserHook {
                spec,
                host_approval_receipt_id: None,
            } => {
                save(&tx, &spec, owner.generation.as_deref())?;
                A::UserHookSaved { spec }
            }
            C::DeleteUserHook { hook_id } => {
                require(
                    tx.execute(
                        "DELETE FROM user_hooks WHERE hook_id=? AND workspace_scope_id IS ? AND scope=?",
                        params![hook_id,owner.scope.as_ref().map(WorkspaceScopeId::as_str),
                            owner.generation.map_or_else(||"user_global".into(),|g|format!("workspace_ui:{g}"))],
                    )? == 1,
                )?;
                A::UserHookDeleted { hook_id }
            }
            C::ApproveWorkspaceHookConfig { .. } => {
                let (pin, specs, id) = pinned.ok_or(Error::Denied)?;
                approve(&tx, pin, specs, id)?
            }
            _ => return Err(Error::Denied),
        };
        let index = registry::load(&tx)?;
        tx.commit()?;
        registry::install(db, index)?;
        Ok(ack)
    })
}
