use super::*;
use hex_core::{
    CapabilityOverride as Mode, CapabilityResolver, CapabilityTarget as Target,
    GlobalCapabilityEntry as Global,
};
use std::collections::BTreeMap;

fn server_name(id: &McpServerId) -> Result<String> {
    valid(
        id.as_str().parse::<hex_core::ContentDigest>().is_ok()
            || uuid::Uuid::try_parse(id.as_str()).is_ok(),
    )?;
    Ok(id.to_string())
}

fn overrides(bot: &Bot) -> Result<BTreeMap<Target, Mode>> {
    let mut map = BTreeMap::new();
    for item in &bot.capability_overrides {
        let target = match &item.target {
            CapabilityOverrideTarget::Skill { skill_name } => {
                clean(skill_name)?;
                Target::Skill {
                    name: skill_name.clone(),
                }
            }
            CapabilityOverrideTarget::Connector { connector_id } => {
                valid(uuid::Uuid::try_parse(connector_id.as_str()).is_ok())?;
                Target::Connector {
                    connector_id: connector_id.to_string(),
                }
            }
            CapabilityOverrideTarget::McpServer { server_id } => Target::McpServer {
                server_name: server_name(server_id)?,
            },
            CapabilityOverrideTarget::McpTool {
                server_id,
                tool_name,
            } => {
                clean(tool_name)?;
                Target::McpTool {
                    server_name: server_name(server_id)?,
                    tool_name: tool_name.clone(),
                }
            }
        };
        let mode = match item.mode {
            CapabilityOverrideMode::Inherit => Mode::Inherit,
            CapabilityOverrideMode::ForceDisable => Mode::ForceDisable,
            CapabilityOverrideMode::ForceEnable => Mode::ForceEnable,
        };
        valid(map.insert(target, mode).is_none())?;
    }
    Ok(map)
}

pub(in crate::transport::wire) fn validate_bot(db: &Connection, bot: &mut Bot) -> Result<()> {
    if let Some(scope) = &bot.default_workspace_id {
        workspace::generation(db, scope)?;
        turns::admission::check_bind(db, scope)?;
    }
    patrol::validate(&bot.look_around)?;
    let old = Bot::find(db, &bot.bot_id)?;
    bot.look_around.last_run_at_ms = old.as_ref().and_then(|b| b.look_around.last_run_at_ms);
    if let Some(old) = old
        && (old.soul.soul_rev != bot.soul.soul_rev
            || old.tool_permissions != bot.tool_permissions
            || old.capability_overrides != bot.capability_overrides
            || old.default_workspace_id != bot.default_workspace_id
            || old.look_around != bot.look_around)
    {
        turns::approval::bot_changed(db, &bot.bot_id)?;
    }
    overrides(bot)?;
    // Estimates depend on live host registrations. Never restore a prior host's budget.
    bot.estimated_mcp_context_tokens = 0;
    Ok(())
}

pub(in crate::transport::wire) fn skill_enabled(
    bot: &Bot,
    name: &str,
    bound: bool,
) -> Result<bool> {
    let target = Target::Skill { name: name.into() };
    let global = Global {
        target: target.clone(),
        enabled: bound,
        available: bound,
    };
    Ok(CapabilityResolver::resolve_target(&target, &[global], &overrides(bot)?).effective_enabled)
}

pub(in crate::transport::wire) fn check_turn(
    db: &Connection,
    session: &SessionSummary,
    bot: &Bot,
) -> Result<()> {
    if bot.capability_overrides.is_empty() {
        return Ok(());
    }
    workspace::check(db, session)?;
    let modes = overrides(bot)?;
    let mut globals = Vec::new();
    for (target, mode) in &modes {
        if *mode != Mode::ForceEnable {
            continue;
        }
        let available = match target {
            Target::Connector { connector_id } => {
                Connector::find(db, &ConnectorId::new(connector_id))?.is_some_and(|c| {
                    c.view.status == ConnectorStatus::Connected && c.vault_key.is_some()
                })
            }
            Target::Skill { name } => {
                skills::bound(db, session.workspace.scope_id(), &bot.bot_id, name)?
            }
            // MCP process admission belongs to the host, never a persisted override.
            Target::McpServer { .. } | Target::McpTool { .. } => continue,
        };
        globals.push(Global {
            target: target.clone(),
            available,
            enabled: available,
        });
    }
    let resolved = CapabilityResolver::resolve(&globals, &modes);
    if globals
        .iter()
        .any(|g| !resolved[&g.target].effective_enabled)
    {
        return Err(Error::Denied);
    }
    Ok(())
}

