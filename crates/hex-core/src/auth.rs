//! L1 unforgeable capability permits and opaque secret/runtime handles.
//!
//! Security cost model (fail-closed):
//! - False negative (rejecting an expired, not-yet-valid, or mismatched permit):
//!   costs one re-authorization step.
//! - False positive (accepting a forged, replayed, or cross-scope permit): causes an
//!   unreviewed external side effect or credential leak.
//!
//! All capability issuers and verifiers are minted strictly as cryptographic pairs
//! via [`AuthorityPair::bootstrap`] and [`PlatformHandlePair::bootstrap`] using injected
//! [`Entropy`]. Each pair shares a private 256-bit seal (`!Clone`, `!Copy`, `!Debug`, `!Display`),
//! so no caller can forge permits or platform handles without holding the paired issuer.

use core::fmt;

use crate::id::{BackendId, BotId, ExecutionEpoch, ExecutionHostId, SessionId, TurnId, UuidV7};
use crate::time::{Entropy, LogicalTime};

fn constant_time_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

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

/// Errors produced when verifying and consuming an [`Authorized`] permit or platform handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthError {
    UntrustedIssuer,
    NotYetValid {
        now: LogicalTime,
        issued_at: LogicalTime,
    },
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
            Self::UntrustedIssuer => f.write_str("permit or handle was not minted by trusted issuer"),
            Self::NotYetValid { now, issued_at } => {
                write!(f, "permit not yet valid (now={now} < issued_at={issued_at})")
            }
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
/// Cannot be constructed as a plain struct literal outside `hex_core::auth` (`E0451`):
/// ```compile_fail,E0451
/// use hex_core::{Authorized, BotId, DeterministicIdGen, LogicalTime};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
/// let bot = BotId::generate(&mut id_gen);
/// let _ = Authorized {
///     seal: [0u8; 32],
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
/// use hex_core::{
///     AuthVerifyContext, AuthorityPair, BotId, DeterministicIdGen, LogicalTime, SeededEntropy,
/// };
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
/// let mut entropy = SeededEntropy::from_seed(1);
/// let (issuer, verifier) = AuthorityPair::bootstrap(&mut entropy);
/// let bot = BotId::generate(&mut id_gen);
/// let permit = issuer
///     .issue(bot, "ws-a", "write", None, LogicalTime::new(0), LogicalTime::new(100))
///     .ok();
/// if let Some(permit) = permit {
///     let ctx = AuthVerifyContext {
///         now: LogicalTime::new(50),
///         expected_subject: bot,
///         expected_scope: &"ws-a",
///         expected_fencing: None,
///         min_revocation_epoch: 1,
///     };
///     let _ = verifier.verify_and_consume(permit, &ctx);
///     let _ = verifier.verify_and_consume(permit, &ctx);
/// }
/// ```
///
/// Intentionally `!Clone` (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::Authorized;
/// fn require_clone<T: Clone>() {}
/// require_clone::<Authorized<&'static str, &'static str>>();
/// ```
///
/// Intentionally `!Copy` (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::Authorized;
/// fn require_copy<T: Copy>() {}
/// require_copy::<Authorized<&'static str, &'static str>>();
/// ```
pub struct Authorized<Scope, Op> {
    seal: [u8; 32],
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

    /// Consumes `self` through the paired [`AuthVerifier`].
    pub fn consume_with(
        self,
        verifier: &AuthVerifier,
        ctx: &AuthVerifyContext<'_, Scope>,
    ) -> Result<ConsumedPermit<Scope, Op>, AuthError>
    where
        Scope: PartialEq,
    {
        verifier.verify_and_consume(self, ctx)
    }
}

/// Proof returned after an [`Authorized`] permit passes runtime verification against
/// the paired [`AuthVerifier`]. Also `!Clone` and `!Copy`.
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

/// Paired capability bootstrap creating a single [`AuthorityIssuer`] + [`AuthVerifier`]
/// bound by a fresh private 256-bit seal drawn from injected [`Entropy`].
pub struct AuthorityPair;

impl AuthorityPair {
    #[must_use]
    pub fn bootstrap(entropy: &mut dyn Entropy) -> (AuthorityIssuer, AuthVerifier) {
        let mut seal = [0u8; 32];
        entropy.fill_bytes(&mut seal);
        (
            AuthorityIssuer {
                seal,
                revocation_epoch: 1,
            },
            AuthVerifier {
                seal,
                min_revocation_epoch: 1,
            },
        )
    }
}

/// Sealed capability for issuing [`Authorized`] permits (`!Clone`, `!Copy`, `!Debug`, `!Display`).
pub struct AuthorityIssuer {
    seal: [u8; 32],
    revocation_epoch: u64,
}

