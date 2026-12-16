//! Zero-secret configuration snapshot export (`ExportConfigBackup`) and
//! fail-closed preview/import (`PreviewConfigBackupImport`, `ApplyConfigBackupImport`).

mod apply;

use super::*;
use hex_core::{SecretRedactor, strip_host_home_prefixes};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BackupSlot {
    pub(super) model_id: String,
    #[serde(default)]
    pub(super) effort: Option<String>,
    #[serde(default)]
    pub(super) permission_profile: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BackupChain {
    pub(super) name: String,
    pub(super) shared: bool,
    pub(super) slots: Vec<BackupSlot>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BackupBot {
    pub(super) display_name: String,
    pub(super) color: String,
    pub(super) soul_markdown: String,
    pub(super) tool_permissions: ToolPermissionProfile,
    #[serde(default)]
    pub(super) fallback_chain_name: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BackupGroup {
    pub(super) display_name: String,
    pub(super) color: String,
    pub(super) member_bot_names: Vec<String>,
    pub(super) policy: GroupPolicy,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BackupService {
    pub(super) name: String,
    #[serde(default)]
    pub(super) preset_id: Option<String>,
    pub(super) protocol: ModelServiceProtocol,
    pub(super) endpoint_display: String,
    #[serde(default)]
    pub(super) brand_key: Option<String>,
    #[serde(default)]
    pub(super) local_no_key: bool,
    pub(super) enabled: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct BackupPayload {
    pub(super) schema_version: u32,
    #[serde(default)]
    pub(super) app_settings: Option<AppSettings>,
    #[serde(default)]
    pub(super) bots: Vec<BackupBot>,
    #[serde(default)]
    pub(super) groups: Vec<BackupGroup>,
    #[serde(default)]
    pub(super) fallback_chains: Vec<BackupChain>,
    #[serde(default)]
    pub(super) services: Vec<BackupService>,
}

fn parse_payload(raw: &str) -> std::result::Result<BackupPayload, String> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|_| "invalid JSON".to_owned())?;
    let obj = v
        .as_object()
        .ok_or_else(|| "expected JSON object".to_owned())?;
    let p: BackupPayload = if let Some(inner) = obj.get("payload_json").and_then(|x| x.as_str()) {
        if obj.get("schema_version").and_then(|x| x.as_u64()) != Some(u64::from(SCHEMA_VERSION)) {
            return Err("unsupported schema_version".to_owned());
        }
        if let Some(want) = obj.get("checksum_sha256").and_then(|x| x.as_str())
            && hex_core::sha256(inner.as_bytes()).to_hex() != want
        {
            return Err("checksum_sha256 mismatch".to_owned());
        }
        serde_json::from_str(inner).map_err(|_| "invalid payload_json".to_owned())?
    } else {
        serde_json::from_value(v).map_err(|_| "invalid backup schema".to_owned())?
    };
    if p.schema_version != SCHEMA_VERSION {
        return Err(format!("unsupported schema_version: {}", p.schema_version));
    }
    Ok(p)
}

fn invalid_preview(reason: &str) -> ConfigImportPreview {
    ConfigImportPreview {
        valid: false,
        settings_changes: 0,
        bots_added: 0,
        groups_added: 0,
        chains_added: 0,
        services_added: 0,
        requires_host_approval: false,
        warnings: vec![reason.to_owned()],
    }
}

pub(super) fn load_services(db: &Connection) -> Result<Vec<ServiceView>> {
    let mut s = db.prepare("SELECT body FROM services ORDER BY rowid")?;
    s.query_map([], |r| r.get::<_, String>(0))?
        .map(|raw| decode(raw?))
        .collect()
}

fn export_db(db: &Connection) -> Result<ConfigBackupExport> {
    let red = SecretRedactor::new();
    let (chains, bots, groups, svcs) = (
        FallbackChain::all(db)?,
        Bot::all(db)?,
        Group::all(db)?,
        load_services(db)?,
    );
    let cm: HashMap<&str, &str> = chains
        .iter()
        .map(|c| (c.chain_id.as_str(), c.name.as_str()))
        .collect();
    let bm: HashMap<&str, &str> = bots
        .iter()
        .map(|b| (b.bot_id.as_str(), b.display_name.as_str()))
        .collect();
    let b_out = bots
        .iter()
        .map(|b| BackupBot {
            display_name: strip_host_home_prefixes(&b.display_name),
            color: b.color_token.clone(),
            soul_markdown: audit::sanitize_text(&b.soul.markdown, 4096, &red),
            tool_permissions: b.tool_permissions,
            fallback_chain_name: cm
                .get(b.fallback_chain_id.as_str())
                .map(|s| (*s).to_owned()),
        })
        .collect();
    let g_out = groups
        .iter()
        .map(|g| BackupGroup {
            display_name: strip_host_home_prefixes(&g.display_name),
            color: g.color_token.clone(),
            member_bot_names: g
                .member_bot_ids
                .iter()
                .filter_map(|i| bm.get(i.as_str()).map(|s| (*s).to_owned()))
                .collect(),
            policy: g.policy.clone(),
        })
        .collect();
    let c_out = chains
        .iter()
        .map(|c| BackupChain {
            name: strip_host_home_prefixes(&c.name),
            shared: c.shared,
            slots: c
                .slots
                .iter()
                .map(|s| BackupSlot {
                    model_id: s.model_id.clone(),
                    effort: s.effort.clone(),
                    permission_profile: s.permission_profile.clone(),
                })
                .collect(),
        })
        .collect();
    let s_out = svcs
        .iter()
        .map(|s| BackupService {
            name: strip_host_home_prefixes(&s.name),
            preset_id: s.preset_id.clone(),
            protocol: s.protocol,
            endpoint_display: strip_host_home_prefixes(&s.endpoint_display),
            brand_key: s.brand_key.clone(),
            local_no_key: matches!(s.key_state, ServiceKeyState::LocalNoKey),
            enabled: s.enabled,
        })
        .collect();
    let payload_json = json(&BackupPayload {
        schema_version: SCHEMA_VERSION,
        app_settings: Some(settings::load(db)?),
        bots: b_out,
        groups: g_out,
        fallback_chains: c_out,
        services: s_out,
    })?;
    if payload_json.len() > MAX_CONFIG_BACKUP_PAYLOAD_BYTES {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    apply::inspect_no_secrets(&payload_json)?;
    Ok(ConfigBackupExport {
        schema_version: SCHEMA_VERSION,
        exported_at_ms: now()?,
        checksum_sha256: Sha256Hex::new(hex_core::sha256(payload_json.as_bytes()).to_hex()),
        redacted: true,
        secret_fields_omitted: true,
        payload_json,
    })
}

fn preview_db(
    db: &Connection,
    raw: &str,
    mode: ConfigImportMode,
) -> Result<(ConfigImportPreview, Option<BackupPayload>)> {
    valid(!raw.trim().is_empty() && raw.len() <= MAX_CONFIG_BACKUP_PAYLOAD_BYTES)?;
    apply::inspect_no_secrets(raw)?;
    let p = match parse_payload(raw) {
        Ok(p) => p,
        Err(reason) => return Ok((invalid_preview(&reason), None)),
    };
    if p.app_settings
        .as_ref()
        .is_some_and(|s| settings::validate(s).is_err())
    {
        return Ok((invalid_preview("invalid app_settings"), None));
    }
    let cur = settings::load(db)?;
    let settings_changes = p.app_settings.as_ref().map_or(0, |n| {
        match (serde_json::to_value(&cur), serde_json::to_value(n)) {
            (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) => {
                a.iter().filter(|(k, v)| b.get(*k) != Some(*v)).count() as u32
            }
            _ => u32::from(&cur != n),
        }
    });
    let requires_host_approval = matches!(mode, ConfigImportMode::ReplaceSettings)
        || p.app_settings
            .as_ref()
            .is_some_and(|n| settings::sensitive(&cur, n));
    let count_new = |mut have: HashSet<String>, want: Vec<&str>| -> u32 {
        want.into_iter()
            .filter(|n| have.insert(n.to_ascii_lowercase()))
            .count() as u32
    };
    let bots_added = count_new(
        Bot::all(db)?
            .into_iter()
            .map(|x| x.display_name.to_ascii_lowercase())
            .collect(),
        p.bots.iter().map(|x| x.display_name.as_str()).collect(),
    );
    let groups_added = count_new(
        Group::all(db)?
            .into_iter()
            .map(|x| x.display_name.to_ascii_lowercase())
            .collect(),
        p.groups.iter().map(|x| x.display_name.as_str()).collect(),
    );
    let chains_added = count_new(
        FallbackChain::all(db)?
            .into_iter()
            .map(|x| x.name.to_ascii_lowercase())
            .collect(),
        p.fallback_chains.iter().map(|x| x.name.as_str()).collect(),
    );
    let invalid_services = p
        .services
        .iter()
        .any(|s| apply::validate_service_endpoint(s).is_none());
    let services_added = count_new(
        load_services(db)?
            .into_iter()
            .map(|x| x.name.to_ascii_lowercase())
            .collect(),
        p.services
            .iter()
            .filter(|s| apply::validate_service_endpoint(s).is_some())
            .map(|x| x.name.as_str())
            .collect(),
    );
    let mut warnings = Vec::new();
    if invalid_services {
        warnings.push(
            "One or more services failed endpoint/loopback validation and will be skipped."
                .to_owned(),
        );
    }
    if services_added > 0 {
        warnings.push("Imported services omit secrets; re-bind keys in Keychain.".to_owned());
    }
    if requires_host_approval {
        warnings.push("Host approval required for sensitive settings or replacement.".to_owned());
    }
    Ok((
        ConfigImportPreview {
            valid: true,
            settings_changes,
            bots_added,
            groups_added,
            chains_added,
            services_added,
            requires_host_approval,
            warnings,
        },
        Some(p),
    ))
}

impl Kernel {
    pub(super) fn export_config_backup(&self) -> Result<R> {
        let backup = self.store.db.call(|db| export_db(db))?;
        Ok(R::ConfigBackupExported { backup })
    }
    pub(super) fn preview_config_backup_import(
        &self,
        payload_json: String,
        mode: ConfigImportMode,
    ) -> Result<R> {
        let (preview, _) = self
            .store
            .db
            .call(move |db| preview_db(db, &payload_json, mode))?;
        Ok(R::ConfigBackupPreview { preview })
    }
    pub(super) fn apply_config_backup_import(
        &self,
        s: &Session,
        payload_json: String,
        mode: ConfigImportMode,
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    ) -> Result<A> {
        let raw = payload_json.clone();
        let (preview, parsed) = self.store.db.call(move |db| preview_db(db, &raw, mode))?;
        if !preview.valid {
            return Err(Error::Invalid);
        }
        let payload = parsed.ok_or(Error::Invalid)?;
        let required =
            preview.requires_host_approval || matches!(mode, ConfigImportMode::ReplaceSettings);
        if required {
            let receipt = host_approval_receipt_id.ok_or(Error::Denied)?;
            self.approve_config_backup_import(s, &receipt, &payload_json, mode, &preview)?;
        }
        let ack = self
            .store
            .db
            .write(move |db| apply::apply_db(db, payload, mode, required))?;
        self.changes.notify();
        Ok(ack)
    }
}
