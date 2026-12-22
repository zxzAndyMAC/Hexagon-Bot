//! Host approvals only. The single SQLite writer publishes at most one binding per engine.
use super::{Agent, probe_cache::InferenceTarget, relay_issuer::ServiceGrant};
use crate::{Error, Result};
use hex_agent::{
    Api,
    live::{NativeProtocol, TurnCancel},
};
use hex_protocol::{ServiceKeyState, ServiceTestState, ServiceView};
use rusqlite::{Connection, params};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(crate) fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_relay_bindings(
            agent TEXT PRIMARY KEY, service_id TEXT NOT NULL, expected_endpoint TEXT NOT NULL,
            expected_model TEXT NOT NULL, revoked INTEGER NOT NULL DEFAULT 0,
            updated_at_ms INTEGER NOT NULL);",
    )?;
    db.prepare(
        "SELECT agent,service_id,expected_endpoint,expected_model,revoked,updated_at_ms
         FROM native_relay_bindings",
    )?;
    Ok(())
}

fn protocol(agent: Agent) -> Option<NativeProtocol> {
    match agent {
        Agent::Codex => Some(NativeProtocol::CodexAppServer),
        Agent::Claude => Some(NativeProtocol::ClaudeStream),
        Agent::Gemini => Some(NativeProtocol::GeminiAcp),
        _ => None,
    }
}

pub(crate) fn set_binding(
    db: &Connection,
    agent: Agent,
    approval: Option<(&ServiceView, &str)>,
    at: u64,
) -> Result<()> {
    let at = i64::try_from(at).map_err(|_| Error::Invalid)?;
    protocol(agent).ok_or(Error::Denied)?;
    if let Some((view, model)) = approval {
        let guard = hex_core::SecretRedactor::new();
        guard
            .inspect(&view.endpoint_display)
            .map_err(|_| Error::Denied)?;
        guard.inspect(model).map_err(|_| Error::Denied)?;
        db.execute(
            "INSERT INTO native_relay_bindings
             (agent,service_id,expected_endpoint,expected_model,revoked,updated_at_ms)
             VALUES(?,?,?,?,0,?) ON CONFLICT(agent) DO UPDATE SET
             service_id=excluded.service_id,expected_endpoint=excluded.expected_endpoint,
             expected_model=excluded.expected_model,revoked=0,updated_at_ms=excluded.updated_at_ms",
            params![
                agent.binary(),
                view.id.as_str(),
                view.endpoint_display,
                model,
                at
            ],
        )?;
    } else {
        db.execute(
            "UPDATE native_relay_bindings SET revoked=1,updated_at_ms=? WHERE agent=?",
            params![at, agent.binary()],
        )?;
    }
    Ok(())
}

pub(crate) fn revoke_service(
    db: &Connection,
    id: &str,
    keep_model: Option<&str>,
    at: u64,
) -> Result<()> {
    let at = i64::try_from(at).map_err(|_| Error::Invalid)?;
    db.execute(
        "UPDATE native_relay_bindings SET revoked=1,updated_at_ms=?1
         WHERE service_id=?2 AND revoked=0 AND (?3 IS NULL OR expected_model<>?3)",
        params![at, id, keep_model],
    )?;
    Ok(())
}

#[derive(PartialEq, Eq)]
pub(crate) struct Service {
    id: String,
    rev: u64,
    pub backend: String,
    pub endpoint: String,
    pub model: String,
    pub api: Api,
    checked: u64,
    until: u64,
}

pub(crate) struct ExplicitRelayBinding {
    service: Service,
    revoked: TurnCancel,
}

pub(crate) type Snapshot = HashMap<Agent, ExplicitRelayBinding>;

