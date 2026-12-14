use crate::{
    Result,
    host::Host,
    invalid, unavailable,
    wire::{self, Peer},
};
use hex_protocol::{
    ClientFrame, ComposeDraftStreamEvent, ErrorCode, ProtocolError, PtyStreamEvent, SafeU64,
    ServerFrame, StreamDeltaEvent, StreamPayload, StreamTopic, SubscriptionId,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::UnixStream,
    sync::{Mutex, oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

pub trait Source: Send + Sync + 'static {
    fn peer(&self) -> impl Future<Output = Result<Arc<Peer>>> + Send;
}
impl Source for Host {
    async fn peer(&self) -> Result<Arc<Peer>> {
        self.bound().await
    }
}

#[cfg(test)]
type Emit = Arc<dyn Fn(&ServerFrame) -> Result<()> + Send + Sync>;
pub type Receipt = tokio::sync::mpsc::Receiver<bool>;
type Submit = Arc<dyn Fn(&ServerFrame) -> Result<Option<Receipt>> + Send + Sync>;

#[derive(Default)]
pub struct Streams(Arc<Mutex<Registry>>);

#[derive(Default)]
struct Registry {
    active: BTreeMap<SubscriptionId, Active>,
    retired: BTreeSet<SubscriptionId>,
    closed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Live,
    DeliveringError,
    Done,
    Retired,
}

struct Active {
    peer: Arc<Peer>,
    topic: StreamTopic,
    anonymous: bool,
    since: Option<SafeU64>,
    phase: watch::Receiver<Phase>,
    cancel: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

// Only the task for this generation can signal completion. Waiters never
// remove an entry by ID after releasing the registry lock.
async fn finished(mut phase: watch::Receiver<Phase>) -> Result<()> {
    phase
        .wait_for(|p| matches!(p, Phase::Done | Phase::Retired))
        .await
        .map(|_| ())
        .map_err(|_| unavailable())
}

impl Streams {
    #[cfg(test)]
    pub async fn subscribe(
        &self,
        host: Arc<impl Source>,
        emit: Emit,
        topic: Option<StreamTopic>,
        since: Option<SafeU64>,
        id: Option<SubscriptionId>,
    ) -> Result<SubscriptionId> {
        self.subscribe_with_receipt(
            host,
            Arc::new(move |frame| emit(frame).map(|()| None)),
            topic,
            since,
            id,
        )
        .await
    }

    pub async fn subscribe_with_receipt(
        &self,
        host: Arc<impl Source>,
        emit: Submit,
        topic: Option<StreamTopic>,
        since: Option<SafeU64>,
        id: Option<SubscriptionId>,
    ) -> Result<SubscriptionId> {
        let topic = topic.unwrap_or(StreamTopic::UsageMicroCard);
        let anonymous = id.is_none();
        let id = id.unwrap_or_else(|| SubscriptionId::new(uuid::Uuid::now_v7().to_string()));
        if id.as_str().is_empty() {
            return Err(invalid());
        }
        // Capture once, before any ID barrier. Never migrate a waiting caller.
        let peer = host.peer().await?;
        loop {
            let mut registry = self.0.lock().await;
            if registry.closed || !peer.live() {
                return Err(unavailable());
            }
            if registry.retired.contains(&id) {
                return Err(conflict());
            }
            let map = &mut registry.active;
            let existing = if anonymous {
                map.iter().find(|(_, a)| a.anonymous && a.topic == topic)
            } else {
                map.get_key_value(&id)
            };
            if let Some((key, active)) = existing {
                if !Arc::ptr_eq(&peer, &active.peer)
                    || active.cancel.is_none()
                    || *active.phase.borrow() != Phase::Live
                {
                    let phase = active.phase.clone();
                    drop(registry);
                    finished(phase).await?;
                    continue;
                }
                return if active.topic == topic && active.since == since {
                    Ok(key.clone())
                } else {
                    Err(conflict())
                };
            }
            if map.len() >= 12 {
                return Err(crate::busy());
            }
            let (cancel, rx) = oneshot::channel();
            let (progress, phase) = watch::channel(Phase::Live);
            let stream = Subscription {
                id: id.clone(),
                topic: topic.clone(),
                cursor: since,
                emit,
            };
            let bound = peer.clone();
            let weak = Arc::downgrade(&self.0);
            let key = id.clone();
            let task = tokio::spawn(async move {
                let end = stream.run(&bound, rx, &progress).await;
                // Remove only this task, after its synchronous terminal emit.
                // The notification and registry update share one lock so a
                // woken waiter cannot reuse an ID before retirement.
                if let Some(registry) = weak.upgrade() {
                    let mut registry = registry.lock().await;
                    if registry
                        .active
                        .get(&key)
                        .is_some_and(|a| a.task.id() == tokio::task::id())
                    {
                        registry.active.remove(&key);
                        if end == Phase::Retired {
                            registry.retired.insert(key);
                        }
                    }
                    progress.send_replace(end);
                } else {
                    progress.send_replace(end);
                }
            });
            map.insert(
                id.clone(),
                Active {
                    peer,
                    topic,
                    anonymous,
                    since,
                    phase,
                    cancel: Some(cancel),
                    task,
                },
            );
            return Ok(id);
        }
    }

    #[cfg(test)]
    pub async fn retired(&self, id: &SubscriptionId) -> bool {
        let registry = self.0.lock().await;
        !registry.active.contains_key(id) && registry.retired.contains(id)
    }

    pub async fn unsubscribe(&self, id: Option<SubscriptionId>) -> Result<()> {
        let phase = {
            let mut registry = self.0.lock().await;
            let map = &mut registry.active;
            let active = match id {
                Some(key) => map.get_mut(&key),
                None => map
                    .values_mut()
                    .find(|a| a.anonymous && a.topic == StreamTopic::UsageMicroCard),
            };
            let Some(active) = active else { return Ok(()) };
            // A late unsubscribe cannot convert a lost generation into a
            // normal cancellation and permit reuse of its retired ID.
            if active.peer.live()
                && let Some(cancel) = active.cancel.take()
            {
                let _ = cancel.send(());
            }
            active.phase.clone()
        };
        finished(phase).await
    }

    pub async fn close(&self) {
        let tasks = {
            let mut registry = self.0.lock().await;
            registry.closed = true;
            std::mem::take(&mut registry.active)
        };
        for active in tasks.values() {
            active.task.abort();
        }
        for active in tasks.into_values() {
            let _ = active.task.await;
        }
    }
}

fn conflict() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::Conflict,
        "Subscription ID retired or topic/initial cursor conflicts",
    )
}

