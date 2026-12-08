//! 实际搜索路由统一解析与冻结绑定（R01 / ADR 0095 / 方案 S1）。
//!
//! 解决旧实现按 `caps.web` 各自猜测导致的缺口：非 Anthropic 槽标了 `web` 时
//! 本地 `web_search` 被隐藏和拒绝、而传输层又不注入原生工具。
//!
//! 契约：
//! - 每次实际模型请求生成前统一解析一份不可变 `SearchRoute`（Native | Local | Unavailable）。
//! - 工具展示（`Registry::defs_for_ctx`）、原生注入（`HttpProvider`）、本地执行
//!   （`WebSearch::exec`）和恢复（`turn` / `model_recovery` / `resume_action`）全部消费同一绑定。
//! - 绑定只存安全 origin（`data_boundary::endpoint`）与摘要，永不含密钥、查询正文或含令牌的原始 URL。
//! - 判定偏 fail-closed：无法证明原生支持或发生配置/准入变化时宁可回落 Local/Unavailable
//!   或报 stale，绝不静默切换后端或绕过撤权。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

use crate::db::Db;
use crate::provider::{ModelProvider, ProviderKind};
use crate::provider_config::{self, ModelEntry, NativeWebSearchSupport, ProviderDef, ProviderDoc};
use crate::tools::ToolContext;
use crate::websearch::SearchBackend;

pub const ANTHROPIC_WEB_SEARCH_TOOL_VERSION: &str = "web_search_20250305";
pub const ANTHROPIC_WEB_SEARCH_MAX_USES: u64 = 5;

fn sha256_hex(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update((p.len() as u64).to_le_bytes());
        hasher.update(p.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn endpoint_digest(protocol: &ProviderKind, base_url: &str) -> String {
    let req_url = crate::provider_url::request_url(protocol, base_url);
    sha256_hex(&["model-endpoint-v1", protocol_label(protocol), &req_url])
}

pub(crate) fn search_endpoint_digest(backend: &str, endpoint: &str) -> String {
    sha256_hex(&["search-endpoint-v1", backend, endpoint])
}

fn protocol_label(kind: &ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::OpenAi => "openai",
        ProviderKind::Jev => "jev",
    }
}

/// 物理 HTTP 供应商身份（不含密钥与原始路径令牌）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRouteIdentity {
    pub provider_id: Option<String>,
    pub protocol: ProviderKind,
    pub endpoint_origin: Option<String>,
    pub endpoint_digest: String,
    pub model: String,
}

impl ProviderRouteIdentity {
    pub fn from_http(
        provider_id: Option<String>,
        protocol: ProviderKind,
        base_url: &str,
        model: &str,
    ) -> Self {
        let req_url = crate::provider_url::request_url(&protocol, base_url);
        Self {
            provider_id,
            endpoint_origin: crate::data_boundary::endpoint(&req_url),
            endpoint_digest: endpoint_digest(&protocol, base_url),
            protocol,
            model: model.to_string(),
        }
    }
}

/// 模型槽与物理目标绑定（供三态共享，保证任何 provider/model/protocol/endpoint 变更都能判 stale）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTargetBinding {
    pub requested_slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_slot: Option<String>,
    pub fell_back_to_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Digest of the live `providers.json` slot binding (if bound), so concurrent
    /// slot mutations flip staleness even when both old and new providers share a protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_config_digest: Option<String>,
}

impl ModelTargetBinding {
    fn digest_parts(&self) -> Vec<String> {
        vec![
            self.requested_slot.clone(),
            self.resolved_slot.clone().unwrap_or_default(),
            self.fell_back_to_default.to_string(),
            self.provider_id.clone().unwrap_or_default(),
            self.protocol
                .as_ref()
                .map(protocol_label)
                .unwrap_or_default()
                .to_string(),
            self.endpoint_digest.clone().unwrap_or_default(),
            self.model.clone().unwrap_or_default(),
            self.slot_config_digest.clone().unwrap_or_default(),
        ]
    }
}

/// 原生服务端搜索能力判定结果（与目录提示 `caps` 分开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeSearchStatus {
    Supported,
    SlotUnbound,
    ProviderDisabled,
    ProtocolUnsupported,
    ExplicitlyUnsupported,
    CatalogRefreshRequired,
    CustomEndpointUnproven,
    SubagentRestricted,
    AdmissionDenied,
    ProviderIdentityMismatch,
}

impl NativeSearchStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::SlotUnbound => "slot_unbound",
            Self::ProviderDisabled => "provider_disabled",
            Self::ProtocolUnsupported => "protocol_unsupported",
            Self::ExplicitlyUnsupported => "explicitly_unsupported",
            Self::CatalogRefreshRequired => "catalog_refresh_required",
            Self::CustomEndpointUnproven => "custom_endpoint_unproven",
            Self::SubagentRestricted => "subagent_restricted",
            Self::AdmissionDenied => "admission_denied",
            Self::ProviderIdentityMismatch => "provider_identity_mismatch",
        }
    }
}

/// 本地独立搜索槽判定结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LocalSearchStatus {
    Ready {
        backend: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_origin: Option<String>,
        endpoint_digest: String,
    },
    Unconfigured,
    MissingCredential {
        backend: String,
    },
    CredentialStoreError {
        backend: String,
    },
    MissingEndpoint {
        backend: String,
    },
    UnknownBackend {
        backend: String,
    },
}

impl LocalSearchStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ready { .. } => "ready",
            Self::Unconfigured => "unconfigured",
            Self::MissingCredential { .. } => "missing_credential",
            Self::CredentialStoreError { .. } => "credential_store_error",
            Self::MissingEndpoint { .. } => "missing_endpoint",
            Self::UnknownBackend { .. } => "unknown_backend",
        }
    }
}

/// 路由不可用时的主原因码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchUnavailableReason {
    LocalUnconfigured,
    LocalMissingCredential,
    LocalCredentialError,
    LocalMissingEndpoint,
    LocalUnknownBackend,
    CatalogRefreshRequired,
    NativeExplicitlyUnsupported,
    CustomEndpointUnproven,
    ProtocolUnsupported,
    SubagentRestricted,
    AdmissionDenied,
    SlotUnbound,
}

