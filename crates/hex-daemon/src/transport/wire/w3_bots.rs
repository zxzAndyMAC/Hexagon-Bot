use super::*;
use hex_agent::live::github_http::{fetch_authenticated_user, fetch_github_avatar};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

record!(ProjectEntry, ProjectId, project_id);
record!(LookAroundSuggestion, LookAroundSuggestionId, suggestion_id);

#[derive(Serialize, Deserialize)]
struct Connector {
    view: ConnectorView,
    plan: Option<ConnectorAuthPlan>,
    #[serde(default)]
    vault_key: Option<uuid::Uuid>,
    epoch: SafeU64,
}
impl Record for Connector {
    type Key = ConnectorId;
    const NAME: &'static str = "Connector";
    fn id(&self) -> &ConnectorId {
        &self.view.id
    }
}

pub(super) fn init(db: &Connection) -> Result<()> {
    overflow::init(db)?;
    ProjectEntry::all(db)?;
    Connector::all(db)?;
    LookAroundSuggestion::all(db)?;
    Ok(())
}

fn projects(db: &Connection, include_archived: bool) -> Result<Vec<ProjectEntry>> {
    let mut items = ProjectEntry::all(db)?;
    items.retain(|p| include_archived || !p.archived);
    items.sort_by_key(|p| !p.pinned);
    Ok(items)
}

fn save_project(db: &Connection, mut project: ProjectEntry) -> Result<ProjectEntry> {
    let scope = project.workspace.scope_id().ok_or(Error::Invalid)?;
    turns::admission::check_bind(db, scope)?;
    if workspace::current(db, scope)? != project.workspace {
        return Err(Error::Denied);
    }
    valid(
        project.display_name.len() <= 128
            && !project.display_name.contains(['/', '\\', '\n', '\r', '\t']),
    )?;
    clean_display_label(&project.display_name, 128)?;
    if !project.rules_markdown.is_empty() {
        clean(&project.rules_markdown)?;
        // A pending finding about missing rules is no longer actionable.
        for mut item in patrol::list(db, None, false)? {
            if item.workspace_scope_id.as_ref() == Some(scope) {
                item.status = LookAroundSuggestionStatus::Dismissed;
                item.save(db)?;
            }
        }
    }
    if let Some(bot) = &project.default_bot_id {
        Bot::get(db, bot)?;
    }
    project.updated_at_ms = now()?;
    project.rev = project.rev.checked_add(1).ok_or(Error::Invalid)?;
    project.save(db)?;
    frame(&projects(db, true)?)?;
    Ok(project)
}

