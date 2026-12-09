use super::*;
use crate::hooks::activation::delivery::{self, Intent};
use crate::provider::{handoff::Boundary, ProviderError};
use crate::usage::Handoff;
use std::cell::{Cell, RefCell};

/// A preparatory adapter receives only a boundary, never the protected request.
pub(crate) struct LocalTransfer {
    request: ChatRequest,
    receipt: LocalReceipt,
}
pub(crate) struct LocalReceipt {
    attempt: String,
    wire: String,
}
impl LocalTransfer {
    /// The sole constructor of a receiver-visible receipt consumes the exact native
    /// request into its already-reserved queue under the caller's authority lease.
    pub(crate) fn record_in(self, queue: &mut Vec<ChatRequest>) -> LocalReceipt {
        queue.push(self.request);
        self.receipt
    }
}

pub(super) struct Guard<'a> {
    pub db: &'a Db,
    pub ctx: &'a ToolContext,
    pub req: &'a ChatRequest,
    pub intent: &'a Intent,
    pub review: Option<&'a closeout::PendingDraft>,
    pub waiting: Option<&'a str>,
    pub phase: &'a Cell<Handoff>,
    pub deferred: &'a Cell<Option<&'static str>>,
    pub refusal: &'a RefCell<Option<TurnError>>,
}

impl Guard<'_> {
    pub fn admit(&self, id: &str) -> Result<(), ProviderError> {
        let result = self.intent.bind(self.db, id);
        self.checked(result)
    }
    fn checked(&self, result: Result<(), TurnError>) -> Result<(), ProviderError> {
        result.map_err(|error| {
            *self.refusal.borrow_mut() = Some(error);
            self.phase.set(Handoff::Preparing("hook_skill_not_sent"));
            ProviderError::Refused("hook_skill_not_sent".into())
        })
    }
    fn check_review(
        &self,
        board: &dyn crate::subagent::receipts::WorkerObservation,
    ) -> Result<(), ProviderError> {
        if let Some(review) = self.review {
            let reason = review
                .admit(self.db, self.ctx, self.waiting, board)
                .map_err(|e| ProviderError::Refused(e.to_string()))?;
            self.deferred.set(reason);
            if let Some(reason) = reason {
                self.phase.set(Handoff::Preparing(reason));
                return Err(ProviderError::Interrupted);
            }
        }
        Ok(())
    }
}

pub(super) struct Edge<'a, 'b> {
    pub guard: &'a Guard<'b>,
    pub attempt: &'a str,
    pub used: bool,
    pub timing_start: Option<(std::time::Instant, i64)>,
}
impl Edge<'_, '_> {
    fn authorize(
        &mut self,
        board: &dyn crate::subagent::receipts::WorkerObservation,
    ) -> Result<(), ProviderError> {
        let g = self.guard;
        if halted(g.db, g.ctx) {
            g.phase.set(Handoff::Preparing("stopped"));
            g.deferred.set(Some("stopped"));
            return Err(ProviderError::Interrupted);
        }
        g.check_review(board)?;
        g.checked(g.intent.recheck(g.db, g.ctx, g.req))?;
        let late = if halted(g.db, g.ctx) {
            Some("stopped")
        } else if g
            .ctx
            .deadline
            .is_some_and(|end| std::time::Instant::now() >= end)
        {
            Some("time_budget")
        } else {
            None
        };
        if let Some(reason) = late {
            g.phase.set(Handoff::Preparing(reason));
            g.deferred.set(Some(reason));
            return Err(ProviderError::Interrupted);
        }
        let start = (std::time::Instant::now(), crate::request_timing::wall_ms());
        if !desktop_request_allowed(g.db, g.req) {
            g.phase
                .set(Handoff::Preparing("desktop_screenshot_consent_revoked"));
            return Err(ProviderError::Interrupted);
        }
        self.timing_start = Some(start);
        g.phase.set(Handoff::Unknown);
        Ok(())
    }
    fn received(&mut self, hash: &str) -> Result<(), ProviderError> {
        let g = self.guard;
        // Keep ambiguous when receipt persistence fails. Recovery can settle a durable
        // acceptance even if materializing the associated public events failed.
        let (tick, wall) = self
            .timing_start
            .take()
            .filter(|_| g.phase.get() == Handoff::Unknown)
            .ok_or_else(|| ProviderError::Refused("outbound handoff gate missing".into()))?;
        delivery::accepted(g.db, self.attempt, g.intent, hash)
            .map_err(|e| ProviderError::Refused(e.to_string()))?;
        g.phase.set(Handoff::Accepted);
        // Admission, credential failures, and ambiguous replies never publish a dispatch sample.
        crate::request_timing::dispatched_at(
            crate::request_timing::TimingSource::Provider,
            true,
            tick,
            wall,
        );
        Ok(())
    }
}

