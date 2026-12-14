//! RFC 9562 UUIDv7, deterministic ID generation, and nominal domain IDs.
//!
//! Nominal newtypes enforce L1 type safety so distinct identities (for example
//! [`BotId`] vs [`GroupId`]) cannot be swapped accidentally at compile time.

use core::fmt;
use core::str::FromStr;

use crate::hash::ContentDigest;
use crate::time::{Clock, Entropy, TimestampMs};

/// Error returned when parsing a canonical UUIDv7 string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UuidParseError {
    InvalidLength { expected: usize, actual: usize },
    InvalidHyphen { position: usize },
    InvalidHexByte { position: usize },
    InvalidVersion { actual: u8 },
    InvalidVariant { actual: u8 },
}

impl fmt::Display for UuidParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { expected, actual } => {
                write!(f, "invalid UUID length: expected {expected}, got {actual}")
            }
            Self::InvalidHyphen { position } => {
                write!(f, "expected hyphen at position {position}")
            }
            Self::InvalidHexByte { position } => {
                write!(f, "invalid hex character at position {position}")
            }
            Self::InvalidVersion { actual } => {
                write!(f, "expected UUID version 7, got {actual}")
            }
            Self::InvalidVariant { actual } => {
                write!(f, "expected RFC 9562 variant 2 (0b10), got 0b{actual:02b}")
            }
        }
    }
}

impl std::error::Error for UuidParseError {}

/// Zero-dependency RFC 9562 UUIDv7 (48-bit big-endian Unix ms timestamp,
/// version 7, variant 2, 12-bit monotonic sequence, 62-bit random tail).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UuidV7([u8; 16]);

impl UuidV7 {
    /// Constructs a valid RFC 9562 UUIDv7 from timestamp, 12-bit monotonic sequence,
    /// and 8 random bytes (of which the top 2 bits of byte 0 are overwritten by variant `0b10`).
    #[must_use]
    pub const fn from_parts(unix_ts_ms: u64, seq_12bit: u16, rand_b: [u8; 8]) -> Self {
        let ts = unix_ts_ms & 0x0000_FFFF_FFFF_FFFF;
        let seq = seq_12bit & 0x0FFF;
        let mut bytes = [0u8; 16];
        bytes[0] = ((ts >> 40) & 0xFF) as u8;
        bytes[1] = ((ts >> 32) & 0xFF) as u8;
        bytes[2] = ((ts >> 24) & 0xFF) as u8;
        bytes[3] = ((ts >> 16) & 0xFF) as u8;
        bytes[4] = ((ts >> 8) & 0xFF) as u8;
        bytes[5] = (ts & 0xFF) as u8;
        bytes[6] = 0x70 | (((seq >> 8) & 0x0F) as u8);
        bytes[7] = (seq & 0xFF) as u8;
        bytes[8] = (rand_b[0] & 0x3F) | 0x80;
        bytes[9] = rand_b[1];
        bytes[10] = rand_b[2];
        bytes[11] = rand_b[3];
        bytes[12] = rand_b[4];
        bytes[13] = rand_b[5];
        bytes[14] = rand_b[6];
        bytes[15] = rand_b[7];
        Self(bytes)
    }

    /// Validates raw bytes as RFC 9562 UUIDv7 (version 7, variant 2).
    pub const fn try_from_bytes(bytes: [u8; 16]) -> Result<Self, UuidParseError> {
        let version = bytes[6] >> 4;
        if version != 7 {
            return Err(UuidParseError::InvalidVersion { actual: version });
        }
        let variant = bytes[8] >> 6;
        if variant != 0b10 {
            return Err(UuidParseError::InvalidVariant { actual: variant });
        }
        Ok(Self(bytes))
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Returns the embedded 48-bit Unix millisecond timestamp.
    #[must_use]
    pub const fn timestamp_ms(self) -> TimestampMs {
        let b = self.0;
        let ms = ((b[0] as u64) << 40)
            | ((b[1] as u64) << 32)
            | ((b[2] as u64) << 24)
            | ((b[3] as u64) << 16)
            | ((b[4] as u64) << 8)
            | (b[5] as u64);
        TimestampMs::new(ms)
    }

    /// Returns the 12-bit sub-millisecond monotonic sequence field (`rand_a`).
    #[must_use]
    pub const fn sub_ms_seq(self) -> u16 {
        (((self.0[6] & 0x0F) as u16) << 8) | (self.0[7] as u16)
    }

    #[must_use]
    pub const fn version(self) -> u8 {
        self.0[6] >> 4
    }

    #[must_use]
    pub const fn variant(self) -> u8 {
        self.0[8] >> 6
    }
}

impl fmt::Display for UuidV7 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 36];
        let mut out = 0usize;
        for (i, &byte) in self.0.iter().enumerate() {
            if i == 4 || i == 6 || i == 8 || i == 10 {
                buf[out] = b'-';
                out += 1;
            }
            buf[out] = HEX[(byte >> 4) as usize];
            buf[out + 1] = HEX[(byte & 0x0F) as usize];
            out += 2;
        }
        let text = core::str::from_utf8(&buf).unwrap_or("");
        f.write_str(text)
    }
}

