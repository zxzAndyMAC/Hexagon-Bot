//! Deterministic time and entropy abstractions for the sans-I/O core.
//!
//! `hex-core` forbids ambient clocks (`SystemTime::now`, `Instant::now`) via
//! `clippy.toml` so every timeout, retry backoff, undo window, and speed calculation
//! is 100% deterministic under `VirtualClock`.

use core::fmt;

/// Wall-clock Unix timestamp in milliseconds.
///
/// May move backward (e.g. NTP adjustment or user clock change).
/// Never use `TimestampMs` for TTL expiry, undo windows, or throughput denominators;
/// use [`LogicalTime`] instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimestampMs(u64);

impl TimestampMs {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(ms: u64) -> Self {
        Self(ms)
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    #[must_use]
    pub const fn saturating_add(self, delta_ms: u64) -> Self {
        Self(self.0.saturating_add(delta_ms))
    }

    #[must_use]
    pub const fn saturating_sub(self, delta_ms: u64) -> Self {
        Self(self.0.saturating_sub(delta_ms))
    }
}

impl fmt::Display for TimestampMs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Monotonic logical time in milliseconds.
///
/// Strictly non-decreasing within a process lifetime; immune to wall-clock rollback.
/// Used for permit expiry, memory undo windows, cooldown deadlines, and `SpeedMeter`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalTime(u64);

impl LogicalTime {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(ms: u64) -> Self {
        Self(ms)
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    #[must_use]
    pub const fn checked_add(self, delta_ms: u64) -> Option<Self> {
        match self.0.checked_add(delta_ms) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[must_use]
    pub const fn saturating_add(self, delta_ms: u64) -> Self {
        Self(self.0.saturating_add(delta_ms))
    }

    #[must_use]
    pub const fn saturating_sub(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }
}

impl fmt::Display for LogicalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

/// Injected wall and monotonic clock port.
pub trait Clock {
    fn wall_time_ms(&self) -> TimestampMs;
    fn monotonic_ms(&self) -> LogicalTime;
}

/// Injected deterministic or cryptographic entropy port.
pub trait Entropy {
    fn fill_bytes(&mut self, dest: &mut [u8]);

    fn next_u64(&mut self) -> u64 {
        let mut buf = [0u8; 8];
        self.fill_bytes(&mut buf);
        u64::from_le_bytes(buf)
    }
}

/// Deterministic clock separating rollback-capable wall time from strictly
/// monotonic logical time (Z0-QA fake clock discipline).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualClock {
    wall_ms: u64,
    mono_ms: u64,
}

impl VirtualClock {
    #[must_use]
    pub const fn new(initial_wall_ms: u64, initial_mono_ms: u64) -> Self {
        Self {
            wall_ms: initial_wall_ms,
            mono_ms: initial_mono_ms,
        }
    }

    /// Advances both wall time and monotonic time by `delta_ms`.
    pub fn advance_ms(&mut self, delta_ms: u64) -> LogicalTime {
        self.wall_ms = self.wall_ms.saturating_add(delta_ms);
        self.mono_ms = self.mono_ms.saturating_add(delta_ms);
        LogicalTime::new(self.mono_ms)
    }

    /// Sets wall clock to an arbitrary timestamp (may move backward) without
    /// altering monotonic time.
    pub fn set_wall_time_ms(&mut self, wall: TimestampMs) {
        self.wall_ms = wall.as_u64();
    }

    /// Rolls back wall clock by `delta_ms` while keeping monotonic time intact.
    pub fn rollback_wall_ms(&mut self, delta_ms: u64) {
        self.wall_ms = self.wall_ms.saturating_sub(delta_ms);
    }
}

impl Clock for VirtualClock {
    fn wall_time_ms(&self) -> TimestampMs {
        TimestampMs::new(self.wall_ms)
    }

    fn monotonic_ms(&self) -> LogicalTime {
        LogicalTime::new(self.mono_ms)
    }
}

/// Deterministic zero-dependency PRNG (`xoshiro256**` seeded by `splitmix64`).
///
/// Suitable for reproducible IDs, backoff jitter, and deterministic simulations.
/// Not a cryptographic RNG; production hosts inject OS CSPRNG via [`Entropy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeededEntropy {
    state: [u64; 4],
}

impl SeededEntropy {
    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        let (s0, z0) = splitmix64_step(seed);
        let (s1, z1) = splitmix64_step(z0);
        let (s2, z2) = splitmix64_step(z1);
        let (s3, _) = splitmix64_step(z2);
        // Ensure non-zero state for xoshiro256** even if a pathological seed produced all zeros.
        let state = if (s0 | s1 | s2 | s3) == 0 {
            [0x9E37_79B9_7F4A_7C15, 1, 2, 3]
        } else {
            [s0, s1, s2, s3]
        };
        Self { state }
    }

    fn step_u64(&mut self) -> u64 {
        let result = (self.state[1].wrapping_mul(5))
            .rotate_left(7)
            .wrapping_mul(9);
        let t = self.state[1] << 17;

        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];

        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);

        result
    }
}

impl Entropy for SeededEntropy {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let (chunks, rem) = dest.as_chunks_mut::<8>();
        for chunk in chunks {
            *chunk = self.step_u64().to_le_bytes();
        }
        if !rem.is_empty() {
            let bytes = self.step_u64().to_le_bytes();
            rem.copy_from_slice(&bytes[..rem.len()]);
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.step_u64()
    }
}

const fn splitmix64_step(mut z: u64) -> (u64, u64) {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut x = z;
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x ^ (x >> 31), z)
}

#[cfg(test)]
mod tests {
    use super::{Clock, Entropy, LogicalTime, SeededEntropy, TimestampMs, VirtualClock};

    #[test]
    fn virtual_clock_wall_rollback_never_regresses_monotonic() {
        let mut clock = VirtualClock::new(1_700_000_000_000, 100);
        assert_eq!(clock.advance_ms(500), LogicalTime::new(600));
        assert_eq!(clock.wall_time_ms(), TimestampMs::new(1_700_000_000_500));

        clock.rollback_wall_ms(60_000);
        assert_eq!(clock.wall_time_ms(), TimestampMs::new(1_699_999_940_500));
        assert_eq!(clock.monotonic_ms(), LogicalTime::new(600));

        clock.set_wall_time_ms(TimestampMs::new(0));
        assert_eq!(clock.monotonic_ms(), LogicalTime::new(600));
        assert_eq!(clock.advance_ms(1), LogicalTime::new(601));
    }

    #[test]
    fn seeded_entropy_is_deterministic() {
        let mut a = SeededEntropy::from_seed(821_214);
        let mut b = SeededEntropy::from_seed(821_214);
        let mut buf_a = [0u8; 37];
        let mut buf_b = [0u8; 37];
        a.fill_bytes(&mut buf_a);
        b.fill_bytes(&mut buf_b);
        assert_eq!(buf_a, buf_b);
        assert_eq!(a.next_u64(), b.next_u64());
    }
}