struct Subscription {
    id: SubscriptionId,
    topic: StreamTopic,
    cursor: Option<SafeU64>,
    emit: Submit,
}

impl Subscription {
    async fn open(&self, peer: &Peer) -> Result<UnixStream> {
        let io = peer.connect().await?;
        if !peer.live() {
            return Err(unavailable());
        }
        peer.send(
            &io,
            &ClientFrame::Subscribe {
                subscription_id: self.id.clone(),
                topic: self.topic.clone(),
                since_seq: self.cursor,
            },
        )
        .await?;
        Ok(io)
    }

    async fn run(
        mut self,
        peer: &Peer,
        mut cancel: oneshot::Receiver<()>,
        progress: &watch::Sender<Phase>,
    ) -> Phase {
        let terminal = tokio::select! {
            biased;
            _ = &mut cancel => return Phase::Done,
            _ = peer.ended() => Err(unavailable()),
            result = self.open(peer) => match peer.transport(result) {
                Ok(mut io) => tokio::select! {
                    biased;
                    _ = &mut cancel => {
                        let frame = ClientFrame::Unsubscribe{subscription_id:self.id.clone()};
                        let _ = timeout(Duration::from_millis(150),peer.send(&io,&frame)).await;
                        return Phase::Done;
                    }
                    _ = peer.ended() => Err(unavailable()),
                    response = self.pump(&mut io,peer) => response,
                },
                Err(e) => Err(e),
            }
        };
        // A daemon resync is terminal only for this ID. On transport loss every
        // live subscriber independently sends one local notification, never a
        // fabricated head sequence. Keep the existing synchronous emit barrier.
        progress.send_replace(Phase::DeliveringError);
        let (frame, phase) = if !peer.live() {
            if peer.ended().await == wire::End::Shutdown {
                return Phase::Done;
            }
            (self.error(unavailable()), Phase::Retired)
        } else {
            match terminal {
                Ok(resync) => (resync, Phase::Retired),
                Err(e) if e.code == ErrorCode::BackendUnavailable => {
                    (self.error(e), Phase::Retired)
                }
                Err(e) => (self.error(e), Phase::Done),
            }
        };
        if (self.emit)(&frame).is_err() {
            Phase::Retired
        } else {
            phase
        }
    }

