//! Shared DirectLlm and ADE wizard dispatch. Only IDs and wake signals cross the wait boundary.
use super::*;
use crate::platform::probe_cache::InferenceLease;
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
    pub(crate) binding: Option<(ade::Binding, Option<Notify>, Option<InferenceLease>)>,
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

fn question_error(err: Error) -> (i32, String) {
    match err {
        Error::Invalid=>(-32602,"Use 1-4 questions, 2-4 options each, ASCII question_id and option_id, and no extra fields. Include Skip within the 2-4 options for skippable questions.".into()),
        _=>(-32003,"Question unavailable".into()),
    }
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
        ade::dispatch(req).map_err(question_error)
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
            "description": "Ask the user 1-4 structured questions in-turn. Only clarify or request decisions. Never simulate controls or counters. Output ```html for widgets.",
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

pub(super) enum Poll {
    Waiting,
    Retired,
    UserCancelled,
}

// The transport can stop before the scheduler accepts CancelTurn. Never block
// its drain waiting for the acknowledgement or treat a rejected cancel as consent.
type Owner = (SessionId, TurnId);
static CANCELLING: Mutex<BTreeMap<Owner, Vec<UuidV7>>> = Mutex::new(BTreeMap::new());

pub(super) struct CancelIntent(Owner);
impl Drop for CancelIntent {
    fn drop(&mut self) {
        if let Ok(mut map) = CANCELLING.lock() {
            map.remove(&self.0);
        }
    }
}

pub(super) fn begin_cancel(session: &SessionId, turn: &TurnId) -> Result<CancelIntent> {
    let owner = (session.clone(), turn.clone());
    let mut map = CANCELLING.lock().map_err(|_| Error::Stopped)?;
    require(!map.contains_key(&owner))?;
    map.insert(owner.clone(), Vec::new());
    Ok(CancelIntent(owner))
}

pub(super) fn defer_stop(w: &AskWizardView) -> Result<bool> {
    let mut map = CANCELLING.lock().map_err(|_| Error::Stopped)?;
    if let Some(ids) = map.get_mut(&(w.session_id.clone(), w.turn_id.clone())) {
        ids.push(w.wizard_id.clone());
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn finish_cancel(store: &Store, intent: CancelIntent, accepted: bool) -> Result<()> {
    store.db.write(move |db| {
        let owner = intent.0.clone();
        let deferred = CANCELLING
            .lock()
            .map_err(|_| Error::Stopped)?
            .get_mut(&owner)
            .map(std::mem::take)
            .ok_or(Error::Stale)?;
        drop(intent);
        if accepted {
            let mut stmt = db.prepare(
                "SELECT wizard_id FROM ask_wizards WHERE session_id=? AND turn_id=?
                 AND state IN ('pending','drafted')",
            )?;
            let ids = stmt
                .query_map([owner.0.as_str(), owner.1.as_str()], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            for id in ids {
                Wizard::poll(db, &id.into(), Poll::UserCancelled)?;
            }
        } else {
            for id in deferred {
                Wizard::poll(db, &id, Poll::Retired)?;
            }
        }
        Ok(())
    })
}

struct Waiter {
    tx: mpsc::SyncSender<()>,
    retired: bool,
    turn: TurnId,
    revoked: Arc<AtomicBool>,
    lease: Option<InferenceLease>,
}
static WAITERS: Mutex<BTreeMap<UuidV7, Waiter>> = Mutex::new(BTreeMap::new());

pub(super) fn wake(id: &UuidV7) -> bool {
    WAITERS.lock().is_ok_and(|map| {
        map.get(id).is_some_and(|w| {
            !w.retired
                && !w.revoked.load(Ordering::Acquire)
                && w.lease.as_ref().is_none_or(InferenceLease::current)
                && !matches!(w.tx.try_send(()), Err(mpsc::TrySendError::Disconnected(())))
        })
    })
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
    let (tx, rx) = mpsc::sync_channel(1);
    let lease = req.binding.as_ref().and_then(|(_, _, lease)| lease.clone());
    let (wizard, created, _wait) = store.db.write({
        let binding = req.binding.clone();
        let revoked = req.revoked.clone();
        move |db| {
            if let Some((bound, _, _)) = binding {
                bound.check(db)?;
            }
            let (wizard, created) = Wizard::open(db, sid, scope, bot, turn.clone(), args)?;
            let id = wizard.wizard_id.clone();
            let waiter = Waiter {
                tx,
                retired: false,
                turn: turn.unwrap_or_else(|| wizard.turn_id.clone()),
                revoked,
                lease,
            };
            {
                let mut map = WAITERS.lock().map_err(|_| Error::Stopped)?;
                require(!map.contains_key(&id))?;
                map.insert(id.clone(), waiter);
            }
            let wait = Wait(id.clone());
            if created {
                Wizard::publish(db, &id)?;
            }
            Ok((wizard, created, wait))
        }
    })?;
    let id = wizard.wizard_id.clone();
    if created {
        notify();
    }
    let human_wait = req
        .binding
        .as_ref()
        .and_then(|(_, _, lease)| lease.as_ref())
        .map(InferenceLease::pause_for_human)
        .transpose();
    loop {
        let stop = human_wait.is_err() || cancel();
        let key = id.clone();
        let (reply, terminal) = store.db.write(move |db| {
            if stop && let Some(w) = WAITERS.lock().map_err(|_| Error::Stopped)?.get_mut(&key) {
                w.retired = true;
            }
            let poll = if stop { Poll::Retired } else { Poll::Waiting };
            Wizard::poll(db, &key, poll)
        })?;
        if terminal {
            notify();
        }
        if stop || (reply.is_some() && cancel()) {
            return Err(Error::Stale);
        }
        if let Some(text) = reply {
            return Ok(text);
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
    if matches!(c, C::SubmitAskWizard { .. }) {
        return submit(k, s, c);
    }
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
        _ => false,
    };
    k.changes.notify();
    Ok(ack)
}

fn submit(k: &Kernel, s: &Session, c: C) -> Result<A> {
    // The waiter reads via this same writer, so it cannot observe a partial settlement.
    let (wizard, resume) = k.store.db.write(move |db| {
        let (mut wizard, changed) = Wizard::prepare(db, c)?;
        if !changed {
            return Ok((wizard, None));
        }
        let id = &wizard.wizard_id;
        let turn = WAITERS
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            .map(|w| w.turn.clone());
        require(
            !CANCELLING
                .lock()
                .map_err(|_| Error::Stopped)?
                .contains_key(&(
                    wizard.session_id.clone(),
                    turn.clone().unwrap_or_else(|| wizard.turn_id.clone()),
                )),
        )?;
        let active = turns::active(db, &wizard.session_id)?;
        if let Some(turn) = turn
            && active
                .iter()
                .any(|t| t.turn_id == turn && Some(&t.bot_id) == wizard.bot_id.as_ref())
        {
            Wizard::persist(db, &mut wizard)?;
            // A retiring receiver cannot accept this live submission. Roll back
            // until the retiring turn releases the session for a continuation.
            require(wake(&wizard.wizard_id))?;
            return Ok((wizard, None));
        }
        let session = SessionSummary::get(db, &wizard.session_id)?;
        require(active.is_empty() && !session.is_running && !session.archived)?;
        let reply = Wizard::reply(db, &wizard)?.ok_or(Error::Invalid)?;
        Ok((wizard, Some(reply)))
    })?;
    let ack = if let Some(reply) = resume {
        turns::input::resume_wizard(k, s, wizard, reply)?
    } else {
        A::AskWizardUpdated { wizard }
    };
    k.changes.notify();
    Ok(ack)
}