impl SearchUnavailableReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalUnconfigured => "local_unconfigured",
            Self::LocalMissingCredential => "local_missing_credential",
            Self::LocalCredentialError => "local_credential_error",
            Self::LocalMissingEndpoint => "local_missing_endpoint",
            Self::LocalUnknownBackend => "local_unknown_backend",
            Self::CatalogRefreshRequired => "catalog_refresh_required",
            Self::NativeExplicitlyUnsupported => "native_explicitly_unsupported",
            Self::CustomEndpointUnproven => "custom_endpoint_unproven",
            Self::ProtocolUnsupported => "protocol_unsupported",
            Self::SubagentRestricted => "subagent_restricted",
            Self::AdmissionDenied => "admission_denied",
            Self::SlotUnbound => "slot_unbound",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeSearchBinding {
    pub target: ModelTargetBinding,
    pub tool_version: String,
    pub config_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSearchBinding {
    pub target: ModelTargetBinding,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_endpoint_origin: Option<String>,
    pub search_endpoint_digest: String,
    pub native_status: NativeSearchStatus,
    pub config_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchUnavailable {
    pub target: ModelTargetBinding,
    pub native_status: NativeSearchStatus,
    pub local_status: LocalSearchStatus,
    pub reason: SearchUnavailableReason,
    pub config_digest: String,
}

impl SearchUnavailable {
    pub fn explanation(&self) -> &'static str {
        match self.reason {
            SearchUnavailableReason::LocalMissingCredential => {
                "local search backend is configured but its API key is missing"
            }
            SearchUnavailableReason::LocalCredentialError => {
                "local search credential could not be read from the credential store"
            }
            SearchUnavailableReason::LocalMissingEndpoint => {
                "custom local search backend is missing a valid HTTP(S) endpoint"
            }
            SearchUnavailableReason::LocalUnknownBackend => {
                "configured local search backend is unrecognized"
            }
            SearchUnavailableReason::CatalogRefreshRequired => {
                "native search capability is unverified; refresh the model catalog or configure a local search backend"
            }
            SearchUnavailableReason::NativeExplicitlyUnsupported => {
                "model catalog marks native web search unsupported and no local search backend is configured"
            }
            SearchUnavailableReason::CustomEndpointUnproven => {
                "custom endpoint has no proven native web search contract and no local search backend is configured"
            }
            SearchUnavailableReason::ProtocolUnsupported => {
                "current provider protocol has no native web search executor and no local search backend is configured"
            }
            SearchUnavailableReason::SubagentRestricted => {
                "subagent cannot use provider native search and no local search backend is configured"
            }
            SearchUnavailableReason::AdmissionDenied => {
                "native web search is blocked by project deny rule and no local search backend is configured"
            }
            SearchUnavailableReason::SlotUnbound => {
                "model slot is unbound and no local search backend is configured"
            }
            SearchUnavailableReason::LocalUnconfigured => {
                "no native or local web search backend is available"
            }
        }
    }
}

/// 每次实际模型请求的不可变搜索路由（R01 / ADR 0095）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "route", rename_all = "snake_case")]
pub enum SearchRoute {
    Native(NativeSearchBinding),
    Local(LocalSearchBinding),
    Unavailable(SearchUnavailable),
}

impl SearchRoute {
    pub fn exposes_local_tool(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    pub fn injects_native_tool(&self) -> bool {
        matches!(self, Self::Native(_))
    }

    pub fn allows_local_exec(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    pub fn matches_current(&self, current: &Self) -> bool {
        self == current
    }

    pub fn target(&self) -> &ModelTargetBinding {
        match self {
            Self::Native(b) => &b.target,
            Self::Local(b) => &b.target,
            Self::Unavailable(u) => &u.target,
        }
    }

    /// 传输层复核：实际执行的 `HttpProvider` 必须与冻结目标一致，防止切换供应商/模型/端点后重放旧请求。
    pub fn matches_provider_identity(&self, id: &ProviderRouteIdentity) -> bool {
        let target = self.target();
        match self {
            Self::Native(b) => {
                id.protocol == ProviderKind::Anthropic
                    && b.tool_version == ANTHROPIC_WEB_SEARCH_TOOL_VERSION
                    && target.protocol.as_ref() == Some(&id.protocol)
                    && target.endpoint_digest.as_deref() == Some(id.endpoint_digest.as_str())
                    && target.model.as_deref() == Some(id.model.as_str())
            }
            Self::Local(_) | Self::Unavailable(_) => {
                target.protocol.as_ref().is_none_or(|p| *p == id.protocol)
                    && target
                        .endpoint_digest
                        .as_deref()
                        .is_none_or(|d| d == id.endpoint_digest)
                    && target.model.as_deref().is_none_or(|m| m == id.model)
            }
        }
    }

    /// 放进首条用户消息 `context.search` 的能力说明（不含密钥/原始 URL/查询词）。
    pub fn model_capability_note(&self) -> Value {
        match self {
            Self::Native(b) => json!({
                "route": "native",
                "available": true,
                "tool": "web_search",
                "tool_version": b.tool_version,
                "fell_back_to_default": b.target.fell_back_to_default,
            }),
            Self::Local(b) => json!({
                "route": "local",
                "available": true,
                "tool": "web_search",
                "backend": b.backend,
                "native_status": b.native_status.as_str(),
                "fell_back_to_default": b.target.fell_back_to_default,
            }),
            Self::Unavailable(u) => json!({
                "route": "unavailable",
                "available": false,
                "reason": u.reason.as_str(),
                "native_status": u.native_status.as_str(),
                "local_status": u.local_status.as_str(),
                "fell_back_to_default": u.target.fell_back_to_default,
                "explanation": u.explanation(),
            }),
        }
    }

    /// 放进 `request_envelope.params.search_route` 的安全摘要（不含密钥/原始路径令牌）。
    pub fn envelope_summary(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// 写进 `diag::note` 的原因串（仅含路由类型/后端/原因码，不含查询或密钥）。
    pub fn diag_reason(&self) -> String {
        match self {
            Self::Native(b) => {
                if b.target.fell_back_to_default {
                    format!("native:{}:default_fallback", b.tool_version)
                } else {
                    format!("native:{}", b.tool_version)
                }
            }
            Self::Local(b) => format!("local:{}:{}", b.backend, b.native_status.as_str()),
            Self::Unavailable(u) => format!(
                "unavailable:{}:{}:{}",
                u.reason.as_str(),
                u.native_status.as_str(),
                u.local_status.as_str()
            ),
        }
    }
}

/// 仅官方 `https://api.anthropic.com` 允许凭官方 `/v1/models` 的 `supported: true` 直接对应 `web_search_20250305`。
pub fn is_official_anthropic_endpoint(request_url: &str) -> bool {
    url::Url::parse(request_url)
        .ok()
        .is_some_and(|u| u.scheme() == "https" && u.host_str() == Some("api.anthropic.com"))
}

/// 判定单个模型槽是否具备可执行原生服务端搜索（纯函数，供 proptest 直接钉不变量）。
///
/// 代价模型（fail-closed）：假阴性只导致回落已配置本地搜索或提示刷新目录；
/// 假阳性会在不支持的端点发送非法工具、或绕过子代理/项目拒绝边界。偏向拒绝。
pub fn evaluate_native_support(
    provider: &ProviderDef,
    model_entry: Option<&ModelEntry>,
    is_subagent: bool,
    native_denied_by_rule: bool,
) -> NativeSearchStatus {
    // 子代理必须受子注册表与摘要输出边界及 permissions 审批模式约束，绝不继承父 Native 路由。
    if is_subagent {
        return NativeSearchStatus::SubagentRestricted;
    }
    if native_denied_by_rule {
        return NativeSearchStatus::AdmissionDenied;
    }
    if provider.kind != ProviderKind::Anthropic {
        return NativeSearchStatus::ProtocolUnsupported;
    }
    if !provider.enabled {
        return NativeSearchStatus::ProviderDisabled;
    }
    let req_url = crate::provider_url::request_url(&provider.kind, &provider.base_url);
    let official = is_official_anthropic_endpoint(&req_url);
    let Some(meta) = model_entry.and_then(|m| m.native_web_search.as_ref()) else {
        // 旧条目仅有推断 caps.web 而无目录证据时按未知，不得升级为支持事实。
        return if official {
            NativeSearchStatus::CatalogRefreshRequired
        } else {
            NativeSearchStatus::CustomEndpointUnproven
        };
    };
    if meta.protocol != provider.kind || meta.endpoint != req_url {
        return if official {
            NativeSearchStatus::CatalogRefreshRequired
        } else {
            NativeSearchStatus::CustomEndpointUnproven
        };
    }
    match meta.support {
        NativeWebSearchSupport::Unsupported => NativeSearchStatus::ExplicitlyUnsupported,
        NativeWebSearchSupport::Unknown => {
            if official {
                NativeSearchStatus::CatalogRefreshRequired
            } else {
                NativeSearchStatus::CustomEndpointUnproven
            }
        }
        NativeWebSearchSupport::Supported => {
            if official {
                if meta
                    .tool_version
                    .as_deref()
                    .is_none_or(|v| v == ANTHROPIC_WEB_SEARCH_TOOL_VERSION)
                {
                    NativeSearchStatus::Supported
                } else {
                    NativeSearchStatus::CustomEndpointUnproven
                }
            } else if meta.tool_version.as_deref() == Some(ANTHROPIC_WEB_SEARCH_TOOL_VERSION) {
                // S1：自定义端点必须同时具备适配器认可的工具契约及对应模型元数据。
                NativeSearchStatus::Supported
            } else {
                NativeSearchStatus::CustomEndpointUnproven
            }
        }
    }
}

/// S1 路由表纯判定函数。
pub fn evaluate_route(
    target: ModelTargetBinding,
    native_status: NativeSearchStatus,
    local_status: LocalSearchStatus,
) -> SearchRoute {
    let target_parts = target.digest_parts();
    if native_status == NativeSearchStatus::Supported {
        let mut refs: Vec<&str> = vec!["native", ANTHROPIC_WEB_SEARCH_TOOL_VERSION];
        refs.extend(target_parts.iter().map(String::as_str));
        let config_digest = sha256_hex(&refs);
        return SearchRoute::Native(NativeSearchBinding {
            target,
            tool_version: ANTHROPIC_WEB_SEARCH_TOOL_VERSION.into(),
            config_digest,
        });
    }
    if let LocalSearchStatus::Ready {
        backend,
        endpoint_origin,
        endpoint_digest,
    } = local_status
    {
        let mut refs: Vec<&str> = vec!["local", &backend, &endpoint_digest, native_status.as_str()];
        refs.extend(target_parts.iter().map(String::as_str));
        let config_digest = sha256_hex(&refs);
        return SearchRoute::Local(LocalSearchBinding {
            target,
            backend,
            search_endpoint_origin: endpoint_origin,
            search_endpoint_digest: endpoint_digest,
            native_status,
            config_digest,
        });
    }
    let reason = match &local_status {
        LocalSearchStatus::MissingCredential { .. } => {
            SearchUnavailableReason::LocalMissingCredential
        }
        LocalSearchStatus::CredentialStoreError { .. } => {
            SearchUnavailableReason::LocalCredentialError
        }
        LocalSearchStatus::MissingEndpoint { .. } => SearchUnavailableReason::LocalMissingEndpoint,
        LocalSearchStatus::UnknownBackend { .. } => SearchUnavailableReason::LocalUnknownBackend,
        LocalSearchStatus::Unconfigured => match native_status {
            NativeSearchStatus::CatalogRefreshRequired => {
                SearchUnavailableReason::CatalogRefreshRequired
            }
            NativeSearchStatus::ExplicitlyUnsupported => {
                SearchUnavailableReason::NativeExplicitlyUnsupported
            }
            NativeSearchStatus::CustomEndpointUnproven => {
                SearchUnavailableReason::CustomEndpointUnproven
            }
            NativeSearchStatus::ProtocolUnsupported => SearchUnavailableReason::ProtocolUnsupported,
            NativeSearchStatus::SubagentRestricted => SearchUnavailableReason::SubagentRestricted,
            NativeSearchStatus::AdmissionDenied => SearchUnavailableReason::AdmissionDenied,
            NativeSearchStatus::SlotUnbound
            | NativeSearchStatus::ProviderDisabled
            | NativeSearchStatus::ProviderIdentityMismatch => SearchUnavailableReason::SlotUnbound,
            NativeSearchStatus::Supported => SearchUnavailableReason::LocalUnconfigured,
        },
        LocalSearchStatus::Ready { .. } => unreachable!("handled above"),
    };
    let mut refs: Vec<&str> = vec![
        "unavailable",
        reason.as_str(),
        native_status.as_str(),
        local_status.as_str(),
    ];
    refs.extend(target_parts.iter().map(String::as_str));
    let config_digest = sha256_hex(&refs);
    SearchRoute::Unavailable(SearchUnavailable {
        target,
        native_status,
        local_status,
        reason,
        config_digest,
    })
}

fn slot_binding_digest(doc: &ProviderDoc, b: &provider_config::SlotBinding) -> String {
    let def = doc.providers.iter().find(|p| p.id == b.provider_id);
    let kind = def.map(|p| protocol_label(&p.kind)).unwrap_or("missing");
    let req_url = def
        .map(|p| crate::provider_url::request_url(&p.kind, &p.base_url))
        .unwrap_or_default();
    let enabled = def
        .map(|p| if p.enabled { "enabled" } else { "disabled" })
        .unwrap_or("missing");
    sha256_hex(&[
        "slot-config-v1",
        &b.provider_id,
        &b.model,
        kind,
        &req_url,
        enabled,
    ])
}

fn resolve_target_and_native(
    doc: &ProviderDoc,
    provider_identity: Option<&ProviderRouteIdentity>,
    slot_name: &str,
    is_subagent: bool,
    native_denied_by_rule: bool,
) -> (ModelTargetBinding, NativeSearchStatus) {
    let fell_back = provider_config::fell_back_to_default(&doc.slots, slot_name);
    let resolved_slot_name = if doc.slots.contains_key(slot_name) {
        Some(slot_name.to_string())
    } else if fell_back {
        Some("default".to_string())
    } else {
        None
    };
    let binding = provider_config::resolve_slot(&doc.slots, slot_name);
    let slot_cfg_digest = binding.map(|b| slot_binding_digest(doc, b));

    match (provider_identity, binding) {
        (Some(id), Some(b)) => {
            let matched_def = doc.providers.iter().find(|p| p.id == b.provider_id);
            let same_physical = matched_def.is_some_and(|p| {
                p.kind == id.protocol
                    && endpoint_digest(&p.kind, &p.base_url) == id.endpoint_digest
                    && b.model == id.model
            });
            let target = ModelTargetBinding {
                requested_slot: slot_name.to_string(),
                resolved_slot: resolved_slot_name,
                fell_back_to_default: fell_back,
                provider_id: id
                    .provider_id
                    .clone()
                    .or_else(|| Some(b.provider_id.clone())),
                protocol: Some(id.protocol.clone()),
                endpoint_origin: id.endpoint_origin.clone(),
                endpoint_digest: Some(id.endpoint_digest.clone()),
                model: Some(id.model.clone()),
                slot_config_digest: slot_cfg_digest,
            };
            if same_physical {
                let def = matched_def.unwrap();
                let entry = def.models.iter().find(|m| m.id == b.model);
                let status =
                    evaluate_native_support(def, entry, is_subagent, native_denied_by_rule);
                (target, status)
            } else {
                let status = if is_subagent {
                    NativeSearchStatus::SubagentRestricted
                } else if native_denied_by_rule {
                    NativeSearchStatus::AdmissionDenied
                } else {
                    NativeSearchStatus::ProviderIdentityMismatch
                };
                (target, status)
            }
        }
        (Some(id), None) => {
            let matched_def = id
                .provider_id
                .as_deref()
                .and_then(|pid| doc.providers.iter().find(|p| p.id == pid))
                .filter(|p| {
                    p.kind == id.protocol
                        && endpoint_digest(&p.kind, &p.base_url) == id.endpoint_digest
                });
            let target = ModelTargetBinding {
                requested_slot: slot_name.to_string(),
                resolved_slot: None,
                fell_back_to_default: false,
                provider_id: id.provider_id.clone(),
                protocol: Some(id.protocol.clone()),
                endpoint_origin: id.endpoint_origin.clone(),
                endpoint_digest: Some(id.endpoint_digest.clone()),
                model: Some(id.model.clone()),
                slot_config_digest: None,
            };
            let status = if let Some(def) = matched_def {
                let entry = def.models.iter().find(|m| m.id == id.model);
                evaluate_native_support(def, entry, is_subagent, native_denied_by_rule)
            } else if is_subagent {
                NativeSearchStatus::SubagentRestricted
            } else if native_denied_by_rule {
                NativeSearchStatus::AdmissionDenied
            } else if id.protocol != ProviderKind::Anthropic {
                NativeSearchStatus::ProtocolUnsupported
            } else {
                NativeSearchStatus::CustomEndpointUnproven
            };
            (target, status)
        }
        (None, Some(b)) => {
            let def = doc.providers.iter().find(|p| p.id == b.provider_id);
            let target = ModelTargetBinding {
                requested_slot: slot_name.to_string(),
                resolved_slot: resolved_slot_name,
                fell_back_to_default: fell_back,
                provider_id: Some(b.provider_id.clone()),
                protocol: def.map(|p| p.kind.clone()),
                endpoint_origin: def.and_then(|p| {
                    crate::data_boundary::endpoint(&crate::provider_url::request_url(
                        &p.kind,
                        &p.base_url,
                    ))
                }),
                endpoint_digest: def.map(|p| endpoint_digest(&p.kind, &p.base_url)),
                model: Some(b.model.clone()),
                slot_config_digest: slot_cfg_digest,
            };
            let status = match def {
                Some(p) => {
                    let entry = p.models.iter().find(|m| m.id == b.model);
                    evaluate_native_support(p, entry, is_subagent, native_denied_by_rule)
                }
                None => NativeSearchStatus::SlotUnbound,
            };
            (target, status)
        }
        (None, None) => (
            ModelTargetBinding {
                requested_slot: slot_name.to_string(),
                resolved_slot: None,
                fell_back_to_default: false,
                provider_id: None,
                protocol: None,
                endpoint_origin: None,
                endpoint_digest: None,
                model: None,
                slot_config_digest: None,
            },
            if is_subagent {
                NativeSearchStatus::SubagentRestricted
            } else if native_denied_by_rule {
                NativeSearchStatus::AdmissionDenied
            } else {
                NativeSearchStatus::SlotUnbound
            },
        ),
    }
}

/// 回合/恢复入口统一解析当前 `SearchRoute` 与对应本地 `SearchBackend`（仅 Local 路由返回后端）。
pub(crate) fn resolve_for_turn(
    db: &Db,
    ctx: &ToolContext,
    provider: &dyn ModelProvider,
    slot_name: &str,
) -> (SearchRoute, Option<Arc<dyn SearchBackend>>) {
    let doc = provider_config::load().ok().unwrap_or_default();
    let is_subagent = ctx.subagent.is_some();
    let native_denied = crate::permissions::native_web_search_denied(db, ctx).unwrap_or(true);
    let provider_id = provider.route_identity();
    let (target, native_status) = resolve_target_and_native(
        &doc,
        provider_id.as_ref(),
        slot_name,
        is_subagent,
        native_denied,
    );
    let (local_status, local_backend) = resolve_local_for_ctx(&doc, ctx);
    let route = evaluate_route(target, native_status, local_status);
    let bound_backend = if matches!(route, SearchRoute::Local(_)) {
        local_backend
    } else {
        None
    };
    (route, bound_backend)
}

/// 工具恢复路径（无活跃 `ModelProvider` 时也支持用 `Option<&dyn ModelProvider>` 核对当前实时路由）。
pub(crate) fn resolve_for_action_resume(
    db: &Db,
    ctx: &ToolContext,
    provider: Option<&dyn ModelProvider>,
    slot_name: &str,
) -> (SearchRoute, Option<Arc<dyn SearchBackend>>) {
    let doc = provider_config::load().ok().unwrap_or_default();
    let is_subagent = ctx.subagent.is_some();
    let native_denied = crate::permissions::native_web_search_denied(db, ctx).unwrap_or(true);
    let provider_id = provider.and_then(|p| p.route_identity());
    let (target, native_status) = resolve_target_and_native(
        &doc,
        provider_id.as_ref(),
        slot_name,
        is_subagent,
        native_denied,
    );
    let (local_status, local_backend) = resolve_local_for_ctx(&doc, ctx);
    let route = evaluate_route(target, native_status, local_status);
    let bound_backend = if matches!(route, SearchRoute::Local(_)) {
        local_backend
    } else {
        None
    };
    (route, bound_backend)
}

fn resolve_local_for_ctx(
    doc: &ProviderDoc,
    ctx: &ToolContext,
) -> (LocalSearchStatus, Option<Arc<dyn SearchBackend>>) {
    // Explicit test override (`wb.websearch = Some(stub)` or direct `ToolContext { websearch: Some(...) }`)
    if ctx.websearch_override {
        if let Some(backend) = ctx.websearch.clone() {
            let name = backend.name().to_string();
            let digest = search_endpoint_digest(&name, &format!("injected:{name}"));
            return (
                LocalSearchStatus::Ready {
                    backend: name,
                    endpoint_origin: None,
                    endpoint_digest: digest,
                },
                Some(backend),
            );
        }
    }
    if let Some(access) = &ctx.search_access {
        return access.probe_local(doc.search.as_ref());
    }
    if let Some(backend) = ctx.websearch.clone() {
        let name = backend.name().to_string();
        let digest = search_endpoint_digest(&name, &format!("injected:{name}"));
        return (
            LocalSearchStatus::Ready {
                backend: name,
                endpoint_origin: None,
                endpoint_digest: digest,
            },
            Some(backend),
        );
    }
    (LocalSearchStatus::Unconfigured, None)
}

/// 供 `HttpProvider::server_tools(&self, model_slot)` 复用同一份能力判定（不再盲读 `caps.web`）。
pub(crate) fn native_server_tools_for_provider(
    id: Option<&ProviderRouteIdentity>,
    model_slot: &str,
) -> Vec<Value> {
    let Some(id) = id else {
        return vec![];
    };
    if id.protocol != ProviderKind::Anthropic {
        return vec![];
    }
    let Ok(doc) = provider_config::load() else {
        return vec![];
    };
    let (_, status) = resolve_target_and_native(&doc, Some(id), model_slot, false, false);
    if status == NativeSearchStatus::Supported {
        vec![json!({
            "type": ANTHROPIC_WEB_SEARCH_TOOL_VERSION,
            "name": "web_search",
            "max_uses": ANTHROPIC_WEB_SEARCH_MAX_USES,
        })]
    } else {
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::{CredentialStore, MemoryStore};
    use crate::provider_config::{
        CatalogFetchContext, ModelEntry, NativeWebSearchMeta, ProviderDef, SearchCfg, SlotBinding,
    };
    use proptest::prelude::*;

    fn official_anthropic_def(models: Vec<ModelEntry>) -> ProviderDef {
        ProviderDef {
            id: "anth".into(),
            name: "Anthropic".into(),
            kind: ProviderKind::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            models,
            enabled: true,
        }
    }

    fn custom_anthropic_def(base_url: &str, models: Vec<ModelEntry>) -> ProviderDef {
        ProviderDef {
            id: "anth-custom".into(),
            name: "Custom Anthropic".into(),
            kind: ProviderKind::Anthropic,
            base_url: base_url.into(),
            models,
            enabled: true,
        }
    }

    fn openai_def(models: Vec<ModelEntry>) -> ProviderDef {
        ProviderDef {
            id: "openrouter".into(),
            name: "OpenRouter".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://openrouter.ai/api/v1".into(),
            models,
            enabled: true,
        }
    }

    fn ready_local(backend: &str) -> LocalSearchStatus {
        LocalSearchStatus::Ready {
            backend: backend.into(),
            endpoint_origin: Some("https://api.search.brave.com".into()),
            endpoint_digest: search_endpoint_digest(backend, crate::websearch::BRAVE_ENDPOINT),
        }
    }

    fn sample_target(slot: &str, protocol: ProviderKind, model: &str) -> ModelTargetBinding {
        ModelTargetBinding {
            requested_slot: slot.into(),
            resolved_slot: Some(slot.into()),
            fell_back_to_default: false,
            provider_id: Some("p".into()),
            protocol: Some(protocol.clone()),
            endpoint_origin: Some("https://example.test".into()),
            endpoint_digest: Some(endpoint_digest(&protocol, "https://example.test")),
            model: Some(model.into()),
            slot_config_digest: None,
        }
    }

    /// R01 回归（修改前失败用例）：OpenAI 兼容槽绑了名称含 `claude` / `caps: ["web"]` 的模型，
    /// 同时配置了本地搜索槽时，必须路由到 `Local` 而不是原生/本地双双消失。
    #[test]
    fn r01_non_anthropic_slot_with_web_cap_keeps_configured_local_search() {
        let def = openai_def(vec![ModelEntry {
            id: "anthropic/claude-sonnet-4".into(),
            caps: vec!["tools".into(), "web".into()],
            ..Default::default()
        }]);
        let native_status = evaluate_native_support(&def, def.models.first(), false, false);
        assert_eq!(native_status, NativeSearchStatus::ProtocolUnsupported);

        let route = evaluate_route(
            sample_target("default", ProviderKind::OpenAi, "anthropic/claude-sonnet-4"),
            native_status,
            ready_local("brave"),
        );
        assert!(matches!(route, SearchRoute::Local(ref b) if b.backend == "brave"));
        assert!(route.exposes_local_tool());
        assert!(route.allows_local_exec());
        assert!(!route.injects_native_tool());
    }

    #[test]
    fn r01_s1_matrix_covers_explicit_false_unknown_legacy_custom_creds_and_default_fallback() {
        // 1. Official Anthropic + explicit supported: true -> Native (hides local even when ready).
        let official_req = "https://api.anthropic.com/v1/messages";
        let supported_entry = ModelEntry {
            id: "claude-sonnet-4".into(),
            caps: vec!["tools".into(), "web".into()],
            native_web_search: Some(NativeWebSearchMeta {
                support: NativeWebSearchSupport::Supported,
                protocol: ProviderKind::Anthropic,
                endpoint: official_req.into(),
                fetched_at_ms: 1_700_000_000_000,
                tool_version: None,
            }),
            ..Default::default()
        };
        let def = official_anthropic_def(vec![supported_entry.clone()]);
        assert_eq!(
            evaluate_native_support(&def, Some(&supported_entry), false, false),
            NativeSearchStatus::Supported
        );
        let native_route = evaluate_route(
            sample_target("default", ProviderKind::Anthropic, "claude-sonnet-4"),
            NativeSearchStatus::Supported,
            ready_local("brave"),
        );
        assert!(native_route.injects_native_tool());
        assert!(!native_route.exposes_local_tool());
        assert!(!native_route.allows_local_exec());

        // 2. Explicit supported: false overrides claude name guess -> Local if ready, else Unavailable.
        let denied_entry = ModelEntry {
            id: "claude-sonnet-4".into(),
            caps: vec!["tools".into(), "web".into()],
            native_web_search: Some(NativeWebSearchMeta {
                support: NativeWebSearchSupport::Unsupported,
                protocol: ProviderKind::Anthropic,
                endpoint: official_req.into(),
                fetched_at_ms: 1_700_000_000_000,
                tool_version: None,
            }),
            ..Default::default()
        };
        let def_denied = official_anthropic_def(vec![denied_entry.clone()]);
        assert_eq!(
            evaluate_native_support(&def_denied, Some(&denied_entry), false, false),
            NativeSearchStatus::ExplicitlyUnsupported
        );
        let unavail = evaluate_route(
            sample_target("default", ProviderKind::Anthropic, "claude-sonnet-4"),
            NativeSearchStatus::ExplicitlyUnsupported,
            LocalSearchStatus::Unconfigured,
        );
        assert!(matches!(
            unavail,
            SearchRoute::Unavailable(ref u)
                if u.reason == SearchUnavailableReason::NativeExplicitlyUnsupported
        ));

        // 3. Legacy entry with inferred caps.web and native_web_search: None on official Anthropic
        //    is NEVER upgraded to Supported -> CatalogRefreshRequired.
        let legacy_entry = ModelEntry {
            id: "claude-sonnet-4".into(),
            caps: vec!["tools".into(), "web".into()],
            native_web_search: None,
            ..Default::default()
        };
        let def_legacy = official_anthropic_def(vec![legacy_entry.clone()]);
        assert_eq!(
            evaluate_native_support(&def_legacy, Some(&legacy_entry), false, false),
            NativeSearchStatus::CatalogRefreshRequired
        );
        let unavail_legacy = evaluate_route(
            sample_target("default", ProviderKind::Anthropic, "claude-sonnet-4"),
            NativeSearchStatus::CatalogRefreshRequired,
            LocalSearchStatus::Unconfigured,
        );
        assert!(matches!(
            unavail_legacy,
            SearchRoute::Unavailable(ref u)
                if u.reason == SearchUnavailableReason::CatalogRefreshRequired
        ));

        // 4. Custom Anthropic endpoint: claude name alone or supported:true without tool_version is unproven.
        let custom_unproven_entry = ModelEntry {
            id: "claude-sonnet-4".into(),
            caps: vec!["web".into()],
            native_web_search: Some(NativeWebSearchMeta {
                support: NativeWebSearchSupport::Supported,
                protocol: ProviderKind::Anthropic,
                endpoint: "https://proxy.example.com/v1/messages".into(),
                fetched_at_ms: 1_700_000_000_000,
                tool_version: None,
            }),
            ..Default::default()
        };
        let def_custom = custom_anthropic_def(
            "https://proxy.example.com",
            vec![custom_unproven_entry.clone()],
        );
        assert_eq!(
            evaluate_native_support(&def_custom, Some(&custom_unproven_entry), false, false),
            NativeSearchStatus::CustomEndpointUnproven
        );
        // With adapter-recognized tool contract version -> Supported.
        let mut custom_proven_entry = custom_unproven_entry;
        custom_proven_entry
            .native_web_search
            .as_mut()
            .unwrap()
            .tool_version = Some(ANTHROPIC_WEB_SEARCH_TOOL_VERSION.into());
        assert_eq!(
            evaluate_native_support(&def_custom, Some(&custom_proven_entry), false, false),
            NativeSearchStatus::Supported
        );

        // 5. Missing credential, missing custom endpoint, unknown backend -> explainable Unavailable.
        let store = Arc::new(MemoryStore::default());
        let access = crate::websearch::SearchAccess::new(store.clone());
        let (st, backend) = access.probe_local(Some(&SearchCfg {
            backend: "brave".into(),
            endpoint: None,
        }));
        assert!(matches!(st, LocalSearchStatus::MissingCredential { .. }));
        assert!(backend.is_none());

        let (st_ep, backend_ep) = access.probe_local(Some(&SearchCfg {
            backend: "custom".into(),
            endpoint: Some("   ".into()),
        }));
        assert!(matches!(st_ep, LocalSearchStatus::MissingEndpoint { .. }));
        assert!(backend_ep.is_none());

        let (st_unk, backend_unk) = access.probe_local(Some(&SearchCfg {
            backend: "mystery".into(),
            endpoint: None,
        }));
        assert!(matches!(st_unk, LocalSearchStatus::UnknownBackend { .. }));
        assert!(backend_unk.is_none());

        // 6. Default slot fallback is recorded and explainable.
        store.set("search/brave", "brave-key").unwrap();
        let mut doc = ProviderDoc::default();
        doc.providers.push(openai_def(vec![]));
        doc.slots.insert(
            "default".into(),
            SlotBinding {
                provider_id: "openrouter".into(),
                model: "anthropic/claude-sonnet-4".into(),
            },
        );
        let (target, status) = resolve_target_and_native(&doc, None, "chat", false, false);
        assert!(target.fell_back_to_default);
        assert_eq!(target.resolved_slot.as_deref(), Some("default"));
        assert_eq!(status, NativeSearchStatus::ProtocolUnsupported);
    }

    #[test]
    fn r01_provider_admin_masks_and_restores_native_web_search_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let _path = crate::provider_config::fixture_path(dir.path().join("providers.json"));
        let store = MemoryStore::default();
        let secret_base = "https://proxy.example.com/secret-token-path";
        let secret_req = crate::provider_url::request_url(&ProviderKind::Anthropic, secret_base);
        let def = ProviderDef {
            id: "proxy".into(),
            name: "Proxy".into(),
            kind: ProviderKind::Anthropic,
            base_url: secret_base.into(),
            models: vec![ModelEntry {
                id: "claude-sonnet-4".into(),
                native_web_search: Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Supported,
                    protocol: ProviderKind::Anthropic,
                    endpoint: secret_req.clone(),
                    fetched_at_ms: 1234,
                    tool_version: Some(ANTHROPIC_WEB_SEARCH_TOOL_VERSION.into()),
                }),
                ..Default::default()
            }],
            enabled: true,
        };
        crate::provider_config::save_provider(&def).unwrap();

        let listed = crate::provider_admin::list(&store).unwrap();
        let view_meta = listed.providers[0].def.models[0]
            .native_web_search
            .as_ref()
            .unwrap();
        assert!(
            !view_meta.endpoint.contains("secret-token-path"),
            "masked endpoint must never leak path secrets: {}",
            view_meta.endpoint
        );
        assert!(crate::data_boundary::is_hidden(&view_meta.endpoint));

        // Saving the listed ProviderDef back restores the real stored endpoint without leaking it.
        crate::provider_admin::save(listed.providers[0].def.clone(), None, &store).unwrap();
        let reloaded = crate::provider_config::load().unwrap();
        let stored_meta = reloaded.providers[0].models[0]
            .native_web_search
            .as_ref()
            .unwrap();
        assert_eq!(stored_meta.endpoint, secret_req);

        // Stale/unrecognized hidden token fails closed to None (Unknown).
        let mut stale = listed.providers[0].def.clone();
        stale.models[0].native_web_search.as_mut().unwrap().endpoint =
            "https://proxy.example.com [stored:deadbeef]".into();
        crate::provider_admin::save(stale, None, &store).unwrap();
        let reloaded2 = crate::provider_config::load().unwrap();
        assert!(reloaded2.providers[0].models[0].native_web_search.is_none());
    }

    proptest! {
        /// R01 proptest 1: 一次请求至多一条搜索执行路径，展示/注入/执行严格一致，
        /// 非 Anthropic、子代理、项目拒绝规则及未证明的自定义端点绝不进入 Native。
        #[test]
        fn at_most_one_route_and_display_matches_execution(
            kind_idx in 0u8..3,
            official in any::<bool>(),
            enabled in any::<bool>(),
            has_claude_name in any::<bool>(),
            legacy_web_cap in any::<bool>(),
            meta_mode in 0u8..5,
            has_contract_ver in any::<bool>(),
            endpoint_matches in any::<bool>(),
            is_subagent in any::<bool>(),
            native_denied in any::<bool>(),
            local_mode in 0u8..5,
        ) {
            let protocol = match kind_idx {
                0 => ProviderKind::Anthropic,
                1 => ProviderKind::OpenAi,
                _ => ProviderKind::Jev,
            };
            let base_url = if official {
                "https://api.anthropic.com"
            } else {
                "https://custom.gateway.example"
            };
            let model_id = if has_claude_name {
                "claude-sonnet-4"
            } else {
                "generic-chat"
            };
            let req_url = crate::provider_url::request_url(&protocol, base_url);
            let meta_endpoint = if endpoint_matches {
                req_url.clone()
            } else {
                "https://other.gateway.example/v1/messages".into()
            };
            let native_web_search = match meta_mode {
                0 => None,
                1 => Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Supported,
                    protocol: protocol.clone(),
                    endpoint: meta_endpoint,
                    fetched_at_ms: 1,
                    tool_version: has_contract_ver.then(|| ANTHROPIC_WEB_SEARCH_TOOL_VERSION.into()),
                }),
                2 => Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Unsupported,
                    protocol: protocol.clone(),
                    endpoint: meta_endpoint,
                    fetched_at_ms: 1,
                    tool_version: has_contract_ver.then(|| ANTHROPIC_WEB_SEARCH_TOOL_VERSION.into()),
                }),
                3 => Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Unknown,
                    protocol: protocol.clone(),
                    endpoint: meta_endpoint,
                    fetched_at_ms: 1,
                    tool_version: None,
                }),
                _ => Some(NativeWebSearchMeta {
                    support: NativeWebSearchSupport::Supported,
                    protocol: ProviderKind::OpenAi, // protocol mismatch
                    endpoint: meta_endpoint,
                    fetched_at_ms: 1,
                    tool_version: Some(ANTHROPIC_WEB_SEARCH_TOOL_VERSION.into()),
                }),
            };
            let entry = ModelEntry {
                id: model_id.into(),
                caps: if legacy_web_cap { vec!["web".into()] } else { vec![] },
                native_web_search,
                ..Default::default()
            };
            let def = ProviderDef {
                id: "p".into(),
                name: "P".into(),
                kind: protocol.clone(),
                base_url: base_url.into(),
                models: vec![entry.clone()],
                enabled,
            };
            let native_status = evaluate_native_support(&def, Some(&entry), is_subagent, native_denied);
            let local_status = match local_mode {
                0 => ready_local("brave"),
                1 => LocalSearchStatus::Unconfigured,
                2 => LocalSearchStatus::MissingCredential { backend: "brave".into() },
                3 => LocalSearchStatus::MissingEndpoint { backend: "custom".into() },
                _ => LocalSearchStatus::UnknownBackend { backend: "other".into() },
            };
            let route = evaluate_route(
                sample_target("default", protocol.clone(), model_id),
                native_status,
                local_status,
            );

            // At most one execution path.
            prop_assert!(!(route.exposes_local_tool() && route.injects_native_tool()));
            // Display and execution always agree.
            prop_assert_eq!(route.exposes_local_tool(), route.allows_local_exec());
            // Native invariants.
            if protocol != ProviderKind::Anthropic || !enabled || is_subagent || native_denied {
                prop_assert!(!route.injects_native_tool());
            }
            if !official && !has_contract_ver {
                prop_assert!(!route.injects_native_tool());
            }
            if meta_mode == 0 || meta_mode == 2 || meta_mode == 3 || !endpoint_matches {
                prop_assert!(!route.injects_native_tool());
            }
        }

        /// R01 proptest 2: 目录明确标 `capabilities.server_tools.web_search.supported: false`
        /// 永远覆盖 `claude-*` 模型名称推断，绝不产出 Native 路由。
        #[test]
        fn explicit_unsupported_always_beats_claude_name_inference(suffix in "[a-z0-9-]{1,24}") {
            let model_id = format!("claude-{suffix}");
            let ctx = CatalogFetchContext {
                protocol: ProviderKind::Anthropic,
                endpoint: "https://api.anthropic.com/v1/messages".into(),
                fetched_at_ms: 42,
            };
            let entry = provider_config::catalog_model_with_context(
                &json!({
                    "id": model_id,
                    "capabilities": {
                        "server_tools": {
                            "web_search": {
                                "supported": false,
                                "type": ANTHROPIC_WEB_SEARCH_TOOL_VERSION
                            }
                        }
                    }
                }),
                Some(&ctx),
            )
            .unwrap();
            prop_assert!(!entry.caps.iter().any(|c| c == "web"));
            prop_assert_eq!(
                entry.native_web_search.as_ref().map(|m| m.support),
                Some(NativeWebSearchSupport::Unsupported)
            );
            let def = official_anthropic_def(vec![entry.clone()]);
            let status = evaluate_native_support(&def, Some(&entry), false, false);
            prop_assert_eq!(status, NativeSearchStatus::ExplicitlyUnsupported);
            let route = evaluate_route(
                sample_target("default", ProviderKind::Anthropic, &entry.id),
                status,
                LocalSearchStatus::Unconfigured,
            );
            prop_assert!(!route.injects_native_tool());
            prop_assert!(!route.exposes_local_tool());
        }

        /// R01 proptest 3: provider/model/protocol/endpoint/search backend 任一变化即判 stale。
        #[test]
        fn any_config_drift_marks_frozen_route_stale(mutation in 0u8..5) {
            let base_target = sample_target("default", ProviderKind::OpenAi, "gpt-4o");
            let frozen = evaluate_route(
                base_target.clone(),
                NativeSearchStatus::ProtocolUnsupported,
                ready_local("brave"),
            );
            let mut next_target = base_target;
            let mut next_local = ready_local("brave");
            match mutation {
                0 => next_target.provider_id = Some("p2".into()),
                1 => next_target.model = Some("gpt-5".into()),
                2 => next_target.protocol = Some(ProviderKind::Anthropic),
                3 => next_target.endpoint_digest = Some(endpoint_digest(&ProviderKind::OpenAi, "https://other.test")),
                _ => next_local = ready_local("custom"),
            }
            let current = evaluate_route(
                next_target,
                NativeSearchStatus::ProtocolUnsupported,
                next_local,
            );
            prop_assert!(!frozen.matches_current(&current));
        }
    }
}
