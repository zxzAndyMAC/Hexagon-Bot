use super::*;
use std::collections::HashSet;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS wire_records(kind TEXT NOT NULL,id TEXT NOT NULL,body TEXT NOT NULL,
         PRIMARY KEY(kind,id));
         CREATE TABLE IF NOT EXISTS wire_drivers(name TEXT PRIMARY KEY,id TEXT UNIQUE NOT NULL);")?;
    Ok(())
}
pub(in crate::transport::wire) const DEFAULT_BOT_DISPLAY_NAME: &str = "Hexagon";

pub(super) fn seed(db: &Connection) -> Result<()> {
    // Legacy databases have no independent factory identity. Even a matching
    // ID, row and creation time can belong to a user bot after clock rollback.
    let initialized: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM wire_drivers)
             OR EXISTS(SELECT 1 FROM wire_records WHERE kind IN ('FactorySeed','Bot','FallbackChain'))",
        [],
        |row| row.get(0),
    )?;
    if initialized {
        return Ok(());
    }
    let mut slots = vec![];
    for name in ["offline", "backup"] {
        let backend_id = BackendId::new(fresh());
        db.execute(
            "INSERT INTO wire_drivers VALUES(?,?)",
            [name, backend_id.as_str()],
        )?;
        slots.push(FallbackSlot {
            backend_id,
            model_id: format!("demo-{name}"),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        });
    }
    let chain_id = save_chain(db, None, "Offline demo".into(), true, slots)?.chain_id;
    let bot = save_bot(
        db,
        None,
        (DEFAULT_BOT_DISPLAY_NAME.into(), "accent".into()),
        "Offline local text analysis".into(),
        chain_id,
        ToolPermissionProfile::StandardWorkspace,
        Default::default(),
    )?;
    // Only this first-run transaction writes provenance. It attests creation,
    // never consent to roll back later profile or permission edits.
    db.execute(
        "INSERT INTO wire_records(kind,id,body) VALUES('FactorySeed','v1',?)",
        [json(&bot.bot_id)?],
    )?;
    Ok(())
}

fn referenced_bots(db: &Connection) -> Result<HashSet<BotId>> {
    // Groups have no archive flag. Their membership is independent of chat history.
    let mut ids: HashSet<_> = Group::all(db)?
        .into_iter()
        .flat_map(|group| group.member_bot_ids)
        .collect();
    for session in SessionSummary::all(db)? {
        if !session.archived
            && let SessionTarget::DirectBot { bot_id } = session.target
        {
            ids.insert(bot_id);
        }
    }
    Ok(ids)
}

fn ranked<T: Record + Clone>(
    rows: Vec<T>,
    referenced: &HashSet<T::Key>,
    updated: impl Fn(&T) -> SafeU64,
    wrap: impl Fn(Vec<T>) -> R,
) -> Result<R>
where
    T::Key: Ord + std::hash::Hash,
{
    let mut order: Vec<_> = rows.iter().collect();
    let rank = |row: &T| (referenced.contains(row.id()), updated(row));
    order.sort_unstable_by(|a, b| rank(b).cmp(&rank(a)).then_with(|| b.id().cmp(a.id())));
    let kept = FrameBudget::for_list(&wrap(vec![]))?.take_vec(order)?;
    // Priority selects survivors under pressure. Preserve roster order on a full fit.
    if kept.len() == rows.len() {
        Ok(wrap(rows))
    } else {
        Ok(wrap(kept.into_iter().cloned().collect()))
    }
}

pub(super) fn list_bots(k: &Kernel, s: &Session) -> Result<R> {
    let (mut result, ids) = k.store.db.call(|db| {
        Ok((
            R::BotList {
                bots: Bot::all(db)?,
            },
            referenced_bots(db)?,
        ))
    })?;
    w3_bots::project_bots(k, s, &mut result)?;
    let R::BotList { bots } = result else {
        return Err(Error::Invalid);
    };
    ranked(bots, &ids, |b| b.updated_at_ms, |bots| R::BotList { bots })
}

