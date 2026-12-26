//! Non-secret registry. Workspace rows are derived only from the reviewed file descriptor.
use crate::{Error, Result, auth::workspace};
use hex_agent::live::{mcp_http, mcp_oauth};
use hex_protocol::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use uuid::Uuid;

const FILE: &str = ".mcp.json";
const MAX_BYTES: u64 = 128 * 1024;
pub(crate) fn encode<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::Invalid)
}
pub(crate) fn decode<T: DeserializeOwned>(raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|_| Error::Invalid)
}
pub(crate) fn safe(n: u64) -> Result<SafeU64> {
    SafeU64::new(n).map_err(|_| Error::Invalid)
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Handles {
    pub key: Option<Uuid>,
    #[serde(default)]
    pub pending_scopes: Vec<String>,
    pub registration: Option<mcp_oauth::Client>,
}
#[derive(Clone)]
pub(crate) struct Row {
    pub config: McpServerConfig,
    pub handles: Handles,
    pub link: Option<std::sync::Arc<mcp_http::Connection>>,
    pub lease: std::sync::Arc<std::sync::Mutex<Option<u64>>>,
}

pub(crate) fn rows(db: &Connection, scope: Option<&str>) -> Result<Vec<Row>> {
    let mut stmt = db.prepare(
        "SELECT server_id,display_name,transport_kind,endpoint_or_cmd,
        args_json,env_keys_json,protocol_era,oauth_status_json,revocation_epoch,workspace_scope_id,
        enabled,updated_at_ms,oauth_secret_ref FROM mcp_servers
        WHERE workspace_scope_id IS NULL OR workspace_scope_id=? ORDER BY server_id LIMIT 65",
    )?;
    let mut cursor = stmt.query([scope])?;
    let mut out = vec![];
    while let Some(r) = cursor.next()? {
        let handles: Handles = r
            .get::<_, Option<String>>(12)?
            .as_deref()
            .map(decode)
            .transpose()?
            .unwrap_or_default();
        let config = McpServerConfig {
            server_id: McpServerId::new(r.get::<_, String>(0)?),
            display_name: r.get(1)?,
            transport_kind: decode(&encode(&r.get::<_, String>(2)?)?)?,
            endpoint_or_cmd: r.get(3)?,
            args: decode(&r.get::<_, String>(4)?)?,
            env_keys: decode(&r.get::<_, String>(5)?)?,
            protocol_era: decode(&encode(&r.get::<_, String>(6)?)?)?,
            oauth_status: decode(&r.get::<_, String>(7)?)?,
            revocation_epoch: safe(r.get::<_, i64>(8)? as u64)?,
            workspace_scope_id: r.get::<_, Option<String>>(9)?.map(WorkspaceScopeId::new),
            enabled: r.get(10)?,
            updated_at_ms: safe(r.get::<_, i64>(11)? as u64)?,
            oauth_secret_ref: handles.key.map(|_| SecretRefDescriptor {
                scheme: SecretRefScheme::Keychain,
                redacted_label: "MCP OAuth".into(),
                credential_handle_id: None,
            }),
        };
        out.push(Row {
            config,
            handles,
            link: None,
            lease: std::sync::Arc::new(std::sync::Mutex::new(Some(0))),
        });
    }
    Ok(out)
}
pub(crate) fn find(db: &Connection, id: &str) -> Result<Row> {
    let scope: Option<String> = db
        .query_row(
            "SELECT workspace_scope_id FROM mcp_servers WHERE server_id=?",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Denied)?;
    rows(db, scope.as_deref())?
        .into_iter()
        .find(|r| r.config.server_id.as_str() == id)
        .ok_or(Error::Denied)
}
fn clean(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value.chars().any(char::is_control)
        && hex_core::SecretRedactor::new().inspect(value).is_ok()
}
pub(crate) fn validate(input: &McpServerDraftInput) -> Result<()> {
    if !clean(&input.display_name, 128)
        || !clean(&input.endpoint_or_cmd, 2048)
        || !input.env_keys.is_empty()
        || input.oauth_secret_ref.is_some()
        || input.args.len() > MAX_HOOK_ARGS
        || input.args.iter().any(|a| !clean(a, 512))
    {
        return Err(Error::Invalid);
    }
    match input.transport_kind {
        McpTransportKind::Stdio
            if !Path::new(&input.endpoint_or_cmd).is_absolute()
                || input.protocol_era != McpProtocolEra::Auto =>
        {
            Err(Error::Denied)
        }
        McpTransportKind::StreamableHttp
            if !input.args.is_empty() || mcp_http::endpoint(&input.endpoint_or_cmd).is_err() =>
        {
            Err(Error::Denied)
        }
        _ => Ok(()),
    }
}

pub(crate) fn save(
    db: &Connection,
    id: &str,
    input: &McpServerDraftInput,
    now: u64,
    epoch: u64,
) -> Result<Row> {
    validate(input)?;
    if let Some(scope) = &input.workspace_scope_id {
        workspace::generation(db, scope)?;
    }
    if db.query_row(
        "SELECT COUNT(*) FROM mcp_servers WHERE server_id<>?",
        [id],
        |r| r.get::<_, i64>(0),
    )? >= MAX_EXTERNAL_MCP_SERVERS as i64
    {
        return Err(Error::Exhausted);
    }
    db.execute("INSERT OR REPLACE INTO mcp_servers(server_id,display_name,transport_kind,endpoint_or_cmd,args_json,
        protocol_era,workspace_scope_id,enabled,updated_at_ms,revocation_epoch)
        VALUES(?,?,json_extract(?,'$'),?,?,json_extract(?,'$'),?,?,?,?)",
        params![id,input.display_name,encode(&input.transport_kind)?,input.endpoint_or_cmd,encode(&input.args)?,
            encode(&input.protocol_era)?,input.workspace_scope_id.as_ref().map(|s|s.as_str()),input.enabled,now as i64,epoch as i64])?;
    find(db, id)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(rename = "mcpServers")]
    servers: BTreeMap<String, Definition>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    #[serde(rename = "type")]
    kind: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    url: Option<String>,
}
pub(crate) fn snapshot(
    root: &Path,
    scope: &WorkspaceScopeId,
) -> Result<(McpWorkspaceApproval, Vec<McpServerDraftInput>)> {
    let file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(root.join(FILE))?;
    let m = file.metadata()?;
    if !m.is_file() || m.len() > MAX_BYTES || m.nlink() != 1 {
        return Err(Error::Denied);
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != m.len() {
        return Err(Error::Stale);
    }
    let doc: Document = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    if doc.servers.is_empty() || doc.servers.len() > MAX_EXTERNAL_MCP_SERVERS {
        return Err(Error::Invalid);
    }
    let mut entries = vec![];
    for (name, d) in doc.servers {
        let (transport_kind, endpoint_or_cmd) = match (d.kind.as_deref(), d.command, d.url) {
            (None | Some("stdio"), Some(cmd), None) => (McpTransportKind::Stdio, cmd),
            (None | Some("http" | "streamable_http" | "streamable-http"), None, Some(url)) => {
                (McpTransportKind::StreamableHttp, url)
            }
            _ => return Err(Error::Invalid),
        };
        let input = McpServerDraftInput {
            server_id: None,
            display_name: name,
            transport_kind,
            endpoint_or_cmd,
            args: d.args,
            env_keys: vec![],
            oauth_secret_ref: None,
            protocol_era: McpProtocolEra::Auto,
            workspace_scope_id: Some(scope.clone()),
            enabled: true,
        };
        validate(&input)?;
        entries.push(input);
    }
    Ok((
        McpWorkspaceApproval {
            workspace_scope_id: scope.clone(),
            rel_path: FILE.into(),
            dev: safe(m.dev())?,
            ino: safe(m.ino())?,
            sha256: Sha256Hex::new(hex_core::sha256(&bytes).to_hex()),
            status: WorkspaceConfigApprovalStatus::PendingApproval,
            approved_at_ms: None,
            approval_receipt_id: None,
            server_names: entries.iter().map(|i| i.display_name.clone()).collect(),
        },
        entries,
    ))
}

pub(crate) fn discover(
    db: &Connection,
    scope: &WorkspaceScopeId,
    root: &Path,
    approve: Option<(&str, u64, ApprovalReceiptId)>,
) -> Result<Option<McpWorkspaceApproval>> {
    let generation = workspace::generation(db, scope)?;
    if !workspace::selected(db, scope, &generation, &workspace::fingerprint(root)?)? {
        return Err(Error::Denied);
    }
    let id = scope.as_str();
    let old = db
        .query_row(
            "SELECT dev,ino,sha256,status,approved_at_ms,approval_receipt_id FROM
        mcp_workspace_approvals WHERE workspace_scope_id=? AND rel_path='.mcp.json'",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<i64>>(4)?.map(|n| n as u64),
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    let fresh = snapshot(root, scope);
    let matches = old.as_ref().is_some_and(|o| {
        fresh.as_ref().is_ok_and(|(a, _)| {
            (o.0, o.1, o.2.as_str()) == (a.dev.get(), a.ino.get(), a.sha256.as_str())
        })
    });
    if !matches && old.is_some() {
        db.execute(
            "UPDATE mcp_servers SET enabled=0,oauth_secret_ref=NULL,revocation_epoch=revocation_epoch+1
            WHERE workspace_scope_id=? AND server_id LIKE 'ws-%' AND enabled=1",
            [id],
        )?;
        db.execute(
            "DELETE FROM mcp_workspace_approvals WHERE workspace_scope_id=?",
            [id],
        )?;
    }
    let Ok((mut pin, entries)) = fresh else {
        return Ok(None);
    };
    if matches
        && let Some((_, _, _, status, time, receipt)) = old
        && status == "approved"
    {
        pin.status = WorkspaceConfigApprovalStatus::Approved;
        pin.approved_at_ms = time.map(safe).transpose()?;
        pin.approval_receipt_id = receipt.map(ApprovalReceiptId::new);
        return Ok(Some(pin));
    }
    let status = if let Some((expected, now, receipt)) = approve
        && matches
        && pin.sha256.as_str() == expected
    {
        db.execute(
            "DELETE FROM mcp_servers WHERE workspace_scope_id=? AND server_id LIKE 'ws-%'",
            [id],
        )?;
        for input in entries {
            save(
                db,
                &format!("ws-{}", Uuid::now_v7().simple()),
                &input,
                now,
                0,
            )?;
        }
        pin.status = WorkspaceConfigApprovalStatus::Approved;
        pin.approved_at_ms = Some(safe(now)?);
        pin.approval_receipt_id = Some(receipt);
        "approved"
    } else {
        "pending_approval"
    };
    db.execute(
        "INSERT OR REPLACE INTO mcp_workspace_approvals(workspace_scope_id,rel_path,dev,ino,sha256,
        status,approved_at_ms,approval_receipt_id,server_names_json) VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            id,
            FILE,
            pin.dev.get() as i64,
            pin.ino.get() as i64,
            pin.sha256.as_str(),
            status,
            pin.approved_at_ms.map(|n| n.get() as i64),
            pin.approval_receipt_id.as_ref().map(|i| i.as_str()),
            encode(&pin.server_names)?
        ],
    )?;
    Ok(Some(pin))
}

