use super::*;
use crate::mcp::{Client, Server, Tool};
use hex_core::harness_primitives as h;
use std::sync::Mutex;

pub(super) struct Registration {
    name: String,
    server: Server,
    tools: Vec<Tool>,
    schemas: Vec<hex_core::CachedMcpToolSchema>,
    enabled: Mutex<Option<McpServerId>>,
    control: Mutex<()>,
    reference: Option<SecretRefDescriptor>,
}
impl HostServices {
    /// Keep only metrics for the exact schema pinned by this registration.
    pub fn with_mcp_schema(
        mut self,
        server_name: &str,
        tool_name: &str,
        schema_json: &str,
    ) -> Result<Self> {
        valid(schema_json.len() <= MAX_FRAME)?;
        let r = self
            .servers
            .iter_mut()
            .find(|r| r.name == server_name)
            .ok_or(Error::Invalid)?;
        let t = r
            .tools
            .iter()
            .find(|t| t.name == tool_name)
            .ok_or(Error::Invalid)?;
        valid(
            hex_core::sha256(schema_json.as_bytes()).to_hex() == t.schema_sha256
                && serde_json::from_str::<serde_json::Value>(schema_json)
                    .is_ok_and(|v| v.is_object())
                && !r.schemas.iter().any(|s| s.tool_name == tool_name),
        )?;
        r.schemas
            .push(hex_core::CachedMcpToolSchema::from_cached_strings(
                server_name,
                tool_name,
                &t.description,
                schema_json,
            ));
        Ok(self)
    }

