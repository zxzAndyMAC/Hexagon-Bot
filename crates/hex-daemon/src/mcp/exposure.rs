//! MCP lazy-exposure registry, cross-session `Weak` sharing, and static
//! `[tool_search, mcp_invoke]` L0 meta-tool pair (Wave 3.3B · 2B).

use crate::{Error, Result};
use hex_agent::ToolDefinition;
use hex_core::{
    CapabilityOverride, CapabilityResolver, CapabilityTarget, CompactedMcpToolSpec,
    GlobalCapabilityEntry, MAX_MCP_TOTAL_EXPOSURE_BYTES, MAX_SESSION_ANCHORED_MCP_TOOLS,
    MCP_TOOL_SEARCH_DEFAULT_LIMIT, RawMcpToolSpec, compact_mcp_tool_spec, rank_mcp_tools, sha256,
};
use hex_protocol::{AutonomyTier, Sha256Hex};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, Weak};

pub const TOOL_SEARCH_NAME: &str = "tool_search";
pub const MCP_INVOKE_NAME: &str = "mcp_invoke";

pub fn is_mcp_meta_tool(name: &str) -> bool {
    matches!(name, TOOL_SEARCH_NAME | MCP_INVOKE_NAME)
}

/// Constant ~1.1 KiB static L0 meta-tool pair exposed when enabled MCP schemas exceed 64 KiB.
pub fn lazy_meta_tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: TOOL_SEARCH_NAME.into(),
            schema: json!({"type":"object","additionalProperties":false,"required":["query"],"properties":{"query":{"type":"string","description":"Keywords matching MCP server or tool name/description"},"limit":{"type":"integer","description":"Maximum tools to return and anchor (1..=5)"}}}),
        },
        ToolDefinition {
            name: MCP_INVOKE_NAME.into(),
            schema: json!({"type":"object","additionalProperties":false,"required":["server_id","tool_name","arguments"],"properties":{"server_id":{"type":"string","description":"Anchored MCP server identifier from tool_search"},"tool_name":{"type":"string","description":"Anchored MCP tool name from tool_search"},"arguments":{"type":"object","description":"JSON object arguments matching anchored tool schema"}}}),
        },
    ]
}

