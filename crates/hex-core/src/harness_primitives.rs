//! D19 first-class harness primitives: `SecretRef` last-hop injection boundary,
//! centralized `McpServerFsm` multiplexing & scale-to-zero state machine,
//! declarative `SkillManifest`/`SkillBinding` resolution, `SlashCommandSpec`,
//! and unified lifecycle `HookSpec` exit evaluation.
//!
//! Security & resource cost model (fail-closed):
//! - False negative (rejecting an untrusted `SecretRef`, tripping an oversized MCP
//!   process, or failing closed on hook timeout): forces a clean restart or re-auth.
//! - False positive (leaking a secret via `Debug`/`Display`, letting idle MCP
//!   servers leak gigabytes of RAM, or continuing past a timed-out safety hook):
//!   causes credential disclosure, host OOM, or unguarded tool side effects.

use core::fmt;
use std::collections::BTreeMap;

use crate::autonomy_hooks::AutonomyLevel;
use crate::hash::ContentDigest;
use crate::id::{BotId, Revision, WorkspaceScopeId};
use crate::time::{Entropy, LogicalTime};

/// Default idle shutdown timeout for [`McpServerFsm`] scale-to-zero (5 minutes).
pub const DEFAULT_MCP_IDLE_TIMEOUT_MS: u64 = 300_000;

fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Vault backend scheme backing a [`SecretRef`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SecretRefScheme {
    Keychain,
    OnePassword,
    EnvVar,
}

/// Errors returned by [`SecretRefIssuer`] and [`SecretRefResolverGate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretRefError {
    EmptyRedactedLabel,
    InvalidLabelControlChar,
    UntrustedSecretIssuer,
}

impl fmt::Display for SecretRefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyRedactedLabel => f.write_str("secret reference label must not be empty"),
            Self::InvalidLabelControlChar => {
                f.write_str("secret reference label must not contain control characters")
            }
            Self::UntrustedSecretIssuer => {
                f.write_str("secret reference was not minted by trusted paired issuer")
            }
        }
    }
}

impl std::error::Error for SecretRefError {}

/// Opaque last-hop secret reference (`!Debug`, `!Display`, `!Clone`, `!Copy`).
///
/// Carries zero plaintext secret material and a private 256-bit issuer seal verified
/// in constant time at [`SecretRefResolverGate::verify_for_last_hop`].
///
/// # L1 Compile-Time Non-Leakage Doctests
///
/// Intentionally omits `Debug` (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::{SecretRefPair, SecretRefScheme, SeededEntropy};
/// let mut entropy = SeededEntropy::from_seed(1);
/// let (issuer, _) = SecretRefPair::bootstrap(&mut entropy);
/// if let Ok(secret) = issuer.mint(SecretRefScheme::Keychain, "keychain:github-main") {
///     let _ = format!("{secret:?}");
/// }
/// ```
///
/// Intentionally omits `Display` (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::{SecretRefPair, SecretRefScheme, SeededEntropy};
/// let mut entropy = SeededEntropy::from_seed(2);
/// let (issuer, _) = SecretRefPair::bootstrap(&mut entropy);
/// if let Ok(secret) = issuer.mint(SecretRefScheme::OnePassword, "op:vault/token") {
///     let _ = format!("{secret}");
/// }
/// ```
///
/// Intentionally omits `Clone` (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::SecretRef;
/// fn require_clone<T: Clone>() {}
/// require_clone::<SecretRef>();
/// ```
///
/// Intentionally omits `PartialEq` so callers cannot perform non-constant-time seal comparisons (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::SecretRef;
/// fn require_partial_eq<T: PartialEq>() {}
/// require_partial_eq::<SecretRef>();
/// ```
///
/// Positive control (paired mint + last-hop verification + safe metadata getters):
/// ```
/// use hex_core::{SecretRefPair, SecretRefScheme, SeededEntropy};
/// let mut entropy = SeededEntropy::from_seed(3);
/// let (issuer, gate) = SecretRefPair::bootstrap(&mut entropy);
/// let secret = issuer.mint(SecretRefScheme::Keychain, "keychain:github-main");
/// assert!(secret.is_ok());
/// if let Ok(secret) = secret {
///     assert_eq!(secret.scheme(), SecretRefScheme::Keychain);
///     assert_eq!(secret.redacted_label(), "keychain:github-main");
///     let resolved = gate.verify_for_last_hop(&secret);
///     assert!(resolved.is_ok());
/// }
/// ```
pub struct SecretRef {
    seal: [u8; 32],
    scheme: SecretRefScheme,
    redacted_label: String,
}

impl SecretRef {
    #[must_use]
    pub const fn scheme(&self) -> SecretRefScheme {
        self.scheme
    }

    /// Returns the safe redacted alias (e.g. `"keychain:github-main"`), never plaintext.
    #[must_use]
    pub fn redacted_label(&self) -> &str {
        &self.redacted_label
    }
}