impl AuthorityIssuer {
    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    /// Advances the issuer's revocation epoch so newly minted permits carry the higher epoch.
    /// Pair with [`AuthVerifier::revoke_below`] to invalidate prior permits at verification time.
    pub fn advance_revocation_epoch(&mut self) -> u64 {
        self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        self.revocation_epoch
    }

    /// Mints a single-use [`Authorized`] permit bound to the paired 256-bit seal,
    /// monotonic validity interval `[issued_at, expires_at]`, and current revocation epoch.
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
            seal: self.seal,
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

/// Paired verifier validating issuer seal, temporal validity, revocation floor,
/// subject, scope, and fencing token before consuming an [`Authorized`] permit.
pub struct AuthVerifier {
    seal: [u8; 32],
    min_revocation_epoch: u64,
}

impl AuthVerifier {
    #[must_use]
    pub const fn min_revocation_epoch(&self) -> u64 {
        self.min_revocation_epoch
    }

    /// Monotonically raises the minimum accepted revocation epoch on the verifier side.
    pub fn revoke_below(&mut self, new_min_epoch: u64) -> u64 {
        if new_min_epoch > self.min_revocation_epoch {
            self.min_revocation_epoch = new_min_epoch;
        }
        self.min_revocation_epoch
    }

    /// Atomically verifies seal, `[issued_at, expires_at]`, revocation floor, subject,
    /// scope, and fencing token, consuming `permit` so it cannot be replayed.
    pub fn verify_and_consume<Scope, Op>(
        &self,
        permit: Authorized<Scope, Op>,
        ctx: &AuthVerifyContext<'_, Scope>,
    ) -> Result<ConsumedPermit<Scope, Op>, AuthError>
    where
        Scope: PartialEq,
    {
        if !constant_time_eq_32(&permit.seal, &self.seal) {
            return Err(AuthError::UntrustedIssuer);
        }
        if ctx.now < permit.issued_at {
            return Err(AuthError::NotYetValid {
                now: ctx.now,
                issued_at: permit.issued_at,
            });
        }
        if ctx.now > permit.expires_at {
            return Err(AuthError::Expired {
                now: ctx.now,
                expires_at: permit.expires_at,
            });
        }
        let effective_min_epoch = self.min_revocation_epoch.max(ctx.min_revocation_epoch);
        if permit.revocation_epoch < effective_min_epoch {
            return Err(AuthError::Revoked {
                permit_epoch: permit.revocation_epoch,
                min_epoch: effective_min_epoch,
            });
        }
        if permit.subject != ctx.expected_subject {
            return Err(AuthError::SubjectMismatch);
        }
        if &permit.scope != ctx.expected_scope {
            return Err(AuthError::ScopeMismatch);
        }
        if permit.fencing.as_ref() != ctx.expected_fencing {
            return Err(AuthError::FenceMismatch);
        }
        Ok(ConsumedPermit {
            subject: permit.subject,
            scope: permit.scope,
            op: permit.op,
            fencing: permit.fencing,
            consumed_at: ctx.now,
        })
    }
}

/// Paired bootstrap for sealed opaque platform handles ([`SecretHandle`], [`CredentialRef`], [`RunRef`]).
pub struct PlatformHandlePair;

impl PlatformHandlePair {
    #[must_use]
    pub fn bootstrap(entropy: &mut dyn Entropy) -> (PlatformHandleIssuer, PlatformHandleVerifier) {
        let mut seal = [0u8; 32];
        entropy.fill_bytes(&mut seal);
        (
            PlatformHandleIssuer { seal },
            PlatformHandleVerifier { seal },
        )
    }
}

/// Sealed capability for minting opaque platform handles (`!Clone`, `!Copy`, `!Debug`, `!Display`).
pub struct PlatformHandleIssuer {
    seal: [u8; 32],
}

impl PlatformHandleIssuer {
    #[must_use]
    pub fn mint_secret_handle(&self, key_id: impl Into<String>) -> SecretHandle {
        SecretHandle {
            seal: self.seal,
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
            seal: self.seal,
            ref_id: ref_id.into(),
            backend_id,
        }
    }

    #[must_use]
    pub fn mint_run_ref(&self, run_id: UuidV7, host_id: ExecutionHostId) -> RunRef {
        RunRef {
            seal: self.seal,
            run_id,
            host_id,
        }
    }
}

/// Paired verifier validating that platform handles were minted by the trusted [`PlatformHandleIssuer`].
pub struct PlatformHandleVerifier {
    seal: [u8; 32],
}

impl PlatformHandleVerifier {
    pub fn verify_secret_handle(&self, handle: &SecretHandle) -> Result<(), AuthError> {
        if constant_time_eq_32(&handle.seal, &self.seal) {
            Ok(())
        } else {
            Err(AuthError::UntrustedIssuer)
        }
    }

