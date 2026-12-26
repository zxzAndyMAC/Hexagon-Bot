//! P1-5 In-turn multi-question `ask_wizards` + `question_bubbles` tables,
//! `AskQuestionDispatcher` zero-overlap trait seam, and Stage 1 stubs.

use crate::store::Store;
use crate::transport::{Kernel, Session};
use crate::{Error, Result};
use hex_protocol::{
    BotId, CommandRequest as C, CommandResponse as A, ErrorCode, QueryRequest as Q,
    QueryResponse as R, SessionId, WorkspaceScopeId,
};
use rusqlite::Connection;
use serde_json::Value;
use std::fmt;
use std::sync::{Arc, OnceLock, RwLock, atomic::AtomicBool};

/// Request payload dispatched when an agent calls the in-turn `ask_question` tool via ADE MCP.
#[derive(Clone)]
pub struct AskQuestionRequest {
    pub store: Store,
    pub revoked: Arc<AtomicBool>,
    pub session_id: SessionId,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub bot_id: Option<BotId>,
    pub arguments: Value,
}

impl fmt::Debug for AskQuestionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskQuestionRequest")
            .field("session_id", &self.session_id)
            .field("workspace_scope_id", &self.workspace_scope_id)
            .field("bot_id", &self.bot_id)
            .finish()
    }
}

/// Trait seam allowing Stage 2 (`P1B-BACKEND-HOOKS-COLLAB`) to plug lock-free `ask_question`
/// wizard execution into `mcp/ade_server.rs` with zero file overlap.
pub trait AskQuestionDispatcher: Send + Sync {
    /// Returns `true` when `ask_question` is actively mounted for ADE MCP dispatch.
    fn is_enabled(&self) -> bool;

    /// Executes an `ask_question` tool invocation and returns the JSON tool response text.
    fn dispatch_ask_question(
        &self,
        req: &AskQuestionRequest,
    ) -> std::result::Result<String, (i32, String)>;
}

struct NoopAskQuestionDispatcher;

impl AskQuestionDispatcher for NoopAskQuestionDispatcher {
    fn is_enabled(&self) -> bool {
        false
    }

    fn dispatch_ask_question(
        &self,
        _req: &AskQuestionRequest,
    ) -> std::result::Result<String, (i32, String)> {
        Err((-32601, "ask_question dispatcher not enabled in Stage 1".into()))
    }
}

fn dispatcher_registry() -> &'static RwLock<Arc<dyn AskQuestionDispatcher>> {
    static REGISTRY: OnceLock<RwLock<Arc<dyn AskQuestionDispatcher>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(Arc::new(NoopAskQuestionDispatcher)))
}

/// Returns the currently registered global [`AskQuestionDispatcher`].
#[must_use]
pub fn global_ask_dispatcher() -> Arc<dyn AskQuestionDispatcher> {
    match dispatcher_registry().read() {
        Ok(guard) => Arc::clone(&guard),
        Err(poisoned) => Arc::clone(&poisoned.into_inner()),
    }
}

/// Installs the production [`AskQuestionDispatcher`] implementation (Stage 2).
pub fn register_global_ask_dispatcher(dispatcher: Arc<dyn AskQuestionDispatcher>) {
    match dispatcher_registry().write() {
        Ok(mut guard) => *guard = dispatcher,
        Err(poisoned) => *poisoned.into_inner() = dispatcher,
    }
}

pub const TOOL_ASK_QUESTION: &str = "ask_question";

/// Appends the `ask_question` tool descriptor to `tools/list` when Stage 2 enables the dispatcher.
pub fn append_ade_tool_if_enabled(tools: &mut Vec<Value>) {
    if global_ask_dispatcher().is_enabled() {
        tools.push(serde_json::json!({
            "name": TOOL_ASK_QUESTION,
            "description": "Ask the user 1-4 structured questions in-turn",
            "inputSchema": { "type": "object" }
        }));
    }
}

/// Attempts to dispatch `ask_question` through the global [`AskQuestionDispatcher`].
pub fn try_dispatch_ade_ask(
    store: &Store,
    revoked: &Arc<AtomicBool>,
    session_id: &SessionId,
    workspace_scope_id: &WorkspaceScopeId,
    bot_id: Option<&BotId>,
    tool_name: &str,
    args: &Value,
) -> Option<std::result::Result<String, (i32, String)>> {
    if tool_name != TOOL_ASK_QUESTION {
        return None;
    }
    let disp = global_ask_dispatcher();
    if !disp.is_enabled() {
        return None;
    }
    Some(disp.dispatch_ask_question(&AskQuestionRequest {
        store: store.clone(),
        revoked: Arc::clone(revoked),
        session_id: session_id.clone(),
        workspace_scope_id: (!workspace_scope_id.as_str().is_empty())
            .then(|| workspace_scope_id.clone()),
        bot_id: bot_id.cloned(),
        arguments: args.clone(),
    }))
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ask_wizards(
            wizard_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            turn_id TEXT NOT NULL,
            bot_id TEXT,
            state TEXT NOT NULL DEFAULT 'pending'
                CHECK(state IN ('pending','drafted','submitted','expired_to_needs_you','cancelled')),
            questions_json TEXT NOT NULL,
            draft_answers_json TEXT NOT NULL DEFAULT '[]',
            needs_you_item_id TEXT,
            created_at_ms INTEGER NOT NULL,
            expires_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS ask_wizards_session_idx
            ON ask_wizards(session_id, updated_at_ms DESC);
        CREATE TABLE IF NOT EXISTS question_bubbles(
            bubble_id TEXT PRIMARY KEY,
            parent_session_id TEXT NOT NULL,
            child_task_id TEXT NOT NULL,
            child_session_id TEXT,
            workspace_scope_id TEXT,
            bubble_epoch INTEGER NOT NULL,
            kind TEXT NOT NULL
                CHECK(kind IN ('factual_clarification','product_or_risk_decision')),
            state TEXT NOT NULL DEFAULT 'pending'
                CHECK(state IN ('pending','answered_by_parent','answered_by_human','dismissed','superseded')),
            question_text TEXT NOT NULL,
            evidence_refs_json TEXT NOT NULL DEFAULT '[]',
            answer_text TEXT,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            UNIQUE(parent_session_id, child_task_id, bubble_epoch)
        );
        CREATE INDEX IF NOT EXISTS question_bubbles_parent_idx
            ON question_bubbles(parent_session_id, state, updated_at_ms DESC);",
    )?;
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::GetAskWizard { .. } | Q::ListAskWizards { .. } | Q::ListQuestionBubbles { .. } => {
            Err(Error::Rpc(ErrorCode::Unsupported))
        }
        _ => Err(Error::Invalid),
    }
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::SaveAskWizardDraft { .. }
        | C::SubmitAskWizard { .. }
        | C::CancelAskWizard { .. }
        | C::AnswerQuestionBubble { .. }
        | C::DismissQuestionBubble { .. } => Err(Error::Rpc(ErrorCode::Unsupported)),
        _ => Err(Error::Invalid),
    }
}
