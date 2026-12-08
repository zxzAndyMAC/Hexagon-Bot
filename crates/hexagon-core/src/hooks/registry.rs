use super::{budget, ContractError, Event, FailureMode, Instance, Outcome, SkillMode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Managed,
    Builtin,
    Global,
    Project,
    Plugin,
}

/// Supplied by host discovery, never deserialized from a definition.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub kind: SourceKind,
    pub id: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Session,
    #[default]
    Activation,
    Turn,
    Subagent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Handler {
    Skill {
        mode: SkillMode,
        skill: String,
    },
    Command {
        entry: String,
        #[serde(default = "budget::default_timeout")]
        timeout_seconds: u8,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matcher {
    pub events: Vec<Event>,
    #[serde(default)]
    pub tool_names: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub agent_types: Vec<String>,
    #[serde(default)]
    pub skill_scopes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub id: String,
    #[serde(deserialize_with = "super::wire_object")]
    pub matcher: Matcher,
    pub handler: Handler,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub once: bool,
    #[serde(default)]
    pub disabled: bool,
    pub failure_mode: Option<FailureMode>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    schema_version: u8,
    hooks: Vec<super::WireObject<Definition>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub project_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub activation_id: i64,
    pub turn_id: Option<i64>,
    pub child_dispatch_id: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub schema_version: u8,
    pub host: Host,
    pub instance: Instance,
    pub tool_name: Option<String>,
    pub relative_path: Option<String>,
    pub agent_type: String,
    pub skill_scope: Option<String>,
    /// H2: a host-controlled protected reference to the original intent; all
    /// matching handlers see this same reference before any rewrite is frozen.
    pub original_input_ref: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub source: Source,
    pub hook_id: String,
    pub definition_digest: String,
}

/// H3/H5: the reviewed payload digest is supplied separately by the trust
/// owner. A definition digest alone never establishes execution authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionKey {
    pub project_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub scope: Scope,
    pub scope_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_dispatch_id: Option<i64>,
    pub hook: Binding,
    pub event: Event,
    pub instance: Option<Instance>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub key: ExecutionKey,
    pub first_instance: Instance,
    pub trust_digest: String,
    pub state: ReceiptState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReceiptState {
    Unstarted {},
    Started {},
    Unknown {},
    Committed {
        results: Vec<Outcome>,
        original_input_ref: Option<String>,
        effective_input_ref: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeliveryKey {
    pub execution: ExecutionKey,
    pub result_index: u32,
    pub request_id: i64,
}

#[derive(Clone, Debug)]
struct Entry {
    binding: Binding,
    definition: Definition,
    paths: Vec<globset::GlobMatcher>,
}

#[derive(Clone, Default, Debug)]
pub struct Registry {
    entries: BTreeMap<(Source, String), Entry>,
}

/// Host policy marks mandatory managed definitions separately from JSON.
/// Every import is atomic: a bad later row cannot install earlier rows.
impl Registry {
    pub fn register(
        &mut self,
        source: Source,
        bytes: &[u8],
        mandatory: &BTreeSet<String>,
    ) -> Result<(), ContractError> {
        self.register_reader(source, bytes, mandatory, &|| true)
    }

    pub(super) fn register_reader(
        &mut self,
        source: Source,
        input: impl std::io::Read,
        mandatory: &BTreeSet<String>,
        active: &dyn Fn() -> bool,
    ) -> Result<(), ContractError> {
        if source.id.trim().is_empty()
            || (!mandatory.is_empty() && source.kind != SourceKind::Managed)
        {
            return Err(ContractError::Configuration);
        }
        let reader = std::io::BufReader::new(crate::skills::CheckedRead(input, active));
        let super::WireObject(config): super::WireObject<Config> = serde_json::from_reader(reader)
            .map_err(|err| {
                if !active() {
                    ContractError::Budget
                } else if err.is_data() && err.to_string().starts_with("unknown variant") {
                    ContractError::Unsupported
                } else {
                    ContractError::Configuration
                }
            })?;
        if config.schema_version != 1 {
            return Err(ContractError::Configuration);
        }
        let mut staged = BTreeMap::new();
        for super::WireObject(definition) in config.hooks {
            if !active() {
                return Err(ContractError::Budget);
            }
            let key = (source.clone(), definition.id.clone());
            if self.entries.contains_key(&key) || staged.contains_key(&key) {
                return Err(ContractError::Conflict);
            }
            if definition.disabled && mandatory.contains(&definition.id) {
                return Err(ContractError::Disable);
            }
            let paths = definition.validate()?;
            let binding = Binding {
                source: source.clone(),
                hook_id: definition.id.clone(),
                definition_digest: crate::evaluation::config::digest(&definition)
                    .map_err(|_| ContractError::Configuration)?,
            };
            staged.insert(
                key,
                Entry {
                    definition,
                    binding,
                    paths,
                },
            );
        }
        if mandatory
            .iter()
            .any(|id| !staged.contains_key(&(source.clone(), id.clone())))
        {
            return Err(ContractError::Disable);
        }
        self.entries.append(&mut staged);
        Ok(())
    }

    pub fn freeze(&self, envelope: &Envelope) -> Result<Vec<Matched>, ContractError> {
        self.freeze_checked(envelope, &|| true)
    }

    pub(super) fn freeze_checked(
        &self,
        envelope: &Envelope,
        active: &dyn Fn() -> bool,
    ) -> Result<Vec<Matched>, ContractError> {
        let started = std::time::Instant::now();
        let result = self.match_entries(envelope, active);
        let activation = envelope.host.activation_id.to_string();
        crate::diag::note(
            if result.is_err() {
                crate::diag::CLASS_REJECT
            } else {
                crate::diag::CLASS_JUDGE
            },
            result.is_err(),
            Some(&envelope.host.project_id),
            Some(&envelope.host.agent_id),
            Some(&activation),
            None,
            "hook_match",
            &result
                .as_ref()
                .map(|_| "matched".into())
                .unwrap_or_else(|err| err.to_string()),
            started,
        );
        result
    }

    fn match_entries(
        &self,
        env: &Envelope,
        active: &dyn Fn() -> bool,
    ) -> Result<Vec<Matched>, ContractError> {
        env.validate()?;
        let event = env.instance.event();
        let mut matched = Vec::new();
        for entry in self.entries.values() {
            if !active() {
                return Err(ContractError::Budget);
            }
            let def = &entry.definition;
            let m = &def.matcher;
            if def.disabled
                || !m.events.contains(&event)
                || !accepts(&m.tool_names, env.tool_name.as_deref())
                || !accepts(&m.agent_types, Some(&env.agent_type))
                || !accepts(&m.skill_scopes, env.skill_scope.as_deref())
                || (!entry.paths.is_empty()
                    && !env
                        .relative_path
                        .as_ref()
                        .is_some_and(|p| entry.paths.iter().any(|g| g.is_match(p))))
            {
                continue;
            }
            if matched.len() == budget::MATCHES {
                return Err(ContractError::Budget);
            }
            let host = &env.host;
            let scope_id = env.scope_id(def.scope)?;
            matched.push(Matched {
                handler: def.handler.clone(),
                mode: event.mode(def.failure_mode)?,
                key: ExecutionKey {
                    project_id: host.project_id.clone(),
                    session_id: host.session_id.clone(),
                    agent_id: host.agent_id.clone(),
                    scope: def.scope,
                    scope_id,
                    child_dispatch_id: host.child_dispatch_id,
                    hook: entry.binding.clone(),
                    event,
                    instance: (!def.once).then(|| env.instance.clone()),
                },
            });
        }
        Ok(matched)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matched {
    pub key: ExecutionKey,
    pub mode: FailureMode,
    pub handler: Handler,
}

fn accepts(names: &[String], value: Option<&str>) -> bool {
    names.is_empty() || value.is_some_and(|v| names.iter().any(|name| name == v))
}

fn relative(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

impl Definition {
    fn validate(&self) -> Result<Vec<globset::GlobMatcher>, ContractError> {
        let m = &self.matcher;
        if self.id.trim().is_empty()
            || m.events.is_empty()
            || m.tool_names
                .iter()
                .chain(&m.agent_types)
                .chain(&m.skill_scopes)
                .any(|s| s.trim().is_empty())
        {
            return Err(ContractError::Configuration);
        }
        for &event in &m.events {
            let mode = event.mode(self.failure_mode)?;
            // ADR 0092: an earlier action's allow/deny/rewrite must never
            // govern different inputs or a different child reservation.
            if self.once
                && matches!(
                    event,
                    Event::PreToolUse
                        | Event::PermissionRequest
                        | Event::PostToolUse
                        | Event::SubagentStart
                )
            {
                return Err(ContractError::Scope);
            }
            match &self.handler {
                Handler::Skill {
                    skill,
                    mode: skill_mode,
                } => {
                    if crate::skills::validate_name(skill).as_ref() != Ok(skill) {
                        return Err(ContractError::Configuration);
                    }
                    if *skill_mode == SkillMode::Activate {
                        event.validate(
                            mode,
                            &Outcome::Activate {
                                skill: skill.clone(),
                            },
                            None,
                        )?;
                    }
                }
                Handler::Command {
                    entry,
                    timeout_seconds,
                } => {
                    if !relative(entry) {
                        return Err(ContractError::Configuration);
                    }
                    budget::timeout(*timeout_seconds)?;
                }
            }
        }
        m.paths
            .iter()
            .map(|p| {
                if !relative(p) {
                    return Err(ContractError::Configuration);
                }
                crate::search::search_glob(p).map_err(|_| ContractError::Configuration)
            })
            .collect()
    }
}

impl Envelope {
    fn validate(&self) -> Result<(), ContractError> {
        let host = &self.host;
        if self.schema_version != 1
            || [&host.project_id, &host.session_id, &host.agent_id]
                .iter()
                .any(|s| s.trim().is_empty())
            || host.activation_id <= 0
            || self.relative_path.as_ref().is_some_and(|p| !relative(p))
        {
            return Err(ContractError::Configuration);
        }
        let valid = match &self.instance {
            Instance::SessionStart {} => true,
            Instance::SessionResume { resume_event_id } => *resume_event_id > 0,
            Instance::UserPromptSubmit {
                message_id,
                target_activation,
            } => *message_id > 0 && *target_activation == host.activation_id,
            Instance::PreToolUse { action_id }
            | Instance::PermissionRequest { action_id }
            | Instance::PostToolUse { action_id } => {
                !action_id.is_empty() && self.tool_name.as_ref().is_some_and(|s| !s.is_empty())
            }
            Instance::ContextCompacted {
                compaction_event_id,
            } => *compaction_event_id > 0,
            Instance::SubagentStart { dispatch_id } => host.child_dispatch_id == Some(*dispatch_id),
            Instance::SubagentStop {
                dispatch_id,
                terminal_event_id,
            } => host.child_dispatch_id == Some(*dispatch_id) && *terminal_event_id > 0,
            Instance::Stop {
                turn_id,
                terminal_event_id,
            } => host.turn_id == Some(*turn_id) && *terminal_event_id > 0,
        };
        if !valid
            || host.turn_id.is_some_and(|id| id <= 0)
            || host.child_dispatch_id.is_some_and(|id| id <= 0)
        {
            return Err(ContractError::Scope);
        }
        Ok(())
    }
}

/// Unique claim for the event decision itself, independent of mutable
/// definitions. H5: consumers first load this frozen match list on recovery;
/// deriving a fresh execution key from live configuration would run it twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventKey {
    pub project_id: String,
    pub session_id: String,
    pub instance: Instance,
}

impl Envelope {
    pub fn event_key(&self) -> EventKey {
        EventKey {
            project_id: self.host.project_id.clone(),
            session_id: self.host.session_id.clone(),
            instance: self.instance.clone(),
        }
    }
}

/// The serialized handler input binds host-owned source and event facts.
/// This is a data boundary only. H03 owns the actual process and its pipes.
impl Matched {
    pub fn input(&self, env: &Envelope) -> Result<Vec<u8>, ContractError> {
        env.validate()?;
        if env.host.project_id != self.key.project_id
            || env.host.session_id != self.key.session_id
            || env.host.agent_id != self.key.agent_id
            || env.host.child_dispatch_id != self.key.child_dispatch_id
            || env.instance.event() != self.key.event
            || self
                .key
                .instance
                .as_ref()
                .is_some_and(|i| i != &env.instance)
            || env.scope_id(self.key.scope)? != self.key.scope_id
        {
            return Err(ContractError::Scope);
        }
        let input = serde_json::to_vec(&serde_json::json!({"source":self.key.hook,"event":env}))
            .map_err(|_| ContractError::Configuration)?;
        budget::check_io(input.len(), 0, 0, 1)?;
        Ok(input)
    }
}

impl Envelope {
    fn scope_id(&self, scope: Scope) -> Result<String, ContractError> {
        match scope {
            Scope::Session => Ok(self.host.session_id.clone()),
            Scope::Activation => Ok(self.host.activation_id.to_string()),
            Scope::Turn => self
                .host
                .turn_id
                .map(|id| id.to_string())
                .ok_or(ContractError::Scope),
            Scope::Subagent => self
                .host
                .child_dispatch_id
                .map(|id| id.to_string())
                .ok_or(ContractError::Scope),
        }
    }
}
