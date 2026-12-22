use super::*;
use crate::bridge::query;
use hex_protocol::{QueryRequest as Q, QueryResponse as S};

#[derive(PartialEq, Eq)]
struct Review {
    required: bool,
    next: Option<AppSettings>,
    login: Option<bool>,
    kind: Kind,
    target: String,
    expected: String,
    resource: [u8; 32],
    decision: [u8; 32],
    body: String,
}

pub(crate) fn handles(c: &C) -> bool {
    matches!(
        c,
        C::ResolveToolApproval { .. }
            | C::SetSessionPermissionMode { .. }
            | C::ReviewProposedPlan { .. }
            | C::UpdateAppSettings { .. }
            | C::AddMcpServer { .. }
            | C::CreateSkill { .. }
    )
}

async fn scope(peer: &Peer, id: &WorkspaceScopeId) -> Result<WorkspaceScope> {
    let S::BoundWorkspaces { workspaces } = query(peer, Q::ListBoundWorkspaces).await? else {
        return Err(denied());
    };
    let mut found = workspaces.into_iter().filter(|w| w.scope_id() == Some(id));
    let w = found.next().ok_or_else(denied)?;
    found.next().is_none().then_some(w).ok_or_else(denied)
}

impl Review {
    fn new(
        kind: Kind,
        target: String,
        expected: String,
        resource: [u8; 32],
        decision: [u8; 32],
        details: String,
    ) -> Result<Self> {
        let signature = native::text::current().decision_hash((&hex(&decision),))?;
        let body = format!("{details}\n{signature}");
        if body.len() >= 4096 {
            return Err(denied());
        }
        Ok(Self {
            required: true,
            next: None,
            login: None,
            kind,
            target,
            expected,
            resource,
            decision,
            body,
        })
    }
}

async fn inspect(peer: &Peer, c: &C) -> Result<Option<Review>> {
    match c {
        C::ResolveToolApproval { .. } => tool(peer, c).await,
        C::SetSessionPermissionMode { .. } => session(peer, c).await,
        C::ReviewProposedPlan { .. } => proposed_plan(peer, c).await,
        C::UpdateAppSettings { .. } => settings(peer, c).await,
        C::AddMcpServer { .. } => mcp(peer, c).await,
        C::CreateSkill { .. } => skill(peer, c).await,
        _ => Err(denied()),
    }
}
async fn tool(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let C::ResolveToolApproval {
        session_id,
        approval_id,
        resolution,
        note,
        host_approval_receipt_id: None,
    } = c
    else {
        return Err(denied());
    };
    let lang = native::text::current();

    let S::NeedsYouList { entries } = query(
        peer,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )
    .await?
    else {
        return Err(denied());
    };
    let mut found = entries.iter().filter(|e| {
                matches!(&e.detail, NeedsYouDetail::ToolApproval { approval_id: id, .. } if id == approval_id)
            });
    let e = found.next().ok_or_else(denied)?;
    let NeedsYouDetail::ToolApproval {
        session_id: s,
        requires_host_approval_receipt: required,
        ..
    } = &e.detail
    else {
        return Err(denied());
    };
    if found.next().is_some() || s != session_id {
        return Err(denied());
    }
    if *resolution == ToolApprovalResolution::Rejected
        || *resolution == ToolApprovalResolution::ApprovedOnce
            && !required
            && !e.requires_host_approval_receipt
    {
        return Ok(None);
    }
    Ok(Some(Review::new(
        Kind::ResolveToolApproval,
        approval_id.to_string(),
        e.rev.to_string(),
        digest(e)?,
        digest(&(
            "ResolveToolApproval",
            session_id,
            approval_id,
            resolution,
            note,
        ))?,
        format!(
            "{}\n{:?}\n{:?}\n{resolution:?} {note:?}",
            lang.tool_action(),
            e.detail,
            e.workspace_scope_id
        ),
    )?))
}
async fn session(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let C::SetSessionPermissionMode {
        session_id,
        mode,
        host_approval_receipt_id: None,
    } = c
    else {
        return Err(denied());
    };
    let lang = native::text::current();

    if !matches!(
        mode,
        SessionPermissionMode::WorkspaceAuto | SessionPermissionMode::FullAutonomy
    ) {
        return Ok(None);
    }
    let S::SessionLoaded { snapshot } = query(
        peer,
        Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        },
    )
    .await?
    else {
        return Err(denied());
    };
    let s = &snapshot.summary;
    if s.archived {
        return Err(denied());
    }
    if s.permission_mode == *mode || s.permission_mode == SessionPermissionMode::FullAutonomy {
        return Ok(None);
    }
    let resource = (&s.session_id, &s.target, &s.workspace, s.permission_mode);
    Ok(Some(Review::new(
        Kind::SetSessionPermissionMode,
        session_id.to_string(),
        s.updated_at_ms.to_string(),
        digest(&resource)?,
        digest(&("SetSessionPermissionMode", session_id, mode))?,
        format!("{}\n{resource:?} → {mode:?}", lang.session_action()),
    )?))
}
async fn proposed_plan(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let C::ReviewProposedPlan {
        session_id,
        plan_id,
        approved,
        revision_note,
        transition_to_mode,
        host_approval_receipt_id: None,
    } = c
    else {
        return Err(denied());
    };
    let Some(target_mode) = transition_to_mode else {
        return Ok(None);
    };
    if !*approved
        || !matches!(
            target_mode,
            SessionPermissionMode::WorkspaceAuto | SessionPermissionMode::FullAutonomy
        )
    {
        return Ok(None);
    }
    let lang = native::text::current();
    let S::SessionLoaded { snapshot } = query(
        peer,
        Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        },
    )
    .await?
    else {
        return Err(denied());
    };
    let s = &snapshot.summary;
    if s.archived {
        return Err(denied());
    }
    if s.permission_mode == *target_mode || s.permission_mode == SessionPermissionMode::FullAutonomy
    {
        return Ok(None);
    }
    let plan = snapshot
        .proposed_plans
        .iter()
        .find(|p| &p.plan_id == plan_id && &p.session_id == session_id)
        .ok_or_else(denied)?;
    let resource = (
        &s.session_id,
        &plan.plan_id,
        &s.target,
        &s.workspace,
        s.permission_mode,
        plan.updated_at_ms,
    );
    Ok(Some(Review::new(
        Kind::ReviewProposedPlan,
        plan_id.to_string(),
        plan.updated_at_ms.to_string(),
        digest(&resource)?,
        digest(&(
            "ReviewProposedPlan",
            session_id,
            plan_id,
            approved,
            revision_note,
            transition_to_mode,
        ))?,
        format!(
            "{}\nPlan: {:?} ({plan_id})\n{resource:?} → {target_mode:?}",
            lang.session_action(),
            plan.title,
        ),
    )?))
}
fn settings_review_details(
    lang: native::text::Language,
    settings: &AppSettings,
    patch: &AppSettingsPatch,
) -> Result<String> {
    let mut effects = Vec::new();
    if let Some(enable) = patch.launch_at_login {
        effects.push(lang.login((&lang.flag(enable),))?);
    }
    let effect = effects.join("\n");
    Ok(format!(
        "{}\n{effect}\n{settings:?} → {patch:?}",
        lang.settings_action()
    ))
}

