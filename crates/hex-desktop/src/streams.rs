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
    sync::{Mutex, oneshot},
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
pub struct Streams(Mutex<BTreeMap<SubscriptionId, Active>>);

struct Active {
    topic: StreamTopic,
    default: bool,
    cancel: oneshot::Sender<()>,
    task: JoinHandle<()>,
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
        let mut map = self.0.lock().await;
        map.retain(|_, active| !active.task.is_finished());
        let topic = topic.unwrap_or(StreamTopic::UsageMicroCard);
        let default = id.is_none() && topic == StreamTopic::UsageMicroCard;
        if default && let Some((key, _)) = map.iter().find(|(_, a)| a.default) {
            return Ok(key.clone());
        }
        let id = id.unwrap_or_else(|| SubscriptionId::new(uuid::Uuid::now_v7().to_string()));
        if id.as_str().is_empty() {
            return Err(invalid());
        }
        if let Some(active) = map.get(&id) {
            return if active.topic == topic {
                Ok(id)
            } else {
                Err(ProtocolError::new(
                    ErrorCode::Conflict,
                    "Subscription ID already active on another topic",
                ))
            };
        }
        if map.len() >= 12 {
            return Err(crate::busy());
        }
        let (cancel, rx) = oneshot::channel();
        let stream = Subscription {
            id: id.clone(),
            topic: topic.clone(),
            cursor: since,
            emit,
        };
        let task = tokio::spawn(stream.run(host, rx));
        map.insert(
            id.clone(),
            Active {
                topic,
                default,
                cancel,
                task,
            },
        );
        Ok(id)
    }

    pub async fn unsubscribe(&self, id: Option<SubscriptionId>) -> Result<()> {
        let mut map = self.0.lock().await;
        let key = id.or_else(|| map.iter().find(|(_, a)| a.default).map(|(k, _)| k.clone()));
        // Fence reuse of the ID until the previous emitter is gone.
        if let Some(id) = key
            && let Some(active) = map.remove(&id)
        {
            let _ = active.cancel.send(());
            active.task.await.map_err(|_| unavailable())?;
        }
        Ok(())
    }

    pub async fn close(&self) {
        let mut map = self.0.lock().await;
        for (_, active) in std::mem::take(&mut *map) {
            active.task.abort();
            let _ = active.task.await;
        }
    }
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

    async fn run(mut self, host: Arc<impl Source>, mut cancel: oneshot::Receiver<()>) {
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
            session_id
                .as_ref()
                .is_none_or(|id| id == &snapshot.session_id)
        }
        (StreamTopic::ComposeDraft { draft_id: id }, StreamPayload::ComposeDraft { event }) => {
            match event {
                DraftDelta { draft_id, .. }
                | DraftReady { draft_id, .. }
                | DraftFailed { draft_id, .. } => id == draft_id,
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