    fn error(&self, error: ProtocolError) -> ServerFrame {
        ServerFrame::Error {
            request_id: None,
            subscription_id: Some(self.id.clone()),
            error,
        }
    }

    async fn pump(&mut self, io: &mut UnixStream, peer: &Peer) -> Result<ServerFrame> {
        loop {
            let frame = peer.transport(wire::receive(io).await)?;
            match &frame {
                ServerFrame::StreamEvent {
                    subscription_id,
                    daemon_instance_epoch,
                    seq,
                    payload,
                } => {
                    peer.check_epoch(*daemon_instance_epoch)?;
                    if let StreamPayload::CuaGlobalStatus { snapshot } = payload {
                        peer.check_epoch(snapshot.instance_epoch)?;
                    }
                    if subscription_id != &self.id || !matches_topic(&self.topic, payload, *seq) {
                        return Err(invalid());
                    }
                    if self.cursor.is_some_and(|last| *seq <= last) {
                        continue;
                    }
                    // W15-W2A: snapshots may skip revisions. A gap in a PTY
                    // log would silently lose output. Only the daemon can
                    // provide a ResyncRequired head, never infer one here.
                    if matches!(payload, StreamPayload::PtyOutput { .. })
                        && self
                            .cursor
                            .is_some_and(|last| last.checked_add(1) != Some(*seq))
                    {
                        return Err(invalid());
                    }
                    // One outstanding evaluation per paced stream. Await off
                    // AppKit, inside the cancellation and generation barriers.
                    if let Some(mut receipt) = (self.emit)(&frame).map_err(|_| unavailable())?
                        && !matches!(timeout(wire::LIMIT, receipt.recv()).await, Ok(Some(true)))
                    {
                        return Err(unavailable());
                    }
                    self.cursor = Some(*seq);
                }
                ServerFrame::ResyncRequired {
                    subscription_id, ..
                } if subscription_id == &self.id => return Ok(frame),
                ServerFrame::Error {
                    request_id: None,
                    subscription_id: Some(id),
                    error,
                } if id == &self.id => return Err(error.clone()),
                _ => return Err(invalid()),
            }
        }
    }
}

