use super::*;
use rusqlite::params;
use std::collections::VecDeque;

pub mod lag;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS wire_log(topic TEXT NOT NULL,seq INTEGER NOT NULL,body TEXT NOT NULL,
         PRIMARY KEY(topic,seq));
         CREATE TABLE IF NOT EXISTS wire_subscriptions(digest TEXT UNIQUE NOT NULL,epoch INTEGER NOT NULL);",
    )?;
    activate(db)
}
pub(super) fn activate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS wire_log_cum(
            topic TEXT NOT NULL,seq INTEGER NOT NULL,cum_bytes INTEGER NOT NULL,
            PRIMARY KEY(topic,seq));",
    )?;
    Ok(())
}
fn head(db: &Connection, key: &str) -> Result<SafeU64> {
    safe(db.query_row(
        "SELECT coalesce(max(seq),0) FROM wire_log WHERE topic=?",
        [key],
        |r| r.get::<_, i64>(0),
    )? as u64)
}
pub(super) fn emit(
    db: &Connection,
    topic: &StreamTopic,
    event: impl FnOnce(SafeU64) -> StreamPayload,
) -> Result<SafeU64> {
    let key = json(topic)?;
    let seq = head(db, &key)?.checked_add(1).ok_or(Error::Invalid)?;
    let body = json(&event(seq))?;
    valid(body.len() < MAX_FRAME - 1024)?;
    db.execute(
        "INSERT INTO wire_log VALUES(?,?,?)",
        params![key, seq.get() as i64, body],
    )?;
    if db.table_exists(Some("temp"), "wire_log_cum")? {
        let prev = seq.get().saturating_sub(1) as i64;
        db.execute(
            "INSERT OR REPLACE INTO temp.wire_log_cum(topic,seq,cum_bytes)
             VALUES(?1,?2,coalesce((SELECT cum_bytes FROM temp.wire_log_cum WHERE topic=?1 AND seq=?3),0)+?4)",
            params![key, seq.get() as i64, prev, body.len() as i64],
        )?;
    }
    Ok(seq)
}

