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
            | C::UpsertUserHook {
                spec: UserToolHookSpec { enabled: true, .. },
                ..
            }
            | C::ApproveWorkspaceHookConfig { .. }
            | C::UpdateGroupTask {
                force_reason: Some(_),
                ..
            }
            | C::AddMcpServer { .. }
            | C::UpsertExternalMcpServer {
                input: McpServerDraftInput {
                    transport_kind: McpTransportKind::Stdio,
                    enabled: true,
                    ..
                },
                ..
            }
            | C::ApproveWorkspaceMcpConfig { .. }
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

// D74-3: Distinguish missing workspace scope (Ok(None) -> "—") from transient
// IPC transport failures (propagated via `?`) and duplicate scope IDs (denied).
pub(crate) async fn optional_scope_name(
    peer: &Peer,
    id: &WorkspaceScopeId,
) -> Result<Option<String>> {
    let S::BoundWorkspaces { workspaces } = query(peer, Q::ListBoundWorkspaces).await? else {
        return Err(denied());
    };
    let mut found = workspaces.into_iter().filter(|w| w.scope_id() == Some(id));
    let Some(w) = found.next() else {
        return Ok(None);
    };
    if found.next().is_some() {
        return Err(denied());
    }
    Ok(workspace_display_name(&w).map(str::to_owned))
}

pub(crate) fn clean_approval_target(target: &str) -> &str {
    let trimmed = target.trim();
    let Some(without_close) = trimmed.strip_suffix(']') else {
        return trimmed;
    };
    let Some((prefix, bracket_inner)) = without_close.rsplit_once('[') else {
        return trimmed;
    };
    let Some((hex_part, gen_part)) = bracket_inner.split_once('/') else {
        return trimmed;
    };
    let valid_hex = hex_part.len() == 64 && hex_part.bytes().all(|b| b.is_ascii_hexdigit());
    let valid_gen = !gen_part.is_empty() && gen_part.bytes().all(|b| b.is_ascii_digit());
    if valid_hex && valid_gen {
        let cleaned = prefix.trim_end();
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    trimmed
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    const ELLIPSIS: &str = "…";
    let budget = max_bytes.saturating_sub(ELLIPSIS.len());
    let mut end = 0;
    for (idx, ch) in trimmed.char_indices() {
        let next = idx + ch.len_utf8();
        if next > budget {
            break;
        }
        end = next;
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&trimmed[..end]);
    out.push_str(ELLIPSIS);
    out
}

fn workspace_display_name(workspace: &WorkspaceScope) -> Option<&str> {
    match workspace {
        WorkspaceScope::Unbound => None,
        WorkspaceScope::GitRepo { display_name, .. }
        | WorkspaceScope::Directory { display_name, .. } => {
            let trimmed = display_name.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
    }
}

fn tool_resolution_label(
    lang: native::text::Language,
    resolution: ToolApprovalResolution,
) -> &'static str {
    match resolution {
        ToolApprovalResolution::ApprovedOnce => lang.resolution_approved_once(),
        ToolApprovalResolution::ApprovedSession => lang.resolution_approved_session(),
        ToolApprovalResolution::Rejected => lang.deny(),
    }
}

fn permission_mode_label(
    lang: native::text::Language,
    mode: SessionPermissionMode,
) -> &'static str {
    match mode {
        SessionPermissionMode::ReadOnlyPlan => lang.permission_read_only(),
        SessionPermissionMode::ControlledApproval => lang.permission_controlled(),
        SessionPermissionMode::WorkspaceAuto => lang.permission_workspace_auto(),
        SessionPermissionMode::FullAutonomy => lang.permission_full_autonomy(),
    }
}

pub(crate) fn tool_review_details(
    lang: native::text::Language,
    tool_name: &str,
    target: &str,
    workspace_name: Option<&str>,
    resolution: ToolApprovalResolution,
    note: Option<&str>,
) -> Result<String> {
    let tool = truncate_utf8(lang.tool_label(tool_name), 128);
    let cleaned_target = clean_approval_target(target);
    let target_label = if tool_name == "native_write" && cleaned_target.contains(", ") {
        if cleaned_target.chars().any(char::is_control) {
            return Err(denied());
        }
        let paths = cleaned_target
            .splitn(8, ", ")
            .collect::<Vec<_>>()
            .join("\n• ");
        truncate_utf8(&format!("• {paths}"), 1024)
    } else if cleaned_target.is_empty() {
        "—".to_owned()
    } else {
        truncate_utf8(cleaned_target, 1024)
    };
    let workspace = workspace_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| "—".to_owned(), |s| truncate_utf8(s, 128));
    let decision = tool_resolution_label(lang, resolution);
    let fields = lang.tool_details((&tool, &target_label, &workspace, &decision))?;
    let mut details = format!("{}\n{fields}", lang.tool_action());
    if let Some(trimmed_note) = note.map(str::trim).filter(|s| !s.is_empty()) {
        let bounded_note = truncate_utf8(trimmed_note, 512);
        let note_line = lang.tool_note((&bounded_note,))?;
        details.push('\n');
        details.push_str(&note_line);
    }
    Ok(details)
}

