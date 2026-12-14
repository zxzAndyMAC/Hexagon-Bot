//! L1 unforgeable capability permits and opaque secret/runtime handles.
//!
//! Security cost model (fail-closed):
//! - False negative (rejecting an expired/mismatched permit): costs one re-authorization step.
//! - False positive (accepting a forged, replayed, or cross-scope permit): causes an
//!   unreviewed external side effect or credential leak.
//!
//! Therefore all constructors are sealed behind composition-root issuers, permits are
//! linear (`!Clone`, `!Copy`) and consumed once against monotonic [`LogicalTime`], and
//! secret/runtime handles omit `Debug` and `Display` so they cannot leak into logs.

use core::fmt;

use crate::id::{BackendId, BotId, ExecutionEpoch, ExecutionHostId, SessionId, TurnId, UuidV7};
use crate::time::LogicalTime;

/// Generation fence tying an execution attempt to a single `(session, bot, turn, epoch)` lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FencingToken {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub epoch: ExecutionEpoch,
}

impl FencingToken {
    #[must_use]
    pub const fn new(
        session_id: SessionId,
        bot_id: BotId,
        turn_id: TurnId,
        epoch: ExecutionEpoch,
    ) -> Self {
        Self {
            session_id,
            bot_id,
            turn_id,
            epoch,
        }
    }
}

/// Errors produced when verifying and consuming an [`Authorized`] permit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthError {
    Expired {
        now: LogicalTime,
        expires_at: LogicalTime,
    },
    Revoked {
        permit_epoch: u64,
        min_epoch: u64,
    },
    SubjectMismatch,
    ScopeMismatch,
    FenceMismatch,
    InvalidTtl,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Expired { now, expires_at } => {
                write!(f, "permit expired at {expires_at} (now={now})")
            }
            Self::Revoked {
                permit_epoch,
                min_epoch,
            } => write!(
                f,
                "permit revoked (permit_epoch={permit_epoch} < min_epoch={min_epoch})"
            ),
            Self::SubjectMismatch => f.write_str("permit subject mismatch"),
            Self::ScopeMismatch => f.write_str("permit scope mismatch"),
            Self::FenceMismatch => f.write_str("permit fencing token mismatch"),
            Self::InvalidTtl => f.write_str("permit expiry precedes issuance time"),
        }
    }
}

impl std::error::Error for AuthError {}

/// Runtime verification context required to consume an [`Authorized`] permit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthVerifyContext<'a, Scope> {
    pub now: LogicalTime,
    pub expected_subject: BotId,
    pub expected_scope: &'a Scope,
    pub expected_fencing: Option<&'a FencingToken>,
    pub min_revocation_epoch: u64,
}

/// Single-use, unforgeable authorization permit (`!Clone`, `!Copy`).
///
/// Cannot be constructed as a plain struct literal outside `hex_core::auth`:
/// ```compile_fail,E0451
/// use hex_core::{Authorized, BotId, DeterministicIdGen, LogicalTime};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
/// let bot = BotId::generate(&mut id_gen);
/// let _ = Authorized {
///     subject: bot,
///     scope: "ws-a",
///     op: "write",
///     fencing: None,
///     issued_at: LogicalTime::new(0),
///     expires_at: LogicalTime::new(100),
///     revocation_epoch: 1,
/// };
/// ```
///
/// Cannot be reused after consumption (`E0382`):
/// ```compile_fail,E0382
/// use hex_core::{AuthVerifyContext, AuthorityIssuer, BotId, DeterministicIdGen, LogicalTime};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
/// let bot = BotId::generate(&mut id_gen);
/// let issuer = AuthorityIssuer::composition_root();
/// let permit = issuer
///     .issue(bot, "ws-a", "write", None, LogicalTime::new(0), LogicalTime::new(100))
///     .ok();
/// if let Some(permit) = permit {
///     let ctx = AuthVerifyContext {
///         now: LogicalTime::new(50),
///         expected_subject: bot,
///         expected_scope: &"ws-a",
///         expected_fencing: None,
///         min_revocation_epoch: 0,
///     };
///     let _ = permit.consume(&ctx);
///     let _ = permit.consume(&ctx);
/// }
/// ```
pub struct Authorized<Scope, Op> {
    subject: BotId,
    scope: Scope,
    op: Op,
    fencing: Option<FencingToken>,
    issued_at: LogicalTime,
    expires_at: LogicalTime,
    revocation_epoch: u64,
}

impl<Scope, Op> Authorized<Scope, Op> {
    #[must_use]
    pub const fn subject(&self) -> BotId {
        self.subject
    }

    #[must_use]
    pub const fn scope(&self) -> &Scope {
        &self.scope
    }

    #[must_use]
    pub const fn op(&self) -> &Op {
        &self.op
    }

    #[must_use]
    pub const fn fencing(&self) -> Option<FencingToken> {
        self.fencing
    }

    #[must_use]
    pub const fn issued_at(&self) -> LogicalTime {
        self.issued_at
    }

