//! O(1) per-topic byte index and 8 MiB slow-subscriber circuit breaker.
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// Hard per-subscriber unread lag budget (8 MiB).
pub const MAX_SUBSCRIBER_LAG_BYTES: usize = 8 * 1024 * 1024;
/// Reason emitted on `ServerFrame::ResyncRequired` when a slow subscriber trips the breaker.
pub const LAG_RESYNC_REASON: &str = "subscriber lag exceeded 8 MiB budget";
const WINDOW_CAPACITY: usize = 4_096;

#[derive(Clone, Debug, Default)]
pub struct TopicByteIndex {
    head_seq: u64,
    head_cum_bytes: u64,
    window: VecDeque<(u64, u64)>,
}

impl TopicByteIndex {
    /// Records an emitted event's JSON byte length and advances `head_cum_bytes` in O(1).
    pub fn record(&mut self, seq: u64, byte_len: u64) {
        if seq <= self.head_seq {
            return;
        }
        self.head_seq = seq;
        self.head_cum_bytes = self.head_cum_bytes.saturating_add(byte_len);
        self.push_window(seq, self.head_cum_bytes);
    }

    /// Synchronizes an authoritative `(seq, cum_bytes)` pair observed from SQLite.
    pub fn sync(&mut self, seq: u64, cum_bytes: u64) {
        if seq > self.head_seq || (seq == self.head_seq && cum_bytes > self.head_cum_bytes) {
            self.head_seq = seq;
            self.head_cum_bytes = cum_bytes;
            self.push_window(seq, cum_bytes);
        }
    }

    fn push_window(&mut self, seq: u64, cum_bytes: u64) {
        if self.window.back().is_some_and(|&(s, _)| s == seq) {
            if let Some(back) = self.window.back_mut() {
                back.1 = cum_bytes;
            }
            return;
        }
        self.window.push_back((seq, cum_bytes));
        while self.window.len() > WINDOW_CAPACITY {
            self.window.pop_front();
        }
    }

    #[must_use]
    pub const fn head_seq(&self) -> u64 {
        self.head_seq
    }

    #[must_use]
    pub const fn head_cum_bytes(&self) -> u64 {
        self.head_cum_bytes
    }

    /// Looks up cumulative bytes at `seq` inside the bounded window.
    #[must_use]
    pub fn cum_bytes_at(&self, seq: u64) -> Option<u64> {
        if seq == 0 {
            return Some(0);
        }
        let (a, b) = self.window.as_slices();
        a.binary_search_by_key(&seq, |&(s, _)| s)
            .ok()
            .map(|i| a[i].1)
            .or_else(|| {
                b.binary_search_by_key(&seq, |&(s, _)| s)
                    .ok()
                    .map(|i| b[i].1)
            })
    }

    /// Computes unread lag in O(1) without scanning SQLite.
    #[must_use]
    pub const fn lag_bytes(&self, sent_cum_bytes: u64) -> u64 {
        self.head_cum_bytes.saturating_sub(sent_cum_bytes)
    }

    #[must_use]
    pub const fn exceeds_budget(&self, sent_cum_bytes: u64) -> bool {
        self.lag_bytes(sent_cum_bytes) > MAX_SUBSCRIBER_LAG_BYTES as u64
    }
}

#[derive(Clone, Default)]
pub(in crate::transport::wire) struct ByteIndexMap(Arc<Mutex<HashMap<String, TopicByteIndex>>>);

impl ByteIndexMap {
    pub(in crate::transport::wire) fn sync(&self, key: &str, seq: u64, cum_bytes: u64) {
        if let Ok(mut map) = self.0.lock() {
            map.entry(key.to_owned()).or_default().sync(seq, cum_bytes);
        }
    }

    pub(in crate::transport::wire) fn check_exceeded(
        &self,
        key: &str,
        sent_cum_bytes: u64,
    ) -> Option<u64> {
        let map = self.0.lock().ok()?;
        let idx = map.get(key)?;
        idx.exceeds_budget(sent_cum_bytes).then_some(idx.head_seq())
    }

    pub(in crate::transport::wire) fn cum_bytes_at(&self, key: &str, seq: u64) -> Option<u64> {
        let map = self.0.lock().ok()?;
        map.get(key)?.cum_bytes_at(seq)
    }

    pub(in crate::transport::wire) fn remove(&self, key: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(key);
        }
    }
}
