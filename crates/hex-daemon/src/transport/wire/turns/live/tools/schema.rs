//! JSON schemas for the trusted DirectLlm ADE coding primitives.
//!
//! Uses strictly the fail-closed `hex-agent` JSON Schema subset (`type`, `properties`,
//! `required`, `additionalProperties`, `items`, `enum`, `description`); numeric and length
//! bounds are enforced fail-closed in each tool's Rust parser.

use super::{
    browser_tools::{
        TOOL_BROWSER_DIAGNOSTICS, TOOL_BROWSER_INTERACT, TOOL_BROWSER_NAVIGATE, TOOL_BROWSER_OPEN,
        TOOL_BROWSER_SNAPSHOT,
    },
    plan_tools::TOOL_PLAN_UPDATE_STEP,
    proc_tools::{TOOL_PROC_LIST_PORTS, TOOL_PROC_READ_LOG, TOOL_PROC_START, TOOL_PROC_STOP},
};
use hex_agent::ToolDefinition;
use serde_json::{Value, json};

pub const TOOL_READ_FILE: &str = "read_file";
pub const TOOL_LIST_DIR: &str = "list_dir";
pub const TOOL_FIND_FILES: &str = "find_files";
pub const TOOL_GREP_FILES: &str = "grep_files";
pub const TOOL_APPLY_PATCH: &str = "apply_patch";
pub const TOOL_RUN_SHELL: &str = "run_shell";

pub fn is_coding_tool(name: &str) -> bool {
    matches!(
        name,
        TOOL_READ_FILE
            | TOOL_LIST_DIR
            | TOOL_FIND_FILES
            | TOOL_GREP_FILES
            | TOOL_APPLY_PATCH
            | TOOL_RUN_SHELL
            | TOOL_PROC_START
            | TOOL_PROC_READ_LOG
            | TOOL_PROC_LIST_PORTS
            | TOOL_PROC_STOP
            | TOOL_BROWSER_OPEN
            | TOOL_BROWSER_NAVIGATE
            | TOOL_BROWSER_SNAPSHOT
            | TOOL_BROWSER_DIAGNOSTICS
            | TOOL_BROWSER_INTERACT
            | TOOL_PLAN_UPDATE_STEP
    )
}

fn hunk_schema() -> Value {
    json!({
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
    })
}

/// Returns the trusted ADE coding primitive tool definitions for workspace-bound DirectLlm turns.
pub fn coding_tools() -> Vec<ToolDefinition> {
    let hunk = hunk_schema();
    let batch_item = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["rel_path"],
        "properties": {
            "op": { "type": "string", "enum": ["create", "modify", "delete"] },
            "rel_path": { "type": "string" },
            "content": { "type": "string" },
            "hunks": { "type": "array", "items": hunk.clone() }
        }
    });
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
            name: TOOL_LIST_DIR.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "rel_dir": { "type": "string" },
                    "max_depth": { "type": "integer" },
                    "max_entries": { "type": "integer" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_FIND_FILES.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["glob"],
                "properties": {
                    "glob": { "type": "string" },
                    "rel_dir": { "type": "string" },
                    "max_results": { "type": "integer" }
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
                "properties": {
                    "op": { "type": "string", "enum": ["create", "modify", "delete"] },
                    "rel_path": { "type": "string" },
                    "content": { "type": "string" },
                    "hunks": { "type": "array", "items": hunk },
                    "files": { "type": "array", "items": batch_item }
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
        ToolDefinition {
            name: TOOL_PROC_START.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["command"],
                "properties": {
                    "command": { "type": "string" },
                    "ready_pattern": { "type": "string" },
                    "port_hint": { "type": "integer" },
                    "cwd_rel": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_PROC_READ_LOG.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["proc_id"],
                "properties": {
                    "proc_id": { "type": "string" },
                    "cursor": { "type": "integer" },
                    "max_bytes": { "type": "integer" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_PROC_LIST_PORTS.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        ToolDefinition {
            name: TOOL_PROC_STOP.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["proc_id"],
                "properties": {
                    "proc_id": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_BROWSER_OPEN.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["url"],
                "properties": {
                    "url": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_BROWSER_NAVIGATE.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["goto", "reload", "back", "forward"] },
                    "url": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_BROWSER_SNAPSHOT.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        ToolDefinition {
            name: TOOL_BROWSER_DIAGNOSTICS.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        ToolDefinition {
            name: TOOL_BROWSER_INTERACT.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["click", "type", "scroll", "annotate_draft"] },
                    "element_ref": { "type": "string" },
                    "text": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_PLAN_UPDATE_STEP.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["plan_id", "step_id", "completed"],
                "properties": {
                    "plan_id": { "type": "string" },
                    "step_id": { "type": "string" },
                    "completed": { "type": "boolean" },
                    "evidence_summary": { "type": "string" },
                    "expected_version": { "type": "integer" },
                    "expected_plan_digest": { "type": "string" }
                }
            }),
        },
    ]
}