pub(super) fn query(db: &Connection, q: Q) -> Result<R> {
    match q {
        Q::GetBot { bot_id } => Ok(R::BotDetail {
            bot: Bot::get(db, &bot_id)?,
        }),
        Q::ListGroups => {
            let mut ids = HashSet::new();
            for session in SessionSummary::all(db)? {
                if !session.archived
                    && let SessionTarget::GroupChat { group_id } = session.target
                {
                    ids.insert(group_id);
                }
            }
            ranked(
                Group::all(db)?,
                &ids,
                |g| g.updated_at_ms,
                |groups| R::GroupList { groups },
            )
        }
        Q::GetGroup { group_id } => Ok(R::GroupDetail {
            group: Group::get(db, &group_id)?,
        }),
        Q::ListFallbackChains => {
            let bots = referenced_bots(db)?;
            let ids = Bot::all(db)?
                .into_iter()
                .filter(|b| bots.contains(&b.bot_id))
                .map(|b| b.fallback_chain_id)
                .collect();
            ranked(
                FallbackChain::all(db)?,
                &ids,
                |c| c.updated_at_ms,
                |chains| R::FallbackChainList { chains },
            )
        }
        _ => Err(Error::Rpc(ErrorCode::Unsupported)),
    }
}
fn estimate(text: &str) -> u32 {
    (text.chars().count() as u32).div_ceil(4)
}
fn soul(markdown: String, old: Option<&Soul>) -> Result<Soul> {
    clean_optional_catalog_text(&markdown, 32 * 1024, true)?;
    Ok(Soul {
        estimated_tokens: estimate(&markdown),
        markdown,
        soul_rev: old
            .map_or(SafeU64::ZERO, |s| s.soul_rev)
            .checked_add(1)
            .ok_or(Error::Invalid)?,
        updated_at_ms: now()?,
    })
}
#[derive(Default)]
pub(super) struct BotSettings {
    default_workspace_id: Option<WorkspaceScopeId>,
    capability_overrides: Option<Vec<CapabilityOverride>>,
    look_around: Option<LookAroundConfig>,
}
pub(super) fn save_bot(
    db: &Connection,
    id: Option<BotId>,
    (display_name, color_token): (String, String),
    markdown: String,
    fallback_chain_id: FallbackChainId,
    tool_permissions: ToolPermissionProfile,
    settings: BotSettings,
) -> Result<Bot> {
    clean_catalog_text(&display_name, 128, false)?;
    clean_identifier_token(&color_token, 64)?;
    let old = id.as_ref().map(|i| Bot::get(db, i)).transpose()?;
    let chain = FallbackChain::get(db, &fallback_chain_id)?;
    require(
        chain.shared
            || !Bot::all(db)?.iter().any(|b| {
                b.fallback_chain_id == fallback_chain_id && Some(&b.bot_id) != id.as_ref()
            }),
    )?;
    let ts = now()?;
    let mut bot = Bot {
        bot_id: id.unwrap_or_else(|| BotId::new(fresh())),
        display_name,
        color_token,
        soul: soul(markdown, old.as_ref().map(|b| &b.soul))?,
        fallback_chain_id,
        tool_permissions,
        created_at_ms: old.as_ref().map_or(ts, |b| b.created_at_ms),
        updated_at_ms: ts,
        default_workspace_id: settings
            .default_workspace_id
            .or_else(|| old.as_ref().and_then(|b| b.default_workspace_id.clone())),
        capability_overrides: settings.capability_overrides.unwrap_or_else(|| {
            old.as_ref()
                .map_or_else(Vec::new, |b| b.capability_overrides.clone())
        }),
        estimated_mcp_context_tokens: old.as_ref().map_or(0, |b| b.estimated_mcp_context_tokens),
        avatar: old.as_ref().and_then(|b| b.avatar.clone()),
        persona: old.as_ref().and_then(|b| b.persona.clone()),
        look_around: settings
            .look_around
            .unwrap_or_else(|| old.map_or_else(LookAroundConfig::default, |b| b.look_around)),
    };
    w3_bots::validate_bot(db, &mut bot)?;
    bot.save(db)?;
    Ok(bot)
}
pub(super) fn save_chain(
    db: &Connection,
    id: Option<FallbackChainId>,
    name: String,
    shared: bool,
    slots: Vec<FallbackSlot>,
) -> Result<FallbackChain> {
    clean_catalog_text(&name, 128, false)?;
    valid((1..=32).contains(&slots.len()))?;
    let mut updated_at_ms = now()?;
    if let Some(id) = &id {
        updated_at_ms = updated_at_ms.max(
            FallbackChain::get(db, id)?
                .updated_at_ms
                .checked_add(1)
                .ok_or(Error::Invalid)?,
        );
        require(
            shared
                || Bot::all(db)?
                    .iter()
                    .filter(|b| &b.fallback_chain_id == id)
                    .count()
                    <= 1,
        )?;
    }
    let mut seen = HashSet::new();
    for s in &slots {
        valid(seen.insert((&s.backend_id, &s.model_id)))?;
        valid(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wire_drivers WHERE id=?)",
            [s.backend_id.as_str()],
            |r| r.get(0),
        )?)?;
        clean_model_id(&s.model_id)?;
        for x in [&s.effort, &s.permission_profile].into_iter().flatten() {
            clean_identifier_token(x, 64)?;
        }
    }
    let chain = FallbackChain {
        chain_id: id.unwrap_or_else(|| FallbackChainId::new(fresh())),
        name,
        shared,
        slots,
        updated_at_ms,
    };
    chain.save(db)?;
    Ok(chain)
}
pub(super) fn save_group(
    db: &Connection,
    id: Option<GroupId>,
    display_name: String,
    color_token: String,
    member_bot_ids: Vec<BotId>,
    policy: GroupPolicy,
) -> Result<Group> {
    clean_catalog_text(&display_name, 128, false)?;
    clean_identifier_token(&color_token, 64)?;
    let n = member_bot_ids.len();
    valid(
        (1..=32).contains(&n)
            && (1..=3).contains(&policy.max_bot_hops)
            && member_bot_ids.iter().collect::<HashSet<_>>().len() == n,
    )?;
    match &policy.routing_mode {
        GroupRoutingMode::SmartRoute { max_active_bots } => valid(*max_active_bots > 0)?,
        GroupRoutingMode::LeadBot { lead_bot_id } => valid(member_bot_ids.contains(lead_bot_id))?,
        GroupRoutingMode::MentionOnly => {}
    }
    for b in &member_bot_ids {
        Bot::get(db, b)?;
    }
    let old = id.as_ref().map(|i| Group::get(db, i)).transpose()?;
    let sessions = match &old {
        Some(previous) => idle_group_sessions(db, &previous.group_id)?,
        None => Vec::new(),
    };
    let ts = now()?;
    if let Some(old) = &old
        && old.display_name != display_name
    {
        sessions::rename_group(db, &old.group_id, &display_name)?;
    }
    let group = Group {
        group_id: id.unwrap_or_else(|| GroupId::new(fresh())),
        display_name,
        color_token,
        member_bot_ids,
        policy,
        created_at_ms: old.as_ref().map_or(ts, |g| g.created_at_ms),
        updated_at_ms: ts,
        avatar: old.as_ref().and_then(|g| g.avatar.clone()),
    };
    group.save(db)?;
    if let Some(previous) = old {
        let mut removed = previous.member_bot_ids;
        removed.retain(|id| !group.member_bot_ids.contains(id));
        if !removed.is_empty() && !sessions.is_empty() {
            w3_bots::members_removed(db, &sessions, &removed)?;
        }
    }
    Ok(group)
}

