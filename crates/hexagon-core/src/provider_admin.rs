//! 供应商配置面（arch-review 票 05 / ADR 0053）：providers 文档读写 +
//! keychain 凭据的组合操作，壳层唯一入口——`rg "hexagon_core::provider_config::"
//! src-tauri` 应保持 ≤1（唯一例外是 create_project 建档校验用的 load）。
//! 运行中实例的热挂接走 `Workbench::reload_providers`，不在此列。

use std::sync::Arc;

use crate::credentials::{provider_key_name, CredentialStore};
use crate::provider::ModelProvider;
use crate::provider_config;

#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error(transparent)]
    Providers(#[from] provider_config::ProvidersError),
    #[error(transparent)]
    Cred(#[from] crate::credentials::CredError),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unknown provider: {0}")]
    UnknownProvider(String),
    /// A failed rotation may have been applied before the store reported an
    /// error; never claim the old credential was restored unless readback proves it.
    #[error("credential state could not be confirmed after save failure")]
    CredentialStateUncertain,
    /// owner-followups-1015 #03：拉取模型目录失败。`code` 与连接检测（`KeyProbe::failure`）
    /// 同一套词（含缺钥匙 `missing_credential`），IPC 码面直接就是这个词，界面按词给原因。
    /// 曾是 `MissingKey` + 笼统 `ProvidersError::Http("provider request or response failed")`，
    /// 设置页只好先 probe 一次拿原因再 fetch 一次拿目录——同一目录请求两次。
    /// Display 只带原因词与状态，不带 URL / 响应正文（Reliability 22：原文可能含凭据）。
    #[error("model catalog request failed: {code}")]
    Catalog {
        code: &'static str,
        status: Option<u16>,
    },
    /// 票 16：优化描述要的是主对话模型（default 槽），不是任意一个已配槽。
    #[error("主对话模型未就绪：需要启用的供应商、钥匙和 default 槽")]
    MainChatUnavailable,
}

// 壳层供应商面的类型出口也在这里——provider_config:: 直名只许出现在本模块
// 与 create_project 建档校验（票 05 收口约定，rg 闸=1 针对逻辑直调）。
pub use crate::provider_config::{ModelEntry, ProviderDef};
// gap B4：向导实时密钥检测同走本模块出口。
pub use crate::provider_probe::{probe_key, KeyProbe};
// gap B8：向导服务商下拉的内置预设同走本模块出口。
pub use crate::provider_presets::{presets, ProviderPreset};
// 票 21：表单下方「实际请求地址」实时预览，与保存同一道规范化。
pub use crate::provider_url::preview as request_url_preview;

/// 供应商的对外视图（ADR 0054）：非密字段平铺 + key_set 只报是否已存
/// （key 明文永不回传）。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ProviderView {
    #[serde(flatten)]
    pub def: ProviderDef,
    pub key_set: bool,
}

/// providers.json 文档的对外视图：供应商表 + 槽位绑定表。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ProvidersView {
    pub providers: Vec<ProviderView>,
    pub slots: std::collections::HashMap<String, provider_config::SlotBinding>,
    /// R02: non-secret search slot configuration; key presence is never returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search: Option<provider_config::SearchCfg>,
    /// Non-secret readiness for the SlotsSection. Anonymous custom is valid
    /// and therefore reports `key_required=false`, unlike DeepSeek/Brave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_key_set: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_key_required: Option<bool>,
    /// Non-secret retained credential presence for each supported backend.
    /// This remains populated after `remove_search`, so the UI can reselect a
    /// backend and leave its key blank without copying another slot's draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_key_set_by_backend: Option<std::collections::HashMap<String, bool>>,
    /// 功能缺口 C2：出图槽位读模型（Agent 头卡「出图：…」胶囊）。`list` 总是填；
    /// TS 侧可选只为兼容既有的手写视图字面量（向导 / 设置的空视图占位），缺省按未配置读。
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_generation: Option<provider_config::ImageGenerationSlot>,
}

