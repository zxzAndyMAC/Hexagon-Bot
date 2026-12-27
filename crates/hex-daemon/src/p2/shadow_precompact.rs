use crate::{Error, Result, store::runtime::speculative};
use hex_agent::live::TurnCancel;
use hex_core::{
    PreCompactClockInput, SecretRedactor, ShadowAnchor, ShadowClockDecision, ShadowResume,
    evaluate_shadow_precompact_clock, resume_shadow_draft, sha256,
};
use hex_protocol::{EpochCapsuleDigest, SessionSummary};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::thread::{Builder, JoinHandle};
use uuid::Uuid;

#[derive(Clone)]
pub struct ShadowSession {
    pub session_id: String,
    pub bot_id: String,
}
pub struct ShadowJob {
    cancel: TurnCancel,
    pub worker: JoinHandle<Result<bool>>,
}
impl ShadowJob {
    pub fn preempt(&self) {
        self.cancel.cancel();
        self.cancel.revoke_output();
    }
}

impl ShadowSession {
    pub fn anchor(&self, db: &Connection) -> Result<ShadowAnchor> {
        self.checked_anchor(db, false)
    }
    pub(crate) fn checked_anchor(&self, db: &Connection, active: bool) -> Result<ShadowAnchor> {
        let raw: String = db.query_row(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?",
            [&self.session_id],
            |r| r.get(0),
        )?;
        let s: SessionSummary = serde_json::from_str(&raw).map_err(|_| Error::Invalid)?;
        if s.session_id.as_str() != self.session_id
            || (!active && (s.is_running || s.has_needs_you))
            || s.archived
        {
            return Err(Error::Stale);
        }
        if let hex_protocol::SessionTarget::DirectBot { bot_id } = &s.target
            && bot_id.as_str() != self.bot_id
        {
            return Err(Error::Denied);
        }
        let fp = speculative::current_plan_fingerprint(db, &s.session_id)?;
        Ok(ShadowAnchor {
            source_through_seq: s.last_seq.get(),
            workspace_generation: speculative::workspace_generation(db, &s)? as u64,
            approved_plan_fp: sha256(fp.as_bytes()),
        })
    }