const LIST_BYTES: usize = MAX_FRAME - 1024;
fn frame<T: Serialize>(items: &T) -> Result<()> {
    if json(items)?.len() > LIST_BYTES {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    Ok(())
}

pub(super) fn unbind(db: &Connection, id: &WorkspaceScopeId) -> Result<()> {
    overflow::revoke(db, id)?;
    for p in ProjectEntry::all(db)? {
        if p.workspace.scope_id() == Some(id) {
            ProjectEntry::remove(db, &p.project_id)?;
        }
    }
    for mut bot in Bot::all(db)? {
        if bot.default_workspace_id.as_ref() == Some(id) {
            bot.default_workspace_id = None;
            bot.updated_at_ms = now()?;
            turns::approval::bot_changed(db, &bot.bot_id)?;
            bot.save(db)?;
        }
    }
    for suggestion in LookAroundSuggestion::all(db)? {
        if suggestion.workspace_scope_id.as_ref() == Some(id) {
            LookAroundSuggestion::remove(db, &suggestion.suggestion_id)?;
        }
    }
    Ok(())
}

pub(super) fn delete_bot(db: &Connection, id: &BotId) -> Result<()> {
    turns::approval::bot_changed(db, id)?;
    for mut p in ProjectEntry::all(db)? {
        if p.default_bot_id.as_ref() == Some(id) {
            p.default_bot_id = None;
            save_project(db, p)?;
        }
    }
    for suggestion in LookAroundSuggestion::all(db)? {
        if &suggestion.bot_id == id {
            LookAroundSuggestion::remove(db, &suggestion.suggestion_id)?;
        }
    }
    Ok(())
}

// GitHub login syntax permits credential-like labels that the desktop must refuse.
fn github_display(login: &str) -> Option<String> {
    let lower = login.to_ascii_lowercase();
    (!["sk-", "xoxb-", "xoxp-"]
        .iter()
        .any(|p| lower.starts_with(p))
        && !lower.contains("api-key")
        && !lower.contains("apikey"))
    .then(|| format!("@{login}"))
}

fn connectors(db: &Connection, epoch: SafeU64) -> Result<Vec<ConnectorView>> {
    let ts = now()?;
    Ok(Connector::all(db)?
        .into_iter()
        .map(|mut c| {
            if c.plan
                .is_some_and(|p| c.epoch != epoch || p.expires_at_ms <= ts)
            {
                c.view.status = ConnectorStatus::Expired;
            }
            if c.view.kind == ConnectorKind::GitHub
                && let Some(login) = c
                    .view
                    .account_display
                    .as_deref()
                    .and_then(|s| s.strip_prefix('@'))
            {
                c.view.account_display = github_display(login);
            }
            c.view
        })
        .collect())
}

fn prepare(
    k: &Kernel,
    s: &Session,
    id: Option<ConnectorId>,
    kind: ConnectorKind,
    requested_scopes: Vec<String>,
    hint: Option<String>,
) -> Result<A> {
    if let Some(h) = hint {
        valid(h.len() <= 128)?;
        clean(&h)?;
    }
    valid(requested_scopes.len() <= 32)?;
    let mut seen = std::collections::HashSet::new();
    for scope in &requested_scopes {
        valid(
            scope.len() <= 64
                && scope
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b))
                && seen.insert(scope),
        )?;
        clean(scope)?;
    }
    let epoch = k.epoch;
    let connector_id = id.clone().unwrap_or_else(|| fresh().into());
    let plan = ConnectorAuthPlan {
        connector_id: connector_id.clone(),
        kind,
        challenge_id: fresh(),
        requested_scopes,
        auth_url_hint: None,
        uses_local_delegate: false,
        expires_at_ms: now()?.checked_add(300_000).ok_or(Error::Invalid)?,
    };
    k.register_connector(s, &plan)?;
    let pending = plan.clone();
    let result = k.store.db.write(move |db| {
        let (rev, old, hash) = if let Some(id) = id {
            let c = Connector::get(db, &id)?;
            require(c.view.kind == kind && c.view.status != ConnectorStatus::Connected)?;
            (c.view.rev, c.plan, c.view.avatar_hash)
        } else {
            (SafeU64::ZERO, None, None)
        };
        let brand_key: String = decode(json(&kind)?)?;
        Connector {
            view: ConnectorView {
                id: connector_id,
                kind,
                display_name: brand_key.clone(),
                status: ConnectorStatus::PendingAuth,
                account_display: None,
                avatar_hash: None,
                scopes: vec![],
                brand_key,
                rev: rev.checked_add(1).ok_or(Error::Invalid)?,
            },
            plan: Some(pending),
            vault_key: None,
            epoch,
        }
        .save(db)?;
        frame(&connectors(db, epoch)?)?;
        Ok((old, hash))
    });
    match result {
        Err(e) => {
            k.retire_enrollment(s, &plan.challenge_id);
            return Err(e);
        }
        Ok((old, hash)) => {
            reclaim_avatar(k, hash);
            if let Some(old) = old {
                k.retire_enrollment(s, &old.challenge_id);
            }
        }
    }
    Ok(A::ConnectorAuthPrepared { plan })
}

