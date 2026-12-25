//! Transactional database application for validated zero-secret configuration backups.

use super::{BackupPayload, BackupService, load_services};
use crate::transport::wire::*;
use hex_core::SecretRedactor;
use rusqlite::params;
use std::collections::{HashMap, HashSet};

pub(super) fn validate_service_endpoint(svc: &BackupService) -> Option<String> {
    if svc.name.trim().is_empty()
        || svc.name.len() > 128
        || svc.name.chars().any(char::is_control)
        || clean_service_name(&svc.name, 128).is_err()
        || SecretRedactor::new()
            .inspect(&svc.endpoint_display)
            .is_err()
    {
        return None;
    }
    let api = services::api(svc.protocol).ok()?;
    let urls = hex_agent::provider_url::preview(api, &svc.endpoint_display).ok()?;
    let local = hex_agent::provider_loopback::is_loopback(&urls.inference);
    if local != svc.local_no_key || (local && !urls.inference.starts_with("http://")) {
        return None;
    }
    Some(urls.inference)
}

const SECRET_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "oauth_token",
    "access_token",
    "refresh_token",
    "secret_key",
    "private_key",
    "key_ref",
    "credential_handle_id",
    "secret_refs",
    "password",
    "bearer_token",
    "secret_value",
];

fn has_secret_field(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(m) => m.iter().any(|(k, val)| {
            let filled = match val {
                serde_json::Value::Null => false,
                serde_json::Value::String(s) => !s.trim().is_empty(),
                serde_json::Value::Array(a) => !a.is_empty(),
                serde_json::Value::Object(o) => !o.is_empty(),
                _ => true,
            };
            (filled && SECRET_KEYS.contains(&k.to_ascii_lowercase().as_str()))
                || has_secret_field(val)
        }),
        serde_json::Value::Array(xs) => xs.iter().any(has_secret_field),
        _ => false,
    }
}

pub(super) fn inspect_no_secrets(raw: &str) -> Result<()> {
    let red = SecretRedactor::new();
    let blocked = || Error::Rpc(ErrorCode::SecretRedactionBlocked);
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) else {
        red.inspect(raw).map_err(|_| blocked())?;
        return Ok(());
    };
    if has_secret_field(&val) {
        return Err(blocked());
    }
    if let Some(obj) = val.as_object_mut()
        && let Some(inner) = obj
            .get("payload_json")
            .and_then(|x| x.as_str())
            .map(str::to_owned)
    {
        red.inspect(&inner).map_err(|_| blocked())?;
        if serde_json::from_str::<serde_json::Value>(&inner)
            .ok()
            .is_some_and(|v| has_secret_field(&v))
        {
            return Err(blocked());
        }
        obj.remove("payload_json");
        if obj
            .get("checksum_sha256")
            .and_then(|x| x.as_str())
            .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            obj.remove("checksum_sha256");
        }
        let outer = serde_json::to_string(&val).map_err(|_| blocked())?;
        red.inspect(&outer).map_err(|_| blocked())?;
        return Ok(());
    }
    red.inspect(raw).map_err(|_| blocked())?;
    Ok(())
}

