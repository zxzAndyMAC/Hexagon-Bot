pub(crate) mod workspace;
use hex_core::SecretHandle;

#[must_use]
pub fn has_handle(handle: &SecretHandle) -> bool {
    !handle.key_id().is_empty()
}
use crate::{Error, Result};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroize;

pub struct AppKey(hmac::Key);
impl AppKey {
    pub fn new(mut key: [u8; 32]) -> Self {
        let secret = hmac::Key::new(hmac::HMAC_SHA256, &key);
        key.zeroize();
        Self(secret)
    }
    pub fn prove(&self, nonce: &[u8; 32]) -> [u8; 32] {
        let mut proof = [0; 32];
        proof.copy_from_slice(hmac::sign(&self.0, nonce).as_ref());
        proof
    }
}
pub struct Challenge {
    gate: Uuid,
    nonce: [u8; 32],
    until: Instant,
}
impl Challenge {
    pub fn bytes(&self) -> &[u8; 32] {
        &self.nonce
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Ping,
    Read,
    Write,
    Run,
    Install,
    Login,
    Keychain,
    Cdp,
    Cua,
}
pub struct Authorized<Scope, Operation> {
    subject: Uuid,
    generation: u64,
    scope: Scope,
    op: Operation,
    until: Instant,
}
pub struct Session {
    gate: Uuid,
    id: Uuid,
    local: bool,
    generation: Arc<Mutex<Option<u64>>>,
}
impl Session {
    pub(crate) fn lifetime(&self) -> std::sync::Weak<Mutex<Option<u64>>> {
        Arc::downgrade(&self.generation)
    }
    pub fn subject(&self) -> Uuid {
        self.id
    }
}
#[derive(Clone)]
pub struct AuthGate {
    id: Uuid,
    key: Arc<AppKey>,
    deposit_prk: ring::hkdf::Prk,
}
impl AuthGate {
    pub fn new(mut key: [u8; 32]) -> Self {
        let deposit_prk =
            ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(&key);
        let app = AppKey::new(key);
        key.zeroize();
        Self {
            deposit_prk,
            id: Uuid::now_v7(),
            key: Arc::new(app),
        }
    }
    pub(crate) fn open_deposit<'a>(
        &self,
        epoch: u64,
        id: Uuid,
        digest: [u8; 32],
        data: &'a mut [u8],
    ) -> Result<&'a [u8]> {
        use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce};
        if !(29..=4124).contains(&data.len()) {
            return Err(Error::Denied);
        }
        let (nonce, ciphertext) = data.split_at_mut(12);
        if nonce == [0; 12] {
            return Err(Error::Denied);
        }
        let context = [epoch.to_be_bytes().as_slice(), id.as_bytes(), &digest].concat();
        let info = [b"key".as_slice(), &context];
        let key = LessSafeKey::new(
            self.deposit_prk
                .expand(&info, &CHACHA20_POLY1305)
                .map_err(|_| Error::Denied)?
                .into(),
        );
        let aad = [b"hex-deposit-v1".as_slice(), &context].concat();
        let bytes = key
            .open_in_place(
                Nonce::try_assume_unique_for_key(nonce).map_err(|_| Error::Denied)?,
                Aad::from(aad),
                ciphertext,
            )
            .map_err(|_| Error::Denied)?;
        let text = std::str::from_utf8(bytes).map_err(|_| Error::Denied)?;
        if text.chars().any(char::is_control) {
            return Err(Error::Denied);
        }
        Ok(bytes)
    }
    pub fn challenge(&self) -> Result<Challenge> {
        let mut nonce = [0; 32];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::Denied)?;
        Ok(Challenge {
            gate: self.id,
            nonce,
            until: Instant::now() + Duration::from_secs(3),
        })
    }
    pub fn accept(&self, c: Challenge, proof: &[u8; 32]) -> Result<Session> {
        if c.gate != self.id || Instant::now() >= c.until {
            return Err(Error::Denied);
        }
        hmac::verify(&self.key.0, c.bytes(), proof).map_err(|_| Error::Denied)?;
        Ok(self.session(true))
    }
    pub(crate) fn host_session(
        &self,
        s: &Session,
        slot: &std::sync::OnceLock<Session>,
    ) -> Result<()> {
        self.application(s)?;
        let app = slot.get_or_init(|| self.session(true));
        self.application(app)?;
        Ok(())
    }
    fn session(&self, local: bool) -> Session {
        Session {
            gate: self.id,
            id: Uuid::now_v7(),
            local,
            generation: Arc::new(Mutex::new(Some(0))),
        }
    }
    /// Reservation for a paired remote transport. No P1 machine privileges.
    pub fn remote(&self) -> Session {
        self.session(false)
    }
    fn state<'a>(&self, s: &'a Session) -> Result<std::sync::MutexGuard<'a, Option<u64>>> {
        if s.gate != self.id {
            return Err(Error::Denied);
        }
        s.generation.lock().map_err(|_| Error::Denied)
    }
    pub fn revoke(&self, s: &Session) -> Result<()> {
        *self.state(s)? = None;
        Ok(())
    }
    pub fn rotate(&self, s: &Session) -> Result<()> {
        let mut gen_id = self.state(s)?;
        *gen_id = gen_id.and_then(|id| id.checked_add(1));
        Ok(())
    }
    pub fn issue(
        &self,
        s: &Session,
        scope: Uuid,
        op: Op,
        ttl: Duration,
    ) -> Result<Authorized<Uuid, Op>> {
        let generation = self.state(s)?.ok_or(Error::Denied)?;
        if (!s.local && op != Op::Ping) || ttl.is_zero() || ttl > Duration::from_secs(30) {
            return Err(Error::Denied);
        }
        Ok(Authorized {
            subject: s.id,
            generation,
            scope,
            op,
            until: Instant::now() + ttl,
        })
    }
    pub fn consume(
        &self,
        s: &Session,
        scope: Uuid,
        op: Op,
        permit: Authorized<Uuid, Op>,
    ) -> Result<()> {
        self.check(s, scope, op, &permit)
    }
    pub(crate) fn check(
        &self,
        s: &Session,
        scope: Uuid,
        op: Op,
        permit: &Authorized<Uuid, Op>,
    ) -> Result<()> {
        let generation = self.state(s)?;
        if *generation != Some(permit.generation)
            || permit.subject != s.id
            || scope != permit.scope
            || op != permit.op
            || Instant::now() >= permit.until
            || (!s.local && op != Op::Ping)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

impl AppKey {
    pub(crate) fn client_nonce(&self) -> Result<[u8; 32]> {
        let mut bytes = [0; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| Error::Denied)?;
        Ok(bytes)
    }
    pub(crate) fn verify_server(
        &self,
        client: &[u8; 32],
        nonce: &[u8; 32],
        tag: &[u8; 32],
    ) -> Result<()> {
        hmac::verify(&self.0, &server_message(client, nonce), tag).map_err(|_| Error::Denied)
    }
}
fn server_message(client: &[u8; 32], nonce: &[u8; 32]) -> Vec<u8> {
    [b"ready".as_slice(), client, nonce].concat()
}
impl AuthGate {
    pub(crate) fn server_mac(&self, client: &[u8; 32], nonce: &[u8; 32]) -> hmac::Tag {
        hmac::sign(&self.key.0, &server_message(client, nonce))
    }
}

pub(crate) struct EntropySource(pub bool);
impl hex_core::Entropy for EntropySource {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        if SystemRandom::new().fill(dest).is_err() {
            self.0 = false
        }
    }
}
impl AuthGate {
    /// All successful local proofs on one gate authenticate the launcher's
    /// application. This never replaces a connection ID in a permit.
    pub(crate) fn application(&self, s: &Session) -> Result<Uuid> {
        self.local_generation(s)?;
        Ok(self.id)
    }
    pub(crate) fn local_generation(&self, s: &Session) -> Result<u64> {
        if !s.local {
            return Err(Error::Denied);
        }
        self.state(s)?.ok_or(Error::Denied)
    }
    /// Trusted host gesture only. An agent has neither the local session nor
    /// the authority pair. Never expose this method as an agent tool.
    pub fn approve_hooks(
        &self,
        s: &Session,
        mut plan: crate::scm::HookPlan,
    ) -> Result<crate::scm::HookPlan> {
        use hex_core::{BotId, LogicalTime, UuidV7, autonomy_hooks::*};
        let generation = self.local_generation(s)?;
        let inventory = plan.pending().ok_or(Error::Denied)?;
        let mut entropy = EntropySource(true);
        let (authority, verifier) = HumanApprovalPair::bootstrap(&mut entropy);
        if !entropy.0 {
            return Err(Error::Stopped);
        }
        let subject =
            BotId::from_uuid(UuidV7::try_from_bytes(s.id.into_bytes()).map_err(|_| Error::Denied)?);
        let action_digest = inventory.combined_digest();
        let now = LogicalTime::new(0);
        let permit = authority
            .issue_approval(HumanApprovalRequest {
                subject,
                action_digest,
                fencing: None,
                issued_at: now,
                expires_at: now.saturating_add(30000),
            })
            .map_err(|_| Error::Denied)?;
        let proof = PushHookGate::approve_hooks(
            inventory,
            permit,
            &verifier,
            &HumanApprovalVerifyCtx {
                now,
                expected_subject: subject,
                expected_action_digest: action_digest,
                expected_fencing: None,
                min_revocation_epoch: verifier.min_revocation_epoch(),
            },
            30000,
        )
        .map_err(|_| Error::Denied)?;
        plan.accept(s.id, generation, proof)?;
        Ok(plan)
    }
}

