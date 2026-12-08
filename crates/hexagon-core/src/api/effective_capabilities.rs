//! Project-bound, read-only view of the owners used by normal role turns (I07).
use super::{ApiError, Workbench};
use crate::{
    db::Db, delegation, grants, mcp, provider::ModelProvider, provider_config, roles, skills,
    tools::Registry,
};
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, RwLock, Weak},
};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct RunningModel {
    pub slot: String,
    pub source: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub credential: String,
    pub captured_at: String,
}

pub(super) type PublishedModels = Arc<RwLock<HashMap<String, RunningModel>>>;

#[derive(Debug, Serialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ModelResolution {
    pub requested: String,
    pub saved: Option<provider_config::SlotBinding>,
    pub saved_source: Option<String>,
    pub saved_status: String,
    pub running: Option<RunningModel>,
    pub fallback: bool,
}

#[derive(Debug, Serialize, TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct AgentCapabilities {
    pub agent: String,
    pub role_source: Option<String>,
    pub instance_slot: Option<String>,
    pub missing_preferences: Vec<String>,
    pub unreadable_service_sources: Vec<String>,
    pub read_at: String,
    pub model: ModelResolution,
    pub decision: Option<ModelResolution>,
    pub decision_uses_chat: bool,
    pub tools: Vec<String>,
    pub route_dependent_tools: Vec<String>,
    pub saved_services: Vec<mcp::SavedService>,
    pub running_services: Vec<mcp::RunningService>,
    pub skills: Vec<skills::SkillFact>,
    pub grants: Vec<roles::GrantRow>,
    pub delegation: delegation::DelegationStatus,
    pub delegated: Vec<roles::GrantRow>,
}

#[derive(Clone)]
pub struct CapabilityReader {
    project: String,
    root: PathBuf,
    incarnation: Arc<()>,
    registry: Weak<Registry>,
    models: PublishedModels,
    services: Option<mcp::ServiceObserver>,
}

fn running_model(slot: &str, provider: &dyn ModelProvider, captured_at: &str) -> RunningModel {
    let identity = provider.route_identity();
    RunningModel {
        slot: slot.into(),
        source: "explicit".into(),
        provider: identity.as_ref().and_then(|i| i.provider_id.clone()),
        model: identity.map(|i| i.model),
        credential: "unknown".into(),
        captured_at: captured_at.into(),
    }
}

use crate::diag::now_iso as timestamp;

impl Workbench {
    pub fn capability_reader(&self) -> CapabilityReader {
        CapabilityReader {
            project: self.project_id.clone(),
            root: self.repo_root.clone(),
            incarnation: self.db.incarnation.clone(),
            registry: Arc::downgrade(&self.registry),
            models: self.inspection_models.clone(),
            services: self.mcp_host.as_ref().map(|h| h.observer()),
        }
    }

    pub(super) fn publish_explicit_model(&self, slot: &str, provider: &dyn ModelProvider) {
        self.inspection_models
            .write()
            .unwrap()
            .insert(slot.into(), running_model(slot, provider, &timestamp()));
    }

    pub(super) fn publish_model_facts(&self, doc: &provider_config::ProviderDoc) {
        let mut credential = HashMap::new();
        let mut models = HashMap::new();
        let now = timestamp();
        for (slot, provider) in &self.providers {
            let mut row = running_model(slot, provider.as_ref(), &now);
            if self.managed_provider_slots.contains(slot) {
                row.source = "global".into();
                if let Some(def) = doc
                    .providers
                    .iter()
                    .find(|d| Some(&d.id) == row.provider.as_ref())
                {
                    // The credential owner checks presence at registration. The
                    // published snapshot cannot read the keychain or retain a value.
                    row.credential = credential
                        .entry(&def.id)
                        .or_insert_with(|| {
                            provider_config::credential_state(def, self.creds.as_ref())
                        })
                        .to_string();
                }
            }
            models.insert(slot.clone(), row);
        }
        *self.inspection_models.write().unwrap() = models;
    }
}

fn resolve_model(
    slot: &str,
    exact: bool,
    saved: Option<&provider_config::ProviderDoc>,
    live: &HashMap<String, RunningModel>,
) -> ModelResolution {
    let binding = saved.and_then(|d| {
        if exact {
            provider_config::resolve_exact(&d.slots, slot)
        } else {
            provider_config::resolve_slot(&d.slots, slot)
        }
    });
    let saved_source = binding.map(|_| {
        if !exact && provider_config::fell_back_to_default(&saved.unwrap().slots, slot) {
            "default"
        } else {
            slot
        }
        .to_owned()
    });
    let running = if exact {
        provider_config::resolve_exact(live, slot)
    } else {
        provider_config::resolve_slot(live, slot)
    };
    let saved_status = match (saved, binding) {
        (None, _) => "unknown",
        (_, None) => "unbound",
        (Some(doc), Some(b)) => match doc.providers.iter().find(|p| p.id == b.provider_id) {
            None => "absent",
            Some(p) if !p.enabled => "disabled",
            _ => "configured",
        },
    };
    ModelResolution {
        requested: slot.into(),
        saved: binding.cloned(),
        saved_source,
        saved_status: saved_status.into(),
        running: running.cloned(),
        fallback: !exact && provider_config::fell_back_to_default(live, slot),
    }
}

