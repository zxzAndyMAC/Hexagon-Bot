//! User-defined `PreToolUse` / `PostToolUse` hook evaluator seam (P1-4).

pub(crate) mod registry;
mod runner;
use crate::{Error, Result, store::Store};
use hex_agent::live::TurnCancel;
use hex_core::SessionPermissionMode;
use hex_core::user_hooks::{HookDecision, HookEvent, merge_pre_tool_verdict};
use hex_protocol::{SessionId, WorkspaceScopeId};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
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
    fn evaluate_pre_tool(&self, store: &Store, req: &HookEvalRequest)
    -> Result<HookPreToolVerdict>;

    /// Evaluates matching `PostToolUse` hooks after tool execution finishes.
    fn evaluate_post_tool(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        output_preview: &str,
        is_error: bool,
    ) -> Result<HookPostToolOutcome>;
    fn pre(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        _cancel: &TurnCancel,
    ) -> Result<HookPreToolVerdict> {
        self.evaluate_pre_tool(store, req)
    }
    fn post(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        output: &str,
        error: bool,
        _cancel: &TurnCancel,
    ) -> Result<HookPostToolOutcome> {
        self.evaluate_post_tool(store, req, output, error)
    }
}

static HAS_HOOKS: AtomicBool = AtomicBool::new(false);
static CUSTOM: OnceLock<RwLock<Arc<dyn HookEvaluator>>> = OnceLock::new();
struct Evaluator;

#[inline]
pub(crate) fn enabled() -> bool {
    HAS_HOOKS.load(Ordering::Relaxed)
}

#[must_use]
pub fn global_evaluator() -> Arc<dyn HookEvaluator> {
    static DEFAULT: OnceLock<Arc<dyn HookEvaluator>> = OnceLock::new();
    if let Some(lock) = CUSTOM.get() {
        return Arc::clone(&lock.read().unwrap_or_else(|e| e.into_inner()));
    }
    Arc::clone(DEFAULT.get_or_init(|| Arc::new(Evaluator)))
}

pub fn register_global_evaluator(evaluator: Arc<dyn HookEvaluator>) {
    let lock = CUSTOM.get_or_init(|| RwLock::new(evaluator.clone()));
    *lock.write().unwrap_or_else(|e| e.into_inner()) = evaluator;
    HAS_HOOKS.store(true, Ordering::Relaxed);
}

impl HookEvalRequest {
    pub(crate) fn tool_args<'a>(&self, input: &'a Value) -> &'a Value {
        if self.tool_name == crate::mcp::exposure::MCP_INVOKE_NAME {
            &input["arguments"]
        } else {
            input
        }
    }

    pub(crate) fn set_input(&mut self, args: &Value) {
        let tool_args = self.tool_args(args);
        self.target_path = ["rel_path", "path", "rel_dir", "cwd_rel"]
            .iter()
            .find_map(|key| tool_args.get(*key)?.as_str())
            .filter(|p| *p != ".")
            .map(str::to_owned);
        self.input_json = args.to_string();
    }
}

fn evaluate(
    store: &Store,
    req: &HookEvalRequest,
    post: Option<(&str, bool)>,
    cancel: &TurnCancel,
) -> Result<runner::Reply> {
    use HookDecision::*;
    let mut result = runner::Reply {
        decision: Allow,
        updated: None,
        feedback: String::new(),
        warning: false,
    };
    let indexes = registry::indexes(store, req)?;
    if indexes.is_empty() {
        return Ok(result);
    }
    if std::env::var_os("HEX_HOOK_DEPTH").is_some_and(|d| d != "0") {
        return Err(Error::Denied);
    }
    let event = if post.is_some() {
        HookEvent::PostToolUse
    } else {
        HookEvent::PreToolUse
    };
    let cwd = req.workspace_path.as_deref().unwrap_or(Path::new("/"));
    let args: Value = serde_json::from_str(&req.input_json).map_err(|_| Error::Invalid)?;
    let mut paths = vec![req.target_path.as_deref()];
    let endpoints = if req.tool_name.starts_with("native_") && args.get("files").is_some() {
        &args["files"]
    } else {
        &args
    };
    registry::paths(endpoints, &mut paths);
    let red = hex_core::SecretRedactor::new();
    red.inspect_workspace_source(&req.input_json)
        .map_err(|_| Error::Denied)?;
    let payload = serde_json::json!({
        "tool_name":req.tool_name,"tool_input":args,
        "session_id":req.session_id,
        "hook_event_name":if post.is_some(){"PostToolUse"}else{"PreToolUse"},
        "tool_response":post.map(|(text,_)|hex_core::user_hooks::hook_feedback(text,&red)),
        "is_error":post.is_some_and(|(_,error)|error)
    })
    .to_string();
    let mut seen = std::collections::HashSet::new();
    for index in &indexes {
        for path in &paths {
            let matches = index
                .matching(event, &req.tool_name, *path, 0)
                .map_err(|_| Error::Denied)?;
            for spec in matches {
                if !seen.insert(&spec.hook_id) {
                    continue;
                }
                if spec.run_async {
                    let (spec, cwd, input, cancel) = (
                        spec.clone(),
                        cwd.to_owned(),
                        payload.clone(),
                        cancel.clone(),
                    );
                    std::thread::Builder::new()
                        .name("post-tool".into())
                        .spawn(move || {
                            let _ = runner::invoke(&spec, &cwd, input.as_bytes(), &cancel);
                        })?;
                    continue;
                }
                let reply = runner::invoke(spec, cwd, payload.as_bytes(), cancel)?;
                result.warning |= reply.warning;
                if reply.decision > result.decision
                    || (reply.decision == result.decision && !reply.feedback.is_empty())
                {
                    result.feedback = reply.feedback;
                }
                result.decision = merge_pre_tool_verdict(result.decision, reply.decision);
                if result.decision == Deny {
                    return Ok(result);
                }
                if let Some(next) = reply.updated {
                    if result.updated.as_ref().is_some_and(|v| v != &next) {
                        return Err(Error::Denied);
                    }
                    result.updated = Some(next);
                }
            }
        }
    }
    Ok(result)
}

