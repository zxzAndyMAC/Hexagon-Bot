use std::collections::{BTreeSet, VecDeque};

fn rate(tokens: u64, ms: u64) -> Option<f64> {
    (ms > 0).then(|| tokens as f64 * 1000.0 / ms as f64)
}
/// One instance per local source, device and counter generation.
#[derive(Default)]
pub struct TimedRate(hex_core::TimedOutputRateEstimator);
impl TimedRate {
    pub fn sample(&mut self, tokens: u64, ms: u64) -> Option<f64> {
        self.0.observe(tokens, ms)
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
    Reasoning,
    /// First nonempty committed EmitVisibleText, even with no token counters.
    VisibleText,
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
    pub speed_output: Option<u64>,
    /// Request output deltas measured during generation, never inferred from chunks.
    pub window_tok_s: Option<f64>,
}
pub struct Generation {
    start: u64,
    last: u64,
    generating: bool,
    stopped: bool,
    waiting: BTreeSet<Wait>,
    visible: VecDeque<(u64, u64)>,
    samples: VecDeque<(u64, u64)>,
    reasoning_timed: bool,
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
            samples: VecDeque::new(),
            reasoning_timed: false,
            metrics: Metrics::default(),
        }
    }
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }
    /// Feed the matching request's committed effects in lane order, at the
    /// original monotonic observation time. Never retain text or account IDs.
    pub fn effect(&mut self, at: hex_core::LogicalTime, effect: &hex_core::DomainEffect) {
        match effect {
            hex_core::DomainEffect::EmitVisibleText { text, .. } if !text.is_empty() => {
                self.record(at.as_u64(), Phase::VisibleText)
            }
            hex_core::DomainEffect::RecordUsage {
                delta,
                late_fenced: false,
            } => self.record_usage(at, delta),
            _ => {}
        }
    }
    /// One Generation per request. Feed only accepted request-plane effects.
    /// Reconciliation, replay, price corrections and increments are not live samples.
    pub fn record_usage(&mut self, at: hex_core::LogicalTime, delta: &hex_core::UsageDelta) {
        use hex_core::{CounterBasis, CounterScope, MeasurementSource, UsageEventOrigin};
        if delta.origin == UsageEventOrigin::Live
            && delta.scope == CounterScope::Request
            && delta.measurement_source == MeasurementSource::Exact
            && matches!(delta.basis, CounterBasis::Cumulative | CounterBasis::Final)
        {
            self.record_counts(at.as_u64(), delta.counts);
        }
    }

    fn record_counts(&mut self, at: u64, counts: hex_core::TokenCounts) {
        let Some(total) = counts.normalize().output_total else {
            return;
        };
        if self.stopped || at < self.last {
            return;
        }
        if total <= 1 && self.metrics.ttft_ms.is_none() && !self.reasoning_timed {
            // A message_start placeholder is not a timed generation sample.
            self.metrics.speed_output.get_or_insert(0);
            return;
        }
        let speed = if self.reasoning_timed {
            total
        } else {
            total.saturating_sub(counts.reasoning.unwrap_or(0))
        };
        self.record(at, Phase::Generation);
        self.record(at, Phase::Output(speed));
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
            Phase::Reasoning => {
                self.generating = true;
                self.reasoning_timed = true;
            }
            Phase::Begin(w) => {
                self.waiting.insert(w);
            }
            Phase::End(w) => {
                self.waiting.remove(&w);
            }
            Phase::VisibleText => {
                self.generating = true;
                m.ttft_ms.get_or_insert(m.wall_ms);
            }
            Phase::Visible(n) => {
                m.ttft_ms.get_or_insert(m.wall_ms);
                if self.generating && self.waiting.is_empty() {
                    if self.visible.back().is_some_and(|(_, t)| *t > n) {
                        self.visible.clear()
                    }
                    self.visible.push_back((m.active_generation_ms, n));
                }
                m.speed_output = Some(n);
            }
            Phase::Output(n) => {
                if self.generating && self.waiting.is_empty() {
                    if self.samples.back().is_some_and(|(_, prev)| *prev > n) {
                        self.samples.clear()
                    }
                    if self
                        .samples
                        .back()
                        .is_some_and(|(at, _)| *at == m.active_generation_ms)
                    {
                        self.samples.pop_back();
                    }
                    self.samples.push_back((m.active_generation_ms, n));
                }
                m.speed_output = Some(n)
            }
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
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| m.active_generation_ms - *at > 3000)
        {
            self.samples.pop_front();
        }
        m.window_tok_s = self
            .samples
            .front()
            .zip(self.samples.back())
            .and_then(|((a, t), (b, u))| rate(u - t, b - a));
        m.visible_tok_s = self
            .visible
            .front()
            .zip(self.visible.back())
            .and_then(|((a, t), (b, u))| rate(u - t, b - a));
        m.live_tok_s = m
            .speed_output
            .filter(|n| *n > 0)
            .and_then(|n| rate(n, m.active_generation_ms));
    }
}