fn idle_group_sessions(db: &Connection, id: &GroupId) -> Result<Vec<SessionId>> {
    let mut ids = Vec::new();
    for s in SessionSummary::all(db)? {
        if let SessionTarget::GroupChat { group_id } = &s.target
            && group_id == id
        {
            require(!s.is_running)?;
            ids.push(s.session_id);
        }
    }
    Ok(ids)
}

pub(super) fn command(db: &Connection, c: C) -> Result<A> {
    Ok(match c {
        C::UpsertBot {
            bot_id,
            display_name,
            color_token,
            soul_markdown,
            fallback_chain_id,
            tool_permissions,
            default_workspace_id,
            capability_overrides,
            look_around,
        } => A::BotSaved {
            bot: save_bot(
                db,
                bot_id,
                (display_name, color_token),
                soul_markdown,
                fallback_chain_id,
                tool_permissions,
                BotSettings {
                    default_workspace_id,
                    capability_overrides,
                    look_around,
                },
            )?,
        },
        C::UpsertGroup {
            group_id,
            display_name,
            color_token,
            member_bot_ids,
            policy,
        } => A::GroupSaved {
            group: save_group(
                db,
                group_id,
                display_name,
                color_token,
                member_bot_ids,
                policy,
            )?,
        },
        C::UpsertFallbackChain {
            chain_id,
            name,
            shared,
            slots,
        } => A::FallbackChainSaved {
            chain: save_chain(db, chain_id, name, shared, slots)?,
        },
        C::DeleteFallbackChain { chain_id } => {
            require(
                !Bot::all(db)?
                    .iter()
                    .any(|b| b.fallback_chain_id == chain_id),
            )?;
            FallbackChain::remove(db, &chain_id)?;
            A::FallbackChainDeleted { chain_id }
        }
        C::DeleteGroup { group_id } => {
            require(!SessionSummary::all(db)?.iter().any(
                |s| matches!(&s.target,SessionTarget::GroupChat{group_id:id} if *id==group_id),
            ))?;
            group_tasks::delete_group(db, &group_id)?;
            Group::remove(db, &group_id)?;
            A::GroupDeleted { group_id }
        }
        C::DeleteBot { bot_id } => {
            require(
                !Group::all(db)?
                    .iter()
                    .any(|g| g.member_bot_ids.contains(&bot_id))
                    && !SessionSummary::all(db)?.iter().any(
                        |s| matches!(&s.target,SessionTarget::DirectBot{bot_id:id} if *id==bot_id),
                    ),
            )?;
            w3_bots::delete_bot(db, &bot_id)?;
            Bot::remove(db, &bot_id)?;
            A::BotDeleted { bot_id }
        }
        C::UpdateBotSoul {
            bot_id,
            expected_soul_rev,
            markdown,
        } => {
            let mut bot = Bot::get(db, &bot_id)?;
            require(bot.soul.soul_rev == expected_soul_rev)?;
            bot.soul = soul(markdown, Some(&bot.soul))?;
            bot.updated_at_ms = bot.soul.updated_at_ms;
            turns::approval::bot_changed(db, &bot_id)?;
            bot.save(db)?;
            A::BotSoulUpdated {
                bot_id,
                soul: bot.soul,
            }
        }
        C::PolishBotSoul { bot_id, mode } => {
            let base = Bot::get(db, &bot_id)?.soul;
            let proposed_markdown = match mode {
                SoulPolishMode::Condense => base
                    .markdown
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                SoulPolishMode::Clarify => base
                    .markdown
                    .lines()
                    .map(|s| format!("- {}", s.trim()))
                    .collect::<Vec<_>>()
                    .join("\n"),
                SoulPolishMode::CustomInstruction { .. } => return Err(Error::Exhausted),
            };
            clean_catalog_text(&proposed_markdown, 32 * 1024, true)?;
            A::BotSoulPolished {
                result: SoulPolishResult {
                    bot_id,
                    base_soul_rev: base.soul_rev,
                    diff_preview: format!("- {}\n+ {}", base.markdown, proposed_markdown),
                    estimated_tokens_before: base.estimated_tokens,
                    estimated_tokens_after: estimate(&proposed_markdown),
                    proposed_markdown,
                },
            }
        }
        _ => return Err(Error::Rpc(ErrorCode::Unsupported)),
    })
}
pub(super) fn demo_slots(db: &Connection) -> Result<Vec<FallbackSlot>> {
    let mut stmt = db.prepare(
        "SELECT name,id FROM wire_drivers WHERE name IN ('offline','backup') ORDER BY rowid",
    )?;
    Ok(stmt
        .query_map([], |r| {
            Ok(FallbackSlot {
                backend_id: BackendId::new(r.get::<_, String>(1)?),
                model_id: format!("demo-{}", r.get::<_, String>(0)?),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[test]
fn d84_seed_identity_is_created_once_and_never_reassigned() -> Result<()> {
    let db = Connection::open_in_memory()?;
    init(&db)?;
    turns::prepare(&db)?;
    seed(&db)?;
    let mut old = Bot::all(&db)?.pop().ok_or(Error::Invalid)?;
    let identity = || {
        db.query_row(
            "SELECT body FROM wire_records WHERE kind='FactorySeed' AND id='v1'",
            [],
            |r| r.get::<_, String>(0),
        )
    };
    assert_eq!(identity()?, json(&old.bot_id)?);
    old.display_name = "Offline demo".into();
    old.tool_permissions = ToolPermissionProfile::ReadOnly;
    old.save(&db)?;
    seed(&db)?;
    assert_eq!(Bot::get(&db, &old.bot_id)?, old);
    Bot::remove(&db, &old.bot_id)?;
    seed(&db)?;
    assert!(Bot::all(&db)?.is_empty());
    assert_eq!(identity()?, json(&old.bot_id)?);
    Ok(())
}

#[test]
fn v44_agy_catalog_preserves_hired_soul_and_reopened_readonly_mode() -> Result<()> {
    let db = Connection::open_in_memory()?;
    init(&db)?;
    turns::prepare(&db)?;
    seed(&db)?;
    let b = Bot::all(&db)?.pop().ok_or(Error::Invalid)?;
    let save = |markdown| {
        command(
            &db,
            C::UpsertBot {
                bot_id: Some(b.bot_id.clone()),
                display_name: b.display_name.clone(),
                color_token: b.color_token.clone(),
                soul_markdown: markdown,
                fallback_chain_id: b.fallback_chain_id.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )
    };
    let full = "x".repeat(32 * 1024);
    save(full.clone())?;
    assert!(save(format!("{full}x")).is_err());
    let R::BotDetail { bot } = query(&db, Q::GetBot { bot_id: b.bot_id })? else {
        return Err(Error::Invalid);
    };
    assert_eq!(bot.soul.markdown, full);
    assert_eq!(bot.tool_permissions, ToolPermissionProfile::ReadOnly);
    Ok(())
}