impl fmt::Debug for UuidV7 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UuidV7({self})")
    }
}

impl FromStr for UuidV7 {
    type Err = UuidParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let raw = s.as_bytes();
        if raw.len() != 36 {
            return Err(UuidParseError::InvalidLength {
                expected: 36,
                actual: raw.len(),
            });
        }
        for &pos in &[8usize, 13, 18, 23] {
            if raw[pos] != b'-' {
                return Err(UuidParseError::InvalidHyphen { position: pos });
            }
        }
        let mut bytes = [0u8; 16];
        let mut idx = 0usize;
        for slot in &mut bytes {
            if idx == 8 || idx == 13 || idx == 18 || idx == 23 {
                idx += 1;
            }
            let hi = decode_hex(raw[idx]).ok_or(UuidParseError::InvalidHexByte { position: idx })?;
            let lo = decode_hex(raw[idx + 1])
                .ok_or(UuidParseError::InvalidHexByte { position: idx + 1 })?;
            *slot = (hi << 4) | lo;
            idx += 2;
        }
        Self::try_from_bytes(bytes)
    }
}

const fn decode_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Port trait for generating globally unique, time-ordered [`UuidV7`] values.
pub trait IdGen {
    fn next_uuid_v7(&mut self) -> UuidV7;
}

/// Deterministic monotonic [`UuidV7`] generator driven by injected [`Clock`] + [`Entropy`].
///
/// Rationale: even if wall time ticks repeatedly at the same millisecond or rolls
/// backward, the 12-bit sequence counter (and logical carry into the embedded ms
/// field on 12-bit overflow) guarantees strictly increasing `UuidV7` ordering.
pub struct MonotonicUuidGen<'a, C: Clock + ?Sized, E: Entropy + ?Sized> {
    clock: &'a C,
    entropy: &'a mut E,
    last_ts_ms: u64,
    last_seq: u16,
    initialized: bool,
}

impl<'a, C: Clock + ?Sized, E: Entropy + ?Sized> MonotonicUuidGen<'a, C, E> {
    pub fn new(clock: &'a C, entropy: &'a mut E) -> Self {
        Self {
            clock,
            entropy,
            last_ts_ms: 0,
            last_seq: 0,
            initialized: false,
        }
    }
}

impl<C: Clock + ?Sized, E: Entropy + ?Sized> IdGen for MonotonicUuidGen<'_, C, E> {
    fn next_uuid_v7(&mut self) -> UuidV7 {
        let now_ms = self.clock.wall_time_ms().as_u64() & 0x0000_FFFF_FFFF_FFFF;
        let mut rand_b = [0u8; 8];
        self.entropy.fill_bytes(&mut rand_b);

        if !self.initialized || now_ms > self.last_ts_ms {
            let mut seq_bytes = [0u8; 2];
            self.entropy.fill_bytes(&mut seq_bytes);
            // Keep top bit of 12-bit counter clear on fresh ms so same-ms bursts have
            // >= 2048 monotonic increments before carrying into the timestamp field.
            let initial_seq = u16::from_be_bytes(seq_bytes) & 0x07FF;
            self.last_ts_ms = now_ms;
            self.last_seq = initial_seq;
            self.initialized = true;
        } else if self.last_seq < 0x0FFF {
            self.last_seq += 1;
        } else {
            self.last_ts_ms = self.last_ts_ms.saturating_add(1) & 0x0000_FFFF_FFFF_FFFF;
            self.last_seq = 0;
        }

        UuidV7::from_parts(self.last_ts_ms, self.last_seq, rand_b)
    }
}