async fn settings(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: None,
    } = c
    else {
        return Err(denied());
    };
    let lang = native::text::current();

    let S::AppSettings { settings } = query(peer, Q::GetAppSettings).await? else {
        return Err(denied());
    };
    let required = crate::settings::sensitive(&settings, patch);
    let login = patch.launch_at_login;
    let next = Some(crate::settings::patched(settings.clone(), patch));
    let resource = digest(&settings)?;
    let details = settings_review_details(lang, &settings, patch)?;
    let mut review = Review::new(
        Kind::UpdateAppSettings,
        "global_app_settings".into(),
        hex(&resource),
        resource,
        digest(&("UpdateAppSettings", patch))?,
        details,
    )?;
    review.next = next;
    review.login = login;
    review.required = required;
    Ok(Some(review))
}
async fn mcp(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let C::AddMcpServer {
        name,
        transport,
        workspace_scope_id,
        shared_across_sessions,
        idle_timeout_ms,
        max_rss_bytes,
        secret_refs,
        host_approval_receipt_id: None,
    } = c
    else {
        return Err(denied());
    };
    let lang = native::text::current();
    let mut details = String::new();
    if let Some(id) = workspace_scope_id {
        details = format!("{:?}", scope(peer, id).await?);
    }
    let spec = (
        name,
        transport,
        workspace_scope_id,
        shared_across_sessions,
        idle_timeout_ms,
        max_rss_bytes,
        secret_refs,
    );
    let resource = digest(&spec)?;
    Ok(Some(Review::new(
        Kind::AddMcpServer,
        hex(&resource),
        workspace_scope_id
            .as_ref()
            .map_or("global", |id| id.as_str())
            .into(),
        resource,
        digest(&("AddMcpServer", &spec))?,
        format!(
            "{}\n{details}\n{name:?} {transport:?}\nworkspace_scope_id={workspace_scope_id:?} shared_across_sessions={shared_across_sessions}\nidle_timeout_ms={idle_timeout_ms:?} max_rss_bytes={max_rss_bytes:?}\nsecret_refs={secret_refs:?}",
            lang.mcp_action()
        ),
    )?))
}
async fn skill(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let C::CreateSkill {
        name,
        trigger_description,
        scope: owner,
        body_markdown,
        slash_command,
        lifecycle_hook,
        host_approval_receipt_id: None,
    } = c
    else {
        return Err(denied());
    };
    let lang = native::text::current();
    let mut details = String::new();
    let prefix = match owner {
        SkillScope::Global => "global".into(),
        SkillScope::Workspace {
            workspace_scope_id: id,
        } => {
            details = format!("{:?}", scope(peer, id).await?);
            format!("workspace:{id}")
        }
        SkillScope::Bot { bot_id } => {
            let S::BotDetail { bot } = query(
                peer,
                Q::GetBot {
                    bot_id: bot_id.clone(),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            details = format!("{:?}", bot.display_name);
            format!("bot:{bot_id}")
        }
    };
    let hash = hex(&Sha256::digest(body_markdown.as_bytes()));
    let mut chars = body_markdown.chars();
    let mut excerpt: String = chars.by_ref().take(192).collect();
    if chars.next().is_some() {
        excerpt.push('…');
    }
    let fields = lang.skill_details((
        &format!("{owner:?} {details}"),
        &format!("{name:?}"),
        &format!("{trigger_description:?}"),
        &format!("{slash_command:?}"),
        &format!("{lifecycle_hook:?}"),
        &hash,
        &format!("{excerpt:?}"),
    ))?;
    Ok(Some(Review::new(
        Kind::CreateSkill,
        format!("{prefix}:{name}"),
        hash,
        digest(&(
            name,
            trigger_description,
            owner,
            body_markdown,
            slash_command,
            lifecycle_hook,
        ))?,
        digest(&(
            "CreateSkill",
            name,
            trigger_description,
            owner,
            body_markdown,
            slash_command,
            lifecycle_hook,
        ))?,
        format!("{}\n{fields}", lang.skill_action()),
    )?))
}
pub async fn ordinary(peer: &Peer, c: &C) -> Result<Option<AppSettings>> {
    if handles(c)
        && let Some(review) = inspect(peer, c).await?
    {
        if review.required || review.login.is_some() {
            return Err(denied());
        }
        return Ok(review.next);
    }
    Ok(None)
}

pub async fn applied(
    state: &Desktop,
    reply: &ServerFrame,
    expected: Option<AppSettings>,
    login: Option<bool>,
    live: bool,
) -> Result<()> {
    if let ServerFrame::CommandAck {
        result: CommandResponse::AppSettingsUpdated { settings },
        ..
    } = reply
    {
        if !live || expected.as_ref() != Some(settings) {
            return Err(crate::bridge::unconfirmed());
        }
        crate::settings::apply(state, settings);
        if let Some(value) = login {
            crate::settings::login(value).await?;
        }
    }
    Ok(())
}

pub(super) async fn authorize<F: Future<Output = Result<()>>>(
    peer: &Peer,
    c: &mut C,
    live: &(dyn Fn() -> bool + Sync),
    confirm: impl FnOnce(String) -> F,
) -> Result<(Instant, Option<AppSettings>, Option<bool>)> {
    if let C::ResolveToolApproval { note, .. } = c
        && note.as_ref().is_some_and(|n| n.trim().is_empty())
    {
        *note = None;
    }
    let Some(first) = inspect(peer, c).await? else {
        return Ok((Instant::now(), None, None));
    };
    if !live() {
        return Err(denied());
    }
    if !first.required && first.login.is_none() {
        return Ok((Instant::now(), first.next, None));
    }
    confirm(first.body.clone()).await?;
    let issued = Instant::now();
    if !live() || inspect(peer, c).await?.as_ref() != Some(&first) {
        return Err(denied());
    }
    if !first.required {
        return Ok((issued, first.next, first.login));
    }
    let proof = Request::AttestHumanApproval {
        kind: first.kind,
        target_id: &first.target,
        resource_digest: first.resource,
        expected_rev_or_pin: first.expected,
        decision_digest: first.decision,
    };
    let receipt = attest(peer, &proof, &|| {
        live() && issued.elapsed() < Duration::from_secs(30)
    })
    .await?;
    match c {
        C::ResolveToolApproval {
            host_approval_receipt_id: id,
            ..
        }
        | C::SetSessionPermissionMode {
            host_approval_receipt_id: id,
            ..
        }
        | C::ReviewProposedPlan {
            host_approval_receipt_id: id,
            ..
        }
        | C::UpdateAppSettings {
            host_approval_receipt_id: id,
            ..
        }
        | C::AddMcpServer {
            host_approval_receipt_id: id,
            ..
        }
        | C::CreateSkill {
            host_approval_receipt_id: id,
            ..
        } => *id = Some(receipt),
        _ => return Err(denied()),
    }
    Ok((issued, first.next, first.login))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::text::Language;

    #[test]
    fn settings_review_details_omits_native_execution_mode_tier_summary() -> Result<()> {
        let legacy = AppSettings::default();
        let to_direct = AppSettingsPatch {
            native_execution_mode: Some(NativeExecutionMode::Tier2LocalLoginDirect),
            ..Default::default()
        };

        for lang in [
            Language::Hans,
            Language::Hant,
            Language::En,
            Language::Ja,
            Language::Es,
            Language::Pt,
            Language::Fr,
        ] {
            let body = settings_review_details(lang, &legacy, &to_direct)?;
            assert!(!body.contains("Tier 2"));
            assert!(!body.contains("agy/codex/claude/gemini"));
            assert!(body.len() < 4096);
        }
        Ok(())
    }
}
