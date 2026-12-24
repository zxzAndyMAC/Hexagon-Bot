//! Non-secret references scoped to the authenticated Peer and initiating document.
//! Removing a grant before any await makes double submission fail closed.
use crate::{
    Desktop, Result,
    approval::{self, Reply, Request, future},
    bridge::Lane,
    busy, denied, native,
    wire::Peer,
};
use hex_protocol::*;
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(Default)]
pub struct Grants {
    entries: Mutex<VecDeque<Grant>>,
    speech: Mutex<VecDeque<SpeechGrant>>,
}

#[derive(Clone, PartialEq, Eq)]
struct SpeechGrant {
    page: u64,
    started: Instant,
    challenge: SpeechCredentialChallenge,
}

impl SpeechGrant {
    fn valid(&self, page: u64) -> bool {
        self.page == page
            && self.started.elapsed() < Duration::from_secs(300)
            && current(self.challenge.expires_at_ms)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    page: u64,
    started: Instant,
    pub binding: Binding,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Binding {
    Draft {
        prepared: PreparedServiceDraft,
        target: Option<ServiceId>,
        revision: Option<SafeU64>,
        stored: Option<(CredentialEnrollmentChallenge, String)>,
    },
    Connector(ConnectorAuthPlan),
}

/// Non-secret receipt returned to WebView JS by `hex_speech_enroll_credential`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SpeechEnrollResult {
    pub credential_receipt_id: CredentialReceiptId,
    pub provider: SpeechCredentialProvider,
    pub fingerprint_redacted: String,
}

impl Grant {
    fn id(&self) -> &str {
        match &self.binding {
            Binding::Draft { prepared, .. } => prepared.draft_id.as_str(),
            Binding::Connector(p) => &p.challenge_id,
        }
    }

    pub fn valid(&self, page: u64) -> bool {
        self.page == page
            && self.started.elapsed() < Duration::from_secs(300)
            && match &self.binding {
                Binding::Draft {
                    prepared, stored, ..
                } => {
                    current(prepared.expires_at_ms)
                        && stored.as_ref().is_none_or(|(c, _)| future(c.expires_at_ms))
                }
                Binding::Connector(plan) => current(plan.expires_at_ms),
            }
    }

    pub fn confirms(&self, frame: &ServerFrame) -> bool {
        let Binding::Draft {
            prepared, stored, ..
        } = &self.binding
        else {
            return false;
        };
        matches!(frame, ServerFrame::CommandAck { result: CommandResponse::ServiceSaved { service }, .. }
            if service.protocol == prepared.protocol && stored.as_ref().is_none_or(|(_, registered)|
                matches!(&service.key_state, ServiceKeyState::Stored { fingerprint_redacted } if fingerprint_redacted == registered)))
    }

