use std::collections::{BTreeSet, VecDeque};

fn rate(tokens: u64, ms: u64) -> Option<f64> {
    (ms > 0).then(|| tokens as f64 * 1000.0 / ms as f64)
}
/// One instance per local source, device and counter generation.
#[derive(Default)]
pub struct TimedRate(Option<(u64, u64)>);
impl TimedRate {
    pub fn sample(&mut self, timed_output_tokens: u64, timed_duration_ms: u64) -> Option<f64> {
        let (tokens, ms) = self.0.replace((timed_output_tokens, timed_duration_ms))?;
        rate(
            timed_output_tokens.checked_sub(tokens)?,
            timed_duration_ms.checked_sub(ms)?,
        )
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wait {
    Permission,
    BlockingTool(u64),
    Paused,
    Cooling,
    Switching,
}
pub enum Phase {
    FirstEvent,
    Generation,
    Visible(u64),
    Output(u64),
    Begin(Wait),
    End(Wait),
    ParallelTool,
    Stop,
}
#[derive(Default, Debug)]
pub struct Metrics {
    pub ttft_ms: Option<u64>,
    pub first_event_ms: Option<u64>,
    pub first_tool_ms: Option<u64>,
    pub active_generation_ms: u64,
    pub wall_ms: u64,
    pub live_tok_s: Option<f64>,
    pub visible_tok_s: Option<f64>,
}
pub struct Generation {
    start: u64,
    last: u64,
    generating: bool,
    stopped: bool,
    waiting: BTreeSet<Wait>,
    visible: VecDeque<(u64, u64)>,
    output: Option<u64>,
    metrics: Metrics,
}
impl Generation {
    pub fn new(dispatch_ms: u64) -> Self {
        Self {
            start: dispatch_ms,
            last: dispatch_ms,
            generating: false,
            stopped: false,
            waiting: BTreeSet::new(),
            visible: VecDeque::new(),
            output: None,
            metrics: Metrics::default(),
        }
    }
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }
    /// Monotonic request timestamps. Repeated pause IDs are idempotent;
    /// only the union of blocking waits closes the active interval.
    pub fn record(&mut self, at: u64, event: Phase) {
        if self.stopped || at < self.last {
            return;
        }
        let m = &mut self.metrics;
        if self.generating && self.waiting.is_empty() {
            m.active_generation_ms += at - self.last
        }
        self.last = at;
        m.wall_ms = at - self.start;
        m.first_event_ms.get_or_insert(m.wall_ms);
        if matches!(
            event,
            Phase::ParallelTool | Phase::Begin(Wait::BlockingTool(_))
        ) {
            m.first_tool_ms.get_or_insert(m.wall_ms);
        }
        match event {
            Phase::Generation => self.generating = true,
            Phase::Begin(w) => {
                self.waiting.insert(w);
            }
            Phase::End(w) => {
                self.waiting.remove(&w);
            }
            Phase::Visible(n) => {
                m.ttft_ms.get_or_insert(m.wall_ms);
                if self.generating && self.waiting.is_empty() {
                    if self.visible.back().is_some_and(|(_, t)| *t > n) {
                        self.visible.clear()
                    }
                    self.visible.push_back((m.active_generation_ms, n));
                }
                self.output = Some(n);
            }
            Phase::Output(n) => self.output = Some(n),
            Phase::Stop => self.stopped = true,
            _ => {}
        }
        while self
            .visible
            .front()
            .is_some_and(|(a, _)| m.active_generation_ms - a > 3000)
        {
            self.visible.pop_front();
        }
        m.visible_tok_s = self
            .visible
            .front()
            .zip(self.visible.back())
            .and_then(|((a, t), (b, u))| rate(u - t, b - a));
        m.live_tok_s = self.output.and_then(|n| rate(n, m.active_generation_ms));
    }
}
