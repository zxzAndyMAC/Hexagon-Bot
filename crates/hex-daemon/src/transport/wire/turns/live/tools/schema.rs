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
pub const TOOL_HEX_SESSION_ROTATE: &str = "hex_session_rotate";
pub const TOOL_HEX_SESSION_POLICY_SET: &str = "hex_session_policy_set";

use crate::transport::wire::ask_wizard::TOOL_ASK_QUESTION;
pub const LIST_BUBBLES: &str = "list_question_bubbles";
pub const ANSWER_BUBBLE: &str = "answer_question_bubble";

fn context_refs() -> Value {
    json!({"type":"array","items":{"type":"object","required":["rel_path"],"additionalProperties":false,
        "properties":{"rel_path":{"type":"string"},"line_start":{"type":"integer"},"line_end":{"type":"integer"},"label":{"type":"string"}}}})
}

pub fn question_schema() -> Value {
    json!({
        "type":"object","additionalProperties":false,"required":["questions"],
        "description":"Ask 1–4 questions with 2–4 options each. Combine 2–4 independent questions in one ask_question call. Use wizard_id only to resume. Only clarify or request decisions. Never simulate controls or counters. Output ```html for widgets.",
        "properties":{
            "wizard_id":{"type":"string"},"timeout_ms":{"type":"integer"},
            "child_task_id":{"type":"string"},
            "kind":{"type":"string","enum":["factual_clarification","product_or_risk_decision"]},
            "questions":{"type":"array","items":{
                "type":"object","additionalProperties":false,
                "required":["question_id","header","prompt","options"],
                "properties":{
                    "question_id":{"type":"string"},"header":{"type":"string"},"prompt":{"type":"string"},
                    "multi_select":{"type":"boolean"},"allow_custom_text":{"type":"boolean"},"context_refs":context_refs(),
                    "options":{"type":"array","items":{
                        "type":"object","additionalProperties":false,"required":["option_id","label"],
                        "properties":{"option_id":{"type":"string"},"label":{"type":"string"},"description":{"type":"string"},"recommended":{"type":"boolean"}}
                    }}
                }
            }}
        }
    })
}

pub(in crate::transport::wire) fn valid_question(input: &Value) -> bool {
    matches_schema(&question_schema(), input)
}

#[test]
fn inv_v415_sec10_03_question_is_for_decisions_not_controls() {
    for bound in [false, true] {
        let tools = collaboration_tools(bound);
        assert!(tools.iter().any(|tool| tool.name == TOOL_ASK_QUESTION
            && tool.schema["description"].as_str().is_some_and(|s| {
                s.contains("Never simulate controls or counters") && s.contains("```html")
            })));
    }
}

pub fn is_session_control_tool(name: &str) -> bool {
    GROUP_TOOLS.contains(&name)
        || matches!(
            name,
            TOOL_HEX_SESSION_ROTATE
                | TOOL_HEX_SESSION_POLICY_SET
                | TOOL_ASK_QUESTION
                | ANSWER_BUBBLE
                | LIST_BUBBLES
        )
}

pub fn collaboration_tools(bound: bool) -> Vec<ToolDefinition> {
    let mut schema = question_schema();
    if !bound {
        // Compact provider hint. The host validates the full nested schema before Pre.
        schema["description"] = json!(
            "Ask 1–4 questions. Bundle 2–4 independent questions in one call. wizard_id resumes. Only clarify or request decisions. Never simulate controls or counters. Output ```html for widgets."
        );
        schema["properties"]["questions"]["items"] = json!({
            "type":"object","required":["question_id","header","prompt","options"],
            "description":"2-4 options [{option_id,label,description?,recommended?:bool}]. Optional multi_select:bool, allow_custom_text:bool, context_refs:[{rel_path,line_start?,line_end?,label?}]."
        });
    }
    let mut tools = vec![ToolDefinition {
        name: TOOL_ASK_QUESTION.into(),
        schema,
    }];
    if bound {
        tools.extend([
        ToolDefinition {
            name: LIST_BUBBLES.into(),
            schema: json!({"type":"object","description":"List pending child questions for this parent workspace.","properties":{},"additionalProperties":false}),
        },
        ToolDefinition {
            name: ANSWER_BUBBLE.into(),
            schema: json!({
                "type":"object","additionalProperties":false,
                "description":"Answer a factual child question from this parent workspace with file evidence.",
                "required":["bubble_id","bubble_epoch","answer_text","evidence_refs"],
                "properties":{"bubble_id":{"type":"string"},"bubble_epoch":{"type":"integer"},
                    "answer_text":{"type":"string"},"evidence_refs":context_refs()}
            }),
        },
        ]);
    }
    tools
}