    pub fn matches(&self, c: &CommandRequest) -> bool {
        use CommandRequest::*;
        match (&self.binding, c) {
            (
                Binding::Draft {
                    prepared,
                    target,
                    revision,
                    stored,
                },
                CreateService {
                    draft_id,
                    credential_receipt_id,
                    ..
                }
                | UpdateService {
                    draft_id,
                    credential_receipt_id,
                    ..
                },
            ) => {
                &prepared.draft_id == draft_id
                    && match c {
                        CreateService { .. } => target.is_none() && revision.is_none(),
                        UpdateService {
                            service_id,
                            expected_rev,
                            ..
                        } => {
                            target.as_ref() == Some(service_id)
                                && revision.as_ref() == Some(expected_rev)
                        }
                        _ => false,
                    }
                    && match (stored, credential_receipt_id) {
                        (Some((challenge, _)), Some(receipt)) => {
                            receipt == &challenge.credential_receipt_id
                        }
                        (None, None) => !prepared.requires_credential_enrollment,
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

impl Grants {
    pub fn remember(&self, page: u64, binding: Binding) -> Result<()> {
        self.store(Grant {
            page,
            started: Instant::now(),
            binding,
        })
    }

    pub fn store(&self, grant: Grant) -> Result<()> {
        let mut entries = self.entries.lock().map_err(|_| denied())?;
        if !grant.valid(grant.page) || entries.iter().any(|g| g.id() == grant.id()) {
            return Err(denied());
        }
        if entries.len() == 16 {
            entries.pop_front();
        }
        entries.push_back(grant);
        Ok(())
    }

    // Probing must leave the original grant available for a later save.
    pub(crate) fn inspect<T>(
        &self,
        page: u64,
        id: &str,
        read: impl FnOnce(Option<&Grant>) -> T,
    ) -> Result<T> {
        let entries = self.entries.lock().map_err(|_| denied())?;
        let grant = entries.iter().find(|g| g.id() == id);
        if grant.is_some_and(|g| !g.valid(page) || !matches!(g.binding, Binding::Draft { .. })) {
            return Err(denied());
        }
        Ok(read(grant))
    }

    pub fn take(&self, page: u64, id: &str) -> Result<Grant> {
        let mut entries = self.entries.lock().map_err(|_| denied())?;
        let pos = entries
            .iter()
            .position(|g| g.id() == id && g.valid(page))
            .ok_or_else(denied)?;
        entries.remove(pos).ok_or_else(denied)
    }

    pub fn remember_speech(&self, page: u64, challenge: SpeechCredentialChallenge) -> Result<()> {
        let grant = SpeechGrant {
            page,
            started: Instant::now(),
            challenge,
        };
        let mut entries = self.speech.lock().map_err(|_| denied())?;
        if !grant.valid(page)
            || entries
                .iter()
                .any(|g| g.challenge.challenge_id == grant.challenge.challenge_id)
        {
            return Err(denied());
        }
        if entries.len() == 16 {
            entries.pop_front();
        }
        entries.push_back(grant);
        Ok(())
    }

    pub fn take_speech(&self, page: u64, id: &str) -> Result<SpeechCredentialChallenge> {
        let mut entries = self.speech.lock().map_err(|_| denied())?;
        let pos = entries
            .iter()
            .position(|g| g.challenge.challenge_id.as_str() == id && g.valid(page))
            .ok_or_else(denied)?;
        entries.remove(pos).map(|g| g.challenge).ok_or_else(denied)
    }
}

fn current(expiry: SafeU64) -> bool {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .is_ok_and(|now| {
            let expiry = u128::from(expiry.get());
            now.as_millis() < expiry && expiry <= now.as_millis() + 300_000
        })
}

pub(crate) fn verify(
    prepared: &PreparedServiceDraft,
    revision: Option<SafeU64>,
    c: &CredentialEnrollmentChallenge,
) -> Result<()> {
    if c.keychain_service != "dev.hexagon.daemon"
        || !approval::v7(c.credential_receipt_id.as_str())
        || c.draft_id != prepared.draft_id
        || c.endpoint_preview != prepared.endpoint_preview
        || c.protocol != prepared.protocol
        || revision.is_some_and(|v| v != c.rev_binding)
        || !current(c.expires_at_ms)
    {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn verify_speech(
    provider: SpeechCredentialProvider,
    challenge_id: &SpeechChallengeId,
    c: &SpeechCredentialChallenge,
) -> Result<()> {
    if c.keychain_service != "dev.hexagon.daemon"
        || c.provider != provider
        || &c.challenge_id != challenge_id
        || !approval::v7(c.credential_receipt_id.as_str())
        || !current(c.expires_at_ms)
    {
        return Err(denied());
    }
    Ok(())
}

/// Deposits a speech provider API key strictly via native prompt + private authenticated UDS
/// AEAD control lane into OS Keychain, returning ONLY `CredentialReceiptId` + redacted fingerprint.
pub async fn enroll_speech<L, F>(
    state: &Desktop,
    peer: &Peer,
    page: u64,
    provider: SpeechCredentialProvider,
    challenge_id: SpeechChallengeId,
    live: impl Fn() -> L + Sync,
    prompt: impl FnOnce(String) -> F,
) -> Result<SpeechEnrollResult>
where
    L: approval::LiveCheck,
    F: Future<Output = Result<Zeroizing<Vec<u8>>>>,
{
    let _prompt = state.selection.try_acquire().map_err(|_| busy())?;
    let c = peer.grants.take_speech(page, challenge_id.as_str())?;
    verify_speech(provider, &challenge_id, &c)?;
    // D80 (INV-D80-06): Enforce page/peer/expiry integrity fail-closed first
    // (Unauthorized), then preserve focus-drift UserCancelled from `live`.
    let valid = || -> Result<()> {
        if state.page() != page || !peer.live() || !future(c.expires_at_ms) {
            return Err(denied());
        }
        live().check()
    };
    valid()?;
    let provider_tag = serde_json::to_string(&c.provider).map_err(|_| denied())?;
    let body = format!(
        "Enroll speech provider credential ({provider_tag})\nReceipt: {}",
        c.credential_receipt_id
    );
    let secret = prompt(body).await?;
    let fingerprint_redacted = deposit(
        peer,
        c.credential_receipt_id.as_str(),
        approval::digest(&c)?,
        secret,
        &valid,
    )
    .await?;
    Ok(SpeechEnrollResult {
        credential_receipt_id: c.credential_receipt_id,
        provider: c.provider,
        fingerprint_redacted,
    })
}

pub async fn begin<L, F>(
    state: &Desktop,
    peer: &Peer,
    page: u64,
    frame: &ClientFrame,
    live: impl Fn() -> L + Sync,
    prompt: impl FnOnce(String) -> F,
) -> Result<ServerFrame>
where
    L: approval::LiveCheck,
    F: Future<Output = Result<Zeroizing<Vec<u8>>>>,
{
    let _prompt = state.selection.try_acquire().map_err(|_| busy())?;
    let ClientFrame::Command {
        command: CommandRequest::BeginCredentialEnrollment { draft_id },
        ..
    } = frame
    else {
        return Err(denied());
    };
    let mut grant = peer.grants.take(page, draft_id.as_str())?;
    let Binding::Draft {
        prepared,
        target,
        revision,
        stored: None,
    } = &grant.binding
    else {
        return Err(denied());
    };
    if !prepared.requires_credential_enrollment {
        return Err(denied());
    }
    let valid_grant = || -> Result<()> {
        if !peer.live() || !grant.valid(state.page()) {
            return Err(denied());
        }
        live().check()
    };
    valid_grant()?;
    let ack = {
        let _permit = state.permit(frame)?;
        let valid_bool = || valid_grant().is_ok();
        let res = Lane::Command
            .authorized(peer, frame, None, &valid_bool)
            .await;
        approval::map_focus_drift(res, &valid_grant)?
    };
    let ServerFrame::CommandAck {
        result: CommandResponse::CredentialEnrollmentStarted { challenge: c },
        ..
    } = &ack
    else {
        return Err(denied());
    };
    verify(prepared, *revision, c)?;
    let lang = native::text::current();
    let body = lang.service((
        &format_args!("{:?}", c.endpoint_preview),
        &serde_json::to_string(&c.protocol).map_err(|_| denied())?,
        &target.as_ref().map_or(lang.new_service(), |s| s.as_str()),
        &c.rev_binding,
        &c.draft_id,
    ))?;
    let valid = || -> Result<()> {
        if !peer.live() || !grant.valid(state.page()) || !future(c.expires_at_ms) {
            return Err(denied());
        }
        live().check()
    };
    valid()?;
    let secret = prompt(body).await?;
    let fingerprint = deposit(
        peer,
        c.credential_receipt_id.as_str(),
        approval::digest(c)?,
        secret,
        &valid,
    )
    .await?;
    if let Binding::Draft { stored, .. } = &mut grant.binding {
        *stored = Some((c.clone(), fingerprint));
    }
    peer.grants.store(grant)?;
    Ok(ack)
}

pub(crate) fn fingerprint(value: &str) -> bool {
    value.strip_prefix("ref-").is_some_and(|s| {
        s.len() == 12
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub(crate) async fn deposit<L: approval::LiveCheck>(
    peer: &Peer,
    id: &str,
    digest: [u8; 32],
    secret: Zeroizing<Vec<u8>>,
    valid: impl Fn() -> L + Sync,
) -> Result<String> {
    if !approval::v7(id) || !peer.live() {
        return Err(denied());
    }
    valid().check()?;
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| denied())?;
    let binary = seal(peer, id, digest, secret, nonce)?;
    let proof = Request::DepositCredential {
        receipt_id: id,
        binding_digest: digest,
    };
    let valid_result = || -> Result<()> {
        if !peer.live() {
            return Err(denied());
        }
        valid().check()
    };
    let valid_bool = || valid_result().is_ok();
    // D78-P0-1 (INV-D78-02): Split OS Keychain availability failure from
    // cryptographic/proof rejection without leaking secrets or UUIDs.
    // D80 (INV-D80-06): Preserve UserCancelled focus drift over Unauthorized
    // if send_tracked aborted or focus drifted during deposit.
    let reply = approval::map_focus_drift(
        approval::control(peer, &proof, Some(&binary), &valid_bool).await,
        &valid_result,
    )?;
    match reply {
        Reply::CredentialDeposited {
            fingerprint_redacted,
        } => {
            if !fingerprint(&fingerprint_redacted) {
                return Err(denied());
            }
            valid_result()?;
            Ok(fingerprint_redacted)
        }
        Reply::KeychainUnavailable => {
            valid_result()?;
            Err(ProtocolError::new(
                ErrorCode::BackendUnavailable,
                "Keychain storage unavailable",
            ))
        }
        _ => Err(denied()),
    }
}

fn context(peer: &Peer, id: &str, digest: [u8; 32]) -> Result<(ring::aead::LessSafeKey, Vec<u8>)> {
    use ring::{aead, hkdf};
    let receipt = uuid::Uuid::parse_str(id).map_err(|_| denied())?;
    let epoch = peer.epoch.get().to_be_bytes();
    let info: &[&[u8]] = &[b"key", &epoch, receipt.as_bytes(), &digest];
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(peer.key.as_ref());
    let key = prk
        .expand(info, &aead::CHACHA20_POLY1305)
        .map_err(|_| denied())?;
    let key = aead::LessSafeKey::new(aead::UnboundKey::from(key));
    let aad = [
        b"hex-deposit-v1".as_slice(),
        &epoch,
        receipt.as_bytes(),
        &digest,
    ]
    .concat();
    Ok((key, aad))
}

fn seal(
    peer: &Peer,
    id: &str,
    digest: [u8; 32],
    mut secret: Zeroizing<Vec<u8>>,
    nonce: [u8; 12],
) -> Result<Zeroizing<Vec<u8>>> {
    use ring::aead;
    if !(1..=4096).contains(&secret.len())
        || nonce == [0; 12]
        || !std::str::from_utf8(&secret)
            .is_ok_and(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
    {
        return Err(denied());
    }
    let (key, aad) = context(peer, id, digest)?;
    let tag = key
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            &mut secret,
        )
        .map_err(|_| denied())?;
    let size = secret.len() + 28;
    let mut data = Zeroizing::new(Vec::with_capacity(size + 4));
    data.extend_from_slice(&(size as u32).to_be_bytes());
    data.extend_from_slice(&nonce);
    data.extend_from_slice(&secret);
    data.extend_from_slice(tag.as_ref());
    Ok(data)
}

pub async fn local(
    state: &Desktop,
    peer: &Peer,
    page: u64,
    frame: ClientFrame,
) -> Result<ServerFrame> {
    type NoPanel = fn(String) -> std::future::Ready<Result<Zeroizing<Vec<u8>>>>;
    complete(state, peer, page, frame, || peer.live(), None::<NoPanel>).await
}

pub async fn complete<L, F>(
    state: &Desktop,
    peer: &Peer,
    page: u64,
    mut frame: ClientFrame,
    live: impl Fn() -> L + Sync,
    prompt: Option<impl FnOnce(String) -> F>,
) -> Result<ServerFrame>
where
    L: approval::LiveCheck,
    F: Future<Output = Result<Zeroizing<Vec<u8>>>>,
{
    let ClientFrame::Command {
        command:
            CommandRequest::CompleteConnectorAuth {
                connector_id,
                challenge_id,
                credential_receipt_id,
                ..
            },
        ..
    } = &mut frame
    else {
        return Err(denied());
    };
    if credential_receipt_id.is_some() || !peer.live() {
        return Err(denied());
    }
    live().check()?;
    let grant = peer.grants.take(page, challenge_id)?;
    let Binding::Connector(plan) = &grant.binding else {
        return Err(denied());
    };
    if &plan.connector_id != connector_id || plan.uses_local_delegate != prompt.is_none() {
        return Err(denied());
    }
    let valid = || -> Result<()> {
        if !peer.live() || !grant.valid(state.page()) {
            return Err(denied());
        }
        live().check()
    };
    if let Some(prompt) = prompt {
        let _prompt = state.selection.try_acquire().map_err(|_| busy())?;
        if !approval::v7(challenge_id) {
            return Err(denied());
        }
        valid()?;
        let body = native::text::current().connector((
            &serde_json::to_string(&plan.kind).map_err(|_| denied())?,
            &plan.connector_id,
            &format_args!("{:?}", plan.requested_scopes),
        ))?;
        let secret = prompt(body).await?;
        deposit(peer, challenge_id, approval::digest(plan)?, secret, &valid).await?;
        *credential_receipt_id = Some(challenge_id.clone().into());
    }
    let _permit = state.permit(&frame)?;
    let valid_bool = || valid().is_ok();
    let reply = approval::map_focus_drift(
        Lane::Command
            .authorized(peer, &frame, None, &valid_bool)
            .await,
        &valid,
    )?;
    if !matches!(&reply, ServerFrame::CommandAck { result: CommandResponse::ConnectorAuthCompleted { connector }, .. } if connector.kind == plan.kind)
    {
        return Err(crate::bridge::unconfirmed());
    }
    Ok(reply)
}
#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    #[test]
    fn fixed_deposit_wire_and_boundaries() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut peer = Peer::new(Default::default(), 1, Zeroizing::new([42; 32]));
        peer.epoch = 123.into();
        let id = "01960c1a-7b2e-7a11-8f30-2a2b3c4d5e03";
        let encrypt =
            |input: &[u8]| seal(&peer, id, [17; 32], Zeroizing::new(input.to_vec()), [7; 12]);
        let bytes = encrypt(b"synthetic").map_err(|_| "seal")?;
        let hex = |s: &[u8]| s.iter().map(|n| format!("{n:02x}")).collect::<String>();
        assert_eq!(
            hex(&bytes),
            "000000250707070707070707070707076a31ee00d5b0d6b82e25ea0f36cfc9445b47ce2077ab3fdd00"
        );
        assert_eq!(
            hex(&Sha256::digest(&bytes)),
            "1ad92b847cdd55e6631884ef6a6bc4f1603d9dd6ced5862987f2ab17f69c6eb1"
        );
        let (key, aad) = context(&peer, id, [17; 32]).map_err(|_| "key")?;
        assert_eq!(aad.len(), 70);
        for index in [None, Some(0), Some(24)] {
            let mut payload = Zeroizing::new(bytes[16..].to_vec());
            if let Some(i) = index {
                payload[i] ^= 1;
            }
            let opened = key.open_in_place(
                ring::aead::Nonce::assume_unique_for_key([7; 12]),
                ring::aead::Aad::from(&aad),
                &mut payload,
            );
            if index.is_none() {
                assert!(opened.is_ok_and(|v| v == b"synthetic"));
            } else {
                assert!(opened.is_err());
            }
        }
        assert_eq!(encrypt(&[b'x'; 4096]).map(|v| v.len()), Ok(4128));
        assert_eq!(encrypt(b"x").map(|v| v.len()), Ok(33));
        for bad in [b"".as_slice(), b"\r\n", b"\x00", b"\xff", &[b'x'; 4097]] {
            assert!(encrypt(bad).is_err());
        }
        assert!(seal(&peer, id, [17; 32], Zeroizing::new(b"x".to_vec()), [0; 12]).is_err());
        Ok(())
    }
}