fn complete(
    k: &Kernel,
    s: &Session,
    command: CommandId,
    connector_id: ConnectorId,
    challenge: String,
    receipt: Option<CredentialReceiptId>,
) -> Result<A> {
    let deadline = Instant::now() + Duration::from_secs(13);
    let receipt = receipt.ok_or(Error::Denied)?;
    let epoch = k.epoch;
    let claimed = receipt.to_string();
    // Resolve the receipt only against connector plans, never against service enrollments.
    let plan = k.store.db.call(move |db| {
        Connector::all(db)?
            .into_iter()
            .find_map(|c| {
                c.plan
                    .filter(|p| p.challenge_id == claimed && c.epoch == epoch)
                    .map(|p| (p, c.view.rev))
            })
            .ok_or(Error::Denied)
    });
    let (plan, rev) = plan.inspect_err(|_| k.retire_enrollment(s, receipt.as_str()))?;
    let key = k
        .take_connector(s, &plan, &receipt)
        .inspect_err(|_| k.retire_enrollment(s, receipt.as_str()))?;
    let result = k.store.db.write(move |db| {
        if connector_id != plan.connector_id
            || challenge != plan.challenge_id
            || now()? >= plan.expires_at_ms
        {
            return Err(Error::Denied);
        }
        let mut c = Connector::get(db, &connector_id)?;
        if c.epoch != epoch
            || c.view.rev != rev
            || c.view.status != ConnectorStatus::PendingAuth
            || c.view.kind != plan.kind
            || c.plan.as_ref() != Some(&plan)
            || c.vault_key.is_some()
        {
            return Err(Error::Denied);
        }
        let command = uuid::Uuid::try_parse(command.as_str()).map_err(|_| Error::Invalid)?;
        valid(command.get_version_num() == 7)?;
        let inserted = db.execute(
            "INSERT INTO wire_records(kind,id,body) VALUES('ConnectorCompletion',?,?)
             ON CONFLICT(kind,id) DO NOTHING",
            rusqlite::params![command.to_string(), json(&connector_id)?],
        )?;
        require(inserted == 1)?;
        c.view.status = ConnectorStatus::Connected;
        c.view.scopes = plan.requested_scopes;
        c.view.rev = rev.checked_add(1).ok_or(Error::Invalid)?;
        c.vault_key = Some(key);
        c.plan = None;
        c.save(db)?;
        frame(&connectors(db, epoch)?)?;
        Ok(c.view)
    });
    let mut connector = result.inspect_err(|_| k.discard_uncommitted(s, key))?;
    if connector.kind == ConnectorKind::GitHub {
        k.changes.notify();
        connector = enrich(k, s, connector, key, deadline)?;
    }
    Ok(A::ConnectorAuthCompleted { connector })
}

fn current_github(db: &Connection, expected: &ConnectorView, key: uuid::Uuid) -> Result<Connector> {
    let c = Connector::get(db, &expected.id)?;
    require(
        c.view.id == expected.id
            && c.view.kind == ConnectorKind::GitHub
            && c.view.status == ConnectorStatus::Connected
            && c.view.rev == expected.rev
            && c.vault_key == Some(key),
    )?;
    Ok(c)
}

fn save_profile(
    db: &Connection,
    expected: &ConnectorView,
    key: uuid::Uuid,
    login: &str,
    hash: Option<Sha256Hex>,
) -> Result<ConnectorView> {
    let mut c = current_github(db, expected, key)?;
    c.view.account_display = github_display(login);
    c.view.avatar_hash = hash;
    c.view.rev = c.view.rev.checked_add(1).ok_or(Error::Invalid)?;
    c.save(db)?;
    frame(&connectors(db, c.epoch)?)?;
    Ok(c.view)
}

fn enrich(
    k: &Kernel,
    s: &Session,
    connected: ConnectorView,
    key: uuid::Uuid,
    deadline: Instant,
) -> Result<ConnectorView> {
    let check = || {
        let expected = connected.clone();
        k.store
            .db
            .call(move |db| current_github(db, &expected, key).map(|c| c.view))
    };
    let Ok(token) = k.github_token(s, key, deadline) else {
        return check();
    };
    check()?;
    let Ok(user) = fetch_authenticated_user(token, deadline) else {
        return check();
    };
    let image = if let Some(url) = user.avatar_url {
        check()?;
        fetch_github_avatar(&url, deadline).ok()
    } else {
        None
    };
    let _publication = settings::avatars::publication(k)?;
    let hash = if let Some(bytes) = image {
        check()?;
        k.assets.import_remote_avatar(&bytes, deadline).ok()
    } else {
        None
    };
    let expected = connected.clone();
    let result = k
        .store
        .db
        .write(move |db| save_profile(db, &expected, key, &user.login, hash));
    if result.is_err() {
        return check();
    }
    result
}

fn reclaim_avatar(k: &Kernel, hash: Option<Sha256Hex>) {
    if let Some(hash) = hash {
        let _ = settings::avatars::reclaim_avatar(k, hash);
    }
}

