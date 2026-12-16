use super::*;
use crate::mcp::{Client, Server, Tool};
use hex_core::harness_primitives as h;
use std::sync::Mutex;

pub(super) mod approved;
use approved::Registration as Stored;

struct Binding {
    id: McpServerId,
    fingerprint: Sha256Hex,
    scope: Option<WorkspaceScopeId>,
}

pub(super) struct Registration {
    key: String,
    approved: Option<Binding>,
    server: Server,
    tools: Vec<Tool>,
    schemas: Vec<hex_core::CachedMcpToolSchema>,
    raw_schemas: Vec<(String, String)>,
    enabled: std::sync::Arc<Mutex<Option<McpServerId>>>,
    control: Mutex<()>,
    reference: Option<SecretRefDescriptor>,
}
impl HostServices {
    /// Keep only metrics for the exact schema pinned by this registration.
    pub fn with_mcp_schema(
        mut self,
        key: &str,
        tool_name: &str,
        schema_json: &str,
    ) -> Result<Self> {
        valid(schema_json.len() <= MAX_FRAME)?;
        let r = self
            .servers
            .iter_mut()
            .find(|r| r.key == key)
            .ok_or(Error::Invalid)?;
        let t = r
            .tools
            .iter()
            .find(|t| t.name == tool_name)
            .ok_or(Error::Invalid)?;
        let parsed = serde_json::from_str::<serde_json::Value>(schema_json)
            .ok()
            .filter(|v| v.is_object())
            .ok_or(Error::Invalid)?;
        valid(
            hex_core::sha256(schema_json.as_bytes()).to_hex() == t.schema_sha256
                && !r.schemas.iter().any(|s| s.tool_name == tool_name),
        )?;
        // Always store compact single-line JSON (never pretty-printed) so compact_mcp_tool_spec
        // never conservatively degrades valid schemas to `truncated`.
        let compact = serde_json::to_string(&parsed).map_err(|_| Error::Invalid)?;
        r.schemas
            .push(hex_core::CachedMcpToolSchema::from_cached_strings(
                key,
                tool_name,
                &t.description,
                schema_json,
            ));
        r.raw_schemas.push((tool_name.to_owned(), compact));
        Ok(self)
    }

    /// Only native configuration supplies a process and optional sealed secret.
    pub fn with_mcp(self, name: &str, server: Server, tools: Vec<Tool>) -> Result<Self> {
        clean(name)?;
        self.register(name, server, tools, None)
    }

    /// Bind an approved declaration to a native launcher, never to its display name.
    /// Use the server ID as the key when calling `with_mcp_schema`.
    pub fn with_approved_mcp(
        self,
        server_id: McpServerId,
        approved_spec_fingerprint: Sha256Hex,
        workspace_scope_id: Option<WorkspaceScopeId>,
        server: Server,
        tools: Vec<Tool>,
    ) -> Result<Self> {
        let id = uuid::Uuid::try_parse(server_id.as_str()).map_err(|_| Error::Invalid)?;
        valid(id.get_version_num() == 7 && id.to_string() == server_id.as_str())?;
        valid(
            approved_spec_fingerprint
                .as_str()
                .parse::<hex_core::ContentDigest>()
                .is_ok(),
        )?;
        let binding = Binding {
            id: server_id,
            fingerprint: approved_spec_fingerprint,
            scope: workspace_scope_id,
        };
        self.register(&id.to_string(), server, tools, Some(binding))
    }

