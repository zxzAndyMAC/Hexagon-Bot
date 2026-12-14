//! Dedicated local model adapter. The inherited socket is the authority.
//! Its output is a proposal only. It cannot select paths, tools, permissions,
//! backend identifiers or run actions. One bounded request at a time.
use super::*;
use crate::transport::{recv, send};
use std::{os::unix::net::UnixStream, sync::mpsc, thread, time::Duration};

#[derive(Serialize)]
struct Job {
    draft_id: DraftId,
    kind: ComposeDraftKind,
    prompt: String,
    #[serde(skip)]
    slots: Vec<FallbackSlot>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    name: String,
    soul: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(rename = "type")]
    stage: String,
    draft_id: DraftId,
    #[serde(default)]
    members: Vec<Member>,
    title: Option<String>,
    #[serde(default)]
    rationale: String,
}
impl Job {
    fn validate(&self, answer: Answer) -> Result<AssemblyDraft> {
        let complete = answer.stage == "ready";
        valid(answer.stage == "delta" || complete)?;
        valid(
            (1..=16).contains(&answer.members.len())
                && (self.kind == ComposeDraftKind::Group || answer.members.len() == 1),
        )?;
        clean(&answer.rationale)?;
        let mut bots = vec![];
        for m in answer.members {
            valid(m.name.len() <= 128)?;
            clean(&m.name)?;
            clean(&m.soul)?;
            bots.push(BotDraft {
                temp_id: format!("member-{}", bots.len() + 1),
                display_name: m.name,
                color_token: "accent".into(),
                soul_markdown: m.soul,
                recommended_slots: self.slots.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
            });
        }
        let group = if self.kind == ComposeDraftKind::Group && complete {
            let title = answer.title.ok_or(Error::Invalid)?;
            valid(title.len() <= 128 && bots.len() >= 2)?;
            clean(&title)?;
            Some(GroupDraft {
                display_name: title,
                color_token: "accent".into(),
                policy: GroupPolicy {
                    routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
                    max_bot_hops: 3,
                },
                member_temp_ids: bots.iter().map(|b| b.temp_id.clone()).collect(),
            })
        } else {
            None
        };
        Ok(AssemblyDraft {
            draft_id: self.draft_id.clone(),
            kind: self.kind,
            bots,
            group,
            rationale: answer.rationale,
            ready_backend_count: self.slots.len() as u32,
            complete,
        })
    }
}
fn finish(db: &Connection, row: &mut Draft, error: ErrorCode) -> Result<()> {
    require(row.status == Status::Generating)?;
    row.status = Status::Failed;
    row.save(db)?;
    let draft_id = row.draft_id.clone();
    streams::emit(
        db,
        &StreamTopic::ComposeDraft {
            draft_id: draft_id.clone(),
        },
        |seq| StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftFailed {
                draft_id,
                seq,
                error: ProtocolError::new(error, format!("{error:?}")),
            },
        },
    )?;
    Ok(())
}
pub(in crate::transport::wire) fn recover(db: &Connection) -> Result<()> {
    for mut row in Draft::all(db)? {
        if row.status == Status::Generating {
            finish(db, &mut row, ErrorCode::BackendUnavailable)?;
        }
    }
    Ok(())
}
fn step(db: &Connection, draft: AssemblyDraft) -> Result<()> {
    let draft_id = draft.draft_id.clone();
    let mut row = Draft::get(db, &draft_id)?;
    require(row.status == Status::Generating)?;
    if draft.complete {
        row.status = Status::Ready;
        row.save(db)?;
    }
    streams::emit(
        db,
        &StreamTopic::ComposeDraft {
            draft_id: draft_id.clone(),
        },
        |seq| StreamPayload::ComposeDraft {
            event: if draft.complete {
                ComposeDraftStreamEvent::DraftReady {
                    draft_id,
                    seq,
                    draft,
                }
            } else {
                ComposeDraftStreamEvent::DraftDelta {
                    draft_id,
                    seq,
                    partial: draft,
                }
            },
        },
    )?;
    Ok(())
}
fn generate(io: &mut UnixStream, job: &Job, store: &Store, changes: &Changes) -> Result<()> {
    send(io, job)?;
    for _ in 0..128 {
        let answer: Answer = recv(io)?;
        require(answer.draft_id == job.draft_id)?;
        match answer.stage.as_str() {
            "cancelled" => return Err(Error::Rpc(ErrorCode::UserCancelled)),
            "failed" => return Err(Error::Exhausted),
            _ => {}
        }
        let draft = job.validate(answer)?;
        let done = draft.complete;
        store.db.write(move |db| step(db, draft))?;
        changes.notify();
        if done {
            return Ok(());
        }
    }
    Err(Error::Invalid)
}
pub(in crate::transport) struct Generator {
    input: Option<mpsc::SyncSender<Job>>,
    wake: UnixStream,
    worker: Option<thread::JoinHandle<()>>,
    changes: Changes,
}
impl Drop for Generator {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.wake.shutdown(std::net::Shutdown::Both);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
impl Generator {
    pub(in crate::transport) fn launch(
        mut io: UnixStream,
        store: Store,
        changes: Changes,
    ) -> Result<Self> {
        if !io.peer_addr()?.is_unnamed() {
            return Err(Error::Denied);
        }
        io.set_read_timeout(Some(Duration::from_secs(2)))?;
        io.set_write_timeout(Some(Duration::from_secs(2)))?;
        let ready: serde_json::Value = recv(&mut io)?;
        require(ready == serde_json::json!({"type":"ready","version":1}))?;
        io.set_read_timeout(Some(Duration::from_secs(15)))?;
        let wake = io.try_clone()?;
        let (tx, rx) = mpsc::sync_channel::<Job>(4);
        let listener = changes.clone();
        let worker = thread::Builder::new()
            .name("local-composer".into())
            .spawn(move || {
                for job in rx {
                    if let Err(e) = generate(&mut io, &job, &store, &listener) {
                        let id = job.draft_id;
                        let _ = store
                            .db
                            .write(move |db| finish(db, &mut Draft::get(db, &id)?, code(e)));
                        listener.notify();
                    }
                }
            })?;
        Ok(Self {
            input: Some(tx),
            wake,
            worker: Some(worker),
            changes,
        })
    }
    pub(in crate::transport::wire) fn start(
        &self,
        store: &Store,
        request: ComposeDraftRequest,
    ) -> Result<A> {
        let job = store.db.write(move |db| {
            let (row, prompt, slots) = begin(db, request)?;
            row.save(db)?;
            Ok(Job {
                draft_id: row.draft_id,
                kind: row.kind,
                prompt,
                slots,
            })
        })?;
        let draft_id = job.draft_id.clone();
        if self
            .input
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_send(job)
            .is_err()
        {
            let id = draft_id.clone();
            store.db.write(move |db| {
                finish(db, &mut Draft::get(db, &id)?, ErrorCode::BackendUnavailable)
            })?;
            self.changes.notify();
        }
        Ok(A::ComposeDraftStarted { draft_id })
    }
}