struct Sub {
    first: bool,
    round: Option<cua::Challenge>,
    id: SubscriptionId,
    topic: StreamTopic,
    topic_key: String,
    cursor: SafeU64,
    sent_cum_bytes: u64,
    cum_initialized: bool,
    dirty: bool,
    refresh: Option<Instant>,
    last: Vec<StreamPayload>,
    observed: std::collections::HashMap<CuaRunId, cua::Terminal>,
    pty_guard: Option<terminal::PtySubGuard>,
}
#[derive(Default)]
pub(in crate::transport) struct Streams(VecDeque<Sub>);
impl Streams {
    pub(super) fn remove(&mut self, id: &SubscriptionId) {
        self.0.retain(|s| s.id != *id);
    }
    pub(super) fn subscribe(
        &mut self,
        k: &Kernel,
        s: &Session,
        id: SubscriptionId,
        topic: StreamTopic,
        since: Option<SafeU64>,
    ) -> Result<()> {
        if let StreamTopic::BackendUpdate { plan_id } = &topic {
            w3_runtime::update_plan(k, s, plan_id)?;
        }
        valid(!id.as_str().is_empty() && id.as_str().len() <= 128 && self.0.len() < 32)?;
        require(!self.0.iter().any(|s| s.id == id))?;
        let topic_key = json(&topic)?;
        let initial_cursor = if topic.delivery_mode() == StreamDeliveryMode::Snapshot {
            SafeU64::ZERO
        } else {
            since.unwrap_or(SafeU64::ZERO)
        };
        let (sent_cum_bytes, cum_initialized) = if initial_cursor == SafeU64::ZERO {
            (0, true)
        } else if let Some(b) = k
            .changes
            .byte_index()
            .cum_bytes_at(&topic_key, initial_cursor.get())
        {
            (b, true)
        } else {
            (0, false)
        };
        let pty_guard = match &topic {
            StreamTopic::PtyOutput { pty_session_id } => k.attach_pty_subscriber(s, pty_session_id),
            _ => None,
        };
        self.0.push_back(Sub {
            first: true,
            round: None,
            id,
            topic,
            topic_key,
            cursor: initial_cursor,
            sent_cum_bytes,
            cum_initialized,
            dirty: true,
            refresh: None,
            last: vec![],
            observed: Default::default(),
            pty_guard,
        });
        Ok(())
    }
    pub(in crate::transport) fn monitors_shortcut(&self) -> bool {
        self.0
            .iter()
            .any(|s| s.topic == StreamTopic::CuaGlobalStatus)
    }
    pub(in crate::transport) fn pending(&self) -> bool {
        self.0.iter().any(|s| s.dirty)
    }
    // Read one committed row per round. A stalled socket owns no shared lock,
    // SQLite cursor or unbounded queue. Recheck inbound commands between events.
    pub(in crate::transport) fn pump(
        &mut self,
        k: &Kernel,
        s: &Session,
        io: &mut impl Transport,
    ) -> Result<()> {
        let Some(i) = self.0.iter().position(|s| s.dirty) else {
            return Ok(());
        };
        let mut sub = self.0.remove(i).ok_or(Error::Invalid)?;
        k.authorize(s, s.subject(), Op::Read)?;
        let topic = sub.topic.clone();
        let cursor = sub.cursor;
        // Subscribe has no epoch field. Detect a known old subscription
        // identity, but never guess the epoch of a fresh identity from seq.
        if sub.first && topic.delivery_mode() == StreamDeliveryMode::AppendOnlyLog {
            let epoch = k.epoch;
            let digest = hex_core::sha256(json(&(&sub.id, &topic))?.as_bytes()).to_hex();
            let key = json(&topic)?;
            let stale = k.store.db.write(move |db| {
                use rusqlite::OptionalExtension;
                let prior = db
                    .query_row(
                        "SELECT epoch FROM wire_subscriptions WHERE digest=?",
                        [&digest],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()?;
                if cursor != SafeU64::ZERO && prior.is_some_and(|p| p != epoch.get() as i64) {
                    return Ok(Some(head(db, &key)?));
                }
                db.execute(
                    "INSERT OR REPLACE INTO wire_subscriptions VALUES(?,?)",
                    params![digest, epoch.get() as i64],
                )?;
                db.execute(
                    "DELETE FROM wire_subscriptions WHERE rowid <=
                    (SELECT max(rowid)-4096 FROM wire_subscriptions)",
                    [],
                )?;
                Ok(None)
            })?;
            if let Some(current_head_seq) = stale {
                return send_resync(
                    k,
                    io,
                    sub,
                    current_head_seq,
                    "daemon instance changed",
                    Tag::DaemonInstanceChanged,
                );
            }
        }
        // O(1) memory-only lag check before touching SQLite for slow subscribers.
        if !matches!(topic, StreamTopic::PtyOutput { .. })
            && topic.delivery_mode() == StreamDeliveryMode::AppendOnlyLog
            && sub.cum_initialized
            && let Some(head_seq) = k
                .changes
                .byte_index()
                .check_exceeded(&sub.topic_key, sub.sent_cum_bytes)
        {
            return send_resync(
                k,
                io,
                sub,
                safe(head_seq)?,
                lag::LAG_RESYNC_REASON,
                Tag::LagBudgetExceeded,
            );
        }
        let read_page = |topic| {
            let bytes = k.changes.byte_index().clone();
            k.store
                .db
                .call(move |db| read_log_meta(db, topic, cursor, &bytes))
        };
        let mut next_cum_bytes: Option<u64> = None;
        let data = if let StreamTopic::BackendUpdate { plan_id } = &topic {
            w3_runtime::update_plan(k,s,plan_id).and_then(|plan|{
                let log=read_page(topic)?;
                if let Some((seq,payload))=&log.page.1 {
                    require(matches!(payload,StreamPayload::BackendUpdateProgress{event} if event.seq==*seq && event.plan_id==plan.plan_id && event.backend_id==plan.backend_id))?;
                }
                Ok(log)
            })
        } else if let StreamTopic::PtyOutput { pty_session_id } = &topic {
            k.pty_page(s, pty_session_id, cursor, sub.pty_guard.as_ref())
                .map(|page| LogPage {
                    page,
                    head_cum: 0,
                    cursor_cum: None,
                    next_cum: None,
                })
        } else {
            match topic.delivery_mode() {
                StreamDeliveryMode::AppendOnlyLog => read_page(topic),
                StreamDeliveryMode::Snapshot => sub.snapshot(k, s).map(|page| LogPage {
                    page,
                    head_cum: 0,
                    cursor_cum: None,
                    next_cum: None,
                }),
            }
        };
        sub.first = false;
        let data = match data {
            // Only the empty-log owner lookup can confirm deletion. Live gaps still resync.
            Err(Error::Rpc(ErrorCode::NotFound))
                if cursor != SafeU64::ZERO
                    && matches!(
                        sub.topic,
                        StreamTopic::Hiring { .. } | StreamTopic::SessionTimeline { .. }
                    ) =>
            {
                return Ok(());
            }
            Err(e) => Err(e),
            Ok(log) => {
                if !matches!(sub.topic, StreamTopic::PtyOutput { .. })
                    && sub.topic.delivery_mode() == StreamDeliveryMode::AppendOnlyLog
                {
                    if !sub.cum_initialized {
                        sub.sent_cum_bytes = log
                            .cursor_cum
                            .or_else(|| {
                                k.changes
                                    .byte_index()
                                    .cum_bytes_at(&sub.topic_key, sub.cursor.get())
                            })
                            .unwrap_or(0);
                        sub.cum_initialized = true;
                    }
                    if log.head_cum.saturating_sub(sub.sent_cum_bytes)
                        > lag::MAX_SUBSCRIBER_LAG_BYTES as u64
                    {
                        return send_resync(
                            k,
                            io,
                            sub,
                            log.page.0,
                            lag::LAG_RESYNC_REASON,
                            Tag::LagBudgetExceeded,
                        );
                    }
                    next_cum_bytes = log.next_cum;
                }
                Ok(log.page)
            }
        };
        match data {
            Err(e) => return super::super::send(io, &failure(None, Some(sub.id), code(e))),
            Ok((head, Some((seq, payload)))) => {
                let exited_pty = matches!(
                    payload,
                    StreamPayload::PtyOutput {
                        event: PtyStreamEvent::Exited { .. }
                    }
                );
                super::super::send(
                    io,
                    &ServerFrame::StreamEvent {
                        subscription_id: sub.id.clone(),
                        daemon_instance_epoch: k.epoch,
                        seq,
                        payload,
                    },
                )?;
                if exited_pty {
                    return Ok(());
                }
                if sub.topic == StreamTopic::CuaGlobalStatus {
                    sub.round = k.cua.challenge(&sub.id, seq)?;
                }
                sub.cursor = seq;
                if let Some(cum) = next_cum_bytes {
                    sub.sent_cum_bytes = cum;
                }
                sub.dirty = seq < head;
            }
            Ok((head, None)) if head != cursor => {
                return send_resync(
                    k,
                    io,
                    sub,
                    head,
                    "cursor outside contiguous history",
                    Tag::CursorOutsideHistory,
                );
            }
            Ok(_) => sub.dirty = false,
        }
        self.0.push_back(sub);
        Ok(())
    }
}
fn send_resync(
    k: &Kernel,
    io: &mut impl Transport,
    sub: Sub,
    head: SafeU64,
    reason: &str,
    tag: Tag,
) -> Result<()> {
    k.logs.event(|| {
        Some(DebugEvent::StreamResync {
            topic_kind: serde_json::from_value(
                serde_json::to_value(&sub.topic).ok()?["kind"].take(),
            )
            .ok()?,
            subscription_id: sid_hash(sub.id.as_str()),
            cursor: sub.cursor,
            head,
            reason: tag,
        })
    });
    super::super::send(
        io,
        &ServerFrame::ResyncRequired {
            subscription_id: sub.id,
            reason: reason.into(),
            current_head_seq: head,
        },
    )
}

pub(super) type Page = (SafeU64, Option<(SafeU64, StreamPayload)>);
struct LogPage {
    page: Page,
    head_cum: u64,
    cursor_cum: Option<u64>,
    next_cum: Option<u64>,
}
fn cum_at(db: &Connection, key: &str, seq: u64) -> Result<Option<u64>> {
    use rusqlite::OptionalExtension;
    if seq == 0 {
        return Ok(Some(0));
    }
    if !db.table_exists(Some("temp"), "wire_log_cum")? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT cum_bytes FROM temp.wire_log_cum WHERE topic=? AND seq=?",
            params![key, seq as i64],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .and_then(|v| u64::try_from(v).ok()))
}
fn read_log_meta(
    db: &Connection,
    topic: StreamTopic,
    cursor: SafeU64,
    bytes: &lag::ByteIndexMap,
) -> Result<LogPage> {
    use rusqlite::OptionalExtension;
    let key = json(&topic)?;
    let end = head(db, &key)?;
    let head_cum = if db.table_exists(Some("temp"), "wire_log_cum")? {
        db.query_row(
            "SELECT cum_bytes FROM temp.wire_log_cum WHERE topic=? ORDER BY seq DESC LIMIT 1",
            [&key],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
    } else {
        0
    };
    let cursor_cum = cum_at(db, &key, cursor.get())?;
    if end == SafeU64::ZERO
        && (cursor == SafeU64::ZERO
            || matches!(
                topic,
                StreamTopic::Hiring { .. } | StreamTopic::SessionTimeline { .. }
            ))
    {
        match topic {
            StreamTopic::SessionTimeline { session_id } => {
                SessionSummary::get(db, &session_id)?;
            }
            StreamTopic::ComposeDraft { draft_id } => compose::exists(db, &draft_id)?,
            StreamTopic::BackendUpdate { .. } => {}
            StreamTopic::GroupTasks { group_id } => {
                if let Some(gid) = group_id {
                    Group::get(db, &gid)?;
                }
            }
            StreamTopic::Hiring { hiring_id } => hiring::exists(db, &hiring_id)?,
            _ => return Err(Error::Rpc(ErrorCode::NotFound)),
        }
    }
    // Publish on the DB worker so a late reader cannot recreate a deleted topic's index.
    if end != SafeU64::ZERO {
        bytes.sync(&key, end.get(), head_cum);
    }
    if end <= cursor {
        return Ok(LogPage {
            page: (end, None),
            head_cum,
            cursor_cum,
            next_cum: None,
        });
    }
    let next = cursor.checked_add(1).ok_or(Error::Invalid)?;
    let row = db
        .query_row(
            "SELECT body FROM wire_log WHERE topic=? AND seq=?",
            params![key, next.get() as i64],
            |r| r.get(0),
        )
        .optional()?;
    let next_cum = cum_at(db, &key, next.get())?;
    Ok(LogPage {
        page: (end, row.map(decode).transpose()?.map(|p| (next, p))),
        head_cum,
        cursor_cum,
        next_cum,
    })
}

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use std::{
    io::{Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
#[derive(Default)]
struct ActiveRunsCache {
    tools: std::collections::HashMap<(TurnId, SafeU64), turns::RunTools>,
    runs: Vec<ActiveRunEntry>,
    at: SafeU64,
}
#[derive(Default, Clone)]
pub(in crate::transport) struct Changes {
    active_runs: Arc<Mutex<ActiveRunsCache>>,
    listeners: Arc<Mutex<Vec<Weak<UnixStream>>>>,
    bytes: lag::ByteIndexMap,
}
impl Changes {
    pub(super) fn active_runs(&self, k: &Kernel) -> Result<(Vec<ActiveRunEntry>, SafeU64)> {
        let cache = self.active_runs.clone();
        k.store.db.call(move |db| {
            let mut c = cache.lock().map_err(|_| Error::Stopped)?;
            let runs = turns::active_runs(db, &mut c.tools)?;
            if c.at == SafeU64::ZERO || c.runs != runs {
                c.at = now()?;
                c.runs = runs;
            }
            Ok((c.runs.clone(), c.at))
        })
    }
    pub(super) fn byte_index(&self) -> &lag::ByteIndexMap {
        &self.bytes
    }
    pub(in crate::transport) fn listen(&self) -> Result<Listener> {
        let (read, write) = UnixStream::pair()?;
        read.set_nonblocking(true)?;
        write.set_nonblocking(true)?;
        let write = Arc::new(write);
        let mut list = self.listeners.lock().map_err(|_| Error::Stopped)?;
        list.retain(|w| w.strong_count() > 0);
        list.push(Arc::downgrade(&write));
        Ok(Listener {
            read,
            _write: write,
        })
    }
    pub(super) fn notify(&self) {
        if let Ok(list) = self.listeners.lock() {
            for fd in list.iter().filter_map(Weak::upgrade) {
                // WouldBlock means a wake is already pending. The log is authoritative.
                let _ = fd.as_ref().write(&[1]);
            }
        }
    }
}
const METER_REFRESH: Duration = Duration::from_secs(2);
pub(in crate::transport) struct Listener {
    read: UnixStream,
    _write: Arc<UnixStream>,
}
impl Listener {
    pub(in crate::transport) fn wait(
        &mut self,
        io: &UnixStream,
        subs: &mut Streams,
        timeout: Option<Duration>,
    ) -> Result<bool> {
        let timeout = subs
            .0
            .iter()
            .filter_map(|s| s.refresh)
            .map(|due| due.saturating_duration_since(Instant::now()))
            .chain(timeout)
            .min();
        let ms = if subs.pending() {
            PollTimeout::ZERO
        } else {
            timeout.map_or(PollTimeout::NONE, |d| {
                PollTimeout::from((d.as_millis() + 1).min(65535) as u16)
            })
        };
        let mut fds = [
            PollFd::new(io.as_fd(), PollFlags::POLLIN),
            PollFd::new(self.read.as_fd(), PollFlags::POLLIN),
        ];
        match poll(&mut fds, ms) {
            Ok(_) => {}
            Err(nix::errno::Errno::EINTR) => return Ok(false),
            Err(_) => return Err(Error::Stopped),
        }
        // Incoming Pings can indefinitely prevent an idle poll timeout.
        for sub in &mut subs.0 {
            if sub.refresh.is_some_and(|due| due <= Instant::now()) {
                sub.refresh = None;
                sub.dirty = true;
            }
        }
        let input = fds[0].any().unwrap_or(false);
        if fds[1].any().unwrap_or(false) {
            let _ = self.read.read(&mut [0; 4096]);
            for s in &mut subs.0 {
                s.dirty = true;
            }
        }
        Ok(input)
    }
}
impl Sub {
    fn snapshot(&mut self, k: &Kernel, s: &Session) -> Result<Page> {
        let (rev, items) = match &self.topic {
            StreamTopic::ActiveRuns => {
                let (runs, snapshot_at_ms) = k.changes.active_runs(k)?;
                (
                    None,
                    vec![StreamPayload::ActiveRunsChanged {
                        runs,
                        snapshot_at_ms,
                    }],
                )
            }
            StreamTopic::ModelSelection { session_id } => {
                let id = session_id.clone();
                (
                    None,
                    k.store
                        .db
                        .call(move |db| turns::selection::snapshot(db, &id))?,
                )
            }
            StreamTopic::ServiceEvents => (
                None,
                k.store
                    .db
                    .call(services::events)?
                    .into_iter()
                    .map(|event| StreamPayload::ServiceChanged { event })
                    .collect(),
            ),
            StreamTopic::KeepAwake | StreamTopic::QuotaWindows { .. } => {
                (None, vec![w3_runtime::snapshot(k, &self.topic)?])
            }
            StreamTopic::AppUpdate => (
                None,
                vec![StreamPayload::AppUpdateProgress {
                    event: k.app_update_progress()?,
                }],
            ),
            StreamTopic::BrowserStatus { session_id } => {
                let (rev, event) = k.browser_status(s, session_id)?;
                (Some(rev), vec![StreamPayload::BrowserStatus { event }])
            }
            StreamTopic::BackendStatus => (
                None,
                k.backends(self.first)?
                    .into_iter()
                    .map(|b| StreamPayload::BackendUpdated {
                        backend: Box::new(b),
                    })
                    .collect(),
            ),
            StreamTopic::UsageMicroCard => {
                let (tick, quota) = k.live_meter()?;
                // Another process can commit quota without notifying this kernel.
                // The deadline belongs to this subscription and disappears on unsubscribe.
                let route = match &tick.primary_backend_id {
                    Some(id) => k.providers.route(id),
                    None => k.providers.all().into_iter().next(),
                };
                self.refresh = if route.is_some_and(|r| k.providers.valid_now(&r.id).is_ok()) {
                    let at = now()?.get();
                    let delay = quota
                        .and_then(|q| q.reset_at_ms)
                        .filter(|t| t.get() > at)
                        .map_or(METER_REFRESH, |t| {
                            METER_REFRESH.min(Duration::from_millis(t.get() - at))
                        });
                    Instant::now().checked_add(delay)
                } else {
                    None
                };
                (None, vec![StreamPayload::UsageMicroCard { tick }])
            }
            StreamTopic::CuaGlobalStatus => {
                let (n, snapshot) = k.cua.global(k.epoch)?;
                (Some(n), vec![StreamPayload::CuaGlobalStatus { snapshot }])
            }
            StreamTopic::CuaStatus { session_id } => {
                // The filter identifies a session, not a run. An empty set
                // has no CuaUpdated representation. Keep watching silently.
                if self.first
                    && let Some(id) = session_id.clone()
                {
                    k.store.db.call(move |db| SessionSummary::get(db, &id))?;
                }
                (
                    None,
                    k.cua.observe(session_id.as_ref(), &mut self.observed)?,
                )
            }
            StreamTopic::WorkspaceDiagnostics { workspace_scope_id } => {
                let (rev, payload) =
                    workspace_search::diagnostics_snapshot(k, s, workspace_scope_id)?;
                (Some(rev), vec![payload])
            }
            _ => return Err(Error::Rpc(ErrorCode::Unsupported)),
        };
        // A coalesced A → A+B → A still revokes the old shortcut proof.
        if rev.is_some_and(|n| n > self.cursor) {
            self.last.clear();
        }
        if matches!(self.topic, StreamTopic::QuotaWindows { .. }) {
            let at = now()?.get();
            let reset = items
                .iter()
                .filter_map(|p| match p {
                    StreamPayload::QuotaWindowsChanged { windows, .. } => windows
                        .iter()
                        .filter_map(|w| w.reset_at_ms)
                        .filter(|t| t.get() > at)
                        .map(|t| Duration::from_millis(t.get() - at))
                        .min(),
                    _ => None,
                })
                .min();
            self.refresh = k
                .turns
                .has_active_turns()
                .then_some(METER_REFRESH)
                .into_iter()
                .chain(reset)
                .min()
                .and_then(|delay| Instant::now().checked_add(delay));
        }
        self.last.retain(|p| items.contains(p));
        let mut changed = items.into_iter().filter(|p| !self.last.contains(p));
        let Some(payload) = changed.next() else {
            return Ok((self.cursor, None));
        };
        let more = changed.next().is_some();
        let seq = rev.unwrap_or(self.cursor.checked_add(1).ok_or(Error::Invalid)?);
        if let StreamPayload::CuaUpdated { snapshot } = &payload
            && matches!(
                snapshot.state,
                CuaRunState::Aborted | CuaRunState::Completed
            )
        {
            self.observed.remove(&snapshot.cua_run_id);
        }
        self.last.push(payload.clone());
        // Keep reset scheduling and change detection on the full snapshot.
        let payload = match payload {
            StreamPayload::QuotaWindowsChanged {
                backend_id,
                windows,
                observed_at_ms,
            } => fit_frame_vec(windows, |windows| StreamPayload::QuotaWindowsChanged {
                backend_id: backend_id.clone(),
                windows,
                observed_at_ms,
            })?,
            StreamPayload::CuaGlobalStatus { snapshot } => {
                fit_frame_vec(snapshot.active_runs, |active_runs| {
                    StreamPayload::CuaGlobalStatus {
                        snapshot: CuaGlobalSnapshot {
                            active_runs,
                            ..snapshot
                        },
                    }
                })?
            }
            other => other,
        };
        Ok((
            seq.checked_add(u64::from(more)).ok_or(Error::Invalid)?,
            Some((seq, payload)),
        ))
    }
}
impl Streams {
    pub(super) fn ack(
        &mut self,
        k: &Kernel,
        s: &Session,
        epoch: SafeU64,
        key: String,
        registered: bool,
    ) -> Result<A> {
        require(epoch == k.epoch)?;
        let (id, _) = key.rsplit_once(':').ok_or(Error::Invalid)?;
        let sub = self
            .0
            .iter_mut()
            .find(|sub| sub.id.as_str() == id && sub.topic == StreamTopic::CuaGlobalStatus)
            .ok_or(Error::Denied)?;
        let round = sub.round.as_mut().ok_or(Error::Stale)?;
        require(key == format!("{id}:{}", round.seq) && id.parse::<hex_core::UuidV7>().is_ok())?;
        k.cua.register(s.subject(), &sub.id, round, registered)?;
        Ok(A::CuaShortcutAcked {
            instance_epoch: epoch,
            request_id: key,
            registered,
        })
    }
}

#[test]
fn inv_df1_09_metered_idle_is_bounded_and_notify_is_immediate() -> Result<()> {
    let changes = Changes::default();
    let mut listener = changes.listen()?;
    let (socket, _peer) = UnixStream::pair()?;
    let mut subs = Streams::default();
    let topic = StreamTopic::UsageMicroCard;
    subs.0.push_back(Sub {
        first: false,
        round: None,
        id: fresh().into(),
        topic_key: json(&topic)?,
        topic,
        cursor: SafeU64::ZERO,
        sent_cum_bytes: 0,
        cum_initialized: true,
        dirty: false,
        refresh: Some(Instant::now() + METER_REFRESH),
        last: vec![],
        observed: Default::default(),
        pty_guard: None,
    });
    let start = Instant::now();
    listener.wait(&socket, &mut subs, None)?;
    assert!(subs.pending() && start.elapsed() >= Duration::from_millis(1900));
    subs.0[0].dirty = false;
    listener.wait(&socket, &mut subs, Some(Duration::from_millis(20)))?;
    assert!(!subs.pending());
    changes.notify();
    let start = Instant::now();
    listener.wait(&socket, &mut subs, None)?;
    assert!(subs.pending() && start.elapsed() < Duration::from_millis(500));
    let id = subs.0[0].id.clone();
    subs.0[0].refresh = Some(Instant::now());
    subs.remove(&id);
    assert!(subs.0.is_empty());
    listener.wait(&socket, &mut subs, Some(Duration::from_millis(20)))?;
    assert!(!subs.pending());
    Ok(())
}