/// 供应商文档的对外视图：非密字段 + 各供应商 key 是否已存
/// （key 明文永不回传）+ 槽位绑定表。
pub fn list(store: &dyn CredentialStore) -> Result<ProvidersView, AdminError> {
    let doc = provider_config::load()?;
    let providers: Vec<ProviderView> = doc
        .providers
        .iter()
        .map(|p| {
            Ok(ProviderView {
                def: {
                    let mut safe = p.clone();
                    safe.base_url = crate::data_boundary::hidden_url(&p.base_url);
                    for model in &mut safe.models {
                        if let Some(meta) = &mut model.native_web_search {
                            meta.endpoint = crate::data_boundary::hidden_url(&meta.endpoint);
                        }
                    }
                    safe
                },
                key_set: store.get(&provider_key_name(&p.id))?.is_some(),
            })
        })
        .collect::<Result<_, AdminError>>()?;
    let image_generation = provider_config::image_generation_slot(&doc);
    let search = doc.search.clone().map(|mut cfg| {
        if let Some(endpoint) = cfg.endpoint.as_deref() {
            cfg.endpoint = Some(crate::data_boundary::hidden_url(endpoint));
        }
        cfg
    });
    let mut search_key_set_by_backend = std::collections::HashMap::new();
    for backend in ["deepseek", "brave", "custom"] {
        search_key_set_by_backend.insert(
            backend.to_string(),
            store.get(&crate::websearch::key_name(backend))?.is_some(),
        );
    }
    let (search_key_set, search_key_required) =
        match doc.search.as_ref().map(|s| s.backend.as_str()) {
            Some("custom") => (
                store.get(&crate::websearch::key_name("custom"))?.is_some(),
                false,
            ),
            Some("brave") => (
                store.get(&crate::websearch::key_name("brave"))?.is_some(),
                true,
            ),
            Some("deepseek") => (
                store
                    .get(&crate::websearch::key_name("deepseek"))?
                    .is_some(),
                true,
            ),
            Some(_) | None => (false, false),
        };
    Ok(ProvidersView {
        providers,
        slots: doc.slots,
        search,
        search_key_set: Some(search_key_set),
        search_key_required: Some(search_key_required),
        search_key_set_by_backend: Some(search_key_set_by_backend),
        image_generation: Some(image_generation),
    })
}

/// Advisory metadata before assigning a computer task. Runtime tool capability
/// checks remain authoritative and no role/global binding is changed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub enum ComputerVision {
    Ready,
    NoVision,
    Unknown,
    Unconfigured,
}
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ComputerRoleModel {
    pub agent_id: String,
    pub vision: ComputerVision,
    pub model: Option<String>,
}
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct ComputerModels {
    pub project_root: String,
    pub roles: Vec<ComputerRoleModel>,
    pub vision_slots: Vec<String>,
}

fn computer_vision(
    doc: &provider_config::ProviderDoc,
    store: &dyn CredentialStore,
    slot: &str,
) -> (ComputerVision, Option<String>) {
    // Owner QA 2026-10-06: a model name once looked configured while screenshots
    // were refused at execution. False negative costs an owner check; false
    // positive wastes a computer task. Missing metadata/key never claims ready.
    // Do not repeat the fallback chain in the UI or infer ability from names.
    let Ok((provider, model)) = ready_binding(doc, store, slot) else {
        return (ComputerVision::Unconfigured, None);
    };
    if matches!(provider.kind, crate::provider::ProviderKind::Jev) {
        return (ComputerVision::Unconfigured, None);
    }
    let vision = match provider.models.iter().find(|m| m.id == model) {
        Some(m) if m.caps.iter().any(|c| c == "vision") => ComputerVision::Ready,
        Some(_) => ComputerVision::NoVision,
        None => ComputerVision::Unknown,
    };
    (vision, Some(model.into()))
}

pub fn computer_models(
    store: &dyn CredentialStore,
    team: &[crate::orchestra::TeamRow],
    root: &std::path::Path,
) -> Result<ComputerModels, AdminError> {
    let started = std::time::Instant::now();
    let doc = provider_config::load()?;
    let roles = team
        .iter()
        .map(|role| {
            let role_started = std::time::Instant::now();
            let slot = role.model_slot.as_deref().unwrap_or("default");
            let (vision, model) = computer_vision(&doc, store, slot);
            if provider_config::fell_back_to_default(&doc.slots, slot) {
                crate::diag::slot_fallback(
                    Some(crate::PROJECT_ID),
                    Some(&role.id),
                    None,
                    "computer_model_readiness",
                    slot,
                    role_started,
                );
            }
            crate::diag::note(
                crate::diag::CLASS_SLOT,
                vision != ComputerVision::Ready,
                Some(crate::PROJECT_ID),
                Some(&role.id),
                None,
                None,
                "computer_model_readiness",
                match vision {
                    ComputerVision::Ready => "vision_ready",
                    ComputerVision::NoVision => "model_no_vision",
                    ComputerVision::Unknown => "capability_unknown",
                    ComputerVision::Unconfigured => "model_unconfigured",
                },
                role_started,
            );
            ComputerRoleModel {
                agent_id: role.id.clone(),
                vision,
                model,
            }
        })
        .collect();
    let mut vision_slots: Vec<_> = doc
        .slots
        .keys()
        .filter(|slot| computer_vision(&doc, store, slot).0 == ComputerVision::Ready)
        .cloned()
        .collect();
    vision_slots.sort();
    crate::diag::host("computer_use", "model_readiness_checked", started);
    Ok(ComputerModels {
        project_root: root.display().to_string(),
        roles,
        vision_slots,
    })
}