fn matches_topic(topic: &StreamTopic, payload: &StreamPayload, seq: SafeU64) -> bool {
    use ComposeDraftStreamEvent::*;
    use StreamDeltaEvent::*;
    match (topic, payload) {
        (StreamTopic::UsageMicroCard, StreamPayload::UsageMicroCard { .. })
        | (StreamTopic::BackendStatus, StreamPayload::BackendUpdated { .. }) => true,
        (StreamTopic::BrowserStatus { session_id }, StreamPayload::BrowserStatus { event }) => {
            session_id == &event.session_id
                && event
                    .latest_frame
                    .as_ref()
                    .is_none_or(|f| session_id == &f.frame_id.session_id)
        }
        (StreamTopic::PtyOutput { pty_session_id: id }, StreamPayload::PtyOutput { event }) => {
            let (owner, inner) = match event {
                PtyStreamEvent::OutputChunk {
                    pty_session_id,
                    seq,
                    ..
                }
                | PtyStreamEvent::Exited {
                    pty_session_id,
                    seq,
                    ..
                } => (pty_session_id, *seq),
                PtyStreamEvent::Osc7501 { event, seq } => (&event.pty_session_id, *seq),
            };
            id == owner && seq == inner
        }
        (StreamTopic::CuaGlobalStatus, StreamPayload::CuaGlobalStatus { snapshot }) => {
            crate::pair::local_snapshot(snapshot)
        }
        (StreamTopic::CuaStatus { session_id }, StreamPayload::CuaUpdated { snapshot }) => {
            snapshot.host_id.is_local()
                && session_id
                    .as_ref()
                    .is_none_or(|id| id == &snapshot.session_id)
        }
        (StreamTopic::ComposeDraft { draft_id: id }, StreamPayload::ComposeDraft { event }) => {
            match event {
                DraftDelta {
                    draft_id,
                    partial: draft,
                    ..
                }
                | DraftReady {
                    draft_id, draft, ..
                } => id == draft_id && id == &draft.draft_id,
                DraftFailed { draft_id, .. } => id == draft_id,
            }
        }
        (
            StreamTopic::SessionTimeline { session_id: id },
            StreamPayload::SessionDelta { delta },
        ) => match delta {
            TurnStarted { session_id, .. }
            | TextDelta { session_id, .. }
            | ReasoningDelta { session_id, .. }
            | ToolEvent { session_id, .. }
            | TurnCompleted { session_id, .. }
            | TurnFailed { session_id, .. }
            | TurnCancelled { session_id, .. } => id == session_id,
            Switchover { trace, .. } => id == &trace.session_id,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex_protocol::{AssemblyDraft, ComposeDraftKind};
    use tokio::io::AsyncWriteExt;

    fn draft_event(ready: bool, outer: &str, inner: &str, n: u32) -> ServerFrame {
        let draft = AssemblyDraft {
            draft_id: inner.into(),
            kind: ComposeDraftKind::Bot,
            bots: vec![],
            group: None,
            rationale: String::new(),
            ready_backend_count: 1,
            complete: ready,
        };
        let event = if ready {
            ComposeDraftStreamEvent::DraftReady {
                draft_id: outer.into(),
                seq: n.into(),
                draft,
            }
        } else {
            ComposeDraftStreamEvent::DraftDelta {
                draft_id: outer.into(),
                seq: n.into(),
                partial: draft,
            }
        };
        ServerFrame::StreamEvent {
            subscription_id: "sub".into(),
            daemon_instance_epoch: SafeU64::ZERO,
            seq: n.into(),
            payload: StreamPayload::ComposeDraft { event },
        }
    }

    #[tokio::test]
    async fn mismatched_draft_never_reaches_emitter_or_advances_cursor() -> std::io::Result<()> {
        for ready in [false, true] {
            for (outer, inner) in [
                ("requested", "other"),
                ("other", "requested"),
                ("other", "other"),
            ] {
                let (tx, mut rx) = tokio::sync::mpsc::channel(2);
                let mut stream = Subscription {
                    id: "sub".into(),
                    topic: StreamTopic::ComposeDraft {
                        draft_id: "requested".into(),
                    },
                    cursor: None,
                    emit: Arc::new(move |f| {
                        tx.try_send(f.clone())
                            .map(|()| None)
                            .map_err(|_| unavailable())
                    }),
                };
                let (mut client, mut server) = UnixStream::pair()?;
                let valid = draft_event(ready, "requested", "requested", 1);
                let invalid = draft_event(ready, outer, inner, 2);
                for frame in [&valid, &invalid] {
                    server
                        .write_all(
                            &wire::encode(frame)
                                .map_err(|_| std::io::Error::other("encode draft"))?,
                        )
                        .await?;
                }
                server.shutdown().await?;
                let peer = Peer::new(Default::default(), 0, zeroize::Zeroizing::new([0; 32]));
                assert_eq!(
                    stream.pump(&mut client, &peer).await.err().map(|e| e.code),
                    Some(ErrorCode::InvalidFrame)
                );
                assert_eq!(stream.cursor, Some(1.into()));
                assert_eq!(rx.try_recv(), Ok(valid));
                assert!(rx.try_recv().is_err());
            }
        }
        Ok(())
    }
}