pub struct CapabilityObservation {
    reader: CapabilityReader,
    agent: String,
    role: String,
    slot: Option<String>,
    decision: Option<String>,
    preferred: Vec<String>,
    role_source: Option<String>,
    grants: Vec<roles::GrantRow>,
    delegation: delegation::DelegationStatus,
}

impl CapabilityReader {
    /// I11 exports only the current process registry counts. Manifest and
    /// credential discovery belong to the interactive capability view.
    pub fn registry_counts(&self) -> Option<(usize, usize)> {
        let registry = self.registry.upgrade()?;
        let (registered, routed) = registry.inspection_names();
        Some((registered.len(), routed.len()))
    }

    pub fn read(&self, db: &Db, agent: &str) -> Result<AgentCapabilities, ApiError> {
        self.prepare(db, agent)?.observe()
    }

    /// Take only the database snapshot on the project control lane (I10).
    pub fn prepare(&self, db: &Db, agent: &str) -> Result<CapabilityObservation, ApiError> {
        // Both the reader and database belong to the same control-connection
        // generation. Removed agents and same-id agents in another project
        // cannot contribute a grant or role preference to this projection.
        if !Arc::ptr_eq(&self.incarnation, &db.incarnation) {
            return Err(ApiError::BadInput("capability project mismatch".into()));
        }
        let snapshot = db.conn().unchecked_transaction()?;
        let (role, slot, decision): (String, Option<String>, Option<String>) =
            db.conn().query_row(
                "SELECT role, model_slot, decision_slot FROM agents
             WHERE project_id=?1 AND id=?2 AND removed_at IS NULL",
                params![self.project, agent],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let (preferred, role_source) = match roles::role_def_source(db, &self.project, &role) {
            Ok((def, source)) => (def.skills, Some(source.into())),
            Err(roles::RoleError::UnknownRole(_)) => (vec![], None),
            Err(err) => return Err(err.into()),
        };
        let grants = {
            let mut stmt = db
                .conn()
                .prepare("SELECT kind,name FROM grants WHERE agent_id=?1 ORDER BY kind,name")?;
            let rows = stmt.query_map([agent], |r| {
                Ok(roles::GrantRow {
                    kind: r.get(0)?,
                    name: r.get(1)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let delegation = delegation::read_status(db, &self.project)?;
        snapshot.commit()?;
        Ok(CapabilityObservation {
            reader: self.clone(),
            agent: agent.to_owned(),
            role,
            slot,
            decision,
            preferred,
            role_source,
            grants,
            delegation,
        })
    }
}

impl CapabilityObservation {
    /// Disk discovery and registry observation do not hold a database or shell lock.
    pub fn observe(self) -> Result<AgentCapabilities, ApiError> {
        let Self {
            reader,
            agent,
            role,
            slot,
            decision,
            preferred,
            role_source,
            grants,
            delegation,
        } = self;
        let (saved_services, unreadable_service_sources) = mcp::saved_services(&reader.root);
        let skills = skills::SkillLoader::inspect(&reader.root, &preferred);
        let mut delegated = Vec::new();
        if delegation.active() {
            let service_names: std::collections::BTreeSet<_> = saved_services
                .iter()
                .filter(|s| s.winner && s.spawnable)
                .map(|s| &s.name)
                .collect();
            for name in service_names {
                delegated.push(roles::GrantRow {
                    kind: "mcp".into(),
                    name: name.clone(),
                });
            }
            for skill in &skills {
                if grants::installed(&reader.root, "skill", &skill.name) {
                    delegated.push(roles::GrantRow {
                        kind: "skill".into(),
                        name: skill.name.clone(),
                    });
                }
            }
        }
        let registry = reader
            .registry
            .upgrade()
            .ok_or_else(|| ApiError::BadInput("project closed".into()))?;
        let (tools, route_dependent_tools, running_services) = match &reader.services {
            Some(host) => host.tools_and_services(&registry),
            None => {
                let (tools, routed) = registry.inspection_names();
                (tools, routed, vec![])
            }
        };
        let saved = provider_config::load().ok();
        let models = reader.models.read().unwrap();
        let decision =
            decision.filter(|s| !s.trim().is_empty() && role == crate::pm_route::PM_ROLE);
        Ok(AgentCapabilities {
            agent,
            instance_slot: slot.clone(),
            role_source,
            unreadable_service_sources,
            missing_preferences: preferred
                .into_iter()
                .filter(|p| !skills.iter().any(|s| s.name == *p))
                .collect(),
            read_at: timestamp(),
            grants,
            delegated,
            delegation,
            model: resolve_model(
                slot.as_deref().unwrap_or("default"),
                false,
                saved.as_ref(),
                &models,
            ),
            decision_uses_chat: role == crate::pm_route::PM_ROLE && decision.is_none(),
            decision: decision.map(|s| resolve_model(&s, true, saved.as_ref(), &models)),
            tools,
            route_dependent_tools,
            saved_services,
            running_services,
            skills,
        })
    }
}