/// Tools shared by bound and unbound DirectLlm sessions.
pub fn session_control_tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: TOOL_HEX_SESSION_ROTATE.into(),
            schema: json!({
                "description": "Suggest a rotation for confirmation. Never supply carry_over_prompt. For clean_slate omit focus_hint and all prior context.",
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "scope": { "type": "string", "enum": ["single_bot", "whole_room"] },
                    "inherit_mode": { "type": "string", "enum": ["handoff_capsule", "memory_only", "clean_slate"] },
                    "focus_hint": { "type": "string" },
                    "carry_over_prompt": { "type": "string" },
                    "reason": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: TOOL_HEX_SESSION_POLICY_SET.into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "target_scope": { "type": "string", "enum": ["current_room", "global"] },
                    "compaction_limit": { "type": "integer" },
                    "threshold_pct": { "type": "integer" },
                    "turn_limit": { "type": "integer" },
                    "milestone_remind": { "type": "boolean" },
                    "action": { "type": "string", "enum": ["remind", "auto_rotate", "manual_only"] },
                    "default_inherit_mode": { "type": "string", "enum": ["handoff_capsule", "memory_only", "clean_slate"] }
                }
            }),
        },
    ]
}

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

// Hook replacements bypass hex-agent's private parser. Reject unsupported schema constraints.
pub(in crate::transport::wire) fn matches_schema(schema: &Value, value: &Value) -> bool {
    let Some(fields) = schema.as_object() else {
        return false;
    };
    fields.iter().all(|(keyword, rule)| match keyword.as_str() {
        "title" | "description" => rule.is_string(),
        "enum" => rule.as_array().is_some_and(|a| a.contains(value)),
        "const" => rule == value,
        "type" => match rule.as_str() {
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("string") => value.is_string(),
            Some("null") => value.is_null(),
            _ => false,
        },
        "required" => rule.as_array().is_some_and(|names| {
            names
                .iter()
                .all(|k| k.as_str().is_some_and(|s| value.get(s).is_some()))
        }),
        "properties" => rule.as_object().is_some_and(|p| {
            p.iter()
                .all(|(k, s)| value.get(k).is_none_or(|v| matches_schema(s, v)))
        }),
        "additionalProperties" => {
            rule == true
                || (rule == false
                    && value.as_object().is_some_and(|args| {
                        args.keys().all(|k| schema["properties"].get(k).is_some())
                    }))
        }
        "items" => value
            .as_array()
            .is_some_and(|a| a.iter().all(|v| matches_schema(rule, v))),
        _ => false,
    })
}

pub(in crate::transport::wire) const GROUP_TOOLS: [&str; 5] = [
    "group_list_members",
    "group_list_tasks",
    "group_create_task",
    "group_delegate_bot",
    "group_update_task",
];

pub(in crate::transport::wire) fn group_tools() -> Vec<ToolDefinition> {
    let s = json!({"type":"string"});
    let field = |description: &str| json!({"type":"string","description":description});
    let title = field("Single line, at most 200 UTF-8 bytes");
    let done = field("Acceptance criteria, at most 1024 UTF-8 bytes");
    let owner = field("Non-lead group member UUID from group_list_members, never a display name");
    let instruction = field(
        "Nonempty for delegation, at most 4096 UTF-8 bytes. Include read-only references here",
    );
    let paths = json!({"type":"array","items":s,"description":"Up to 16 unique primary workspace relative paths, each <=256 UTF-8 bytes. No absolute paths, alias://, dot segments or trailing slash. Omit unused optional keys instead of null."});
    let rev = json!({"type":"integer"});
    let priority = json!({"type":"string","enum":["low","medium","high"]});
    let spec = [
        (
            "Read active members and their permissions",
            json!({}),
            json!([]),
        ),
        (
            "Read the latest 32 tasks for this session",
            json!({}),
            json!([]),
        ),
        (
            "Lead only. Create and delegate to owner by default. Include an instruction. With delegate=true the task automatically becomes in_progress and wakes the specialist at turn end. Never duplicate a waiting task. Use group_delegate_bot for existing work. End the turn at four assignments or batch_full.",
            json!({
                "title":title,"done_means":done,"priority":priority,"owner_bot_id":owner,"delegate":{"type":"boolean","description":"true requires owner_bot_id and instruction"},"instruction":instruction,"linked_rel_paths":paths
            }),
            json!(["title"]),
        ),
        (
            "Lead only. Assign or retry an existing waiting task by task_id, once per batch. Queued tasks start automatically at turn end. End the turn at four.",
            json!({
                "task_id":s,"target_bot_id":owner,"instruction":instruction,"rev":rev
            }),
            json!(["task_id", "target_bot_id", "instruction"]),
        ),
        (
            crate::transport::wire::group_tasks::coordinator_prompt::CLOSE_GUIDANCE,
            json!({
                "task_id":s,"rev":rev,"comment":field("At most 2048 UTF-8 bytes"),"title":title,"done_means":done,"priority":priority,
                "owner_bot_id":owner,"linked_rel_paths":paths,"status":{"type":"string","enum":["planned","in_progress","waiting","needs_you","done","cancelled"]}
            }),
            json!(["task_id", "rev"]),
        ),
    ];
    GROUP_TOOLS.into_iter().zip(spec).map(|(name,(description,properties,required))|ToolDefinition{
        name:name.into(),schema:json!({"type":"object","description":description,"properties":properties,"required":required,"additionalProperties":false})
    }).collect()
}