    #[must_use]
    pub const fn expires_at(&self) -> LogicalTime {
        self.expires_at
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    /// Atomically verifies monotonic TTL, revocation epoch, subject, scope, and
    /// fencing token, consuming `self` so the permit cannot be replayed.
    pub fn consume(
        self,
        ctx: &AuthVerifyContext<'_, Scope>,
    ) -> Result<ConsumedPermit<Scope, Op>, AuthError>
    where
        Scope: PartialEq,
    {
        if ctx.now > self.expires_at {
            return Err(AuthError::Expired {
                now: ctx.now,
                expires_at: self.expires_at,
            });
        }
        if self.revocation_epoch < ctx.min_revocation_epoch {
            return Err(AuthError::Revoked {
                permit_epoch: self.revocation_epoch,
                min_epoch: ctx.min_revocation_epoch,
            });
        }
        if self.subject != ctx.expected_subject {
            return Err(AuthError::SubjectMismatch);
        }
        if &self.scope != ctx.expected_scope {
            return Err(AuthError::ScopeMismatch);
        }
        if self.fencing.as_ref() != ctx.expected_fencing {
            return Err(AuthError::FenceMismatch);
        }
        Ok(ConsumedPermit {
            subject: self.subject,
            scope: self.scope,
            op: self.op,
            fencing: self.fencing,
            consumed_at: ctx.now,
        })
    }
}

/// Proof returned after an [`Authorized`] permit passes runtime verification.
/// Also `!Clone` and `!Copy` so downstream execution sinks receive linear ownership.
#[derive(Debug, PartialEq, Eq)]
pub struct ConsumedPermit<Scope, Op> {
    subject: BotId,
    scope: Scope,
    op: Op,
    fencing: Option<FencingToken>,
    consumed_at: LogicalTime,
}

impl<Scope, Op> ConsumedPermit<Scope, Op> {
    #[must_use]
    pub const fn subject(&self) -> BotId {
        self.subject
    }

    #[must_use]
    pub const fn scope(&self) -> &Scope {
        &self.scope
    }

    #[must_use]
    pub const fn op(&self) -> &Op {
        &self.op
    }

    #[must_use]
    pub const fn fencing(&self) -> Option<FencingToken> {
        self.fencing
    }

    #[must_use]
    pub const fn consumed_at(&self) -> LogicalTime {
        self.consumed_at
    }
}

/// Composition-root capability for issuing [`Authorized`] permits and advancing
/// revocation epochs. Only `hex-daemon::auth` (or test harnesses) should hold this.
#[derive(Debug)]
pub struct AuthorityIssuer {
    revocation_epoch: u64,
}

impl AuthorityIssuer {
    #[must_use]
    pub const fn composition_root() -> Self {
        Self {
            revocation_epoch: 1,
        }
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    /// Invalidates all previously minted permits by bumping the revocation epoch.
    pub fn revoke_all_prior(&mut self) -> u64 {
        self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        self.revocation_epoch
    }

    /// Mints a single-use [`Authorized`] permit bound to monotonic expiry and current epoch.
    pub fn issue<Scope, Op>(
        &self,
        subject: BotId,
        scope: Scope,
        op: Op,
        fencing: Option<FencingToken>,
        issued_at: LogicalTime,
        expires_at: LogicalTime,
    ) -> Result<Authorized<Scope, Op>, AuthError> {
        if expires_at < issued_at {
            return Err(AuthError::InvalidTtl);
        }
        Ok(Authorized {
            subject,
            scope,
            op,
            fencing,
            issued_at,
            expires_at,
            revocation_epoch: self.revocation_epoch,
        })
    }
}

/// Composition-root capability for minting opaque platform handles
/// ([`SecretHandle`], [`CredentialRef`], [`RunRef`]).
#[derive(Debug)]
pub struct PlatformHandleIssuer {
    _private: (),
}

impl PlatformHandleIssuer {
    #[must_use]
    pub const fn composition_root() -> Self {
        Self { _private: () }
    }

    #[must_use]
    pub fn mint_secret_handle(&self, key_id: impl Into<String>) -> SecretHandle {
        SecretHandle {
            key_id: key_id.into(),
        }
    }

    #[must_use]
    pub fn mint_credential_ref(
        &self,
        ref_id: impl Into<String>,
        backend_id: BackendId,
    ) -> CredentialRef {
        CredentialRef {
            ref_id: ref_id.into(),
            backend_id,
        }
    }

