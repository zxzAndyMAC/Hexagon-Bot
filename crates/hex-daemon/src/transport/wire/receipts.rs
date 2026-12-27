//! The private host channel and the public command must agree on the live resource.
use super::*;
use crate::{platform::Host, transport::Reply};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

mod grant;
mod probe;
use probe::MINIMAL;

type Digest = [u8; 32];
pub(super) fn digest(value: &impl serde::Serialize) -> Result<Digest> {
    Ok(*hex_core::sha256(json(value)?.as_bytes()).as_bytes())
}
fn id(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| Error::Denied)
}
#[derive(PartialEq, Eq)]
struct Scope {
    app: Uuid,
    epoch: SafeU64,
    generation: Option<String>,
}
struct Approval {
    inner: Digest,
    candidate: Option<CommandId>,
    scope: Scope,
    until: Instant,
    kind: String,
    target: String,
    resource: Digest,
    expected: String,
    decision: Digest,
}
struct Enrollment {
    scope: Scope,
    until: Instant,
    digest: Digest,
    key: Option<Uuid>,
    fingerprint: String,
}
#[derive(Default)]
pub(in crate::transport) struct Book {
    approvals: Mutex<HashMap<Uuid, Approval>>,
    enrollments: Mutex<HashMap<Uuid, Enrollment>>,
    speech_challenges: Mutex<HashMap<Uuid, SpeechCredentialChallenge>>,
    pending_erase: Mutex<std::collections::VecDeque<Uuid>>,
}
fn cleanup_warning(reason: &'static str) {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr().lock(),
        "hex-daemon credential cleanup: {reason}"
    );
}
impl Kernel {
    fn receipt_scope(&self, s: &Session, workspace: Option<WorkspaceScopeId>) -> Result<Scope> {
        let app = self.gate.application(s)?;
        let generation = workspace
            .map(|scope| {
                self.store
                    .db
                    .call(move |db| workspace::generation(db, &scope))
            })
            .transpose()?;
        Ok(Scope {
            app,
            epoch: self.epoch,
            generation,
        })
    }
    fn pop_approval(&self, receipt: &ApprovalReceiptId) -> Result<Approval> {
        self.receipts
            .approvals
            .lock()
            .map_err(|_| Error::Denied)?
            .remove(&id(receipt.as_str())?)
            .ok_or(Error::Denied)
    }
    fn consume_approval(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
        workspace: Option<WorkspaceScopeId>,
    ) -> Result<Approval> {
        let a = self.pop_approval(receipt)?;
        if a.scope != self.receipt_scope(s, workspace)? || a.until <= Instant::now() {
            return Err(Error::Denied);
        }
        Ok(a)
    }
    pub(super) fn consume_account_switch(
        &self,
        s: &Session,
        id: &ApprovalReceiptId,
        p: &AccountSwitchPreview,
        use_draft: bool,
    ) -> Result<()> {
        let a = self.consume_approval(s, id, None)?;
        let resource = digest(p)?;
        require(
            a.kind == "SwitchSessionAccount"
                && a.target == p.session_id.as_str()
                && a.resource == resource
                && a.inner == resource
                && a.decision == digest(&("SwitchSessionAccount", p, use_draft))?,
        )
    }
    pub(super) fn approve_app_update_restart(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
        target_version: &str,
        expected_sha256: &Sha256Hex,
    ) -> Result<()> {
        let a = self.consume_approval(s, receipt, None)?;
        let status = self.app_update_status()?;
        let UpgradePhase::StagedVerified {
            target_version: staged_ver,
            binary_digest,
        } = &status.phase
        else {
            return Err(Error::Denied);
        };
        let want_resource = digest(&(
            "PrepareAppUpdateRestart",
            &status.current_version,
            target_version,
            expected_sha256,
        ))?;
        let want_decision = digest(&("PrepareAppUpdateRestart", target_version, expected_sha256))?;
        if a.kind != "PrepareAppUpdateRestart"
            || staged_ver != target_version
            || binary_digest != expected_sha256
            || a.target != target_version
            || a.expected != expected_sha256.as_str()
            || a.resource != want_resource
            || a.inner != want_resource
            || a.decision != want_decision
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn approve_config_backup_import(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
        payload_json: &str,
        mode: ConfigImportMode,
        preview: &ConfigImportPreview,
    ) -> Result<()> {
        let a = self.consume_approval(s, receipt, None)?;
        let payload_sha = hex_core::sha256(payload_json.as_bytes()).to_hex();
        let want_resource = digest(preview)?;
        let want_decision = digest(&("ApplyConfigBackupImport", &payload_sha, mode))?;
        if a.kind != "ApplyConfigBackupImport"
            || a.target != payload_sha
            || a.expected != payload_sha
            || a.resource != want_resource
            || a.inner != want_resource
            || a.decision != want_decision
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn approve_ecosystem_import(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
        workspace_scope_id: &Option<WorkspaceScopeId>,
        selected_item_ids: &[String],
        overwrite_conflicts: bool,
        selected_items: &[EcosystemImportItem],
    ) -> Result<()> {
        let a = self.consume_approval(s, receipt, workspace_scope_id.clone())?;
        let want_resource = digest(&selected_items)?;
        let want_target = hex_core::ContentDigest::from_bytes(want_resource).to_hex();
        let want_expected = workspace_scope_id
            .as_ref()
            .map_or("global", |id| id.as_str());
        let want_decision = digest(&(
            "ApplyEcosystemImport",
            workspace_scope_id,
            selected_item_ids,
            overwrite_conflicts,
        ))?;
        if a.kind != "ApplyEcosystemImport"
            || a.target != want_target
            || a.expected != want_expected
            || a.resource != want_resource
            || a.inner != want_resource
            || a.decision != want_decision
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn approve_update(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
        plan: &BackendUpdatePlan,
        pin: &Sha256Hex,
    ) -> Result<()> {
        let a = self.consume_approval(s, receipt, None)?;
        if a.kind != "BackendUpdateConfirm"
            || a.target != plan.plan_id.as_str()
            || a.resource != update_resource(plan)?
            || a.inner != digest(plan)?
            || !plan.runnable
            || a.expected != pin.as_str()
            || a.decision != update_decision(plan)?
            || now()? >= plan.expires_at_ms
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn approve_needs(
        &self,
        s: &Session,
        receipt: &ApprovalReceiptId,
        entry: &NeedsYouEntry,
        decision: &NeedsYouDecision,
        note: &Option<String>,
    ) -> Result<NeedsGrant> {
        let mut a = self.consume_approval(s, receipt, entry.workspace_scope_id.clone())?;
        valid(note.as_ref().is_none_or(|n| !n.trim().is_empty()))?;
        if a.target != entry.item_id.as_str()
            || a.resource != digest(entry)?
            || a.expected != entry.rev.get().to_string()
        {
            return Err(Error::Denied);
        }
        let actual = match (decision, a.kind.as_str()) {
            (NeedsYouDecision::Approve | NeedsYouDecision::Deny, "NeedsYouHookApproval") => {
                decision.clone()
            }
            (
                NeedsYouDecision::ConfirmRecovery {
                    decision,
                    new_command_id,
                },
                "NeedsYouRecoveryConfirm",
            ) => {
                valid(new_command_id.is_none())?;
                if *decision == RecoveryHumanDecision::Abandon {
                    a.candidate = None;
                }
                NeedsYouDecision::ConfirmRecovery {
                    decision: *decision,
                    new_command_id: a.candidate.clone(),
                }
            }
            _ => return Err(Error::Denied),
        };
        if a.decision != digest(&(decision, note))? {
            return Err(Error::Denied);
        }
        a.decision = w3_bots::needs_decision(&actual)?;
        Ok(NeedsGrant(a))
    }
    pub(super) fn register_connector(&self, s: &Session, plan: &ConnectorAuthPlan) -> Result<()> {
        self.enroll(s, &plan.challenge_id, digest(plan)?, plan.expires_at_ms)
    }
    pub(super) fn enroll_speech(
        &self,
        s: &Session,
        challenge: &SpeechCredentialChallenge,
    ) -> Result<()> {
        let rid = id(challenge.credential_receipt_id.as_str())?;
        self.enroll(
            s,
            challenge.credential_receipt_id.as_str(),
            digest(challenge)?,
            challenge.expires_at_ms,
        )?;
        let mut map = self
            .receipts
            .speech_challenges
            .lock()
            .map_err(|_| Error::Denied)?;
        if map.len() >= 128 {
            return Err(Error::Denied);
        }
        map.insert(rid, challenge.clone());
        Ok(())
    }
    pub(super) fn take_speech_key(
        &self,
        s: &Session,
        receipt: &CredentialReceiptId,
    ) -> Result<(SpeechCredentialProvider, Uuid, String)> {
        let rid = id(receipt.as_str())?;
        let challenge = self
            .receipts
            .speech_challenges
            .lock()
            .map_err(|_| Error::Denied)?
            .remove(&rid)
            .ok_or(Error::Denied)?;
        let (key, fingerprint) = self.key_for(s, receipt.as_str(), digest(&challenge)?, true)?;
        Ok((challenge.provider, key, fingerprint))
    }
    pub(super) fn enroll(
        &self,
        s: &Session,
        receipt: &str,
        hash: Digest,
        expires: SafeU64,
    ) -> Result<()> {
        let scope = self.receipt_scope(s, None)?;
        let mut map = self
            .receipts
            .enrollments
            .lock()
            .map_err(|_| Error::Denied)?;
        valid(
            self.receipts
                .pending_erase
                .lock()
                .map_err(|_| Error::Denied)?
                .len()
                < 128,
        )?;
        let ttl = expires.get().saturating_sub(now()?.get());
        valid(map.len() < 128 && (1..=300000).contains(&ttl))?;
        let receipt = id(receipt)?;
        require(!map.contains_key(&receipt))?;
        map.insert(
            receipt,
            Enrollment {
                scope,
                until: Instant::now() + Duration::from_millis(ttl),
                digest: hash,
                key: None,
                fingerprint: String::new(),
            },
        );
        Ok(())
    }
    fn erase_key(&self, s: &Session, key: Uuid) -> Result<()> {
        let p = self
            .gate
            .issue(s, key, Op::Keychain, Duration::from_secs(10))?;
        self.vault
            .erase_revoked(&Host::new(&self.gate, s), key, key.try_into()?, p)
    }
    // A retired key is no longer routable. A Vault outage cannot undo a committed write.
    pub(super) fn retire_key(&self, s: &Session, key: Uuid) {
        if self
            .principal(s)
            .and_then(|host| self.erase_key(host, key))
            .is_err()
        {
            self.receipts
                .pending_erase
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push_back(key);
            cleanup_warning("retired reference queued for retry");
        }
    }
    pub(super) fn discard_uncommitted(&self, s: &Session, key: Uuid) {
        // Losing an actor reply is not proof that SQLite rolled back.
        let unused = self.store.db.call(move |db| {
            Ok(!db.query_row(
                "SELECT EXISTS(SELECT 1 FROM services WHERE key_ref=?)",
                [key.to_string()],
                |r| r.get::<_, bool>(0),
            )? && !w3_bots::uses_key(db, key)?
                && !crate::voice::speech_auth::uses_key(db, key)?)
        });
        if matches!(unused, Ok(true)) {
            self.retire_key(s, key);
        } else {
            cleanup_warning("commit state uncertain, reference retained");
        }
    }
    fn key_for(
        &self,
        s: &Session,
        receipt: &str,
        hash: Digest,
        take: bool,
    ) -> Result<(Uuid, String)> {
        let scope = self.receipt_scope(s, None)?;
        let receipt = id(receipt)?;
        let mut map = self
            .receipts
            .enrollments
            .lock()
            .map_err(|_| Error::Denied)?;
        let e = map.get(&receipt).ok_or(Error::Denied)?;
        if e.scope != scope || e.digest != hash || Instant::now() >= e.until {
            return Err(Error::Denied);
        }
        let pair = (e.key.ok_or(Error::Denied)?, e.fingerprint.clone());
        if take {
            map.remove(&receipt);
        }
        Ok(pair)
    }
    pub(super) fn service_key(
        &self,
        s: &Session,
        c: &CredentialEnrollmentChallenge,
        take: bool,
    ) -> Result<(Uuid, String)> {
        let receipt = c.credential_receipt_id.as_str();
        self.key_for(s, receipt, digest(c)?, take)
    }
    pub(super) fn take_connector(
        &self,
        s: &Session,
        plan: &ConnectorAuthPlan,
        receipt: &CredentialReceiptId,
    ) -> Result<Uuid> {
        if receipt.as_str() != plan.challenge_id {
            return Err(Error::Denied);
        }
        self.key_for(s, receipt.as_str(), digest(plan)?, true)
            .map(|v| v.0)
    }
}
fn update_decision(plan: &BackendUpdatePlan) -> Result<Digest> {
    digest(&(
        &plan.plan_id,
        &plan.backend_id,
        &plan.expected_pin,
        hex_core::sha256(plan.display_command.as_bytes()).to_hex(),
    ))
}
fn update_resource(plan: &BackendUpdatePlan) -> Result<Digest> {
    digest(&(
        &plan.plan_id,
        &plan.backend_id,
        &plan.expected_pin,
        &plan.display_command,
    ))
}
pub(super) struct NeedsGrant(Approval);
impl NeedsGrant {
    pub(super) fn new_command_id(&self) -> Option<CommandId> {
        self.0.candidate.clone()
    }
    pub(super) fn consume(self, resource: Digest, decision: Digest) -> Result<()> {
        if self.0.until <= Instant::now() || self.0.inner != resource || self.0.decision != decision
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl Kernel {
    pub(super) fn discard_approval(&self, receipt: &ApprovalReceiptId) {
        if let Ok(id) = id(receipt.as_str())
            && let Ok(mut map) = self.receipts.approvals.lock()
        {
            map.remove(&id);
        }
    }
    pub(super) fn drop_enrollment(&self, s: &Session, receipt: &str) -> Result<()> {
        let scope = self.receipt_scope(s, None)?;
        let id = id(receipt)?;
        let mut map = self
            .receipts
            .enrollments
            .lock()
            .map_err(|_| Error::Denied)?;
        if map.get(&id).is_some_and(|e| e.scope != scope) {
            return Err(Error::Denied);
        }
        let key = map.remove(&id).and_then(|e| e.key);
        drop(map);
        if let Some(key) = key {
            self.retire_key(s, key);
        }
        Ok(())
    }
    pub(super) fn retire_enrollment(&self, s: &Session, receipt: &str) {
        if self.drop_enrollment(s, receipt).is_err() {
            cleanup_warning("draft retained until expiration");
        }
    }
    pub(in crate::transport) fn expire_deposits(&self, all: bool) -> Result<()> {
        let mut keys = Vec::new();
        self.receipts
            .approvals
            .lock()
            .map_err(|_| Error::Denied)?
            .retain(|_, a| !all && a.until > Instant::now());
        let mut expired_receipts = Vec::new();
        self.receipts
            .enrollments
            .lock()
            .map_err(|_| Error::Denied)?
            .retain(|rid, e| {
                if !all && e.until > Instant::now() {
                    return true;
                }
                keys.extend(e.key);
                expired_receipts.push(*rid);
                false
            });
        if let Ok(mut speech) = self.receipts.speech_challenges.lock() {
            if all {
                speech.clear();
            } else {
                for rid in expired_receipts {
                    speech.remove(&rid);
                }
            }
        }
        if let Some(host) = self.resources.principal.get() {
            for key in keys {
                self.retire_key(host, key);
            }
            let pending = &self.receipts.pending_erase;
            let count = pending.lock().map_err(|_| Error::Denied)?.len();
            for _ in 0..if all { count } else { count.min(8) } {
                let Some(key) = pending.lock().map_err(|_| Error::Denied)?.pop_front() else {
                    break;
                };
                if self.erase_key(host, key).is_err() {
                    pending.lock().map_err(|_| Error::Denied)?.push_back(key);
                }
            }
            if all && !pending.lock().map_err(|_| Error::Denied)?.is_empty() {
                return Err(Error::Denied);
            }
        }
        Ok(())
    }
    pub(in crate::transport) fn deposit(
        &self,
        s: &Session,
        receipt: Uuid,
        hash: Digest,
        mut sealed: Zeroizing<Vec<u8>>,
    ) -> Result<Reply> {
        let scope = self.receipt_scope(s, None)?;
        let host = self.principal(s)?;
        let mut map = self
            .receipts
            .enrollments
            .lock()
            .map_err(|_| Error::Denied)?;
        let mut e = map.remove(&receipt).ok_or(Error::Denied)?;
        if let Some(key) = e.key {
            self.retire_key(host, key);
            return Err(Error::Denied);
        }
        if e.scope != scope || Instant::now() >= e.until || e.digest != hash {
            return Err(Error::Denied);
        }
        let bytes = self
            .gate
            .open_deposit(self.epoch.get(), receipt, hash, &mut sealed)?;
        let key = Uuid::now_v7();
        let permit = self
            .gate
            .issue(host, key, Op::Keychain, Duration::from_secs(10))?;
        let handle = self
            .vault
            .save_at(&Host::new(&self.gate, host), key, key, permit, bytes)?;
        if e.until <= Instant::now() {
            self.retire_key(host, key);
            return Err(Error::Denied);
        }
        let reference = handle.reference(host.subject(), key)?;
        let fingerprint_redacted = format!(
            "ref-{}",
            &hex_core::sha256(reference.as_bytes()).to_hex()[..12]
        );
        e.key = Some(key);
        e.fingerprint = fingerprint_redacted.clone();
        map.insert(receipt, e);
        Ok(Reply::CredentialDeposited {
            fingerprint_redacted,
        })
    }
}