#[cfg(test)]
mod computer_model_tests {
    use super::*;
    use crate::{credentials::MemoryStore, provider::ProviderKind};
    use proptest::prelude::*;
    proptest! {
        #[test]
        fn vision_advisory_requires_enabled_key_and_explicit_metadata(enabled in any::<bool>(), key in any::<bool>(), known in any::<bool>(), vision in any::<bool>(), explicit in any::<bool>(), key_nonempty in any::<bool>(), jev in any::<bool>()) {
            let store = MemoryStore::default();
            if key { store.set("provider/test", if key_nonempty {"key"} else {""}).unwrap(); }
            let doc: provider_config::ProviderDoc = serde_json::from_value(serde_json::json!({
                "providers": [{"id":"test", "name":"Test", "kind": if jev {ProviderKind::Jev} else {ProviderKind::OpenAi}, "base_url":"https://example.test", "enabled":enabled,
                  "models":if known { serde_json::json!([{"id":"model", "caps":if vision {vec!["vision"]} else {vec!["text"]}}]) } else {serde_json::json!([])}}],
                "slots": if explicit {serde_json::json!({"chat":{"provider_id":"test","model":"model"}})} else {serde_json::json!({"default":{"provider_id":"test","model":"model"}})}
            })).unwrap();
            prop_assert_eq!(computer_vision(&doc, &store, "chat").0 == ComputerVision::Ready, enabled && key && key_nonempty && known && vision && !jev);
        }
    }
}

/// 保存供应商 + 可选 key（空 key 不写）。热刷新由调用方（壳）另行触发。
pub fn save(
    def: ProviderDef,
    secret: Option<String>,
    store: &dyn CredentialStore,
) -> Result<(), AdminError> {
    let mut def = def;
    let doc = provider_config::load()?;
    let current = doc.providers.iter().find(|p| p.id == def.id);
    // 票 21：新填地址在这里规范化（provider_url 模块注释），遮蔽形原样还原。
    def.base_url = crate::provider_url::resolve_input(
        &def.kind,
        &def.base_url,
        current.map(|p| p.base_url.as_str()),
    )
    .map_err(|_| {
        AdminError::Providers(provider_config::ProvidersError::EmptyField(
            "reload_stored_configuration",
        ))
    })?;
    // R01 / Reliability 22: restore masked catalog endpoints against either the
    // previously stored metadata or the newly resolved provider endpoint; stale
    // tokens fail closed to Unknown (None) instead of persisting placeholders.
    let current_req_url = crate::provider_url::request_url(&def.kind, &def.base_url);
    for model in &mut def.models {
        if let Some(meta) = &mut model.native_web_search {
            if crate::data_boundary::is_hidden(&meta.endpoint) {
                let prev = current
                    .and_then(|p| p.models.iter().find(|m| m.id == model.id))
                    .and_then(|m| m.native_web_search.as_ref())
                    .map(|m| m.endpoint.as_str());
                let restored =
                    crate::data_boundary::restore(&meta.endpoint, prev, true).or_else(|_| {
                        crate::data_boundary::restore(&meta.endpoint, Some(&current_req_url), true)
                    });
                match restored {
                    Ok(endpoint) => meta.endpoint = endpoint,
                    Err(_) => model.native_web_search = None,
                }
            }
        }
    }
    provider_config::save_provider(&def)?;
    if let Some(s) = secret.filter(|s| !s.trim().is_empty()) {
        store.set(&provider_key_name(&def.id), s.trim())?;
    }
    Ok(())
}

/// 删供应商（级联解绑槽位）；keychain 不动。
pub fn delete(id: &str) -> Result<(), AdminError> {
    Ok(provider_config::delete_provider(id)?)
}

/// 槽位绑定（供应商必须存在）。
pub fn set_binding(slot: &str, provider_id: &str, model: &str) -> Result<(), AdminError> {
    Ok(provider_config::set_binding(slot, provider_id, model)?)
}

/// 解绑槽位。
pub fn remove_binding(slot: &str) -> Result<(), AdminError> {
    Ok(provider_config::remove_binding(slot)?)
}

