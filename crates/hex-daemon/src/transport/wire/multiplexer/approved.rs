//! Persisted declarations are data only. Recheck the approved tuple before pairing
//! a declaration with a native launcher, including when removing it.
use super::super::*;
use hex_core::harness_primitives::DEFAULT_MCP_IDLE_TIMEOUT_MS;
use serde::{Deserialize, Serialize};

// The type name is also the existing wire_records key.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(in crate::transport::wire) struct Registration {
    id: McpServerId,
    pub(super) generation: Option<String>,
    pub(in crate::transport::wire) transport: McpServerTransportSpec,
    pub(in crate::transport::wire) summary: McpServerSummary,
}
record!(Registration, McpServerId, id);

fn generation(db: &Connection, scope: &Option<WorkspaceScopeId>) -> Result<Option<String>> {
    scope
        .as_ref()
        .map(|id| workspace::generation(db, id))
        .transpose()
}

pub(in crate::transport::wire) fn insert(
    db: &Connection,
    transport: McpServerTransportSpec,
    server: McpServerSummary,
) -> Result<A> {
    let generation = generation(db, &server.workspace_scope_id)?;
    let mut current: Vec<_> = registered(db, &server.workspace_scope_id)?
        .into_iter()
        .map(|row| row.summary)
        .collect();
    current.push(server.clone());
    if current.len() > 32 || json(&current)?.len() > MAX_FRAME - 1024 {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    Registration {
        id: server.server_id.clone(),
        generation,
        transport,
        summary: server.clone(),
    }
    .save(db)?;
    Ok(A::McpServerAdded { server })
}

pub(in crate::transport::wire) fn registered(
    db: &Connection,
    scope: &Option<WorkspaceScopeId>,
) -> Result<Vec<Registration>> {
    let generation = generation(db, scope)?;
    let mut stmt = db.prepare("SELECT id,body FROM wire_records WHERE kind=? ORDER BY rowid")?;
    let mut rows = stmt.query([Registration::NAME])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let item: Registration = decode(row.get(1)?)?;
        if &item.summary.workspace_scope_id == scope && item.generation == generation {
            item.check_id(&McpServerId::new(row.get::<_, String>(0)?))?;
            items.push(item);
        }
    }
    Ok(items)
}

impl Registration {
    fn check_id(&self, id: &McpServerId) -> Result<()> {
        if self.id != *id
            || self.summary.server_id != *id
            || !uuid::Uuid::try_parse(id.as_str())
                .is_ok_and(|v| v.get_version_num() == 7 && v.to_string() == id.as_str())
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub(super) fn current(db: &Connection, id: &McpServerId) -> Result<Self> {
        let item = Self::find(db, id)?.ok_or(Error::Denied)?;
        item.check_id(id)?;
        if generation(db, &item.summary.workspace_scope_id)? != item.generation {
            return Err(Error::Denied);
        }
        Ok(item)
    }

    pub(in crate::transport::wire) fn delete(self, db: &Connection) -> Result<A> {
        require(Self::current(db, &self.id)? == self)?;
        Self::remove(db, &self.id)?;
        Ok(A::McpServerRemoved { server_id: self.id })
    }

    // Runtime state is never authoritative in a persisted declaration.
    pub(super) fn dormant(self) -> McpServerSummary {
        McpServerSummary {
            enabled: false,
            state: McpServerState::Dormant,
            cached_tool_count: 0,
            cached_tools: Vec::new(),
            scale_to_zero_remaining_ms: None,
            observed_rss_bytes: SafeU64::ZERO,
            spawn_count: SafeU64::ZERO,
            lazy_search_active: false,
            exposed_schema_bytes: None,
            ..self.summary
        }
    }

    pub(super) fn verified(&self) -> Result<bool> {
        let s = &self.summary;
        // Existing summaries store effective limits. Only default-valued limits
        // can have been omitted from the signed tuple.
        let options = |v: SafeU64, default| {
            std::iter::once(Some(v)).chain((v.get() == default).then_some(None))
        };
        for idle in options(s.idle_timeout_ms, DEFAULT_MCP_IDLE_TIMEOUT_MS) {
            for rss in options(s.max_rss_bytes, 256 * 1024 * 1024) {
                let spec = (
                    &s.name,
                    &self.transport,
                    &s.workspace_scope_id,
                    s.shared_across_sessions,
                    idle,
                    rss,
                    &s.secret_refs,
                );
                let digest = hex_core::sha256(json(&spec)?.as_bytes());
                if digest.to_hex() == s.server_fingerprint.as_str() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
