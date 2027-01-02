//! Durable display evidence. Only a live, verified installation may bind a turn.
use super::{Agent, AgentRef, probe};
use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, UNIX_EPOCH},
};

pub fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS probe_generations(
           agent TEXT PRIMARY KEY, generation INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS probe_cache(
           agent TEXT NOT NULL, canonical_path TEXT NOT NULL, binary_sha256 TEXT NOT NULL,
           mtime_ns INTEGER NOT NULL, fingerprint TEXT NOT NULL, identity TEXT NOT NULL,
           generation INTEGER NOT NULL, expires_ms INTEGER NOT NULL, report TEXT NOT NULL,
           PRIMARY KEY(agent, canonical_path, binary_sha256, mtime_ns));
         CREATE TABLE IF NOT EXISTS native_turns(
           session TEXT NOT NULL, subject TEXT NOT NULL, backend TEXT NOT NULL,
           scope TEXT NOT NULL, native_id TEXT, watermark INTEGER NOT NULL,
           request TEXT NOT NULL UNIQUE, pending INTEGER NOT NULL,
           PRIMARY KEY(session, subject, backend));",
    )?;
    Ok(())
}

fn clock() -> Result<i64> {
    UNIX_EPOCH
        .elapsed()
        .map_err(|_| Error::Stale)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Stale)
}

#[derive(Clone, Eq, PartialEq, Hash)]
pub struct Key {
    agent: Agent,
    path: PathBuf,
    binary: String,
    mtime: i64,
    fingerprint: String,
    identity: String,
}

impl Key {
    pub fn verified(agent: &AgentRef) -> Result<Self> {
        agent.recheck()?;
        let meta = agent.path().symlink_metadata()?;
        let mtime = meta
            .mtime()
            .checked_mul(1_000_000_000)
            .and_then(|s| s.checked_add(meta.mtime_nsec()))
            .ok_or(Error::Invalid)?;
        if !agent.current_identity() {
            return Err(Error::Stale);
        }
        Ok(Self {
            agent: agent.agent(),
            path: agent.path().to_owned(),
            binary: agent.binary_sha256().to_hex(),
            mtime,
            fingerprint: agent.fingerprint(),
            identity: agent.identity_stamp(),
        })
    }

    pub fn load(&self, db: &Connection) -> Result<Option<probe::ProbeReport>> {
        self.load_snapshot(db, false)
    }
    pub(crate) fn load_snapshot(
        &self,
        db: &Connection,
        direct: bool,
    ) -> Result<Option<probe::ProbeReport>> {
        let now = clock()?;
        let row = db.query_row(
            "SELECT report,expires_ms FROM probe_cache JOIN probe_generations USING(agent,generation)
             WHERE agent=? AND canonical_path=? AND binary_sha256=? AND mtime_ns=?
             AND fingerprint=? AND identity=? AND (expires_ms>? OR ?) AND length(CAST(report AS BLOB))<=65536",
            params![self.agent.binary(), self.path.to_str(), self.binary, self.mtime,
                    self.fingerprint, self.identity, now,direct],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        ).optional()?;
        let Some((body, expires)) = row else {
            return Ok(None);
        };
        let Some(age) = probe::CACHE_TTL.checked_sub(Duration::from_millis(
            expires.saturating_sub(now).max(0) as u64,
        )) else {
            return Ok(None);
        };
        // A durable match is for display only. Authentication is re-established at launch.
        let observed = if direct {
            Instant::now()
        } else {
            Instant::now().checked_sub(age).ok_or(Error::Stale)?
        };
        Ok(super::model_probe::decode(&body, observed))
    }

    pub fn publish(
        &self,
        db: &Connection,
        generation: i64,
        report: &probe::ProbeReport,
    ) -> Result<bool> {
        let Some(left) = probe::CACHE_TTL.checked_sub(report.observed.elapsed()) else {
            return Ok(false);
        };
        let expires = clock()? + left.as_millis() as i64;
        let body = serde_json::to_string(&(
            &report.version,
            &report.auth,
            &report.protocol,
            &report.available_models,
            &report.model_catalog,
        ))
        .map_err(|_| Error::Invalid)?;
        if body.len() > 65536 {
            return Ok(false);
        }
        let changed = db.execute(
            "INSERT INTO probe_cache SELECT ?,?,?,?,?,?,?,?,?
             WHERE EXISTS (SELECT 1 FROM probe_generations WHERE agent=? AND generation=?)
             ON CONFLICT DO UPDATE SET fingerprint=excluded.fingerprint, identity=excluded.identity,
             generation=excluded.generation, expires_ms=excluded.expires_ms, report=excluded.report
             WHERE probe_cache.generation < excluded.generation",
            params![
                self.agent.binary(),
                self.path.to_str(),
                self.binary,
                self.mtime,
                self.fingerprint,
                self.identity,
                generation,
                expires,
                body,
                self.agent.binary(),
                generation
            ],
        )?;
        if changed == 1 {
            db.execute(
                "DELETE FROM probe_cache WHERE agent=? AND generation<?",
                params![self.agent.binary(), generation],
            )?;
        }
        Ok(changed == 1)
    }
}

