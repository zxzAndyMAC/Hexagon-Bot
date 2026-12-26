//! User-defined `PreToolUse` / `PostToolUse` hook evaluator seam (P1-4).
//!
//! Stage 1 defines the zero-cost `HookEvaluator` trait and global registration entry point
//! so Stage 2 (`P1B-BACKEND-HOOKS-COLLAB`) can install the sandboxed runner without touching
//! `lib.rs` or `mcp/ade_server.rs`.

use crate::{Result, store::Store};
use hex_core::SessionPermissionMode;
use hex_protocol::{SessionId, WorkspaceScopeId};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, RwLock},
};

/// Context supplied to [`HookEvaluator`] before or after a tool execution.
#[derive(Clone, Debug)]
pub struct HookEvalRequest {
    pub session_id: SessionId,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub workspace_path: Option<PathBuf>,
    pub permission_mode: SessionPermissionMode,
    pub tool_name: String,
    pub target_path: Option<String>,
    pub input_json: String,
}

/// Monotone-tightening verdict returned by a `PreToolUse` hook evaluation.
///
/// Security invariant: `Allow` NEVER bypasses `Authorized<HumanPrincipal>`, `ReadOnlyPlan`,
/// `PrivacyShield`, or `Guardian`. Any `RewriteInput` MUST be re-validated by JSON Schema,
/// `PrivacyShield`, and `ApprovalBroker`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookPreToolVerdict {
    Allow,
    Ask { reason: String },
    Deny { reason: String },
    RewriteInput { updated_input_json: String },
}

/// Non-authoritative observation returned by a `PostToolUse` hook evaluation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookPostToolOutcome {
    pub feedback: Option<String>,
    pub warning: Option<String>,
}

/// Trait seam decoupling `mcp/ade_server.rs` and `turns/live/tools` from the Stage 2 hook runner.
pub trait HookEvaluator: Send + Sync {
    /// Zero-allocation fast-path check (`AtomicBool::load(Relaxed)` in Stage 2).
    fn has_hooks(&self) -> bool;

    /// Evaluates matching `PreToolUse` hooks in deterministic order.
    fn evaluate_pre_tool(&self, store: &Store, req: &HookEvalRequest) -> Result<HookPreToolVerdict>;

    /// Evaluates matching `PostToolUse` hooks after tool execution finishes.
    fn evaluate_post_tool(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        output_preview: &str,
        is_error: bool,
    ) -> Result<HookPostToolOutcome>;
}

struct NoopHookEvaluator;

impl HookEvaluator for NoopHookEvaluator {
    fn has_hooks(&self) -> bool {
        false
    }

    fn evaluate_pre_tool(
        &self,
        _store: &Store,
        _req: &HookEvalRequest,
    ) -> Result<HookPreToolVerdict> {
        Ok(HookPreToolVerdict::Allow)
    }

    fn evaluate_post_tool(
        &self,
        _store: &Store,
        _req: &HookEvalRequest,
        _output_preview: &str,
        _is_error: bool,
    ) -> Result<HookPostToolOutcome> {
        Ok(HookPostToolOutcome::default())
    }
}

fn registry() -> &'static RwLock<Arc<dyn HookEvaluator>> {
    static REGISTRY: OnceLock<RwLock<Arc<dyn HookEvaluator>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(Arc::new(NoopHookEvaluator)))
}

/// Returns the currently registered global [`HookEvaluator`] (defaults to zero-cost no-op in Stage 1).
#[must_use]
pub fn global_evaluator() -> Arc<dyn HookEvaluator> {
    match registry().read() {
        Ok(guard) => Arc::clone(&guard),
        Err(poisoned) => Arc::clone(&poisoned.into_inner()),
    }
}

/// Installs the production [`HookEvaluator`] implementation (used by Stage 2 `P1B-BACKEND-HOOKS-COLLAB`).
pub fn register_global_evaluator(evaluator: Arc<dyn HookEvaluator>) {
    match registry().write() {
        Ok(mut guard) => *guard = evaluator,
        Err(poisoned) => *poisoned.into_inner() = evaluator,
    }
}

/// Fast-path `PreToolUse` evaluation seam invoked by `mcp/ade_server.rs`.
/// Returns `Ok((args, None))` with zero allocations when no hooks are installed.
/// When a hook returns `RewriteInput`, parses and returns the rewritten JSON object for
/// caller re-validation (`is_object() && scope_ok`) before tool dispatch.
pub fn run_ade_pre_tool(
    store: &Store,
    session_id: &SessionId,
    workspace_scope_id: &WorkspaceScopeId,
    workspace_path: &Path,
    permission_mode: SessionPermissionMode,
    tool_name: &str,
    args: Value,
) -> std::result::Result<(Value, Option<HookEvalRequest>), String> {
    let eval = global_evaluator();
    if !eval.has_hooks() {
        return Ok((args, None));
    }
    let req = HookEvalRequest {
        session_id: session_id.clone(),
        workspace_scope_id: Some(workspace_scope_id.clone()),
        workspace_path: Some(workspace_path.to_path_buf()),
        permission_mode,
        tool_name: tool_name.to_owned(),
        target_path: args
            .get("path")
            .or_else(|| args.get("rel_path"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        input_json: args.to_string(),
    };
    match eval.evaluate_pre_tool(store, &req) {
        Ok(HookPreToolVerdict::Allow) => Ok((args, Some(req))),
        Ok(HookPreToolVerdict::Deny { reason }) => Err(reason),
        Ok(HookPreToolVerdict::Ask { reason }) => {
            Err(format!("Approval required by user hook: {reason}"))
        }
        Ok(HookPreToolVerdict::RewriteInput { updated_input_json }) => {
            let rewritten: Value = serde_json::from_str(&updated_input_json)
                .map_err(|_| "User hook returned invalid JSON for updatedInput".to_owned())?;
            if !rewritten.is_object() {
                return Err("User hook updatedInput must be a JSON object".into());
            }
            let mut next_req = req;
            next_req.input_json = updated_input_json;
            Ok((rewritten, Some(next_req)))
        }
        Err(_) => Err("User hook evaluation failed closed".into()),
    }
}

/// Fast-path `PostToolUse` evaluation seam invoked by `mcp/ade_server.rs`.
/// Attaches any redacted hook feedback directly onto successful tool outputs.
pub fn run_ade_post_tool(
    store: &Store,
    req: Option<&HookEvalRequest>,
    out: &mut std::result::Result<String, (i32, String)>,
) {
    let Some(req) = req else {
        return;
    };
    let (preview, is_error) = match out {
        Ok(text) => (text.as_str(), false),
        Err((_, msg)) => (msg.as_str(), true),
    };
    if let Ok(outcome) = global_evaluator().evaluate_post_tool(store, req, preview, is_error)
        && let Some(feedback) = outcome.feedback
        && !feedback.trim().is_empty()
        && let Ok(text) = out
    {
        text.push_str("\n[hook-feedback] ");
        text.push_str(feedback.trim());
    }
}
