//! Bounded persistent RPC sockets, scoped to one authenticated generation.
//! One in-flight frame per socket. No retry after a cancelled/partial exchange.
use crate::{
    Result, busy, unavailable,
    wire::{self, End, Peer},
};
use hex_protocol::{ClientFrame, CommandRequest as C, GuideAction as G, QueryRequest as Q};
use std::{sync::Arc, time::Duration};

/// Extended private UDS timeout for Stage 1 `StageDroppedImport` (`15s`).
pub(crate) const DROP_STAGE_LIMIT: Duration = Duration::from_secs(15);
/// Extended private UDS timeout for Stage 2 `CommitDroppedImport` (`120s`, streaming up to 256 MiB).
pub(crate) const DROP_COMMIT_LIMIT: Duration = Duration::from_secs(120);
use tokio::{
    io::AsyncReadExt,
    net::UnixStream,
    sync::{Mutex, MutexGuard, OwnedSemaphorePermit, Semaphore, SemaphorePermit, oneshot},
};

// A parked socket can outlive a cancelled checkout. The second owner stays
// with the descriptor (including in the oneshot) until the descriptor drops.
type Idle = oneshot::Sender<oneshot::Sender<(UnixStream, Arc<()>, OwnedSemaphorePermit)>>;
type Slot = Mutex<Entry>;

#[derive(Default)]
struct Entry {
    idle: Option<Idle>,
    owner: Arc<()>,
}

impl Entry {
    fn available(&mut self) -> bool {
        self.idle.is_some() || Arc::get_mut(&mut self.owner).is_some()
    }
}

const READ_SOCKETS: usize = 5;

pub struct Links {
    // Three more sockets are reserved for the monitor and both emergency stops.
    sockets: Arc<Semaphore>,
    pub(crate) yield_stream: tokio::sync::Notify,
    reads: [Slot; READ_SOCKETS],
    readers: Semaphore,
    writes: [Slot; 5],
    cancel: Slot,
    onboarding: Slot,
    pub(crate) guide_owner: Mutex<()>,
    workspace: Slot,
    status: Slot,
}

impl Default for Links {
    fn default() -> Self {
        Self {
            sockets: Arc::new(Semaphore::new(26)),
            yield_stream: Default::default(),
            reads: Default::default(),
            readers: Semaphore::new(READ_SOCKETS),
            writes: Default::default(),
            cancel: Slot::default(),
            onboarding: Slot::default(),
            guide_owner: Mutex::new(()),
            workspace: Slot::default(),
            status: Slot::default(),
        }
    }
}

pub struct Lease<'a> {
    // Drop the descriptor before unlocking its slot.
    pub io: UnixStream,
    permit: OwnedSemaphorePermit,
    guard: Guard<'a>,
    between_frames: bool,
}

struct Guard<'a> {
    slot: MutexGuard<'a, Entry>,
    // Drop the mutex first so a woken waiter always has a free slot.
    _reader: Option<SemaphorePermit<'a>>,
    peer: &'a Peer,
    isolated: bool,
}

fn free_slot(pool: &[Slot]) -> Result<MutexGuard<'_, Entry>> {
    pool.iter()
        .find_map(|s| {
            let mut slot = s.try_lock().ok()?;
            slot.available().then_some(slot)
        })
        .ok_or_else(busy)
}

impl Links {
    pub(crate) async fn wait_socket(&self) -> Result<OwnedSemaphorePermit> {
        self.sockets
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| unavailable())
    }

    // Queue first so the resumed stream cannot race the lock notification.
    pub(crate) async fn zeroize_socket(&self) -> Result<OwnedSemaphorePermit> {
        let wait = self.wait_socket();
        tokio::pin!(wait);
        tokio::select! {
            biased;
            result=&mut wait => return result,
            ()=std::future::ready(()) => self.yield_stream.notify_one(),
        }
        tokio::time::timeout(wire::LIMIT, wait)
            .await
            .map_err(|_| busy())?
    }

    pub(crate) fn reserve_socket(&self) -> Result<OwnedSemaphorePermit> {
        self.sockets.clone().try_acquire_owned().map_err(|_| busy())
    }
}