    fn register(
        mut self,
        key: &str,
        server: Server,
        tools: Vec<Tool>,
        approved: Option<Binding>,
    ) -> Result<Self> {
        if self.servers.len() >= 32 || key.len() > 128 || self.servers.iter().any(|r| r.key == key)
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
            key: key.into(),
            approved,
            server,
            tools,
            schemas: Vec::new(),
            raw_schemas: Vec::new(),
            enabled: std::sync::Arc::new(Mutex::new(None)),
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
    fn attach<'a>(
        &'a self,
        k: &'a Kernel,
        s: &Session,
        row: &Stored,
    ) -> Result<Option<Client<'a>>> {
        let spec = &row.summary;
        let Some(binding) = &self.approved else {
            return Ok(None);
        };
        if binding.id != spec.server_id
            || binding.fingerprint != spec.server_fingerprint
            || binding.scope != spec.workspace_scope_id
            || self.reference.as_slice() != spec.secret_refs.as_slice()
            || self.server.rss_limit == 0
            || self.server.rss_limit > spec.max_rss_bytes.get()
            || spec.idle_timeout_ms == SafeU64::ZERO
            || !row.verified()?
        {
            return Ok(None);
        }
        let c = match k.store.mcp(&k.gate, k.principal(s)?, &self.server) {
            Ok(c) if self.scope(&c) == binding.scope => c,
            Ok(_) | Err(Error::Denied | Error::Invalid) => return Ok(None),
            Err(e) => return Err(e),
        };
        c.for_registration(
            binding.id.as_str(),
            row.generation.as_deref(),
            spec.idle_timeout_ms.get(),
        )
        .map(Some)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.control.try_lock().map_err(|_| Error::Stale)
    }

    fn cache(&self, c: &Client<'_>) -> Result<()> {
        if !self.tools.is_empty() && c.tools()?.is_empty() {
            c.cache(self.tools.clone())?;
        }
        Ok(())
    }

    fn disable(&self, c: &Client<'_>) -> Result<()> {
        c.reclaim()?;
        *self.enabled.lock().map_err(|_| Error::Stopped)? = None;
        Ok(())
    }

    fn apply(
        &self,
        c: &Client<'_>,
        spec: Option<&McpServerSummary>,
        action: McpServerControlAction,
        defs: &crate::mcp::exposure::SharedMcpDefinitions,
    ) -> Result<A> {
        use McpServerControlAction::*;
        let id = self.id(c);
        match action {
            Enable { secret_ref } if secret_ref == self.reference => {
                *self.enabled.lock().map_err(|_| Error::Stopped)? = Some(id)
            }
            Disable => self.disable(c)?,
            Wake if self.enabled(&id)? => c.wake()?,
            Reclaim => c.reclaim()?,
            _ => return Err(Error::Denied),
        }
        Ok(A::McpServerUpdated {
            server: self.summary(c, spec, defs)?,
        })
    }

    pub(super) fn schema(
        &self,
        server_id: &McpServerId,
        tool: &McpToolSummary,
    ) -> Option<hex_core::CachedMcpToolSchema> {
        if self.approved.as_ref().is_some_and(|b| b.id != *server_id)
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
        schema.server_name = server_id.to_string();
        Some(schema)
    }
    fn id(&self, c: &Client<'_>) -> McpServerId {
        if let Some(binding) = &self.approved {
            return binding.id.clone();
        }
        hex_core::sha256(format!("{}:{}", c.identity().0, self.key).as_bytes())
            .to_hex()
            .into()
    }
    fn scope(&self, c: &Client<'_>) -> Option<WorkspaceScopeId> {
        c.scope().map(WorkspaceScopeId::new)
    }
    fn enabled(&self, id: &McpServerId) -> Result<bool> {
        Ok(self.enabled.lock().map_err(|_| Error::Stopped)?.as_ref() == Some(id))
    }
    pub(super) fn enabled_handle(&self) -> std::sync::Arc<Mutex<Option<McpServerId>>> {
        std::sync::Arc::clone(&self.enabled)
    }
    pub(super) fn compact_tool_spec(
        &self,
        defs: &crate::mcp::exposure::SharedMcpDefinitions,
        server_id: &McpServerId,
        fingerprint: &Sha256Hex,
        tool: &McpToolSummary,
    ) -> std::sync::Arc<hex_core::CompactedMcpToolSpec> {
        let compact = self
            .raw_schemas
            .iter()
            .find(|(name, _)| name == &tool.name)
            .map_or("{}", |(_, json_str)| json_str.as_str());
        let digest = tool
            .schema_digest
            .as_str()
            .parse::<hex_core::ContentDigest>()
            .unwrap_or_else(|_| hex_core::sha256(compact.as_bytes()));
        let raw = hex_core::RawMcpToolSpec {
            server_id: server_id.to_string(),
            tool_name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema_json: compact.to_owned(),
            schema_sha256: digest,
        };
        defs.intern(fingerprint, hex_core::compact_mcp_tool_spec(&raw))
    }
    fn exposed_schema_bytes(
        &self,
        defs: &crate::mcp::exposure::SharedMcpDefinitions,
        server_id: &McpServerId,
        fingerprint: &Sha256Hex,
        cached_tools: &[McpToolSummary],
    ) -> Option<usize> {
        if cached_tools.is_empty() {
            return None;
        }
        let mut total = 0usize;
        for tool in cached_tools {
            let interned = self.compact_tool_spec(defs, server_id, fingerprint, tool);
            total = total.saturating_add(interned.serialized_bytes);
        }
        Some(total)
    }

    fn summary(
        &self,
        c: &Client<'_>,
        spec: Option<&McpServerSummary>,
        defs: &crate::mcp::exposure::SharedMcpDefinitions,
    ) -> Result<McpServerSummary> {
        let server_id = self.id(c);
        let enabled = self.enabled(&server_id)?;
        let (v, spawns, now) = c.snapshot()?;
        let state = state(v)?;
        let timeout = c.idle_timeout_ms();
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
        let server_fingerprint = spec
            .map(|s| s.server_fingerprint.clone())
            .unwrap_or_else(|| c.identity().1.into());
        let exposed_schema_bytes = self
            .exposed_schema_bytes(defs, &server_id, &server_fingerprint, &cached_tools)
            .map(|n| safe(n as u64))
            .transpose()?;
        Ok(McpServerSummary {
            server_id,
            name: spec.map_or(&self.key, |s| &s.name).clone(),
            server_fingerprint,
            workspace_scope_id: self.scope(c),
            enabled,
            shared_across_sessions: spec.is_some_and(|s| s.shared_across_sessions),
            state,
            cached_tool_count: cached_tools.len() as u32,
            cached_tools,
            idle_timeout_ms: safe(timeout)?,
            scale_to_zero_remaining_ms: remaining,
            observed_rss_bytes: rss,
            max_rss_bytes: spec.map_or(safe(self.server.rss_limit)?, |s| s.max_rss_bytes),
            spawn_count: safe(spawns)?,
            secret_refs: self.reference.clone().into_iter().collect(),
            lazy_search_active: false,
            exposed_schema_bytes,
        })
    }
}
fn apply_lazy_exposure_flags(
    servers: &mut [(McpServerSummary, Option<&Registration>)],
    extra_enabled_bytes: usize,
) {
    let total_enabled = servers
        .iter()
        .filter(|(s, _)| s.enabled)
        .filter_map(|(s, _)| s.exposed_schema_bytes)
        .fold(extra_enabled_bytes, |acc, n| {
            acc.saturating_add(n.get() as usize)
        });
    let lazy = total_enabled > hex_core::MAX_MCP_TOTAL_EXPOSURE_BYTES;
    for (summary, _) in servers {
        if summary.enabled && summary.exposed_schema_bytes.is_some() {
            summary.lazy_search_active = lazy;
        }
    }
}

