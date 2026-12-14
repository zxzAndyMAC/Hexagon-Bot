//! Host-only CUA subscription. The query is a preview. Only the atomic first
//! stream event and its successors can request the native shortcut.
use crate::{
    Result, host, invalid, pair, unavailable,
    wire::{self, Cycle, End, Peer},
};
use hex_protocol::{
    ClientFrame, CommandRequest, ErrorCode, ProtocolError, QueryRequest, QueryResponse, RequestId,
    SafeU64, ServerFrame, StreamPayload, StreamTopic, SubscriptionId,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::{
    net::UnixStream,
    sync::oneshot,
    time::{Instant, sleep_until, timeout},
};

pub struct Lease {
    pub peer: Arc<Peer>,
    pub id: RequestId,
    pub cycle: Arc<Cycle>,
    cancelled: AtomicBool,
}
impl Lease {
    #[cfg(test)]
    pub fn test(peer: Arc<Peer>) -> Arc<Self> {
        Arc::new(Self {
            peer,
            id: "test-cycle".into(),
            cycle: Arc::new(Cycle::new()),
            cancelled: AtomicBool::new(false),
        })
    }
    pub fn active(&self) -> bool {
        self.peer.live() && self.cycle.active()
    }
    pub fn valid(&self) -> bool {
        self.active() && !self.cancelled.load(Ordering::Acquire)
    }
}

pub enum Action {
    Register(Arc<Lease>, oneshot::Sender<bool>),
    Release(Arc<Lease>),
    Warning(Arc<Lease>, &'static str),
}
pub type Driver = Arc<dyn Fn(Action) + Send + Sync>;

pub fn warning(id: RequestId, message: &'static str) -> ServerFrame {
    ServerFrame::Error {
        request_id: Some(id),
        subscription_id: None,
        error: ProtocolError::new(ErrorCode::CuaUnsupported, message),
    }
}

pub struct Feed {
    io: UnixStream,
    id: SubscriptionId,
    seq: SafeU64,
    active: bool,
}

async fn query(io: &mut UnixStream, query: QueryRequest, epoch: SafeU64) -> Result<()> {
    let id = RequestId::new(uuid::Uuid::now_v7().to_string());
    wire::send(
        io,
        &ClientFrame::Query {
            request_id: id.clone(),
            query: query.clone(),
        },
    )
    .await?;
    match wire::receive(io).await? {
        ServerFrame::QueryResult { request_id, result }
            if id == request_id && pair::query(&query, &result) =>
        {
            let echoed = match result {
                QueryResponse::CuaGlobalSnapshot { snapshot } => snapshot.instance_epoch,
                QueryResponse::ProtocolInfo { info, .. } => info.daemon_instance_epoch,
                _ => return Err(invalid()),
            };
            (echoed == epoch).then_some(()).ok_or_else(invalid)
        }
        ServerFrame::Error {
            request_id: Some(request_id),
            subscription_id: None,
            error,
        } if id == request_id => Err(error),
        _ => Err(invalid()),
    }
}

fn event(frame: ServerFrame, id: &SubscriptionId, epoch: SafeU64) -> Result<(SafeU64, bool)> {
    match frame {
        ServerFrame::StreamEvent {
            subscription_id,
            daemon_instance_epoch,
            seq,
            payload: StreamPayload::CuaGlobalStatus { snapshot },
        } if &subscription_id == id
            && daemon_instance_epoch == epoch
            && snapshot.instance_epoch == epoch
            && pair::local_snapshot(&snapshot) =>
        {
            Ok((seq, snapshot.active_run_count > 0))
        }
        _ => Err(invalid()),
    }
}

impl Feed {
    pub async fn open(mut io: UnixStream) -> Result<(SafeU64, Self)> {
        timeout(wire::LIMIT, async {
            let (_, epoch) = host::ping_on(&mut io).await?;
            query(&mut io, QueryRequest::CuaGlobalSnapshot, epoch).await?;
            query(&mut io, QueryRequest::ProtocolInfo, epoch).await?;
            let id = SubscriptionId::new(uuid::Uuid::now_v7().to_string());
            wire::send(
                &mut io,
                &ClientFrame::Subscribe {
                    subscription_id: id.clone(),
                    topic: StreamTopic::CuaGlobalStatus,
                    since_seq: None,
                },
            )
            .await?;
            let (seq, active) = event(wire::receive(&mut io).await?, &id, epoch)?;
            Ok((
                epoch,
                Self {
                    io,
                    id,
                    seq,
                    active,
                },
            ))
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub async fn follow(self, peer: Arc<Peer>, driver: Driver) {
        let Self {
            io,
            id,
            seq,
            active,
        } = self;
        let mut state = Monitor {
            peer,
            id,
            seq,
            driver,
            lease: None,
            registration: None,
            command: None,
            deadline: None,
        };
        state.update(active);
        let (mut reader, writer) = io.into_split();
        // Never cancel a partially-read length prefix when AppKit responds.
        // Each readiness write is a single small frame. Fail closed on a
        // short/backpressured write rather than stall reception or replay it.
        let result: Result<()> = async {
            loop {
                let read = wire::receive(&mut reader);
                tokio::pin!(read);
                loop {
                    let registered = tokio::select! {
                        biased;
                        _ = state.peer.ended() => return Ok(()),
                        frame = &mut read => {
                            state.receive(frame?)?;
                            break;
                        }
                        registered = registration(&mut state.registration) => registered,
                        _ = deadline(state.deadline) => {
                            if state.registration.is_none() {
                                return Err(unavailable());
                            }
                            // An unresponsive main thread cannot attest readiness.
                            false
                        }
                    };
                    state.registration = None;
                    let bytes = wire::encode(&state.ack(registered)?)?;
                    // A negative ACK deliberately follows local deactivation.
                    let cycle = state
                        .lease
                        .as_ref()
                        .filter(|_| registered)
                        .map(|lease| lease.cycle.as_ref());
                    if state
                        .peer
                        .try_live_write(cycle, || writer.try_write(&bytes))
                        .and_then(std::result::Result::ok)
                        != Some(bytes.len())
                    {
                        return Err(unavailable());
                    }
                    state.deadline = Some(Instant::now() + wire::LIMIT);
                }
            }
        }
        .await;
        let mut unconfirmed = None;
        if result.is_err() && state.peer.live() {
            state.peer.end(End::Lost);
            if state.deadline.is_some()
                && !matches!(
                    state.command,
                    Some(CommandRequest::AckCuaShortcutReady {
                        registered: false,
                        ..
                    })
                )
            {
                unconfirmed = state.lease.clone();
            }
        }
        state.cancel();
        if let Some(lease) = unconfirmed {
            (state.driver)(Action::Warning(lease, "Shortcut monitor lost confirmation"));
        }
    }
}

async fn registration(rx: &mut Option<oneshot::Receiver<bool>>) -> bool {
    match rx {
        Some(rx) => rx.await.unwrap_or(false),
        None => std::future::pending().await,
    }
}

async fn deadline(end: Option<Instant>) {
    match end {
        Some(end) => sleep_until(end).await,
        None => std::future::pending().await,
    }
}

struct Monitor {
    peer: Arc<Peer>,
    id: SubscriptionId,
    seq: SafeU64,
    driver: Driver,
    lease: Option<Arc<Lease>>,
    registration: Option<oneshot::Receiver<bool>>,
    command: Option<CommandRequest>,
    deadline: Option<Instant>,
}

impl Monitor {
    fn cancel(&mut self) {
        if let Some(lease) = self.lease.take()
            && lease.cycle.retire()
        {
            (self.driver)(Action::Release(lease));
        }
        self.deadline = None;
        self.registration = None;
        self.command = None;
    }

    fn update(&mut self, active: bool) {
        if !active {
            self.cancel();
            return;
        }
        // A newer active request supersedes the old callback, but the key
        // remains installed during a continuous period of activity.
        let cycle = if let Some(old) = self.lease.take()
            && old.active()
        {
            old.cancelled.store(true, Ordering::Release);
            old.cycle.clone()
        } else {
            Arc::new(Cycle::new())
        };
        let lease = Arc::new(Lease {
            cycle,
            peer: self.peer.clone(),
            id: RequestId::new(format!("{}:{}", self.id, self.seq.get())),
            cancelled: AtomicBool::new(false),
        });
        let (tx, rx) = oneshot::channel();
        self.lease = Some(lease.clone());
        self.command = None;
        self.registration = Some(rx);
        self.deadline = Some(Instant::now() + wire::LIMIT);
        (self.driver)(Action::Register(lease, tx));
    }

    fn ack(&mut self, registered: bool) -> Result<ClientFrame> {
        let lease = self
            .lease
            .as_ref()
            .filter(|lease| lease.valid())
            .ok_or_else(unavailable)?;
        let command = CommandRequest::AckCuaShortcutReady {
            instance_epoch: self.peer.epoch,
            request_id: lease.id.as_str().to_owned(),
            registered,
        };
        self.command = Some(command.clone());
        if !registered {
            lease.cycle.retire();
            (self.driver)(Action::Warning(
                lease.clone(),
                "Global shortcut registration failed",
            ));
            (self.driver)(Action::Release(lease.clone()));
        }
        Ok(ClientFrame::Command {
            request_id: lease.id.clone(),
            command,
        })
    }

    fn receive(&mut self, frame: ServerFrame) -> Result<()> {
        if !self.peer.live() {
            return Err(unavailable());
        }
        match frame {
            ServerFrame::StreamEvent { .. } => {
                let (seq, active) = event(frame, &self.id, self.peer.epoch)?;
                if seq > self.seq {
                    self.seq = seq;
                    self.update(active);
                }
            }
            ServerFrame::CommandAck { request_id, result } => {
                if self.stale(&request_id) {
                    return Ok(());
                }
                if !self.lease.as_ref().is_some_and(|l| l.id == request_id)
                    || !self
                        .command
                        .as_ref()
                        .is_some_and(|c| pair::command(c, &result))
                {
                    return Err(invalid());
                }
                self.deadline = None;
            }
            ServerFrame::Error {
                request_id: Some(id),
                subscription_id: None,
                ..
            } if self.stale(&id) => {}
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn stale(&self, id: &RequestId) -> bool {
        id.as_str().rsplit_once(':').is_some_and(|(prefix, seq)| {
            prefix == self.id.as_str() && seq.parse::<u64>().is_ok_and(|n| n < self.seq.get())
        })
    }
}
