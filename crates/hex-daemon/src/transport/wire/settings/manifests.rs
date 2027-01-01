use super::*;
use hex_core::harness_primitives as h;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct CreatedSkill {
    id: String,
    generation: Option<String>,
    manifest: SkillManifestSummary,
    body: String,
}
record!(CreatedSkill, String, id);

fn validate_slash(s: &SlashCommandSummary) -> Result<()> {
    let target = match &s.target {
        SlashCommandTarget::Skill { skill_name } => {
            h::SlashCommandTarget::Skill(skill_name.clone())
        }
        SlashCommandTarget::Builtin { name } => h::SlashCommandTarget::Builtin(name.clone()),
        SlashCommandTarget::TriggerAlias { alias } => {
            h::SlashCommandTarget::TriggerAlias(alias.clone())
        }
    };
    let tier = turns::approval::level(s.min_autonomy);
    clean(&s.command)?;
    clean(&s.description)?;
    clean(match &target {
        h::SlashCommandTarget::Skill(name)
        | h::SlashCommandTarget::Builtin(name)
        | h::SlashCommandTarget::TriggerAlias(name) => name,
    })?;
    h::SlashCommandSpec::new(&s.command, &s.description, target, tier)
        .map_err(|_| Error::Invalid)?;
    Ok(())
}

pub(in crate::transport::wire) fn created_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn identity(db: &Connection, name: &str, scope: &SkillScope) -> Result<(String, Option<String>)> {
    if !created_name(name) {
        return Err(Error::Public(
            ErrorCode::ValidationFailed,
            "Skill name must be 1-128 lowercase ASCII letters, digits, underscores, or hyphens",
        ));
    }
    skills::check_name(name)?;
    let generation = match scope {
        SkillScope::Workspace { workspace_scope_id } => {
            Some(workspace::generation(db, workspace_scope_id)?)
        }
        SkillScope::Bot { bot_id } => {
            Bot::get(db, bot_id)?;
            None
        }
        SkillScope::Global => None,
    };
    let id = hex_core::sha256(json(&(name, scope, &generation))?.as_bytes()).to_hex();
    Ok((id, generation))
}

pub(super) fn delete(db: &Connection, name: String, scope: SkillScope) -> Result<A> {
    let (id, generation) = identity(db, &name, &scope)?;
    let created = CreatedSkill::get(db, &id)?;
    require(
        created.manifest.name == name
            && created.manifest.scope == scope
            && created.generation == generation,
    )?;
    let mut query = db.prepare(
        "SELECT json_extract(body,'$.scope') FROM wire_records WHERE kind='Binding'
         AND json_extract(body,'$.binding.skill_name')=? AND json_extract(body,'$.binding.enabled')=1",
    )?;
    let mut rows = query.query([&name])?;
    while let Some(row) = rows.next()? {
        require(decode::<SkillScope>(row.get(0)?)? != scope)?;
    }
    CreatedSkill::remove(db, &id)?;
    Ok(A::SkillDeleted { name, scope })
}

pub(super) fn create(db: &Connection, c: C) -> Result<A> {
    let C::CreateSkill {
        name,
        trigger_description,
        scope,
        body_markdown,
        slash_command,
        lifecycle_hook,
        ..
    } = c
    else {
        return Err(Error::Invalid);
    };
    let (id, generation) = identity(db, &name, &scope)?;
    if trigger_description.len() > 512 || trigger_description.chars().any(char::is_control) {
        return Err(Error::Public(
            ErrorCode::ValidationFailed,
            "Skill trigger description must be <= 512 bytes without control characters",
        ));
    }
    if body_markdown.trim().is_empty() || body_markdown.contains('\0') {
        return Err(Error::Public(
            ErrorCode::ValidationFailed,
            "Skill markdown body must be non-empty without NUL bytes",
        ));
    }
    clean(&trigger_description)?;
    hex_core::SecretRedactor::new()
        .inspect(&body_markdown)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    if let Some(s) = &slash_command {
        validate_slash(s)?;
    }
    if let Some(hook) = &lifecycle_hook {
        clean(&hook.hook_id)?;
        valid(hook.timeout_ms > SafeU64::ZERO)?;
    }
    // Two callers can finish disk discovery together. Recheck this layer under IMMEDIATE.
    require(CreatedSkill::find(db, &id)?.is_none())?;
    let content_digest = hex_core::sha256(body_markdown.as_bytes()).to_hex().into();
    let skill = SkillManifestSummary {
        name,
        trigger_description,
        scope,
        content_digest,
        revision: safe(1)?,
        slash_command,
        lifecycle_hook,
    };
    let (count, bytes): (i64, i64) = db.query_row(
        "SELECT count(*), coalesce(sum(length(cast(json_extract(body,'$.manifest') AS blob))),0)
         FROM wire_records WHERE kind='CreatedSkill'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if count >= 256 || bytes as usize + json(&skill)?.len() > MAX_FRAME - 2048 {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    CreatedSkill {
        id,
        generation,
        manifest: skill.clone(),
        body: body_markdown,
    }
    .save(db)?;
    Ok(A::SkillCreated { skill })
}

pub(in crate::transport::wire) fn visible(
    db: &Connection,
    owner: &resources::Owner,
    bot: Option<&BotId>,
    all_layers: bool,
) -> Result<Vec<SkillManifestSummary>> {
    let mut q = db.prepare(
        "SELECT json_extract(body,'$.manifest'), json_extract(body,'$.generation')
         FROM wire_records WHERE kind='CreatedSkill' ORDER BY rowid",
    )?;
    let mut rows = q.query([])?;
    let mut out = vec![];
    while let Some(row) = rows.next()? {
        let m: SkillManifestSummary = decode(row.get(0)?)?;
        let visible = match &m.scope {
            SkillScope::Global => all_layers,
            SkillScope::Bot { bot_id } => all_layers && Some(bot_id) == bot,
            SkillScope::Workspace { workspace_scope_id } => {
                Some(workspace_scope_id) == owner.scope.as_ref()
                    && row.get::<_, Option<String>>(1)? == owner.generation
            }
        };
        if visible {
            out.push(m);
        }
    }
    Ok(out)
}

pub(in crate::transport::wire) fn eligible(
    m: &SkillManifestSummary,
    ctx: &h::SkillResolutionContext,
    b: &h::SkillBinding,
) -> Result<()> {
    let scope = match m.scope {
        SkillScope::Global => h::SkillScope::Global,
        SkillScope::Workspace { .. } => {
            h::SkillScope::Workspace(ctx.workspace_scope_id.ok_or(Error::Denied)?)
        }
        SkillScope::Bot { .. } => h::SkillScope::Bot(ctx.target_bot.ok_or(Error::Denied)?),
    };
    let manifest = h::SkillManifest::new(
        &m.name,
        &m.trigger_description,
        scope,
        b.content_digest,
        hex_core::Revision::initial(),
    )
    .map_err(|_| Error::Invalid)?;
    require(!h::resolve_effective_skills(ctx, &[], std::slice::from_ref(b), &[manifest]).is_empty())
}
