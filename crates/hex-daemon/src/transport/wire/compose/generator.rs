//! Dedicated local model adapter. The inherited socket is the authority.
//! Its output is a proposal only. It cannot select paths, tools, permissions,
//! backend identifiers or run actions. One bounded request at a time.
use super::*;
#[cfg(test)]
mod races;
use crate::transport::send;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    os::fd::AsFd,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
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
            clean_display_label(&m.name, 128)?;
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
            clean_display_label(&title, 128)?;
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
pub(in crate::transport::wire) fn cancel(db: &Connection, id: &DraftId) -> Result<()> {
    let mut row = Draft::get(db, id)?;
    if row.status != Status::Cancelled {
        finish(db, &mut row, ErrorCode::UserCancelled)?;
    }
    Ok(())
}

pub(super) fn finish(db: &Connection, row: &mut Draft, error: ErrorCode) -> Result<()> {
    turns::admission::release(db, &turns::admission::draft_key(&row.draft_id))?;
    let cancelled = error == ErrorCode::UserCancelled;
    require(
        row.confirmed.is_none()
            && (row.status == Status::Generating || (cancelled && row.status == Status::Ready)),
    )?;
    db.execute(
        "UPDATE live_grants SET phase='closed' WHERE draft=1 AND turn=?",
        [row.draft_id.as_str()],
    )?;
    row.status = if cancelled {
        Status::Cancelled
    } else {
        Status::Failed
    };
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
pub(super) fn step(db: &Connection, draft: AssemblyDraft) -> Result<()> {
    let draft_id = draft.draft_id.clone();
    let mut row = Draft::get(db, &draft_id)?;
    require(row.status == Status::Generating)?;
    if draft.complete {
        db.execute("UPDATE live_grants SET phase='completed' WHERE draft=1 AND turn=? AND phase='dispatched'",[row.draft_id.as_str()])?;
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
    control: UnixStream,
    partial: zeroize::Zeroizing<Vec<u8>>,
    // Only retain identities and deadlines. A failed proposal is already
    // terminal in the ledger, even if its producer is still emitting deltas.
    retired: std::collections::HashMap<DraftId, Instant>,
    // A producer may race its cancellation ACK with already queued output.
    // Keep bounded tombstones even after that ACK, without consuming an
    // in-flight slot or retaining any proposal content.
    cancelled: VecDeque<DraftId>,
    disabled: Arc<AtomicBool>,
    fallback: bool,
}
const RESPONSE: Duration = Duration::from_secs(15);
const LIMIT: usize = 128;
impl Adapter {
    fn disable<T>(&mut self) -> Result<T> {
        self.disabled.store(true, Ordering::Release);
        let _ = self.io.shutdown(std::net::Shutdown::Both);
        Err(Error::Exhausted)
    }

    // Read exactly one frame, retaining a partial header or body across
    // cancellation. The next job can still identify and discard its late tail.
    fn frame(
        &mut self,
        deadline: Instant,
        store: &Store,
        id: &DraftId,
    ) -> Result<(Envelope, zeroize::Zeroizing<Vec<u8>>)> {
        use nix::poll::{PollFd, PollFlags, poll};
        loop {
            let need = if self.partial.len() < 4 {
                4
            } else {
                let size =
                    u32::from_be_bytes(self.partial[..4].try_into().map_err(|_| Error::Invalid)?)
                        as usize;
                valid((1..=MAX_FRAME).contains(&size))?;
                4 + size
            };
            if self.partial.len() == need {
                let mut bytes = std::mem::take(&mut self.partial);
                bytes.drain(..4);
                let envelope = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
                return Ok((envelope, bytes));
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or(Error::Timeout)?;
            let mut fds = [
                PollFd::new(self.control.as_fd(), PollFlags::POLLIN),
                PollFd::new(self.io.as_fd(), PollFlags::POLLIN),
            ];
            if poll(&mut fds, (left.as_millis() + 1) as u16).map_err(|_| Error::Stopped)? == 0 {
                return Err(Error::Timeout);
            }
            if fds[0].any().unwrap_or(false) {
                if self.control.read(&mut [0; 128])? == 0 {
                    return Err(Error::Stopped);
                }
                if !generating(store, id)? {
                    return Err(Error::Stale);
                }
                continue;
            }
            let mut buf = zeroize::Zeroizing::new([0; 4096]);
            let n = match self
                .io
                .read(&mut buf[..(need - self.partial.len()).min(4096)])
            {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                result => result?,
            };
            if n == 0 {
                return Err(Error::Eof);
            }
            self.partial.extend_from_slice(&buf[..n]);
        }
    }

    fn deliver(&mut self, job: &Job, store: &Store) -> Result<bool> {
        let bytes = zeroize::Zeroizing::new(serde_json::to_vec(job).map_err(|_| Error::Invalid)?);
        let frame = crate::transport::encode_frame(&bytes)?;
        let mut io = self.io.try_clone()?;
        let id = job.draft_id.clone();
        // Cancel and unbind commit on this same writer. Keep the final
        // check and first delivery in one turn, without taking a queue lock
        // or waiting for the host. A short write poisons the entire stream.
        enum Delivery {
            Revoked,
            Sent,
            Broken,
        }
        let delivery = store.db.call(move |db| {
            if Draft::get(db, &id)?.status != Status::Generating {
                return Ok(Delivery::Revoked);
            }
            if matches!(io.write(&frame), Ok(n) if n == frame.len()) {
                Ok(Delivery::Sent)
            } else {
                Ok(Delivery::Broken)
            }
        })?;
        match delivery {
            Delivery::Revoked => Ok(false),
            Delivery::Sent => Ok(true),
            Delivery::Broken => self.disable(),
        }
    }

    fn generate(&mut self, job: &Job, store: &Store, changes: &Changes) -> Result<()> {
        if self.disabled.load(Ordering::Acquire) {
            return Err(Error::Exhausted);
        }
        self.retired.retain(|_, until| Instant::now() < *until);
        if self.retired.len() >= 8 {
            return self.disable();
        }
        if !self.deliver(job, store)? {
            // Revoked before first delivery. There is no host job to retire.
            return Ok(());
        }
        // A terminal envelope removes the ID even on validation failure.
        self.retired
            .insert(job.draft_id.clone(), Instant::now() + RESPONSE);
        let mut discarded = 0;
        for _ in 0..LIMIT {
            let deadline = Instant::now() + RESPONSE;
            let answer: Answer = loop {
                let (env, bytes) = match self.frame(deadline, store, &job.draft_id) {
                    Ok(frame) => frame,
                    Err(Error::Stale) => return Err(Error::Stale),
                    Err(Error::Timeout) if !self.fallback && self.partial.is_empty() => {
                        return Err(Error::Exhausted);
                    }
                    Err(_) => return self.disable(),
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
                if discarded > LIMIT {
                    return self.disable();
                }
                if self.cancelled.contains(&env.draft_id) {
                    continue;
                }
                if self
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
fn generating(store: &Store, id: &DraftId) -> Result<bool> {
    let id = id.clone();
    store
        .db
        .call(move |db| Ok(Draft::get(db, &id)?.status == Status::Generating))
}
type Queue = Arc<Mutex<VecDeque<Job>>>;
impl Adapter {
    fn run(&mut self, queue: Queue, store: Store, listener: Changes) -> Result<()> {
        loop {
            let job = queue.lock().map_err(|_| Error::Stopped)?.pop_front();
            let Some(job) = job else {
                if self.control.read(&mut [0; 128])? == 0 {
                    return Ok(());
                }
                continue;
            };
            #[cfg(test)]
            races::dequeued(&job.prompt);
            let result = self.generate(&job, &store, &listener);
            if let Some(until) = self.retired.get_mut(&job.draft_id) {
                *until = Instant::now() + RESPONSE;
            }
            if let Err(e) = result {
                let id = job.draft_id.clone();
                // Resolve the race with step() and cancellation on the writer.
                // Never echo a cancel after a terminal envelope from the host.
                let cancelled = store.db.write(move |db| {
                    let mut row = Draft::get(db, &id)?;
                    if row.status == Status::Cancelled {
                        return Ok(true);
                    }
                    finish(db, &mut row, code(e))?;
                    Ok(row.status == Status::Cancelled)
                });
                if matches!(cancelled, Ok(true)) {
                    if self.retired.remove(&job.draft_id).is_some()
                        && send(
                            &mut self.io,
                            &serde_json::json!({"type":"cancel","draft_id":job.draft_id}),
                        )
                        .is_err()
                    {
                        let _ = self.disable::<()>();
                    }
                    if self.cancelled.len() == LIMIT {
                        self.cancelled.pop_front();
                    }
                    self.cancelled.push_back(job.draft_id);
                }
                listener.notify();
            }
        }
    }
}
pub(in crate::transport) struct Generator {
    input: Queue,
    offline: Option<Arc<AtomicBool>>,
    wake: UnixStream,
    worker: Option<thread::JoinHandle<()>>,
    changes: Changes,
}
impl Drop for Generator {
    fn drop(&mut self) {
        if let Ok(mut q) = self.input.lock() {
            q.clear();
        }
        let _ = self.wake.shutdown(std::net::Shutdown::Both);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
// SO_RCVTIMEO alone is per read. A partial handshake must not keep the
// application socket unavailable indefinitely.
fn handshake(io: &mut UnixStream) -> Result<bool> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut read = |mut dst: &mut [u8]| -> Result<()> {
        while !dst.is_empty() {
            io.set_read_timeout(Some(
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or(Error::Timeout)?,
            ))?;
            let n = io.read(dst)?;
            if n == 0 {
                return Err(Error::Eof);
            }
            dst = &mut dst[n..];
        }
        Ok(())
    };
    let mut header = [0; 4];
    read(&mut header)?;
    let len = u32::from_be_bytes(header) as usize;
    valid((1..=MAX_FRAME).contains(&len))?;
    let mut buf = vec![0; len];
    read(&mut buf)?;
    let mut ready: serde_json::Value = serde_json::from_slice(&buf).map_err(|_| Error::Invalid)?;
    let fallback = match ready
        .as_object_mut()
        .and_then(|o| o.remove("offline_fallback"))
    {
        None => false,
        Some(v) => v.as_bool().ok_or(Error::Invalid)?,
    };
    require(ready == serde_json::json!({"type":"ready","version":1}))?;
    Ok(fallback)
}
impl Generator {
    pub(in crate::transport) fn launch(
        mut io: UnixStream,
        store: Store,
        changes: Changes,
    ) -> Result<Option<Self>> {
        let Ok(fallback) = io.peer_addr().map_err(Error::from).and_then(|addr| {
            valid(addr.is_unnamed())?;
            handshake(&mut io)
        }) else {
            // Make failure visible to the host even before accepting RPCs.
            let _ = io.shutdown(std::net::Shutdown::Both);
            return Ok(None);
        };
        io.set_write_timeout(Some(Duration::from_secs(2)))?;
        // On Darwin a full socketpair can block send(MSG_DONTWAIT).
        // Set O_NONBLOCK on the shared file description after the bounded
        // handshake. Reads already poll the socket and the wake channel.
        io.set_nonblocking(true)?;
        let disabled = Arc::new(AtomicBool::new(false));
        let offline = fallback.then(|| disabled.clone());
        let (wake, control) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let input = Queue::default();
        let queue = input.clone();
        let listener = changes.clone();
        let worker = thread::Builder::new()
            .name("local-composer".into())
            .spawn(move || {
                let mut adapter = Adapter {
                    io,
                    control,
                    partial: Default::default(),
                    disabled,
                    fallback,
                    cancelled: VecDeque::new(),
                    retired: Default::default(),
                };
                let _ = adapter.run(queue, store, listener);
            })?;
        Ok(Some(Self {
            input,
            wake,
            worker: Some(worker),
            changes,
            offline,
        }))
    }
    fn signal(&self) -> bool {
        // WouldBlock means another wake is pending. Never wait for model I/O
        // on the command connection.
        match (&self.wake).write(&[1]) {
            Ok(1) => true,
            Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
            _ => false,
        }
    }
    pub(in crate::transport::wire) fn interrupt(&self, id: &DraftId) {
        if let Ok(mut q) = self.input.lock() {
            q.retain(|j| j.draft_id != *id);
        }
        self.signal();
    }
    pub(in crate::transport::wire) fn start(
        &self,
        store: &Store,
        request: ComposeDraftRequest,
    ) -> Result<A> {
        // Legacy v1 explicitly expects failure for queued AND future jobs.
        // Only opted-in, newly submitted prompts use the labelled template.
        if self
            .offline
            .as_ref()
            .is_some_and(|v| v.load(Ordering::Acquire))
        {
            return store.db.write(move |db| start(db, request, &Offline));
        }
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
        let accepted = {
            let mut q = self.input.lock().map_err(|_| Error::Stopped)?;
            if q.len() >= 4 {
                false
            } else {
                q.push_back(job);
                if self.signal() {
                    true
                } else {
                    q.pop_back();
                    false
                }
            }
        };
        if !accepted {
            let id = draft_id.clone();
            store.db.write(move |db| {
                finish(db, &mut Draft::get(db, &id)?, ErrorCode::BackendUnavailable)
            })?;
            self.changes.notify();
        }
        Ok(A::ComposeDraftStarted { draft_id })
    }
}