/// Verified last-hop descriptor returned after constant-time seal validation (`!Clone`, `!Copy`, `!Debug`, `!Display`).
#[derive(PartialEq, Eq)]
pub struct ResolvedSecretSlot {
    scheme: SecretRefScheme,
    redacted_label: String,
}

impl ResolvedSecretSlot {
    #[must_use]
    pub const fn scheme(&self) -> SecretRefScheme {
        self.scheme
    }

    #[must_use]
    pub fn redacted_label(&self) -> &str {
        &self.redacted_label
    }
}

/// Paired bootstrap for [`SecretRefIssuer`] and [`SecretRefResolverGate`].
pub struct SecretRefPair;

impl SecretRefPair {
    #[must_use]
    pub fn bootstrap(entropy: &mut dyn Entropy) -> (SecretRefIssuer, SecretRefResolverGate) {
        let mut seal = [0u8; 32];
        entropy.fill_bytes(&mut seal);
        (SecretRefIssuer { seal }, SecretRefResolverGate { seal })
    }
}

/// Sealed capability that mints [`SecretRef`] instances (`!Clone`, `!Copy`, `!Debug`, `!Display`).
pub struct SecretRefIssuer {
    seal: [u8; 32],
}

impl SecretRefIssuer {
    pub fn mint(
        &self,
        scheme: SecretRefScheme,
        redacted_label: impl Into<String>,
    ) -> Result<SecretRef, SecretRefError> {
        let label = redacted_label.into();
        let trimmed = label.trim();
        if trimmed.is_empty() {
            return Err(SecretRefError::EmptyRedactedLabel);
        }
        if trimmed.chars().any(char::is_control) {
            return Err(SecretRefError::InvalidLabelControlChar);
        }
        Ok(SecretRef {
            seal: self.seal,
            scheme,
            redacted_label: trimmed.to_owned(),
        })
    }
}

/// Paired last-hop gate verifying that a [`SecretRef`] originated from the trusted issuer.
pub struct SecretRefResolverGate {
    seal: [u8; 32],
}

impl SecretRefResolverGate {
    pub fn verify_for_last_hop(
        &self,
        secret_ref: &SecretRef,
    ) -> Result<ResolvedSecretSlot, SecretRefError> {
        if !constant_time_eq_32(&secret_ref.seal, &self.seal) {
            return Err(SecretRefError::UntrustedSecretIssuer);
        }
        Ok(ResolvedSecretSlot {
            scheme: secret_ref.scheme,
            redacted_label: secret_ref.redacted_label.clone(),
        })
    }
}

/// Global multiplexing identity compressing `N x M` stdio MCP instances into `<= 1 x M`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct McpMultiplexKey {
    pub server_fingerprint: ContentDigest,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
}

/// Cached lightweight MCP tool descriptor served while the server stays [`McpServerState::Dormant`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolSummary {
    pub name: String,
    pub description: String,
    pub schema_digest: ContentDigest,
}

/// Static specification of a centrally multiplexed MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSpec {
    pub name: String,
    pub multiplex_key: McpMultiplexKey,
    pub idle_timeout_ms: u64,
    pub max_rss_bytes: u64,
    pub trip_cooldown_ms: u64,
    pub cached_tool_index: Vec<McpToolSummary>,
}

/// Reason an MCP server entered [`McpServerState::Tripped`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpTripReason {
    RssLimitExceeded { observed_bytes: u64, max_bytes: u64 },
    UnexpectedExit,
}

/// Reason a tool call was rejected by [`McpServerFsm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpRejectReason {
    ServerTripped { cooldown_until: LogicalTime },
    ServerDraining,
}

/// Lifecycle state of a multiplexed MCP server process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpServerState {
    Dormant,
    Starting {
        started_at: LogicalTime,
    },
    Warm {
        last_active_at: LogicalTime,
        active_calls: u32,
        observed_rss_bytes: u64,
    },
    Draining {
        drain_started_at: LogicalTime,
    },
    Tripped {
        reason: McpTripReason,
        tripped_at: LogicalTime,
        cooldown_until: LogicalTime,
    },
}

/// Input events driving [`McpServerFsm::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpEvent {
    ToolCallRequested,
    ServerReady,
    ToolCallCompleted,
    Tick,
    RssObserved { rss_bytes: u64 },
    ProcessExited,
}

/// Pure side-effect intents emitted by [`McpServerFsm::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpEffect {
    SpawnServer {
        multiplex_key: McpMultiplexKey,
    },
    DispatchCall,
    QueueCallWhileStarting,
    RejectCall(McpRejectReason),
    GracefulShutdown {
        multiplex_key: McpMultiplexKey,
    },
    ForceIsolateAndTerminate {
        multiplex_key: McpMultiplexKey,
        reason: McpTripReason,
    },
}

/// Pure centralized MCP multiplexing gateway state machine enforcing lazy startup,
/// idle scale-to-zero, and single-process RSS hard circuit breaking.
pub struct McpServerFsm {
    spec: McpServerSpec,
    state: McpServerState,
    queued_calls: u32,
    spawn_count: u64,
    secret_refs: Vec<SecretRef>,
}

