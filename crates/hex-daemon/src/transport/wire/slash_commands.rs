//! Wire RPC handlers for custom slash command discovery (`ListSlashCommands`)
//! and deterministic `$ARGUMENTS` / `$1..$9` expansion (`ExpandSlashCommand`).

use super::*;
use crate::skills::commands::{DiscoveredCommand, discover};
use hex_core::{
    HexignoreState, PrivacyBlockReason, PrivacyDecision, PrivacyShield, SecretRedactor,
    slash_commands::{
        SlashCommandError, expand_slash_command, parse_slash_command_markdown,
        tokenize_slash_arguments,
    },
};
use std::{fs::File, path::PathBuf};

const MAX_RAW_ARGUMENTS_BYTES: usize = 16 * 1024;

fn open_workspace_shield(
    k: &Kernel,
    s: &Session,
    scope: &WorkspaceScopeId,
) -> Result<(PathBuf, PrivacyShield)> {
    let _owner = k.owner(s, None, Some(scope.clone()))?;
    let path = k.directory(scope)?;
    if path.iter().any(|p| p.eq_ignore_ascii_case(".git"))
        || path.canonicalize().map_err(|_| Error::Denied)? != path
        || !workspace::allowed(&path)?
    {
        return Err(Error::Denied);
    }
    let fd = File::open(&path).map_err(|_| Error::Denied)?;
    let shield = workspace_policy::load_shield_at_dir(&fd);
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    Ok((path, shield))
}

fn check_arguments_against_shield(raw_arguments: &str, shield: &PrivacyShield) -> Result<()> {
    for tok in tokenize_slash_arguments(raw_arguments) {
        let candidate = match tok.strip_prefix('@') {
            Some(s) => s,
            None => tok.as_str(),
        };
        if candidate.is_empty() {
            continue;
        }
        match shield.evaluate(candidate, false) {
            PrivacyDecision::Allowed
            | PrivacyDecision::Blocked(PrivacyBlockReason::InvalidPath) => {}
            PrivacyDecision::Blocked(PrivacyBlockReason::SecretInPath) => {
                return Err(Error::Rpc(ErrorCode::SecretRedactionBlocked));
            }
            PrivacyDecision::Blocked(_) => return Err(Error::Denied),
        }
    }
    Ok(())
}

fn normalize_command_key(command: &str) -> String {
    let trimmed = command.trim();
    if trimmed.starts_with('/') {
        trimmed.to_ascii_lowercase()
    } else {
        format!("/{}", trimmed.to_ascii_lowercase())
    }
}

fn created_skill_commands(
    db: &Connection,
    scope: Option<&WorkspaceScopeId>,
    bot_id: Option<&BotId>,
) -> Result<Vec<DiscoveredCommand>> {
    let mut stmt = db.prepare(
        "SELECT json_extract(body,'$.manifest'), json_extract(body,'$.body')
         FROM wire_records WHERE kind='CreatedSkill' ORDER BY rowid",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let manifest: SkillManifestSummary = decode(r.get(0)?)?;
        let body: String = r.get(1)?;
        let visible = match &manifest.scope {
            SkillScope::Global => true,
            SkillScope::Workspace { workspace_scope_id } => scope == Some(workspace_scope_id),
            SkillScope::Bot { bot_id: b } => bot_id == Some(b),
        };
        if !visible {
            continue;
        }
        let Some(sc) = manifest.slash_command else {
            continue;
        };
        let Ok(parsed) = parse_slash_command_markdown(&body) else {
            continue;
        };
        let cmd = normalize_command_key(&sc.command);
        out.push(DiscoveredCommand {
            entry: SlashCommandEntry {
                command: cmd,
                source: SlashCommandSource::Skill,
                description: sc.description,
                argument_hint: None,
                content_digest: Sha256Hex::new(parsed.content_digest.to_hex()),
                min_autonomy: AutonomyTier::L0,
            },
            parsed,
        });
    }
    Ok(out)
}