pub fn reserve(db: &Connection, agent: Agent) -> Result<i64> {
    Ok(db.query_row(
        "INSERT INTO probe_generations VALUES(?,1) ON CONFLICT(agent)
         DO UPDATE SET generation=generation+1 RETURNING generation",
        [agent.binary()],
        |r| r.get(0),
    )?)
}

/// Only the launcher sees this challenge. The command protocol cannot mint leases.
#[derive(Clone, PartialEq, Eq)]
pub struct InferenceTarget {
    pub agent: Agent,
    pub backend: String,
    pub model: String,
    pub session: String,
    pub subject: String,
    pub request: String,
    pub protocol: hex_agent::live::NativeProtocol,
    pub mode: hex_core::SessionPermissionMode,
    pub binary: hex_core::ContentDigest,
    pub installation: String,
    pub root: (u64, u64),
}

#[derive(Clone)]
pub struct InferenceLease {
    #[cfg(debug_assertions)]
    pub quiesce_barrier: Option<std::sync::mpsc::Sender<bool>>,
    pub(super) budget: Option<std::sync::Arc<std::sync::Mutex<super::direct_launch::ActiveBudget>>>,
    pub(super) host_home: Option<super::direct_launch::DirectHome>,
    pub(super) target: std::sync::Arc<InferenceTarget>,
    pub(super) expires: Instant,
    pub(super) revoked: hex_agent::live::TurnCancel,
}

pub(crate) type InferenceSource =
    std::sync::Arc<dyn Fn(&InferenceTarget) -> Option<InferenceLease> + Send + Sync>;

/// A generation is retired on replacement, even if the next binary has the same path.
pub struct Live {
    pub(crate) execution: Option<super::direct_launch::Execution>,
    pub(crate) installation: AgentRef,
    pub(crate) report: probe::ProbeReport,
    pub(crate) inference: Option<InferenceSource>,
    pub(super) direct_revoked: hex_agent::live::TurnCancel,
    epoch: u64,
    retired: AtomicBool,
    pub(crate) refresh_requested: AtomicBool,
    observed: std::sync::Mutex<Instant>,
    negotiated: std::sync::Mutex<(u128, Handshake)>,
}

#[derive(Clone, Default)]
pub(crate) struct Handshake {
    pub channel: Option<InferenceLease>,
    pub tools: bool,
    pub resume: bool,
    pub mcp: bool,
    pub steer: bool,
    pub acp: bool,
}

impl Live {
    pub(crate) fn new(installation: AgentRef, report: probe::ProbeReport, epoch: u64) -> Self {
        Self {
            observed: std::sync::Mutex::new(report.observed),
            installation,
            report,
            epoch,
            retired: AtomicBool::new(false),
            refresh_requested: AtomicBool::new(false),
            direct_revoked: Default::default(),
            negotiated: Default::default(),
            inference: None,
            execution: None,
        }
    }

    pub(crate) fn request_refresh(&self) {
        if !self.refresh_requested.swap(true, Ordering::AcqRel) {
            probe::notify_workers();
        }
    }
    pub(crate) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }
    pub(crate) fn revoke_direct(&self) {
        self.direct_revoked.cancel();
        self.retire();
    }
    pub(crate) fn current(&self) -> bool {
        !self.retired.load(Ordering::Acquire)
            && self.epoch == probe::cache_epoch()
            && self
                .observed
                .lock()
                .is_ok_and(|t| t.elapsed() < probe::CACHE_TTL)
    }
    pub(crate) fn direct_live(&self) -> bool {
        self.direct()
            && !self.retired.load(Ordering::Acquire)
            && self.epoch == probe::cache_epoch()
            && !self.direct_revoked.is_cancelled()
    }
    pub(crate) fn observed(&self) -> Result<Instant> {
        self.observed.lock().map(|v| *v).map_err(|_| Error::Stopped)
    }
    pub(crate) fn renew(&self, next: &Self) -> Result<bool> {
        if (!self.current() && !self.direct_live())
            || self.installation.pin() != next.installation.pin()
            || self.installation.path() != next.installation.path()
            || !self.installation.current_identity()
            || self.report.legacy_codex != next.report.legacy_codex
            || self.report.auth != next.report.auth
            || self.report.version != next.report.version
            || self.report.protocol != next.report.protocol
            || self.report.model_catalog != next.report.model_catalog
            || self.report.available_models != next.report.available_models
        {
            return Ok(false);
        }
        let mut old = self.observed.lock().map_err(|_| Error::Stopped)?;
        if *old > next.report.observed {
            return Err(Error::Stale);
        }
        *old = next.report.observed;
        Ok(true)
    }
    pub(crate) fn authorize(
        &self,
        target: &InferenceTarget,
        generation: u128,
    ) -> Result<Option<InferenceLease>> {
        self.record(generation, Handshake::default())?;
        let lease = self.inference.as_ref().and_then(|issue| issue(target));
        let Some(mut lease) = lease.filter(|v| v.target.as_ref() == target && v.current()) else {
            return Ok(None);
        };
        let execution = self.execution.as_ref().ok_or(Error::Denied)?;
        if !self.current()
            || self.report.auth != super::Auth::Authenticated
            || self.installation.binary_sha256() != target.binary
            || self.installation.agent() != target.agent
            || self.installation.identity_stamp() != target.installation
        {
            return Err(Error::Denied);
        }
        lease.host_home = Some(super::direct_launch::DirectHome(execution.home.clone()));
        Ok(Some(lease))
    }
    pub(crate) fn handshake(&self) -> Result<Handshake> {
        if !self.current() && !self.direct_live() {
            return Err(Error::Stale);
        }
        let state = self.negotiated.lock().map_err(|_| Error::Stopped)?;
        if !state
            .1
            .channel
            .as_ref()
            .is_some_and(InferenceLease::current)
        {
            return Err(Error::Stale);
        }
        Ok(state.1.clone())
    }
    pub(crate) fn record(&self, generation: u128, proof: Handshake) -> Result<()> {
        if !self.current() && !self.direct_live() {
            return Err(Error::Stale);
        }
        let mut state = self.negotiated.lock().map_err(|_| Error::Stopped)?;
        if state.0 <= generation {
            *state = (generation, proof);
        }
        Ok(())
    }
}