/// Self-contained deterministic ID generator owning a counter + [`SeededEntropy`](crate::SeededEntropy)
/// for convenient in-process testing and deterministic simulation.
#[derive(Clone, Debug)]
pub struct DeterministicIdGen {
    current_ts_ms: u64,
    last_seq: u16,
    initialized: bool,
    entropy: crate::time::SeededEntropy,
}

impl DeterministicIdGen {
    #[must_use]
    pub const fn new(initial_ts_ms: u64, seed: u64) -> Self {
        Self {
            current_ts_ms: initial_ts_ms & 0x0000_FFFF_FFFF_FFFF,
            last_seq: 0,
            initialized: false,
            entropy: crate::time::SeededEntropy::from_seed(seed),
        }
    }

    pub fn set_timestamp_ms(&mut self, ts_ms: TimestampMs) {
        let masked = ts_ms.as_u64() & 0x0000_FFFF_FFFF_FFFF;
        if masked > self.current_ts_ms {
            self.current_ts_ms = masked;
            self.initialized = false;
        }
    }
}

impl IdGen for DeterministicIdGen {
    fn next_uuid_v7(&mut self) -> UuidV7 {
        let mut rand_b = [0u8; 8];
        self.entropy.fill_bytes(&mut rand_b);
        if !self.initialized {
            let mut seq_bytes = [0u8; 2];
            self.entropy.fill_bytes(&mut seq_bytes);
            self.last_seq = u16::from_be_bytes(seq_bytes) & 0x07FF;
            self.initialized = true;
        } else if self.last_seq < 0x0FFF {
            self.last_seq += 1;
        } else {
            self.current_ts_ms = self.current_ts_ms.saturating_add(1) & 0x0000_FFFF_FFFF_FFFF;
            self.last_seq = 0;
        }
        UuidV7::from_parts(self.current_ts_ms, self.last_seq, rand_b)
    }
}

macro_rules! define_uuid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(UuidV7);

        impl $name {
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

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl FromStr for $name {
            type Err = UuidParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(s.parse()?))
            }
        }
    };
}

define_uuid_id!(
    /// Nominal identifier for an [`AgentBackend`](crate::AgentBackend).
    BackendId
);
define_uuid_id!(
    /// Nominal identifier for a [`FallbackChain`](crate::FallbackChain).
    FallbackChainId
);
define_uuid_id!(
    /// Nominal identifier for a [`Bot`](crate::Bot).
    BotId
);
define_uuid_id!(
    /// Nominal identifier for a [`Group`](crate::Group).
    GroupId
);
define_uuid_id!(
    /// Nominal identifier for a [`CanonicalSession`](crate::CanonicalSession).
    SessionId
);
define_uuid_id!(
    /// Nominal identifier for a logical Turn inside a session.
    TurnId
);
define_uuid_id!(
    /// Nominal identifier for a single execution attempt inside a Turn.
    AttemptId
);
define_uuid_id!(
    /// Nominal identifier for an outbound backend request within an attempt.
    RequestId
);
define_uuid_id!(
    /// Nominal identifier for a [`MemoryEntry`](crate::MemoryEntry).
    MemoryId
);
define_uuid_id!(
    /// Nominal identifier for a [`UsageRecord`](crate::UsageRecord).
    UsageRecordId
);
define_uuid_id!(
    /// Nominal identifier for a [`HandoffCapsule`](crate::HandoffCapsule).
    CapsuleId
);
define_uuid_id!(
    /// Nominal identifier for a cross-attempt stable external action.
    ActionId
);
define_uuid_id!(
    /// Nominal identifier for a [`CuaRun`](crate::CuaRun).
    CuaRunId
);
define_uuid_id!(
    /// Nominal identifier for an OS/browser window target.
    WindowId
);

/// Logical execution host identifier.
///
/// Phase 1 uses [`ExecutionHostId::local_host()`] exclusively; Phase 2 remote
/// hosts use distinct host identifiers while preserving strict quota and CUA isolation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutionHostId(String);

impl ExecutionHostId {
    pub const LOCAL_HOST_TAG: &'static str = "local";

    #[must_use]
    pub fn local_host() -> Self {
        Self(Self::LOCAL_HOST_TAG.to_owned())
    }

    #[must_use]
    pub fn remote(host_id: impl Into<String>) -> Self {
        Self(host_id.into())
    }