impl McpServerFsm {
    #[must_use]
    pub fn new(spec: McpServerSpec) -> Self {
        Self {
            spec,
            state: McpServerState::Dormant,
            queued_calls: 0,
            spawn_count: 0,
            secret_refs: Vec::new(),
        }
    }

    pub fn attach_secret_ref(&mut self, secret_ref: SecretRef) {
        self.secret_refs.push(secret_ref);
    }

    #[must_use]
    pub fn secret_refs(&self) -> &[SecretRef] {
        &self.secret_refs
    }

    #[must_use]
    pub const fn spec(&self) -> &McpServerSpec {
        &self.spec
    }

    #[must_use]
    pub const fn state(&self) -> McpServerState {
        self.state
    }

    #[must_use]
    pub const fn spawn_count(&self) -> u64 {
        self.spawn_count
    }

    #[must_use]
    pub const fn queued_calls(&self) -> u32 {
        self.queued_calls
    }

    /// Serves cached tool metadata while keeping the server strictly [`McpServerState::Dormant`]
    /// (zero process spawns).
    #[must_use]
    pub fn list_cached_tools(&self) -> &[McpToolSummary] {
        &self.spec.cached_tool_index
    }

    /// Advances the FSM deterministically for `(event, now)` and returns emitted [`McpEffect`]s.
    pub fn step(&mut self, event: McpEvent, now: LogicalTime) -> Vec<McpEffect> {
        let key = self.spec.multiplex_key;
        match event {
            McpEvent::ToolCallRequested => match self.state {
                McpServerState::Dormant => {
                    self.state = McpServerState::Starting { started_at: now };
                    self.queued_calls = 1;
                    self.spawn_count = self.spawn_count.saturating_add(1);
                    vec![McpEffect::SpawnServer { multiplex_key: key }]
                }
                McpServerState::Starting { .. } => {
                    self.queued_calls = self.queued_calls.saturating_add(1);
                    vec![McpEffect::QueueCallWhileStarting]
                }
                McpServerState::Warm {
                    active_calls,
                    observed_rss_bytes,
                    ..
                } => {
                    self.state = McpServerState::Warm {
                        last_active_at: now,
                        active_calls: active_calls.saturating_add(1),
                        observed_rss_bytes,
                    };
                    vec![McpEffect::DispatchCall]
                }
                McpServerState::Draining { .. } => {
                    vec![McpEffect::RejectCall(McpRejectReason::ServerDraining)]
                }
                McpServerState::Tripped { cooldown_until, .. } => {
                    if now < cooldown_until {
                        vec![McpEffect::RejectCall(McpRejectReason::ServerTripped {
                            cooldown_until,
                        })]
                    } else {
                        self.state = McpServerState::Starting { started_at: now };
                        self.queued_calls = 1;
                        self.spawn_count = self.spawn_count.saturating_add(1);
                        vec![McpEffect::SpawnServer { multiplex_key: key }]
                    }
                }
            },
            McpEvent::ServerReady => match self.state {
                McpServerState::Starting { .. } => {
                    let pending = self.queued_calls;
                    self.queued_calls = 0;
                    self.state = McpServerState::Warm {
                        last_active_at: now,
                        active_calls: pending,
                        observed_rss_bytes: 0,
                    };
                    vec![McpEffect::DispatchCall; pending as usize]
                }
                _ => Vec::new(),
            },
            McpEvent::ToolCallCompleted => match self.state {
                McpServerState::Warm {
                    active_calls,
                    observed_rss_bytes,
                    ..
                } if active_calls > 0 => {
                    self.state = McpServerState::Warm {
                        last_active_at: now,
                        active_calls: active_calls - 1,
                        observed_rss_bytes,
                    };
                    Vec::new()
                }
                _ => Vec::new(),
            },
            McpEvent::Tick => match self.state {
                McpServerState::Warm {
                    last_active_at,
                    active_calls,
                    ..
                } => {
                    if active_calls == 0
                        && now >= last_active_at
                        && now.saturating_sub(last_active_at) >= self.spec.idle_timeout_ms
                    {
                        self.state = McpServerState::Draining {
                            drain_started_at: now,
                        };
                        vec![McpEffect::GracefulShutdown { multiplex_key: key }]
                    } else {
                        Vec::new()
                    }
                }
                _ => Vec::new(),
            },
            McpEvent::RssObserved { rss_bytes } => match self.state {
                McpServerState::Starting { .. }
                | McpServerState::Warm { .. }
                | McpServerState::Draining { .. } => {
                    if rss_bytes > self.spec.max_rss_bytes {
                        let reason = McpTripReason::RssLimitExceeded {
                            observed_bytes: rss_bytes,
                            max_bytes: self.spec.max_rss_bytes,
                        };
                        self.queued_calls = 0;
                        self.state = McpServerState::Tripped {
                            reason,
                            tripped_at: now,
                            cooldown_until: now.saturating_add(self.spec.trip_cooldown_ms),
                        };
                        vec![McpEffect::ForceIsolateAndTerminate {
                            multiplex_key: key,
                            reason,
                        }]
                    } else {
                        if let McpServerState::Warm {
                            last_active_at,
                            active_calls,
                            ..
                        } = self.state
                        {
                            self.state = McpServerState::Warm {
                                last_active_at,
                                active_calls,
                                observed_rss_bytes: rss_bytes,
                            };
                        }
                        Vec::new()
                    }
                }
                McpServerState::Dormant | McpServerState::Tripped { .. } => Vec::new(),
            },
            McpEvent::ProcessExited => match self.state {
                McpServerState::Draining { .. } => {
                    self.queued_calls = 0;
                    self.state = McpServerState::Dormant;
                    Vec::new()
                }
                McpServerState::Starting { .. } | McpServerState::Warm { .. } => {
                    self.queued_calls = 0;
                    self.state = McpServerState::Tripped {
                        reason: McpTripReason::UnexpectedExit,
                        tripped_at: now,
                        cooldown_until: now.saturating_add(self.spec.trip_cooldown_ms),
                    };
                    Vec::new()
                }
                McpServerState::Dormant | McpServerState::Tripped { .. } => Vec::new(),
            },
        }
    }
}