impl HookEvaluator for Evaluator {
    fn has_hooks(&self) -> bool {
        enabled()
    }
    fn evaluate_pre_tool(
        &self,
        store: &Store,
        req: &HookEvalRequest,
    ) -> Result<HookPreToolVerdict> {
        if !enabled() {
            return Ok(HookPreToolVerdict::Allow);
        }
        self.pre(store, req, &TurnCancel::default())
    }
    fn evaluate_post_tool(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        output: &str,
        error: bool,
    ) -> Result<HookPostToolOutcome> {
        if !enabled() {
            return Ok(HookPostToolOutcome::default());
        }
        self.post(store, req, output, error, &TurnCancel::default())
    }
    fn pre(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        cancel: &TurnCancel,
    ) -> Result<HookPreToolVerdict> {
        use HookPreToolVerdict::*;
        let result = evaluate(store, req, None, cancel)?;
        let reason = result.feedback;
        Ok(match (result.decision, result.updated) {
            (HookDecision::Deny, _) => Deny { reason },
            (_, Some(input)) => RewriteInput {
                updated_input_json: input.to_string(),
            },
            (HookDecision::Ask, None) => Ask { reason },
            _ => Allow,
        })
    }
    fn post(
        &self,
        store: &Store,
        req: &HookEvalRequest,
        output: &str,
        error: bool,
        cancel: &TurnCancel,
    ) -> Result<HookPostToolOutcome> {
        let result = evaluate(store, req, Some((output, error)), cancel)?;
        if result.decision == HookDecision::Deny {
            return Err(Error::Protocol(Box::new(hex_protocol::ProtocolError::new(
                hex_protocol::ErrorCode::Unauthorized,
                result.feedback,
            ))));
        }
        Ok(HookPostToolOutcome {
            feedback: (!result.feedback.is_empty()).then_some(result.feedback),
            warning: result.warning.then(|| "PostToolUse warning".into()),
        })
    }
}

pub fn run_ade_pre_tool(
    store: &Store,
    session_id: &SessionId,
    workspace_scope_id: &WorkspaceScopeId,
    workspace_path: &Path,
    permission_mode: SessionPermissionMode,
    tool_name: &str,
    args: Value,
) -> std::result::Result<(Value, Option<HookEvalRequest>), String> {
    if !enabled() {
        return Ok((args, None));
    }
    let mut req = HookEvalRequest {
        session_id: session_id.clone(),
        workspace_scope_id: Some(workspace_scope_id.clone()),
        workspace_path: Some(workspace_path.to_owned()),
        permission_mode,
        tool_name: tool_name.to_owned(),
        target_path: None,
        input_json: String::new(),
    };
    req.set_input(&args);
    match global_evaluator().evaluate_pre_tool(store, &req) {
        Ok(HookPreToolVerdict::Allow) => Ok((args, Some(req))),
        Ok(HookPreToolVerdict::Deny { reason }) => Err(reason),
        // The ADE server has no broker capable of consuming an approval for replacement bytes.
        Ok(_) => Err("User hook requires a new approval".into()),
        Err(_) => Err("User hook evaluation failed closed".into()),
    }
}

pub(crate) fn post_error(error: Error) -> String {
    if let Error::Protocol(error) = error
        && !error.message.is_empty()
    {
        return error.message;
    }
    "PostToolUse blocked the result".into()
}

pub fn run_ade_post_tool(
    store: &Store,
    req: Option<&HookEvalRequest>,
    out: &mut std::result::Result<String, (i32, String)>,
) {
    let Some(req) = req else { return };
    let (text, error) = match out {
        Ok(text) => (text, false),
        Err((_, msg)) => (msg, true),
    };
    match global_evaluator().evaluate_post_tool(store, req, text, error) {
        Ok(outcome) => {
            if let Some(feedback) = outcome.feedback {
                text.push_str("\n[hook-feedback] ");
                text.push_str(&feedback);
            }
        }
        Err(error) => *out = Err((-32003, post_error(error))),
    }
}