fn builtin_slash_commands() -> Vec<DiscoveredCommand> {
    const SPECS: [(&str, &str, Option<&str>, &str); 5] = [
        (
            "/new",
            "Start a fresh context segment in place without leaving the room",
            Some("[clean|memory|@member|<focus>]"),
            "---\ndescription: Start a fresh context segment in place\n---\nStart a fresh context segment: $ARGUMENTS",
        ),
        (
            "/clear",
            "Clear draft or open a reversible fresh context segment",
            Some("[clean|memory]"),
            "---\ndescription: Clear draft or open a fresh context segment\n---\nClear context segment: $ARGUMENTS",
        ),
        (
            "/compact",
            "Compact current conversation history to free context window",
            Some("[<focus>]"),
            "---\ndescription: Compact current conversation history\n---\nCompact conversation history: $ARGUMENTS",
        ),
        (
            "/model",
            "Switch active model or effort level for this session",
            Some("[<model>]"),
            "---\ndescription: Switch active model\n---\nSwitch model: $ARGUMENTS",
        ),
        (
            "/epochs",
            "Open the context segment history drawer",
            None,
            "---\ndescription: Open context segment history drawer\n---\nOpen context segment history drawer",
        ),
    ];
    let mut out = Vec::with_capacity(SPECS.len());
    for (cmd, desc, hint, body) in SPECS {
        if let Ok(parsed) = parse_slash_command_markdown(body) {
            out.push(DiscoveredCommand {
                entry: SlashCommandEntry {
                    command: cmd.to_owned(),
                    source: SlashCommandSource::Builtin,
                    description: desc.to_owned(),
                    argument_hint: hint.map(str::to_owned),
                    content_digest: Sha256Hex::new(parsed.content_digest.to_hex()),
                    min_autonomy: AutonomyTier::L0,
                },
                parsed,
            });
        }
    }
    out
}

impl Kernel {
    fn discover_commands(
        &self,
        s: &Session,
        workspace_scope_id: Option<WorkspaceScopeId>,
        bot_id: Option<BotId>,
    ) -> Result<(Vec<DiscoveredCommand>, Option<PrivacyShield>)> {
        if let Some(ref bid) = bot_id {
            let id = bid.clone();
            self.store.db.call(move |db| Bot::get(db, &id))?;
        }
        let ws = workspace_scope_id
            .as_ref()
            .map(|scope| open_workspace_shield(self, s, scope))
            .transpose()?;
        let data_root = crate::upgrade::data_root(&self.store.root);
        let home = self.host.home_dir();
        let ws_ref = ws.as_ref().map(|(p, sh)| (p.as_path(), sh));
        let mut all = discover(data_root, home.as_deref(), ws_ref);
        let sc = workspace_scope_id;
        let bid = bot_id;
        let created = self
            .store
            .db
            .call(move |db| created_skill_commands(db, sc.as_ref(), bid.as_ref()))?;
        for c in created {
            if !all.iter().any(|x| x.entry.command == c.entry.command) {
                all.push(c);
            }
        }
        for b in builtin_slash_commands() {
            if !all.iter().any(|x| x.entry.command == b.entry.command) {
                all.push(b);
            }
        }
        all.sort_by(|a, b| a.entry.command.cmp(&b.entry.command));
        Ok((all, ws.map(|(_, sh)| sh)))
    }

    pub(super) fn list_slash_commands(
        &self,
        s: &Session,
        workspace_scope_id: Option<WorkspaceScopeId>,
        bot_id: Option<BotId>,
    ) -> Result<R> {
        let (all, _) = self.discover_commands(s, workspace_scope_id, bot_id)?;
        let commands = all.into_iter().map(|d| d.entry).collect();
        fit_frame_vec(commands, |commands| R::SlashCommandCatalog { commands })
    }

    pub(super) fn expand_slash_command(
        &self,
        s: &Session,
        workspace_scope_id: Option<WorkspaceScopeId>,
        bot_id: Option<BotId>,
        command: String,
        raw_arguments: String,
    ) -> Result<A> {
        valid(
            !command.trim().is_empty()
                && command.len() <= 128
                && !command.chars().any(char::is_control)
                && raw_arguments.len() <= MAX_RAW_ARGUMENTS_BYTES
                && !raw_arguments
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
        )?;
        let (all, shield) = self.discover_commands(s, workspace_scope_id, bot_id)?;
        if let Some(ref sh) = shield {
            check_arguments_against_shield(&raw_arguments, sh)?;
        }
        let key = normalize_command_key(&command);
        let found = all
            .into_iter()
            .find(|d| d.entry.command == key)
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let red = SecretRedactor::new();
        let expanded =
            expand_slash_command(&found.parsed, &raw_arguments, &red).map_err(|e| match e {
                SlashCommandError::SecretDetected(_) => {
                    Error::Rpc(ErrorCode::SecretRedactionBlocked)
                }
                SlashCommandError::OutputTooLarge { .. }
                | SlashCommandError::TemplateTooLarge { .. }
                | SlashCommandError::UnterminatedFrontmatter => Error::Invalid,
            })?;
        valid(expanded.prompt.len() <= MAX_SLASH_COMMAND_EXPANDED_BYTES)?;
        Ok(A::SlashCommandExpanded {
            expanded_prompt: expanded.prompt,
            command,
            content_digest: Sha256Hex::new(expanded.content_digest.to_hex()),
        })
    }
}