    #[must_use]
    pub fn mint_run_ref(&self, run_id: UuidV7, host_id: ExecutionHostId) -> RunRef {
        RunRef { run_id, host_id }
    }
}

/// Opaque handle referencing a credential stored outside core state (e.g. macOS Keychain).
///
/// Intentionally omits `Debug` and `Display` and holds no plaintext secret so credentials
/// cannot leak into logs, diagnostics, or wire frames:
///
/// ```compile_fail,E0277
/// use hex_core::PlatformHandleIssuer;
/// let issuer = PlatformHandleIssuer::composition_root();
/// let handle = issuer.mint_secret_handle("cred-1");
/// let _ = format!("{handle:?}");
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::PlatformHandleIssuer;
/// let issuer = PlatformHandleIssuer::composition_root();
/// let handle = issuer.mint_secret_handle("cred-1");
/// let _ = format!("{handle}");
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SecretHandle {
    key_id: String,
}

impl SecretHandle {
    /// Returns the opaque vault key identifier (never plaintext secret material).
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
}

/// Opaque handle referencing a backend credential binding minted by the platform layer.
///
/// Intentionally omits `Debug` and `Display`:
///
/// ```compile_fail,E0277
/// use hex_core::{BackendId, DeterministicIdGen, PlatformHandleIssuer};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 7);
/// let issuer = PlatformHandleIssuer::composition_root();
/// let cred = issuer.mint_credential_ref("ref-1", BackendId::generate(&mut id_gen));
/// let _ = format!("{cred:?}");
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::{BackendId, DeterministicIdGen, PlatformHandleIssuer};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 7);
/// let issuer = PlatformHandleIssuer::composition_root();
/// let cred = issuer.mint_credential_ref("ref-1", BackendId::generate(&mut id_gen));
/// let _ = format!("{cred}");
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CredentialRef {
    ref_id: String,
    backend_id: BackendId,
}

impl CredentialRef {
    #[must_use]
    pub fn ref_id(&self) -> &str {
        &self.ref_id
    }

    #[must_use]
    pub const fn backend_id(&self) -> BackendId {
        self.backend_id
    }
}

/// Opaque handle referencing a platform-managed execution process/run.
///
/// Intentionally omits `Debug` and `Display` and never exposes raw OS handles:
///
/// ```compile_fail,E0277
/// use hex_core::{DeterministicIdGen, ExecutionHostId, IdGen, PlatformHandleIssuer};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 9);
/// let issuer = PlatformHandleIssuer::composition_root();
/// let run = issuer.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
/// let _ = format!("{run:?}");
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::{DeterministicIdGen, ExecutionHostId, IdGen, PlatformHandleIssuer};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 9);
/// let issuer = PlatformHandleIssuer::composition_root();
/// let run = issuer.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
/// let _ = format!("{run}");
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RunRef {
    run_id: UuidV7,
    host_id: ExecutionHostId,
}

impl RunRef {
    #[must_use]
    pub const fn run_id(&self) -> UuidV7 {
        self.run_id
    }

    #[must_use]
    pub const fn host_id(&self) -> &ExecutionHostId {
        &self.host_id
    }
}

#[cfg(test)]
mod tests {
    use super::{AuthError, AuthVerifyContext, AuthorityIssuer, FencingToken};
    use crate::id::{BotId, DeterministicIdGen, ExecutionEpoch, SessionId, TurnId};
    use crate::time::LogicalTime;

    #[test]
    fn permit_verifies_ttl_revocation_scope_and_fence() -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 11);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);
        let fence = FencingToken::new(
            SessionId::generate(&mut id_gen),
            bot_a,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(2),
        );
        let mut issuer = AuthorityIssuer::composition_root();

        // Valid consumption on exact expiry boundary (closed interval)
        let permit = issuer.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(10),
            LogicalTime::new(100),
        )?;
        let ctx = AuthVerifyContext {
            now: LogicalTime::new(100),
            expected_subject: bot_a,
            expected_scope: &"scope-a",
            expected_fencing: Some(&fence),
            min_revocation_epoch: 1,
        };
        let consumed = permit.consume(&ctx)?;
        assert_eq!(consumed.subject(), bot_a);
        assert_eq!(consumed.consumed_at(), LogicalTime::new(100));

        // Expired at 101
        let expired = issuer.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(10),
            LogicalTime::new(100),
        )?;
        let expired_ctx = AuthVerifyContext {
            now: LogicalTime::new(101),
            expected_subject: bot_a,
            expected_scope: &"scope-a",
            expected_fencing: Some(&fence),
            min_revocation_epoch: 1,
        };
        assert!(matches!(
            expired.consume(&expired_ctx),
            Err(AuthError::Expired { .. })
        ));

        // Revoked after epoch bump
        let stale = issuer.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(10),
            LogicalTime::new(200),
        )?;
        let new_epoch = issuer.revoke_all_prior();
        let revoked_ctx = AuthVerifyContext {
            now: LogicalTime::new(50),
            expected_subject: bot_a,
            expected_scope: &"scope-a",
            expected_fencing: Some(&fence),
            min_revocation_epoch: new_epoch,
        };
        assert!(matches!(
            stale.consume(&revoked_ctx),
            Err(AuthError::Revoked { .. })
        ));

        // Subject mismatch rejected
        let wrong_sub = issuer.issue(
            bot_a,
            "scope-a",
            "write",
            None,
            LogicalTime::new(10),
            LogicalTime::new(200),
        )?;
        let sub_ctx = AuthVerifyContext {
            now: LogicalTime::new(20),
            expected_subject: bot_b,
            expected_scope: &"scope-a",
            expected_fencing: None,
            min_revocation_epoch: new_epoch,
        };
        assert_eq!(wrong_sub.consume(&sub_ctx), Err(AuthError::SubjectMismatch));
        Ok(())
    }
}