/// Validation errors for declarative harness specifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HarnessSpecError {
    EmptySkillName,
    EmptyTriggerDescription,
    InvalidSlashCommand { command: String },
    EmptySlashDescription,
    EmptySlashTarget,
    EmptyHookId,
    ZeroHookTimeout,
}

impl fmt::Display for HarnessSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySkillName => f.write_str("skill name must not be empty"),
            Self::EmptyTriggerDescription => {
                f.write_str("skill trigger description must not be empty")
            }
            Self::InvalidSlashCommand { command } => write!(
                f,
                "invalid slash command '{command}': must begin with '/' followed by [a-z0-9_-]+"
            ),
            Self::EmptySlashDescription => {
                f.write_str("slash command description must not be empty")
            }
            Self::EmptySlashTarget => {
                f.write_str("slash command target identifier must not be empty")
            }
            Self::EmptyHookId => f.write_str("hook spec id must not be empty"),
            Self::ZeroHookTimeout => f.write_str("hook timeout_ms must be > 0"),
        }
    }
}

impl std::error::Error for HarnessSpecError {}

/// Ownership scope of a declarative skill manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkillScope {
    Global,
    Workspace(WorkspaceScopeId),
    Bot(BotId),
}

/// Validated first-class skill manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillManifest {
    name: String,
    trigger_description: String,
    scope: SkillScope,
    content_digest: ContentDigest,
    revision: Revision,
}

impl SkillManifest {
    pub fn new(
        name: impl Into<String>,
        trigger_description: impl Into<String>,
        scope: SkillScope,
        content_digest: ContentDigest,
        revision: Revision,
    ) -> Result<Self, HarnessSpecError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(HarnessSpecError::EmptySkillName);
        }
        let trigger_description = trigger_description.into();
        if trigger_description.trim().is_empty() {
            return Err(HarnessSpecError::EmptyTriggerDescription);
        }
        Ok(Self {
            name: name.trim().to_owned(),
            trigger_description: trigger_description.trim().to_owned(),
            scope,
            content_digest,
            revision,
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn trigger_description(&self) -> &str {
        &self.trigger_description
    }

    #[must_use]
    pub const fn scope(&self) -> SkillScope {
        self.scope
    }

    #[must_use]
    pub const fn content_digest(&self) -> ContentDigest {
        self.content_digest
    }

    #[must_use]
    pub const fn revision(&self) -> Revision {
        self.revision
    }
}

/// Binding target for a [`SkillBinding`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkillBindingTarget {
    Global,
    Bot(BotId),
}

/// Declarative enable/suppress binding for a skill at global or per-bot scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillBinding {
    pub target: SkillBindingTarget,
    pub skill_name: String,
    pub content_digest: ContentDigest,
    pub enabled: bool,
}

/// Scope context passed to [`resolve_effective_skills`] enforcing strict bot and workspace isolation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkillResolutionContext {
    pub target_bot: Option<BotId>,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
}

/// Resolved effective skill after applying per-bot overrides, scope isolation, and manifest digest checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveSkill {
    pub skill_name: String,
    pub content_digest: ContentDigest,
    pub manifest_revision: Revision,
    pub source_target: SkillBindingTarget,
}

fn manifest_scope_compatible(
    manifest_scope: SkillScope,
    binding_target: SkillBindingTarget,
    ctx: &SkillResolutionContext,
) -> bool {
    match manifest_scope {
        SkillScope::Global => match binding_target {
            SkillBindingTarget::Global => true,
            SkillBindingTarget::Bot(b) => ctx.target_bot == Some(b),
        },
        SkillScope::Workspace(ws) => {
            ctx.workspace_scope_id == Some(ws)
                && match binding_target {
                    SkillBindingTarget::Global => true,
                    SkillBindingTarget::Bot(b) => ctx.target_bot == Some(b),
                }
        }
        SkillScope::Bot(b) => {
            ctx.target_bot == Some(b) && binding_target == SkillBindingTarget::Bot(b)
        }
    }
}