    /// Only native configuration supplies a process and optional sealed secret.
    pub fn with_mcp(mut self, name: &str, server: Server, tools: Vec<Tool>) -> Result<Self> {
        clean(name)?;
        if self.servers.len() >= 32
            || name.len() > 128
            || self.servers.iter().any(|r| r.name == name)
        {
            return Err(Error::Invalid);
        }
        let reference = server
            .credential
            .as_ref()
            .map(|c| {
                let r = c.reference();
                // Validate the entire descriptor, then use the stricter
                // memory policy on the alias. "keychain:" is the scheme
                // emitted by the trusted issuer, never a lookup request.
                hex_core::SecretRedactor::new()
                    .inspect(r.redacted_label())
                    .map_err(|_| Error::Denied)?;
                let label = r.redacted_label();
                clean(if r.scheme() == h::SecretRefScheme::Keychain {
                    label.strip_prefix("keychain:").unwrap_or(label)
                } else {
                    label
                })?;
                Ok::<_, Error>(SecretRefDescriptor {
                    scheme: match r.scheme() {
                        h::SecretRefScheme::EnvVar => SecretRefScheme::EnvVar,
                        h::SecretRefScheme::Keychain => SecretRefScheme::Keychain,
                        h::SecretRefScheme::OnePassword => SecretRefScheme::OnePassword,
                    },
                    redacted_label: r.redacted_label().into(),
                    credential_handle_id: None,
                })
            })
            .transpose()?;
        self.servers.push(Registration {
            name: name.into(),
            server,
            tools,
            schemas: Vec::new(),
            enabled: Mutex::new(None),
            control: Mutex::new(()),
            reference,
        });
        Ok(self)
    }
}
fn state(v: h::McpServerState) -> Result<McpServerState> {
    use h::McpServerState as S;
    Ok(match v {
        S::Dormant => McpServerState::Dormant,
        S::Starting { started_at } => McpServerState::Starting {
            started_at_ms: safe(started_at.as_u64())?,
        },
        S::Warm {
            last_active_at,
            active_calls,
            observed_rss_bytes,
        } => McpServerState::Warm {
            last_active_at_ms: safe(last_active_at.as_u64())?,
            active_calls,
            observed_rss_bytes: safe(observed_rss_bytes)?,
        },
        S::Draining { drain_started_at } => McpServerState::Draining {
            drain_started_at_ms: safe(drain_started_at.as_u64())?,
        },
        S::Tripped {
            reason,
            tripped_at,
            cooldown_until,
        } => McpServerState::Tripped {
            reason: match reason {
                h::McpTripReason::UnexpectedExit => McpTripReason::UnexpectedExit,
                h::McpTripReason::RssLimitExceeded {
                    observed_bytes,
                    max_bytes,
                } => McpTripReason::RssLimitExceeded {
                    observed_bytes: safe(observed_bytes)?,
                    max_bytes: safe(max_bytes)?,
                },
            },
            tripped_at_ms: safe(tripped_at.as_u64())?,
            cooldown_until_ms: safe(cooldown_until.as_u64())?,
        },
    })
}
impl Registration {
    pub(super) fn schema(
        &self,
        server: &McpServerSummary,
        tool: &McpToolSummary,
    ) -> Option<hex_core::CachedMcpToolSchema> {
        if self.name != server.name
            || !self.tools.iter().any(|t| {
                t.name == tool.name
                    && t.schema_sha256 == tool.schema_digest.as_str()
                    && t.description == tool.description
            })
        {
            return None;
        }
        let mut schema = self
            .schemas
            .iter()
            .find(|s| s.tool_name == tool.name)?
            .clone();
        schema.server_name = server.server_id.to_string();
        Some(schema)
    }
    fn id(&self, c: &Client<'_>) -> McpServerId {
        hex_core::sha256(format!("{}:{}", c.identity().0, self.name).as_bytes())
            .to_hex()
            .into()
    }
    fn scope(&self, c: &Client<'_>) -> Option<WorkspaceScopeId> {
        c.scope().map(WorkspaceScopeId::new)
    }
    fn enabled(&self, id: &McpServerId) -> Result<bool> {
        Ok(self.enabled.lock().map_err(|_| Error::Stopped)?.as_ref() == Some(id))
    }
    fn summary(&self, c: &Client<'_>) -> Result<McpServerSummary> {
        let server_id = self.id(c);
        let enabled = self.enabled(&server_id)?;
        let (v, spawns, now) = c.snapshot()?;
        let state = state(v)?;
        let timeout = h::DEFAULT_MCP_IDLE_TIMEOUT_MS;
        let remaining = match state {
            McpServerState::Warm {
                last_active_at_ms,
                active_calls: 0,
                ..
            } => Some(safe(
                timeout.saturating_sub(now.saturating_sub(last_active_at_ms.get())),
            )?),
            _ => None,
        };
        let rss = match state {
            McpServerState::Warm {
                observed_rss_bytes, ..
            } => observed_rss_bytes,
            McpServerState::Tripped {
                reason: McpTripReason::RssLimitExceeded { observed_bytes, .. },
                ..
            } => observed_bytes,
            _ => SafeU64::ZERO,
        };
        let cached_tools = c
            .tools()?
            .into_iter()
            .map(|t| McpToolSummary {
                name: t.name,
                description: t.description,
                schema_digest: t.schema_sha256.into(),
                minimum_autonomy: tier(t.minimum_tier),
            })
            .collect::<Vec<_>>();
        Ok(McpServerSummary {
            server_id,
            name: self.name.clone(),
            server_fingerprint: c.identity().1.into(),
            workspace_scope_id: self.scope(c),
            enabled,
            shared_across_sessions: false,
            state,
            cached_tool_count: cached_tools.len() as u32,
            cached_tools,
            idle_timeout_ms: safe(timeout)?,
            scale_to_zero_remaining_ms: remaining,
            observed_rss_bytes: rss,
            max_rss_bytes: safe(self.server.rss_limit)?,
            spawn_count: safe(spawns)?,
            secret_refs: self.reference.clone().into_iter().collect(),
        })
    }
}
impl Kernel {
    pub(super) fn servers(&self, s: &Session, scope: Option<WorkspaceScopeId>) -> Result<R> {
        self.owner(s, None, scope.clone())?;
        let mut servers = Vec::new();
        for r in &self.host.servers {
            if r.server.workspace.map(|w| w.digest().to_hex())
                != scope
                    .as_ref()
                    .and_then(|k| k.as_str().split_once('-').map(|v| v.1.to_owned()))
            {
                continue;
            }
            let c = self.store.mcp(&self.gate, self.principal(s)?, &r.server)?;
            if r.scope(&c) != scope {
                return Err(Error::Denied);
            }
            if c.tools()?.is_empty() && !r.tools.is_empty() {
                c.cache(r.tools.clone())?;
            }
            servers.push(r.summary(&c)?);
        }
        Ok(R::McpServerList { servers })
    }
    pub(super) fn control_server(
        &self,
        s: &Session,
        id: McpServerId,
        action: McpServerControlAction,
    ) -> Result<A> {
        use McpServerControlAction::*;
        let principal = self.principal(s)?;
        for r in &self.host.servers {
            let c = match self.store.mcp(&self.gate, principal, &r.server) {
                Ok(v) => v,
                Err(Error::Denied) => continue,
                Err(e) => return Err(e),
            };
            if r.id(&c) != id {
                continue;
            }
            let _guard = r.control.try_lock().map_err(|_| Error::Stale)?;
            match action {
                Enable { secret_ref } if secret_ref == r.reference => {
                    *r.enabled.lock().map_err(|_| Error::Stopped)? = Some(id)
                }
                Disable => {
                    c.reclaim()?;
                    *r.enabled.lock().map_err(|_| Error::Stopped)? = None;
                }
                Wake if r.enabled(&id)? => c.wake()?,
                Reclaim => c.reclaim()?,
                _ => return Err(Error::Denied),
            }
            return Ok(A::McpServerUpdated {
                server: r.summary(&c)?,
            });
        }
        Err(Error::Denied)
    }
}