pub(super) fn uses_key(db: &Connection, key: uuid::Uuid) -> Result<bool> {
    Ok(Connector::all(db)?.iter().any(|c| c.vault_key == Some(key)))
}
fn disconnect(
    k: &Kernel,
    s: &Session,
    connector_id: ConnectorId,
    expected_rev: SafeU64,
) -> Result<A> {
    let id = connector_id.clone();
    let (old, key, hash) = k.store.db.write(move |db| {
        let mut c = Connector::get(db, &id)?;
        require(c.view.rev == expected_rev)?;
        let old = c.plan.take();
        let key = c.vault_key.take();
        c.view.status = ConnectorStatus::Disconnected;
        c.view.scopes.clear();
        c.view.account_display = None;
        let hash = c.view.avatar_hash.take();
        c.view.rev = expected_rev.checked_add(1).ok_or(Error::Invalid)?;
        c.save(db)?;
        Ok((old, key, hash))
    })?;
    reclaim_avatar(k, hash);
    if let Some(key) = key {
        k.retire_key(s, key);
    }
    if let Some(plan) = old {
        k.retire_enrollment(s, &plan.challenge_id);
    }
    Ok(A::ConnectorDisconnected { connector_id })
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    let epoch = k.epoch;
    match q {
        Q::ListNeedsYou {
            workspace_scope_id,
            include_resolved,
        } => inbox::list(k, s, workspace_scope_id, include_resolved),
        Q::ListLookAroundSuggestions {
            bot_id,
            include_resolved,
        } => k.store.db.call(move |db| {
            Ok(R::LookAroundSuggestionList {
                suggestions: patrol::list(db, bot_id.as_ref(), include_resolved)?,
            })
        }),
        Q::ListProjects { include_archived } => k.store.db.call(move |db| {
            fit_frame_vec(projects(db, include_archived)?, |projects| R::ProjectList {
                projects,
            })
        }),
        Q::ListConnectors => k.store.db.call(move |db| {
            fit_frame_vec(connectors(db, epoch)?, |connectors| R::ConnectorList {
                connectors,
            })
        }),
        _ => Err(Error::Rpc(ErrorCode::Unsupported)),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    let result = apply(k, s, c)?;
    k.changes.notify();
    Ok(result)
}
fn apply(k: &Kernel, s: &Session, c: C) -> Result<A> {
    if let C::ResolveNeedsYou {
        item_id,
        decision,
        note,
        host_approval_receipt_id,
    } = c
    {
        let _ = k
            .turns
            .on_urgent_fyi(coalesce::GroupNoticeKind::NeedsYou, now()?.get());
        return inbox::resolve(k, s, item_id, decision, note, host_approval_receipt_id);
    }
    if let C::TriggerLookAround {
        bot_id,
        workspace_scope_id,
    } = c
    {
        let (ack, created) = k
            .store
            .db
            .write(move |db| patrol::trigger_with_suggestions(db, bot_id, workspace_scope_id))?;
        for suggestion in &created {
            let _ = k
                .turns
                .push_patrol_fyi(suggestion, suggestion.created_at_ms.get());
        }
        return Ok(ack);
    }
    if let C::PrepareConnectorAuth {
        connector_id,
        kind,
        requested_scopes,
        workspace_hint,
    } = c
    {
        return prepare(k, s, connector_id, kind, requested_scopes, workspace_hint);
    }
    if let C::CompleteConnectorAuth {
        command_id,
        connector_id,
        challenge_id,
        credential_receipt_id,
    } = c
    {
        return complete(
            k,
            s,
            command_id,
            connector_id,
            challenge_id,
            credential_receipt_id,
        );
    }
    if let C::DisconnectConnector {
        connector_id,
        expected_rev,
    } = c
    {
        return disconnect(k, s, connector_id, expected_rev);
    }
    k.store.db.write(move |db| match c {
        C::UpdateLookAroundConfig { bot_id, config } => patrol::update(db, bot_id, config),
        C::DispatchLookAroundSuggestion {
            suggestion_id,
            target_session_id,
        } => patrol::dispatch(db, suggestion_id, target_session_id),
        C::AddProject {
            workspace,
            display_name,
            default_bot_id,
            rules_markdown,
            pinned,
        } => {
            let (kind, label) = match &workspace {
                WorkspaceScope::Directory { display_name, .. } => {
                    (ProjectKind::PlainFolder, display_name)
                }
                WorkspaceScope::GitRepo { display_name, .. } => {
                    (ProjectKind::GitRepo, display_name)
                }
                WorkspaceScope::Unbound => return Err(Error::Invalid),
            };
            require(
                !ProjectEntry::all(db)?
                    .iter()
                    .any(|p| p.workspace.scope_id() == workspace.scope_id()),
            )?;
            let ts = now()?;
            let project = ProjectEntry {
                project_id: fresh().into(),
                kind,
                display_name: display_name.unwrap_or_else(|| label.clone()),
                workspace,
                default_bot_id,
                rules_markdown: rules_markdown.unwrap_or_default(),
                pinned,
                archived: false,
                rev: SafeU64::ZERO,
                created_at_ms: ts,
                updated_at_ms: ts,
            };
            Ok(A::ProjectAdded {
                project: save_project(db, project)?,
            })
        }
        C::UpdateProject {
            project_id,
            expected_rev,
            display_name,
            default_bot_id,
            rules_markdown,
            pinned,
            archived,
        } => {
            let mut p = ProjectEntry::get(db, &project_id)?;
            require(p.rev == expected_rev)?;
            if let Some(name) = display_name {
                p.display_name = name;
            }
            if default_bot_id.is_some() {
                p.default_bot_id = default_bot_id;
            }
            if let Some(rules) = rules_markdown {
                p.rules_markdown = rules;
            }
            p.pinned = pinned.unwrap_or(p.pinned);
            p.archived = archived.unwrap_or(p.archived);
            Ok(A::ProjectUpdated {
                project: save_project(db, p)?,
            })
        }
        C::RemoveProject {
            project_id,
            expected_rev,
        } => {
            let p = ProjectEntry::get(db, &project_id)?;
            require(p.rev == expected_rev)?;
            // Removing a bookmark does not revoke the underlying workspace grant.
            ProjectEntry::remove(db, &project_id)?;
            Ok(A::ProjectRemoved { project_id })
        }
        _ => Err(Error::Rpc(ErrorCode::Unsupported)),
    })
}

mod capabilities;
pub(super) use capabilities::{
    check_host, check_turn, project_bot, project_bots, skill_enabled, validate_bot,
};

pub mod coalesce;
mod patrol;
pub(super) use patrol::{record_patrol_fyi, trigger as run_patrol};

mod overflow;
pub(super) use overflow::{check_halt_capacity, hide_questions, queue_halt, seal_questions};

mod inbox;
pub(in crate::transport) use inbox::needs_entry;
pub(super) use inbox::{
    answered_questions, ask, check_inbox, members_removed, needs_decision, needs_resource,
    refresh_pending,
};
pub(super) use turns::approval::pending_tool;

#[cfg(test)]
mod avatar_tests {
    use super::*;

    #[test]
    fn late_profile_cannot_change_another_connection() -> Result<()> {
        let db = Connection::open_in_memory()?;
        catalog::init(&db)?;
        let key = uuid::Uuid::now_v7();
        let mut c = Connector {
            view: ConnectorView {
                id: fresh().into(),
                kind: ConnectorKind::GitHub,
                display_name: "github".into(),
                status: ConnectorStatus::Connected,
                account_display: None,
                avatar_hash: None,
                scopes: vec![],
                brand_key: "github".into(),
                rev: 2.into(),
            },
            epoch: SafeU64::ZERO,
            vault_key: Some(key),
            plan: None,
        };
        c.save(&db)?;
        let mut other = Connector::get(&db, &c.view.id)?;
        other.view.id = fresh().into();
        other.view.account_display = Some("@healthy".into());
        other.save(&db)?;
        for login in ["sk-li", "Sk-a", "api-key", "APIkey42"] {
            let view = save_profile(&db, &c.view, key, login, None)?;
            assert_eq!(view.status, ConnectorStatus::Connected);
            assert_eq!(view.account_display, None);
            let rows = connectors(&db, c.epoch)?;
            assert!(rows.contains(&view) && rows.contains(&other.view));
            c.view = view;
        }
        let first = c.view.clone();
        let alice = || save_profile(&db, &first, key, "alice", Some("a".repeat(64).into()));
        let view = alice()?;
        assert_eq!(view.account_display.as_deref(), Some("@alice"));
        assert!(view.avatar_hash.is_some());
        assert!(alice().is_err());
        c.vault_key = Some(uuid::Uuid::now_v7());
        c.save(&db)?;
        assert!(alice().is_err());
        c.vault_key = Some(key);
        c.view.status = ConnectorStatus::Disconnected;
        c.save(&db)?;
        assert!(alice().is_err());
        c.view.status = ConnectorStatus::Connected;
        c.view.rev = 9.into();
        let new_key = uuid::Uuid::now_v7();
        c.vault_key = Some(new_key);
        c.save(&db)?;
        let bob = save_profile(&db, &c.view, new_key, "bob", None)?;
        assert!(alice().is_err());
        assert_eq!(bob.account_display.as_deref(), Some("@bob"));
        assert!(bob.avatar_hash.is_none());
        assert_eq!(Connector::get(&db, &first.id)?.view, bob);
        Ok(())
    }
}