pub(super) fn apply_db(
    db: &Connection,
    p: BackupPayload,
    mode: ConfigImportMode,
    approved: bool,
) -> Result<A> {
    let cur = settings::load(db)?;
    let mut applied_settings = false;
    if let Some(new_s) = p.app_settings {
        settings::validate(&new_s)?;
        let need_app =
            settings::sensitive(&cur, &new_s) || matches!(mode, ConfigImportMode::ReplaceSettings);
        if need_app && !approved {
            return Err(Error::Denied);
        }
        if new_s != cur || matches!(mode, ConfigImportMode::ReplaceSettings) {
            if new_s.default_autonomy_tier != cur.default_autonomy_tier {
                turns::clear_permissions(db, None)?;
            }
            settings::save(db, &new_s)?;
            applied_settings = true;
        }
    }
    let drv = db
        .query_row(
            "SELECT id FROM wire_drivers ORDER BY rowid LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .map(BackendId::new);
    let mut c_map: HashMap<String, FallbackChainId> = FallbackChain::all(db)?
        .into_iter()
        .map(|c| (c.name.to_ascii_lowercase(), c.chain_id))
        .collect();
    if let Some(drv) = drv {
        for ch in p.fallback_chains {
            let k = ch.name.to_ascii_lowercase();
            if c_map.contains_key(&k) || ch.slots.is_empty() {
                continue;
            }
            let slots = ch
                .slots
                .into_iter()
                .take(32)
                .map(|s| FallbackSlot {
                    backend_id: drv.clone(),
                    model_id: s.model_id,
                    effort: s.effort,
                    permission_profile: s.permission_profile,
                    health: FallbackSlotHealth::Ready,
                })
                .collect();
            if let Ok(saved) = catalog::save_chain(db, None, ch.name, true, slots) {
                c_map.insert(k, saved.chain_id);
            }
        }
    }
    let def_chain = FallbackChain::all(db)?
        .into_iter()
        .next()
        .map(|c| c.chain_id);
    let mut b_map: HashMap<String, BotId> = Bot::all(db)?
        .into_iter()
        .map(|b| (b.display_name.to_ascii_lowercase(), b.bot_id))
        .collect();
    let mut bots_imported = 0u32;
    for b in p.bots {
        let k = b.display_name.to_ascii_lowercase();
        let cid = b
            .fallback_chain_name
            .as_deref()
            .and_then(|n| c_map.get(&n.to_ascii_lowercase()).cloned())
            .or_else(|| def_chain.clone());
        if !b_map.contains_key(&k)
            && let Some(cid) = cid
            && let Ok(s) = catalog::save_bot(
                db,
                None,
                (b.display_name, b.color),
                b.soul_markdown,
                cid,
                b.tool_permissions,
                Default::default(),
            )
        {
            b_map.insert(k, s.bot_id);
            bots_imported = bots_imported.saturating_add(1);
        }
    }
    let mut g_set: HashSet<String> = Group::all(db)?
        .into_iter()
        .map(|g| g.display_name.to_ascii_lowercase())
        .collect();
    let mut groups_imported = 0u32;
    for g in p.groups {
        let k = g.display_name.to_ascii_lowercase();
        let members: Vec<BotId> = g
            .member_bot_names
            .iter()
            .filter_map(|n| b_map.get(&n.to_ascii_lowercase()).cloned())
            .collect();
        if !g_set.contains(&k)
            && !members.is_empty()
            && catalog::save_group(db, None, g.display_name, g.color, members, g.policy).is_ok()
        {
            g_set.insert(k);
            groups_imported = groups_imported.saturating_add(1);
        }
    }
    let mut s_set: HashSet<String> = load_services(db)?
        .into_iter()
        .map(|s| s.name.to_ascii_lowercase())
        .collect();
    let mut services_imported = 0u32;
    for svc in p.services {
        let k = svc.name.to_ascii_lowercase();
        if s_set.contains(&k) {
            continue;
        }
        let Some(endpoint_display) = validate_service_endpoint(&svc) else {
            continue;
        };
        let id = ServiceId::new(fresh());
        let ks = if svc.local_no_key {
            ServiceKeyState::LocalNoKey
        } else {
            ServiceKeyState::Missing
        };
        let view = ServiceView {
            id: id.clone(),
            rev: safe(1)?,
            name: svc.name,
            preset_id: svc.preset_id,
            protocol: svc.protocol,
            endpoint_display,
            brand_key: svc.brand_key,
            key_state: ks,
            test_state: ServiceTestState::Untested,
            enabled: svc.local_no_key && svc.enabled,
            model_count: 0,
            is_background_utility: false,
            is_image_generation: false,
        };
        db.execute(
            "INSERT INTO services(id,body,key_ref) VALUES(?1,?2,NULL)",
            params![id.as_str(), json(&view)?],
        )?;
        s_set.insert(k);
        services_imported = services_imported.saturating_add(1);
    }
    let sev = if approved {
        NeedsYouSeverity::High
    } else {
        NeedsYouSeverity::Info
    };
    let d = format!(
        "mode={mode:?} settings={applied_settings} bots={bots_imported} groups={groups_imported} services={services_imported}"
    );
    audit::append(
        db,
        AuditEventCategory::ConfigImport,
        sev,
        None,
        "Config backup imported",
        &d,
        "imported",
    )?;
    Ok(A::ConfigBackupImported {
        applied_settings,
        bots_imported,
        groups_imported,
        services_imported,
    })
}
