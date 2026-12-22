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
fn native_execution_mode_summary(
    lang: native::text::Language,
    current: &AppSettings,
    patch: &AppSettingsPatch,
) -> Option<&'static str> {
    if current.native_execution_mode == NativeExecutionMode::Tier1ZeroNetRelay
        && patch.native_execution_mode == Some(NativeExecutionMode::Tier2LocalLoginDirect)
    {
        Some(match lang {
            native::text::Language::Hans => {
                "本地登录直连（Tier 2）：已验证的原生 CLI（agy/codex/claude/gemini）将复用本机已登录账号直连厂商服务；文件写入与高风险操作仍受会话权限模式约束。"
            }
            native::text::Language::Hant => {
                "本機登入直連（Tier 2）：已驗證的原生 CLI（agy/codex/claude/gemini）將重複使用本機登入帳號直連廠商服務；檔案寫入與高風險操作仍受工作階段權限模式約束。"
            }
            native::text::Language::En => {
                "Local login direct (Tier 2): verified native CLIs (agy/codex/claude/gemini) will connect directly to vendor services using your local sign-in; file write operations remain governed by the session permission mode."
            }
            native::text::Language::Ja => {
                "ローカルログイン直結（Tier 2）：検証済みネイティブ CLI（agy/codex/claude/gemini）がローカルのログイン状態でベンダーサービスへ直接接続します。ファイル書き込みと高リスク操作は引き続きセッション権限モードで制御されます。"
            }
            native::text::Language::Es => {
                "Conexión directa con inicio de sesión local (Tier 2): los CLI nativos verificados (agy/codex/claude/gemini) se conectarán directamente a los servicios del proveedor usando el inicio de sesión local; la escritura de archivos sigue regida por el modo de permisos de la sesión."
            }
            native::text::Language::Pt => {
                "Conexão direta com login local (Tier 2): CLIs nativos verificados (agy/codex/claude/gemini) conectarão diretamente aos serviços do provedor usando o login local; gravações de arquivos continuam regidas pelo modo de permissão da sessão."
            }
            native::text::Language::Fr => {
                "Connexion directe avec session locale (Tier 2) : les CLI natifs vérifiés (agy/codex/claude/gemini) se connecteront directement aux services du fournisseur via votre session locale ; les écritures de fichiers restent soumises au mode de permission de la session."
            }
        })
    } else {
        None
    }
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
    if let Some(summary) = native_execution_mode_summary(lang, settings, patch) {
        effects.push(summary.to_owned());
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
    fn native_execution_mode_escalation_produces_human_approval_summary() -> Result<()> {
        let tier1 = AppSettings::default();
        let tier2 = AppSettings {
            native_execution_mode: NativeExecutionMode::Tier2LocalLoginDirect,
            ..AppSettings::default()
        };
        let to_tier2 = AppSettingsPatch {
            native_execution_mode: Some(NativeExecutionMode::Tier2LocalLoginDirect),
            ..Default::default()
        };
        let to_tier1 = AppSettingsPatch {
            native_execution_mode: Some(NativeExecutionMode::Tier1ZeroNetRelay),
            ..Default::default()
        };
        let empty = AppSettingsPatch::default();

        for lang in [
            Language::Hans,
            Language::Hant,
            Language::En,
            Language::Ja,
            Language::Es,
            Language::Pt,
            Language::Fr,
        ] {
            let summary = native_execution_mode_summary(lang, &tier1, &to_tier2);
            assert!(summary.is_some(), "missing Tier 2 summary for {lang:?}");
            let body = settings_review_details(lang, &tier1, &to_tier2)?;
            assert!(body.contains("Tier 2"));
            assert!(body.contains("agy/codex/claude/gemini"));
            assert!(body.len() < 4096);

            assert_eq!(native_execution_mode_summary(lang, &tier2, &to_tier1), None);
            assert_eq!(native_execution_mode_summary(lang, &tier1, &to_tier1), None);
            assert_eq!(native_execution_mode_summary(lang, &tier2, &to_tier2), None);
            assert_eq!(native_execution_mode_summary(lang, &tier1, &empty), None);
            assert_eq!(native_execution_mode_summary(lang, &tier2, &empty), None);
        }

        let en = settings_review_details(Language::En, &tier1, &to_tier2)?;
        assert!(en.contains("vendor services"));
        assert!(en.contains("session permission mode"));
        Ok(())
    }
}