/// web 搜索槽（票 03）：配后端 + 可选 key（空 key 不写；key 走凭据库
/// `search/<backend>`，明文永不进 providers.json）。
pub fn save_search(
    backend: &str,
    endpoint: Option<String>,
    secret: Option<String>,
    store: &dyn CredentialStore,
) -> Result<(), AdminError> {
    let backend = backend.trim();
    if backend.is_empty() {
        return Err(AdminError::UnknownProvider(
            "search backend is empty".into(),
        ));
    }
    match backend {
        "brave" | "custom" => {}
        "deepseek" if endpoint.as_deref().is_none_or(|e| e.trim().is_empty()) => {}
        "deepseek" => {
            return Err(AdminError::Providers(
                provider_config::ProvidersError::EmptyField("deepseek endpoint is fixed"),
            ))
        }
        other => return Err(AdminError::UnknownProvider(other.into())),
    }
    // Resolve and validate the custom destination before touching credentials.
    // The UI receives an origin plus an opaque `[stored:...]` reference; treating
    // that display value as a literal URL once wrote the mask to providers.json
    // and silently lost the path/query.  A stale reference or malformed new
    // destination must fail closed while the old route and key remain intact.
    let current_doc = provider_config::load()?;
    let endpoint = if backend == "custom" {
        let previous = current_doc
            .search
            .as_ref()
            .filter(|cfg| cfg.backend == "custom")
            .and_then(|cfg| cfg.endpoint.as_deref());
        let candidate = endpoint
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let resolved = match candidate {
            Some(value) if crate::data_boundary::is_hidden(value) => {
                crate::data_boundary::restore(value, previous, true).map_err(|_| {
                    AdminError::Providers(provider_config::ProvidersError::EmptyField(
                        "custom endpoint stale binding",
                    ))
                })?
            }
            Some(value) => value.to_string(),
            None => previous
                .ok_or(AdminError::Providers(
                    provider_config::ProvidersError::EmptyField("custom endpoint"),
                ))?
                .to_string(),
        };
        let valid = url::Url::parse(&resolved)
            .ok()
            .is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
        if !valid {
            return Err(AdminError::Providers(
                provider_config::ProvidersError::EmptyField("custom endpoint"),
            ));
        }
        Some(resolved)
    } else {
        endpoint.filter(|value| !value.trim().is_empty())
    };
    let next = provider_config::SearchCfg {
        backend: backend.into(),
        endpoint,
    };
    let key = crate::websearch::key_name(backend);
    let old_secret = store.get(&key)?;
    let mut rotated = false;
    if let Some(s) = secret.filter(|s| !s.trim().is_empty()) {
        let write_error = store.set(&key, s.trim()).err();
        let readback = if write_error.is_none() {
            store.get(&key)
        } else {
            Err(crate::credentials::CredError::Store(
                "credential write failed".into(),
            ))
        };
        if write_error.is_none() && matches!(readback, Ok(Some(ref value)) if value == s.trim()) {
            rotated = true;
        } else {
            let original = write_error.or_else(|| match readback {
                Err(error) => Some(error),
                Ok(_) => Some(crate::credentials::CredError::Store(
                    "credential write did not persist".into(),
                )),
            });
            restore_search_secret(store, &key, old_secret.as_deref())?;
            return Err(AdminError::Cred(original.expect("failed credential write")));
        }
    }
    if let Err(error) = provider_config::set_search(Some(next)) {
        if rotated {
            restore_search_secret(store, &key, old_secret.as_deref())?;
        }
        return Err(error.into());
    }
    Ok(())
}

fn restore_search_secret(
    store: &dyn CredentialStore,
    key: &str,
    old_secret: Option<&str>,
) -> Result<(), AdminError> {
    let restored = match old_secret {
        Some(old) => store.set(key, old),
        None => store.delete(key),
    };
    if restored.is_err() {
        return Err(AdminError::CredentialStateUncertain);
    }
    let confirmed = store.get(key);
    let matches_old = match (old_secret, confirmed) {
        (Some(old), Ok(Some(current))) => current == old,
        (None, Ok(None)) => true,
        _ => false,
    };
    if matches_old {
        Ok(())
    } else {
        Err(AdminError::CredentialStateUncertain)
    }
}

/// 摘掉 web 搜索槽（凭据留着——同名后端重配时不必重录 key）。
pub fn remove_search() -> Result<(), AdminError> {
    Ok(provider_config::set_search(None)?)
}

/// 拉取供应商模型目录：GET /models；key 从凭据库现取。设置页「检测并拉取」只调这一次——
/// 失败即 [`AdminError::Catalog`]，原因词与连接检测相同（缺钥匙 = `missing_credential`）。
pub fn fetch_models(
    id: &str,
    store: &dyn CredentialStore,
) -> Result<Vec<provider_config::ModelEntry>, AdminError> {
    let doc = provider_config::load()?;
    let def = doc
        .providers
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| AdminError::UnknownProvider(id.into()))?;
    // 票 25：本机回环端点没钥匙也拉（不带鉴权头）；其他主机仍缺钥匙即拒。
    let auth =
        crate::provider_loopback::decide(store.get(&provider_key_name(&def.id))?, &def.base_url);
    if auth == crate::provider_loopback::Auth::Missing {
        return Err(AdminError::Catalog {
            code: "missing_credential",
            status: None,
        });
    }
    let mut models =
        provider_config::fetch_catalog(def, auth.key()).map_err(|f| AdminError::Catalog {
            code: f.code,
            status: f.status,
        })?;
    for model in &mut models {
        if let Some(meta) = &mut model.native_web_search {
            meta.endpoint = crate::data_boundary::hidden_url(&meta.endpoint);
        }
    }
    Ok(models)
}

