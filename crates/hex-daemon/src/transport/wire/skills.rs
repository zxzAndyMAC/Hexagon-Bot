//! A binding pins the selected layer as well as the manifest digest. Never
//! rebind a removed bot override to identical bytes in a lower layer.
use super::*;
use crate::skills::{Catalog, Summary};
use hex_core::harness_primitives as h;
use resources::Owner;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Binding {
    id: String,
    scope: SkillScope,
    binding: SkillBindingSummary,
}
record!(Binding, String, id);

fn key(
    scope: Option<&WorkspaceScopeId>,
    generation: Option<&str>,
    bot: Option<&BotId>,
    name: &str,
) -> Result<String> {
    Ok(hex_core::sha256(json(&(scope, generation, bot, name))?.as_bytes()).to_hex())
}

pub(super) fn bound(
    db: &Connection,
    scope: Option<&WorkspaceScopeId>,
    bot: &BotId,
    name: &str,
) -> Result<bool> {
    let generation = scope.map(|id| workspace::generation(db, id)).transpose()?;
    let key = key(scope, generation.as_deref(), Some(bot), name)?;
    Ok(Binding::find(db, &key)?.is_some_and(|entry| entry.binding.enabled))
}

struct View<'a> {
    owner: Owner,
    bot: Option<BotId>,
    context: h::SkillResolutionContext,
    picks: Vec<std::path::PathBuf>,
    catalog: Catalog<'a>,
    created: Vec<SkillManifestSummary>,
}
impl View<'_> {
    fn key(&self, name: &str) -> Result<String> {
        key(
            self.owner.scope.as_ref(),
            self.owner.generation.as_deref(),
            self.bot.as_ref(),
            name,
        )
    }
    fn project(&self, s: Summary) -> Result<SkillManifestSummary> {
        let m = s.manifest;
        let scope = match m.scope() {
            h::SkillScope::Bot(_) => SkillScope::Bot {
                bot_id: self.bot.clone().ok_or(Error::Denied)?,
            },
            h::SkillScope::Workspace(_) => SkillScope::Workspace {
                workspace_scope_id: self.owner.scope.clone().ok_or(Error::Denied)?,
            },
            h::SkillScope::Global => SkillScope::Global,
        };
        let slash_command = s.slash.map(|x| SlashCommandSummary {
            command: x.command().into(),
            description: x.description().into(),
            target: match x.target() {
                h::SlashCommandTarget::Skill(n) => SlashCommandTarget::Skill {
                    skill_name: n.clone(),
                },
                h::SlashCommandTarget::Builtin(n) => {
                    SlashCommandTarget::Builtin { name: n.clone() }
                }
                h::SlashCommandTarget::TriggerAlias(n) => {
                    SlashCommandTarget::TriggerAlias { alias: n.clone() }
                }
            },
            min_autonomy: super::tier(x.min_autonomy() as u8),
        });
        let lifecycle_hook = s
            .hook
            .map(|x| -> Result<_> {
                Ok(LifecycleHookSpecSummary {
                    hook_id: x.id().into(),
                    event: match x.event() {
                        h::LifecycleHookEvent::PreTool => LifecycleHookEvent::PreTool,
                        h::LifecycleHookEvent::PostTool => LifecycleHookEvent::PostTool,
                        h::LifecycleHookEvent::TurnStart => LifecycleHookEvent::TurnStart,
                        h::LifecycleHookEvent::TurnEnd => LifecycleHookEvent::TurnEnd,
                        h::LifecycleHookEvent::WorktreeSetup => LifecycleHookEvent::WorktreeSetup,
                    },
                    timeout_ms: safe(x.timeout_ms())?,
                    on_nonzero_exit: match x.on_nonzero_exit() {
                        h::HookExitPolicy::BlockWithFeedback => HookExitPolicy::BlockWithFeedback,
                        h::HookExitPolicy::LogOnly => HookExitPolicy::LogOnly,
                        h::HookExitPolicy::FailClosed => HookExitPolicy::FailClosed,
                    },
                })
            })
            .transpose()?;
        Ok(SkillManifestSummary {
            name: m.name().into(),
            trigger_description: m.trigger_description().into(),
            scope,
            content_digest: m.content_digest().to_hex().into(),
            revision: safe(m.revision().get())?,
            slash_command,
            lifecycle_hook,
        })
    }
    fn apply(&mut self, b: &SkillBindingSummary) -> Result<()> {
        let binding = h::SkillBinding {
            target: h::SkillBindingTarget::Bot(self.context.target_bot.ok_or(Error::Denied)?),
            skill_name: b.skill_name.clone(),
            content_digest: b
                .content_digest
                .as_str()
                .parse()
                .map_err(|_| Error::Invalid)?,
            enabled: b.enabled,
        };
        if b.enabled
            && let Some(m) = self
                .created
                .iter()
                .find(|m| m.name == b.skill_name && m.content_digest == b.content_digest)
        {
            require(
                self.discover()?
                    .iter()
                    .filter(|m| m.name == b.skill_name && m.content_digest == b.content_digest)
                    .count()
                    == 1,
            )?;
            return settings::manifests::eligible(m, &self.context, &binding);
        }
        self.catalog.bind(&self.context, binding)?;
        if b.enabled {
            // Exercise the same eligibility and digest check as consumption.
            // No manifest body enters a response or an execution channel.
            self.catalog.inject(&self.context, &b.skill_name)?;
        }
        Ok(())
    }
    fn discover(&self) -> Result<Vec<SkillManifestSummary>> {
        let mut found = self
            .catalog
            .discover(&self.context)?
            .into_iter()
            .map(|s| self.project(s))
            .collect::<Result<Vec<_>>>()?;
        for entry in &self.created {
            require(
                !found
                    .iter()
                    .any(|m| m.name == entry.name && m.scope == entry.scope),
            )?;
            found.push(entry.clone());
        }
        Ok(found)
    }
}
fn current(db: &Connection, owner: &Owner, bot: Option<&BotId>) -> Result<()> {
    if let Some(id) = bot {
        Bot::get(db, id)?;
    }
    if let Some(scope) = &owner.scope {
        require(Some(workspace::generation(db, scope)?) == owner.generation)?;
    }
    Ok(())
}
impl Kernel {
    fn skill_view<'a>(
        &'a self,
        s: &'a Session,
        scope: Option<WorkspaceScopeId>,
        bot: Option<BotId>,
        mount: bool,
    ) -> Result<View<'a>> {
        let owner = self.owner(s, None, scope.clone())?;
        let (o, b) = (owner.clone(), bot.clone());
        let created = self.store.db.call(move |db| {
            current(db, &o, b.as_ref())?;
            settings::manifests::visible(db, &o, b.as_ref(), mount)
        })?;
        let context = h::SkillResolutionContext {
            target_bot: bot
                .as_ref()
                .map(|id| id.as_str().parse().map_err(|_| Error::Invalid))
                .transpose()?,
            workspace_scope_id: scope
                .as_ref()
                .map(|id| {
                    let (_, d) = id.as_str().split_once('-').ok_or(Error::Invalid)?;
                    Ok::<_, Error>(hex_core::WorkspaceScopeId::from_digest(
                        d.parse().map_err(|_| Error::Invalid)?,
                    ))
                })
                .transpose()?,
        };
        let mut catalog = Catalog::new(&self.gate, s)?;
        let mut picks = vec![];
        if mount {
            let root = crate::upgrade::data_root(&self.store.root).canonicalize()?;
            let mut add = |layer, path: std::path::PathBuf| -> Result<()> {
                if path.try_exists()? {
                    catalog.mount_pick(layer, &path)?;
                }
                Ok(())
            };
            add(h::SkillScope::Global, root.join("skills"))?;
            if let Some(w) = context.workspace_scope_id {
                picks = self.skill_paths(&owner)?;
                if picks.is_empty() {
                    return Err(Error::Denied);
                }
                for path in &picks {
                    add(h::SkillScope::Workspace(w), path.join(".hexagon/skills"))?;
                }
            }
            if let Some(b) = context.target_bot {
                add(
                    h::SkillScope::Bot(b),
                    root.join("bots").join(b.to_string()).join("skills"),
                )?;
            }
        }
        Ok(View {
            owner,
            bot,
            context,
            catalog,
            created,
            picks,
        })
    }

    pub(super) fn check_skill_creation(
        &self,
        s: &Session,
        scope: &SkillScope,
        name: &str,
    ) -> Result<()> {
        let (workspace, bot) = match scope {
            SkillScope::Global => (None, None),
            SkillScope::Workspace { workspace_scope_id } => {
                (Some(workspace_scope_id.clone()), None)
            }
            SkillScope::Bot { bot_id } => (None, Some(bot_id.clone())),
        };
        let view = self.skill_view(s, workspace, bot, true)?;
        require(
            !view
                .discover()?
                .iter()
                .any(|m| m.name == name && &m.scope == scope),
        )?;
        if !view.picks.is_empty() {
            require(self.skill_paths(&view.owner)? == view.picks)?;
        }
        Ok(())
    }

    pub(super) fn list_skills(
        &self,
        s: &Session,
        scope: Option<WorkspaceScopeId>,
        bot: Option<BotId>,
    ) -> Result<R> {
        let mut view = self.skill_view(s, scope.clone(), bot.clone(), true)?;
        let mut manifests = view.discover()?;
        let mut checked = vec![];
        if scope.is_none() {
            // A null filter is discovery over this launcher's live picks.
            // It never authorizes a workspace binding without its scope.
            for id in self.picked_scopes()? {
                let mut local = self.skill_view(s, Some(id), bot.clone(), false)?;
                let Some(w) = local.context.workspace_scope_id else {
                    return Err(Error::Denied);
                };
                let paths = self.skill_paths(&local.owner)?;
                if paths.is_empty() {
                    continue;
                }
                for path in &paths {
                    let root = path.join(".hexagon/skills");
                    if root.try_exists()? {
                        local
                            .catalog
                            .mount_pick(h::SkillScope::Workspace(w), &root)?;
                    }
                }
                manifests.extend(local.discover()?);
                if manifests.len() > 256 {
                    return Err(Error::Exhausted);
                }
                checked.push((local.owner, paths));
            }
        }
        let mut bindings = Vec::new();
        if let Some(id) = view.bot.clone() {
            let bot = self.store.db.call(move |db| Bot::get(db, &id))?;
            let keys = manifests
                .iter()
                .map(|m| view.key(&m.name))
                .collect::<Result<std::collections::BTreeSet<_>>>()?;
            let saved = self.store.db.call(move |db| {
                keys.iter()
                    .filter_map(|k| Binding::find(db, k).transpose())
                    .collect::<Result<Vec<_>>>()
            })?;
            for entry in saved {
                let mut b = entry.binding;
                b.enabled &= manifests.iter().any(|m| {
                    m.scope == entry.scope
                        && m.name == b.skill_name
                        && m.content_digest == b.content_digest
                });
                b.enabled = w3_bots::skill_enabled(&bot, &b.skill_name, b.enabled)?;
                if b.enabled && view.apply(&b).is_err() {
                    b.enabled = false;
                }
                bindings.push(b);
            }
        }
        if view.owner.scope.is_some() {
            checked.push((view.owner.clone(), view.picks));
        }
        for (owner, paths) in &checked {
            require(self.skill_paths(owner)? == *paths)?;
        }
        let View { owner, bot, .. } = view;
        self.store.db.call(move |db| {
            for (picked, _) in checked {
                current(db, &picked, None)?;
            }
            current(db, &owner, bot.as_ref())
        })?;
        Ok(R::SkillCatalog {
            manifests,
            bindings,
        })
    }
    pub(super) fn skill(&self, s: &Session, c: C) -> Result<A> {
        let (bot, scope, name, digest) = match c {
            C::BindBotSkill {
                bot_id,
                workspace_scope_id,
                skill_name,
                content_digest,
                credential_ref: None,
            } => (bot_id, workspace_scope_id, skill_name, Some(content_digest)),
            C::UnbindBotSkill {
                bot_id,
                workspace_scope_id,
                skill_name,
            } => (bot_id, workspace_scope_id, skill_name, None),
            _ => return Err(Error::Denied),
        };
        clean(&name)?;
        let mut view = self.skill_view(s, scope, Some(bot.clone()), digest.is_some())?;
        let id = view.key(&name)?;
        let k = id.clone();
        let prior = self.store.db.call(move |db| Binding::find(db, &k))?;
        let entry = if let Some(content_digest) = digest {
            let scope = view
                .discover()?
                .into_iter()
                .find(|m| m.name == name && m.content_digest == content_digest)
                .ok_or(Error::Denied)?
                .scope;
            Binding {
                id,
                scope,
                binding: SkillBindingSummary {
                    target: SkillBindingTarget::Bot {
                        bot_id: bot.clone(),
                    },
                    skill_name: name,
                    content_digest,
                    enabled: true,
                    credential_ref: None,
                },
            }
        } else {
            let mut old = prior.as_ref().ok_or(Error::Denied)?.binding.clone();
            old.enabled = false;
            Binding {
                id,
                scope: prior.as_ref().ok_or(Error::Denied)?.scope.clone(),
                binding: old,
            }
        };
        if entry.binding.enabled {
            let id = bot.clone();
            let current = self.store.db.call(move |db| Bot::get(db, &id))?;
            if !w3_bots::skill_enabled(&current, &entry.binding.skill_name, true)? {
                return Err(Error::Denied);
            }
        }
        view.apply(&entry.binding)?;
        if !view.picks.is_empty() {
            require(self.skill_paths(&view.owner)? == view.picks)?;
        }
        let owner = view.owner;
        self.store.db.write(move |db| {
            current(db, &owner, Some(&bot))?;
            require(json(&Binding::find(db, &entry.id)?)? == json(&prior)?)?;
            if entry.binding.enabled
                && !w3_bots::skill_enabled(&Bot::get(db, &bot)?, &entry.binding.skill_name, true)?
            {
                return Err(Error::Denied);
            }
            entry.save(db)?;
            Ok(A::BotSkillBindingUpdated {
                binding: entry.binding,
            })
        })
    }
}