/// Resolves effective skills deterministically under strict bot and workspace scope isolation:
/// - Applies matching global bindings first, then overrides matching `skill_name` ONLY with
///   `bot_bindings` whose `target == SkillBindingTarget::Bot(b)` where `ctx.target_bot == Some(b)`;
/// - `enabled == false` suppresses the skill completely (even if enabled globally);
/// - Enforces [`SkillManifest::scope`] compatibility (`Global`, matching `Workspace(ws)`, or
///   matching `Bot(b)` with an explicit `SkillBindingTarget::Bot(b)` binding; a `Global` binding
///   can NEVER activate a `SkillScope::Bot(_)` manifest).
#[must_use]
pub fn resolve_effective_skills(
    ctx: &SkillResolutionContext,
    global_bindings: &[SkillBinding],
    bot_bindings: &[SkillBinding],
    manifests: &[SkillManifest],
) -> Vec<EffectiveSkill> {
    let mut merged: BTreeMap<&str, &SkillBinding> = BTreeMap::new();
    for binding in global_bindings {
        if binding.target == SkillBindingTarget::Global {
            merged.insert(binding.skill_name.as_str(), binding);
        }
    }
    if let Some(target_bot) = ctx.target_bot {
        for binding in bot_bindings {
            if binding.target == SkillBindingTarget::Bot(target_bot) {
                merged.insert(binding.skill_name.as_str(), binding);
            }
        }
    }

    let mut out = Vec::new();
    for (skill_name, binding) in merged {
        if !binding.enabled {
            continue;
        }
        let best_manifest = manifests
            .iter()
            .filter(|m| {
                m.name() == skill_name
                    && m.content_digest() == binding.content_digest
                    && manifest_scope_compatible(m.scope(), binding.target, ctx)
            })
            .max_by_key(|m| m.revision());
        if let Some(manifest) = best_manifest {
            out.push(EffectiveSkill {
                skill_name: manifest.name().to_owned(),
                content_digest: binding.content_digest,
                manifest_revision: manifest.revision(),
                source_target: binding.target,
            });
        }
    }
    out
}

/// Execution target bound to a [`SlashCommandSpec`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SlashCommandTarget {
    Builtin(String),
    Skill(String),
    TriggerAlias(String),
}

/// Validated slash command specification (`/[a-z0-9_-]+`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommandSpec {
    command: String,
    description: String,
    target: SlashCommandTarget,
    min_autonomy: AutonomyLevel,
}

impl SlashCommandSpec {
    pub fn new(
        command: impl Into<String>,
        description: impl Into<String>,
        target: SlashCommandTarget,
        min_autonomy: AutonomyLevel,
    ) -> Result<Self, HarnessSpecError> {
        let command = command.into();
        let valid_slug = command
            .strip_prefix('/')
            .is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            });
        if !valid_slug {
            return Err(HarnessSpecError::InvalidSlashCommand { command });
        }
        let description = description.into();
        if description.trim().is_empty() {
            return Err(HarnessSpecError::EmptySlashDescription);
        }
        let normalized_target = match target {
            SlashCommandTarget::Builtin(name) => {
                let t = name.trim();
                if t.is_empty() {
                    return Err(HarnessSpecError::EmptySlashTarget);
                }
                SlashCommandTarget::Builtin(t.to_owned())
            }
            SlashCommandTarget::Skill(name) => {
                let t = name.trim();
                if t.is_empty() {
                    return Err(HarnessSpecError::EmptySlashTarget);
                }
                SlashCommandTarget::Skill(t.to_owned())
            }
            SlashCommandTarget::TriggerAlias(name) => {
                let t = name.trim();
                if t.is_empty() {
                    return Err(HarnessSpecError::EmptySlashTarget);
                }
                SlashCommandTarget::TriggerAlias(t.to_owned())
            }
        };
        Ok(Self {
            command,
            description: description.trim().to_owned(),
            target: normalized_target,
            min_autonomy,
        })
    }

    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    #[must_use]
    pub const fn target(&self) -> &SlashCommandTarget {
        &self.target
    }

    #[must_use]
    pub const fn min_autonomy(&self) -> AutonomyLevel {
        self.min_autonomy
    }
}

/// Lifecycle hook event attachment point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LifecycleHookEvent {
    PreTool,
    PostTool,
    TurnStart,
    TurnEnd,
    WorktreeSetup,
}

/// Policy applied to non-zero hook exit codes other than `0` (allow) and `2` (block with feedback).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HookExitPolicy {
    BlockWithFeedback,
    LogOnly,
    FailClosed,
}

