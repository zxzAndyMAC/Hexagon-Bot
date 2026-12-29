use super::*;
use LookAroundSuggestionStatus as Status;
use hex_core::{LookAroundPolicy, LookAroundToolKind, QuietHours};

const RULES: [&str; 7] = [
    "检查项目规则",
    "檢查專案規則",
    "Review project rules",
    "プロジェクトルールを確認",
    "Revisar las reglas del proyecto",
    "Revisar as regras do projeto",
    "Vérifier les règles du projet",
];
const MISSING_RULES: [&str; 7] = [
    "所选项目尚未保存规则。",
    "所選專案尚未儲存規則。",
    "The selected project has no saved rules.",
    "選択したプロジェクトに保存済みのルールはありません。",
    "El proyecto seleccionado no tiene reglas guardadas.",
    "O projeto selecionado não tem regras salvas.",
    "Le projet sélectionné n’a aucune règle enregistrée.",
];
const WORKSPACE: [&str; 7] = [
    "检查工作区选择",
    "檢查工作區選擇",
    "Review workspace selection",
    "ワークスペースの選択を確認",
    "Revisar el espacio de trabajo",
    "Revisar o espaço de trabalho",
    "Vérifier l’espace de travail",
];
const MISSING_WORKSPACE: [&str; 7] = [
    "这个机器人还没有默认工作区。",
    "此機器人尚未設定預設工作區。",
    "This bot has no default workspace.",
    "このボットには既定のワークスペースがありません。",
    "Este bot no tiene un espacio de trabajo predeterminado.",
    "Este bot não tem um espaço de trabalho padrão.",
    "Ce bot n’a pas d’espace de travail par défaut.",
];

fn language_index(language: Option<&str>) -> usize {
    let tag = language.unwrap_or("zh").to_ascii_lowercase();
    if tag.starts_with("zh-tw") || tag.starts_with("zh-hant") {
        return 1;
    }
    match tag.split('-').next() {
        Some("zh") => 0,
        Some("ja") => 3,
        Some("es") => 4,
        Some("pt") => 5,
        Some("fr") => 6,
        _ => 2,
    }
}

fn quiet(config: &LookAroundConfig) -> Result<Option<QuietHours>> {
    let Some(hours) = &config.quiet_hours_utc else {
        return Ok(None);
    };
    let minute = |clock: &str| -> Result<u16> {
        let (h, m) = clock.split_once(':').ok_or(Error::Invalid)?;
        valid(
            h.len() == 2 && m.len() == 2 && h.bytes().chain(m.bytes()).all(|v| v.is_ascii_digit()),
        )?;
        let h = h.parse::<u16>().map_err(|_| Error::Invalid)?;
        let m = m.parse::<u16>().map_err(|_| Error::Invalid)?;
        valid(h < 24 && m < 60)?;
        Ok(h * 60 + m)
    };
    let (start, end) = hours.split_once('-').ok_or(Error::Invalid)?;
    QuietHours::new(minute(start)?, minute(end)?)
        .map(Some)
        .map_err(|_| Error::Invalid)
}
pub(super) fn validate(config: &LookAroundConfig) -> Result<()> {
    quiet(config)?;
    valid(!config.enabled || config.max_suggestions_per_run > 0)?;
    if !config.focus_prompt.is_empty() {
        clean(&config.focus_prompt)?;
    }
    Ok(())
}

pub(super) fn update(db: &Connection, bot_id: BotId, mut config: LookAroundConfig) -> Result<A> {
    let mut bot = Bot::get(db, &bot_id)?;
    if config.enabled && config.max_suggestions_per_run == 0 {
        config.max_suggestions_per_run = 3;
    }
    validate(&config)?;
    config.last_run_at_ms = bot.look_around.last_run_at_ms;
    if bot.look_around != config {
        turns::approval::bot_changed(db, &bot_id)?;
    }
    bot.look_around = config.clone();
    bot.updated_at_ms = now()?;
    bot.save(db)?;
    Ok(A::LookAroundConfigUpdated { bot_id, config })
}

pub(super) fn list(
    db: &Connection,
    bot: Option<&BotId>,
    resolved: bool,
) -> Result<Vec<LookAroundSuggestion>> {
    let mut all = LookAroundSuggestion::all(db)?;
    all.retain(|s| bot.is_none_or(|b| *b == s.bot_id) && (resolved || s.status == Status::Pending));
    Ok(all)
}

impl Kernel {
    pub(in crate::transport::wire) fn suggestion_list(&self, s: &Session, q: Q) -> Result<R> {
        let R::LookAroundSuggestionList { suggestions } = super::query(self, s, q)? else {
            return Err(Error::Invalid);
        };
        fit_frame_vec(suggestions, |suggestions| R::LookAroundSuggestionList {
            suggestions,
        })
    }
}