    pub fn verify_credential_ref(&self, cred: &CredentialRef) -> Result<(), AuthError> {
        if constant_time_eq_32(&cred.seal, &self.seal) {
            Ok(())
        } else {
            Err(AuthError::UntrustedIssuer)
        }
    }

    pub fn verify_run_ref(&self, run: &RunRef) -> Result<(), AuthError> {
        if constant_time_eq_32(&run.seal, &self.seal) {
            Ok(())
        } else {
            Err(AuthError::UntrustedIssuer)
        }
    }
}

/// Opaque handle referencing a credential stored outside core state (e.g. macOS Keychain).
///
/// Intentionally omits `Debug`, `Display`, `Clone`, and `Copy`, and holds no plaintext secret:
///
/// ```compile_fail,E0277
/// use hex_core::{PlatformHandlePair, SeededEntropy};
/// let mut entropy = SeededEntropy::from_seed(1);
/// let (issuer, _verifier) = PlatformHandlePair::bootstrap(&mut entropy);
/// let handle = issuer.mint_secret_handle("cred-1");
/// let _ = format!("{handle:?}");
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::{PlatformHandlePair, SeededEntropy};
/// let mut entropy = SeededEntropy::from_seed(1);
/// let (issuer, _verifier) = PlatformHandlePair::bootstrap(&mut entropy);
/// let handle = issuer.mint_secret_handle("cred-1");
/// let _ = format!("{handle}");
/// ```
#[derive(PartialEq, Eq, Hash)]
pub struct SecretHandle {
    seal: [u8; 32],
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
/// Intentionally omits `Debug`, `Display`, `Clone`, and `Copy`:
///
/// ```compile_fail,E0277
/// use hex_core::{BackendId, DeterministicIdGen, PlatformHandlePair, SeededEntropy};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 7);
/// let mut entropy = SeededEntropy::from_seed(7);
/// let (issuer, _verifier) = PlatformHandlePair::bootstrap(&mut entropy);
/// let cred = issuer.mint_credential_ref("ref-1", BackendId::generate(&mut id_gen));
/// let _ = format!("{cred:?}");
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::{BackendId, DeterministicIdGen, PlatformHandlePair, SeededEntropy};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 7);
/// let mut entropy = SeededEntropy::from_seed(7);
/// let (issuer, _verifier) = PlatformHandlePair::bootstrap(&mut entropy);
/// let cred = issuer.mint_credential_ref("ref-1", BackendId::generate(&mut id_gen));
/// let _ = format!("{cred}");
/// ```
#[derive(PartialEq, Eq, Hash)]
pub struct CredentialRef {
    seal: [u8; 32],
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
/// Intentionally omits `Debug`, `Display`, `Clone`, and `Copy` and never exposes raw OS handles:
///
/// ```compile_fail,E0277
/// use hex_core::{DeterministicIdGen, ExecutionHostId, IdGen, PlatformHandlePair, SeededEntropy};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 9);
/// let mut entropy = SeededEntropy::from_seed(9);
/// let (issuer, _verifier) = PlatformHandlePair::bootstrap(&mut entropy);
/// let run = issuer.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
/// let _ = format!("{run:?}");
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::{DeterministicIdGen, ExecutionHostId, IdGen, PlatformHandlePair, SeededEntropy};
/// let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 9);
/// let mut entropy = SeededEntropy::from_seed(9);
/// let (issuer, _verifier) = PlatformHandlePair::bootstrap(&mut entropy);
/// let run = issuer.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
/// let _ = format!("{run}");
/// ```
#[derive(PartialEq, Eq, Hash)]
pub struct RunRef {
    seal: [u8; 32],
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
    use super::{AuthError, AuthVerifyContext, AuthorityPair, FencingToken, PlatformHandlePair};
    use crate::id::{
        BackendId, BotId, DeterministicIdGen, ExecutionEpoch, ExecutionHostId, IdGen, SessionId,
        TurnId,
    };
    use crate::time::{LogicalTime, SeededEntropy};

    #[test]
    fn paired_bootstrap_rejects_foreign_issuer_and_not_yet_valid()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 11);
        let mut ent_a = SeededEntropy::from_seed(101);
        let mut ent_b = SeededEntropy::from_seed(202);
        let (mut issuer_a, mut verifier_a) = AuthorityPair::bootstrap(&mut ent_a);
        let (issuer_b, _verifier_b) = AuthorityPair::bootstrap(&mut ent_b);

        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);
        let fence = FencingToken::new(
            SessionId::generate(&mut id_gen),
            bot_a,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(2),
        );

