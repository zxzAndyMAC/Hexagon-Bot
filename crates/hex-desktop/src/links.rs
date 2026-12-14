//! Bounded persistent RPC sockets, scoped to one authenticated generation.
//! One in-flight frame per socket. No retry after a cancelled/partial exchange.
use crate::{
    Result, busy, unavailable,
    wire::{End, Peer},
};
use hex_protocol::{ClientFrame, CommandRequest as C, GuideAction as G, QueryRequest as Q};
use tokio::{
    io::AsyncReadExt,
    net::UnixStream,
    sync::{Mutex, MutexGuard, oneshot},
};

type Idle = oneshot::Sender<oneshot::Sender<UnixStream>>;
type Slot = Mutex<Option<Idle>>;

#[derive(Default)]
pub struct Links {
    reads: [Slot; 5],
    writes: [Slot; 5],
    cancel: Slot,
    onboarding: Slot,
    workspace: Slot,
    status: Slot,
}

impl Links {
    fn pool(&self, frame: &ClientFrame) -> &[Slot] {
        match frame {
            ClientFrame::Command {
                command: C::CancelComposerDraft { .. },
                ..
            } => std::slice::from_ref(&self.cancel),
            ClientFrame::Command {
                command: C::BindWorkspacePath { .. },
                ..
            } => std::slice::from_ref(&self.workspace),
            ClientFrame::Query {
                query: Q::ListBackends { .. },
                ..
            }
            | ClientFrame::Command {
                command:
                    C::BindBackendCredential { .. }
                    | C::GuideBackend {
                        action: G::StartPtyLogin | G::OpenKeychainPrompt { .. },
                        ..
                    },
                ..
            } => std::slice::from_ref(&self.onboarding),
            ClientFrame::Query { .. } => &self.reads,
            ClientFrame::Ping { .. } => std::slice::from_ref(&self.status),
            _ => &self.writes,
        }
    }
}

pub struct Lease<'a> {
    guard: Guard<'a>,
    pub io: UnixStream,
}

struct Guard<'a> {
    slot: MutexGuard<'a, Option<Idle>>,
    peer: &'a Peer,
}

impl Peer {
    pub async fn lease(&self, frame: &ClientFrame) -> Result<Lease<'_>> {
        self.checkout(self.links.pool(frame), false).await
    }
    pub(crate) async fn guide_link(&self) -> Result<Lease<'_>> {
        self.checkout(std::slice::from_ref(&self.links.onboarding), true)
            .await
    }
    async fn checkout<'a>(&'a self, pool: &'a [Slot], existing: bool) -> Result<Lease<'a>> {
        if !self.live() {
            return Err(unavailable());
        }
        let slot = pool
            .iter()
            .find_map(|s| s.try_lock().ok())
            .ok_or_else(busy)?;
        if existing && slot.is_none() {
            return Err(unavailable());
        }
        let mut guard = Guard { slot, peer: self };
        let io = if let Some(take) = guard.slot.take() {
            let (tx, rx) = oneshot::channel();
            take.send(tx).map_err(|_| unavailable())?;
            rx.await.map_err(|_| unavailable())?
        } else {
            self.transport(self.connect().await)?
        };
        self.live()
            .then_some(Lease { guard, io })
            .ok_or_else(unavailable)
    }
}

impl Lease<'_> {
    // While parked, EOF or unsolicited bytes revoke the generation even
    // without another invocation. No idle Ping or reconnect in this task.
    pub fn park(mut self) {
        let (tx, rx) = oneshot::channel::<oneshot::Sender<UnixStream>>();
        *self.guard.slot = Some(tx);
        let ended = self.guard.peer.ended.clone();
        let mut stop = ended.subscribe();
        let mut io = self.io;
        drop(tokio::spawn(async move {
            tokio::select! {
                biased;
                _=stop.wait_for(Option::is_some)=>return,
                _=io.read_u8()=>(),
                take=rx=>match take {
                    Err(_)=>return,
                    Ok(destination)=>if destination.send(io).is_ok(){return;},
                }
            }
            ended.send_if_modified(|why| {
                if why.is_some() {
                    return false;
                }
                *why = Some(End::Lost);
                true
            });
        }));
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if self.slot.is_none() {
            self.peer.end(End::Lost);
        }
    }
}