    /// Called on the speculative lane with a dedicated connection. The turn path never joins it.
    pub fn schedule(
        &self,
        mut db: Connection,
        input: PreCompactClockInput,
        now: u64,
        redactor: SecretRedactor,
        generate: impl FnOnce(&TurnCancel) -> Result<EpochCapsuleDigest> + Send + 'static,
    ) -> Result<Option<ShadowJob>> {
        if evaluate_shadow_precompact_clock(&input) != ShadowClockDecision::Allow {
            return Ok(None);
        }
        let me = self.clone();
        let cancel = TurnCancel::default();
        let token = cancel.clone();
        let worker = Builder::new()
            .name("shadow-precompact".into())
            .spawn(move || {
                let a = input.expected;
                if token.is_cancelled() || me.anchor(&db)? != a {
                    return Ok(false);
                }
                let expires = now
                    .checked_add(input.profile.effective_ttl_ms() - input.idle_ms)
                    .ok_or(Error::Invalid)?;
                let profile = format!("{:?}", input.profile);
                let seq = super::sql_int(a.source_through_seq)?;
                let generation = super::sql_int(a.workspace_generation)?;
                let fp = a.approved_plan_fp.to_hex();
                let expires = super::sql_int(expires)?;
                if db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM shadow_compaction_drafts
                 WHERE session_id=? AND bot_id=? AND source_through_seq=?
                 AND workspace_generation=? AND plan_fingerprint=?
                 AND provider_profile=? AND cache_expires_at_ms=?)",
                    params![
                        me.session_id,
                        me.bot_id,
                        seq,
                        generation,
                        fp,
                        profile,
                        expires
                    ],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Ok(false);
                }
                let digest = generate(&token)?;
                if token.is_cancelled() {
                    return Ok(false);
                }
                let raw = serde_json::to_string(&digest).map_err(|_| Error::Invalid)?;
                if raw.len() > 64 * 1024
                    || digest.goal.trim().is_empty()
                    || redactor.inspect(&raw).is_err()
                {
                    return Err(Error::Denied);
                }
                let hash = sha256(raw.as_bytes()).to_hex();
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if me.anchor(&tx)? != a {
                    return Ok(false);
                }
                token
                    .publish_if_current(|| {
                        if token.is_cancelled() {
                            return Ok(false);
                        }
                        tx.execute(
                    "INSERT OR REPLACE INTO shadow_compaction_drafts VALUES(?,?,?,?,?,?,?,?,?,?)",
                    params![me.session_id,me.bot_id,seq,generation,fp,profile,
                        expires,raw,hash,super::sql_int(now)?],
                )?;
                        tx.commit()?;
                        Ok(true)
                    })
                    .unwrap_or(Ok(false))
            })?;
        Ok(Some(ShadowJob { cancel, worker }))
    }

    pub fn resume(&self, db: &mut Connection, now: u64) -> Result<Option<ShadowResume>> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = [&self.session_id, &self.bot_id];
        let row = tx
            .query_row(
                "SELECT source_through_seq,workspace_generation,plan_fingerprint,
             cache_expires_at_ms,digest_json,capsule_sha256
             FROM shadow_compaction_drafts WHERE session_id=? AND bot_id=?",
                key,
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((seq, generation, fp, expires, raw, hash)) = row else {
            return Ok(None);
        };
        let unsigned = |v| u64::try_from(v).map_err(|_| Error::Invalid);
        let seq = unsigned(seq)?;
        let generation = unsigned(generation)?;
        let expires = unsigned(expires)?;
        let draft = ShadowAnchor {
            source_through_seq: seq,
            workspace_generation: generation,
            approved_plan_fp: fp.parse().map_err(|_| Error::Invalid)?,
        };
        let decision = if now < expires {
            ShadowResume::KeepHotPrefix
        } else {
            resume_shadow_draft(now, expires, draft, self.anchor(&tx)?)
        };
        if decision == ShadowResume::Promote {
            let epoch = self.insert_capsule(&tx, seq, raw, hash, now)?;
            tx.execute(
                "INSERT INTO wire_records(kind,id,body)
                SELECT 'EpochAccount',e.session_id||'/'||e.bot_id||'/'||e.epoch_no,w.body
                FROM bot_context_epochs e JOIN wire_records w
                  ON w.id=e.session_id||'/'||e.bot_id||'/'||(e.epoch_no-1)
                WHERE e.context_epoch_id=? AND w.kind='EpochAccount'",
                [epoch],
            )?;
        }
        tx.execute(
            "DELETE FROM shadow_compaction_drafts WHERE session_id=? AND bot_id=?",
            key,
        )?;
        tx.commit()?;
        Ok(Some(decision))
    }

    pub(super) fn promote(
        &self,
        tx: &rusqlite::Transaction<'_>,
        a: ShadowAnchor,
        now: u64,
    ) -> Result<String> {
        let (raw,hash)=tx.query_row("SELECT digest_json,capsule_sha256 FROM shadow_compaction_drafts WHERE session_id=? AND bot_id=? AND source_through_seq=? AND workspace_generation=? AND plan_fingerprint=?",params![self.session_id,self.bot_id,super::sql_int(a.source_through_seq)?,super::sql_int(a.workspace_generation)?,a.approved_plan_fp.to_hex()],|r|Ok((r.get(0)?,r.get(1)?)))?;
        self.insert_capsule(tx, a.source_through_seq, raw, hash, now)
    }
    fn insert_capsule(
        &self,
        tx: &rusqlite::Transaction<'_>,
        seq: u64,
        raw: String,
        hash: String,
        now: u64,
    ) -> Result<String> {
        if sha256(raw.as_bytes()).to_hex() != hash {
            return Err(Error::Invalid);
        }
        let cap = Uuid::now_v7().to_string();
        let epoch = self.rotate(tx, seq, Some(&cap), now)?;
        tx.execute(
            "INSERT INTO epoch_capsules(capsule_id,session_id,bot_id,context_epoch_id,
                 source_through_seq,generation_source,digest_json,capsule_sha256,updated_at_ms)
                 VALUES(?,?,?,?,?,'shadow_precompact',?,?,?)",
            params![
                cap,
                self.session_id,
                self.bot_id,
                &epoch,
                super::sql_int(seq)?,
                raw,
                hash,
                super::sql_int(now)?
            ],
        )?;
        Ok(epoch)
    }
    pub(super) fn rotate(
        &self,
        db: &rusqlite::Transaction<'_>,
        seq: u64,
        cap: Option<&str>,
        now: u64,
    ) -> Result<String> {
        let key = [&self.session_id, &self.bot_id];
        let parent = db
            .query_row(
                "SELECT context_epoch_id,boundary_seq,capsule_id FROM bot_context_epochs
             WHERE session_id=? AND bot_id=? AND status='active'",
                key,
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        // A confirmed account switch alone must not discard the conversation.
        let boundary = if cap.is_some() {
            super::sql_int(seq)?
        } else {
            parent.as_ref().map_or(0, |p| p.1)
        };
        let previous = parent.as_ref().map(|p| &p.0);
        let capsule = cap.or_else(|| parent.as_ref()?.2.as_deref());
        let id = Uuid::now_v7().to_string();
        let now = super::sql_int(now)?;
        db.execute(
            "UPDATE bot_context_epochs SET status='sealed' WHERE context_epoch_id=?",
            [previous],
        )?;
        db.execute(
            "UPDATE epoch_native_bindings SET status='archived',archived_at_ms=?
             WHERE context_epoch_id=? AND status='active'",
            params![now, previous],
        )?;
        db.execute(
            "INSERT INTO bot_context_epochs(context_epoch_id,session_id,bot_id,epoch_no,
             parent_epoch_id,boundary_seq,inherit_mode,capsule_id,status,created_at_ms)
             SELECT ?1,?2,?3,coalesce(max(epoch_no),1)+1,?4,?5,'handoff_capsule',?6,'active',?7
             FROM bot_context_epochs WHERE session_id=?2 AND bot_id=?3",
            params![
                id,
                self.session_id,
                self.bot_id,
                previous,
                boundary,
                capsule,
                now
            ],
        )?;
        Ok(id)
    }
}
