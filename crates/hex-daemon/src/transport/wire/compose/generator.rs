//! Dedicated local model adapter. The inherited socket is the authority.
//! Its output is a proposal only. It cannot select paths, tools, permissions,
//! backend identifiers or run actions. One bounded request at a time.
use super::*;
use crate::transport::{recv, send};
use std::{
    io::Read,
    os::unix::net::UnixStream,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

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
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    stage: String,
    draft_id: DraftId,
}

struct Adapter {
    io: UnixStream,
    // Only retain identities and deadlines. A failed proposal is already
    // terminal in the ledger, even if its producer is still emitting deltas.
    retired: std::collections::HashMap<DraftId, Instant>,
    disabled: bool,
}
const RESPONSE: Duration = Duration::from_secs(15);
const LIMIT: usize = 128;
impl Adapter {
    fn disable<T>(&mut self) -> Result<T> {
        self.disabled = true;
        let _ = self.io.shutdown(std::net::Shutdown::Both);
        Err(Error::Exhausted)
    }

    // One absolute deadline includes all fragments and discarded responses.
    // Timeout before the header is recoverable. Once any header byte is
    // consumed we cannot guess the boundary of a following job on failure.
    fn read_until(&mut self, mut out: &mut [u8], deadline: Instant) -> Result<()> {
        while !out.is_empty() {
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or(Error::Timeout)?;
            self.io.set_read_timeout(Some(left))?;
            let n = self.io.read(out)?;
            if n == 0 {
                return Err(Error::Eof);
            }
            out = &mut out[n..];
        }
        Ok(())
    }
    fn frame(&mut self, deadline: Instant) -> Result<(Envelope, zeroize::Zeroizing<Vec<u8>>)> {
        let mut header = [0; 4];
        self.read_until(&mut header, deadline)?;
        let size = u32::from_be_bytes(header) as usize;
        valid((1..=MAX_FRAME).contains(&size))?;
        let mut bytes = zeroize::Zeroizing::new(vec![0; size]);
        self.read_until(&mut bytes, deadline)?;
        let envelope = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
        Ok((envelope, bytes))
    }

    fn generate(&mut self, job: &Job, store: &Store, changes: &Changes) -> Result<()> {
        if self.disabled {
            return Err(Error::Exhausted);
        }
        self.retired.retain(|_, until| Instant::now() < *until);
        if self.retired.len() >= 8 || send(&mut self.io, job).is_err() {
            return self.disable();
        }
        // A terminal envelope removes the ID even on validation failure.
        self.retired
            .insert(job.draft_id.clone(), Instant::now() + RESPONSE);
        let mut discarded = 0;
        for _ in 0..LIMIT {
            let deadline = Instant::now() + RESPONSE;
            let answer: Answer = loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() || !self.io.readable(Some(left))? {
                    return Err(Error::Exhausted);
                }
                let Ok((env, bytes)) = self.frame(deadline) else {
                    return self.disable();
                };
                let terminal = match env.stage.as_str() {
                    "delta" => false,
                    "ready" | "cancelled" | "failed" => true,
                    _ => return self.disable(),
                };
                if env.draft_id == job.draft_id {
                    if terminal {
                        self.retired.remove(&job.draft_id);
                    }
                    break serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
                }
                discarded += 1;
                if discarded > LIMIT
                    || self
                        .retired
                        .get(&env.draft_id)
                        .is_none_or(|until| Instant::now() >= *until)
                {
                    return self.disable();
                }
                if terminal {
                    self.retired.remove(&env.draft_id);
                }
            };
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
        let wake = io.try_clone()?;
        let (tx, rx) = mpsc::sync_channel::<Job>(4);
        let listener = changes.clone();
        let worker = thread::Builder::new()
            .name("local-composer".into())
            .spawn(move || {
                let mut adapter = Adapter {
                    io,
                    disabled: false,
                    retired: Default::default(),
                };
                for job in rx {
                    let result = adapter.generate(&job, &store, &listener);
                    if let Some(until) = adapter.retired.get_mut(&job.draft_id) {
                        *until = Instant::now() + RESPONSE;
                    }
                    if let Err(e) = result {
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
