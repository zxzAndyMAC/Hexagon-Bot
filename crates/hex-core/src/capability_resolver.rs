//! Wave 3 per-Bot tri-state capability resolver and zero-process MCP token estimator.
//!
//! Cost model (fail-closed):
//! - False negative (keeping an unavailable asset or child tool under a disabled MCP server
//!   disabled): costs one user toggle after enabling the parent asset.
//! - False positive (force-enabling an uninstalled asset or spawning cold MCP servers during
//!   config inspection): causes runtime failure or multi-GB idle MCP process bloat.
//!
//! Therefore resolution is 100% pure/in-memory, unavailable assets can NEVER be force-enabled,
//! a disabled parent `McpServer` ALWAYS disables every child `McpTool`, and MCP context token
//! estimation operates purely over cached schema metadata with zero process spawning.

use std::collections::BTreeMap;

pub use crate::mcp_compaction::{
    CompactedMcpToolSpec, MAX_MCP_TOOL_SPEC_BYTES, MAX_MCP_TOTAL_EXPOSURE_BYTES,
    MAX_SESSION_ANCHORED_MCP_TOOLS, MCP_TOOL_SEARCH_DEFAULT_LIMIT, RawMcpToolSpec,
    compact_mcp_tool_spec, rank_mcp_tools, requires_mcp_lazy_search,
};

/// Token threshold strictly above which MCP lazy-load recommendation activates (`> 4_000`).
pub const MCP_LAZY_LOAD_THRESHOLD_TOKENS: u64 = 4_000;

/// Fixed envelope overhead per enabled MCP tool definition (name, wrapper JSON, routing metadata).
pub const MCP_TOOL_ENVELOPE_BASE_TOKENS: u64 = 24;

/// Additional structural overhead per declared tool parameter.
pub const MCP_TOOL_PARAM_OVERHEAD_TOKENS: u64 = 6;

/// Additional structural overhead per schema nesting depth level.
pub const MCP_TOOL_NESTING_OVERHEAD_TOKENS: u64 = 4;

/// Per-Bot tri-state capability override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CapabilityOverride {
    #[default]
    Inherit,
    ForceEnable,
    ForceDisable,
}

/// Canonical identifier for an independently toggleable capability asset.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CapabilityTarget {
    Skill {
        name: String,
    },
    Connector {
        connector_id: String,
    },
    McpServer {
        server_name: String,
    },
    McpTool {
        server_name: String,
        tool_name: String,
    },
}

/// Global catalog state for a single capability asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalCapabilityEntry {
    pub target: CapabilityTarget,
    pub enabled: bool,
    pub available: bool,
}

/// Provenance explaining why a [`ResolvedCapability`] took its effective boolean value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResolutionOrigin {
    InheritedGlobal,
    BotForceEnabled,
    BotForceDisabled,
    ParentMcpServerDisabled,
    Unavailable,
}

/// Deterministic effective capability outcome for one [`CapabilityTarget`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCapability {
    pub target: CapabilityTarget,
    pub effective_enabled: bool,
    pub origin: ResolutionOrigin,
}

/// Pure tri-state capability resolver enforcing availability and MCP server-to-tool hierarchy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapabilityResolver;