/// A pending row survives crashes. Only the turn that registered it can clear
/// it, and only after A3 has closed stdin and confirmed the group is gone.
#[derive(Clone)]
pub(crate) struct Checkpoint {
    pub session: String,
    pub subject: String,
    pub backend: String,
    pub scope: String,
    pub request: String,
    pub through: i64,
}

pub(crate) fn has_blocking_pending_native_turn(
    db: &Connection,
    session: &str,
    subject: &str,
) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_turns n LEFT JOIN live_grants g ON g.request=n.request
         WHERE n.session=?1 AND n.pending=1 AND (n.subject=?2 OR g.request IS NULL OR g.phase!='dispatched'))",
        params![session, subject],
        |r| r.get(0),
    )?)
}

impl Checkpoint {
    pub fn resume(&self, db: &Connection) -> Result<Option<String>> {
        if has_blocking_pending_native_turn(db, &self.session, &self.subject)? {
            return Err(Error::OutcomeUnknown);
        }
        Ok(db
            .query_row(
                "SELECT n.native_id FROM native_turns n JOIN live_grants g ON n.request=g.request
             JOIN backend_bindings b ON b.session_id=? AND b.bot_id=? AND b.backend_id=?
             WHERE n.session=? AND n.subject=? AND n.backend=? AND n.scope=? AND n.pending=0
               AND g.phase='completed' AND n.native_id IS NOT NULL
               AND hex(b.native_session_id)=upper(replace(g.attempt,'-',''))
               AND b.synced_through_seq BETWEEN n.watermark AND n.watermark+1
               AND b.synced_through_seq+1=?",
                params![
                    uuid::Uuid::parse_str(&self.session).map_err(|_| Error::Invalid)?,
                    uuid::Uuid::parse_str(&self.subject).map_err(|_| Error::Invalid)?,
                    uuid::Uuid::parse_str(&self.backend).map_err(|_| Error::Invalid)?,
                    self.session,
                    self.subject,
                    self.backend,
                    self.scope,
                    self.through
                ],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn register(&self, db: &Connection, resume: Option<&str>) -> Result<()> {
        if self.resume(db)?.as_deref() != resume {
            return Err(Error::Stale);
        }
        if db.execute(
            "INSERT INTO native_turns VALUES(?,?,?,?,?,?,?,1)
             ON CONFLICT(session,subject,backend) DO UPDATE SET scope=excluded.scope,
             native_id=excluded.native_id, watermark=excluded.watermark,
             request=excluded.request,pending=1 WHERE native_turns.pending=0",
            params![
                self.session,
                self.subject,
                self.backend,
                self.scope,
                resume,
                self.through,
                self.request
            ],
        )? != 1
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    pub fn check(&self, db: &Connection) -> Result<()> {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM native_turns n JOIN live_grants g ON g.request=n.request
             WHERE n.request=? AND n.session=? AND n.subject=? AND n.backend=? AND n.scope=?
               AND n.pending=1 AND g.phase='dispatched')",
            params![
                self.request,
                self.session,
                self.subject,
                self.backend,
                self.scope
            ],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Stale);
        }
        Ok(())
    }

    pub fn settle(&self, db: &Connection, id: Option<&str>) -> Result<()> {
        if db.execute(
            "UPDATE native_turns SET pending=0,native_id=? WHERE request=? AND pending=1",
            params![id, self.request],
        )? != 1
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
