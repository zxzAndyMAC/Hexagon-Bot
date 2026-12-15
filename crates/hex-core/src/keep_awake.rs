//! Wave 3 Keep Awake lease state machine (`KeepAwakeTracker`).
//!
//! Driven exclusively by monotonic [`LogicalTime`] (immune to wall-clock rollback).
//! Enforces bounded lease TTLs, bounded active lease counts, idempotent/deduplicated
//! lease release, and exact `Inactive <-> Active` system power assertion transitions so
//! zero OS assertions can leak on repeated release, scope revocation, or lease expiry.

use core::fmt;
use core::str::FromStr;
use std::collections::BTreeMap;

use crate::id::{IdGen, SessionId, TurnId, UuidParseError, UuidV7};
use crate::time::LogicalTime;

/// Default maximum lease TTL (4 hours in milliseconds).
pub const DEFAULT_KEEP_AWAKE_MAX_TTL_MS: u64 = 4 * 60 * 60 * 1_000;

/// Default maximum concurrently tracked Keep Awake leases.
pub const DEFAULT_KEEP_AWAKE_MAX_LEASES: usize = 64;

/// User-facing Keep Awake operating policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeepAwakeMode {
    Off,
    #[default]
    AutoWhileActive,
    AlwaysOn,
}

/// Nominal identifier for a Keep Awake lease (cannot be swapped with other UUID IDs).
///
/// ```compile_fail,E0308
/// use hex_core::{DeterministicIdGen, KeepAwakeLeaseId, TurnId};
/// fn take_lease(_id: KeepAwakeLeaseId) {}
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 77);
/// let turn_id = TurnId::generate(&mut id_gen);
/// take_lease(turn_id);
/// ```
///
/// Positive control:
/// ```
/// use hex_core::{DeterministicIdGen, KeepAwakeLeaseId};
/// fn take_lease(id: KeepAwakeLeaseId) -> KeepAwakeLeaseId { id }
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 77);
/// let lease_id = KeepAwakeLeaseId::generate(&mut id_gen);
/// assert_eq!(take_lease(lease_id), lease_id);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeepAwakeLeaseId(UuidV7);

impl KeepAwakeLeaseId {
    #[must_use]
    pub const fn from_uuid(uuid: UuidV7) -> Self {
        Self(uuid)
    }

    #[must_use]
    pub fn generate(id_gen: &mut dyn IdGen) -> Self {
        Self(id_gen.next_uuid_v7())
    }

    #[must_use]
    pub const fn as_uuid(self) -> UuidV7 {
        self.0
    }
}

impl fmt::Display for KeepAwakeLeaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl FromStr for KeepAwakeLeaseId {
    type Err = UuidParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.parse()?))
    }
}

/// Logical owner scope of a Keep Awake lease.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeepAwakeLeaseScope {
    Turn(TurnId),
    Session(SessionId),
    BackgroundTask(String),
    ManualHold,
}

/// Validated configuration limits for [`KeepAwakeTracker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeepAwakeConfig {
    max_lease_ttl_ms: u64,
    max_active_leases: usize,
}

impl KeepAwakeConfig {
    /// Constructs a validated Keep Awake config (`max_lease_ttl_ms > 0`, `max_active_leases > 0`).
    pub const fn new(
        max_lease_ttl_ms: u64,
        max_active_leases: usize,
    ) -> Result<Self, KeepAwakeError> {
        if max_lease_ttl_ms == 0 {
            return Err(KeepAwakeError::InvalidConfigMaxTtl);
        }
        if max_active_leases == 0 {
            return Err(KeepAwakeError::InvalidConfigMaxLeases);
        }
        Ok(Self {
            max_lease_ttl_ms,
            max_active_leases,
        })
    }

    #[must_use]
    pub const fn max_lease_ttl_ms(self) -> u64 {
        self.max_lease_ttl_ms
    }

    #[must_use]
    pub const fn max_active_leases(self) -> usize {
        self.max_active_leases
    }
}

impl Default for KeepAwakeConfig {
    fn default() -> Self {
        Self {
            max_lease_ttl_ms: DEFAULT_KEEP_AWAKE_MAX_TTL_MS,
            max_active_leases: DEFAULT_KEEP_AWAKE_MAX_LEASES,
        }
    }
}

/// Side effect emitted to the host power-assertion adapter ONLY on edge transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeepAwakeEffect {
    AcquireSystemAssertion,
    ReleaseSystemAssertion,
}

/// Validation and capacity errors returned by [`KeepAwakeConfig::new`] and [`KeepAwakeTracker::acquire`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepAwakeError {
    InvalidConfigMaxTtl,
    InvalidConfigMaxLeases,
    InvalidTtl,
    ExpiryOverflow,
    TtlExceedsLimit { requested_ms: u64, max_ms: u64 },
    DuplicateLeaseId(KeepAwakeLeaseId),
    MaxLeasesReached { limit: usize },
    EmptyReason,
}

