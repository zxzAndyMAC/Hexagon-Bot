//! I08: wall time locates an interval; only its original process measures duration.
use crate::db::Db;
use crate::provider::StreamDelta;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    rc::Rc,
    sync::{LazyLock, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) fn wall_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct RequestTiming {
    pub source: TimingSource,
    pub end_state: Option<String>,
    #[ts(type = "number")]
    pub started_ms: i64,
    #[ts(type = "number | null")]
    pub ended_ms: Option<i64>,
    #[ts(type = "number | null")]
    pub elapsed_ms: Option<i64>,
    pub output: OutputKind,
    #[ts(type = "number | null")]
    pub first_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum TimingSource {
    Transport,
    Provider,
    Image,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum OutputKind {
    Awaiting,
    NoOutput,
    NonStreaming,
    Text,
    Thinking,
}

type Sample = (Instant, RequestTiming);
#[derive(Clone, PartialEq)]
enum Database {
    File(std::path::PathBuf),
    Memory(usize),
}
impl From<&Db> for Database {
    fn from(db: &Db) -> Self {
        db.path()
            .map(Self::File)
            .unwrap_or_else(|| Self::Memory(std::sync::Arc::as_ptr(&db.incarnation) as usize))
    }
}

// Only a live guard owns this unguessable ledger marker. A reopened project
// with the same local requestN cannot borrow the previous process's Instant.
static ACTIVE: LazyLock<Mutex<HashMap<String, (Database, Sample)>>> =
    LazyLock::new(Default::default);
pub(crate) fn live(db: &Db, key: &str) -> Option<(RequestTiming, i64)> {
    let active = ACTIVE.lock().ok()?;
    let (scope, (start, timing)) = active.get(key)?;
    if *scope != Database::from(db) {
        return None;
    }
    // I08: while settlement waits for the ledger writer the completed sample
    // remains observable, with elapsed frozen at the actual return boundary.
    Some((
        timing.clone(),
        timing
            .elapsed_ms
            .unwrap_or_else(|| start.elapsed().as_millis() as i64),
    ))
}

pub(crate) fn key() -> Option<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(u128::from_le_bytes(bytes).to_string())
}

struct Meter {
    database: Database,
    key: Option<String>,
    journal: Option<File>,
    sample: Option<Sample>,
    accepted_loads: BTreeSet<crate::experience::audit::WireLoad>,
}

thread_local! {
    // HttpProvider and provider callbacks are synchronous, including a PM
    // worker. Nested ledger calls restore their caller's scope on unwind.
    static CURRENT: RefCell<Option<Rc<RefCell<Meter>>>> = const { RefCell::new(None) };
}
pub(crate) struct Capture {
    meter: Rc<RefCell<Meter>>,
    previous: Option<Rc<RefCell<Meter>>>,
}
impl Capture {
    pub(crate) fn new(db: &Db, key: Option<String>, journal: Option<File>) -> Self {
        let meter = Rc::new(RefCell::new(Meter {
            database: db.into(),
            key,
            journal,
            sample: None,
            accepted_loads: BTreeSet::new(),
        }));
        let previous = CURRENT.replace(Some(meter.clone()));
        Self { meter, previous }
    }
    pub(crate) fn take_loads(&self) -> BTreeSet<crate::experience::audit::WireLoad> {
        std::mem::take(&mut self.meter.borrow_mut().accepted_loads)
    }
    pub(crate) fn finish(&self, state: &str) -> Option<RequestTiming> {
        self.finish_at(Instant::now(), wall_ms(), state)
    }
    fn finish_at(&self, end: Instant, wall: i64, state: &str) -> Option<RequestTiming> {
        let mut meter = self.meter.borrow_mut();
        let (start, t) = meter.sample.as_mut()?;
        t.ended_ms = Some(wall);
        t.elapsed_ms = Some(end.duration_since(*start).as_millis() as i64);
        t.end_state = Some(state.to_owned());
        if t.output == OutputKind::Awaiting {
            t.output = OutputKind::NoOutput;
        }
        let finished = t.clone();
        meter.publish();
        Some(finished)
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        CURRENT.set(self.previous.take());
        if let Some(key) = &self.meter.borrow().key {
            if let Ok(mut active) = ACTIVE.lock() {
                active.remove(key);
            }
        }
    }
}
impl Meter {
    fn write_journal(&mut self) {
        let (Some(key), Some(sample)) = (&self.key, &self.sample) else {
            return;
        };
        // The existing OS-owned reservation lock doubles as a bounded crash
        // journal. Append complete milestones so a torn final write cannot
        // erase dispatch. No SQL writer wait between consent and transport.
        if let Some(journal) = &mut self.journal {
            if let Ok(mut line) = serde_json::to_vec(&(key, &sample.1)) {
                line.push(b'\n');
                let _ = journal.write_all(&line);
            }
        }
    }
    fn publish(&mut self) {
        self.write_journal();
        let (Some(key), Some(sample)) = (&self.key, &self.sample) else {
            return;
        };
        if let Ok(mut active) = ACTIVE.lock() {
            active.insert(key.clone(), (self.database.clone(), sample.clone()));
        }
    }
}
pub(crate) fn provider_call(provider: &dyn crate::provider::ModelProvider, streaming: bool) {
    if !provider.measures_transport() {
        dispatched(TimingSource::Provider, streaming);
    }
}
pub(crate) fn dispatched(source: TimingSource, streaming: bool) {
    dispatched_at(source, streaming, Instant::now(), wall_ms());
}
pub(crate) fn dispatched_at(source: TimingSource, streaming: bool, tick: Instant, wall: i64) {
    CURRENT.with_borrow(|scope| {
        let Some(scope) = scope else { return };
        let mut m = scope.borrow_mut();
        if m.sample.is_some() {
            return;
        }
        m.sample = Some((
            tick,
            RequestTiming {
                source,
                end_state: None,
                started_ms: wall,
                ended_ms: None,
                elapsed_ms: None,
                first_ms: None,
                output: if streaming {
                    OutputKind::Awaiting
                } else {
                    OutputKind::NonStreaming
                },
            },
        ));
        m.publish();
    });
}
/// R05: a transport-start timestamp precedes DNS/connect and cannot prove
/// which body was sent. The HTTP adapter calls this after receiving success
/// headers, including when decoding the reply subsequently fails.
pub(crate) fn direct_acceptance(response: &ureq::http::Response<ureq::Body>) -> bool {
    use ureq::ResponseExt;
    response.status().is_success() && matches!(response.get_redirect_history(), Some([_]))
}

pub(crate) fn http_accepted(
    response: &ureq::http::Response<ureq::Body>,
    body: &serde_json::Value,
    req: &crate::provider::ChatRequest,
) {
    // A redirect may replace POST with GET. Only the direct endpoint's 2xx
    // can witness receipt of this particular serialized body.
    if !direct_acceptance(response) {
        return;
    }
    CURRENT.with_borrow(|scope| {
        if let Some(scope) = scope {
            scope
                .borrow_mut()
                .accepted_loads
                .extend(crate::experience::audit::bind_results(
                    req,
                    crate::experience::audit::accepted_results(body),
                ));
        }
    });
}

pub(crate) fn non_streaming() {
    CURRENT.with_borrow(|scope| {
        let Some(scope) = scope else { return };
        let mut m = scope.borrow_mut();
        if let Some((_, t)) = &mut m.sample {
            if t.output == OutputKind::Awaiting {
                t.output = OutputKind::NonStreaming;
                m.publish();
            }
        }
    });
}
pub(crate) fn delta(d: &StreamDelta) {
    delta_at(d, Instant::now);
}
fn delta_at(d: &StreamDelta, now: impl FnOnce() -> Instant) {
    let kind = match d {
        StreamDelta::Text(s) if !s.is_empty() => OutputKind::Text,
        StreamDelta::Thinking(s) if !s.is_empty() => OutputKind::Thinking,
        _ => return,
    };
    CURRENT.with_borrow(|scope| {
        let Some(scope) = scope else { return };
        let mut m = scope.borrow_mut();
        if let Some((start, t)) = &mut m.sample {
            if t.output == OutputKind::Awaiting {
                t.output = kind;
                t.first_ms = Some(now().duration_since(*start).as_millis() as i64);
                m.publish();
            }
        }
    });
}

// Only read the tiny journal after acquiring the same OS lock. Never fit an
// end timestamp to the recovery clock or deserialize provider data.
pub(crate) fn recover(db: &Db, project: &str, id: &str, mut file: &File) -> rusqlite::Result<()> {
    let mut bytes = vec![];
    if file.seek(SeekFrom::Start(0)).is_err() || file.take(2048).read_to_end(&mut bytes).is_err() {
        return Ok(());
    }
    for line in bytes.split(|b| *b == b'\n').rev() {
        if let Ok((key, t)) = serde_json::from_slice::<(String, RequestTiming)>(line) {
            if t.ended_ms.is_some() == t.elapsed_ms.is_some() {
                let data = serde_json::to_string(&t).ok();
                let args = params![data, project, id, key];
                if db.conn().execute("UPDATE usage SET request_timing=?1 WHERE project_id=?2 AND request_id=?3 AND timing_key=?4 AND request_state='pending' AND request_timing IS NULL AND (source IS NULL OR source!='kernel')",args)? == 0 {
                    db.conn().execute("UPDATE image_dispatches SET request_timing=?1 WHERE project_id=?2 AND request_id=?3 AND timing_key=?4",args)?;
                }
            }
            break;
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct RequestWait {
    pub after_request: String,
    pub before_request: Option<String>,
    #[ts(type = "number | null")]
    pub next_started_ms: Option<i64>,
    #[ts(type = "number | null")]
    pub live_elapsed_ms: Option<i64>,
    pub kind: String,
    #[ts(type = "number")]
    pub started_ms: i64,
    #[ts(type = "number | null")]
    pub ended_ms: Option<i64>,
    #[ts(type = "number | null")]
    pub elapsed_ms: Option<i64>,
    pub reason: Option<String>,
}

static WAITS: LazyLock<Mutex<HashMap<String, (Database, Instant)>>> =
    LazyLock::new(Default::default);
pub(crate) fn live_wait(db: &Db, key: &str) -> Option<i64> {
    let guard = WAITS.lock().ok()?;
    let (scope, start) = guard.get(key)?;
    (*scope == Database::from(db)).then(|| start.elapsed().as_millis() as i64)
}
pub(crate) struct Wait<'a> {
    db: &'a Db,
    project: &'a str,
    after: &'a str,
    key: Option<String>,
    start: Instant,
}
impl<'a> Wait<'a> {
    pub(crate) fn begin(
        db: &'a Db,
        project: &'a str,
        after: Option<&'a str>,
        kind: &str,
    ) -> Option<Self> {
        let after = after?;
        let start = Instant::now();
        let key = key();
        db.conn().execute("INSERT INTO request_waits(project_id,after_request,kind,started_ms,live_key) VALUES(?1,?2,?3,?4,?5)",params![project,after,kind,wall_ms(),key]).ok()?;
        if let Some(k) = &key {
            if let Ok(mut waits) = WAITS.lock() {
                waits.insert(k.clone(), (db.into(), start));
            }
        }
        Some(Self {
            key,
            db,
            project,
            after,
            start,
        })
    }
    pub(crate) fn end(self, reason: &str) {
        let elapsed = self.start.elapsed().as_millis() as i64;
        let _ = self.db.conn().execute("UPDATE request_waits SET ended_ms=?1,elapsed_ms=?2,reason=?3 WHERE project_id=?4 AND after_request=?5",params![wall_ms(),elapsed,reason,self.project,self.after]);
    }
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        if let Some(k) = &self.key {
            if let Ok(mut waits) = WAITS.lock() {
                waits.remove(k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(24))]
        #[test]
        fn first_nonempty_delta_and_finish_share_one_monotonic_origin(offset in 0u64..20000, tail in 0u64..20000, backwards in 1i64..9000) {
            let db=Db::open_in_memory().unwrap();
            let other=Db::open_in_memory().unwrap();
            let key=key().unwrap();
            let cap=Capture::new(&db, Some(key.clone()), None);
            let start=Instant::now();
            dispatched_at(TimingSource::Transport,true,start,12000);
            delta_at(&StreamDelta::Text(String::new()),||panic!("empty delta"));
            delta_at(&StreamDelta::Thinking("reason".into()),||start+Duration::from_millis(offset));
            delta_at(&StreamDelta::Text("answer".into()),||panic!("already measured"));
            proptest::prop_assert!(live(&other,&key).is_none());
            proptest::prop_assert!(live(&db,&key).is_some());
            let end=cap.finish_at(start+Duration::from_millis(offset+tail),12000-backwards,"succeeded").unwrap();
            proptest::prop_assert_eq!(live(&db,&key).unwrap().1, (offset+tail) as i64);
            drop(cap);
            proptest::prop_assert!(live(&db,&key).is_none());
            proptest::prop_assert_eq!(end.first_ms,Some(offset as i64));
            proptest::prop_assert_eq!(end.elapsed_ms,Some((offset+tail) as i64));
            proptest::prop_assert_eq!(end.output,OutputKind::Thinking);
            proptest::prop_assert!(end.ended_ms.unwrap()<end.started_ms);
        }
    }
    #[test]
    fn fallback_empty_and_nested_calls_keep_distinct_output_semantics() {
        let db = Db::open_in_memory().unwrap();
        let parent = Capture::new(&db, None, None);
        dispatched(TimingSource::Transport, true);
        let inner = Capture::new(&db, None, None);
        dispatched(TimingSource::Transport, true);
        non_streaming();
        delta(&StreamDelta::Text("assembled reply".into()));
        let result = inner.finish("succeeded").unwrap();
        drop(inner);
        assert_eq!(
            (result.output, result.first_ms),
            (OutputKind::NonStreaming, None)
        );
        let result = parent.finish("failed").unwrap();
        assert_eq!(
            (result.output, result.first_ms),
            (OutputKind::NoOutput, None)
        );
        let unsent = Capture::new(&db, None, None);
        assert!(unsent.finish("failed").is_none());
    }
}
