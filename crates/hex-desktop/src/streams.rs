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
    sync::{Mutex, Semaphore, oneshot, watch},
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

pub(crate) const MAX_STREAMS: usize = 20;

pub struct Streams {
    registry: Arc<Mutex<Registry>>,
    page: watch::Sender<u64>,
    sockets: Arc<Semaphore>,
}

impl Default for Streams {
    fn default() -> Self {
        Self {
            registry: Default::default(),
            page: watch::channel(0).0,
            sockets: Arc::new(Semaphore::new(MAX_STREAMS)),
        }
    }
}

#[derive(Default)]
struct Registry {
    page: u64,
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

impl Registry {
    // W15-W2A: navigation may win the biased cancellation select after the
    // peer has already been lost. Both removal paths decide retirement under
    // this lock, from the owning peer, before any ID can be admitted again.
    fn finish(&mut self, id: SubscriptionId, peer: &Peer, phase: Phase) -> Phase {
        if *peer.ended.borrow() == Some(wire::End::Lost)
            || matches!(phase, Phase::Retired | Phase::DeliveringError)
        {
            self.retired.insert(id);
            Phase::Retired
        } else {
            Phase::Done
        }
    }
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
    pub fn page(&self) -> u64 {
        *self.page.borrow()
    }

    // W15-W2A review: clearing listeners alone left silent sockets live
    // and anonymous deduplication returned the previous document's ID.
    // Wake even idle reads and pending proofs without joining on AppKit.
    pub fn navigate(&self) {
        self.page.send_modify(|page| *page += 1);
    }

    pub(crate) fn document(&self, page: u64) -> Result<watch::Receiver<u64>> {
        let mut document = self.page.subscribe();
        if *document.borrow_and_update() != page {
            return Err(unavailable());
        }
        Ok(document)
    }