    #[must_use]
    pub fn is_local(&self) -> bool {
        self.0 == Self::LOCAL_HOST_TAG
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExecutionHostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Billing or rate-limit pool identifier shared across candidate slots.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PoolId(String);

impl PoolId {
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PoolId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stable provider/source sample identifier for idempotent usage deduplication.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SampleId(String);

impl SampleId {
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SampleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Deterministic SHA-256 identity of a bound workspace (`GitRepo` common-dir or `Directory`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceScopeId(ContentDigest);

impl WorkspaceScopeId {
    #[must_use]
    pub const fn from_digest(digest: ContentDigest) -> Self {
        Self(digest)
    }

    #[must_use]
    pub const fn digest(self) -> ContentDigest {
        self.0
    }
}

impl fmt::Display for WorkspaceScopeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// Strictly monotonic sequence number for committed canonical timeline entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(u64);

impl Seq {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Monotonic fencing generation for attempts within a Turn.
///
/// Exported as both `ExecutionEpoch` and `AttemptEpoch` to preserve sibling crate compatibility.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutionEpoch(u64);

/// Compatibility alias for [`ExecutionEpoch`] used by sibling crates.
pub type AttemptEpoch = ExecutionEpoch;

impl ExecutionEpoch {
    #[must_use]
    pub const fn initial() -> Self {
        Self(0)
    }

    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ExecutionEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Monotonic optimistic-concurrency revision counter (used for chains, memories, drafts, snapshots).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(u64);

impl Revision {
    #[must_use]
    pub const fn initial() -> Self {
        Self(1)
    }

    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Monotonic revision counter for a [`Bot`](crate::Bot)'s editable [`Soul`](crate::Soul).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SoulRev(u64);

impl SoulRev {
    #[must_use]
    pub const fn initial() -> Self {
        Self(1)
    }

    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Monotonic membership version counter for a [`Group`](crate::Group).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemberVersion(u64);

impl MemberVersion {
    #[must_use]
    pub const fn initial() -> Self {
        Self(1)
    }

    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Fixed-point percentage in basis points (`0..=10_000`, where `10_000 == 100.00%`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BasisPoints(u16);

impl BasisPoints {
    pub const ZERO: Self = Self(0);
    pub const FULL: Self = Self(10_000);

    #[must_use]
    pub const fn new(bps: u16) -> Option<Self> {
        if bps <= 10_000 {
            Some(Self(bps))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn clamped(bps: u16) -> Self {
        if bps > 10_000 {
            Self::FULL
        } else {
            Self(bps)
        }
    }

    #[must_use]
    pub const fn from_percent(pct: u8) -> Option<Self> {
        if pct <= 100 {
            Some(Self((pct as u16) * 100))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self.0
    }

    #[must_use]
    pub const fn remaining_from_full(self) -> Self {
        Self(10_000 - self.0)
    }

    #[must_use]
    pub const fn whole_percent_floor(self) -> u8 {
        (self.0 / 100) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::{DeterministicIdGen, IdGen, MonotonicUuidGen, UuidV7};
    use crate::time::{SeededEntropy, TimestampMs, VirtualClock};

    #[test]
    fn uuid_v7_format_parse_and_monotonic_same_ms() -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new(1_734_150_000_000, 0);
        let mut entropy = SeededEntropy::from_seed(821_214);
        let mut id_gen = MonotonicUuidGen::new(&clock, &mut entropy);

        let mut prev = id_gen.next_uuid_v7();
        assert_eq!(prev.version(), 7);
        assert_eq!(prev.variant(), 0b10);
        assert_eq!(prev.timestamp_ms(), TimestampMs::new(1_734_150_000_000));

        let text = prev.to_string();
        assert_eq!(text.len(), 36);
        let reparsed: UuidV7 = text.parse()?;
        assert_eq!(reparsed, prev);

        // Generate 3000 IDs on the exact same millisecond (forces 12-bit sequence carry).
        for _ in 0..3000 {
            let next = id_gen.next_uuid_v7();
            assert_eq!(next.version(), 7);
            assert_eq!(next.variant(), 0b10);
            assert!(next > prev);
            prev = next;
        }
        Ok(())
    }

    #[test]
    fn deterministic_id_gen_is_reproducible() {
        let mut a = DeterministicIdGen::new(1_700_000_000_000, 42);
        let mut b = DeterministicIdGen::new(1_700_000_000_000, 42);
        for _ in 0..16 {
            assert_eq!(a.next_uuid_v7(), b.next_uuid_v7());
        }
    }
}