        // Permit minted by issuer_b MUST be rejected by verifier_a with UntrustedIssuer
        let foreign_permit = issuer_b.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(10),
            LogicalTime::new(100),
        )?;
        let ctx = AuthVerifyContext {
            now: LogicalTime::new(50),
            expected_subject: bot_a,
            expected_scope: &"scope-a",
            expected_fencing: Some(&fence),
            min_revocation_epoch: 1,
        };
        assert_eq!(
            verifier_a.verify_and_consume(foreign_permit, &ctx),
            Err(AuthError::UntrustedIssuer)
        );

        // Permit presented before issued_at MUST fail with NotYetValid
        let future_permit = issuer_a.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(60),
            LogicalTime::new(100),
        )?;
        assert_eq!(
            future_permit.consume_with(&verifier_a, &ctx),
            Err(AuthError::NotYetValid {
                now: LogicalTime::new(50),
                issued_at: LogicalTime::new(60),
            })
        );

        // Valid consumption on exact expiry boundary
        let valid = issuer_a.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(10),
            LogicalTime::new(100),
        )?;
        let exact_ctx = AuthVerifyContext {
            now: LogicalTime::new(100),
            expected_subject: bot_a,
            expected_scope: &"scope-a",
            expected_fencing: Some(&fence),
            min_revocation_epoch: 1,
        };
        let consumed = verifier_a.verify_and_consume(valid, &exact_ctx)?;
        assert_eq!(consumed.subject(), bot_a);
        assert_eq!(consumed.consumed_at(), LogicalTime::new(100));

        // Expired at 101
        let expired = issuer_a.issue(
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
            verifier_a.verify_and_consume(expired, &expired_ctx),
            Err(AuthError::Expired { .. })
        ));

        // Verifier-side revocation floor blocks stale permit even if caller passes min_revocation_epoch=0
        let stale = issuer_a.issue(
            bot_a,
            "scope-a",
            "write",
            Some(fence),
            LogicalTime::new(10),
            LogicalTime::new(200),
        )?;
        let new_epoch = issuer_a.advance_revocation_epoch();
        verifier_a.revoke_below(new_epoch);
        let bypass_ctx = AuthVerifyContext {
            now: LogicalTime::new(50),
            expected_subject: bot_a,
            expected_scope: &"scope-a",
            expected_fencing: Some(&fence),
            min_revocation_epoch: 0,
        };
        assert_eq!(
            verifier_a.verify_and_consume(stale, &bypass_ctx),
            Err(AuthError::Revoked {
                permit_epoch: 1,
                min_epoch: 2,
            })
        );

        // Subject mismatch rejected
        let wrong_sub = issuer_a.issue(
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
            min_revocation_epoch: 1,
        };
        assert_eq!(
            verifier_a.verify_and_consume(wrong_sub, &sub_ctx),
            Err(AuthError::SubjectMismatch)
        );
        Ok(())
    }

    #[test]
    fn platform_handle_pair_rejects_foreign_handles() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 19);
        let mut ent_a = SeededEntropy::from_seed(301);
        let mut ent_b = SeededEntropy::from_seed(402);
        let (issuer_a, verifier_a) = PlatformHandlePair::bootstrap(&mut ent_a);
        let (issuer_b, _verifier_b) = PlatformHandlePair::bootstrap(&mut ent_b);

        let sec_a = issuer_a.mint_secret_handle("k1");
        let sec_b = issuer_b.mint_secret_handle("k1");
        assert!(verifier_a.verify_secret_handle(&sec_a).is_ok());
        assert_eq!(
            verifier_a.verify_secret_handle(&sec_b),
            Err(AuthError::UntrustedIssuer)
        );

        let backend = BackendId::generate(&mut id_gen);
        let cred_a = issuer_a.mint_credential_ref("c1", backend);
        let cred_b = issuer_b.mint_credential_ref("c1", backend);
        assert!(verifier_a.verify_credential_ref(&cred_a).is_ok());
        assert_eq!(
            verifier_a.verify_credential_ref(&cred_b),
            Err(AuthError::UntrustedIssuer)
        );

        let run_a = issuer_a.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
        let run_b = issuer_b.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
        assert!(verifier_a.verify_run_ref(&run_a).is_ok());
        assert_eq!(
            verifier_a.verify_run_ref(&run_b),
            Err(AuthError::UntrustedIssuer)
        );
    }
}