    // A new document can arrive before cancellation has run. Detach only
    // the previous map. Late task cleanup is fenced by task ID below.
    async fn for_page(&self, page: u64) -> Result<tokio::sync::MutexGuard<'_, Registry>> {
        let mut registry = self.registry.lock().await;
        if page != self.page() || registry.closed {
            return Err(unavailable());
        }
        if registry.page != page {
            registry.page = page;
            for (id, old) in std::mem::take(&mut registry.active) {
                registry.finish(id, &old.peer, *old.phase.borrow());
            }
        }
        Ok(registry)
    }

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
            self.page(),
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
        page: u64,
        host: Arc<impl Source>,
        emit: Submit,
        topic: Option<StreamTopic>,
        since: Option<SafeU64>,
        id: Option<SubscriptionId>,
    ) -> Result<SubscriptionId> {
        let mut document = self.document(page)?;
        let topic = topic.unwrap_or(StreamTopic::UsageMicroCard);
        let anonymous = id.is_none();
        let id = id.unwrap_or_else(|| SubscriptionId::new(uuid::Uuid::now_v7().to_string()));
        if !crate::v3::id(id.as_str())
            || id.as_str().len() > 128
            || !match &topic {
                StreamTopic::BackendUpdate { plan_id } => crate::v3::id(plan_id.as_str()),
                StreamTopic::SessionTimeline { session_id }
                | StreamTopic::BrowserStatus { session_id }
                | StreamTopic::ModelSelection { session_id } => crate::v3::id(session_id.as_str()),
                StreamTopic::ComposeDraft { draft_id } => crate::v3::id(draft_id.as_str()),
                StreamTopic::PtyOutput { pty_session_id } => crate::v3::id(pty_session_id.as_str()),
                StreamTopic::CuaStatus { session_id } => session_id
                    .as_ref()
                    .is_none_or(|s| crate::v3::id(s.as_str())),
                StreamTopic::QuotaWindows { backend_id } => backend_id
                    .as_ref()
                    .is_none_or(|b| crate::v3::id(b.as_str())),
                StreamTopic::GroupTasks { group_id } => {
                    group_id.as_ref().is_none_or(|g| crate::v3::id(g.as_str()))
                }
                StreamTopic::Hiring { hiring_id } => crate::v3::id(hiring_id.as_str()),
                StreamTopic::WorkspaceDiagnostics { workspace_scope_id } => {
                    crate::v3::id(workspace_scope_id.as_str())
                }
                StreamTopic::UsageMicroCard
                | StreamTopic::BackendStatus
                | StreamTopic::CuaGlobalStatus
                | StreamTopic::KeepAwake
                | StreamTopic::ServiceEvents
                | StreamTopic::AppUpdate
                | StreamTopic::SttModelDownload
                | StreamTopic::ActiveRuns => true,
            }
        {
            return Err(invalid());
        }
        // Capture once, before any ID barrier. Never migrate a waiting caller.
        // A first-launch join may itself be starting the shared host.
        // Finish that work and recheck page ownership before admission.
        let peer = host.peer().await?;
        loop {
            let mut registry = self.for_page(page).await?;
            if !peer.live() {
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
                    tokio::select! {
                        _ = document.changed() => return Err(unavailable()),
                        done = finished(phase) => done?,
                    }
                    continue;
                }
                return if active.topic == topic && active.since == since {
                    Ok(key.clone())
                } else {
                    Err(conflict())
                };
            }
            if map.len() >= MAX_STREAMS {
                return Err(crate::busy());
            }
            let (cancel, rx) = oneshot::channel();
            let (progress, phase) = watch::channel(Phase::Live);
            let permit = peer.links.reserve_socket()?;
            let stream = Subscription {
                id: id.clone(),
                topic: topic.clone(),
                cursor: since,
                backend: None,
                done: false,
                document: document.clone(),
                emit,
            };
            let bound = peer.clone();
            let weak = Arc::downgrade(&self.registry);
            let key = id.clone();
            // Keep the original socket ceiling even if old Unsubscribe writes
            // are draining. A queued opener is itself cancellable on reload.
            let sockets = self.sockets.clone();
            let task = tokio::spawn(async move {
                let cancel = async {
                    tokio::select! {
                        _ = rx => (),
                        _ = document.changed() => (),
                    }
                };
                let mut end = stream
                    .run(&bound, cancel, &progress, &sockets, permit)
                    .await;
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
                        end = registry.finish(key, &bound, end);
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

    // Capture the current task's completion before racing loss against
    // navigation. Channel closure alone can precede the registry update.
    #[cfg(test)]
    pub async fn completion(
        &self,
        id: &SubscriptionId,
    ) -> Option<impl Future<Output = Result<()>> + use<>> {
        let registry = self.registry.lock().await;
        Some(finished(registry.active.get(id)?.phase.clone()))
    }

    #[cfg(test)]
    pub async fn retired(&self, id: &SubscriptionId) -> bool {
        let registry = self.registry.lock().await;
        !registry.active.contains_key(id) && registry.retired.contains(id)
    }

    #[cfg(test)]
    pub async fn unsubscribe(&self, id: Option<SubscriptionId>) -> Result<()> {
        self.unsubscribe_on(self.page(), id).await
    }

    pub async fn unsubscribe_on(&self, page: u64, id: Option<SubscriptionId>) -> Result<()> {
        let phase = {
            let mut registry = self.for_page(page).await?;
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
            let mut registry = self.registry.lock().await;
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

fn modal_open(modal_depth: &mut watch::Receiver<usize>) -> bool {
    *modal_depth.borrow_and_update() > 0
}

// D75-2: Suspend the receipt timeout while a blocking native modal holds the
// macOS main runloop (preventing WKWebView eval_with_callback from completing).
// Callers poll this inside peer.ended() / document.changed() / cancel select!
// barriers so peer loss, navigation, and cancellation still interrupt immediately.
pub(crate) async fn wait_receipt_with_modal_pause(
    receipt: &mut Receipt,
    modal_depth: &mut watch::Receiver<usize>,
    limit: Duration,
) -> bool {
    let mut watch_open = true;
    loop {
        while watch_open && modal_open(modal_depth) {
            tokio::select! {
                biased;
                res = receipt.recv() => return matches!(res, Some(true)),
                changed = modal_depth.changed() => {
                    if changed.is_err() {
                        watch_open = false;
                    }
                }
            }
        }

        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                res = receipt.recv() => return matches!(res, Some(true)),
                changed = modal_depth.changed(), if watch_open => {
                    match changed {
                        Ok(()) => {
                            if modal_open(modal_depth) {
                                break;
                            }
                        }
                        Err(_) => {
                            watch_open = false;
                        }
                    }
                }
                _ = &mut deadline => return false,
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_EPOCH: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

struct Subscription {
    id: SubscriptionId,
    topic: StreamTopic,
    cursor: Option<SafeU64>,
    backend: Option<hex_protocol::BackendId>,
    done: bool,
    document: watch::Receiver<u64>,
    emit: Submit,
}

impl Subscription {
    async fn open(&self, peer: &Peer) -> Result<UnixStream> {
        let io = peer.connect().await?;
        if !peer.live() || self.document.has_changed().unwrap_or(true) {
            return Err(unavailable());
        }
        peer.send_stream(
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

    // Keep navigation out of decisions that can end the shared peer.
    fn current_page(&self) -> Result<watch::Ref<'_, u64>> {
        let page = self.document.borrow();
        if self.document.has_changed().unwrap_or(true) {
            return Err(unavailable());
        }
        Ok(page)
    }

    fn transport<T>(&self, peer: &Peer, result: Result<T>) -> Result<T> {
        let _page = self.current_page()?;
        peer.transport(result)
    }

    async fn run(
        mut self,
        peer: &Peer,
        cancel: impl Future<Output = ()>,
        progress: &watch::Sender<Phase>,
        sockets: &Semaphore,
        mut permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Phase {
        tokio::pin!(cancel);
        let Ok(_slot) = (tokio::select! {
            biased;
            _ = &mut cancel => return Phase::Done,
            permit = sockets.acquire() => permit,
        }) else {
            return Phase::Done;
        };
        let terminal = loop {
            let result = tokio::select! {
                biased;
                _ = &mut cancel => return Phase::Done,
                _ = peer.ended() => Err(unavailable()),
                result = self.open(peer) => match self.transport(peer, result) {
                    Ok(mut io) => tokio::select! {
                        biased;
                        _ = &mut cancel => {
                            let frame = ClientFrame::Unsubscribe{subscription_id:self.id.clone()};
                            if let Ok(result) = timeout(Duration::from_millis(150),peer.send_stream(&io,&frame)).await {
                                let _ = self.transport(peer, result);
                            }
                            return Phase::Done;
                        }
                        _ = peer.ended() => Err(unavailable()),
                        response = self.pump(&mut io,peer) => response,
                    },
                    Err(e) => Err(e),
                }
            };
            // The descriptor has closed. Lock/sleep can now borrow its permit.
            drop(permit);
            match result {
                Ok(None) => {}
                Ok(Some(frame)) => break Ok(frame),
                Err(e) => break Err(e),
            }
            permit = tokio::select! {
                biased;
                _=&mut cancel=>return Phase::Done,
                _=peer.ended()=>break Err(unavailable()),
                result=peer.links.wait_socket()=>match result {Ok(p)=>p,Err(e)=>break Err(e)},
            };
        };
        if self.document.has_changed().unwrap_or(true) {
            return Phase::Done;
        }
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

    async fn pump(&mut self, io: &mut UnixStream, peer: &Peer) -> Result<Option<ServerFrame>> {
        let mut modal_depth = crate::native::modal_depth();
        loop {
            // A buffered old tail can run before select! polls cancellation
            // again. It must not revoke the shared peer on EOF or wrong epoch.
            // Only yield between acknowledged events. Reopen from the last delivered cursor.
            let frame = tokio::select! {
                biased;
                _=peer.links.yield_stream.notified()=>return Ok(None),
                result=wire::receive(io)=>result,
            };
            let frame = self.transport(peer, frame)?;
            match &frame {
                ServerFrame::StreamEvent {
                    subscription_id,
                    daemon_instance_epoch,
                    seq,
                    payload,
                } => {
                    #[cfg(test)]
                    if let Some(pause) = BEFORE_EPOCH.take() {
                        pause();
                    }
                    {
                        let _page = self.current_page()?;
                        peer.check_epoch(*daemon_instance_epoch)?;
                        if let StreamPayload::CuaGlobalStatus { snapshot } = payload {
                            peer.check_epoch(snapshot.instance_epoch)?;
                        }
                    }
                    if subscription_id != &self.id || !matches_topic(&self.topic, payload, *seq) {
                        return Err(invalid());
                    }
                    if self.cursor.is_some_and(|last| *seq <= last) {
                        continue;
                    }
                    // PTY without a cursor starts at the available tail. Other logs
                    // start at 1. Only the daemon can supply a resync head.
                    if self.topic.delivery_mode() == hex_protocol::StreamDeliveryMode::AppendOnlyLog
                        && (self.cursor.is_some()
                            || !matches!(self.topic, StreamTopic::PtyOutput { .. }))
                        && self.cursor.unwrap_or(SafeU64::ZERO).checked_add(1) != Some(*seq)
                    {
                        return Err(invalid());
                    }
                    if let StreamPayload::BackendUpdateProgress { event } = payload {
                        if self.done
                            || self
                                .backend
                                .as_ref()
                                .is_some_and(|b| b != &event.backend_id)
                            || peer
                                .plan(&event.plan_id)
                                .is_some_and(|p| p.backend_id != event.backend_id)
                        {
                            return Err(invalid());
                        }
                        self.backend = Some(event.backend_id.clone());
                        self.done = event.done;
                    }
                    // One outstanding evaluation per paced stream. Await off
                    // AppKit, inside the cancellation and generation barriers.
                    if let Some(mut receipt) = (self.emit)(&frame).map_err(|_| unavailable())?
                        && !wait_receipt_with_modal_pause(
                            &mut receipt,
                            &mut modal_depth,
                            wire::LIMIT,
                        )
                        .await
                    {
                        return Err(unavailable());
                    }
                    self.cursor = Some(*seq);
                }
                ServerFrame::ResyncRequired {
                    subscription_id, ..
                } if subscription_id == &self.id => return Ok(Some(frame)),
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

pub(crate) fn matches_topic(topic: &StreamTopic, payload: &StreamPayload, seq: SafeU64) -> bool {
    use ComposeDraftStreamEvent::*;
    use StreamDeltaEvent::*;
    match (topic, payload) {
        (StreamTopic::ServiceEvents, StreamPayload::ServiceChanged { event: e }) => {
            crate::v3::id(e.service_id.as_str())
                && e.service
                    .as_ref()
                    .is_none_or(|s| s.id == e.service_id && s.rev == e.rev && crate::v3::service(s))
        }
        (
            StreamTopic::ModelSelection { session_id },
            StreamPayload::ModelSelectionResolved {
                selection: s,
                handoff,
            },
        ) => session_id == &s.session_id && crate::v3::selection(s, handoff.as_deref()),
        (
            StreamTopic::QuotaWindows { backend_id },
            StreamPayload::QuotaWindowsChanged {
                backend_id: b,
                windows,
                ..
            },
        ) => backend_id == b && crate::v3::quotas(b, windows),
        (StreamTopic::KeepAwake, StreamPayload::KeepAwakeChanged { .. }) => true,
        (StreamTopic::AppUpdate, StreamPayload::AppUpdateProgress { event }) => event
            .total_bytes
            .is_none_or(|total| event.downloaded_bytes <= total),
        (StreamTopic::SttModelDownload, StreamPayload::SttModelProgress { status }) => {
            crate::rpc::valid_stt_model_status(status)
        }
        (StreamTopic::ActiveRuns, StreamPayload::ActiveRunsChanged { runs, .. }) => {
            crate::rpc::valid_active_runs(runs)
        }
        (
            StreamTopic::WorkspaceDiagnostics { workspace_scope_id },
            StreamPayload::WorkspaceDiagnostics { snapshot },
        ) => {
            workspace_scope_id == &snapshot.workspace_scope_id
                && snapshot
                    .diagnostics
                    .iter()
                    .all(|d| crate::workspace::source_safe_text(&d.message, 8_192))
        }
        (
            StreamTopic::BackendUpdate { plan_id },
            StreamPayload::BackendUpdateProgress { event },
        ) => {
            use hex_protocol::BackendUpdateStage::*;
            plan_id == &event.plan_id
                && crate::v3::id(event.backend_id.as_str())
                && seq == event.seq
                && event.done == matches!(event.stage, Completed | RolledBack | Failed)
        }
        (StreamTopic::GroupTasks { group_id }, StreamPayload::GroupTaskChanged { event }) => {
            crate::v3::id(event.task_id.as_str())
                && crate::v3::id(event.group_id.as_str())
                && group_id.as_ref().is_none_or(|id| id == &event.group_id)
        }
        (StreamTopic::Hiring { hiring_id: id }, StreamPayload::HiringEvent { event }) => {
            use hex_protocol::HiringStreamEvent as H;
            let (owner, inner) = match event {
                H::PreStudyProgress { hiring_id, seq, .. }
                | H::PreStudyFinished { hiring_id, seq, .. }
                | H::CandidateReady { hiring_id, seq, .. }
                | H::InterviewDelta { hiring_id, seq, .. }
                | H::InterviewDone { hiring_id, seq, .. }
                | H::PeerReviewVerdict { hiring_id, seq, .. }
                | H::TtsStateChanged { hiring_id, seq, .. }
                | H::SessionError { hiring_id, seq, .. } => (hiring_id, *seq),
            };
            id == owner && seq == inner
        }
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
                    seq: inner,
                }
                | DraftReady {
                    draft_id,
                    draft,
                    seq: inner,
                } => *inner == seq && id == draft_id && id == &draft.draft_id,
                DraftFailed {
                    draft_id,
                    seq: inner,
                    ..
                } => *inner == seq && id == draft_id,
            }
        }
        (
            StreamTopic::SessionTimeline { session_id: id },
            StreamPayload::SessionDelta { delta },
        ) => match delta {
            TurnStarted {
                session_id,
                seq: inner,
                ..
            }
            | TextDelta {
                session_id,
                seq: inner,
                ..
            }
            | ReasoningDelta {
                session_id,
                seq: inner,
                ..
            }
            | ToolEvent {
                session_id,
                seq: inner,
                ..
            }
            | TurnCompleted {
                session_id,
                seq: inner,
                ..
            }
            | TurnFailed {
                session_id,
                seq: inner,
                ..
            }
            | TurnCancelled {
                session_id,
                seq: inner,
                ..
            }
            | TurnSteered {
                session_id,
                seq: inner,
                ..
            } => *inner == seq && id == session_id,
            ContextEpochRotated {
                session_id,
                rotation_id,
                seq: inner,
                ..
            }
            | ContextEpochReverted {
                session_id,
                rotation_id,
                seq: inner,
            } => *inner == seq && id == session_id && crate::approval::v7(rotation_id.as_str()),
            EpochReminderSuggested {
                session_id,
                bot_ids,
                used_pct,
                reason,
                seq: inner,
            } => {
                *inner == seq
                    && id == session_id
                    && *used_pct <= 100
                    && bot_ids
                        .iter()
                        .all(|b| crate::v3::id(b.as_str()) && b.as_str().len() <= 128)
                    && crate::workspace::source_safe_text(
                        reason,
                        hex_protocol::MAX_EPOCH_REASON_BYTES,
                    )
            }
            RotationConfirmSuggested {
                session_id,
                proposal_id,
                scope,
                focus_hint,
                carry_over_prompt,
                confidence_bps,
                reason,
                seq: inner,
                ..
            } => {
                *inner == seq
                    && id == session_id
                    && crate::approval::v7(proposal_id)
                    && crate::rpc::valid_epoch_rotation_scope(scope)
                    && *confidence_bps <= hex_protocol::MAX_EPOCH_CONFIDENCE_BPS
                    && focus_hint.as_deref().is_none_or(|hint| {
                        crate::workspace::source_safe_text(
                            hint,
                            hex_protocol::MAX_EPOCH_FOCUS_HINT_BYTES,
                        )
                    })
                    && carry_over_prompt.as_deref().is_none_or(|prompt| {
                        crate::workspace::source_safe_text(
                            prompt,
                            hex_protocol::MAX_EPOCH_CARRY_OVER_PROMPT_BYTES,
                        )
                    })
                    && crate::workspace::source_safe_text(
                        reason,
                        hex_protocol::MAX_EPOCH_REASON_BYTES,
                    )
            }
            Switchover { trace, seq: inner } => *inner == seq && id == &trace.session_id,
            QuestionWizardOpened {
                session_id,
                turn_id,
                wizard,
                seq: inner,
            } => {
                *inner == seq
                    && id == session_id
                    && &wizard.session_id == session_id
                    && &wizard.turn_id == turn_id
                    && crate::rpc::valid_ask_wizard_view(wizard)
            }
            QuestionWizardUpdated {
                session_id,
                wizard_id,
                needs_you_item_id,
                seq: inner,
                ..
            } => {
                *inner == seq
                    && id == session_id
                    && crate::approval::v7(wizard_id.as_str())
                    && needs_you_item_id
                        .as_ref()
                        .is_none_or(|n| crate::v3::id(n.as_str()))
            }
            QuestionBubbleOpened {
                session_id,
                bubble,
                seq: inner,
            } => {
                *inner == seq
                    && id == session_id
                    && &bubble.parent_session_id == session_id
                    && crate::rpc::valid_question_bubble_view(bubble)
            }
            QuestionBubbleResolved {
                session_id,
                bubble_id,
                child_task_id,
                bubble_epoch,
                seq: inner,
                ..
            } => {
                *inner == seq
                    && id == session_id
                    && crate::approval::v7(bubble_id.as_str())
                    && crate::v3::id(child_task_id.as_str())
                    && bubble_epoch.get() >= 1
            }
            VerifyPulseUpdated {
                session_id,
                envelope,
                seq: inner,
            } => {
                *inner == seq
                    && id == session_id
                    && &envelope.session_id == session_id
                    && crate::rpc::valid_verify_pulse_envelope(envelope)
            }
            ShadowPrecompactReady {
                session_id,
                status,
                seq: inner,
            } => {
                *inner == seq
                    && id == session_id
                    && &status.session_id == session_id
                    && crate::rpc::valid_shadow_precompact_status(status)
            }
            CloneProgress {
                session_id,
                event,
                seq: inner,
            } => {
                *inner == seq
                    && id == session_id
                    && crate::approval::v7(event.clone_id.as_str())
                    && event.percent <= 100
                    && crate::workspace::source_safe_text(&event.message, 512)
            }
            SessionDraftUpdated {
                session_id,
                writer_window_id,
                seq: inner,
                ..
            } => {
                *inner == seq
                    && id == session_id
                    && writer_window_id.len() <= hex_protocol::MAX_WINDOW_ID_BYTES
                    && !writer_window_id.chars().any(char::is_control)
            }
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
                let (_page, document) = watch::channel(0);
                let mut stream = Subscription {
                    document,
                    id: "sub".into(),
                    topic: StreamTopic::ComposeDraft {
                        draft_id: "requested".into(),
                    },
                    cursor: None,
                    backend: None,
                    done: false,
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