/// 票 16：向导优化项目说明用的主对话模型。项目还不存在，不走 Workbench。
/// 主对话 = default 槽（票 13 向导第一步放行的那一条），不是角色槽。
/// 缺绑定、供应商不存在、停用、空模型名、没钥匙（本机回环端点除外，票 25）→ 不发请求。
/// 槽已解析、供应商启用、模型名非空、钥匙非空或回环免钥匙。缺一档就不可用。
/// 回退链只在 `resolve_slot`。起草槽和主对话槽共用这一段，避免两处钥匙检查分叉。
fn ready_binding<'a>(
    doc: &'a provider_config::ProviderDoc,
    store: &dyn CredentialStore,
    slot: &str,
) -> Result<(&'a provider_config::ProviderDef, &'a str), AdminError> {
    let Some(binding) = provider_config::resolve_slot(&doc.slots, slot) else {
        return Err(AdminError::MainChatUnavailable);
    };
    // diagnostic-records：项目还不存在时的回退不记槽位记录——
    // 无项目视图只放宿主记录（规格），写了也读不出来。
    let Some(def) = doc.providers.iter().find(|p| p.id == binding.provider_id) else {
        return Err(AdminError::MainChatUnavailable);
    };
    if !def.enabled || binding.model.trim().is_empty() {
        return Err(AdminError::MainChatUnavailable);
    }
    let key = store.get(&provider_key_name(&def.id))?;
    if crate::provider_loopback::decide(key, &def.base_url)
        == crate::provider_loopback::Auth::Missing
    {
        return Err(AdminError::MainChatUnavailable);
    }
    Ok((def, binding.model.as_str()))
}

/// 起草槽。`resolve_slot` 在槽未绑时落到 default。Jev 不走这里。
pub fn authoring_provider(
    store: Arc<dyn CredentialStore>,
    slot: &str,
) -> Result<Arc<dyn ModelProvider>, AdminError> {
    let doc = provider_config::load()?;
    let (def, model) = ready_binding(&doc, store.as_ref(), slot)?;
    Ok(provider_config::make_provider(def, model, store))
}

pub fn main_chat_provider(
    store: Arc<dyn CredentialStore>,
) -> Result<Arc<dyn ModelProvider>, AdminError> {
    let doc = provider_config::load()?;
    let (def, model) = require_main_chat(&doc, store.as_ref())?;
    Ok(provider_config::make_provider(def, model, store))
}

