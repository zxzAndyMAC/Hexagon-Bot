#![forbid(unsafe_code)]
//! Host-supplied monotonic milliseconds and jitter seeds. Reconnect outcomes
//! affect subscriptions only; there is deliberately no command replay action.

use crate::{Entropy, SeededEntropy};

const MIN_DELAY_MS: u64 = 150;
const MAX_DELAY_MS: u64 = 30_000;

pub fn backoff_ms(attempt: u32, seed: u64) -> u64 {
    let cap = (MIN_DELAY_MS << attempt.min(8)).min(MAX_DELAY_MS);
    MIN_DELAY_MS + SeededEntropy::from_seed(seed).next_u64() % (cap - MIN_DELAY_MS + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connected { epoch: u64 },
    Sleeping,
    WakeRacing { wake_epoch: u64, deadline_ms: u64 },
    BackoffWait { attempt: u32, next_delay_ms: u64 },
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectAction {
    ResumeFromLastSeq,
    ResyncSnapshot,
    Retry,
}

pub struct ReconnectTicket(u64);

pub struct ConnectionSupervisor {
    state: ConnectionState,
    daemon_epoch: u64,
    wake_epoch: u64,
    due_ms: u64,
    sequence: u64,
    in_flight: bool,
}

impl ConnectionSupervisor {
    pub fn new(epoch: u64) -> Self {
        Self {
            state: ConnectionState::Connected { epoch },
            daemon_epoch: epoch,
            wake_epoch: 0,
            due_ms: 0,
            sequence: 0,
            in_flight: false,
        }
    }
    pub fn state(&self) -> ConnectionState {
        self.state
    }

    fn backoff(&mut self, attempt: u32, now_ms: u64, seed: u64) {
        let next_delay_ms = backoff_ms(attempt, seed);
        self.due_ms = now_ms.saturating_add(next_delay_ms);
        self.state = ConnectionState::BackoffWait {
            attempt,
            next_delay_ms,
        };
    }

    pub fn disconnected(&mut self, now_ms: u64, seed: u64) -> bool {
        if !matches!(self.state, ConnectionState::Connected { .. }) {
            return false;
        }
        self.backoff(0, now_ms, seed);
        true
    }

    pub fn sleep(&mut self) {
        if self.state != ConnectionState::Stopped {
            self.in_flight = false;
            self.state = ConnectionState::Sleeping;
        }
    }

    /// A newer wake interrupts a timer. An already running connection attempt
    /// is shared by the race instead of starting another dial.
    pub fn wake(&mut self, wake_epoch: u64, now_ms: u64) -> bool {
        if self.state == ConnectionState::Stopped || wake_epoch <= self.wake_epoch {
            return false;
        }
        self.wake_epoch = wake_epoch;
        self.state = ConnectionState::WakeRacing {
            wake_epoch,
            deadline_ms: now_ms.saturating_add(MIN_DELAY_MS),
        };
        true
    }

    pub fn begin_attempt(&mut self, now_ms: u64) -> Option<ReconnectTicket> {
        if self.in_flight {
            return None;
        }
        match self.state {
            ConnectionState::BackoffWait { .. } if now_ms >= self.due_ms => {}
            ConnectionState::WakeRacing { .. } => {}
            _ => return None,
        }
        self.sequence = self.sequence.checked_add(1)?;
        self.in_flight = true;
        Some(ReconnectTicket(self.sequence))
    }

    pub fn finish(
        &mut self,
        ticket: ReconnectTicket,
        daemon_epoch: Option<u64>,
        now_ms: u64,
        seed: u64,
    ) -> Option<ReconnectAction> {
        if !self.in_flight || ticket.0 != self.sequence {
            return None;
        }
        self.in_flight = false;
        if let Some(epoch) = daemon_epoch {
            self.state = ConnectionState::Connected { epoch };
            let previous = std::mem::replace(&mut self.daemon_epoch, epoch);
            return Some(if previous == epoch {
                ReconnectAction::ResumeFromLastSeq
            } else {
                ReconnectAction::ResyncSnapshot
            });
        }
        let attempt = match self.state {
            ConnectionState::BackoffWait { attempt, .. } => attempt.saturating_add(1),
            _ => 0,
        };
        self.backoff(attempt, now_ms, seed);
        Some(ReconnectAction::Retry)
    }

    pub fn stop(&mut self) {
        self.state = ConnectionState::Stopped;
        self.in_flight = false;
    }
}