pub(crate) fn session_review_details(
    lang: native::text::Language,
    summary: &SessionSummary,
    target_mode: SessionPermissionMode,
) -> Result<String> {
    let title = summary.title.trim();
    let session_label = if title.is_empty() {
        "—".to_owned()
    } else {
        truncate_utf8(title, 256)
    };
    let workspace = workspace_display_name(&summary.workspace)
        .map_or_else(|| lang.unbound().to_owned(), |s| truncate_utf8(s, 128));
    let from = permission_mode_label(lang, summary.permission_mode);
    let to = permission_mode_label(lang, target_mode);
    let fields = lang.session_details((&session_label, &workspace, &from, &to))?;
    Ok(format!("{}\n{fields}", lang.session_action()))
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

// Keep each argument distinct, with embedded control characters escaped on one line.
fn facts(value: &impl serde::Serialize, lang: native::text::Language) -> Result<String> {
    fn show(key: &str, v: &serde_json::Value, lang: native::text::Language) -> String {
        use serde_json::Value::*;
        match v {
            Null => "—".into(),
            Bool(b) => lang.flag(*b).into(),
            String(v) => format!(
                "“{}”",
                lang.fact_value(key, v)
                    .chars()
                    .flat_map(char::escape_debug)
                    .collect::<std::string::String>()
            ),
            Number(n) => n.to_string(),
            Array(a) => a
                .iter()
                .map(|v| show("", v, lang))
                .collect::<Vec<_>>()
                .join(" · "),
            Object(m) => m
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| format!("{}  {}", lang.fact_label(k), show(k, v, lang)))
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
    Ok(show(
        "",
        &serde_json::to_value(value).map_err(|_| denied())?,
        lang,
    ))
}
async fn inspect(peer: &Peer, c: &C) -> Result<Option<Review>> {
    let lang = native::text::current();
    match c {
        C::ResolveToolApproval { .. } => tool(peer, c).await,
        C::SetSessionPermissionMode { .. } => session(peer, c).await,
        C::ReviewProposedPlan { .. } => proposed_plan(peer, c).await,
        C::UpdateAppSettings { .. } => settings(peer, c).await,
        C::UpsertUserHook {
            spec,
            host_approval_receipt_id: None,
        } if spec.enabled => {
            let (expected, location) = match &spec.scope {
                UserHookScope::UserGlobal => ("global".into(), lang.global_scope().to_owned()),
                UserHookScope::Workspace { workspace_scope_id } => {
                    let workspace = scope(peer, workspace_scope_id).await?;
                    let label =
                        workspace_display_name(&workspace).unwrap_or(workspace_scope_id.as_str());
                    (
                        workspace_scope_id.to_string(),
                        format!("{label} ({workspace_scope_id})"),
                    )
                }
            };
            Ok(Some(Review::new(
                Kind::UpsertUserHook,
                spec.hook_id.clone(),
                expected,
                digest(spec)?,
                digest(&("UpsertUserHook", c))?,
                format!("{}\n{location}\n{}", lang.hook_action(), facts(spec, lang)?),
            )?))
        }
        C::ApproveWorkspaceHookConfig {
            workspace_scope_id,
            rel_path,
            expected_sha256,
            host_approval_receipt_id: None,
        } if rel_path == ".hexagon/hooks.json" => {
            let workspace = scope(peer, workspace_scope_id).await?;
            let S::UserHookList {
                workspace_approvals,
                hooks,
            } = query(
                peer,
                Q::ListUserHooks {
                    workspace_scope_id: Some(workspace_scope_id.clone()),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            let [pin] = workspace_approvals.as_slice() else {
                return Err(denied());
            };
            if &pin.workspace_scope_id != workspace_scope_id
                || &pin.rel_path != rel_path
                || &pin.sha256 != expected_sha256
                || pin.hook_ids.iter().ne(hooks.iter().map(|h| &h.hook_id))
            {
                return Err(denied());
            }
            let resource = digest(&(
                workspace_scope_id,
                rel_path,
                pin.dev,
                pin.ino,
                expected_sha256,
            ))?;
            Ok(Some(Review::new(
                Kind::ApproveWorkspaceHookConfig,
                workspace_scope_id.to_string(),
                expected_sha256.to_string(),
                resource,
                digest(&("ApproveWorkspaceHookConfig", c))?,
                format!(
                    "{}\n{}\n{rel_path}\ndev={} ino={}\nSHA-256 {expected_sha256}\n{}",
                    lang.hook_action(),
                    facts(&workspace, lang)?,
                    pin.dev,
                    pin.ino,
                    facts(&hooks, lang)?
                ),
            )?))
        }
        C::UpdateGroupTask {
            task_id,
            expected_rev,
            force_reason: Some(reason),
            host_approval_receipt_id: None,
            status: Some(status),
            ..
        } if status.is_closed() && !reason.trim().is_empty() => {
            let S::GroupTaskDetail { task, .. } = query(
                peer,
                Q::GetGroupTask {
                    task_id: task_id.clone(),
                    comment_limit: Some(1),
                    comment_offset: None,
                },
            )
            .await?
            else {
                return Err(denied());
            };
            if task.task_id != *task_id || task.rev != *expected_rev || task.status.is_closed() {
                return Err(denied());
            }
            let resource = digest(&(
                &task.task_id,
                task.rev,
                &task.session_id,
                &task.group_id,
                &task.title,
            ))?;
            Ok(Some(Review::new(
                Kind::ForceCloseGroupTask,
                task_id.to_string(),
                expected_rev.get().to_string(),
                resource,
                digest(&("ForceCloseGroupTask", c))?,
                format!(
                    "{}\n{} ({})\n{}",
                    lang.force_close(),
                    facts(&task.title, lang)?,
                    task.group_id,
                    facts(c, lang)?
                ),
            )?))
        }
        C::AddMcpServer { .. } => mcp(peer, c).await,
        C::UpsertExternalMcpServer {
            input,
            host_approval_receipt_id: None,
        } if input.transport_kind == McpTransportKind::Stdio && input.enabled => {
            let resource = digest(input)?;
            let workspace = if let Some(id) = &input.workspace_scope_id {
                Some(scope(peer, id).await?)
            } else {
                None
            };
            Ok(Some(Review::new(
                Kind::UpsertExternalMcpServer,
                hex(&resource),
                input
                    .workspace_scope_id
                    .as_ref()
                    .map_or("global", |id| id.as_str())
                    .to_owned(),
                resource,
                digest(&("UpsertExternalMcpServer", input))?,
                format!(
                    "{}\n{}\n{}",
                    lang.mcp_action(),
                    facts(&workspace, lang)?,
                    facts(input, lang)?
                ),
            )?))
        }
        C::ApproveWorkspaceMcpConfig {
            workspace_scope_id,
            rel_path,
            expected_sha256,
            host_approval_receipt_id: None,
        } if rel_path == ".mcp.json" => {
            let workspace = scope(peer, workspace_scope_id).await?;
            let S::ExternalMcpServerList {
                workspace_approvals,
                ..
            } = query(
                peer,
                Q::ListExternalMcpServers {
                    workspace_scope_id: Some(workspace_scope_id.clone()),
                },
            )
            .await?
            else {
                return Err(denied());
            };
            let [pin] = workspace_approvals.as_slice() else {
                return Err(denied());
            };
            if pin.status != WorkspaceConfigApprovalStatus::PendingApproval
                || &pin.workspace_scope_id != workspace_scope_id
                || &pin.rel_path != rel_path
                || &pin.sha256 != expected_sha256
                || pin.server_names.is_empty()
            {
                return Err(denied());
            }
            let spec = (
                workspace_scope_id,
                rel_path,
                pin.dev,
                pin.ino,
                expected_sha256,
            );
            Ok(Some(Review::new(
                Kind::ApproveWorkspaceMcpConfig,
                workspace_scope_id.to_string(),
                expected_sha256.to_string(),
                digest(&spec)?,
                digest(&("ApproveWorkspaceMcpConfig", digest(&spec)?))?,
                format!(
                    "{}\n{}\n{rel_path}\n{}\ndev={} ino={}\nSHA-256 {}",
                    lang.mcp_action(),
                    facts(&workspace, lang)?,
                    facts(&pin.server_names, lang)?,
                    pin.dev,
                    pin.ino,
                    expected_sha256
                ),
            )?))
        }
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
        tool_name,
        target,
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
    let workspace_name = match &e.workspace_scope_id {
        Some(id) => optional_scope_name(peer, id).await?,
        None => None,
    };
    let details = tool_review_details(
        lang,
        tool_name,
        target,
        workspace_name.as_deref(),
        *resolution,
        note.as_deref(),
    )?;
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
        details,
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
        session_review_details(lang, s, *mode)?,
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
            "{}\n{} ({plan_id})\n{}\n{} · {}\n{} → {}",
            lang.session_action(),
            facts(&plan.title, lang)?,
            facts(&s.workspace, lang)?,
            s.session_id,
            facts(&s.target, lang)?,
            permission_mode_label(lang, s.permission_mode),
            permission_mode_label(lang, *target_mode),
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
    let old = serde_json::to_value(settings).map_err(|_| denied())?;
    let changes = serde_json::to_value(patch).map_err(|_| denied())?;
    for (key, next) in changes.as_object().ok_or_else(denied)? {
        if key == "spend_guardrails" {
            // Optional limits disappear from JSON when cleared. Show both sides explicitly.
            let before = old[key].as_object().ok_or_else(denied)?;
            let after = next.as_object().ok_or_else(denied)?;
            effects.push(lang.fact_label(key));
            for field in before
                .keys()
                .chain(after.keys().filter(|k| !before.contains_key(*k)))
            {
                let unit = if field.ends_with("_micro_usd") {
                    " μUSD"
                } else {
                    ""
                };
                effects.push(format!(
                    "{}{unit} ({field})  {} → {}",
                    lang.fact_label(field),
                    facts(&old[key][field], lang)?,
                    facts(&next[field], lang)?
                ));
            }
            continue;
        }
        effects.push(format!(
            "{}  {} → {}",
            lang.fact_label(key),
            facts(&old[key], lang)?,
            facts(next, lang)?
        ));
    }
    Ok(format!(
        "{}\n{}",
        lang.settings_action(),
        effects.join("\n")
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
        details = facts(&scope(peer, id).await?, lang)?;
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
            "{}\n{details}\n{}\n{}\n{}",
            lang.mcp_action(),
            facts(name, lang)?,
            facts(transport, lang)?,
            facts(
                &serde_json::json!({"workspace_scope_id":workspace_scope_id,"shared_across_sessions":shared_across_sessions,"idle_timeout_ms":idle_timeout_ms,"max_rss_bytes":max_rss_bytes,"secret_refs":secret_refs}),
                lang
            )?
        ),
    )?))
}
fn skill_workspace(ws: &WorkspaceScope, lang: native::text::Language) -> Result<String> {
    // The attestation still binds the exact scope id. Only render the user's project name.
    let name = facts(&workspace_display_name(ws).ok_or_else(denied)?, lang)?;
    Ok(format!("{} {name}", lang.fact_value("kind", "workspace")))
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
    let mut details = lang.global_scope().to_owned();
    let prefix = match owner {
        SkillScope::Global => "global".into(),
        SkillScope::Workspace {
            workspace_scope_id: id,
        } => {
            details = skill_workspace(&scope(peer, id).await?, lang)?;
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
            details = facts(&bot.display_name, lang)?;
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
        &details,
        &facts(name, lang)?,
        &facts(trigger_description, lang)?,
        &facts(slash_command, lang)?,
        &facts(lifecycle_hook, lang)?,
        &hash,
        &facts(&excerpt, lang)?,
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
        | C::UpsertUserHook {
            host_approval_receipt_id: id,
            ..
        }
        | C::ApproveWorkspaceHookConfig {
            host_approval_receipt_id: id,
            ..
        }
        | C::UpdateGroupTask {
            host_approval_receipt_id: id,
            ..
        }
        | C::UpsertExternalMcpServer {
            host_approval_receipt_id: id,
            ..
        }
        | C::ApproveWorkspaceMcpConfig {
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
    fn v42_settings_show_removed_limits_with_units_and_audit_fields() -> Result<()> {
        let mut old = AppSettings::default();
        old.spend_guardrails.daily_hard_cap_micro_usd = Some(71.into());
        let patch = AppSettingsPatch {
            spend_guardrails: Some(Default::default()),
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
            let body = settings_review_details(lang, &old, &patch)?;
            assert!(body.contains("μUSD (daily_hard_cap_micro_usd)  71 → —"));
            assert!(!body.contains("SpendGuardrails {"));
        }
        Ok(())
    }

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

#[test]
fn v44_skill_review_uses_workspace_name_only() -> Result<()> {
    use native::text::Language::*;
    let ws = WorkspaceScope::GitRepo {
        scope_id: format!("git-{}", "a".repeat(64)).into(),
        common_dir_hash: "a".repeat(64).into(),
        display_name: "Project".into(),
        branch: Some("main".into()),
        dirty_count: 32,
    };
    for lang in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        let rendered = skill_workspace(&ws, lang)?;
        assert!(rendered.contains("Project"));
        for raw in [
            "common dir hash",
            "dirty count",
            "git_repo",
            "aaaaaaaa",
            "32",
        ] {
            assert!(!rendered.contains(raw));
        }
    }
    Ok(())
}