pub(crate) fn require_main_chat<'a>(
    doc: &'a provider_config::ProviderDoc,
    store: &dyn CredentialStore,
) -> Result<(&'a provider_config::ProviderDef, &'a str), AdminError> {
    // resolve_slot 是回退链的唯一实现。这里问的就是 default 本身。
    ready_binding(doc, store, "default")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::MemoryStore;
    use crate::provider::ProviderKind;
    use crate::provider_config::{ProviderDef, ProviderDoc, SlotBinding};

    fn doc_default(enabled: bool) -> ProviderDoc {
        let mut doc = ProviderDoc::default();
        doc.providers.push(ProviderDef {
            id: "p".into(),
            name: "P".into(),
            kind: ProviderKind::OpenAi,
            // 票 25 起回环地址免钥匙；缺钥匙用例需非回环地址。
            base_url: "https://p.invalid".into(),
            models: vec![],
            enabled,
        });
        doc.slots.insert(
            "default".into(),
            SlotBinding {
                provider_id: "p".into(),
                model: "m".into(),
            },
        );
        doc
    }

    #[test]
    fn main_chat_is_the_default_slot_only() {
        let store = MemoryStore::default();
        store.set("provider/p", "sk").unwrap();
        let ready = doc_default(true);
        let (def, model) = require_main_chat(&ready, &store).unwrap();
        assert_eq!(def.id, "p");
        assert_eq!(model, "m");

        let mut chat_only = doc_default(true);
        chat_only.slots.clear();
        chat_only.slots.insert(
            "chat".into(),
            SlotBinding {
                provider_id: "p".into(),
                model: "m".into(),
            },
        );
        assert!(matches!(
            require_main_chat(&chat_only, &store),
            Err(AdminError::MainChatUnavailable)
        ));
        assert!(matches!(
            require_main_chat(&doc_default(false), &store),
            Err(AdminError::MainChatUnavailable)
        ));
        let bare = MemoryStore::default();
        assert!(matches!(
            require_main_chat(&doc_default(true), &bare),
            Err(AdminError::MainChatUnavailable)
        ));
        // 票 25：本机回环端点没钥匙也算主对话槽可用；形似本机的远端仍不可用。
        let mut local = doc_default(true);
        local.providers[0].base_url = "http://localhost:11434/v1".into();
        assert!(require_main_chat(&local, &bare).is_ok());
        local.providers[0].base_url = "http://localhost.evil.com/v1".into();
        assert!(matches!(
            require_main_chat(&local, &bare),
            Err(AdminError::MainChatUnavailable)
        ));
    }

    struct FailingStore {
        inner: MemoryStore,
        fail_set: bool,
    }

    struct ConfigFaultStore {
        inner: MemoryStore,
        path: std::path::PathBuf,
        fail_after_set: std::sync::Mutex<bool>,
    }

    impl ConfigFaultStore {
        fn new(path: std::path::PathBuf) -> Self {
            Self {
                inner: MemoryStore::default(),
                path,
                fail_after_set: std::sync::Mutex::new(true),
            }
        }
    }

    struct RotationStore {
        inner: MemoryStore,
        fail_after_write: bool,
        fail_readback: bool,
        fail_compensation: bool,
        sets: std::sync::Mutex<usize>,
        gets: std::sync::Mutex<usize>,
    }
    impl RotationStore {
        fn new() -> Self {
            Self {
                inner: MemoryStore::default(),
                fail_after_write: false,
                fail_readback: false,
                fail_compensation: false,
                sets: std::sync::Mutex::new(0),
                gets: std::sync::Mutex::new(0),
            }
        }
    }
    impl CredentialStore for RotationStore {
        fn get(&self, name: &str) -> Result<Option<String>, crate::credentials::CredError> {
            let mut gets = self.gets.lock().unwrap();
            *gets += 1;
            if self.fail_readback && *gets >= 2 {
                return Err(crate::credentials::CredError::Store(
                    "injected readback failure".into(),
                ));
            }
            self.inner.get(name)
        }
        fn set(&self, name: &str, value: &str) -> Result<(), crate::credentials::CredError> {
            let mut sets = self.sets.lock().unwrap();
            *sets += 1;
            self.inner.set(name, value)?;
            if (self.fail_after_write && *sets == 1) || (self.fail_compensation && *sets >= 2) {
                return Err(crate::credentials::CredError::Store(
                    "injected rotation failure".into(),
                ));
            }
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), crate::credentials::CredError> {
            if self.fail_compensation {
                return Err(crate::credentials::CredError::Store(
                    "injected compensation failure".into(),
                ));
            }
            self.inner.delete(name)
        }
    }
    impl CredentialStore for FailingStore {
        fn get(&self, name: &str) -> Result<Option<String>, crate::credentials::CredError> {
            self.inner.get(name)
        }
        fn set(&self, name: &str, value: &str) -> Result<(), crate::credentials::CredError> {
            if self.fail_set {
                return Err(crate::credentials::CredError::Store(
                    "injected set failure".into(),
                ));
            }
            self.inner.set(name, value)
        }
        fn delete(&self, name: &str) -> Result<(), crate::credentials::CredError> {
            self.inner.delete(name)
        }
    }
    impl CredentialStore for ConfigFaultStore {
        fn get(&self, name: &str) -> Result<Option<String>, crate::credentials::CredError> {
            self.inner.get(name)
        }
        fn set(&self, name: &str, value: &str) -> Result<(), crate::credentials::CredError> {
            self.inner.set(name, value)?;
            if name == "search/deepseek" && *self.fail_after_set.lock().unwrap() {
                *self.fail_after_set.lock().unwrap() = false;
                std::fs::remove_file(&self.path)
                    .map_err(|error| crate::credentials::CredError::Store(error.to_string()))?;
                std::fs::create_dir(&self.path)
                    .map_err(|error| crate::credentials::CredError::Store(error.to_string()))?;
            }
            Ok(())
        }
        fn delete(&self, name: &str) -> Result<(), crate::credentials::CredError> {
            self.inner.delete(name)
        }
    }

    #[test]
    fn r02_save_search_secret_failure_keeps_old_route_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let _fixture = crate::provider_config::fixture_path(dir.path().join("providers.json"));
        crate::provider_config::set_search(Some(crate::provider_config::SearchCfg {
            backend: "brave".into(),
            endpoint: None,
        }))
        .unwrap();
        let store = FailingStore {
            inner: MemoryStore::default(),
            fail_set: true,
        };
        let err = save_search("deepseek", None, Some("new-secret".into()), &store).unwrap_err();
        assert!(err.to_string().contains("injected set failure"));
        assert_eq!(
            crate::provider_config::load()
                .unwrap()
                .search
                .unwrap()
                .backend,
            "brave"
        );
    }

    #[test]
    fn r02_save_search_config_failure_rolls_back_rotated_key_and_retry_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let _fixture = crate::provider_config::fixture_path(path.clone());
        crate::provider_config::set_search(Some(crate::provider_config::SearchCfg {
            backend: "brave".into(),
            endpoint: None,
        }))
        .unwrap();
        let store = ConfigFaultStore::new(path.clone());
        store.inner.set("search/brave", "old-secret").unwrap();
        let old_doc = std::fs::read_to_string(&path).unwrap();

        let err = save_search("deepseek", None, Some("new-secret".into()), &store).unwrap_err();
        assert!(
            err.to_string().contains("directory") || err.to_string().contains("Is a directory")
        );
        assert_eq!(
            store.get("search/brave").unwrap().as_deref(),
            Some("old-secret")
        );
        assert_eq!(store.get("search/deepseek").unwrap(), None);

        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, old_doc).unwrap();
        assert_eq!(
            crate::provider_config::load()
                .unwrap()
                .search
                .unwrap()
                .backend,
            "brave"
        );
        save_search("deepseek", None, Some("new-secret".into()), &store).unwrap();
        assert_eq!(
            crate::provider_config::load()
                .unwrap()
                .search
                .unwrap()
                .backend,
            "deepseek"
        );
        assert_eq!(
            store.get("search/deepseek").unwrap().as_deref(),
            Some("new-secret")
        );
    }

    #[test]
    fn r02_rotation_write_error_after_store_write_restores_old_secret() {
        let dir = tempfile::tempdir().unwrap();
        let _fixture = crate::provider_config::fixture_path(dir.path().join("providers.json"));
        crate::provider_config::set_search(Some(crate::provider_config::SearchCfg {
            backend: "deepseek".into(),
            endpoint: None,
        }))
        .unwrap();
        let mut store = RotationStore::new();
        store.inner.set("search/deepseek", "secret-a").unwrap();
        store.fail_after_write = true;
        let err = save_search("deepseek", None, Some("secret-b".into()), &store).unwrap_err();
        assert!(err.to_string().contains("rotation failure"));
        assert_eq!(
            store.inner.get("search/deepseek").unwrap().as_deref(),
            Some("secret-a")
        );
        assert_eq!(
            crate::provider_config::load()
                .unwrap()
                .search
                .unwrap()
                .backend,
            "deepseek"
        );
        assert!(!err.to_string().contains("secret-a") && !err.to_string().contains("secret-b"));
    }

    #[test]
    fn r02_rotation_readback_or_compensation_failure_is_explicitly_uncertain() {
        for (fail_readback, fail_compensation) in [(true, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let _fixture = crate::provider_config::fixture_path(dir.path().join("providers.json"));
            crate::provider_config::set_search(Some(crate::provider_config::SearchCfg {
                backend: "deepseek".into(),
                endpoint: None,
            }))
            .unwrap();
            let mut store = RotationStore::new();
            store.inner.set("search/deepseek", "secret-a").unwrap();
            store.fail_readback = fail_readback;
            store.fail_after_write = fail_compensation;
            store.fail_compensation = fail_compensation;
            let err = save_search("deepseek", None, Some("secret-b".into()), &store).unwrap_err();
            assert!(err.to_string().contains("could not be confirmed"));
            assert!(err.to_string().find("secret-a").is_none());
            assert!(err.to_string().find("secret-b").is_none());
            assert_eq!(
                crate::provider_config::load()
                    .unwrap()
                    .search
                    .unwrap()
                    .backend,
                "deepseek"
            );
            // The compensation-failure branch intentionally does not claim
            // which value won; the explicit uncertainty error is the contract.
            assert!(matches!(
                store.inner.get("search/deepseek").unwrap().as_deref(),
                Some("secret-a") | Some("secret-b")
            ));
        }
    }

    #[test]
    fn r02_remove_search_list_retains_backend_key_presence_for_blank_reconfigure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let _fixture = crate::provider_config::fixture_path(path);
        let store = MemoryStore::default();
        store.set("search/deepseek", "deepseek-secret").unwrap();
        store.set("search/brave", "brave-secret").unwrap();
        save_search("deepseek", None, None, &store).unwrap();

        remove_search().unwrap();
        let removed = list(&store).unwrap();
        assert!(removed.search.is_none());
        let retained = removed.search_key_set_by_backend.as_ref().unwrap();
        assert_eq!(retained.get("deepseek"), Some(&true));
        assert_eq!(retained.get("brave"), Some(&true));
        assert_eq!(retained.get("custom"), Some(&false));
        assert!(!serde_json::to_string(&removed)
            .unwrap()
            .contains("deepseek-secret"));

        // Blank secret reuses the retained DeepSeek key; no other backend key
        // is copied and no network validation is performed by save_search.
        save_search("deepseek", None, None, &store).unwrap();
        let restored = list(&store).unwrap();
        assert_eq!(restored.search.unwrap().backend, "deepseek");
        assert_eq!(restored.search_key_set, Some(true));
        assert_eq!(
            store.get("search/deepseek").unwrap().as_deref(),
            Some("deepseek-secret")
        );
        assert_eq!(
            store.get("search/brave").unwrap().as_deref(),
            Some("brave-secret")
        );

        save_search(
            "custom",
            Some("https://user:SECRET@custom.example/private?token=SECRET".into()),
            None,
            &store,
        )
        .unwrap();
        let custom = list(&store).unwrap();
        assert_eq!(custom.search_key_required, Some(false));
        assert_eq!(custom.search_key_set, Some(false));
        assert!(!serde_json::to_string(&custom).unwrap().contains("SECRET"));
    }

    #[test]
    fn r02_custom_masked_endpoint_roundtrip_and_invalid_inputs_preserve_old_route() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let _fixture = crate::provider_config::fixture_path(path);
        let store = MemoryStore::default();
        let original = "https://user:old-secret@custom.example/private/path?token=old-secret";
        save_search(
            "custom",
            Some(original.into()),
            Some("old-key".into()),
            &store,
        )
        .unwrap();

        let listed = list(&store).unwrap();
        let masked = listed.search.as_ref().unwrap().endpoint.clone().unwrap();
        assert!(masked.starts_with("https://custom.example"));
        assert!(!masked.contains("/private/path"));
        assert!(!masked.contains("token=old-secret"));
        assert!(!masked.contains("old-secret"));

        // Sending the read view back must restore the exact stored endpoint;
        // rotating the key must not alter its path/query or write the mask.
        save_search(
            "custom",
            Some(masked.clone()),
            Some("rotated-key".into()),
            &store,
        )
        .unwrap();
        let saved = crate::provider_config::load().unwrap().search.unwrap();
        assert_eq!(saved.endpoint.as_deref(), Some(original));
        assert_eq!(
            store.get("search/custom").unwrap().as_deref(),
            Some("rotated-key")
        );
        save_search("custom", Some(masked.clone()), None, &store).unwrap();
        assert_eq!(
            crate::provider_config::load()
                .unwrap()
                .search
                .unwrap()
                .endpoint
                .as_deref(),
            Some(original)
        );
        assert_eq!(
            store.get("search/custom").unwrap().as_deref(),
            Some("rotated-key")
        );

        // A second writer may legally move the same-origin custom destination
        // while this page is open.  The old page must not be allowed to submit
        // its A marker to B: origin-only comparison would miss the path/query
        // change and could silently route the preserved key to the wrong URL.
        let route_b = "https://user:new-secret@custom.example/other/path?query=new-secret";
        save_search("custom", Some(route_b.into()), None, &store).unwrap();
        let stale = save_search("custom", Some(masked.clone()), None, &store).unwrap_err();
        assert!(stale.to_string().contains("stale") || stale.to_string().contains("reload"));
        let after_stale = crate::provider_config::load().unwrap().search.unwrap();
        assert_eq!(after_stale.endpoint.as_deref(), Some(route_b));
        assert_eq!(
            store.get("search/custom").unwrap().as_deref(),
            Some("rotated-key")
        );

        // The current B marker and a blank key are still valid: the existing
        // destination and credential are retained without exposing either.
        let current_masked = list(&store).unwrap().search.unwrap().endpoint.unwrap();
        save_search("custom", Some(current_masked), None, &store).unwrap();
        assert_eq!(
            crate::provider_config::load()
                .unwrap()
                .search
                .unwrap()
                .endpoint
                .as_deref(),
            Some(route_b)
        );
        assert_eq!(
            store.get("search/custom").unwrap().as_deref(),
            Some("rotated-key")
        );

        for invalid in [
            "https://custom.example [stored:unavailable]",
            "file:///tmp/search",
            "http://",
        ] {
            assert!(save_search("custom", Some(invalid.into()), None, &store).is_err());
            let unchanged = crate::provider_config::load().unwrap().search.unwrap();
            assert_eq!(unchanged.endpoint.as_deref(), Some(route_b));
            assert_eq!(
                store.get("search/custom").unwrap().as_deref(),
                Some("rotated-key")
            );
        }

        // A new custom slot still needs an address, while an existing custom
        // slot may leave the field blank to retain its stored destination.
        remove_search().unwrap();
        assert!(save_search("custom", None, None, &store).is_err());
        assert!(crate::provider_config::load().unwrap().search.is_none());
    }
}
