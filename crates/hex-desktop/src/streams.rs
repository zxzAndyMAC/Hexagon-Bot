use crate::{
    Result,
    host::Host,
    invalid, unavailable,
    wire::{self, Peer},
};
use hex_protocol::{
    ClientFrame, ComposeDraftStreamEvent, ErrorCode, ProtocolError, SafeU64, ServerFrame,
    StreamDeltaEvent, StreamPayload, StreamTopic, SubscriptionId,
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{
    net::UnixStream,
    sync::{Mutex, oneshot, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};

pub trait Source: Send + Sync + 'static {
    fn peer(&self) -> impl Future<Output = Result<Arc<Peer>>> + Send;
}
impl Source for Host {
    async fn peer(&self) -> Result<Arc<Peer>> {
        self.peer().await
    }
}

type Emit = Arc<dyn Fn(&ServerFrame) -> Result<()> + Send + Sync>;

#[derive(Default)]
pub struct Streams(Mutex<Registry>);

#[derive(Default)]
struct Registry {
    active: BTreeMap<SubscriptionId, Active>,
    closed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Live,
    DeliveringError,
    Done,
}

struct Active {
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
        .wait_for(|p| *p == Phase::Done)
        .await
        .map(|_| ())
        .map_err(|_| unavailable())
}

impl Streams {
    pub async fn subscribe(
        &self,
        host: Arc<impl Source>,
        emit: Emit,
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
        loop {
            let mut registry = self.0.lock().await;
            if registry.closed {
                return Err(unavailable());
            }
            let map = &mut registry.active;
            map.retain(|_, a| !a.task.is_finished() && *a.phase.borrow() != Phase::Done);
            let existing = if anonymous {
                map.iter().find(|(_, a)| a.anonymous && a.topic == topic)
            } else {
                map.get_key_value(&id)
            };
            if let Some((key, active)) = existing {
                if active.cancel.is_none() || *active.phase.borrow() != Phase::Live {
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
            let task = tokio::spawn(async move {
                stream.run(host, rx, &progress).await;
                progress.send_replace(Phase::Done);
            });
            map.insert(
                id.clone(),
                Active {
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
            if let Some(cancel) = active.cancel.take() {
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
        "Active subscription topic or initial cursor differs",
    )
}

struct Subscription {
    id: SubscriptionId,
    topic: StreamTopic,
    cursor: Option<SafeU64>,
    emit: Emit,
}

impl Subscription {
    async fn open(&self, source: &impl Source) -> Result<UnixStream> {
        let mut io = source.peer().await?.connect().await?;
        wire::send(
            &mut io,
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
        host: Arc<impl Source>,
        mut cancel: oneshot::Receiver<()>,
        progress: &watch::Sender<Phase>,
    ) {
        let mut failures = 0;
        loop {
            let before = self.cursor;
            let error = tokio::select! {
                biased;
                _ = &mut cancel => return,
                result = self.open(host.as_ref()) => match result {
                    Ok(mut io) => tokio::select! {
                        biased;
                        _ = &mut cancel => {
                            let frame = ClientFrame::Unsubscribe{subscription_id:self.id.clone()};
                            let _ = timeout(Duration::from_millis(150),wire::send(&mut io,&frame)).await;
                            return;
                        }
                        e = self.pump(&mut io) => e,
                    },
                    Err(e) => e,
                }
            };
            if self.cursor != before {
                failures = 0;
            }
            if error.code != ErrorCode::BackendUnavailable || failures >= 6 {
                // Fence reuse through the synchronous host emit, never a JS acknowledgement.
                progress.send_replace(Phase::DeliveringError);
                let _ = (self.emit)(&ServerFrame::Error {
                    request_id: None,
                    subscription_id: Some(self.id),
                    error,
                });
                return;
            }
            tokio::select! {
                _ = &mut cancel => return,
                _ = sleep(Duration::from_millis(50 << failures)) => failures += 1,
            }
        }
    }

    async fn pump(&mut self, io: &mut UnixStream) -> ProtocolError {
        loop {
            let frame = match wire::receive(io).await {
                Ok(frame) => frame,
                Err(e) => return e,
            };
            match &frame {
                ServerFrame::StreamEvent {
                    subscription_id,
                    seq,
                    payload,
                    ..
                } if subscription_id == &self.id && matches_topic(&self.topic, payload) => {
                    if self.cursor.is_some_and(|last| *seq <= last) {
                        continue;
                    }
                    if let Err(e) = (self.emit)(&frame) {
                        return e;
                    }
                    self.cursor = Some(*seq);
                }
                ServerFrame::Error {
                    request_id: None,
                    subscription_id: Some(id),
                    error,
                } if id == &self.id => return error.clone(),
                _ => return invalid(),
            }
        }
    }
}

fn matches_topic(topic: &StreamTopic, payload: &StreamPayload) -> bool {
    use ComposeDraftStreamEvent::*;
    use StreamDeltaEvent::*;
    match (topic, payload) {
        (StreamTopic::UsageMicroCard, StreamPayload::UsageMicroCard { .. })
        | (StreamTopic::BackendStatus, StreamPayload::BackendUpdated { .. }) => true,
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
                    emit: Arc::new(move |f| tx.try_send(f.clone()).map_err(|_| unavailable())),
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
                assert_eq!(stream.pump(&mut client).await.code, ErrorCode::InvalidFrame);
                assert_eq!(stream.cursor, Some(1.into()));
                assert_eq!(rx.try_recv(), Ok(valid));
                assert!(rx.try_recv().is_err());
            }
        }
        Ok(())
    }
}