/// Estimated L0 context tokens for the constant `[tool_search, mcp_invoke]` pair.
pub fn lazy_meta_tools_estimated_tokens() -> u32 {
    let n: usize = lazy_meta_tools()
        .iter()
        .map(|t| t.name.len() + serde_json::to_string(&t.schema).map_or(0, |s| s.len()) + 32)
        .sum();
    n.div_ceil(4) as u32
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct McpDefKey {
    pub server_fingerprint: Sha256Hex,
    pub tool_name: String,
    pub schema_digest: Sha256Hex,
}

/// Cross-session `Weak` interning table with lazy reclamation of dropped specs.
#[derive(Default)]
pub struct SharedMcpDefinitions {
    entries: Mutex<HashMap<McpDefKey, Weak<CompactedMcpToolSpec>>>,
}

impl SharedMcpDefinitions {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<McpDefKey, Weak<CompactedMcpToolSpec>>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn intern(&self, fp: &Sha256Hex, spec: CompactedMcpToolSpec) -> Arc<CompactedMcpToolSpec> {
        let key = McpDefKey {
            server_fingerprint: fp.clone(),
            tool_name: spec.tool_name.clone(),
            schema_digest: Sha256Hex::new(spec.schema_sha256.to_hex()),
        };
        let mut map = self.lock();
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        map.retain(|_, w| w.strong_count() > 0);
        let arc = Arc::new(spec);
        map.insert(key, Arc::downgrade(&arc));
        arc
    }

    /// Normalizes `schema_json` with compact single-line JSON (`serde_json::to_string`, never
    /// pretty-printed), preserves `schema_sha256`, compacts `<= 8_000 B`, and interns.
    pub fn compact_and_intern_str(
        &self,
        fp: &Sha256Hex,
        sid: &str,
        name: &str,
        desc: &str,
        schema_json: &str,
    ) -> Result<Arc<CompactedMcpToolSpec>> {
        let parsed: Value = serde_json::from_str(schema_json).map_err(|_| Error::Invalid)?;
        if !parsed.is_object() {
            return Err(Error::Invalid);
        }
        let raw = RawMcpToolSpec {
            server_id: sid.to_owned(),
            tool_name: name.to_owned(),
            description: desc.to_owned(),
            input_schema_json: serde_json::to_string(&parsed).map_err(|_| Error::Invalid)?,
            schema_sha256: sha256(schema_json.as_bytes()),
        };
        Ok(self.intern(fp, compact_mcp_tool_spec(&raw)))
    }

    pub fn live_count(&self) -> usize {
        self.lock()
            .values()
            .filter(|w| w.strong_count() > 0)
            .count()
    }
    pub fn map_len(&self) -> usize {
        self.lock().len()
    }
    pub fn prune_dead(&self) -> usize {
        let mut map = self.lock();
        map.retain(|_, w| w.strong_count() > 0);
        map.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExposureMode {
    Direct(Vec<Arc<CompactedMcpToolSpec>>),
    LazySearch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogToolEntry {
    pub spec: Arc<CompactedMcpToolSpec>,
    pub minimum_autonomy: AutonomyTier,
}

pub type InvokeAuthorization = CatalogToolEntry;

/// Per-session MCP exposure state (Direct vs LazySearch) with monotonic anchoring (`<= 16`).
#[derive(Clone, Debug)]
pub struct SessionMcpExposure {
    mode: ExposureMode,
    catalog: Vec<CatalogToolEntry>,
    anchored: Vec<Arc<CompactedMcpToolSpec>>,
    total_bytes: usize,
}

impl SessionMcpExposure {
    pub fn from_catalog(mut catalog: Vec<CatalogToolEntry>) -> Self {
        catalog.sort_by(|a, b| {
            (&a.spec.server_id, &a.spec.tool_name).cmp(&(&b.spec.server_id, &b.spec.tool_name))
        });
        let total_bytes = catalog
            .iter()
            .fold(0usize, |a, e| a.saturating_add(e.spec.serialized_bytes));
        let mode = if total_bytes > MAX_MCP_TOTAL_EXPOSURE_BYTES {
            ExposureMode::LazySearch
        } else {
            ExposureMode::Direct(catalog.iter().map(|e| Arc::clone(&e.spec)).collect())
        };
        Self {
            mode,
            catalog,
            anchored: Vec::new(),
            total_bytes,
        }
    }

    pub fn mode(&self) -> &ExposureMode {
        &self.mode
    }
    pub fn is_lazy_search_active(&self) -> bool {
        matches!(self.mode, ExposureMode::LazySearch)
    }
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
    pub fn anchored(&self) -> &[Arc<CompactedMcpToolSpec>] {
        &self.anchored
    }

    /// Rebuilds catalog & mode across turns while monotonically preserving still-present anchors.
    pub fn refresh_catalog(&mut self, catalog: Vec<CatalogToolEntry>) {
        let next = Self::from_catalog(catalog);
        let retained = self
            .anchored
            .iter()
            .filter_map(|p| {
                next.catalog
                    .iter()
                    .find(|e| e.spec.server_id == p.server_id && e.spec.tool_name == p.tool_name)
                    .map(|e| Arc::clone(&e.spec))
            })
            .take(MAX_SESSION_ANCHORED_MCP_TOOLS)
            .collect();
        self.mode = next.mode;
        self.catalog = next.catalog;
        self.total_bytes = next.total_bytes;
        self.anchored = retained;
    }

    pub fn l0_tool_definitions(&self) -> Vec<ToolDefinition> {
        let ExposureMode::Direct(specs) = &self.mode else {
            return lazy_meta_tools();
        };
        specs
            .iter()
            .map(|s| ToolDefinition {
                name: format!("mcp__{}__{}", s.server_id, s.tool_name),
                schema: serde_json::from_str(&s.input_schema_json)
                    .unwrap_or_else(|_| json!({"type":"object"})),
            })
            .collect()
    }

    fn has_anchor(&self, sid: &str, name: &str) -> bool {
        self.anchored
            .iter()
            .any(|a| a.server_id == sid && a.tool_name == name)
    }

    /// Offline in-memory `tool_search` (NEVER wakes `Dormant` servers); anchors hits (`<= 16`).
    pub fn search(&mut self, query: &str, limit: Option<usize>) -> Vec<Arc<CompactedMcpToolSpec>> {
        let specs: Vec<_> = self.catalog.iter().map(|e| (*e.spec).clone()).collect();
        let cap = limit.unwrap_or(MCP_TOOL_SEARCH_DEFAULT_LIMIT);
        let mut out = Vec::new();
        for idx in rank_mcp_tools(query, &specs, cap) {
            if let Some(entry) = self.catalog.get(idx) {
                let arc = Arc::clone(&entry.spec);
                if self.anchored.len() < MAX_SESSION_ANCHORED_MCP_TOOLS
                    && !self.has_anchor(&arc.server_id, &arc.tool_name)
                {
                    self.anchored.push(Arc::clone(&arc));
                }
                out.push(arc);
            }
        }
        out
    }

    pub fn format_search_result_json(matches: &[Arc<CompactedMcpToolSpec>]) -> String {
        let items: Vec<_> = matches.iter().map(|s| s.to_compact_json()).collect();
        format!("[{}]", items.join(","))
    }

    /// Pre-wake `mcp_invoke` gate: CapabilityResolver + session anchor + schema validation.
    pub fn authorize_invoke(
        &self,
        sid: &str,
        name: &str,
        args: &Value,
        globals: &[GlobalCapabilityEntry],
        ovr: &BTreeMap<CapabilityTarget, CapabilityOverride>,
    ) -> Result<InvokeAuthorization> {
        let t = CapabilityTarget::McpTool {
            server_name: sid.into(),
            tool_name: name.into(),
        };
        if !CapabilityResolver::resolve_target(&t, globals, ovr).effective_enabled
            || (self.is_lazy_search_active() && !self.has_anchor(sid, name))
        {
            return Err(Error::Denied);
        }
        let e = self
            .catalog
            .iter()
            .find(|e| e.spec.server_id == sid && e.spec.tool_name == name);
        let entry = e.ok_or(Error::Denied)?;
        let obj = args.as_object().ok_or(Error::Invalid)?;
        if !entry.spec.truncated {
            let s: Value =
                serde_json::from_str(&entry.spec.input_schema_json).map_err(|_| Error::Invalid)?;
            let bad_req = s["required"].as_array().is_some_and(|r| {
                r.iter()
                    .filter_map(Value::as_str)
                    .any(|k| !obj.contains_key(k))
            });
            let bad_prop = s["additionalProperties"].as_bool() == Some(false)
                && s["properties"]
                    .as_object()
                    .is_some_and(|p| obj.keys().any(|k| !p.contains_key(k)));
            if bad_req || bad_prop {
                return Err(Error::Invalid);
            }
        }
        Ok(entry.clone())
    }
}

// A shared definition is inert. Each authenticated route owns its own anchors.
pub(super) struct ExternalCatalog {
    exposure: SessionMcpExposure,
    servers: HashMap<String, super::registry::Row>,
    globals: Vec<GlobalCapabilityEntry>,
}

impl ExternalCatalog {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.servers.contains_key(id)
    }
    pub(super) fn connection(
        &self,
        id: &str,
        epoch: hex_protocol::SafeU64,
    ) -> Option<Arc<hex_agent::live::mcp_http::Connection>> {
        let row = self.servers.get(id)?;
        row.link
            .clone()
            .filter(|link| row.config.revocation_epoch == epoch && link.current())
    }
    pub(super) fn build(
        definitions: &SharedMcpDefinitions,
        responses: Vec<(super::registry::Row, Value)>,
        bot: &hex_protocol::Bot,
    ) -> Result<Self> {
        let mut servers = HashMap::new();
        let mut catalog = vec![];
        let mut globals = vec![];
        for (row, result) in responses {
            let id = &row.config.server_id;
            let sid = id.to_string();
            let fingerprint = Sha256Hex::new(
                sha256(format!("{sid}/{}", row.config.revocation_epoch.get()).as_bytes()).to_hex(),
            );
            let tools = result["tools"].as_array().ok_or(Error::Invalid)?;
            if tools.len() > 128 {
                return Err(Error::Exhausted);
            }
            let mut seen = std::collections::HashSet::new();
            globals.push(GlobalCapabilityEntry {
                target: CapabilityTarget::McpServer {
                    server_name: sid.clone(),
                },
                enabled: true,
                available: true,
            });
            for tool in tools {
                let name = tool["name"].as_str().ok_or(Error::Invalid)?;
                if !seen.insert(name) {
                    return Err(Error::Invalid);
                }
                if !super::registry::Route::permitted(bot, id, Some(name)) {
                    continue;
                }
                let description = tool["description"].as_str().unwrap_or("");
                let schema = tool["inputSchema"].to_string();
                super::Tool {
                    name: name.into(),
                    description: description.into(),
                    schema_sha256: sha256(schema.as_bytes()).to_hex(),
                    minimum_tier: 2,
                }
                .summary()?;
                hex_core::SecretRedactor::new()
                    .inspect_workspace_source(&schema)
                    .map_err(|_| Error::Denied)?;
                let spec = definitions.compact_and_intern_str(
                    &fingerprint,
                    &sid,
                    name,
                    description,
                    &schema,
                )?;
                if spec.truncated {
                    continue;
                }
                globals.push(GlobalCapabilityEntry {
                    target: CapabilityTarget::McpTool {
                        server_name: sid.clone(),
                        tool_name: name.into(),
                    },
                    enabled: true,
                    available: true,
                });
                catalog.push(CatalogToolEntry {
                    spec,
                    minimum_autonomy: AutonomyTier::L2,
                });
            }
            servers.insert(sid, row);
        }
        let mut exposure = SessionMcpExposure::from_catalog(catalog);
        exposure.mode = ExposureMode::LazySearch;
        Ok(Self {
            exposure,
            servers,
            globals,
        })
    }

    pub(super) fn search(
        &mut self,
        previous: Option<&Self>,
        query: &str,
        limit: Option<usize>,
    ) -> Vec<Arc<CompactedMcpToolSpec>> {
        if let Some(previous) = previous {
            self.exposure.anchored = previous
                .exposure
                .anchored
                .iter()
                .filter(|a| {
                    previous
                        .servers
                        .get(&a.server_id)
                        .is_some_and(|row| row.link.as_ref().is_none_or(|l| l.current()))
                        && self
                            .exposure
                            .catalog
                            .iter()
                            .any(|entry| Arc::ptr_eq(&entry.spec, a))
                })
                .cloned()
                .collect();
        }
        self.exposure.search(query, limit)
    }

    pub(super) fn authorize(
        &self,
        sid: &str,
        name: &str,
        args: &Value,
        overrides: &BTreeMap<CapabilityTarget, CapabilityOverride>,
    ) -> Result<(InvokeAuthorization, super::registry::Row)> {
        let auth = self
            .exposure
            .authorize_invoke(sid, name, args, &self.globals, overrides)?;
        let schema = super::registry::decode(&auth.spec.input_schema_json)?;
        if !hex_agent::live::mcp_http::valid_arguments(&schema, args) {
            return Err(Error::Invalid);
        }
        let row = self.servers.get(sid).ok_or(Error::Denied)?.clone();
        if row.link.as_ref().is_some_and(|l| !l.current()) {
            return Err(Error::Stale);
        }
        Ok((auth, row))
    }
}

pub(super) fn ade_tools(
    surface: super::AdeToolSurface,
    store: &super::Store,
    external: Option<&super::registry::Route>,
) -> Vec<Value> {
    use super::ade_server::{ADE_MCP_TOOLS, AdeToolSurface, SESSION_CONTROL_MCP_TOOLS};
    let list: &[&str] = match surface {
        AdeToolSurface::FullWorkspaceAde | AdeToolSurface::FullWorkspaceWithExternalMcp => {
            &ADE_MCP_TOOLS
        }
        AdeToolSurface::SessionControlOnly => &SESSION_CONTROL_MCP_TOOLS,
    };
    let controls = if surface == AdeToolSurface::FullWorkspaceWithExternalMcp {
        &SESSION_CONTROL_MCP_TOOLS[..]
    } else {
        &[]
    };
    let mut tools: Vec<Value> = list
                    .iter().chain(controls)
                    .map(|n| json!({"name":n,"description":format!("Hexagon tool {n}"),"inputSchema":{"type":"object"}}))
                    .collect();
    if let Some(route) = external
        && store
            .external_rows(route)
            .is_ok_and(|rows| !rows.is_empty())
    {
        tools.extend(
            lazy_meta_tools()
                .into_iter()
                .map(|t| json!({"name":t.name,"inputSchema":t.schema})),
        );
    }

    tools
}