impl CapabilityResolver {
    /// Resolves effective capabilities for every global entry (and any unknown override targets,
    /// which resolve fail-closed to `Unavailable`).
    #[must_use]
    pub fn resolve(
        global_entries: &[GlobalCapabilityEntry],
        bot_overrides: &BTreeMap<CapabilityTarget, CapabilityOverride>,
    ) -> BTreeMap<CapabilityTarget, ResolvedCapability> {
        let mut globals: BTreeMap<CapabilityTarget, &GlobalCapabilityEntry> = BTreeMap::new();
        for entry in global_entries {
            globals.insert(entry.target.clone(), entry);
        }

        let mut all_targets: Vec<CapabilityTarget> = globals.keys().cloned().collect();
        for target in bot_overrides.keys() {
            if !globals.contains_key(target) {
                all_targets.push(target.clone());
            }
        }

        let mut resolved: BTreeMap<CapabilityTarget, ResolvedCapability> = BTreeMap::new();

        // Pass 1: resolve all non-McpTool targets (Skills, Connectors, McpServers).
        for target in &all_targets {
            if matches!(target, CapabilityTarget::McpTool { .. }) {
                continue;
            }
            let outcome = resolve_leaf(
                target,
                globals.get(target).copied(),
                bot_overrides.get(target).copied().unwrap_or_default(),
            );
            resolved.insert(target.clone(), outcome);
        }

        // Pass 2: resolve McpTool targets enforcing strict parent McpServer dominance.
        for target in &all_targets {
            let CapabilityTarget::McpTool { server_name, .. } = target else {
                continue;
            };
            let global_opt = globals.get(target).copied();
            let outcome = match global_opt {
                None => ResolvedCapability {
                    target: target.clone(),
                    effective_enabled: false,
                    origin: ResolutionOrigin::Unavailable,
                },
                Some(entry) if !entry.available => ResolvedCapability {
                    target: target.clone(),
                    effective_enabled: false,
                    origin: ResolutionOrigin::Unavailable,
                },
                Some(entry) => {
                    let parent_key = CapabilityTarget::McpServer {
                        server_name: server_name.clone(),
                    };
                    let parent_enabled = resolved
                        .get(&parent_key)
                        .is_some_and(|parent| parent.effective_enabled);
                    if !parent_enabled {
                        ResolvedCapability {
                            target: target.clone(),
                            effective_enabled: false,
                            origin: ResolutionOrigin::ParentMcpServerDisabled,
                        }
                    } else {
                        resolve_leaf(
                            target,
                            Some(entry),
                            bot_overrides.get(target).copied().unwrap_or_default(),
                        )
                    }
                }
            };
            resolved.insert(target.clone(), outcome);
        }

        resolved
    }

    /// Resolves a single [`CapabilityTarget`] against global entries and Bot overrides.
    #[must_use]
    pub fn resolve_target(
        target: &CapabilityTarget,
        global_entries: &[GlobalCapabilityEntry],
        bot_overrides: &BTreeMap<CapabilityTarget, CapabilityOverride>,
    ) -> ResolvedCapability {
        let map = Self::resolve(global_entries, bot_overrides);
        if let Some(found) = map.get(target) {
            return found.clone();
        }
        ResolvedCapability {
            target: target.clone(),
            effective_enabled: false,
            origin: ResolutionOrigin::Unavailable,
        }
    }
}

fn resolve_leaf(
    target: &CapabilityTarget,
    global: Option<&GlobalCapabilityEntry>,
    override_state: CapabilityOverride,
) -> ResolvedCapability {
    let Some(entry) = global else {
        return ResolvedCapability {
            target: target.clone(),
            effective_enabled: false,
            origin: ResolutionOrigin::Unavailable,
        };
    };
    if !entry.available {
        return ResolvedCapability {
            target: target.clone(),
            effective_enabled: false,
            origin: ResolutionOrigin::Unavailable,
        };
    }
    match override_state {
        CapabilityOverride::ForceDisable => ResolvedCapability {
            target: target.clone(),
            effective_enabled: false,
            origin: ResolutionOrigin::BotForceDisabled,
        },
        CapabilityOverride::ForceEnable => ResolvedCapability {
            target: target.clone(),
            effective_enabled: true,
            origin: ResolutionOrigin::BotForceEnabled,
        },
        CapabilityOverride::Inherit => ResolvedCapability {
            target: target.clone(),
            effective_enabled: entry.enabled,
            origin: ResolutionOrigin::InheritedGlobal,
        },
    }
}

/// Cached MCP tool schema summary used for zero-process deterministic token estimation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedMcpToolSchema {
    pub server_name: String,
    pub tool_name: String,
    pub description_bytes: usize,
    pub schema_json_bytes: usize,
    pub parameter_count: u32,
    pub max_nesting_depth: u8,
}