// This permit is local, short lived and consumed inside the writer after
// comparing the reviewed native fence. It cannot authorize tool execution.
pub(crate) struct ResolveRecoveryOp;
pub(crate) struct RecoveryPermit {
    permit: Authorized<Uuid, ResolveRecoveryOp>,
    lifetime: std::sync::Weak<Mutex<Option<u64>>>,
}
impl AuthGate {
    pub(crate) fn review_recovery(
        &self,
        s: &Session,
        checkpoint: Uuid,
        review: impl FnOnce() -> Result<()>,
    ) -> Result<RecoveryPermit> {
        let generation = self.local_generation(s)?;
        review()?;
        Ok(RecoveryPermit {
            lifetime: s.lifetime(),
            permit: Authorized {
                subject: s.id,
                generation,
                scope: checkpoint,
                op: ResolveRecoveryOp,
                until: Instant::now() + Duration::from_secs(30),
            },
        })
    }
}
impl RecoveryPermit {
    pub(crate) fn consume(self, subject: Uuid, checkpoint: Uuid) -> Result<()> {
        let live = self.lifetime.upgrade().ok_or(Error::Denied)?;
        let p = self.permit;
        if p.subject != subject
            || p.scope != checkpoint
            || Instant::now() >= p.until
            || *live.lock().map_err(|_| Error::Denied)? != Some(p.generation)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use proptest::prelude::*;
    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 64,
            rng_seed: proptest::test_runner::RngSeed::Fixed(0x21_2026_1214),
            failure_persistence: None,
            ..Default::default()
        })]
        #[test]
        fn checkpoint_requires_exact_principal_and_live_generation(
            same_subject in any::<bool>(),same_target in any::<bool>(),
            revoked in any::<bool>(),approved in any::<bool>()
        ) {
            let gate=AuthGate::new([29;32]);
            let s=gate.session(true);
            let target=Uuid::now_v7();
            let token=gate.review_recovery(&s,target,||if approved{Ok(())}else{Err(Error::Denied)});
            if revoked {prop_assert!(gate.revoke(&s).is_ok());}
            let subject=if same_subject{s.subject()}else{gate.session(true).subject()};
            let id=if same_target{target}else{Uuid::now_v7()};
            prop_assert_eq!(token.and_then(|p|p.consume(subject,id)).is_ok(),
                approved && same_target && same_subject && !revoked);
        }
    }
}
