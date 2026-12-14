use hex_core::{AttemptEpoch, BotId, SessionId, TurnId};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsageRecord {
    pub host: u64,
    pub billing_scope: u64,
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub epoch: AttemptEpoch,
    pub attempt: u64,
    pub request: String,
    pub counter_domain: u64,
}
/// Uncached input, exclusive cache buckets, output including reasoning.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub input: u64,
    pub output: u64,
    pub read: u64,
    pub write: u64,
    pub reasoning: u64,
}
impl Counts {
    pub fn inclusive(input: u64, read: u64, output: u64, reasoning: u64) -> Option<Self> {
        (reasoning <= output).then_some(())?;
        Some(Self {
            input: input.checked_sub(read)?,
            output,
            read,
            write: 0,
            reasoning,
        })
    }
    pub fn total(self) -> u128 {
        [self.input, self.output, self.read, self.write]
            .into_iter()
            .map(u128::from)
            .sum()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Quality {
    Estimate,
    Observed,
    Protocol,
    Native,
    Invoice,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    Delta,
    Cumulative,
    Final,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub source: u64,
    pub seq: u64,
    pub quality: Quality,
    pub basis: Basis,
    pub value: u64,
    pub replay: bool,
}
#[derive(Default)]
struct Counter {
    value: u64,
    last: Option<u64>,
    closed: bool,
    seen: HashSet<u64>,
}
#[derive(Default)]
struct Request {
    sources: HashMap<(u64, Quality), Counter>,
    winner: Option<(u64, Quality)>,
}
#[derive(Default)]
pub struct UsageProjector {
    requests: HashMap<UsageRecord, Request>,
}
impl UsageProjector {
    pub fn total(&self, key: &UsageRecord) -> u64 {
        self.requests
            .get(key)
            .and_then(|r| r.sources.get(&r.winner?))
            .map_or(0, |s| s.value)
    }
    pub fn temporary(&self, key: &UsageRecord) -> u64 {
        if self
            .requests
            .get(key)
            .and_then(|r| r.winner)
            .is_some_and(|(_, q)| q <= Quality::Observed)
        {
            self.total(key)
        } else {
            0
        }
    }
    /// Returns the signed ledger adjustment. Same request across sources is
    /// replacement, not addition. Replay is distinct from a late invoice.
    pub fn ingest(&mut self, key: &UsageRecord, s: Sample) -> Option<i128> {
        if s.replay {
            return None;
        }
        let before = self.total(key);
        let req = self.requests.entry(key.clone()).or_default();
        let id = (s.source, s.quality);
        let c = req.sources.entry(id).or_default();
        if c.seen.contains(&s.seq) || c.closed && s.basis != Basis::Final {
            return None;
        }
        if s.basis != Basis::Delta && c.last.is_some_and(|n| s.seq <= n) {
            return None;
        }
        c.value = match s.basis {
            Basis::Delta => c.value.checked_add(s.value)?,
            Basis::Cumulative => c.value.max(s.value),
            Basis::Final => {
                c.closed = true;
                s.value
            }
        };
        c.last = Some(c.last.map_or(s.seq, |n| n.max(s.seq)));
        c.seen.insert(s.seq);
        let closed = c.closed;
        if req.winner.is_none_or(|old| {
            old == id
                || old.1 < s.quality
                || old.1 == s.quality && closed && !req.sources[&old].closed
        }) {
            req.winner = Some(id)
        }
        Some(i128::from(self.total(key)) - i128::from(before))
    }
}
/// First sample of a session-wide cumulative counter establishes a baseline.
#[derive(Default)]
pub struct SessionCounter(Option<(u64, u64)>);
impl SessionCounter {
    pub fn delta(&mut self, seq: u64, value: u64) -> Option<u64> {
        if self.0.is_some_and(|(prev, _)| seq <= prev) {
            return None;
        }
        let (_, last) = self.0.replace((seq, value))?;
        value.checked_sub(last)
    }
}
