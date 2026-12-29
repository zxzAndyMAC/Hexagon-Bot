//! Shared DirectLlm and ADE wizard dispatch. Only IDs and wake signals cross the wait boundary.
use super::*;
use rusqlite::params;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
pub(crate) type Notify = Arc<dyn Fn() + Send + Sync>;
/// Request payload dispatched when an agent calls the in-turn `ask_question` tool via ADE MCP.
#[derive(Clone)]
pub struct AskQuestionRequest {
    pub(crate) binding: Option<(ade::Binding, Option<Notify>)>,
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

struct Dispatcher;
impl AskQuestionDispatcher for Dispatcher {
    fn is_enabled(&self) -> bool {
        true
    }
    fn dispatch_ask_question(
        &self,
        req: &AskQuestionRequest,
    ) -> std::result::Result<String, (i32, String)> {
        ade::dispatch(req).map_err(|_| (-32003, "Question unavailable".into()))
    }
}
fn dispatcher_registry() -> &'static RwLock<Arc<dyn AskQuestionDispatcher>> {
    static REGISTRY: OnceLock<RwLock<Arc<dyn AskQuestionDispatcher>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(Arc::new(Dispatcher)))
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
            "inputSchema": turns::live::tools::schema::question_schema()
        }));
    }
}

pub(crate) mod ade;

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
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('ask_wizards') WHERE name='generation'")?
        .exists([])?
    {
        db.execute_batch(
            "ALTER TABLE ask_wizards ADD COLUMN generation TEXT;
        ALTER TABLE ask_wizards ADD COLUMN workspace_scope_id TEXT;",
        )?;
    }
    Wizard::recover(db)
}

pub(super) struct Wizard;
impl Wizard {
    pub(super) fn visible(db: &Connection, id: &UuidV7) -> Result<Option<AskWizardView>> {
        match Self::get(db, id) {
            Err(Error::Denied | Error::Stale | Error::Rpc(ErrorCode::NotFound)) => Ok(None),
            result => result,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub questions: Vec<AskWizardQuestion>,
    pub timeout_ms: Option<u64>,
    pub wizard_id: Option<UuidV7>,
    pub child_task_id: Option<GroupTaskId>,
    pub kind: Option<QuestionBubbleKind>,
}

static WAITERS: Mutex<BTreeMap<UuidV7, mpsc::SyncSender<()>>> = Mutex::new(BTreeMap::new());

pub(super) fn wake(id: &UuidV7) {
    if let Ok(map) = WAITERS.lock()
        && let Some(tx) = map.get(id)
    {
        let _ = tx.try_send(());
    }
}

struct Wait(UuidV7);
impl Drop for Wait {
    fn drop(&mut self) {
        if let Ok(mut map) = WAITERS.lock() {
            map.remove(&self.0);
        }
    }
}

pub(in crate::transport::wire) fn run(
    req: &AskQuestionRequest,
    turn: Option<TurnId>,
    cancel: impl Fn() -> bool,
    notify: impl Fn(),
) -> Result<String> {
    if cancel() {
        return Err(Error::Stale);
    }
    valid(turns::live::tools::schema::valid_question(&req.arguments))?;
    let args: Input = serde_json::from_value(req.arguments.clone()).map_err(|_| Error::Invalid)?;
    let (sid, scope, bot) = (
        req.session_id.clone(),
        req.workspace_scope_id.clone(),
        req.bot_id.clone(),
    );
    let store = &req.store;
    let (wizard, created) = store.db.write({
        let binding = req.binding.clone();
        move |db| {
            if let Some((bound, _)) = binding {
                bound.check(db)?;
            }
            Wizard::open(db, sid, scope, bot, turn, args)
        }
    })?;
    let id = wizard.wizard_id.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    {
        let mut map = WAITERS.lock().map_err(|_| Error::Stopped)?;
        require(!map.contains_key(&id))?;
        map.insert(id.clone(), tx);
    }
    let _wait = Wait(id.clone());
    if created {
        let key = id.clone();
        store.db.write(move |db| Wizard::publish(db, &key))?;
        notify();
    }
    loop {
        let stop = cancel();
        let key = id.clone();
        let (reply, terminal) = store.db.write(move |db| Wizard::poll(db, &key, stop))?;
        if terminal {
            notify();
        }
        if let Some(text) = reply {
            return Ok(text);
        }
        if stop {
            return Err(Error::Stale);
        }
        // Cancellation and ADE revocation have no sender. Never park with a connection.
        loop {
            if rx.recv_timeout(Duration::from_millis(50)).is_ok()
                || cancel()
                || (!terminal && now()? >= wizard.expires_at_ms)
            {
                break;
            }
        }
    }
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    k.store.db.call(move |db| match q {
        Q::GetAskWizard { wizard_id } => Ok(R::AskWizardDetail {
            wizard: Wizard::get(db, &wizard_id)?.map(Box::new),
        }),
        Q::ListAskWizards {
            session_id,
            include_terminal,
        } => {
            let mut stmt = db.prepare(
                "SELECT wizard_id FROM ask_wizards WHERE session_id=?
                 AND (? OR state IN ('pending','drafted'))
                 ORDER BY state IN ('pending','drafted') DESC,state='expired_to_needs_you' DESC,updated_at_ms DESC,rowid DESC",
            )?;
            let mut remaining=MAX_FRAME-1024;
            let mut wizards = Vec::new();
            for id in stmt.query_map(params![session_id.as_str(), include_terminal], |r| {
                r.get::<_, String>(0)
            })? {
                if let Some(w)=Wizard::visible(db,&id?.into())? {
                    let Some(left)=remaining.checked_sub(json(&w)?.len()+1) else {break};
                    remaining=left;
                    wizards.push(w);
                }
            }
            Ok(R::AskWizardList {
                session_id,
                wizards,
            })
        }
        Q::ListQuestionBubbles {
            parent_session_id,
            include_resolved,
        } => group_tasks::bubbles(db, parent_session_id, include_resolved),
        _ => Err(Error::Invalid),
    })
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    k.authorize(s, s.subject(), Op::Write)?;
    let (ack, changed) = k.store.db.write(move |db| match c {
        C::AnswerQuestionBubble { .. } | C::DismissQuestionBubble { .. } => {
            Ok((group_tasks::answer(db, c, None)?, true))
        }
        _ => Wizard::update(db, c),
    })?;
    if !changed {
        return Ok(ack);
    }
    match &ack {
        A::AskWizardUpdated { wizard } if wizard.state.is_terminal() => wake(&wizard.wizard_id),
        A::QuestionBubbleUpdated { bubble } => wake(&bubble.bubble_id),
        _ => {}
    }
    k.changes.notify();
    Ok(ack)
}