impl CachedMcpToolSchema {
    /// Builds a deterministic schema summary purely from cached description & JSON strings
    /// with zero IO and zero external crates.
    #[must_use]
    pub fn from_cached_strings(
        server_name: impl Into<String>,
        tool_name: impl Into<String>,
        description: &str,
        schema_json: &str,
    ) -> Self {
        let (parameter_count, max_nesting_depth) = scan_json_schema_metrics(schema_json);
        Self {
            server_name: server_name.into(),
            tool_name: tool_name.into(),
            description_bytes: description.len(),
            schema_json_bytes: schema_json.len(),
            parameter_count,
            max_nesting_depth,
        }
    }
}

/// Deterministic zero-dependency structural scanner for cached JSON tool schemas.
///
/// Measures maximum brace/bracket nesting depth and counts declared properties inside
/// `"properties": { ... }` blocks (falling back to top-level object keys when no
/// `"properties"` block exists).
fn scan_json_schema_metrics(schema_json: &str) -> (u32, u8) {
    let bytes = schema_json.as_bytes();
    let mut i = 0usize;
    let mut depth: u32 = 0;
    let mut max_depth: u32 = 0;
    let mut properties_depth: Option<u32> = None;
    let mut expecting_properties_object = false;
    let mut properties_param_count: u32 = 0;
    let mut top_level_key_count: u32 = 0;
    let mut saw_properties_block = false;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = i.saturating_add(2);
                        continue;
                    }
                    if bytes[i] == b'"' {
                        break;
                    }
                    i += 1;
                }
                let end = i.min(bytes.len());
                let token = &schema_json[start..end];
                if i < bytes.len() {
                    i += 1;
                }
                // Peek past ASCII whitespace to check if this string is an object key (`:`).
                let mut look = i;
                while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                    look += 1;
                }
                if look < bytes.len() && bytes[look] == b':' {
                    if depth == 1 {
                        top_level_key_count = top_level_key_count.saturating_add(1);
                    }
                    if properties_depth == Some(depth) {
                        properties_param_count = properties_param_count.saturating_add(1);
                    }
                    if token == "properties" && properties_depth.is_none() {
                        expecting_properties_object = true;
                    }
                }
            }
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    max_depth = depth;
                }
                if b == b'{' && expecting_properties_object {
                    properties_depth = Some(depth);
                    saw_properties_block = true;
                    expecting_properties_object = false;
                } else if !b.is_ascii_whitespace() {
                    expecting_properties_object = false;
                }
                i += 1;
            }
            b'}' | b']' => {
                if properties_depth == Some(depth) {
                    properties_depth = None;
                }
                depth = depth.saturating_sub(1);
                expecting_properties_object = false;
                i += 1;
            }
            b':' => {
                i += 1;
            }
            c if c.is_ascii_whitespace() => {
                i += 1;
            }
            _ => {
                expecting_properties_object = false;
                i += 1;
            }
        }
    }

    let param_count = if saw_properties_block {
        properties_param_count
    } else {
        top_level_key_count
    };
    let clamped_depth = u8::try_from(max_depth).unwrap_or(u8::MAX);
    (param_count, clamped_depth)
}

/// Pure deterministic integer token estimator for one cached MCP tool schema.
///
/// Uses fixed integer arithmetic only (zero float drift, zero IO).
#[must_use]
pub fn estimate_tool_tokens(schema: &CachedMcpToolSchema) -> u64 {
    let payload_bytes = (schema.description_bytes as u64)
        .saturating_add(schema.schema_json_bytes as u64);
    let payload_tokens = payload_bytes.div_ceil(4);
    let param_tokens =
        u64::from(schema.parameter_count).saturating_mul(MCP_TOOL_PARAM_OVERHEAD_TOKENS);
    let nesting_tokens =
        u64::from(schema.max_nesting_depth).saturating_mul(MCP_TOOL_NESTING_OVERHEAD_TOKENS);

    MCP_TOOL_ENVELOPE_BASE_TOKENS
        .saturating_add(payload_tokens)
        .saturating_add(param_tokens)
        .saturating_add(nesting_tokens)
}

