//! JSON schemas for the 4 trusted DirectLlm coding primitives.
//!
//! Uses strictly the fail-closed `hex-agent` JSON Schema subset (`type`, `properties`,
//! `required`, `additionalProperties`, `items`, `description`); numeric and length bounds
//! are enforced fail-closed in each tool's Rust parser.

use hex_agent::ToolDefinition;
use serde_json::json;

pub const TOOL_READ_FILE: &str = "read_file";
pub const TOOL_GREP_FILES: &str = "grep_files";
pub const TOOL_APPLY_PATCH: &str = "apply_patch";
pub const TOOL_RUN_SHELL: &str = "run_shell";

pub fn is_coding_tool(name: &str) -> bool {
    matches!(
        name,
        TOOL_READ_FILE | TOOL_GREP_FILES | TOOL_APPLY_PATCH | TOOL_RUN_SHELL
    )
}

/// Returns the 4 coding primitive tool definitions for workspace-bound regular DirectLlm turns.
pub fn coding_tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: TOOL_READ_FILE.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["rel_path"],
                "properties": {
                    "rel_path": { "type": "string" },
                    "start_line": { "type": "integer" },
                    "line_count": { "type": "integer" },
                    "with_hashline": { "type": "boolean" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_GREP_FILES.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "rel_dir": { "type": "string" },
                    "glob": { "type": "string" },
                    "max_results": { "type": "integer" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_APPLY_PATCH.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["rel_path", "hunks"],
                "properties": {
                    "rel_path": { "type": "string" },
                    "hunks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["old_lines", "new_lines"],
                            "properties": {
                                "old_start_hint": { "type": "integer" },
                                "old_lines": { "type": "array", "items": { "type": "string" } },
                                "new_lines": { "type": "array", "items": { "type": "string" } },
                                "anchor_hashes": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["line_index", "hash"],
                                        "properties": {
                                            "line_index": { "type": "integer" },
                                            "hash": { "type": "string" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_RUN_SHELL.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["command"],
                "properties": {
                    "command": { "type": "string" },
                    "timeout_ms": { "type": "integer" }
                }
            }),
        },
    ]
}