impl Boundary for Edge<'_, '_> {
    fn receive_local(
        &mut self,
        take: Box<dyn FnOnce(LocalTransfer) -> Option<LocalReceipt> + '_>,
    ) -> Result<(), ProviderError> {
        let g = self.guard;
        if std::mem::replace(&mut self.used, true)
            || !matches!(g.phase.get(), Handoff::Preparing(_))
        {
            return Err(ProviderError::Refused(
                "outbound permit already consumed".into(),
            ));
        }
        if !g.ctx.skill_hooks.receiver_owned(&g.ctx.repo_root)
            || g.db.path().is_some_and(|p| {
                !p.canonicalize()
                    .is_ok_and(|p| p.starts_with(&g.ctx.repo_root))
            })
        {
            return Err(ProviderError::Unsupported(
                "protected receiver has no exclusive fixture scope".into(),
            ));
        }
        // The board lock may have queued. Revocation can commit during this read;
        // it is classified again under the owned receiver lease.
        #[cfg(test)]
        if g.review.is_some() {
            fixture_checkpoint(FixturePoint::BeforeReview, Some(g.db), Some(g.ctx));
        }
        g.check_review(&g.ctx.tasks)?;
        g.checked(g.intent.verify_span(g.db))?;
        #[cfg(test)]
        fixture_checkpoint(FixturePoint::Prepared, Some(g.db), Some(g.ctx));
        let transfer = LocalTransfer {
            request: g.req.clone(),
            receipt: LocalReceipt {
                attempt: self.attempt.into(),
                wire: crate::provider::handoff::scripted_receipt(g.req)?,
            },
        };
        let proof = g
            .ctx
            .skill_hooks
            .with_receiver_authority(&g.ctx.repo_root, || {
                let board = g
                    .ctx
                    .tasks
                    .lock_for_receiver()
                    .map_err(|e| ProviderError::Refused(e.to_string()))?;
                // Prepare the writer policy before admission. After admission, a racing
                // SQLite writer causes a definite pre-transfer refusal, never queueing.
                let _nowait = crate::usage::NonblockingWriter::new(g.db)?;
                crate::usage::commit_prepared(g.db, || g.admit(self.attempt))?;
                #[cfg(test)]
                fixture_checkpoint(FixturePoint::Bound, Some(g.db), Some(g.ctx));
                // The board and SQLite writers cannot pass this receiver until its
                // local callback returns. Never acquire a writer lease after validation.
                let _db_scope = rusqlite::Transaction::new_unchecked(
                    g.db.conn(),
                    rusqlite::TransactionBehavior::Immediate,
                )
                .map_err(|_| {
                    ProviderError::Refused("receiver database authority unavailable".into())
                })?;
                g.checked(g.intent.verify_bound(g.db, self.attempt))?;
                self.authorize(&board)?;
                Ok(take(transfer))
            })?
            .ok_or_else(|| ProviderError::Refused("outbound receipt missing".into()))?;
        #[cfg(test)]
        fixture_checkpoint(FixturePoint::Received, Some(g.db), Some(g.ctx));
        if proof.attempt != self.attempt {
            return Err(ProviderError::Refused(
                "outbound receipt attempt mismatch".into(),
            ));
        }
        self.received(&proof.wire)
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FixturePoint {
    BeforeReview,
    BoardQueued,
    Prepared,
    Bound,
    Received,
}
#[cfg(test)]
pub(crate) type FixtureCheckpoint =
    Box<dyn Fn(FixturePoint, Option<&crate::db::Db>, Option<&crate::tools::ToolContext>)>;
#[cfg(test)]
thread_local! {
    static FIXTURE_POINT: std::cell::RefCell<Option<FixtureCheckpoint>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(crate) fn set_fixture_checkpoint(f: Option<FixtureCheckpoint>) {
    FIXTURE_POINT.set(f);
}
// The db/ctx are Option because FixturePoint::BoardQueued is raised inside
// ConfirmedSnapshot::observe_workers (subagent/receipts.rs), which holds only
// serialized state — no Db or ToolContext is reachable there. Outbound points
// always pass Some; a test fixture that needs the send's own connection must
// not be registered across a BoardQueued observation.
#[cfg(test)]
pub(crate) fn fixture_checkpoint(
    point: FixturePoint,
    db: Option<&crate::db::Db>,
    ctx: Option<&crate::tools::ToolContext>,
) {
    FIXTURE_POINT.with_borrow(|f| {
        if let Some(f) = f {
            f(point, db, ctx)
        }
    });
}