pub(crate) fn load(
    db: &Connection,
    project: impl Fn(&Connection, String) -> Result<(ServiceView, Api)>,
) -> Result<Snapshot> {
    let mut stmt = db.prepare(
        "SELECT b.agent,b.service_id,b.expected_endpoint,b.expected_model,r.backend,s.body,s.key_ref
         FROM native_relay_bindings b JOIN services s ON s.id=b.service_id
         JOIN route_bindings r ON r.service=s.id AND r.model=b.expected_model
         JOIN service_models m USING(service,model)
         WHERE b.revoked=0 AND b.updated_at_ms>0 AND b.agent IN ('codex','claude','gemini')
           AND json_extract(m.body,'$.id')=r.model AND s.key_ref IS NOT NULL",
    )?;
    let mut rows = stmt.query([])?;
    let mut snapshot = Snapshot::new();
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let Some(agent) = [Agent::Codex, Agent::Claude, Agent::Gemini]
            .into_iter()
            .find(|a| a.binary() == name)
        else {
            continue;
        };
        let id: String = row.get(1)?;
        let endpoint: String = row.get(2)?;
        let model: String = row.get(3)?;
        let backend: String = row.get(4)?;
        let (view, api) = project(db, row.get(5)?)?;
        let key: String = row.get(6)?;
        let ServiceTestState::Verified {
            model_id,
            checked_at_ms,
            verified_until_ms,
            ..
        } = view.test_state
        else {
            continue;
        };
        if !view.enabled
            || view.id.as_str() != id
            || view.rev.get() == 0
            || !matches!(view.key_state, ServiceKeyState::Stored { .. })
            || [&id, &backend, &key]
                .iter()
                .any(|s| !Uuid::try_parse(s).is_ok_and(|u| u.get_version_num() == 7))
            || view.endpoint_display != endpoint
            || !endpoint.starts_with("https://")
            || hex_core::SecretRedactor::new().inspect(&endpoint).is_err()
            || model_id != model
            || !protocol(agent).is_some_and(|p| p.supports_relay(api, &endpoint, &model))
        {
            continue;
        }
        snapshot.insert(
            agent,
            ExplicitRelayBinding {
                service: Service {
                    id,
                    rev: view.rev.get(),
                    backend,
                    model,
                    endpoint,
                    api,
                    checked: checked_at_ms.get(),
                    until: verified_until_ms.get(),
                },
                revoked: TurnCancel::default(),
            },
        );
    }
    Ok(snapshot)
}

#[derive(Clone)]
pub(crate) struct RelayAuthority {
    snapshot: Arc<RwLock<Snapshot>>,
    current: Arc<dyn Fn(&Service) -> bool + Send + Sync>,
}

impl RelayAuthority {
    pub(crate) fn new(
        snapshot: Snapshot,
        current: impl Fn(&Service) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            snapshot: Arc::new(RwLock::new(snapshot)),
            current: Arc::new(current),
        }
    }

    pub(crate) fn ready(&self, agent: Agent) -> bool {
        let Ok(snapshot) = self.snapshot.read() else {
            return false;
        };
        snapshot.get(&agent).is_some_and(|b| {
            !b.revoked.is_cancelled()
                && crate::upgrade::now()
                    .is_ok_and(|ms| ms >= b.service.checked && ms < b.service.until)
                && (self.current)(&b.service)
        })
    }
    pub(crate) fn available(&self, snapshot: &Snapshot, agent: Agent) -> bool {
        snapshot
            .get(&agent)
            .is_some_and(|b| (self.current)(&b.service))
    }

    // Always run on the writer. Failed commits leave the live tokens untouched.
    pub(crate) fn publish(
        &self,
        mut next: Snapshot,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut active = self.snapshot.write().map_err(|_| Error::Stopped)?;
        commit()?;
        for (agent, old) in active.drain() {
            if let Some(binding) = next.get_mut(&agent)
                && binding.service == old.service
            {
                binding.revoked = old.revoked;
            } else {
                old.revoked.cancel();
            }
        }
        *active = next;
        Ok(())
    }

    pub(crate) fn authorize(&self, target: &InferenceTarget) -> Option<ServiceGrant> {
        // Never wait behind a committing service edit on the native launch path.
        let snapshot = self.snapshot.try_read().ok()?;
        let binding = snapshot.get(&target.agent)?;
        let service = &binding.service;
        let now = Instant::now();
        let ms = crate::upgrade::now().ok()?;
        if binding.revoked.is_cancelled()
            || target.backend == service.id
            || !target.accepts_relay(&service.backend, &service.model)
            || ms < service.checked
            || ms >= service.until
            || !(self.current)(service)
        {
            return None;
        }
        Some(ServiceGrant {
            target: target.clone(),
            service_backend: service.backend.clone(),
            endpoint: service.endpoint.clone(),
            model: service.model.clone(),
            expires: now + Duration::from_millis((service.until - ms).min(60_000)),
            revoked: binding.revoked.clone(),
            #[cfg(test)]
            fixture: None,
        })
    }
}