/// Validated unified lifecycle hook specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSpec {
    id: String,
    event: LifecycleHookEvent,
    timeout_ms: u64,
    on_nonzero_exit: HookExitPolicy,
}

impl HookSpec {
    pub fn new(
        id: impl Into<String>,
        event: LifecycleHookEvent,
        timeout_ms: u64,
        on_nonzero_exit: HookExitPolicy,
    ) -> Result<Self, HarnessSpecError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(HarnessSpecError::EmptyHookId);
        }
        if timeout_ms == 0 {
            return Err(HarnessSpecError::ZeroHookTimeout);
        }
        Ok(Self {
            id: id.trim().to_owned(),
            event,
            timeout_ms,
            on_nonzero_exit,
        })
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub const fn event(&self) -> LifecycleHookEvent {
        self.event
    }

    #[must_use]
    pub const fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    #[must_use]
    pub const fn on_nonzero_exit(&self) -> HookExitPolicy {
        self.on_nonzero_exit
    }
}

/// Deterministic verdict returned by [`evaluate_hook_exit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookExitVerdict {
    Allow,
    BlockWithFeedback { exit_code: i32 },
    LogOnly { exit_code: i32 },
    FailClosed { exit_code: i32 },
    FailClosedTimeout,
}

/// Evaluates lifecycle hook process exit status:
/// - `timed_out == true` -> `FailClosedTimeout` (always fail-closed regardless of exit code/policy);
/// - `exit_code == 0` -> `Allow`;
/// - `exit_code == 2` -> `BlockWithFeedback { exit_code: 2 }`;
/// - Any other non-zero exit code follows `policy`.
#[must_use]
pub const fn evaluate_hook_exit(
    exit_code: i32,
    timed_out: bool,
    policy: HookExitPolicy,
) -> HookExitVerdict {
    if timed_out {
        return HookExitVerdict::FailClosedTimeout;
    }
    match exit_code {
        0 => HookExitVerdict::Allow,
        2 => HookExitVerdict::BlockWithFeedback { exit_code: 2 },
        code => match policy {
            HookExitPolicy::BlockWithFeedback => HookExitVerdict::BlockWithFeedback { exit_code: code },
            HookExitPolicy::LogOnly => HookExitVerdict::LogOnly { exit_code: code },
            HookExitPolicy::FailClosed => HookExitVerdict::FailClosed { exit_code: code },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use crate::id::DeterministicIdGen;
    use crate::time::SeededEntropy;

    #[test]
    fn secret_ref_rejects_foreign_issuer_and_exposes_only_redacted_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut ent_a = SeededEntropy::from_seed(40);
        let mut ent_b = SeededEntropy::from_seed(41);
        let (issuer_a, gate_a) = SecretRefPair::bootstrap(&mut ent_a);
        let (issuer_b, _gate_b) = SecretRefPair::bootstrap(&mut ent_b);

        let sec_a = issuer_a.mint(SecretRefScheme::Keychain, "keychain:github-main")?;
        let sec_b = issuer_b.mint(SecretRefScheme::Keychain, "keychain:github-main")?;
        assert_eq!(sec_a.scheme(), SecretRefScheme::Keychain);
        assert_eq!(sec_a.redacted_label(), "keychain:github-main");

        let resolved = gate_a.verify_for_last_hop(&sec_a)?;
        assert_eq!(resolved.scheme(), SecretRefScheme::Keychain);
        assert_eq!(resolved.redacted_label(), "keychain:github-main");
        assert_eq!(
            gate_a.verify_for_last_hop(&sec_b).err(),
            Some(SecretRefError::UntrustedSecretIssuer)
        );
        assert_eq!(
            issuer_a.mint(SecretRefScheme::EnvVar, "   ").err(),
            Some(SecretRefError::EmptyRedactedLabel)
        );
        Ok(())
    }

    #[test]
    fn mcp_server_fsm_lazy_start_scale_to_zero_and_rss_trip() {
        let key = McpMultiplexKey {
            server_fingerprint: sha256(b"mcp-git"),
            workspace_scope_id: Some(WorkspaceScopeId::from_digest(sha256(b"ws-1"))),
        };
        let spec = McpServerSpec {
            name: "git-mcp".to_owned(),
            multiplex_key: key,
            idle_timeout_ms: DEFAULT_MCP_IDLE_TIMEOUT_MS,
            max_rss_bytes: 256 * 1024 * 1024,
            trip_cooldown_ms: 10_000,
            cached_tool_index: vec![McpToolSummary {
                name: "git_diff".to_owned(),
                description: "Read diff".to_owned(),
                schema_digest: sha256(b"{}"),
            }],
        };
        let mut fsm = McpServerFsm::new(spec);

        // Cached tool listing stays Dormant with 0 spawns
        assert_eq!(fsm.list_cached_tools().len(), 1);
        assert_eq!(fsm.state(), McpServerState::Dormant);
        assert_eq!(fsm.spawn_count(), 0);

        // First call spawns
        assert_eq!(
            fsm.step(McpEvent::ToolCallRequested, LogicalTime::new(100)),
            vec![McpEffect::SpawnServer { multiplex_key: key }]
        );
        assert_eq!(fsm.spawn_count(), 1);
        assert_eq!(
            fsm.step(McpEvent::ServerReady, LogicalTime::new(200)),
            vec![McpEffect::DispatchCall]
        );

        // Tick while active_calls > 0 NEVER reaps
        assert!(fsm.step(McpEvent::Tick, LogicalTime::new(1_000_000)).is_empty());
        assert!(matches!(fsm.state(), McpServerState::Warm { active_calls: 1, .. }));

        // Complete call at t=1_000_000; stray completion at t=1_250_000 MUST NOT reset last_active_at!
        assert!(fsm.step(McpEvent::ToolCallCompleted, LogicalTime::new(1_000_000)).is_empty());
        assert!(fsm.step(McpEvent::ToolCallCompleted, LogicalTime::new(1_250_000)).is_empty());
        assert!(fsm.step(McpEvent::Tick, LogicalTime::new(1_299_999)).is_empty());
        assert_eq!(
            fsm.step(McpEvent::Tick, LogicalTime::new(1_300_000)),
            vec![McpEffect::GracefulShutdown { multiplex_key: key }]
        );
        // Calls during Draining rejected cleanly without double-spawn
        assert_eq!(
            fsm.step(McpEvent::ToolCallRequested, LogicalTime::new(1_300_001)),
            vec![McpEffect::RejectCall(McpRejectReason::ServerDraining)]
        );
        assert!(fsm.step(McpEvent::ProcessExited, LogicalTime::new(1_300_050)).is_empty());
        assert_eq!(fsm.state(), McpServerState::Dormant);

        // Respawn then exceed RSS -> immediate Tripped + ForceIsolateAndTerminate
        assert_eq!(
            fsm.step(McpEvent::ToolCallRequested, LogicalTime::new(2_000_000)),
            vec![McpEffect::SpawnServer { multiplex_key: key }]
        );
        let trip_effects = fsm.step(
            McpEvent::RssObserved {
                rss_bytes: 512 * 1024 * 1024,
            },
            LogicalTime::new(2_000_100),
        );
        assert_eq!(
            trip_effects,
            vec![McpEffect::ForceIsolateAndTerminate {
                multiplex_key: key,
                reason: McpTripReason::RssLimitExceeded {
                    observed_bytes: 512 * 1024 * 1024,
                    max_bytes: 256 * 1024 * 1024,
                },
            }]
        );
        // Rejected before cooldown expires
        assert!(matches!(
            fsm.step(McpEvent::ToolCallRequested, LogicalTime::new(2_010_099)).as_slice(),
            [McpEffect::RejectCall(McpRejectReason::ServerTripped { .. })]
        ));
        // Allowed at cooldown boundary
        assert_eq!(
            fsm.step(McpEvent::ToolCallRequested, LogicalTime::new(2_010_100)),
            vec![McpEffect::SpawnServer { multiplex_key: key }]
        );
    }

    #[test]
    fn skills_slash_commands_and_hook_exit_specs_validate_and_resolve()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 42);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);
        let ws_a = WorkspaceScopeId::from_digest(sha256(b"ws-a"));
        let ws_b = WorkspaceScopeId::from_digest(sha256(b"ws-b"));
        let d_a = sha256(b"skill-a");
        let d_b = sha256(b"skill-b");
        let d_b_v2 = sha256(b"skill-b-v2");
        let d_ws = sha256(b"skill-ws");
        let d_bot_only = sha256(b"skill-bot-only");

        let manifests = vec![
            SkillManifest::new("alpha", "run alpha", SkillScope::Global, d_a, Revision::new(1))?,
            SkillManifest::new("beta", "run beta", SkillScope::Global, d_b, Revision::new(1))?,
            SkillManifest::new("beta", "run beta v2", SkillScope::Bot(bot_a), d_b_v2, Revision::new(2))?,
            SkillManifest::new("ws_tool", "workspace tool", SkillScope::Workspace(ws_a), d_ws, Revision::new(1))?,
            SkillManifest::new("private_a", "bot_a only", SkillScope::Bot(bot_a), d_bot_only, Revision::new(1))?,
        ];
        let globals = vec![
            SkillBinding {
                target: SkillBindingTarget::Global,
                skill_name: "alpha".to_owned(),
                content_digest: d_a,
                enabled: true,
            },
            SkillBinding {
                target: SkillBindingTarget::Global,
                skill_name: "beta".to_owned(),
                content_digest: d_b,
                enabled: true,
            },
            SkillBinding {
                target: SkillBindingTarget::Global,
                skill_name: "ws_tool".to_owned(),
                content_digest: d_ws,
                enabled: true,
            },
            // Global binding MUST NEVER activate a SkillScope::Bot(_) manifest
            SkillBinding {
                target: SkillBindingTarget::Global,
                skill_name: "private_a".to_owned(),
                content_digest: d_bot_only,
                enabled: true,
            },
        ];
        let bots = vec![
            SkillBinding {
                target: SkillBindingTarget::Bot(bot_a),
                skill_name: "alpha".to_owned(),
                content_digest: d_a,
                enabled: false,
            },
            SkillBinding {
                target: SkillBindingTarget::Bot(bot_a),
                skill_name: "beta".to_owned(),
                content_digest: d_b_v2,
                enabled: true,
            },
            // Bot(B) binding trying to suppress beta or activate bot_a's private skill MUST NOT affect bot_a
            SkillBinding {
                target: SkillBindingTarget::Bot(bot_b),
                skill_name: "beta".to_owned(),
                content_digest: d_b,
                enabled: false,
            },
            SkillBinding {
                target: SkillBindingTarget::Bot(bot_b),
                skill_name: "private_a".to_owned(),
                content_digest: d_bot_only,
                enabled: true,
            },
        ];

        // Context: bot_a in ws_a -> gets beta(v2, bot_a) + ws_tool(ws_a); alpha suppressed; private_a blocked (Global binding cannot activate Bot scope)
        let ctx_a_wsa = SkillResolutionContext {
            target_bot: Some(bot_a),
            workspace_scope_id: Some(ws_a),
        };
        let eff_a_wsa = resolve_effective_skills(&ctx_a_wsa, &globals, &bots, &manifests);
        assert_eq!(eff_a_wsa.len(), 2);
        assert_eq!(eff_a_wsa[0].skill_name, "beta");
        assert_eq!(eff_a_wsa[0].content_digest, d_b_v2);
        assert_eq!(eff_a_wsa[0].source_target, SkillBindingTarget::Bot(bot_a));
        assert_eq!(eff_a_wsa[1].skill_name, "ws_tool");

        // Context: bot_a in ws_b -> ws_a skill strictly excluded
        let ctx_a_wsb = SkillResolutionContext {
            target_bot: Some(bot_a),
            workspace_scope_id: Some(ws_b),
        };
        let eff_a_wsb = resolve_effective_skills(&ctx_a_wsb, &globals, &bots, &manifests);
        assert_eq!(eff_a_wsb.len(), 1);
        assert_eq!(eff_a_wsb[0].skill_name, "beta");

        // Context: bot_b in ws_b -> alpha active (not suppressed by bot_a!), beta suppressed by bot_b, private_a blocked (belongs to bot_a!)
        let ctx_b_wsb = SkillResolutionContext {
            target_bot: Some(bot_b),
            workspace_scope_id: Some(ws_b),
        };
        let eff_b_wsb = resolve_effective_skills(&ctx_b_wsb, &globals, &bots, &manifests);
        assert_eq!(eff_b_wsb.len(), 1);
        assert_eq!(eff_b_wsb[0].skill_name, "alpha");

        // Slash commands (including empty target rejection)
        assert!(
            SlashCommandSpec::new(
                "/review-pr_1",
                "Run review",
                SlashCommandTarget::Skill("beta".to_owned()),
                AutonomyLevel::L1,
            )
            .is_ok()
        );
        assert_eq!(
            SlashCommandSpec::new(
                "/empty-target",
                "Bad target",
                SlashCommandTarget::Skill("   ".to_owned()),
                AutonomyLevel::L0,
            ),
            Err(HarnessSpecError::EmptySlashTarget)
        );
        assert_eq!(
            SlashCommandSpec::new(
                "/empty-builtin",
                "Bad builtin",
                SlashCommandTarget::Builtin("".to_owned()),
                AutonomyLevel::L0,
            ),
            Err(HarnessSpecError::EmptySlashTarget)
        );
        assert!(
            SlashCommandSpec::new(
                "review",
                "Missing slash",
                SlashCommandTarget::Builtin("x".to_owned()),
                AutonomyLevel::L0,
            )
            .is_err()
        );
        assert!(
            SlashCommandSpec::new(
                "/BadCaps",
                "Uppercase rejected",
                SlashCommandTarget::Builtin("x".to_owned()),
                AutonomyLevel::L0,
            )
            .is_err()
        );

        // Hook exit evaluation
        assert_eq!(
            evaluate_hook_exit(0, true, HookExitPolicy::LogOnly),
            HookExitVerdict::FailClosedTimeout
        );
        assert_eq!(
            evaluate_hook_exit(0, false, HookExitPolicy::FailClosed),
            HookExitVerdict::Allow
        );
        assert_eq!(
            evaluate_hook_exit(2, false, HookExitPolicy::LogOnly),
            HookExitVerdict::BlockWithFeedback { exit_code: 2 }
        );
        assert_eq!(
            evaluate_hook_exit(1, false, HookExitPolicy::FailClosed),
            HookExitVerdict::FailClosed { exit_code: 1 }
        );
        assert_eq!(
            evaluate_hook_exit(1, false, HookExitPolicy::LogOnly),
            HookExitVerdict::LogOnly { exit_code: 1 }
        );
        Ok(())
    }
}