impl Peer {
    pub async fn lease(&self, frame: &ClientFrame) -> Result<Lease<'_>> {
        // Admission is bounded by Desktop. Only ordinary reads wait for
        // this generation's five sockets. No writer, cancel or Ping joins.
        let links = &self.links;
        let mut reader = None;
        let slot = match frame {
            // Leave two sockets for PTY and control even during a full execution burst.
            _ if crate::bridge::execution(frame) => free_slot(&links.writes[2..])?,
            ClientFrame::Query {
                query: Q::ListBackends { .. },
                ..
            } => self.onboarding_slot().await?,
            ClientFrame::Query { .. } => {
                reader = Some(tokio::select! {
                    biased;
                    _ = self.ended() => return Err(unavailable()),
                    permit = tokio::time::timeout(wire::LIMIT, links.readers.acquire()) =>
                        permit.map_err(|_| busy())?.map_err(|_| unavailable())?,
                });
                free_slot(&links.reads)?
            }
            ClientFrame::Command {
                command: C::CancelComposerDraft { .. } | C::CancelTurn { .. },
                ..
            } => links.cancel.try_lock().map_err(|_| busy())?,
            ClientFrame::Command {
                command: C::BindWorkspacePath { .. },
                ..
            } => links.workspace.try_lock().map_err(|_| busy())?,
            ClientFrame::Command {
                command:
                    C::BindBackendCredential { .. }
                    | C::GuideBackend {
                        action: G::StartPtyLogin | G::OpenKeychainPrompt { .. },
                        ..
                    },
                ..
            } => links.onboarding.try_lock().map_err(|_| busy())?,
            ClientFrame::Ping { .. } => links.status.try_lock().map_err(|_| busy())?,
            _ => free_slot(&links.writes)?,
        };
        // A caller can disappear while the parked socket is changing hands or authenticating.
        let isolated = crate::bridge::probe(frame)
            || matches!(
                frame,
                ClientFrame::Command {
                    command: C::ConfirmBackendUpdate { .. },
                    ..
                }
            );
        self.checkout(slot, reader, isolated).await
    }

    async fn onboarding_slot(&self) -> Result<MutexGuard<'_, Entry>> {
        tokio::select! {
            biased;
            _ = self.ended() => Err(unavailable()),
            slot = tokio::time::timeout(wire::LIMIT, self.links.onboarding.lock()) =>
                slot.map_err(|_| busy()),
        }
    }

    pub(crate) async fn private_link(&self) -> Result<Lease<'_>> {
        self.checkout(
            self.links.onboarding.try_lock().map_err(|_| busy())?,
            None,
            true,
        )
        .await
    }

    pub(crate) async fn guide_link(&self) -> Result<Lease<'_>> {
        let slot = self.onboarding_slot().await?;
        if slot.idle.is_none() {
            return Err(unavailable());
        }
        self.checkout(slot, None, false).await
    }

    async fn checkout<'a>(
        &'a self,
        mut slot: MutexGuard<'a, Entry>,
        reader: Option<SemaphorePermit<'a>>,
        isolated: bool,
    ) -> Result<Lease<'a>> {
        if !self.live() {
            return Err(unavailable());
        }
        if !slot.available() {
            return Err(busy());
        }
        // D80 (INV-D80-05): A stale/closed parked link while this generation is
        // still live must transparently re-establish a fresh UDS connection
        // instead of surfacing a spurious Unavailable error.
        let parked = if let Some(take) = slot.idle.take() {
            let (tx, rx) = oneshot::channel();
            if take.send(tx).is_ok() {
                rx.await.ok().map(|(io, _, permit)| (io, permit))
            } else {
                None
            }
        } else {
            None
        };
        let (io, permit) = if let Some(socket) = parked {
            socket
        } else {
            if !self.live() {
                return Err(unavailable());
            }
            let permit = self.links.reserve_socket()?;
            let io = self.transport(self.connect_bounded().await.map_err(|_| unavailable())?)?;
            (io, permit)
        };
        let guard = Guard {
            slot,
            _reader: reader,
            peer: self,
            isolated,
        };
        self.live()
            .then_some(Lease {
                guard,
                io,
                permit,
                between_frames: true,
            })
            .ok_or_else(unavailable)
    }
}