/// Token consumption attributed to one enabled MCP tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolTokenContribution {
    pub server_name: String,
    pub tool_name: String,
    pub estimated_tokens: u64,
}

/// Token consumption attributed to one enabled MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerTokenContribution {
    pub server_name: String,
    pub estimated_tokens: u64,
    pub enabled_tool_count: usize,
}

/// Actionable recommendation emitted strictly when total enabled MCP tokens exceed 4,000.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LazyLoadRecommendation {
    pub threshold_tokens: u64,
    pub excess_tokens: u64,
    pub top_servers: Vec<ServerTokenContribution>,
    pub top_tools: Vec<ToolTokenContribution>,
}

/// Aggregate MCP context token budget report for a resolved Bot capability set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpTokenBudgetReport {
    pub total_estimated_tokens: u64,
    pub enabled_tool_count: usize,
    pub per_server_tokens: BTreeMap<String, u64>,
    pub exceeds_lazy_threshold: bool,
    pub lazy_load_recommendation: Option<LazyLoadRecommendation>,
}

/// Computes the deterministic MCP context token budget over ONLY effectively enabled tools.
///
/// Defense-in-depth: verifies BOTH the tool target AND its parent `McpServer` target are
/// effectively enabled in `resolved`, even if `resolved` was constructed manually.
#[must_use]
pub fn estimate_mcp_token_budget(
    resolved: &BTreeMap<CapabilityTarget, ResolvedCapability>,
    schemas: &[CachedMcpToolSchema],
) -> McpTokenBudgetReport {
    let mut unique_tools: BTreeMap<(String, String), u64> = BTreeMap::new();
    for schema in schemas {
        let server_key = CapabilityTarget::McpServer {
            server_name: schema.server_name.clone(),
        };
        let parent_enabled = resolved
            .get(&server_key)
            .is_some_and(|cap| cap.effective_enabled);
        if !parent_enabled {
            continue;
        }
        let key = CapabilityTarget::McpTool {
            server_name: schema.server_name.clone(),
            tool_name: schema.tool_name.clone(),
        };
        let is_enabled = resolved
            .get(&key)
            .is_some_and(|cap| cap.effective_enabled);
        if !is_enabled {
            continue;
        }
        let tokens = estimate_tool_tokens(schema);
        unique_tools.insert((schema.server_name.clone(), schema.tool_name.clone()), tokens);
    }

    let mut total_estimated_tokens: u64 = 0;
    let mut per_server_tokens: BTreeMap<String, u64> = BTreeMap::new();
    let mut per_server_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut tool_contributions: Vec<ToolTokenContribution> = Vec::with_capacity(unique_tools.len());

    for ((server_name, tool_name), tokens) in &unique_tools {
        total_estimated_tokens = total_estimated_tokens.saturating_add(*tokens);
        let server_total = per_server_tokens.entry(server_name.clone()).or_insert(0);
        *server_total = server_total.saturating_add(*tokens);
        let server_count = per_server_counts.entry(server_name.clone()).or_insert(0);
        *server_count = server_count.saturating_add(1);
        tool_contributions.push(ToolTokenContribution {
            server_name: server_name.clone(),
            tool_name: tool_name.clone(),
            estimated_tokens: *tokens,
        });
    }

    let enabled_tool_count = unique_tools.len();
    let exceeds_lazy_threshold = total_estimated_tokens > MCP_LAZY_LOAD_THRESHOLD_TOKENS;

    let lazy_load_recommendation = if exceeds_lazy_threshold {
        let mut top_servers: Vec<ServerTokenContribution> = per_server_tokens
            .iter()
            .map(|(server_name, &estimated_tokens)| ServerTokenContribution {
                server_name: server_name.clone(),
                estimated_tokens,
                enabled_tool_count: per_server_counts.get(server_name).copied().unwrap_or(0),
            })
            .collect();
        top_servers.sort_by(|a, b| {
            b.estimated_tokens
                .cmp(&a.estimated_tokens)
                .then_with(|| a.server_name.cmp(&b.server_name))
        });

        tool_contributions.sort_by(|a, b| {
            b.estimated_tokens
                .cmp(&a.estimated_tokens)
                .then_with(|| a.server_name.cmp(&b.server_name))
                .then_with(|| a.tool_name.cmp(&b.tool_name))
        });

        Some(LazyLoadRecommendation {
            threshold_tokens: MCP_LAZY_LOAD_THRESHOLD_TOKENS,
            excess_tokens: total_estimated_tokens.saturating_sub(MCP_LAZY_LOAD_THRESHOLD_TOKENS),
            top_servers,
            top_tools: tool_contributions,
        })
    } else {
        None
    };

    McpTokenBudgetReport {
        total_estimated_tokens,
        enabled_tool_count,
        per_server_tokens,
        exceeds_lazy_threshold,
        lazy_load_recommendation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_mcp_server_disabled_overrides_child_force_enable() {
        let server = CapabilityTarget::McpServer {
            server_name: "github".to_owned(),
        };
        let tool = CapabilityTarget::McpTool {
            server_name: "github".to_owned(),
            tool_name: "list_prs".to_owned(),
        };
        let globals = vec![
            GlobalCapabilityEntry {
                target: server.clone(),
                enabled: false,
                available: true,
            },
            GlobalCapabilityEntry {
                target: tool.clone(),
                enabled: true,
                available: true,
            },
        ];
        let mut overrides = BTreeMap::new();
        overrides.insert(tool.clone(), CapabilityOverride::ForceEnable);

        let resolved = CapabilityResolver::resolve(&globals, &overrides);
        let child = resolved.get(&tool);
        assert_eq!(
            child,
            Some(&ResolvedCapability {
                target: tool,
                effective_enabled: false,
                origin: ResolutionOrigin::ParentMcpServerDisabled,
            })
        );
    }

    #[test]
    fn threshold_triggers_strictly_above_4000_tokens() {
        let server = CapabilityTarget::McpServer {
            server_name: "s".to_owned(),
        };
        let tool = CapabilityTarget::McpTool {
            server_name: "s".to_owned(),
            tool_name: "big".to_owned(),
        };
        let globals = vec![
            GlobalCapabilityEntry {
                target: server,
                enabled: true,
                available: true,
            },
            GlobalCapabilityEntry {
                target: tool,
                enabled: true,
                available: true,
            },
        ];
        let resolved = CapabilityResolver::resolve(&globals, &BTreeMap::new());

        // Exact 4_000 tokens: base(24) + payload(3976) = 4000 => payload_bytes = 3976 * 4 = 15904
        let at_4000 = CachedMcpToolSchema {
            server_name: "s".to_owned(),
            tool_name: "big".to_owned(),
            description_bytes: 0,
            schema_json_bytes: 3_976 * 4,
            parameter_count: 0,
            max_nesting_depth: 0,
        };
        assert_eq!(estimate_tool_tokens(&at_4000), 4_000);
        let report_4000 = estimate_mcp_token_budget(&resolved, &[at_4000]);
        assert!(!report_4000.exceeds_lazy_threshold);
        assert!(report_4000.lazy_load_recommendation.is_none());

        // 4_001 tokens: payload_bytes = 15905 => div_ceil(4) = 3977 => 24 + 3977 = 4001
        let at_4001 = CachedMcpToolSchema {
            server_name: "s".to_owned(),
            tool_name: "big".to_owned(),
            description_bytes: 1,
            schema_json_bytes: 3_976 * 4,
            parameter_count: 0,
            max_nesting_depth: 0,
        };
        assert_eq!(estimate_tool_tokens(&at_4001), 4_001);
        let report_4001 = estimate_mcp_token_budget(&resolved, &[at_4001]);
        assert!(report_4001.exceeds_lazy_threshold);
        assert!(report_4001.lazy_load_recommendation.is_some());
    }
}