fn mcp_catalog(
    k: &Kernel,
    s: &Session,
    scope: Option<WorkspaceScopeId>,
) -> Result<(Vec<Global>, Vec<hex_core::CachedMcpToolSchema>)> {
    let mut globals = vec![];
    let mut schemas = vec![];
    for scope in std::iter::once(None).chain(scope.map(Some)) {
        for (server, registration) in k.mcp_servers(s, scope)? {
            let name = server.server_id.to_string();
            globals.push(Global {
                target: Target::McpServer {
                    server_name: name.clone(),
                },
                enabled: server.enabled,
                available: server.enabled
                    && !matches!(
                        server.state,
                        McpServerState::Draining { .. } | McpServerState::Tripped { .. }
                    ),
            });
            for tool in &server.cached_tools {
                let schema = registration.and_then(|r| r.schema(&server.server_id, tool));
                globals.push(Global {
                    target: Target::McpTool {
                        server_name: name.clone(),
                        tool_name: tool.name.clone(),
                    },
                    enabled: true,
                    available: schema.is_some(),
                });
                schemas.extend(schema);
            }
        }
    }
    Ok((globals, schemas))
}

pub(in crate::transport::wire) fn check_host(
    k: &Kernel,
    s: &Session,
    session: &SessionId,
    mentions: &[BotId],
    reply: Option<ReplyTarget>,
    advice: Option<context::routing::Advice>,
) -> Result<(Option<WorkspaceScopeId>, Vec<Bot>)> {
    let id = session.clone();
    let mentions = mentions.to_vec();
    let (scope, bots) = k.store.db.call(move |db| {
        let session = SessionSummary::get(db, &id)?;
        workspace::check(db, &session)?;
        let bots =
            context::routing::preview(db, &session, &mentions, reply.as_ref(), advice.as_ref())?
                .iter()
                .map(|id| Bot::get(db, id))
                .collect::<Result<Vec<_>>>()?;
        Ok((session.workspace.scope_id().cloned(), bots))
    })?;
    for bot in &bots {
        k.check_capabilities(s, scope.clone(), bot)?;
    }
    k.sync_live_mcp_session(s, session, scope.clone())?;
    Ok((scope, bots))
}

impl Kernel {
    pub(in crate::transport::wire) fn check_capabilities(
        &self,
        s: &Session,
        scope: Option<WorkspaceScopeId>,
        bot: &Bot,
    ) -> Result<()> {
        self.turn_host.running()?;
        self.gate.application(s)?;
        if !bot
            .capability_overrides
            .iter()
            .any(|o| o.mode == CapabilityOverrideMode::ForceEnable)
        {
            return Ok(());
        }
        let modes = overrides(bot)?;
        let forced = |target: &Target| modes.get(target) == Some(&Mode::ForceEnable);
        if modes
            .keys()
            .any(|t| matches!(t, Target::Skill { .. }) && forced(t))
        {
            let R::SkillCatalog { bindings, .. } =
                self.list_skills(s, scope.clone(), Some(bot.bot_id.clone()))?
            else {
                return Err(Error::Invalid);
            };
            for t in modes.keys().filter(|t| forced(t)) {
                if let Target::Skill { name } = t
                    && !bindings.iter().any(|b| b.enabled && b.skill_name == *name)
                {
                    return Err(Error::Denied);
                }
            }
        }
        let mut required = modes
            .keys()
            .filter(|t| matches!(t, Target::McpServer { .. } | Target::McpTool { .. }) && forced(t))
            .peekable();
        if required.peek().is_some() {
            let (catalog, _) = mcp_catalog(self, s, scope)?;
            let effective = CapabilityResolver::resolve(&catalog, &modes);
            if required.any(|t| !effective[t].effective_enabled) {
                return Err(Error::Denied);
            }
        }
        Ok(())
    }
}

pub(in crate::transport::wire) fn project_bot(
    k: &Kernel,
    s: &Session,
    bot: &mut Bot,
) -> Result<()> {
    let modes = overrides(bot)?;
    if k.host.servers.is_empty() {
        bot.estimated_mcp_context_tokens = 0;
        return Ok(());
    }
    let (globals, schemas) = mcp_catalog(k, s, bot.default_workspace_id.clone())?;
    let resolved = CapabilityResolver::resolve(&globals, &modes);
    let enabled_bytes: usize = std::iter::once(None)
        .chain(bot.default_workspace_id.clone().map(Some))
        .try_fold(0usize, |acc, sc| {
            let sum = k
                .mcp_servers(s, sc)?
                .into_iter()
                .filter(|(srv, _)| srv.enabled)
                .filter_map(|(srv, _)| srv.exposed_schema_bytes)
                .fold(0usize, |a, n| a.saturating_add(n.get() as usize));
            Ok::<_, Error>(acc.saturating_add(sum))
        })?;
    bot.estimated_mcp_context_tokens = if enabled_bytes > hex_core::MAX_MCP_TOTAL_EXPOSURE_BYTES {
        crate::mcp::exposure::lazy_meta_tools_estimated_tokens()
    } else {
        hex_core::estimate_mcp_token_budget(&resolved, &schemas)
            .total_estimated_tokens
            .try_into()
            .map_err(|_| Error::Invalid)?
    };
    Ok(())
}
pub(in crate::transport::wire) fn project_bots(
    k: &Kernel,
    s: &Session,
    result: &mut R,
) -> Result<()> {
    match result {
        R::BotDetail { bot } => project_bot(k, s, bot)?,
        R::BotList { bots } => {
            for bot in bots {
                project_bot(k, s, bot)?;
            }
        }
        _ => return Err(Error::Invalid),
    }
    Ok(())
}