#[test]
fn delayed_counts_do_not_move_ttft_or_invent_a_window() {
    let mut g = Generation::new(100);
    g.record(120, Phase::FirstEvent);
    g.record(150, Phase::VisibleText);
    g.record(200, Phase::Output(2));
    assert_eq!(g.metrics().ttft_ms, Some(50));
    assert_eq!(g.metrics().window_tok_s, None);
    g.record(1200, Phase::Output(12));
    assert_eq!(g.metrics().window_tok_s, Some(10.0));
    g.record(3300, Phase::Output(33));
    assert_eq!(g.metrics().window_tok_s, Some(10.0));
    g.record(3400, Phase::Output(1));
    assert_eq!(g.metrics().window_tok_s, None);
}

#[test]
fn overlapping_ten_second_waits_exclude_only_the_union() {
    let mut seed = 0x959_u32;
    for first in [Wait::Permission, Wait::BlockingTool(1)] {
        for _ in 0..64 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let offset = u64::from(seed % 10_000);
            let mut g = Generation::new(0);
            g.record(100, Phase::Generation);
            g.record(200, Phase::VisibleText);
            g.record(600, Phase::Begin(first));
            g.record(600 + offset, Phase::Begin(Wait::BlockingTool(2)));
            g.record(10600, Phase::End(first));
            g.record(10600 + offset, Phase::End(Wait::BlockingTool(2)));
            g.record(11100 + offset, Phase::Output(40));
            g.record(11100 + offset, Phase::Stop);
            assert_eq!(g.metrics().active_generation_ms, 1000);
            assert_eq!(g.metrics().ttft_ms, Some(200));
            assert_eq!(g.metrics().live_tok_s, Some(40.0));
        }
    }
}

#[test]
fn inv_v411_sec6_reasoning_tracks_only_timed_output() {
    for timed in [false, true] {
        let mut g = Generation::new(0);
        g.record_counts(
            10,
            hex_core::TokenCounts {
                output: Some(1),
                ..Default::default()
            },
        );
        assert_eq!(g.metrics().live_tok_s, None);
        if timed {
            g.record(100, Phase::Reasoning);
        }
        g.record(1100, Phase::VisibleText);
        assert_eq!(g.metrics().ttft_ms, Some(1100));
        assert_eq!(g.metrics().live_tok_s, None);
        g.record_counts(
            1210,
            hex_core::TokenCounts {
                output: Some(130),
                reasoning: Some(119),
                reasoning_included_in_output: true,
                ..Default::default()
            },
        );
        let metrics = g.metrics();
        assert_eq!(metrics.speed_output, Some(if timed { 130 } else { 11 }));
        assert_eq!(metrics.active_generation_ms, if timed { 1110 } else { 110 });
        if !timed {
            assert_eq!(metrics.live_tok_s, Some(100.0));
        }
    }
}
