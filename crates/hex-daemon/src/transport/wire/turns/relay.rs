//! A bot handoff starts a fresh turn. Never forward a parent’s attachments.
use super::*;
use std::sync::Arc;

impl Lane {
    // The parent is already committed. Host discovery may open files and call
    // the actor, so run it on the synchronous worker before queueing this lane.
    pub(super) fn check_relay(&self, store: &Store) -> Result<()> {
        let host = self.resources.host.as_ref().ok_or(Error::Denied)?;
        let a = self.active.clone();
        let (scope, bot) = store.db.call(move |db| {
            let s = SessionSummary::get(db, &a.session_id)?;
            Ok((
                s.workspace.scope_id().cloned(),
                Bot::get(db, &a.summary.bot_id)?,
            ))
        })?;
        host.check_recipient(scope.clone(), &bot)?;
        let lane = self.clone();
        store.db.write(move |db| {
            lane.resources
                .host
                .as_ref()
                .ok_or(Error::Denied)?
                .running()?;
            let s = SessionSummary::get(db, &lane.active.session_id)?;
            workspace::check(db, &s)?;
            if let Some(scope) = &scope {
                admission::check_bind(db, scope)?;
            }
            require(
                s.workspace.scope_id() == scope.as_ref()
                    && Active::get(db, &lane.active.turn_id)?.summary == lane.active.summary
                    && Bot::get(db, &bot.bot_id)? == bot,
            )?;
            w3_bots::check_turn(db, &s, &bot)
        })
    }

    pub(super) fn successor(&mut self, db: &Connection, text: &str) -> Result<Option<BotId>> {
        let s = SessionSummary::get(db, &self.active.session_id)?;
        let from = &self.active.summary.bot_id;
        let Some(to) = context::routing::next(db, &s, from, text)? else {
            return Ok(None);
        };
        let guard = settings::load(db)?
            .spend_guardrails
            .group_loop_breaker_enabled;
        if (from == &to || guard)
            && matches!(
                core::ExecutionCircuitBreaker::evaluate_turn_step(
                    &core::SpendPolicy::unlimited(),
                    Default::default(),
                    &mut core::ToolStepGuard::default(),
                    Some((&mut self.group, parse(from.as_str())?, parse(to.as_str())?))
                ),
                core::CircuitBreakerVerdict::HaltNeedsYou(_)
            )
        {
            spend::halt(
                db,
                &self.active,
                "Group loop detected. Automatic handoff stopped.",
            )?;
            return Ok(None);
        }
        Ok(Some(to))
    }

    pub(super) fn relay(
        &mut self,
        db: &Connection,
        s: &mut SessionSummary,
        to: BotId,
        text: String,
        providers: &Providers,
    ) -> Result<()> {
        // A stale recipient must not erase the completed parent's response.
        db.execute_batch("SAVEPOINT relay")?;
        let start = || {
            require(
                text.len() <= 16384
                    && !active(db, &s.session_id)?
                        .iter()
                        .any(|t| t.bot_id == to || t.state == TurnState::PausedUnknownSideEffect),
            )?;
            let bot = Bot::get(db, &to)?;
            let mut resources = input::Resources::default();
            resources.root = self.resources.root.clone();
            resources.host = self.resources.host.clone();
            if let Some(scope) = s.workspace.scope_id() {
                admission::check_bind(db, scope)?;
            }
            let mut next = Lane::start(
                db,
                s,
                bot,
                text,
                (None, None),
                (
                    Arc::new(resources),
                    Some(format!("Handoff from {}", self.active.summary.bot_id)),
                ),
                providers,
            )?;
            next.group = self.group.clone();
            Ok::<_, Error>(next)
        };
        match start() {
            Ok(lane) => {
                s.is_running = true;
                s.save(db)?;
                self.next = Some(Box::new(lane));
            }
            Err(
                Error::Denied
                | Error::Exhausted
                | Error::Stale
                | Error::Invalid
                | Error::Stopped
                | Error::Rpc(_),
            ) => {
                db.execute_batch("ROLLBACK TO relay")?;
                spend::notice(db, &self.active, "Group handoff unavailable.")?;
            }
            Err(Error::Protocol(e))
                if e.code == ErrorCode::PolicyHardRefusal
                    && matches!(
                        e.message.split_once(':'),
                        Some(("SkillDigestChanged" | "SkillWorktreeDivergence", _))
                    ) =>
            {
                db.execute_batch("ROLLBACK TO relay")?;
                sessions::append(
                    db,
                    s,
                    TimelineEntryKind::SystemNotice {
                        code: Some(e.code),
                        message: e.message,
                        severity: NoticeSeverity::Warning,
                    },
                )?;
            }
            Err(err) => return Err(err),
        }
        db.execute_batch("RELEASE relay")?;
        Ok(())
    }
}