pub(super) fn check_pin(db: &Connection, config: &McpServerConfig) -> Result<()> {
    if let Some(scope) = &config.workspace_scope_id {
        workspace::generation(db, scope)?;
        if config.server_id.as_str().starts_with("ws-") {
            let root = workspace::persisted_roots(db, scope)?
                .into_iter()
                .next()
                .ok_or(Error::Denied)?;
            if !discover(db, scope, &root.canonical_path, None)?.is_some_and(|p| {
                p.status == WorkspaceConfigApprovalStatus::Approved
                    && p.approval_receipt_id.is_some()
            }) {
                return Err(Error::Denied);
            }
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Route {
    pub scope: WorkspaceScopeId,
    pub session: SessionId,
    pub principal: BotId,
    pub generation: String,
    pub path: std::path::PathBuf,
}
impl Route {
    pub(crate) fn check(&self, db: &Connection) -> Result<Bot> {
        let root = crate::transport::wire::AdeWorkRoot::from_verified(
            self.session.clone(),
            self.scope.clone(),
            self.generation.clone(),
            workspace::fingerprint(&self.path)?,
            self.path.clone(),
        )?;
        root.check(db)?;
        self.policy(db)
    }
    pub(super) fn allows(
        &self,
        db: &Connection,
        config: &McpServerConfig,
        tool: Option<&str>,
    ) -> Result<()> {
        let bot = self.check(db)?;
        let actual = find(db, config.server_id.as_str())?.config;
        if !actual.enabled
            || actual.revocation_epoch != config.revocation_epoch
            || actual
                .workspace_scope_id
                .as_ref()
                .is_some_and(|w| w != &self.scope)
            || !matches!(
                actual.oauth_status,
                McpOAuthStatus::NotRequired | McpOAuthStatus::Authorized { .. }
            )
            || !Self::permitted(&bot, &config.server_id, tool)
        {
            return Err(Error::Denied);
        }
        check_pin(db, &actual)
    }
    pub(super) fn permitted(bot: &Bot, id: &McpServerId, tool: Option<&str>) -> bool {
        !bot.capability_overrides.iter().any(|o| {
            o.mode == CapabilityOverrideMode::ForceDisable
                && match &o.target {
                    CapabilityOverrideTarget::McpServer { server_id } => server_id == id,
                    CapabilityOverrideTarget::McpTool {
                        server_id,
                        tool_name,
                    } => server_id == id && tool == Some(tool_name.as_str()),
                    _ => false,
                }
        })
    }
}