fn check_status() -> Result<()> {
    if LookAroundPolicy
        .check_tool(LookAroundToolKind::CheckStatus)
        .is_allowed()
    {
        Ok(())
    } else {
        Err(Error::Denied)
    }
}
pub(in crate::transport::wire) fn trigger(
    db: &Connection,
    bot_id: BotId,
    scope: Option<WorkspaceScopeId>,
) -> Result<A> {
    trigger_with_suggestions(db, bot_id, scope).map(|(ack, _)| ack)
}
pub(super) fn trigger_with_suggestions(
    db: &Connection,
    bot_id: BotId,
    scope: Option<WorkspaceScopeId>,
) -> Result<(A, Vec<LookAroundSuggestion>)> {
    let mut bot = Bot::get(db, &bot_id)?;
    let config = &mut bot.look_around;
    validate(config)?;
    let ts = now()?;
    if !config.enabled
        || quiet(config)?.is_some_and(|q| q.contains(((ts.get() / 60000) % 1440) as u16))
    {
        return Err(Error::Denied);
    }
    let interval = match config.cadence {
        LookAroundCadence::Manual => 0,
        LookAroundCadence::Every30Minutes => 1800000,
        LookAroundCadence::Every2Hours => 7200000,
        LookAroundCadence::Daily => 86400000,
    };
    require(
        config
            .last_run_at_ms
            .is_none_or(|last| ts.get().saturating_sub(last.get()) >= interval),
    )?;
    let scope = scope.or(bot.default_workspace_id.clone());
    if let Some(id) = &scope {
        workspace::generation(db, id)?;
        turns::admission::check_bind(db, id)?;
    }
    // Only local facts are inspected. The focus text never becomes an executable request.
    check_status()?;
    let language: Option<String> = db.query_row(
        "SELECT json_extract(body,'$.language') FROM app_settings WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    let index = language_index(language.as_deref());
    let mut findings = vec![];
    if let Some(id) = &scope
        && projects(db, false)?
            .iter()
            .any(|p| p.workspace.scope_id() == Some(id) && p.rules_markdown.trim().is_empty())
    {
        findings.push((RULES, MISSING_RULES));
    }
    if scope.is_none() && bot.default_workspace_id.is_none() {
        findings.push((WORKSPACE, MISSING_WORKSPACE));
    }
    let pending = list(db, Some(&bot_id), false)?;
    let mut created = Vec::new();
    for (title, evidence) in findings
        .into_iter()
        .take(usize::from(config.max_suggestions_per_run))
    {
        if pending
            .iter()
            .any(|s| s.workspace_scope_id == scope && title.contains(&s.title.as_str()))
        {
            continue;
        }
        let suggestion = LookAroundSuggestion {
            suggestion_id: fresh().into(),
            bot_id: bot_id.clone(),
            workspace_scope_id: scope.clone(),
            title: title[index].into(),
            evidence_summary: evidence[index].into(),
            status: Status::Pending,
            created_at_ms: ts,
        };
        suggestion.save(db)?;
        created.push(suggestion);
    }
    frame(&list(db, None, false)?)?;
    config.last_run_at_ms = Some(ts);
    bot.updated_at_ms = ts;
    bot.save(db)?;
    Ok((
        A::LookAroundTriggered {
            bot_id,
            run_ref_id: fresh(),
            started_at_ms: ts,
        },
        created,
    ))
}

pub(super) fn dispatch(
    db: &Connection,
    suggestion_id: LookAroundSuggestionId,
    target: Option<SessionId>,
) -> Result<A> {
    let mut item = LookAroundSuggestion::get(db, &suggestion_id)?;
    require(item.status == Status::Pending)?;
    check_status()?;
    if !Bot::get(db, &item.bot_id)?.look_around.enabled {
        return Err(Error::Denied);
    }
    let scope = match &item.workspace_scope_id {
        Some(id) => {
            turns::admission::check_bind(db, id)?;
            workspace::current(db, id)?
        }
        None => WorkspaceScope::Unbound,
    };
    let bot = SessionTarget::DirectBot {
        bot_id: item.bot_id.clone(),
    };
    let mut session = match target {
        Some(id) => {
            let s = SessionSummary::get(db, &id)?;
            workspace::check(db, &s)?;
            if s.workspace != scope || s.target != bot {
                return Err(Error::Denied);
            }
            require(!s.is_running)?;
            s
        }
        None => sessions::create(db, bot, scope, Some(item.title.clone()))?,
    };
    // A local handoff does not authorize a model invocation or a tool call.
    sessions::append(
        db,
        &mut session,
        TimelineEntryKind::SystemNotice {
            code: None,
            message: format!("{} — {}", item.title, item.evidence_summary),
            severity: NoticeSeverity::Info,
        },
    )?;
    item.status = Status::Dispatched;
    item.save(db)?;
    Ok(A::LookAroundSuggestionDispatched {
        suggestion_id,
        session_id: session.session_id,
        turn_id: None,
    })
}

/// Integrates LookAround patrol suggestions into the timer-free `2s FYI Coalesce` burst folder.
pub fn record_patrol_fyi(
    coalescer: &mut coalesce::FyiCoalescer,
    suggestion: &LookAroundSuggestion,
    bot_display_name: String,
    now_ms: u64,
) -> coalesce::CoalesceOutcome {
    coalescer.push(
        coalesce::FyiNotice {
            bot_id: suggestion.bot_id.to_string(),
            bot_display_name,
            title: suggestion.title.clone(),
            detail: suggestion.evidence_summary.clone(),
            kind: coalesce::GroupNoticeKind::LookAroundSuggestion,
            timestamp_ms: suggestion.created_at_ms.get(),
        },
        now_ms,
    )
}

#[test]
fn inv_d57_i18n_01_patrol_languages() {
    for (tag, i) in [
        ("zh", 0),
        ("zh-Hans", 0),
        ("zh-TW", 1),
        ("zh-Hant-HK", 1),
        ("en-US", 2),
        ("ja-JP", 3),
        ("es-ES", 4),
        ("pt-BR", 5),
        ("fr-FR", 6),
    ] {
        assert_eq!(language_index(Some(tag)), i);
    }
    assert_eq!(language_index(None), 0);
}
