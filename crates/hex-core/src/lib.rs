#![forbid(unsafe_code)]

//! Sans-I/O domain primitives for Hexagon.

/// Injected wall and monotonic clock port.
pub trait Clock {
    fn now_millis(&self) -> u64;
    fn monotonic_millis(&self) -> u64;
}

/// Injected deterministic or cryptographic entropy port.
pub trait Entropy {
    fn next_u64(&mut self) -> u64;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BotId(String);

impl BotId {
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TurnId(u64);

impl TurnId {
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AttemptEpoch(u64);

impl AttemptEpoch {
    #[must_use]
    pub const fn initial() -> Self {
        Self(0)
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SessionTarget {
    LocalDirectory { path: String },
    RemoteHost { host_id: String },
}

/// Opaque handle referencing a credential stored outside core state.
///
/// Intentionally omits `Debug`, `Display`, and serialization so secrets cannot
/// leak into logs or wire payloads:
///
/// ```compile_fail,E0277
/// use hex_core::SecretHandle;
/// let handle = SecretHandle::new("cred-1");
/// let _ = format!("{handle:?}");
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SecretHandle {
    key_id: String,
}

impl SecretHandle {
    #[must_use]
    pub fn new(key_id: impl Into<String>) -> Self {
        Self {
            key_id: key_id.into(),
        }
    }

    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
}

#[cfg(test)]
mod tests {
    use super::{AttemptEpoch, TurnId};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn attempt_epoch_advances_monotonically(steps in 0u64..1024) {
            let mut epoch = AttemptEpoch::initial();
            for expected in 1..=steps {
                let next = epoch.next();
                prop_assert!(next.is_some());
                if let Some(next_epoch) = next {
                    prop_assert_eq!(next_epoch.get(), expected);
                    epoch = next_epoch;
                }
            }
            prop_assert_eq!(TurnId::new(steps).get(), steps);
        }
    }
}