impl fmt::Display for KeepAwakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfigMaxTtl => f.write_str("max_lease_ttl_ms must be greater than zero"),
            Self::InvalidConfigMaxLeases => {
                f.write_str("max_active_leases must be greater than zero")
            }
            Self::InvalidTtl => f.write_str("lease ttl_ms must be greater than zero"),
            Self::ExpiryOverflow => {
                f.write_str("lease expiry overflows monotonic LogicalTime")
            }
            Self::TtlExceedsLimit {
                requested_ms,
                max_ms,
            } => write!(
                f,
                "lease ttl {requested_ms}ms exceeds configured limit {max_ms}ms"
            ),
            Self::DuplicateLeaseId(id) => write!(f, "keep awake lease `{id}` is already active"),
            Self::MaxLeasesReached { limit } => {
                write!(f, "keep awake active lease limit ({limit}) reached")
            }
            Self::EmptyReason => f.write_str("keep awake lease reason must not be empty"),
        }
    }
}

impl std::error::Error for KeepAwakeError {}

/// Immutable read-only view of an active Keep Awake lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeepAwakeLeaseRecord {
    pub lease_id: KeepAwakeLeaseId,
    pub scope: KeepAwakeLeaseScope,
    pub reason: String,
    pub acquired_at: LogicalTime,
    pub expires_at: LogicalTime,
}

/// Pure sans-I/O Keep Awake lease state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeepAwakeTracker {
    config: KeepAwakeConfig,
    mode: KeepAwakeMode,
    assertion_active: bool,
    leases: BTreeMap<KeepAwakeLeaseId, KeepAwakeLeaseRecord>,
}

