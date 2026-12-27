use super::*;
use hex_agent::live::TurnCancel;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use turns::live::{Runtime, generate, internal_failover};
type Tokens = Arc<Mutex<HashMap<DraftId, Vec<TurnCancel>>>>;
struct Work {
    draft: Draft,
    prompt: String,
    candidates: Vec<Arc<turns::providers::Route>>,
    stop: TurnCancel,
}
pub(in crate::transport) struct Online {
    input: Option<mpsc::SyncSender<Work>>,
    tokens: Tokens,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Online {
    fn drop(&mut self) {
        self.input.take();
        for token in self
            .tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flatten()
        {
            token.cancel()
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl Online {
    pub(in crate::transport) fn new(
        store: Store,
        changes: Changes,
        ledger: crate::telemetry_store::Telemetry,
        providers: Providers,
    ) -> Result<Option<Self>> {
        if !providers.dynamic()
            && !providers
                .all()
                .iter()
                .any(|p| p.composer && p.native().is_none())
        {
            return Ok(None);
        }
        let (input, rx) = mpsc::sync_channel::<Work>(4);
        let tokens = Tokens::default();
        let pending = tokens.clone();
        let runtime = Runtime {
            store,
            changes,
            ledger,
            providers,
            spool: None,
        };
        let worker = thread::Builder::new()
            .name("model-composer".into())
            .spawn(move || {
                for work in rx {
                    let id = work.draft.draft_id.clone();
                    if !work.stop.is_cancelled() && work.run(&runtime, &pending).is_err() {
                        failed(&runtime.store, &id)
                    }
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    runtime.changes.notify();
                }
            })?;
        Ok(Some(Self {
            input: Some(input),
            tokens,
            worker: Some(worker),
        }))
    }
    pub(in crate::transport::wire) fn interrupt(&self, id: &DraftId) {
        if let Some(stop) = self
            .tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
        {
            for token in stop {
                token.cancel();
            }
        }
    }
    pub(in crate::transport::wire) fn start(
        &self,
        k: &Kernel,
        mut request: ComposeDraftRequest,
    ) -> Result<A> {
        let candidates = k.providers.internal_route_candidates(
            request.preferred_backend_id.as_ref(),
            turns::providers::InternalRoutePolicy::HttpOnly,
            true,
        );
        if candidates.is_empty() {
            request.preferred_backend_id = None;
            return k.store.db.write(move |db| start(db, request, &Offline));
        }
        request.preferred_backend_id = None;
        let stop = TurnCancel::default();
        let mut tokens = self.tokens.lock().map_err(|_| Error::Stopped)?;
        let work = k.store.db.write(move |db| {
            let (mut draft, prompt, _) = begin(db, request)?;
            draft.origin = DraftOrigin::Unknown;
            draft.save(db)?;
            Ok(Work {
                draft,
                prompt,
                candidates,
                stop,
            })
        })?;
        let draft_id = work.draft.draft_id.clone();
        tokens.insert(draft_id.clone(), vec![work.stop.clone()]);
        if self
            .input
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_send(work)
            .is_err()
        {
            tokens.remove(&draft_id);
            failed(&k.store, &draft_id);
            k.changes.notify();
        }
        Ok(A::ComposeDraftStarted { draft_id })
    }
}
fn failed(store: &Store, id: &DraftId) {
    let id = id.clone();
    let _ = store.db.write(move |db| {
        turns::admission::open(db, &turns::admission::draft_key(&id))?;
        generator::finish(db, &mut Draft::get(db, &id)?, ErrorCode::BackendUnavailable)
    });
}
impl Work {
    fn run(self, rt: &Runtime, pending: &Tokens) -> Result<()> {
        let id = self.draft.draft_id;
        let kind = self.draft.kind;
        let total_budget = Duration::from_secs(45);
        let mut rt = rt.clone();
        rt.providers.guard_failover(&self.stop);
        let mut previous = None;
        let (_winning_route, (winning_slot, attempt, fixture, full)) =
            internal_failover::infer_with_failover(
                &self.candidates,
                &self.stop,
                total_budget,
                true,
                |route, _budget| {
                    let slot = FallbackSlot {
                        backend_id: route.id.clone(),
                        model_id: route.model.clone(),
                        effort: None,
                        permission_profile: None,
                        health: FallbackSlotHealth::Ready,
                    };
                    let attempt = uuid::Uuid::now_v7();
                    if let Some(prior) = previous.replace(attempt.to_string()) {
                        // one_draft_request reserves the draft ID for its active grant.
                        // Archive the finished attempt under its own ID, keeping origin and metering.
                        let draft = id.clone();
                        let retired = prior.clone();
                        rt.store.db.write(move |db| {
                            check(db, &draft)?;
                            db.execute(
                                "UPDATE live_grants SET turn=attempt,
                                  phase=CASE WHEN phase='dispatched' THEN 'fenced' ELSE 'closed' END
                                 WHERE draft=1 AND turn=? AND attempt=?
                                   AND phase IN ('reserved','claimed','dispatched')",
                                [draft.as_str(), &retired],
                            )?;
                            Ok(())
                        })?;
                        usage::retire(&rt.store, &rt.ledger, Some(prior))?;
                    }
                    // TurnCancel is single-use. Register each attempt before it can send.
                    let token = TurnCancel::default();
                    {
                        let mut jobs = pending.lock().map_err(|_| Error::Stopped)?;
                        if self.stop.is_cancelled() {
                            return Err(Error::Stopped);
                        }
                        jobs.get_mut(&id).ok_or(Error::Stopped)?.push(token.clone());
                    }
                    let generated = match generate(
                        rt.clone(),
                        id.clone(),
                        slot.clone(),
                        attempt,
                        token,
                        self.prompt.clone(),
                        kind,
                    ) {
                        Ok(g) => g,
                        Err(Error::Stopped) if !self.stop.is_cancelled() => {
                            return Err(Error::Rpc(ErrorCode::BackendUnavailable));
                        }
                        Err(err) => return Err(err),
                    };
                    let response = generated.proposal;
                    let fixture = matches!(generated.source, hex_agent::live::DraftSource::Fixture);
                    let bots = response
                        .members
                        .into_iter()
                        .enumerate()
                        .map(|(i, m)| {
                            valid(m.name.len() <= 128)?;
                            clean_display_label(&m.name, 128)?;
                            clean(&m.soul)?;
                            Ok(BotDraft {
                                temp_id: format!("member-{i}"),
                                display_name: m.name,
                                color_token: "accent".into(),
                                soul_markdown: m.soul,
                                recommended_slots: vec![slot.clone()],
                                tool_permissions: ToolPermissionProfile::ReadOnly,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let title = response.title.unwrap_or_default();
                    clean(&response.rationale)?;
                    if kind == ComposeDraftKind::Group {
                        clean_display_label(&title, 128)?;
                    }
                    valid(
                        title.len() <= 128
                            && bots.len() <= 16
                            && if kind == ComposeDraftKind::Bot {
                                bots.len() == 1
                            } else {
                                bots.len() >= 2
                            },
                    )?;
                    let group = (kind == ComposeDraftKind::Group).then(|| GroupDraft {
                        display_name: title,
                        color_token: "accent".into(),
                        policy: GroupPolicy {
                            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
                            max_bot_hops: 3,
                        },
                        member_temp_ids: bots.iter().map(|b| b.temp_id.clone()).collect(),
                    });
                    let full = AssemblyDraft {
                        draft_id: id.clone(),
                        kind,
                        bots,
                        group,
                        rationale: response.rationale,
                        ready_backend_count: 1,
                        complete: true,
                    };
                    valid(json(&full)?.len() < MAX_FRAME - 1024)?;
                    Ok(Some((slot, attempt, fixture, full)))
                },
            )?;
        // Never stream raw JSON. Each validated member is independently
        // fenced, so a committed cancellation wins over subsequent previews.
        for n in 1..=full.bots.len() {
            let mut partial = full.clone();
            partial.complete = false;
            partial.bots.truncate(n);
            partial.group = None;
            rt.store.db.write(move |db| {
                check(db, &partial.draft_id)?;
                generator::step(db, partial)
            })?;
            rt.changes.notify();
        }
        rt.store.db.write(move |db| {
            let mut row = check(db, &id)?;
            row.origin = if fixture {
                DraftOrigin::Fixture {
                    backend_id: winning_slot.backend_id,
                    attempt_id: attempt,
                }
            } else {
                DraftOrigin::ModelGenerated {
                    backend_id: winning_slot.backend_id,
                    attempt_id: attempt,
                }
            };
            row.save(db)?;
            generator::step(db, full)
        })
    }
}
pub(in crate::transport::wire) fn check(db: &Connection, id: &DraftId) -> Result<Draft> {
    turns::admission::open(db, &turns::admission::draft_key(id))?;
    let row = Draft::get(db, id)?;
    require(row.status == Status::Generating)?;
    if let Some(scope) = &row.scope {
        turns::admission::check_bind(db, scope)?;
        require(Some(workspace::generation(db, scope)?) == row.generation)?;
    }
    Ok(row)
}
pub(in crate::transport::wire) fn preview(
    db: &Connection,
    id: DraftId,
    text: String,
) -> Result<()> {
    let row = check(db, &id)?;
    generator::step(
        db,
        AssemblyDraft {
            draft_id: id,
            kind: row.kind,
            bots: vec![],
            group: None,
            rationale: text,
            ready_backend_count: 1,
            complete: false,
        },
    )
}

pub(in crate::transport::wire) fn generating(db: &Connection, id: &DraftId) -> Result<bool> {
    Ok(Draft::get(db, id)?.status == Status::Generating)
}