type CollectedServer<'a> = (
    McpServerSummary,
    Option<&'a Registration>,
    Option<crate::mcp::OwnedClient>,
);

impl Kernel {
    fn mounted(&self, id: &McpServerId) -> Option<&Registration> {
        self.host
            .servers
            .iter()
            .find(|r| r.approved.as_ref().is_some_and(|b| b.id == *id))
    }

    pub(super) fn list_servers(&self, s: &Session, scope: Option<WorkspaceScopeId>) -> Result<R> {
        let servers = self
            .mcp_servers(s, scope)?
            .into_iter()
            .map(|(summary, _)| summary)
            .collect::<Vec<_>>();
        if json(&servers)?.len() > MAX_FRAME - 1024 {
            return Err(Error::Rpc(ErrorCode::QuotaExhausted));
        }
        Ok(R::McpServerList { servers })
    }

    fn collect_mcp_servers_with_clients(
        &self,
        s: &Session,
        scope: Option<WorkspaceScopeId>,
    ) -> Result<Vec<CollectedServer<'_>>> {
        self.owner(s, None, scope.clone())?;
        let defs = self.store.shared_mcp_definitions();
        let mut servers = Vec::new();
        for r in self.host.servers.iter().filter(|r| r.approved.is_none()) {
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
            r.cache(&c)?;
            servers.push((r.summary(&c, None, &defs)?, Some(r), Some(c.owned())));
        }
        let rows = self
            .store
            .db
            .call(move |db| approved::registered(db, &scope))?;
        for row in rows {
            if let Some(r) = self.mounted(&row.summary.server_id)
                && let Some(c) = r.attach(self, s, &row)?
            {
                r.cache(&c)?;
                servers.push((
                    r.summary(&c, Some(&row.summary), &defs)?,
                    Some(r),
                    Some(c.owned()),
                ));
            } else {
                servers.push((row.dormant(), None, None));
            }
        }
        Ok(servers)
    }

    pub(super) fn mcp_servers(
        &self,
        s: &Session,
        scope: Option<WorkspaceScopeId>,
    ) -> Result<Vec<(McpServerSummary, Option<&Registration>)>> {
        let mut servers: Vec<_> = self
            .collect_mcp_servers_with_clients(s, scope.clone())?
            .into_iter()
            .map(|(summary, reg, _)| (summary, reg))
            .collect();
        let global_enabled_bytes = if scope.is_some() {
            self.collect_mcp_servers_with_clients(s, None)?
                .iter()
                .filter(|(summary, _, _)| summary.enabled)
                .filter_map(|(summary, _, _)| summary.exposed_schema_bytes)
                .fold(0usize, |acc, n| acc.saturating_add(n.get() as usize))
        } else {
            0
        };
        apply_lazy_exposure_flags(&mut servers, global_enabled_bytes);
        Ok(servers)
    }

    pub(super) fn sync_live_mcp_session(
        &self,
        s: &Session,
        session_id: &SessionId,
        scope: Option<WorkspaceScopeId>,
    ) -> Result<()> {
        if self.host.servers.is_empty() {
            self.store.update_live_mcp_session(
                session_id.as_str(),
                Vec::new(),
                Vec::new(),
                std::collections::HashMap::new(),
            );
            return Ok(());
        }
        let defs = self.store.shared_mcp_definitions();
        let mut catalog = Vec::new();
        let mut globals = Vec::new();
        let mut invokers = std::collections::HashMap::new();
        for sc in std::iter::once(None).chain(scope.map(Some)) {
            for (server, registration, owned) in self.collect_mcp_servers_with_clients(s, sc)? {
                let name = server.server_id.to_string();
                let available = server.enabled
                    && !matches!(
                        server.state,
                        McpServerState::Draining { .. } | McpServerState::Tripped { .. }
                    );
                globals.push(hex_core::GlobalCapabilityEntry {
                    target: hex_core::CapabilityTarget::McpServer {
                        server_name: name.clone(),
                    },
                    enabled: server.enabled,
                    available,
                });
                for tool in &server.cached_tools {
                    let has_schema = registration
                        .and_then(|r| r.schema(&server.server_id, tool))
                        .is_some();
                    globals.push(hex_core::GlobalCapabilityEntry {
                        target: hex_core::CapabilityTarget::McpTool {
                            server_name: name.clone(),
                            tool_name: tool.name.clone(),
                        },
                        enabled: true,
                        available: has_schema,
                    });
                    if available && let Some(r) = registration {
                        let spec = r.compact_tool_spec(
                            &defs,
                            &server.server_id,
                            &server.server_fingerprint,
                            tool,
                        );
                        catalog.push(crate::mcp::exposure::CatalogToolEntry {
                            spec,
                            minimum_autonomy: tool.minimum_autonomy,
                        });
                    }
                }
                if available && let (Some(r), Some(client)) = (registration, owned) {
                    invokers.insert(
                        name.clone(),
                        crate::mcp::LiveServerHandle {
                            server_id: name,
                            enabled: r.enabled_handle(),
                            client,
                        },
                    );
                }
            }
        }
        self.store
            .update_live_mcp_session(session_id.as_str(), catalog, globals, invokers);
        Ok(())
    }

    fn current_server(&self, id: McpServerId) -> Result<Stored> {
        self.store.db.call(move |db| Stored::current(db, &id))
    }

    pub(super) fn control_server(
        &self,
        s: &Session,
        id: McpServerId,
        action: McpServerControlAction,
    ) -> Result<A> {
        let principal = self.principal(s)?;
        let defs = self.store.shared_mcp_definitions();
        let ack = if uuid::Uuid::try_parse(id.as_str()).is_ok() {
            let host = self.mounted(&id);
            let _guard = host.map(Registration::lock).transpose()?;
            let row = self.current_server(id)?;
            let unavailable = || Error::Rpc(ErrorCode::BackendUnavailable);
            let r = host.ok_or_else(unavailable)?;
            let c = r.attach(self, s, &row)?.ok_or_else(unavailable)?;
            r.cache(&c)?;
            r.apply(&c, Some(&row.summary), action, &defs)?
        } else {
            let mut updated = None;
            for r in self.host.servers.iter().filter(|r| r.approved.is_none()) {
                let c = match self.store.mcp(&self.gate, principal, &r.server) {
                    Ok(v) => v,
                    Err(Error::Denied) => continue,
                    Err(e) => return Err(e),
                };
                if r.id(&c) == id {
                    let _guard = r.lock()?;
                    updated = Some(r.apply(&c, None, action, &defs)?);
                    break;
                }
            }
            updated.ok_or(Error::Denied)?
        };
        if let A::McpServerUpdated { mut server } = ack {
            if server.enabled && server.exposed_schema_bytes.is_some() {
                let list = self.mcp_servers(s, server.workspace_scope_id.clone())?;
                if let Some((projected, _)) = list
                    .into_iter()
                    .find(|(item, _)| item.server_id == server.server_id)
                {
                    server.lazy_search_active = projected.lazy_search_active;
                    server.exposed_schema_bytes = projected.exposed_schema_bytes;
                }
            }
            return Ok(A::McpServerUpdated { server });
        }
        Ok(ack)
    }

    pub(super) fn remove_server(&self, s: &Session, id: McpServerId) -> Result<A> {
        self.principal(s)?;
        // Serialize with Wake through the commit. Never hold a DB transaction while reaping.
        let host = self.mounted(&id);
        let _guard = host.map(Registration::lock).transpose()?;
        let row = self.current_server(id)?;
        if let Some(r) = host {
            let c = r
                .attach(self, s, &row)?
                .ok_or(Error::Rpc(ErrorCode::BackendUnavailable))?;
            r.disable(&c)?;
        } else if !row.verified()? {
            return Err(Error::Rpc(ErrorCode::BackendUnavailable));
        }
        let result = self.store.db.write(move |db| row.delete(db))?;
        self.changes.notify();
        Ok(result)
    }
}
