//! I09. Boundaries are observations. A missing receipt must never veto or repeat a tool.
use crate::{db::Db, tools::ToolContext, trace::EventKind};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub(crate) const KIND: &str = "action_timing";
pub(crate) struct Clock {
    id: Option<String>,
    origin: Instant,
}
impl Default for Clock {
    fn default() -> Self {
        Self {
            id: crate::request_timing::key(),
            origin: Instant::now(),
        }
    }
}

#[derive(Clone)]
struct Sample {
    project: String,
    action: String,
    prepared: Stamp,
    start: Option<Stamp>,
    returned: Option<(Stamp, Boundary)>,
}
static RUNNING: LazyLock<Mutex<HashMap<String, Sample>>> = LazyLock::new(Default::default);

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Stamp {
    wall: i64,
    tick: i64,
    clock: Option<String>,
}
impl Stamp {
    pub(crate) fn now(db: &Db) -> Self {
        Self::from_clock(&db.action_clock)
    }
    fn from_clock(clock: &Clock) -> Self {
        Self {
            wall: crate::request_timing::wall_ms(),
            tick: clock.origin.elapsed().as_millis() as i64,
            clock: clock.id.clone(),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Boundary {
    Asked,
    Granted,
    Prepared,
    Entered,
    Returned,
    Uncertain,
    Skipped,
    Stopped,
    Settled,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Mark {
    boundary: Boundary,
    at: Stamp,
    key: Option<String>,
    actual_start: Option<Stamp>,
}

pub(crate) fn record(db: &Db, ctx: &ToolContext, action: &str, mark: Mark) -> Option<i64> {
    // Diagnostic loss costs a gap. Propagating this failure after an effect
    // would change recovery and could replay an already executed action.
    // I09: an inspection write may not wait for the SQLite writer between the
    // final cancellation check and tool.exec. The control and work connections
    // have different timeouts, so restore the connection's actual value.
    let conn = db.conn();
    let tx = if conn.is_autocommit() {
        let Ok(timeout) = conn.query_row("PRAGMA busy_timeout", [], |r| r.get::<_, u32>(0)) else {
            return None;
        };
        if conn.busy_timeout(Duration::ZERO).is_err() {
            return None;
        }
        let claim =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate);
        let _ = conn.busy_timeout(Duration::from_millis(u64::from(timeout)));
        let Ok(tx) = claim else { return None };
        Some(tx)
    } else {
        None
    };
    let receipt = db
        .append_event(
            &ctx.project_id,
            EventKind::System,
            json!({"kind":KIND,"action_id":action,"timing":mark}),
            Some(&ctx.agent_id),
            ctx.stage_run_id.as_deref(),
        )
        .ok()?;
    if let Some(tx) = tx {
        tx.commit().ok()?;
    }
    Some(receipt)
}
pub(crate) fn boundary(db: &Db, ctx: &ToolContext, action: &str, boundary: Boundary) {
    record(
        db,
        ctx,
        action,
        Mark {
            boundary,
            at: Stamp::now(db),
            key: None,
            actual_start: None,
        },
    );
}

impl Mark {
    pub(crate) fn execution_ms(&self) -> Option<i64> {
        let start = self.actual_start.as_ref()?;
        (matches!(self.boundary, Boundary::Returned)
            && start.clock.is_some()
            && start.clock == self.at.clock)
            .then(|| self.at.tick.checked_sub(start.tick))
            .flatten()
            .filter(|d| *d >= 0)
    }

    pub(crate) fn settled(&self, db: &Db) -> Self {
        Self {
            boundary: Boundary::Settled,
            at: Stamp::now(db),
            key: self.key.clone(),
            actual_start: None,
        }
    }
}

// The database receipt reserves an identity before final admission. Only a
// start sample from the actual invocation is execution evidence. A private
// append-only file keeps that tiny sample across process exit without taking
// the SQLite writer between the last stop check and the tool.
pub(crate) struct Invocation {
    action: String,
    clock: Arc<Clock>,
    key: Option<String>,
    journal: Option<(PathBuf, File)>,
    start: Mutex<Option<Stamp>>,
    response: Mutex<Option<Stamp>>,
}
fn journal_path(db: &Db, prepared: i64, key: &str) -> Option<PathBuf> {
    if key.is_empty() || key.len() > 39 || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(
        db.path()?
            .with_file_name(format!("state.db-action-{prepared}-{key}.timing")),
    )
}
fn journal_mark(path: &Path, key: &str) -> Option<Mark> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return None;
    }
    if !meta.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(2048).read_to_end(&mut bytes).ok()?;
    bytes
        .split(|b| *b == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Mark>(line).ok())
        .find(|m| {
            m.key.as_deref() == Some(key)
                && matches!(
                    m.boundary,
                    Boundary::Entered
                        | Boundary::Returned
                        | Boundary::Uncertain
                        | Boundary::Skipped
                        | Boundary::Settled
                )
        })
}
impl Invocation {
    pub(crate) fn prepare(db: &Db, ctx: &ToolContext, action: &str) -> Arc<Self> {
        let key = crate::request_timing::key();
        let at = Stamp::now(db);
        let prepared = record(
            db,
            ctx,
            action,
            Mark {
                boundary: Boundary::Prepared,
                at: at.clone(),
                key: key.clone(),
                actual_start: None,
            },
        );
        let journal = key
            .as_deref()
            .and_then(|k| journal_path(db, prepared?, k))
            .and_then(|p| {
                let mut opts = OpenOptions::new();
                opts.create_new(true).append(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                opts.open(&p).ok().map(|file| (p, file))
            });
        if let (Some(key), Ok(mut active)) = (&key, RUNNING.lock()) {
            active.insert(
                key.clone(),
                Sample {
                    project: ctx.project_id.clone(),
                    action: action.into(),
                    prepared: at,
                    start: None,
                    returned: None,
                },
            );
        }
        Arc::new(Self {
            action: action.into(),
            clock: db.action_clock.clone(),
            key,
            journal,
            start: Default::default(),
            response: Default::default(),
        })
    }
    fn write(&self, mark: &Mark) {
        if let Some((_, file)) = &self.journal {
            let mut file = file;
            if let Ok(mut bytes) = serde_json::to_vec(mark) {
                bytes.push(b'\n');
                let _ = file.write_all(&bytes);
            }
        }
    }
    pub(crate) fn enter(&self) {
        let Ok(mut started) = self.start.lock() else {
            return;
        };
        if started.is_some() {
            return;
        }
        let at = Stamp::from_clock(&self.clock);
        self.write(&Mark {
            boundary: Boundary::Entered,
            at: at.clone(),
            key: self.key.clone(),
            actual_start: None,
        });
        if let Some(key) = &self.key {
            if let Ok(mut active) = RUNNING.lock() {
                if let Some(sample) = active.get_mut(key) {
                    sample.start = Some(at.clone());
                }
            }
        }
        *started = Some(at);
    }
    // A matched MCP response closes the host call, even when the business
    // recovery protocol still requires verification of the external effect.
    pub(crate) fn response_received(&self) {
        let at = Stamp::from_clock(&self.clock);
        if let Ok(mut response) = self.response.lock() {
            *response = Some(at.clone());
        }
        self.returned(at, Boundary::Returned);
    }
    pub(crate) fn returned(&self, at: Stamp, boundary: Boundary) -> Mark {
        let (at, boundary) = self
            .response
            .lock()
            .ok()
            .and_then(|s| s.clone())
            .map_or((at, boundary), |end| (end, Boundary::Returned));
        let start = self.start.lock().ok().and_then(|s| s.clone());
        let boundary = if start.is_some() {
            boundary
        } else {
            Boundary::Skipped
        };
        let mark = Mark {
            boundary,
            at: at.clone(),
            key: self.key.clone(),
            actual_start: start,
        };
        if let Some(k) = &self.key {
            if let Ok(mut active) = RUNNING.lock() {
                if let Some(s) = active.get_mut(k) {
                    s.returned = Some((at, boundary));
                }
            }
        }
        self.write(&mark);
        mark
    }
    pub(crate) fn settled(&self, db: &Db, ctx: &ToolContext, returned: &Mark) {
        let mark = returned.settled(db);
        if record(db, ctx, &self.action, mark.clone()).is_some() {
            self.remove_journal();
        } else {
            self.write(&mark);
        }
    }
    fn remove_journal(&self) {
        if let Some((path, _)) = &self.journal {
            let _ = std::fs::remove_file(path);
        }
    }
}
impl Drop for Invocation {
    fn drop(&mut self) {
        if let Some(k) = &self.key {
            if let Ok(mut active) = RUNNING.lock() {
                active.remove(k);
            }
        }
        // A rejected claim has neither called a tool nor produced a crash sample.
        if self.start.get_mut().is_ok_and(|s| s.is_none()) {
            self.remove_journal();
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum ActionPhase {
    Approval,
    Queue,
    Execution,
    Settlement,
}

#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ActionInterval {
    pub phase: ActionPhase,
    #[ts(type = "number")]
    pub event: i64,
    #[ts(type = "number")]
    pub started_ms: i64,
    #[ts(type = "number | null")]
    pub ended_ms: Option<i64>,
    #[ts(type = "number | null")]
    pub elapsed_ms: Option<i64>,
    pub live: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub live_elapsed_ms: Option<i64>,
}

struct Point {
    event: i64,
    at: Stamp,
}
impl Point {
    fn span(
        &self,
        phase: ActionPhase,
        end: Option<&Stamp>,
        live: Option<&Stamp>,
    ) -> ActionInterval {
        let elapsed_ms = end.and_then(|e| {
            (self.at.clock.is_some() && self.at.clock == e.clock)
                .then(|| e.tick.checked_sub(self.at.tick))
                .flatten()
                .filter(|d| *d >= 0)
        });
        ActionInterval {
            phase,
            event: self.event,
            started_ms: self.at.wall,
            ended_ms: end.map(|e| e.wall),
            elapsed_ms,
            live: live.is_some(),
            live_elapsed_ms: live.and_then(|now| {
                (self.at.clock.is_some() && now.clock == self.at.clock)
                    .then(|| now.tick.checked_sub(self.at.tick))
                    .flatten()
                    .filter(|d| *d >= 0)
            }),
        }
    }
}

#[derive(Default)]
struct Attempt {
    start: Option<Point>,
    returned: Option<(Point, Boundary)>,
    settled: Option<Stamp>,
    live: Option<Stamp>,
}

// A prepared slot proves only admission to the final guards. The tool,
// named shell or nested dispatcher supplies its own actual entry. Each return
// also carries that entry so a lost optional start receipt cannot erase it.
fn project_marks(
    marks: Vec<(i64, Mark)>,
    sample: impl Fn(&str) -> Option<(Mark, Stamp)>,
) -> Vec<ActionInterval> {
    use ActionPhase::*;
    use Boundary::*;
    let mut attempts: HashMap<String, Attempt> = HashMap::new();
    let mut spans = Vec::new();
    let mut waits = Vec::new();
    for (id, m) in marks {
        let point = Point {
            event: id,
            at: m.at,
        };
        match m.boundary {
            Asked | Granted | Stopped => waits.push((m.boundary, point, None)),
            Prepared | Entered | Returned | Skipped | Uncertain | Settled => {
                let key = m.key.unwrap_or_else(|| format!("event{id}"));
                let a = attempts.entry(key.clone()).or_default();
                match m.boundary {
                    Prepared => waits.push((Prepared, point, Some(key))),
                    Entered => a.start = Some(point),
                    Settled => a.settled = Some(point.at),
                    state => {
                        // A competing writer can consume the optional prepared receipt.
                        // The return carries its own original entry, including its attempt key.
                        if !waits.iter().any(|(_, _, k)| k.as_ref() == Some(&key)) {
                            waits.push((
                                Prepared,
                                Point {
                                    event: id,
                                    at: point.at.clone(),
                                },
                                Some(key),
                            ));
                        }
                        if let Some(at) = m.actual_start {
                            a.start = Some(Point {
                                event: a.start.as_ref().map_or(id, |p| p.event),
                                at,
                            });
                        }
                        a.returned = Some((point, state));
                    }
                }
            }
        }
    }
    // Only the matching project opening may contribute an in-process sample.
    // After a process exit a complete local journal line can prove a boundary
    // but never continued execution or a duration up to the discovery time.
    for (kind, point, key) in &waits {
        if !matches!(kind, Prepared) {
            continue;
        }
        let Some(key) = key else { continue };
        let a = attempts.get_mut(key).expect("prepared attempt");
        if let Some(start) = a.start.as_mut() {
            start.event = point.event;
        }
        if a.settled.is_some() {
            continue;
        }
        if let Some((m, live)) = sample(key) {
            a.live = Some(live);
            if a.returned.is_some() || matches!(m.boundary, Prepared) {
                continue;
            }

            let at = if matches!(m.boundary, Entered) {
                Some(m.at.clone())
            } else {
                m.actual_start
            };
            a.start = at.map(|at| Point {
                event: point.event,
                at,
            });
            if !matches!(m.boundary, Entered) {
                a.returned = Some((
                    Point {
                        event: point.event,
                        at: m.at,
                    },
                    m.boundary,
                ));
            }
        }
    }
    let mut pending: Option<(ActionPhase, Point)> = None;
    let mut queue_sample = None;
    for (kind, point, key) in waits {
        let next = match kind {
            Asked => Some(Approval),
            Granted => Some(Queue),
            _ => None,
        };
        if let Some((phase, start)) = pending.take() {
            let end = match (phase, kind) {
                (Approval, Granted | Stopped) | (Queue, Stopped) => Some(&point.at),
                (Queue, Prepared) => key.as_ref().and_then(|k| attempts.get(k)).and_then(|a| {
                    a.start
                        .as_ref()
                        .map(|p| &p.at)
                        .or_else(|| a.returned.as_ref().map(|(p, _)| &p.at))
                }),
                _ => None,
            };
            // A refused final guard leaves the existing authorisation queued.
            // Its empty prepared slot cannot consume the wait for the later admission.
            if phase == Queue && matches!(kind, Prepared) && end.is_none() {
                queue_sample = key
                    .as_ref()
                    .and_then(|k| attempts.get(k))
                    .and_then(|a| a.live.as_ref())
                    .cloned();
                pending = Some((phase, start));
                continue;
            }
            spans.push(start.span(phase, end, None));
        }
        queue_sample = None;
        pending = next.map(|phase| (phase, point));
    }
    if let Some((phase, start)) = pending {
        spans.push(start.span(phase, None, queue_sample.as_ref()));
    }
    for a in attempts.into_values() {
        if let Some(start) = a.start {
            if !a
                .returned
                .as_ref()
                .is_some_and(|(_, b)| matches!(b, Skipped))
            {
                let end = a
                    .returned
                    .as_ref()
                    .filter(|(_, b)| matches!(b, Returned))
                    .map(|(p, _)| &p.at);
                spans.push(start.span(
                    Execution,
                    end,
                    a.live.as_ref().filter(|_| a.returned.is_none()),
                ));
            }
        }
        if let Some((returned, boundary)) = a.returned {
            if !matches!(boundary, Skipped) {
                spans.push(returned.span(
                    Settlement,
                    a.settled.as_ref(),
                    a.live.as_ref().filter(|_| a.settled.is_none()),
                ));
            }
        }
    }
    spans.sort_by_key(|s| (s.event, s.phase as u8));
    spans
}

pub(crate) fn intervals(
    db: &Db,
    project: &str,
    root: Option<i64>,
    action: &str,
    water: i64,
) -> rusqlite::Result<(Vec<ActionInterval>, bool)> {
    read_intervals(db, project, root, action, water, true)
}

pub(crate) fn read_intervals(
    db: &Db,
    project: &str,
    root: Option<i64>,
    action: &str,
    water: i64,
    observe_host: bool,
) -> rusqlite::Result<(Vec<ActionInterval>, bool)> {
    let mut stmt=db.conn().prepare("SELECT id,json_extract(payload,'$.timing') FROM events WHERE project_id=?1 AND root_turn_id IS ?2 AND action_id=?3 AND kind='system' AND id<=?4 AND json_extract(payload,'$.kind')=?5 AND json_type(payload,'$.timing')='object' ORDER BY id DESC LIMIT 257")?;
    let rows = stmt.query_map(params![project, root, action, water, KIND], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut marks: Vec<(i64, Mark)> = Vec::new();
    for row in rows {
        let (id, text) = row?;
        if let Ok(m) = serde_json::from_str(&text) {
            marks.push((id, m));
        }
    }
    let truncated = marks.len() > 256;
    marks.truncate(256);
    marks.reverse();
    // A competing writer can prevent the post-commit settlement receipt.
    // Read only that prepared invocation's protected private journal. The
    // original result must already be within this action's requested watermark.
    let mut reservations = HashMap::new();
    let mut settled = std::collections::HashSet::new();
    for (event, m) in &marks {
        if let Some(key) = &m.key {
            match m.boundary {
                Boundary::Prepared => {
                    reservations.insert(key.clone(), (*event, None));
                }
                Boundary::Returned | Boundary::Uncertain | Boundary::Skipped => {
                    if let Some((_, returned)) = reservations.get_mut(key) {
                        *returned = Some(*event);
                    }
                }
                Boundary::Settled => {
                    settled.insert(key.clone());
                }
                _ => {}
            }
        }
    }
    for (key, (prepared, returned)) in reservations.into_iter().filter(|_| observe_host) {
        let Some(id) = returned else { continue };
        if settled.contains(&key) {
            continue;
        }
        if let Some(m) = journal_path(db, prepared, &key)
            .and_then(|p| journal_mark(&p, &key))
            .filter(|m| matches!(m.boundary, Boundary::Settled))
        {
            marks.push((id, m));
        }
    }
    let waiting: HashMap<_, _> = marks
        .iter()
        .filter(|(_, m)| matches!(m.boundary, Boundary::Asked | Boundary::Granted))
        .map(|(id, m)| (*id, m.at.clone()))
        .collect();
    let mut spans = project_marks(marks, |key| {
        if !observe_host {
            return None;
        }
        let sample = RUNNING
            .lock()
            .ok()?
            .get(key)
            .filter(|s| {
                s.project == project
                    && s.action == action
                    && s.prepared.clock.is_some()
                    && s.prepared.clock == db.action_clock.id
            })
            .cloned();
        if let Some(s) = sample {
            let (at, boundary) = s.returned.unwrap_or_else(|| {
                s.start
                    .clone()
                    .map_or((s.prepared, Boundary::Prepared), |at| {
                        (at, Boundary::Entered)
                    })
            });
            return Some((
                Mark {
                    boundary,
                    at,
                    key: Some(key.into()),
                    actual_start: s.start,
                },
                Stamp::now(db),
            ));
        }
        None
    });
    if !spans.iter().any(|s| s.phase == ActionPhase::Approval) {
        // A card opened before I09 has no monotonic start. Its original asked
        // and decision events still prove a coarse wait, even with new execution marks.
        let mut asks=db.conn().prepare("SELECT id,unixepoch(created_at)*1000,json_extract(execution_facts,'$.question') FROM events WHERE project_id=?1 AND root_turn_id IS ?2 AND action_id=?3 AND kind='permission_asked' AND id<=?4 AND coalesce(json_extract(payload,'$.deduped'),0)=0 AND json_extract(execution_facts,'$.permission_via_card')=1 ORDER BY id LIMIT 2")?;
        let mut rows = asks.query(params![project, root, action, water])?;
        if let Some(r) = rows.next()? {
            let event: i64 = r.get(0)?;
            let start: Option<i64> = r.get(1)?;
            let card: String = r.get(2)?;
            if let Some(started_ms) = start {
                if rows.next()?.is_none() {
                    let end:Option<i64>=db.conn().query_row("SELECT unixepoch(created_at)*1000 FROM events WHERE project_id=?1 AND root_turn_id IS ?2 AND action_id=?3 AND id>?4 AND id<=?5 AND kind IN ('permission_allowed','permission_denied') AND json_extract(execution_facts,'$.question')=?6 ORDER BY id LIMIT 1",
                        params![project,root,action,event,water,card],|r|r.get(0)).optional()?.flatten();
                    spans.insert(
                        0,
                        ActionInterval {
                            phase: ActionPhase::Approval,
                            event,
                            started_ms,
                            ended_ms: end,
                            elapsed_ms: None,
                            live: false,
                            live_elapsed_ms: None,
                        },
                    );
                }
            }
        }
    }
    if observe_host
        && spans.iter().any(|s| {
            s.ended_ms.is_none() && matches!(s.phase, ActionPhase::Approval | ActionPhase::Queue)
        })
    {
        let state: Option<String> = db
            .conn()
            .query_row(
                "SELECT state FROM tool_actions WHERE project_id=?1 AND id=?2",
                params![project, action],
                |r| r.get(0),
            )
            .optional()?;
        for span in &mut spans {
            if span.ended_ms.is_some()
                || !matches!(
                    (span.phase, state.as_deref()),
                    (ActionPhase::Approval, Some("pending"))
                        | (ActionPhase::Queue, Some("authorized"))
                )
            {
                continue;
            }
            span.live = true;
            if let Some(start) = waiting
                .get(&span.event)
                .filter(|s| s.clock.is_some() && s.clock == db.action_clock.id)
            {
                span.live_elapsed_ms = Stamp::now(db)
                    .tick
                    .checked_sub(start.tick)
                    .filter(|n| *n >= 0);
            }
        }
    }
    Ok((spans, truncated))
}

pub(crate) fn recover(db: &Db, project: &str) -> rusqlite::Result<()> {
    // I09: the original result may have committed just before the process
    // exited. Check each private file's exact reserved event, including
    // terminal actions, so recovery cannot attach it to another attempt.
    let state = db.path();
    let Some(dir) = state.as_deref().and_then(Path::parent) else {
        return Ok(());
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((event, key)) = name
            .to_str()
            .and_then(|n| n.strip_prefix("state.db-action-"))
            .and_then(|n| n.strip_suffix(".timing"))
            .and_then(|n| n.split_once('-'))
        else {
            continue;
        };
        let Ok(id) = event.parse::<i64>() else {
            continue;
        };
        let Some(path) = journal_path(db, id, key) else {
            continue;
        };
        if path != entry.path() || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let owner:Option<(String,Option<String>,Option<String>)>=db.conn().query_row(
            "SELECT action_id,agent_id,stage_run_id FROM events WHERE id=?1 AND project_id=?2 AND kind='system'
             AND json_extract(payload,'$.kind')=?3 AND json_extract(payload,'$.timing.boundary')='prepared'
             AND json_extract(payload,'$.timing.key')=?4 AND action_id IS NOT NULL",
            params![id,project,KIND,key],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((action, agent, stage)) = owner else {
            continue;
        };
        if RUNNING.lock().is_ok_and(|s| s.contains_key(key)) {
            continue;
        }
        if let Some(mark) = journal_mark(&path, key) {
            let receipt = if matches!(mark.boundary, Boundary::Settled) {
                "settled"
            } else if matches!(mark.boundary, Boundary::Entered) {
                "entered"
            } else {
                "returned"
            };
            let known:bool=db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE project_id=?1 AND action_id=?2 AND id>?3
                AND kind='system' AND json_extract(payload,'$.kind')=?4 AND json_extract(payload,'$.timing.key')=?5
                AND CASE json_extract(payload,'$.timing.boundary') WHEN 'skipped' THEN 'returned' WHEN 'uncertain' THEN 'returned'
                   ELSE json_extract(payload,'$.timing.boundary') END=?6)",
                params![project,action,id,KIND,key,receipt],|r|r.get(0))?;
            if !known
                && db
                    .append_event(
                        project,
                        EventKind::System,
                        json!({"kind":KIND,"action_id":action,"timing":mark,"discovery":true}),
                        agent.as_deref(),
                        stage.as_deref(),
                    )
                    .is_err()
            {
                continue;
            }
        }
        let _ = std::fs::remove_file(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stamp(wall: i64, tick: i64, domain: &str) -> Stamp {
        Stamp {
            wall,
            tick,
            clock: Some(domain.into()),
        }
    }
    fn mark(b: Boundary, at: Stamp, key: Option<&str>) -> Mark {
        Mark {
            boundary: b,
            at,
            key: key.map(str::to_string),
            actual_start: None,
        }
    }

    #[test]
    fn refused_final_admission_preserves_queue_until_actual_entry() {
        let marks = vec![
            (1, mark(Boundary::Granted, stamp(10, 10, "gen"), None)),
            (2, mark(Boundary::Prepared, stamp(12, 12, "gen"), Some("1"))),
            (3, mark(Boundary::Prepared, stamp(90, 90, "gen"), Some("2"))),
            (
                4,
                Mark {
                    boundary: Boundary::Returned,
                    at: stamp(102, 102, "gen"),
                    key: Some("2".into()),
                    actual_start: Some(stamp(98, 98, "gen")),
                },
            ),
        ];
        let spans = project_marks(marks, |_| None);
        assert_eq!(spans[0].phase, ActionPhase::Queue);
        assert_eq!(spans[0].elapsed_ms, Some(88));
        assert_eq!(
            spans
                .iter()
                .filter(|s| s.phase == ActionPhase::Execution)
                .count(),
            1
        );
    }

    #[test]
    fn settled_private_receipt_is_visible_while_another_writer_owns_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let wb = crate::api::Workbench::open_evaluation_host(dir.path()).unwrap();
        let db = &wb.db;
        db.conn()
            .execute(
                "INSERT INTO agents(id,project_id,role) VALUES('a0','p1','tester')",
                [],
            )
            .unwrap();
        let ctx = ToolContext::for_agent(db, dir.path(), "a0");
        let action = crate::actions::prepare(db, &ctx, "fixture", &json!({}), None).unwrap();
        db.append_event(
            "p1",
            EventKind::ToolCalled,
            json!({"action_id":action.id,"tool":"fixture"}),
            Some("a0"),
            None,
        )
        .unwrap();
        let call = Invocation::prepare(db, &ctx, &action.id);
        call.enter();
        let done = call.returned(Stamp::now(db), Boundary::Returned);
        let water = record(db, &ctx, &action.id, done.clone()).unwrap();
        // Exactly after commit, the business state can already be terminal
        // while its still-owned invocation is recording settlement.
        assert!(intervals(db, "p1", None, &action.id, water)
            .unwrap()
            .0
            .iter()
            .any(|s| s.phase == ActionPhase::Settlement && s.live));
        let writer = db.open_control_peer().unwrap();
        writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        call.settled(db, &ctx, &done);
        drop(call);
        let (spans, _) = intervals(db, "p1", None, &action.id, water).unwrap();
        assert!(spans
            .iter()
            .any(|s| s.phase == ActionPhase::Settlement && s.elapsed_ms.is_some()));
        writer.conn().execute_batch("ROLLBACK").unwrap();
        recover(db, "p1").unwrap();
        assert!(intervals(db, "p1", None, &action.id, i64::MAX)
            .unwrap()
            .0
            .iter()
            .any(|s| s.phase == ActionPhase::Settlement && s.elapsed_ms.is_some()));
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(48))]
        #[test]
        fn elapsed_only_uses_the_original_clock(wait in 1..100_000i64, tool in 0..2000i64, rewind in 1..6000i64, reopen in proptest::bool::ANY, unknown in proptest::bool::ANY){
            let domain=if reopen{"new"}else{"initial"};
            let entered=stamp(10000-rewind,wait+4,domain);
            let returned=stamp(10000-rewind+tool,wait+4+tool,domain);
            let marks=vec![(1,mark(Boundary::Asked,stamp(10000,0,"initial"),None)),(2,mark(Boundary::Granted,stamp(10000-rewind,wait,domain),None)),
              (3,mark(Boundary::Prepared,stamp(10000-rewind,wait+1,domain),Some("1"))),
              (4,Mark{boundary:if unknown{Boundary::Uncertain}else{Boundary::Returned}, at:returned,actual_start:Some(entered),key:Some("1".into())}),
              (5,mark(Boundary::Settled,stamp(10000-rewind+tool+6,wait+10+tool,domain),Some("1")))];
            let spans=project_marks(marks,|_|None);
            proptest::prop_assert_eq!(spans.len(),4);
            proptest::prop_assert_eq!(spans[0].elapsed_ms,(!reopen).then_some(wait));
            proptest::prop_assert_eq!(spans[1].elapsed_ms,Some(4));
            proptest::prop_assert_eq!(spans[2].elapsed_ms,(!unknown).then_some(tool));
            proptest::prop_assert_eq!(spans[2].ended_ms.is_none(),unknown);
            proptest::prop_assert_eq!(spans[3].elapsed_ms,Some(6));
        }
    }
}