impl KeepAwakeTracker {
    /// Creates a new tracker in [`KeepAwakeMode::AutoWhileActive`] with no active assertion.
    #[must_use]
    pub const fn new(config: KeepAwakeConfig) -> Self {
        Self {
            config,
            mode: KeepAwakeMode::AutoWhileActive,
            assertion_active: false,
            leases: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn mode(&self) -> KeepAwakeMode {
        self.mode
    }

    #[must_use]
    pub const fn config(&self) -> KeepAwakeConfig {
        self.config
    }

    #[must_use]
    pub fn active_lease_count(&self) -> usize {
        self.leases.len()
    }

    #[must_use]
    pub const fn assertion_active(&self) -> bool {
        self.assertion_active
    }

    #[must_use]
    pub fn earliest_expiry(&self) -> Option<LogicalTime> {
        self.leases.values().map(|rec| rec.expires_at).min()
    }

    #[must_use]
    pub fn has_lease(&self, id: KeepAwakeLeaseId) -> bool {
        self.leases.contains_key(&id)
    }

    #[must_use]
    pub fn lease(&self, id: KeepAwakeLeaseId) -> Option<&KeepAwakeLeaseRecord> {
        self.leases.get(&id)
    }

    /// Updates [`KeepAwakeMode`] after pruning expired leases at `now`.
    #[must_use]
    pub fn set_mode(&mut self, mode: KeepAwakeMode, now: LogicalTime) -> Vec<KeepAwakeEffect> {
        self.prune_expired(now);
        self.mode = mode;
        self.reconcile_assertion()
    }

    /// Acquires a bounded lease at monotonic time `now`.
    ///
    /// Transactional: if validation fails, tracker state is NOT mutated and no assertion
    /// transition effect is lost.
    pub fn acquire(
        &mut self,
        lease_id: KeepAwakeLeaseId,
        scope: KeepAwakeLeaseScope,
        ttl_ms: u64,
        reason: impl Into<String>,
        now: LogicalTime,
    ) -> Result<Vec<KeepAwakeEffect>, KeepAwakeError> {
        if ttl_ms == 0 {
            return Err(KeepAwakeError::InvalidTtl);
        }
        if ttl_ms > self.config.max_lease_ttl_ms {
            return Err(KeepAwakeError::TtlExceedsLimit {
                requested_ms: ttl_ms,
                max_ms: self.config.max_lease_ttl_ms,
            });
        }
        let reason_str = reason.into();
        if reason_str.trim().is_empty() {
            return Err(KeepAwakeError::EmptyReason);
        }
        let expires_at = now
            .checked_add(ttl_ms)
            .ok_or(KeepAwakeError::ExpiryOverflow)?;
        if self
            .leases
            .get(&lease_id)
            .is_some_and(|rec| now < rec.expires_at)
        {
            return Err(KeepAwakeError::DuplicateLeaseId(lease_id));
        }
        let live_count = self
            .leases
            .values()
            .filter(|rec| now < rec.expires_at)
            .count();
        if live_count >= self.config.max_active_leases {
            return Err(KeepAwakeError::MaxLeasesReached {
                limit: self.config.max_active_leases,
            });
        }

        self.prune_expired(now);
        self.leases.insert(
            lease_id,
            KeepAwakeLeaseRecord {
                lease_id,
                scope,
                reason: reason_str,
                acquired_at: now,
                expires_at,
            },
        );
        Ok(self.reconcile_assertion())
    }

    /// Idempotently releases `lease_id` at monotonic time `now`.
    ///
    /// Releasing an unknown, already-released, or already-expired lease never panics,
    /// never underflows, and still prunes expired leases cleanly.
    #[must_use]
    pub fn release(&mut self, lease_id: KeepAwakeLeaseId, now: LogicalTime) -> Vec<KeepAwakeEffect> {
        self.prune_expired(now);
        self.leases.remove(&lease_id);
        self.reconcile_assertion()
    }

    /// Revokes every lease belonging to `scope` and drops the system assertion if count hits zero.
    #[must_use]
    pub fn revoke_scope(
        &mut self,
        scope: &KeepAwakeLeaseScope,
        now: LogicalTime,
    ) -> Vec<KeepAwakeEffect> {
        self.prune_expired(now);
        self.leases.retain(|_, rec| &rec.scope != scope);
        self.reconcile_assertion()
    }

    /// Advances monotonic time to `now`, pruning leases with `expires_at <= now`.
    #[must_use]
    pub fn tick(&mut self, now: LogicalTime) -> Vec<KeepAwakeEffect> {
        self.prune_expired(now);
        self.reconcile_assertion()
    }

    fn prune_expired(&mut self, now: LogicalTime) {
        self.leases.retain(|_, rec| now < rec.expires_at);
    }

    fn reconcile_assertion(&mut self) -> Vec<KeepAwakeEffect> {
        let should_be_active = match self.mode {
            KeepAwakeMode::Off => false,
            KeepAwakeMode::AlwaysOn => true,
            KeepAwakeMode::AutoWhileActive => !self.leases.is_empty(),
        };
        if !self.assertion_active && should_be_active {
            self.assertion_active = true;
            vec![KeepAwakeEffect::AcquireSystemAssertion]
        } else if self.assertion_active && !should_be_active {
            self.assertion_active = false;
            vec![KeepAwakeEffect::ReleaseSystemAssertion]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    #[test]
    fn duplicate_release_and_expiry_converge_to_zero_without_leak() {
        let mut ids = DeterministicIdGen::new(1_700_000_000_000, 11);
        let cfg = KeepAwakeConfig::default();
        let mut tracker = KeepAwakeTracker::new(cfg);

        let l1 = KeepAwakeLeaseId::generate(&mut ids);
        let l2 = KeepAwakeLeaseId::generate(&mut ids);
        let turn = TurnId::generate(&mut ids);

        let e1 = tracker.acquire(
            l1,
            KeepAwakeLeaseScope::Turn(turn),
            10_000,
            "active turn",
            LogicalTime::new(1_000),
        );
        assert_eq!(e1, Ok(vec![KeepAwakeEffect::AcquireSystemAssertion]));
        assert!(tracker.assertion_active());
        assert_eq!(tracker.active_lease_count(), 1);

        let e2 = tracker.acquire(
            l2,
            KeepAwakeLeaseScope::ManualHold,
            5_000,
            "manual hold",
            LogicalTime::new(2_000),
        );
        assert_eq!(e2, Ok(Vec::new()));
        assert_eq!(tracker.active_lease_count(), 2);
        assert_eq!(tracker.earliest_expiry(), Some(LogicalTime::new(7_000)));

        // Duplicate release of l1 is idempotent
        assert_eq!(tracker.release(l1, LogicalTime::new(3_000)), Vec::new());
        assert_eq!(tracker.release(l1, LogicalTime::new(3_000)), Vec::new());
        assert_eq!(tracker.active_lease_count(), 1);
        assert!(tracker.assertion_active());

        // Tick at exact expiry of l2 (7_000) releases assertion cleanly
        assert_eq!(
            tracker.tick(LogicalTime::new(7_000)),
            vec![KeepAwakeEffect::ReleaseSystemAssertion]
        );
        assert_eq!(tracker.active_lease_count(), 0);
        assert!(!tracker.assertion_active());

        // Further releases emit nothing
        assert_eq!(tracker.release(l2, LogicalTime::new(8_000)), Vec::new());
        assert_eq!(tracker.active_lease_count(), 0);
    }
}
