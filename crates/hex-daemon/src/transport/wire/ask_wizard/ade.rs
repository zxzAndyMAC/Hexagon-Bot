//! A launcher token is pinned to the caller that created it, never to a later turn.
use super::*;
use crate::hooks::{self, HookEvalRequest, HookPreToolVerdict};
use std::path::PathBuf;

#[derive(Clone, PartialEq)]
pub(crate) struct Binding {
    session: SessionId,
    bot: BotId,
    turn: TurnId,
    attempt: SafeU64,
    scope: Option<WorkspaceScopeId>,
    generation: Option<String>,
    path: Option<PathBuf>,
}

impl Binding {
    pub(crate) fn capture(store: &Store, sid: &SessionId, bot: Option<&BotId>) -> Option<Self> {
        let sid = sid.clone();
        let bot = bot.cloned();
        store
            .db
            .call(move |db| Self::load(db, &sid, bot.as_ref()))
            .ok()
    }
    fn load(db: &Connection, sid: &SessionId, bot: Option<&BotId>) -> Result<Self> {
        let session = SessionSummary::get(db, sid)?;
        workspace::check(db, &session)?;
        require(!session.archived && session.is_running)?;
        let mut active = turns::active(db, sid)?.into_iter().filter(|t| {
            bot.is_none_or(|b| b == &t.bot_id)
                && matches!(t.state, TurnState::Streaming | TurnState::Queued)
        });
        let t = active.next().ok_or(Error::Denied)?;
        require(active.next().is_none())?;
        match &session.target {
            SessionTarget::DirectBot { bot_id } => require(bot_id == &t.bot_id)?,
            SessionTarget::GroupChat { group_id } => {
                require(Group::get(db, group_id)?.member_bot_ids.contains(&t.bot_id))?
            }
        }
        let scope = session.workspace.scope_id().cloned();
        let (path, generation) = if let Some(id) = &scope {
            let root = workspace::persisted_roots(db, id)?
                .into_iter()
                .next()
                .ok_or(Error::Denied)?;
            require(workspace::fingerprint(&root.canonical_path)? == root.directory)?;
            (Some(root.canonical_path), Some(root.generation))
        } else {
            (None, None)
        };
        Ok(Self {
            session: sid.clone(),
            bot: t.bot_id,
            turn: t.turn_id,
            attempt: t.attempt_epoch,
            scope,
            generation,
            path,
        })
    }
    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        require(*self == Self::load(db, &self.session, Some(&self.bot))?)
    }
    fn current(&self, store: &Store) -> bool {
        let pinned = self.clone();
        store.db.call(move |db| pinned.check(db)).is_ok()
    }
    fn accepts(&self, params: &Value) -> bool {
        let same = |k: &str, expected: Option<&str>| {
            params
                .get(k)
                .is_none_or(|v| v.as_str().is_some() && v.as_str() == expected)
        };
        same("session_id", Some(self.session.as_str()))
            && same("turn_id", Some(self.turn.as_str()))
            && same("bot_id", Some(self.bot.as_str()))
            && same(
                "workspace_scope_id",
                self.scope.as_ref().map(|s| s.as_str()),
            )
            && same("generation", self.generation.as_deref())
    }

    pub(crate) fn allowed(
        &self,
        store: &Store,
        endpoint: &crate::mcp::ade_server::AdeMcpSessionBinding,
        params: &Value,
    ) -> bool {
        self.session == endpoint.session_id
            && self.accepts(params)
            && (endpoint.workspace_scope_id.as_str().is_empty()
                || self.scope.as_ref() == Some(&endpoint.workspace_scope_id)
                    && self.generation.as_ref() == Some(&endpoint.generation)
                    && self.path.as_ref() == Some(&endpoint.workspace_path))
            && self.current(store)
            && global_ask_dispatcher().is_enabled()
    }
    pub(crate) fn call(
        &self,
        store: &Store,
        revoked: &Arc<AtomicBool>,
        arguments: Value,
        notify: Option<Notify>,
        lease: Option<InferenceLease>,
    ) -> std::result::Result<String, (i32, String)> {
        global_ask_dispatcher().dispatch_ask_question(&AskQuestionRequest {
            binding: Some((self.clone(), notify, lease)),
            store: store.clone(),
            revoked: revoked.clone(),
            session_id: self.session.clone(),
            workspace_scope_id: self.scope.clone(),
            bot_id: Some(self.bot.clone()),
            arguments,
        })
    }
}

pub(super) fn dispatch(req: &AskQuestionRequest) -> Result<String> {
    let (binding, notify, lease) = req.binding.as_ref().ok_or(Error::Denied)?;
    let stale = || {
        req.revoked.load(Ordering::Acquire)
            || lease.as_ref().is_some_and(|l| !l.current())
            || !binding.current(&req.store)
    };
    require(!stale())?;
    valid(turns::live::tools::schema::valid_question(&req.arguments))?;
    let hook = if hooks::enabled() {
        let sid = binding.session.clone();
        let permission_mode = req
            .store
            .db
            .call(move |db| effective_session_permission(db, &sid))?;
        let mut hook = HookEvalRequest {
            session_id: req.session_id.clone(),
            workspace_scope_id: binding.scope.clone(),
            workspace_path: binding.path.clone(),
            permission_mode,
            tool_name: TOOL_ASK_QUESTION.into(),
            target_path: None,
            input_json: String::new(),
        };
        hook.set_input(&req.arguments);
        require(matches!(
            hooks::global_evaluator()
                .evaluate_pre_tool(&req.store, &hook)
                .map_err(|_| Error::Denied)?,
            HookPreToolVerdict::Allow
        ))?;
        Some(hook)
    } else {
        None
    };
    let mut result = run(req, Some(binding.turn.clone()), stale, || {
        if let Some(notify) = notify {
            notify()
        }
    })
    .map_err(question_error);
    hooks::run_ade_post_tool(&req.store, hook.as_ref(), &mut result);
    // Post-hook errors always override argument feedback. Never forward hook text.
    result.map_err(|(code, _)| {
        if code == -32602 {
            Error::Invalid
        } else {
            Error::Denied
        }
    })
}
