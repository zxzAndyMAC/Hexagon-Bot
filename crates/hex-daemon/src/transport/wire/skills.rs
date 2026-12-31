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
    // Legacy records lack hook provenance and must remain pinned until rebound.
    #[serde(default)]
    had_lifecycle_hook: Option<bool>,
    #[serde(default)]
    created: bool,
}
record!(Binding, String, id);

impl Binding {
    fn accepts(&self, digest: &Sha256Hex, has_hook: bool) -> bool {
        self.binding.content_digest == *digest
            || (matches!(self.scope, SkillScope::Workspace { .. })
                && !self.created
                && !has_hook
                && self.had_lifecycle_hook == Some(false))
    }
}

const MAX_TURN_SKILLS_BYTES: usize = 16 * 1024;
pub(super) struct ResolvedTurnSkill {
    pub name: String,
    pub digest: hex_core::ContentDigest,
    pub markdown: String,
}

pub(super) fn resolve_bound_skills_for_turn(
    db: &Connection,
    session: &SessionSummary,
    bot: &Bot,
    root: Option<&w3_work::files::Root>,
) -> Result<Vec<ResolvedTurnSkill>> {
    let scope = session.workspace.scope_id();
    let generation = scope.map(|id| workspace::generation(db, id)).transpose()?;
    let mut skills = Vec::new();
    let mut bytes = "## Active Skills\n".len();
    let mut q = db.prepare_cached("SELECT body FROM wire_records WHERE kind='Binding'
        AND json_extract(body,'$.binding.target.bot_id')=?1 AND json_extract(body,'$.binding.enabled')=1")?;
    let mut rows = q.query([bot.bot_id.as_str()])?;
    while let Some(row) = rows.next()? {
        let entry: Binding = decode(row.get(0)?)?;
        let name = &entry.binding.skill_name;
        if entry.id != key(scope, generation.as_deref(), Some(&bot.bot_id), name)?
            || !w3_bots::skill_enabled(bot, name, entry.binding.enabled)?
        {
            continue;
        }
        workspace::check(db, session)?;
        let (digest, body) = entry.resolve(db, session, bot, generation.as_deref(), root)?;
        let markdown = format!("### {name}\n{body}");
        bytes += markdown.len() + if skills.is_empty() { 0 } else { 2 };
        if bytes > MAX_TURN_SKILLS_BYTES {
            return Err(Error::Public(
                ErrorCode::QuotaExhausted,
                "Bound skills exceed 16 KiB. Shorten or unbind a skill before retrying.",
            ));
        }
        skills.push(ResolvedTurnSkill {
            name: name.clone(),
            digest,
            markdown,
        });
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

impl Binding {
    fn resolve(
        &self,
        db: &Connection,
        session: &SessionSummary,
        bot: &Bot,
        generation: Option<&str>,
        root: Option<&w3_work::files::Root>,
    ) -> Result<(hex_core::ContentDigest, String)> {
        use rusqlite::OptionalExtension;
        let name = &self.binding.skill_name;
        let source_generation = match &self.scope {
            SkillScope::Workspace { workspace_scope_id } => {
                require(session.workspace.scope_id() == Some(workspace_scope_id))?;
                generation
            }
            SkillScope::Bot { bot_id } => {
                require(*bot_id == bot.bot_id)?;
                None
            }
            SkillScope::Global => None,
        };
        let id =
            hex_core::sha256(json(&(name, &self.scope, source_generation))?.as_bytes()).to_hex();
        let created: Option<String> = db.query_row(
            "SELECT json_extract(body,'$.body') FROM wire_records WHERE kind='CreatedSkill' AND id=?",
            [id], |r| r.get(0)).optional()?;
        if let Some(body) = created {
            let digest = hex_core::sha256(body.as_bytes());
            require(
                (self.created || self.had_lifecycle_hook.is_none())
                    && digest.to_hex() == self.binding.content_digest.as_str(),
            )?;
            hex_core::SecretRedactor::new()
                .inspect_workspace_source(&body)
                .map_err(|_| Error::Denied)?;
            return Ok((digest, body));
        }
        require(!self.created)?;
        if matches!(self.scope, SkillScope::Global) {
            // The daemon database is under db/ or the legacy run/ directory.
            let database = std::path::Path::new(db.path().ok_or(Error::Denied)?);
            require(database.ends_with("db/main.sqlite") || database.ends_with("run/main.sqlite"))?;
            let data = database.ancestors().nth(2).ok_or(Error::Denied)?;
            let (summary, body) = crate::skills::read_global_skill(&data.join("skills"), name)
                .map_err(|_| Error::Denied)?;
            let digest = summary.manifest.content_digest();
            require(digest.to_hex() == self.binding.content_digest.as_str())?;
            return Ok((digest, body));
        }
        let SkillScope::Workspace {
            workspace_scope_id: scope,
        } = &self.scope
        else {
            return Err(Error::Denied);
        };
        let (_, raw) = scope.as_str().split_once('-').ok_or(Error::Denied)?;
        let layer = h::SkillScope::Workspace(hex_core::WorkspaceScopeId::from_digest(
            raw.parse().map_err(|_| Error::Denied)?,
        ));
        let rel = format!(".hexagon/skills/{name}/SKILL.md");
        let mut selected = None;
        let mut found_root = root.is_none();
        for picked in workspace::persisted_roots(db, scope)? {
            if let Some(root) = root {
                require(root.scope == *scope && root.generation == picked.generation)?;
            }
            let work = w3_work::files::Root::from_verified(
                session.session_id.clone(),
                scope.clone(),
                picked.generation,
                picked.directory,
                picked.canonical_path,
            )?;
            work.check(db)?;
            let fd = work.dir(None)?;
            let shield = workspace_policy::load_shield_at_dir(&fd);
            let data = crate::skills::read_workspace_skill(&fd, work.path(), &rel, &shield)
                .map_err(|_| Error::Denied)?;
            let (summary, body) = crate::skills::parse(&data, layer).map_err(|_| Error::Denied)?;
            let digest = summary.manifest.content_digest();
            if summary.manifest.name() != name
                || !self.accepts(&digest.to_hex().into(), summary.hook.is_some())
                || selected.as_ref().is_some_and(|(d, _)| *d != digest)
            {
                return Err(Error::Denied);
            }
            found_root |= root.is_some_and(|r| r.directory == work.directory);
            selected = Some((digest, body));
        }
        if !found_root {
            return Err(Error::Denied);
        }
        selected.ok_or(Error::Denied)
    }
}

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
                self.discover_named(&b.skill_name)?
                    .iter()
                    .filter(|m| m.name == b.skill_name && m.content_digest == b.content_digest)
                    .count()
                    == 1,
            )?;
            return settings::manifests::eligible(m, &self.context, &binding);
        }
        self.catalog.bind_target(&self.context, binding)?;
        if b.enabled {
            // Exercise the same eligibility and digest check as consumption.
            // No manifest body enters a response or an execution channel.
            self.catalog.inject_target(&self.context, &b.skill_name)?;
        }
        Ok(())
    }
    fn discover_named(&self, name: &str) -> Result<Vec<SkillManifestSummary>> {
        let mut found = self
            .catalog
            .discover_target(&self.context, name)?
            .into_iter()
            .map(|s| self.project(s))
            .collect::<Result<Vec<_>>>()?;
        for entry in &self.created {
            if entry.name != name {
                continue;
            }
            require(
                !found
                    .iter()
                    .any(|m| m.name == entry.name && m.scope == entry.scope),
            )?;
            found.push(entry.clone());
        }
        Ok(found)
    }
    fn manifests(&self, mode: crate::skills::ScanMode) -> Result<Vec<SkillManifestSummary>> {
        let mut found = match mode {
            crate::skills::ScanMode::Strict => self.catalog.discover(&self.context)?,
            crate::skills::ScanMode::SkipMalformed => {
                self.catalog.discover_skip_malformed(&self.context)?
            }
            crate::skills::ScanMode::Lenient => self.catalog.discover_lenient(&self.context)?,
        }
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
fn mount_workspace(
    catalog: &mut Catalog<'_>,
    w: hex_core::WorkspaceScopeId,
    path: &std::path::Path,
) -> Result<()> {
    let fd = crate::scm::open_dir_nofollow(path)?;
    let shield = workspace_policy::load_shield_at_dir(&fd);
    catalog.mount_filtered(
        h::SkillScope::Workspace(w),
        &path.join(".hexagon/skills"),
        Some(shield),
    )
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
            if let Some(b) = context.target_bot {
                add(
                    h::SkillScope::Bot(b),
                    root.join("bots").join(b.to_string()).join("skills"),
                )?;
            }
            if let Some(w) = context.workspace_scope_id {
                picks = self.skill_paths(&owner)?;
                if picks.is_empty() {
                    return Err(Error::Denied);
                }
                for path in &picks {
                    let root = path.join(".hexagon/skills");
                    if root.try_exists()? {
                        mount_workspace(&mut catalog, w, path)?;
                    }
                }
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
        let mut view = self.skill_view(s, workspace, bot, false)?;
        let root = crate::upgrade::data_root(&self.store.root).canonicalize()?;
        let target_scope = match scope {
            SkillScope::Global => {
                let dir = root.join("skills");
                if dir.try_exists()? {
                    view.catalog.mount_pick(h::SkillScope::Global, &dir)?;
                }
                h::SkillScope::Global
            }
            SkillScope::Bot { .. } => {
                let b = view.context.target_bot.ok_or(Error::Invalid)?;
                let dir = root.join("bots").join(b.to_string()).join("skills");
                if dir.try_exists()? {
                    view.catalog.mount_pick(h::SkillScope::Bot(b), &dir)?;
                }
                h::SkillScope::Bot(b)
            }
            SkillScope::Workspace { .. } => {
                let w = view.context.workspace_scope_id.ok_or(Error::Invalid)?;
                let picks = self.skill_paths(&view.owner)?;
                if picks.is_empty() {
                    return Err(Error::Denied);
                }
                for path in &picks {
                    if path.join(".hexagon/skills").try_exists()? {
                        mount_workspace(&mut view.catalog, w, path)?;
                    }
                }
                view.picks = picks;
                h::SkillScope::Workspace(w)
            }
        };
        require(
            !view
                .created
                .iter()
                .any(|m| m.name == name && &m.scope == scope),
        )?;
        require(
            !view
                .catalog
                .has_entry_in_scope(&view.context, target_scope, name)?,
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
        // Capability checks must see every binding, including those outside the wire budget.
        self.skill_catalog(s, scope, bot, false)
    }

    pub(super) fn skill_catalog(
        &self,
        s: &Session,
        scope: Option<WorkspaceScopeId>,
        bot: Option<BotId>,
        bounded: bool,
    ) -> Result<R> {
        let mut view = self.skill_view(s, scope.clone(), bot.clone(), true)?;
        let listing = bounded && scope.is_none();
        let scan_mode = if listing {
            crate::skills::ScanMode::Lenient
        } else {
            crate::skills::ScanMode::SkipMalformed
        };
        let mut manifests = view.manifests(scan_mode)?;
        let mut checked = vec![];
        let mut locals = std::collections::HashMap::new();
        if scope.is_none() {
            // A listing can omit an unreadable workspace, never select a winner among conflicting copies.
            let ids = if listing {
                self.discoverable_skill_scopes()?
            } else {
                self.picked_scopes()?
            };
            let mut first_error = None;
            for id in ids {
                let load = || -> Result<_> {
                    let mut local = self.skill_view(s, Some(id), bot.clone(), false)?;
                    let w = local.context.workspace_scope_id.ok_or(Error::Denied)?;
                    let paths = self.skill_paths(&local.owner)?;
                    for path in &paths {
                        if path.join(".hexagon/skills").try_exists()? {
                            mount_workspace(&mut local.catalog, w, path)?;
                        }
                    }
                    let items = local.manifests(scan_mode)?;
                    Ok((local, paths, items))
                };
                let (local, paths, items) = match load() {
                    Ok(data) => data,
                    Err(e) if listing => {
                        first_error.get_or_insert(e);
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if paths.is_empty() {
                    continue;
                }
                manifests.extend(items);
                if manifests.len() > 256 {
                    return Err(Error::Exhausted);
                }
                checked.push((local.owner.clone(), paths));
                locals.insert(local.owner.scope.clone().ok_or(Error::Denied)?, local);
            }
            if manifests.is_empty()
                && let Some(error) = first_error
            {
                return Err(error);
            }
        }
        let mut bindings = Vec::new();
        let mut binding_for = vec![None; manifests.len()];
        let mut changes = Vec::new();
        if let Some(id) = view.bot.clone() {
            let bot = self.store.db.call(move |db| Bot::get(db, &id))?;
            let keys = manifests
                .iter()
                .map(|m| match &m.scope {
                    SkillScope::Workspace { workspace_scope_id } if scope.is_none() => locals
                        .get(workspace_scope_id)
                        .ok_or(Error::Denied)?
                        .key(&m.name),
                    _ => view.key(&m.name),
                })
                .collect::<Result<std::collections::BTreeSet<_>>>()?;
            let saved = self.store.db.call(move |db| {
                keys.iter()
                    .filter_map(|k| Binding::find(db, k).transpose())
                    .collect::<Result<Vec<_>>>()
            })?;
            for mut entry in saved {
                let view = match &entry.scope {
                    SkillScope::Workspace { workspace_scope_id } if scope.is_none() => {
                        locals.get_mut(workspace_scope_id).ok_or(Error::Denied)?
                    }
                    _ => &mut view,
                };
                let manifest = manifests
                    .iter()
                    .enumerate()
                    .find(|(_, m)| m.scope == entry.scope && m.name == entry.binding.skill_name);
                let mut b = entry.binding.clone();
                if let Some((index, m)) = manifest {
                    binding_for[index] = Some(bindings.len());
                    let hook = m.lifecycle_hook.is_some();
                    if !entry.accepts(&m.content_digest, hook) {
                        b.enabled = false;
                        if entry.binding.enabled {
                            let old = json(&entry)?;
                            entry.binding.enabled = false;
                            changes.push((old, entry));
                        }
                    } else {
                        b.content_digest = m.content_digest.clone();
                        // Recover legacy hook provenance only from the originally approved bytes.
                        if entry.had_lifecycle_hook.is_none() {
                            let old = json(&entry)?;
                            entry.had_lifecycle_hook = Some(hook);
                            entry.created = view.created.contains(m);
                            changes.push((old, entry));
                        }
                    }
                } else {
                    b.enabled = false;
                }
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
        self.store.db.write(move |db| {
            for (old, entry) in changes {
                require(json(&Binding::get(db, &entry.id)?)? == old)?;
                entry.save(db)?;
            }
            for (picked, _) in checked {
                current(db, &picked, None)?;
            }
            current(db, &owner, bot.as_ref())
        })?;
        if bounded {
            let mut budget = FrameBudget::for_list(&R::SkillCatalog {
                manifests: vec![],
                bindings: vec![],
            })?;
            let mut kept = Vec::new();
            let mut selected = vec![false; bindings.len()];
            let mut has_binding = false;
            for (manifest, index) in manifests.into_iter().zip(binding_for) {
                // A scoped manifest and its binding enter the two arrays atomically.
                let mut next = budget;
                if !next.try_push(&manifest, !kept.is_empty())? {
                    continue;
                }
                if let Some(i) = index {
                    if !next.try_push(&bindings[i], has_binding)? {
                        continue;
                    }
                    selected[i] = true;
                    has_binding = true;
                }
                kept.push(manifest);
                budget = next;
            }
            manifests = kept;
            bindings = bindings
                .into_iter()
                .zip(selected)
                .filter_map(|(b, keep)| keep.then_some(b))
                .collect();
        }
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
            let manifest = view
                .discover_named(&name)?
                .into_iter()
                .find(|m| m.name == name && m.content_digest == content_digest)
                .ok_or(Error::Denied)?;
            Binding {
                id,
                created: view.created.contains(&manifest),
                had_lifecycle_hook: Some(manifest.lifecycle_hook.is_some()),
                scope: manifest.scope,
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
                had_lifecycle_hook: prior.as_ref().and_then(|b| b.had_lifecycle_hook),
                created: prior.as_ref().is_some_and(|b| b.created),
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