impl Lease<'_> {
    pub async fn private<T: serde::de::DeserializeOwned>(
        &mut self,
        value: &impl serde::Serialize,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<T> {
        let peer = self.guard.peer;
        let data = wire::encode(value)?;
        // Abort is another frame. Never append it to an incomplete request or pending reply.
        if !self.between_frames || data.len() > 52 * 1024 {
            return Err(crate::invalid());
        }
        let mut started = false;
        let sent = peer
            .send_tracked(&self.io, &data, &mut started, valid)
            .await;
        self.between_frames = !started;
        sent?;
        let answer = peer.transport(
            tokio::time::timeout(wire::LIMIT, wire::read_rpc(&mut self.io))
                .await
                .map_err(|_| unavailable())?,
        )?;
        self.between_frames = true;
        serde_json::from_slice(&answer).map_err(|_| crate::invalid())
    }

    /// Extended-timeout private request that isolates ONLY this link on local timeout
    /// without ever calling `peer.transport(Err(unavailable()))` or retiring the shared `Peer`.
    pub async fn private_with_timeout<T: serde::de::DeserializeOwned>(
        &mut self,
        value: &impl serde::Serialize,
        valid: &(dyn Fn() -> bool + Sync),
        read_timeout: Duration,
    ) -> Result<T> {
        let peer = self.guard.peer;
        let data = wire::encode(value)?;
        if !self.between_frames || data.len() > 52 * 1024 {
            return Err(crate::invalid());
        }
        let mut started = false;
        let sent = peer
            .send_tracked(&self.io, &data, &mut started, valid)
            .await;
        self.between_frames = !started;
        sent?;
        let answer = match tokio::time::timeout(read_timeout, wire::read_rpc(&mut self.io)).await {
            Ok(read_result) => peer.transport(read_result)?,
            Err(_) => {
                // Mark socket dirty (`!between_frames`) and isolated so Drop closes only
                // this fd without retiring the shared Peer, and `park()` refuses reuse.
                self.between_frames = false;
                self.isolate();
                return Err(unavailable());
            }
        };
        self.between_frames = true;
        serde_json::from_slice(&answer).map_err(|_| crate::invalid())
    }

    // A local probe deadline or revoked prompt closes only its own socket.
    // Auth failure, wrong epoch and transport loss still retire the peer.
    pub fn isolate(&mut self) {
        self.guard.isolated = true;
    }

    // While parked, EOF or unsolicited bytes revoke the generation even
    // without another invocation. No idle Ping or reconnect in this task.
    // Note: `guard.isolated` is proactively true on clean probes/private links
    // (meaning "drop without retiring Peer"); `!self.between_frames` is the
    // exact structural invariant that forbids parking a dirty/mid-frame socket.
    pub fn park(mut self) {
        if !self.between_frames {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.guard.slot.idle = Some(tx);
        let ended = self.guard.peer.ended.clone();
        let mut stop = ended.subscribe();
        let mut socket = (self.io, self.guard.slot.owner.clone(), self.permit);
        drop(tokio::spawn(async move {
            tokio::select! {
                biased;
                _=stop.wait_for(Option::is_some)=>return,
                _=socket.0.read_u8()=>(),
                take=rx=>match take {
                    Err(_)=>return,
                    Ok(destination)=>{let _ = destination.send(socket); return;},
                }
            }
            wire::end_once(&ended, End::Lost);
        }));
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if self.slot.idle.is_none() && !self.isolated {
            self.peer.end(End::Lost);
        }
    }
}

#[cfg(test)]
impl Links {
    pub(crate) async fn park_stale_onboarding(&self, drop_before_send: bool) {
        let mut slot = self.onboarding.lock().await;
        let (tx, rx) = oneshot::channel();
        slot.idle = Some(tx);
        if drop_before_send {
            drop(rx);
        } else {
            drop(tokio::spawn(async move {
                if let Ok(destination) = rx.await {
                    drop(destination);
                }
            }));
        }
    }
}
