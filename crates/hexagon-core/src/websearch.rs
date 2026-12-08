//! web 搜索摘要槽（code-search-and-subagent 票 03）：可选的搜索供应商槽。
//!
//! 边界：
//! - 只回 {title, url, snippet} 三件套——页面正文仍走既有 `web_fetch`
//!   工具（它带逐跳 Egress 判定），搜索槽不变成「绕过权限的取页面通道」。
//! - 凭据走 `CredentialStore`（keychain/文件回退），key 名 `search/<backend>`；
//!   明文只进 set()，不进项目文件/事件/结果。
//! - 供应商原生搜索在场时本地槽不上工具清单（`Registry::defs_for` 按
//!   `caps` 含 `web` 判定）——同名 `web_search` 会与 Anthropic 服务端
//!   工具撞名，且「二选一」本就是规格。
//! - 自建元搜索（searxng 等）：`backend="custom"` + `endpoint` 预留，
//!   实现按 Brave 同款 JSON 契约解析；本票不验收它。

use crate::tools::ToolError;
use serde_json::Value;
use std::sync::Arc;

/// 单次搜索返回条数上限：摘要是给模型挑「开哪个页面」的，不是数据源。
pub const RESULT_CAP: usize = 10;
/// 查询词长度上限：搜索词来自任务意图，不是把文件正文塞进外发请求
/// （票 04 对子代理的同一约束提前落在工具层——谁调都过不了这条）。
pub const QUERY_CAP: usize = 300;
/// Brave 官方搜索端点（固定不可覆盖）。
pub const BRAVE_ENDPOINT: &str = "https://api.search.brave.com/res/v1/web/search";
/// DeepSeek Search API endpoint (R02 / ADR 0095). It is deliberately not a
/// configurable URL: allowing an arbitrary endpoint would turn a credentialed
/// search slot into an SSRF and key exfiltration primitive.
pub const DEEPSEEK_ENDPOINT: &str = "https://api.deepseek.com/v1/tools/search";
const DEEPSEEK_QUERY_CAP: usize = 128;
const RESPONSE_CAP: u64 = 1024 * 1024;
const SEARCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// 一条搜索摘要（刻意窄——没有正文、没有评分细节）。
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../../ui/src/gen/")]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// 搜索后端接缝（spec：「供应商抽象，测试用替身」）。
pub trait SearchBackend: Send + Sync {
    /// 后端名：进结果元信息与凭据名 `search/<name>`。
    fn name(&self) -> &str;
    fn search(&self, query: &str, count: usize) -> Result<Vec<SearchHit>, ToolError>;

    /// Host cancellation gate immediately before the concrete request is sent.
    /// Adapters that fetch credentials lazily override this so a blocked read
    /// cannot be misclassified as an already-dispatched request.
    fn search_with_dispatch_gate(
        &self,
        query: &str,
        count: usize,
        before_dispatch: &dyn Fn() -> Result<(), ToolError>,
    ) -> Result<Vec<SearchHit>, ToolError> {
        before_dispatch()?;
        self.search(query, count)
    }
}

/// 当前配置的搜索后端；未配置或未知后端 → None（工具回报「槽未配置」而非隐式回落 Brave）。
/// store 走 Arc——后端实例生命周期不绑调用栈（ctx 持有它跨回合）。
pub fn configured(
    creds: Arc<dyn crate::credentials::CredentialStore>,
) -> Option<Arc<dyn SearchBackend>> {
    let cfg = crate::provider_config::load().ok()?.search?;
    backend_for(&cfg, creds)
}

fn backend_for(
    cfg: &crate::provider_config::SearchCfg,
    creds: Arc<dyn crate::credentials::CredentialStore>,
) -> Option<Arc<dyn SearchBackend>> {
    match cfg.backend.as_str() {
        "brave" => Some(Arc::new(Brave { creds })),
        "custom" => Some(Arc::new(GenericJson {
            endpoint: cfg.endpoint.clone().unwrap_or_default(),
            creds,
        })),
        "deepseek" => Some(Arc::new(DeepSeek {
            endpoint: DEEPSEEK_ENDPOINT.into(),
            creds,
        })),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn deepseek_with_endpoint_for_test(
    endpoint: String,
    creds: Arc<dyn crate::credentials::CredentialStore>,
) -> Arc<dyn SearchBackend> {
    Arc::new(DeepSeek { endpoint, creds })
}

/// R01 / ADR 0095：窄能力句柄——仅访问 `search/<backend>` 凭据以判定本地搜索槽
/// 是否就绪并按冻结配置构造后端，绝不向工具/回合暴露供应商或任意密钥。
#[derive(Clone)]
pub(crate) struct SearchAccess {
    creds: Arc<dyn crate::credentials::CredentialStore>,
}

impl SearchAccess {
    pub(crate) fn new(creds: Arc<dyn crate::credentials::CredentialStore>) -> Self {
        Self { creds }
    }

    pub(crate) fn probe_local(
        &self,
        cfg: Option<&crate::provider_config::SearchCfg>,
    ) -> (
        crate::search_route::LocalSearchStatus,
        Option<Arc<dyn SearchBackend>>,
    ) {
        use crate::credentials::CredError;
        use crate::search_route::{search_endpoint_digest, LocalSearchStatus};

        let Some(cfg) = cfg else {
            return (LocalSearchStatus::Unconfigured, None);
        };
        match cfg.backend.as_str() {
            "brave" => match self.creds.get(&key_name("brave")) {
                Ok(Some(k)) if !k.trim().is_empty() => (
                    LocalSearchStatus::Ready {
                        backend: "brave".into(),
                        endpoint_origin: crate::data_boundary::endpoint(BRAVE_ENDPOINT),
                        endpoint_digest: search_endpoint_digest("brave", BRAVE_ENDPOINT),
                    },
                    Some(Arc::new(Brave {
                        creds: self.creds.clone(),
                    })),
                ),
                Ok(_) | Err(CredError::Missing(_)) => (
                    LocalSearchStatus::MissingCredential {
                        backend: "brave".into(),
                    },
                    None,
                ),
                Err(_) => (
                    LocalSearchStatus::CredentialStoreError {
                        backend: "brave".into(),
                    },
                    None,
                ),
            },
            "custom" => {
                let Some(endpoint) = cfg
                    .endpoint
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .filter(|s| {
                        url::Url::parse(s)
                            .ok()
                            .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
                    })
                else {
                    return (
                        LocalSearchStatus::MissingEndpoint {
                            backend: "custom".into(),
                        },
                        None,
                    );
                };
                match self.creds.get(&key_name("custom")) {
                    Ok(_) | Err(CredError::Missing(_)) => (
                        LocalSearchStatus::Ready {
                            backend: "custom".into(),
                            endpoint_origin: crate::data_boundary::endpoint(endpoint),
                            endpoint_digest: search_endpoint_digest("custom", endpoint),
                        },
                        Some(Arc::new(GenericJson {
                            endpoint: endpoint.to_string(),
                            creds: self.creds.clone(),
                        })),
                    ),
                    Err(_) => (
                        LocalSearchStatus::CredentialStoreError {
                            backend: "custom".into(),
                        },
                        None,
                    ),
                }
            }
            "deepseek" => match self.creds.get(&key_name("deepseek")) {
                Ok(Some(k)) if !k.trim().is_empty() => (
                    LocalSearchStatus::Ready {
                        backend: "deepseek".into(),
                        endpoint_origin: crate::data_boundary::endpoint(DEEPSEEK_ENDPOINT),
                        endpoint_digest: search_endpoint_digest("deepseek", DEEPSEEK_ENDPOINT),
                    },
                    Some(Arc::new(DeepSeek {
                        endpoint: DEEPSEEK_ENDPOINT.into(),
                        creds: self.creds.clone(),
                    })),
                ),
                Ok(_) | Err(CredError::Missing(_)) => (
                    LocalSearchStatus::MissingCredential {
                        backend: "deepseek".into(),
                    },
                    None,
                ),
                Err(_) => (
                    LocalSearchStatus::CredentialStoreError {
                        backend: "deepseek".into(),
                    },
                    None,
                ),
            },
            other => (
                LocalSearchStatus::UnknownBackend {
                    backend: other.to_string(),
                },
                None,
            ),
        }
    }
}

/// DeepSeek's standalone Search API. Only the stable three-field summary is
/// exposed; summary/content/ranking metadata are intentionally discarded.
struct DeepSeek {
    endpoint: String,
    creds: Arc<dyn crate::credentials::CredentialStore>,
}

impl SearchBackend for DeepSeek {
    fn name(&self) -> &str {
        "deepseek"
    }

    fn search(&self, query: &str, count: usize) -> Result<Vec<SearchHit>, ToolError> {
        let query = Self::validate_query(query)?;
        let key = self.deepseek_key()?;
        self.search_with_key(query, count, &key)
    }

    fn search_with_dispatch_gate(
        &self,
        query: &str,
        count: usize,
        before_dispatch: &dyn Fn() -> Result<(), ToolError>,
    ) -> Result<Vec<SearchHit>, ToolError> {
        let query = Self::validate_query(query)?;
        let key = self.deepseek_key()?;
        before_dispatch()?;
        self.search_with_key(query, count, &key)
    }
}

impl DeepSeek {
    fn validate_query(query: &str) -> Result<&str, ToolError> {
        let query = query.trim();
        let len = query.chars().count();
        if len == 0 || len > DEEPSEEK_QUERY_CAP {
            return Err(ToolError::BadInput(
                "DeepSeek search query must contain 1–128 Unicode characters".into(),
            ));
        }
        Ok(query)
    }

    fn deepseek_key(&self) -> Result<String, ToolError> {
        self.creds
            .get(&key_name("deepseek"))
            // Credential lookup precedes dispatch; a store failure is therefore
            // known-not-sent rather than an outcome-uncertain network failure.
            .map_err(|e| ToolError::NotExecuted(format!("credential store: {e}")))?
            .ok_or_else(|| {
                ToolError::BadInput("search slot configured (deepseek) but key missing".into())
            })
    }

    fn search_with_key(
        &self,
        query: &str,
        count: usize,
        key: &str,
    ) -> Result<Vec<SearchHit>, ToolError> {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(SEARCH_TIMEOUT))
            .build()
            .new_agent();
        let mut resp = agent.post(&self.endpoint)
            .header("Authorization", &format!("Bearer {key}"))
            .header("Content-Type", "application/json")
            .send_json(serde_json::json!({"query": query, "count": count.clamp(1, RESULT_CAP), "need_content": false}))
            .map_err(|e| match e {
                // The request body has been handed to ureq at this point.  A socket
                // close/protocol failure therefore cannot prove whether the supplier
                // processed it; preserve the outcome as unknown for usage accounting.
                // ConnectionFailed/HostNotFound remain known zero-send failures.
                ureq::Error::Io(_) | ureq::Error::Protocol(_) | ureq::Error::Timeout(_) => {
                    ToolError::OutcomeUnknown(
                        "DeepSeek search request was sent but its response was unavailable"
                            .into(),
                    )
                }
                other => ToolError::Exec(format!("DeepSeek search request: {other}")),
            })?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(ToolError::SupplierRejected {
                status,
                message: "DeepSeek search request was refused".into(),
            });
        }
        // A length-delimited malformed document is a known protocol failure;
        // only a close-delimited body whose EOF truncates JSON leaves the
        // supplier result uncertain (R02 review). Preserve this distinction.
        let response_has_content_length = resp.headers().contains_key("content-length");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(resp.body_mut().as_reader(), RESPONSE_CAP + 1),
            &mut bytes,
        )
        .map_err(|e| {
            // Headers prove dispatch, but a truncated body cannot prove the
            // supplier's result; retain unknown billing/action semantics.
            ToolError::OutcomeUnknown(format!("DeepSeek search response was interrupted: {e}"))
        })?;
        if bytes.len() as u64 > RESPONSE_CAP {
            return Err(ToolError::Exec(
                "DeepSeek search response exceeds 1 MiB".into(),
            ));
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|e| {
            // A close-delimited response can end cleanly at the transport
            // layer while still being an incomplete JSON document. Headers
            // prove dispatch, but EOF cannot prove the supplier's result;
            // preserve OutcomeUnknown (R02 security review) instead of
            // misclassifying it as a known business/protocol rejection.
            if e.is_eof() && !response_has_content_length {
                ToolError::OutcomeUnknown(
                    "DeepSeek search response ended before JSON completed".into(),
                )
            } else {
                ToolError::Exec(format!("DeepSeek search response: {e}"))
            }
        })?;
        let Some(results) = body.get("results").and_then(Value::as_array) else {
            return Err(ToolError::Exec(
                "DeepSeek search response has invalid results".into(),
            ));
        };
        results
            .iter()
            .take(count.min(RESULT_CAP))
            .map(|r| {
                let title = r.get("title").and_then(Value::as_str).ok_or_else(|| {
                    ToolError::Exec("DeepSeek search result missing title".into())
                })?;
                let url = r
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ToolError::Exec("DeepSeek search result missing url".into()))?;
                let parsed = url::Url::parse(url).map_err(|_| {
                    ToolError::Exec("DeepSeek search result has invalid URL".into())
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
                    return Err(ToolError::Exec(
                        "DeepSeek search result has invalid URL".into(),
                    ));
                }
                let snippet = r.get("snippet").and_then(Value::as_str).ok_or_else(|| {
                    ToolError::Exec("DeepSeek search result missing snippet".into())
                })?;
                Ok(SearchHit {
                    title: title.into(),
                    url: url.into(),
                    snippet: snippet.into(),
                })
            })
            .collect()
    }
}

/// Brave Web Search API。响应只取 web.results 的 title/url/description——
/// 其余字段（含可能回传的富摘要）一律丢弃，「三件套」是硬输出契约。
struct Brave {
    creds: Arc<dyn crate::credentials::CredentialStore>,
}

impl SearchBackend for Brave {
    fn name(&self) -> &str {
        "brave"
    }
    fn search(&self, query: &str, count: usize) -> Result<Vec<SearchHit>, ToolError> {
        let key = self
            .creds
            .get(&key_name("brave"))
            .map_err(|e| ToolError::Exec(format!("credential store: {e}")))?
            .ok_or_else(|| {
                ToolError::BadInput("search slot configured (brave) but key missing".into())
            })?;
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(SEARCH_TIMEOUT))
            .build()
            .new_agent();
        let resp = agent
            .get(BRAVE_ENDPOINT)
            .header("X-Subscription-Token", &key)
            .query("q", query)
            .query("count", count.to_string())
            .call()
            .map_err(|e| ToolError::Exec(format!("search request: {e}")))?;
        let body: Value = resp
            .into_body()
            .read_json()
            .map_err(|e| ToolError::Exec(format!("search response: {e}")))?;
        Ok(parse_brave(&body))
    }
}

fn parse_brave(body: &Value) -> Vec<SearchHit> {
    body["web"]["results"]
        .as_array()
        .map(|rs| {
            rs.iter()
                .filter_map(|r| {
                    let url = r["url"].as_str()?;
                    Some(SearchHit {
                        title: r["title"].as_str().unwrap_or("").to_string(),
                        url: url.to_string(),
                        snippet: r["description"].as_str().unwrap_or("").to_string(),
                    })
                })
                .take(RESULT_CAP)
                .collect()
        })
        .unwrap_or_default()
}

/// 自建元搜索预留（searxng JSON 契约同款字段）。endpoint 为空即未配置。
struct GenericJson {
    endpoint: String,
    creds: Arc<dyn crate::credentials::CredentialStore>,
}

impl SearchBackend for GenericJson {
    fn name(&self) -> &str {
        "custom"
    }
    fn search(&self, query: &str, count: usize) -> Result<Vec<SearchHit>, ToolError> {
        if self.endpoint.is_empty() {
            return Err(ToolError::BadInput(
                "search backend 'custom' needs an endpoint".into(),
            ));
        }
        let mut req = ureq::Agent::config_builder()
            .timeout_global(Some(SEARCH_TIMEOUT))
            .build()
            .new_agent()
            .get(&self.endpoint)
            .query("q", query)
            .query("format", "json");
        if let Some(key) = self
            .creds
            .get(&key_name("custom"))
            .map_err(|e| ToolError::Exec(format!("credential store: {e}")))?
        {
            req = req.header("Authorization", &format!("Bearer {key}"));
        }
        let body: Value = req
            .call()
            .map_err(|e| ToolError::Exec(format!("search request: {e}")))?
            .into_body()
            .read_json()
            .map_err(|e| ToolError::Exec(format!("search response: {e}")))?;
        Ok(body["results"]
            .as_array()
            .map(|rs| {
                rs.iter()
                    .filter_map(|r| {
                        Some(SearchHit {
                            title: r["title"].as_str()?.to_string(),
                            url: r["url"].as_str()?.to_string(),
                            snippet: r["content"].as_str().unwrap_or("").to_string(),
                        })
                    })
                    .take(count.min(RESULT_CAP))
                    .collect()
            })
            .unwrap_or_default())
    }
}

/// 凭据名规约：`search/<backend>`（与 `provider/<id>`/`model/<slot>` 同族）。
pub fn key_name(backend: &str) -> String {
    format!("search/{backend}")
}

// ---------- 工具 ----------

/// `web_search` 工具（票 03）：Egress 类（出网即必问轴）；原生搜索在场
/// 时由 defs_for 从清单摘除——槽在场与否看 `ctx.websearch`。
pub struct WebSearch;

impl crate::tools::Tool for WebSearch {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> &str {
        r#"Search the web through the configured search slot. Returns title, URL and snippet only.
- Use when: you need external documentation or references.
- Do not use: to read a page — open a result with web_fetch (a subagent hands the URL back to its parent instead).
- `query` must come from the task itself: never paste repository contents or logs into it.
- Errors: an unconfigured search slot is reported as such; do not retry — say what you needed instead."#
    }
    fn input_schema(&self) -> Value {
        serde_json::json!({"type":"object","properties":{
            "query":{"type":"string","description":format!("search query (≤{QUERY_CAP} chars)")},
            "count":{"type":"integer","description":"max results (default 5, cap 10)"}},
            "required":["query"]})
    }
    fn risk(&self) -> crate::tools::RiskClass {
        crate::tools::RiskClass::Egress
    }
    fn precondition(
        &self,
        input: &Value,
        ctx: &crate::tools::ToolContext,
    ) -> Result<(), ToolError> {
        // Validate the frozen backend's query contract before permission evaluation:
        // false negatives cost a repair turn, while a false positive could spend an
        // owner approval and dispatch a request the model can trivially fix.
        let query = input["query"].as_str().unwrap_or_default().trim();
        let cap = if ctx
            .websearch
            .as_ref()
            .is_some_and(|backend| backend.name() == "deepseek")
        {
            DEEPSEEK_QUERY_CAP
        } else {
            QUERY_CAP
        };
        if query.is_empty() {
            return Err(ToolError::RepairableInput {
                code: "empty_search_query",
                message: "search query is empty; provide a non-blank query and retry".into(),
            });
        }
        let is_deepseek = ctx
            .websearch
            .as_ref()
            .is_some_and(|backend| backend.name() == "deepseek");
        if is_deepseek && query.chars().count() > cap {
            return Err(ToolError::RepairableInput {
                code: "search_query_too_long",
                message: format!(
                    "search query exceeds {cap} Unicode characters; shorten it and retry"
                ),
            });
        }
        Ok(())
    }
    fn exec(
        &self,
        _db: &crate::db::Db,
        input: &Value,
        ctx: &crate::tools::ToolContext,
    ) -> Result<Value, ToolError> {
        // R01 / ADR 0095：展示、注入与执行共用冻结的 `ctx.search_route`，
        // 不再从 `ctx.caps.contains("web")` 猜测（此前非 Anthropic 槽标 web
        // 时原生与本地双双不可用）。
        match &ctx.search_route {
            Some(crate::search_route::SearchRoute::Native(_)) => {
                return Err(ToolError::BadInput(
                    "active search route is native web search — local web_search must not be used"
                        .into(),
                ));
            }
            Some(crate::search_route::SearchRoute::Unavailable(u)) => {
                return Err(ToolError::BadInput(format!(
                    "web search unavailable ({}): {}",
                    u.reason.as_str(),
                    u.explanation()
                )));
            }
            Some(crate::search_route::SearchRoute::Local(binding)) => {
                let Some(backend) = &ctx.websearch else {
                    return Err(ToolError::BadInput(
                        "web search slot not configured (set providers.json `search`)".into(),
                    ));
                };
                if backend.name() != binding.backend {
                    return Err(ToolError::NotExecuted(
                        "stale search route binding: local search backend changed; prepare a fresh request"
                            .into(),
                    ));
                }
            }
            None => {}
        }
        let query = crate::tools::str_arg(input, "query")?.trim();
        if query.is_empty() {
            return Err(ToolError::BadInput("empty query".into()));
        }
        let cap = if ctx
            .websearch
            .as_ref()
            .is_some_and(|b| b.name() == "deepseek")
        {
            DEEPSEEK_QUERY_CAP
        } else {
            QUERY_CAP
        };
        let is_deepseek = ctx
            .websearch
            .as_ref()
            .is_some_and(|b| b.name() == "deepseek");
        if is_deepseek && query.chars().count() > cap {
            return Err(ToolError::BadInput(format!(
                "search query exceeds {cap} Unicode characters"
            )));
        }
        // Do not truncate DeepSeek: its 128-Unicode contract must reject an
        // overlong query rather than silently changing what is billed. Legacy
        // Brave/custom retain the accepted 300-character truncation contract.
        let legacy_query =
            (!is_deepseek).then(|| query.chars().take(QUERY_CAP).collect::<String>());
        let dispatched_query = legacy_query.as_deref().unwrap_or(query);
        let count = input["count"]
            .as_u64()
            .unwrap_or(5)
            .clamp(1, RESULT_CAP as u64) as usize;
        let Some(backend) = &ctx.websearch else {
            return Err(ToolError::BadInput(
                "web search slot not configured (set providers.json `search`)".into(),
            ));
        };
        // The adapter API is intentionally synchronous for Brave/custom compatibility, but
        // the host-owned wait boundary must still be interruptible.  Run exactly one adapter
        // call and observe the parent deadline/halt while waiting; cancellation after dispatch
        // is OutcomeUnknown (the request may have reached the supplier), never an implicit retry.
        let hits = search_with_control(backend.clone(), dispatched_query, count, ctx)?;
        Ok(serde_json::json!({
            "backend": backend.name(),
            "count": hits.len(),
            "results": hits.iter().map(|h| serde_json::json!({
                "title": h.title, "url": h.url, "snippet": h.snippet,
            })).collect::<Vec<_>>(),
        }))
    }
}

fn search_with_control(
    backend: Arc<dyn SearchBackend>,
    query: &str,
    count: usize,
    ctx: &crate::tools::ToolContext,
) -> Result<Vec<SearchHit>, ToolError> {
    let stopped = || {
        ctx.deadline.is_some_and(|d| std::time::Instant::now() >= d)
            || ctx
                .subagent
                .as_ref()
                .is_some_and(|scope| scope.halt.load(std::sync::atomic::Ordering::Relaxed))
    };
    if stopped() {
        return Err(ToolError::NotExecuted(
            "web search cancelled or deadline exceeded before request".into(),
        ));
    }
    if ctx.deadline.is_none() && ctx.subagent.is_none() {
        return backend.search(query, count);
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    // One irreversible claim arbitrates cancellation against the concrete send:
    // cancellation can win while pending, or dispatch can win and become
    // outcome-unknown, but callers must never observe NotExecuted after the
    // worker has claimed the send boundary (R02 security review 3).
    const PENDING: u8 = 0;
    const CLAIMED: u8 = 1;
    const CANCELLED: u8 = 2;
    let dispatch_state = Arc::new(std::sync::atomic::AtomicU8::new(PENDING));
    let dispatch_state_by_worker = dispatch_state.clone();
    let deadline = ctx.deadline;
    let halt = ctx.subagent.as_ref().map(|scope| scope.halt.clone());
    let query = query.to_string();
    std::thread::spawn(move || {
        let before_dispatch = || {
            let stopped = deadline.is_some_and(|d| std::time::Instant::now() >= d)
                || halt
                    .as_ref()
                    .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
            if stopped {
                return Err(ToolError::NotExecuted(
                    "web search cancelled or deadline exceeded before request".into(),
                ));
            }
            dispatch_state_by_worker
                .compare_exchange(
                    PENDING,
                    CLAIMED,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                )
                .map_err(|_| {
                    ToolError::NotExecuted(
                        "web search cancelled or deadline exceeded before request".into(),
                    )
                })?;
            Ok(())
        };
        let _ = tx.send(backend.search_with_dispatch_gate(&query, count, &before_dispatch));
    });
    loop {
        if stopped() {
            if dispatch_state
                .compare_exchange(
                    PENDING,
                    CANCELLED,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                )
                .is_err_and(|state| state == CLAIMED)
            {
                return Err(ToolError::OutcomeUnknown(
                    "web search request was sent; cancellation or deadline interrupted its result"
                        .into(),
                ));
            }
            return Err(ToolError::NotExecuted(
                "web search cancelled or deadline exceeded before request".into(),
            ));
        }
        match rx.recv_timeout(std::time::Duration::from_millis(10)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(ToolError::Exec(
                    "web search worker ended without a result".into(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::CredentialStore;
    use crate::tools::Tool;
    use proptest::prelude::*;
    use proptest::proptest;

    fn consume_fixture_request(stream: &mut std::net::TcpStream) {
        use std::io::Read;
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "fixture peer closed before request headers");
            request.extend_from_slice(&chunk[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while request.len() < header_end + content_length {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0, "fixture peer closed before request body");
            request.extend_from_slice(&chunk[..n]);
        }
    }

    struct BlockingCredentialStore {
        entered: Arc<std::sync::atomic::AtomicBool>,
        release: Arc<std::sync::atomic::AtomicBool>,
        finished: Arc<std::sync::atomic::AtomicBool>,
    }
    impl crate::credentials::CredentialStore for BlockingCredentialStore {
        fn get(&self, _name: &str) -> Result<Option<String>, crate::credentials::CredError> {
            self.entered
                .store(true, std::sync::atomic::Ordering::Release);
            while !self.release.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            self.finished
                .store(true, std::sync::atomic::Ordering::Release);
            Ok(Some("fixture-key".into()))
        }
        fn set(&self, _name: &str, _value: &str) -> Result<(), crate::credentials::CredError> {
            Ok(())
        }
        fn delete(&self, _name: &str) -> Result<(), crate::credentials::CredError> {
            Ok(())
        }
    }

    #[test]
    fn brave_parse_keeps_three_fields() {
        let body = serde_json::json!({
            "web": {"results": [
                {"title": "T", "url": "https://x", "description": "d", "extra": "drop me"},
                {"title": "T2", "url": "https://y"}
            ]}
        });
        let hits = parse_brave(&body);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "T");
        assert_eq!(hits[0].snippet, "d");
        assert_eq!(hits[1].snippet, "");
    }

    struct Stub(Vec<SearchHit>);
    impl SearchBackend for Stub {
        fn name(&self) -> &str {
            "stub"
        }
        fn search(&self, _q: &str, _c: usize) -> Result<Vec<SearchHit>, ToolError> {
            Ok(self.0.clone())
        }
    }

    struct NamedStub(&'static str);
    impl SearchBackend for NamedStub {
        fn name(&self) -> &str {
            self.0
        }
        fn search(&self, _q: &str, _c: usize) -> Result<Vec<SearchHit>, ToolError> {
            Ok(vec![])
        }
    }

    struct CapturingStub {
        name: &'static str,
        query: Arc<std::sync::Mutex<String>>,
    }
    impl SearchBackend for CapturingStub {
        fn name(&self) -> &str {
            self.name
        }
        fn search(&self, query: &str, _count: usize) -> Result<Vec<SearchHit>, ToolError> {
            *self.query.lock().unwrap() = query.to_string();
            Ok(vec![])
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        /// G/R02: the frozen backend's Unicode scalar bound is enforced before
        /// approval; legacy Brave/custom remain at 300 rather than inheriting 128.
        #[test]
        fn search_query_boundary_matches_frozen_backend(
            backend in prop::sample::select(vec!["deepseek", "brave", "custom"]),
            chars in prop::collection::vec(prop::sample::select(vec!['a', '界', 'é', '🙂']), 0..302),
        ) {
            let query: String = chars.iter().collect();
            let accepted = backend != "deepseek" || chars.len() <= DEEPSEEK_QUERY_CAP;
            let ctx = crate::tools::ToolContext {
                websearch: Some(Arc::new(NamedStub(backend))),
                ..Default::default()
            };
            let result = WebSearch.precondition(&serde_json::json!({"query": query}), &ctx);
            prop_assert_eq!(result.is_ok(), !chars.is_empty() && accepted);
        }

        /// G/R02: only the three frozen backend names produce a backend; arbitrary
        /// names fail closed instead of silently falling back to Brave.
        #[test]
        fn search_access_known_and_unknown_backend_selection(
            backend in prop::sample::select(vec!["brave", "custom", "deepseek", "unknown"]),
        ) {
            let store = Arc::new(crate::credentials::MemoryStore::default());
            let cfg = crate::provider_config::SearchCfg {
                backend: backend.into(),
                endpoint: Some("https://search.example.test/api".into()),
            };
            let (status, backend_handle) = SearchAccess::new(store).probe_local(Some(&cfg));
            if backend == "unknown" {
                let is_unknown = matches!(status, crate::search_route::LocalSearchStatus::UnknownBackend { .. });
                prop_assert!(is_unknown);
                prop_assert!(backend_handle.is_none());
            } else if backend == "custom" {
                let is_custom_ready = matches!(status, crate::search_route::LocalSearchStatus::Ready { ref backend, .. } if backend == "custom");
                prop_assert!(is_custom_ready);
                prop_assert!(backend_handle.is_some());
            } else {
                let is_missing = matches!(status, crate::search_route::LocalSearchStatus::MissingCredential { .. });
                prop_assert!(is_missing);
                prop_assert!(backend_handle.is_none());
            }
        }
    }

    #[test]
    fn search_query_boundary_examples_keep_backend_specific_caps() {
        for (backend, accepted, rejected) in [
            (
                "deepseek",
                vec!["界".to_string(), "界".repeat(128)],
                "界".repeat(129),
            ),
            ("brave", vec!["b".repeat(300)], "b".repeat(301)),
            ("custom", vec!["c".repeat(300)], "c".repeat(301)),
        ] {
            let ctx = crate::tools::ToolContext {
                websearch: Some(Arc::new(NamedStub(backend))),
                ..Default::default()
            };
            for query in accepted {
                assert!(WebSearch
                    .precondition(&serde_json::json!({"query": query}), &ctx)
                    .is_ok());
            }
            let result = WebSearch.precondition(&serde_json::json!({"query": rejected}), &ctx);
            if backend == "deepseek" {
                assert!(matches!(
                    result,
                    Err(ToolError::RepairableInput {
                        code: "search_query_too_long",
                        ..
                    })
                ));
            } else {
                assert!(result.is_ok(), "legacy backend preserves truncation");
            }
        }
    }

    #[test]
    fn legacy_search_truncates_overlong_queries_without_inheriting_deepseek_cap() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        for name in ["brave", "custom"] {
            let query = Arc::new(std::sync::Mutex::new(String::new()));
            let ctx = crate::tools::ToolContext {
                websearch: Some(Arc::new(CapturingStub {
                    name,
                    query: query.clone(),
                })),
                ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
            };
            WebSearch
                .exec(&db, &serde_json::json!({"query": "界".repeat(301)}), &ctx)
                .unwrap();
            assert_eq!(query.lock().unwrap().chars().count(), QUERY_CAP, "{name}");
        }
    }

    #[test]
    fn tool_returns_snippets_only() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::ToolContext {
            repo_root: dir.path().to_path_buf(),
            websearch: Some(Arc::new(Stub(vec![SearchHit {
                title: "t".into(),
                url: "https://x".into(),
                snippet: "s".into(),
            }]))),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let v = WebSearch
            .exec(&db, &serde_json::json!({"query": "q"}), &ctx)
            .unwrap();
        assert_eq!(v["count"], 1);
        assert_eq!(v["results"][0]["url"], "https://x");
        assert!(v["results"][0].get("body").is_none());
    }

    #[test]
    fn unconfigured_slot_reports_not_configured() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::ToolContext::for_agent(&db, dir.path(), "a");
        let e = WebSearch
            .exec(&db, &serde_json::json!({"query": "q"}), &ctx)
            .unwrap_err();
        assert!(e.to_string().contains("not configured"));
    }

    #[test]
    fn deepseek_rejects_empty_and_overlong_unicode_before_network_or_key_lookup() {
        let backend = DeepSeek {
            endpoint: DEEPSEEK_ENDPOINT.into(),
            creds: Arc::new(crate::credentials::MemoryStore::default()),
        };
        assert!(backend
            .search("   ", 1)
            .unwrap_err()
            .to_string()
            .contains("1–128"));
        assert!(backend
            .search(&"界".repeat(129), 1)
            .unwrap_err()
            .to_string()
            .contains("1–128"));
        assert!(backend
            .search(&"界".repeat(128), 1)
            .unwrap_err()
            .to_string()
            .contains("key missing"));
    }

    #[test]
    fn deepseek_fixture_asserts_post_bearer_and_contract_fields() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(1)))
                .unwrap();
            let mut request = Vec::new();
            let header_end = loop {
                let mut chunk = [0; 1024];
                let n = stream.read(&mut chunk).expect("fixture request read");
                assert!(n > 0, "fixture peer closed before request headers");
                request.extend_from_slice(&chunk[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
                assert!(
                    request.len() < 16 * 1024,
                    "fixture request headers exceed bound"
                );
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.strip_prefix("Content-Length:")
                        .or_else(|| line.strip_prefix("content-length:"))
                })
                .and_then(|value| value.trim().parse::<usize>().ok())
                .expect("fixture request must include valid Content-Length");
            assert!(
                content_length <= 64 * 1024,
                "fixture request body exceeds bound"
            );
            while request.len() < header_end + content_length {
                let mut chunk = [0; 1024];
                let n = stream.read(&mut chunk).expect("fixture request body read");
                assert!(n > 0, "fixture peer closed before request body");
                request.extend_from_slice(&chunk[..n]);
            }
            let request = String::from_utf8_lossy(&request[..header_end + content_length]);
            assert!(request.starts_with("POST /search HTTP/1.1"));
            assert!(
                request.contains("authorization: Bearer fixture-key")
                    || request.contains("Authorization: Bearer fixture-key")
            );
            assert!(request.contains("\"query\":"));
            assert!(request.contains("\"count\": 1"));
            assert!(request.contains("\"need_content\": false"));
            let body = r#"{"results":[{"title":"Fixture","url":"https://example.com","snippet":"摘要","summary":"drop","content":""}]}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let backend = DeepSeek {
            endpoint: format!("http://{addr}/search"),
            creds: store,
        };
        let hits = backend.search("Unicode 查询", 1).unwrap();
        thread.join().unwrap();
        assert_eq!(hits[0].title, "Fixture");
        assert_eq!(hits[0].snippet, "摘要");
    }

    #[test]
    fn deepseek_http_failure_matrix_uses_production_adapter_and_preserves_empty_results() {
        use std::io::Write;

        fn run_response(status: String, body: Vec<u8>) -> Result<Vec<SearchHit>, ToolError> {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                consume_fixture_request(&mut stream);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            });
            let store = Arc::new(crate::credentials::MemoryStore::default());
            store.set(&key_name("deepseek"), "fixture-key").unwrap();
            let backend = DeepSeek {
                endpoint: format!("http://{addr}/v1/tools/search"),
                creds: store,
            };
            let result = backend.search("q", 2);
            server.join().unwrap();
            result
        }

        enum Expect {
            Empty,
            Error(&'static str),
        }
        let mut exact_cap = br#"{"results":[]}"#.to_vec();
        exact_cap.resize(RESPONSE_CAP as usize, b' ');
        let cases = vec![
            (
                "empty-results",
                200,
                serde_json::to_vec(&serde_json::json!({"results": []})).unwrap(),
                Expect::Empty,
            ),
            ("malformed-json", 200, b"{".to_vec(), Expect::Error("response:")),
            (
                "missing-results",
                200,
                serde_json::to_vec(&serde_json::json!({"items": []})).unwrap(),
                Expect::Error("invalid results"),
            ),
            (
                "missing-required-field",
                200,
                serde_json::to_vec(&serde_json::json!({"results": [{"title": "t", "url": "https://example.test"}]})).unwrap(),
                Expect::Error("missing snippet"),
            ),
            (
                "invalid-result-url",
                200,
                serde_json::to_vec(&serde_json::json!({"results": [{"title": "t", "url": "file:///secret", "snippet": "s"}]})).unwrap(),
                Expect::Error("invalid URL"),
            ),
            ("response-at-cap", 200, exact_cap, Expect::Empty),
            (
                "response-over-cap",
                200,
                vec![b'x'; RESPONSE_CAP as usize + 1],
                Expect::Error("exceeds 1 MiB"),
            ),
        ];
        for (name, status, body, expected) in cases {
            let result = run_response(format!("{status} Fixture"), body);
            match expected {
                Expect::Empty => assert!(result.unwrap().is_empty(), "{name}"),
                Expect::Error(fragment) => {
                    let error = result.unwrap_err();
                    assert!(error.to_string().contains(fragment), "{name}: {error:?}");
                    assert!(!matches!(error, ToolError::OutcomeUnknown(_)), "{name}");
                }
            }
        }
    }

    #[test]
    fn deepseek_http_refusal_status_matrix_is_known_zero_cost() {
        use std::io::Write;
        for status in [401u16, 429, 500, 503] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                consume_fixture_request(&mut stream);
                write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            });
            let store = Arc::new(crate::credentials::MemoryStore::default());
            store.set(&key_name("deepseek"), "fixture-key").unwrap();
            let backend = DeepSeek {
                endpoint: format!("http://{addr}/v1/tools/search"),
                creds: store,
            };
            let error = backend.search("q", 1).unwrap_err();
            server.join().unwrap();
            assert!(
                matches!(error, ToolError::SupplierRejected { status: s, .. } if s == status),
                "status {status}: {error:?}"
            );
            assert!(!super::super::tools::effect_uncertain(
                crate::tools::RiskClass::Egress,
                &error
            ));
        }
    }

    #[test]
    fn deepseek_redirect_rejects_cross_origin_without_second_request_or_auth() {
        use std::io::Write;
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let target_addr = target.local_addr().unwrap();
        let redirect = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect_addr = redirect.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = redirect.accept().unwrap();
            consume_fixture_request(&mut stream);
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/v1/tools/search\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let backend = DeepSeek {
            endpoint: format!("http://{redirect_addr}/v1/tools/search"),
            creds: store,
        };
        let error = backend.search("q", 1).unwrap_err();
        server.join().unwrap();
        assert!(matches!(
            error,
            ToolError::SupplierRejected { status: 302, .. }
        ));
        assert!(matches!(target.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }

    #[test]
    fn deepseek_disconnect_after_request_is_outcome_unknown() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            consume_fixture_request(&mut stream);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let backend = DeepSeek {
            endpoint: format!("http://{addr}/v1/tools/search"),
            creds: store,
        };
        let error = backend.search("q", 1).unwrap_err();
        server.join().unwrap();
        assert!(matches!(error, ToolError::OutcomeUnknown(_)), "{error:?}");
    }

    #[test]
    fn deepseek_half_response_body_is_outcome_unknown_after_one_send() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            consume_fixture_request(&mut stream);
            let partial = br#"{"results":[{"title":"partial"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                partial.len() + 16
            )
            .unwrap();
            stream.write_all(partial).unwrap();
            stream.flush().unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let backend = DeepSeek {
            endpoint: format!("http://{addr}/v1/tools/search"),
            creds: store,
        };
        let error = backend.search("q", 1).unwrap_err();
        server.join().unwrap();
        assert!(matches!(error, ToolError::OutcomeUnknown(_)), "{error:?}");
    }

    #[test]
    fn deepseek_parent_deadline_has_zero_send_and_post_send_unknown_boundaries() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();

        // An already-expired parent is rejected before adapter construction/send.
        let pre_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        pre_listener.set_nonblocking(true).unwrap();
        let pre_endpoint = format!("http://{}/search", pre_listener.local_addr().unwrap());
        let pre_backend: Arc<dyn SearchBackend> = Arc::new(DeepSeek {
            endpoint: pre_endpoint,
            creds: store.clone(),
        });
        let pre_ctx = crate::tools::ToolContext {
            deadline: Some(std::time::Instant::now() - std::time::Duration::from_millis(1)),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let pre = search_with_control(pre_backend, "q", 1, &pre_ctx).unwrap_err();
        assert!(matches!(pre, ToolError::NotExecuted(_)));
        assert!(
            matches!(pre_listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
        );
        let cancel_backend: Arc<dyn SearchBackend> = Arc::new(DeepSeek {
            endpoint: format!("http://{}/search", pre_listener.local_addr().unwrap()),
            creds: store.clone(),
        });
        let cancel_ctx = crate::tools::ToolContext {
            subagent: Some(crate::subagent::Scope {
                approval_mode: Default::default(),
                permission_rules: Default::default(),
                halt: Arc::new(std::sync::atomic::AtomicBool::new(true)),
                answer: Default::default(),
                mcp: Default::default(),
                reads: Default::default(),
            }),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let cancelled = search_with_control(cancel_backend, "q", 1, &cancel_ctx).unwrap_err();
        assert!(matches!(cancelled, ToolError::NotExecuted(_)));
        assert!(
            matches!(pre_listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
        );

        // A slow local fixture proves one request was dispatched, then the parent deadline
        // returns promptly as unknown rather than retrying or claiming a known failure.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = requests.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            seen.fetch_add(1, Ordering::SeqCst);
            stream
                .set_read_timeout(Some(std::time::Duration::from_millis(100)))
                .unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            std::thread::sleep(std::time::Duration::from_millis(180));
            let body = r#"{"results":[]}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        });
        let backend: Arc<dyn SearchBackend> = Arc::new(DeepSeek {
            endpoint: format!("http://{addr}/search"),
            creds: store,
        });
        let ctx = crate::tools::ToolContext {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_millis(35)),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let started = std::time::Instant::now();
        let post = search_with_control(backend, "q", 1, &ctx).unwrap_err();
        let elapsed = started.elapsed();
        assert!(matches!(post, ToolError::OutcomeUnknown(_)));
        assert!(elapsed < std::time::Duration::from_millis(150));
        server.join().unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn deepseek_cancel_while_credential_read_is_blocked_is_not_executed() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let store = Arc::new(BlockingCredentialStore {
            entered: entered.clone(),
            release: release.clone(),
            finished: finished.clone(),
        });
        let backend: Arc<dyn SearchBackend> = Arc::new(DeepSeek {
            endpoint: format!("http://{addr}/v1/tools/search"),
            creds: store,
        });
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let halt = Arc::new(AtomicBool::new(false));
        let scope = crate::subagent::Scope {
            approval_mode: Default::default(),
            permission_rules: Default::default(),
            halt: halt.clone(),
            answer: Default::default(),
            mcp: Default::default(),
            reads: Default::default(),
        };
        let ctx = crate::tools::ToolContext {
            subagent: Some(scope),
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(2)),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let worker_ctx = ctx.clone();
        let worker =
            std::thread::spawn(move || search_with_control(backend, "blocked key", 1, &worker_ctx));
        while !entered.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        halt.store(true, Ordering::Release);
        let result = worker.join().unwrap().unwrap_err();
        assert!(matches!(result, ToolError::NotExecuted(_)), "{result:?}");
        release.store(true, Ordering::Release);
        while !finished.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }

    #[test]
    fn deepseek_post_send_halt_after_complete_fixture_request_is_unknown_once() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let halted = Arc::new(AtomicBool::new(false));
        let seen_requests = requests.clone();
        let halt_after_request = halted.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            consume_fixture_request(&mut stream);
            seen_requests.fetch_add(1, Ordering::SeqCst);
            // The complete request has arrived: cancellation is now genuinely
            // post-dispatch, so the result must remain unknown and un-retried.
            halt_after_request.store(true, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(75));
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let backend: Arc<dyn SearchBackend> = Arc::new(DeepSeek {
            endpoint: format!("http://{addr}/search"),
            creds: store,
        });
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let scope = crate::subagent::Scope {
            approval_mode: Default::default(),
            permission_rules: Default::default(),
            halt: halted,
            answer: Default::default(),
            mcp: Default::default(),
            reads: Default::default(),
        };
        let ctx = crate::tools::ToolContext {
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(2)),
            subagent: Some(scope),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let started = std::time::Instant::now();
        let error = search_with_control(backend, "cancel after send", 1, &ctx).unwrap_err();
        let elapsed = started.elapsed();
        assert!(matches!(error, ToolError::OutcomeUnknown(_)), "{error:?}");
        assert!(elapsed < std::time::Duration::from_millis(500));
        server.join().unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn deepseek_explicit_http_refusal_is_known_and_not_outcome_unknown() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            write!(
                stream,
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let store = Arc::new(crate::credentials::MemoryStore::default());
        store.set(&key_name("deepseek"), "fixture-key").unwrap();
        let backend: Arc<dyn SearchBackend> = Arc::new(DeepSeek {
            endpoint: format!("http://{addr}/search"),
            creds: store,
        });
        let db = crate::db::Db::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::ToolContext {
            websearch: Some(backend),
            ..crate::tools::ToolContext::for_agent(&db, dir.path(), "a")
        };
        let error = WebSearch
            .exec(&db, &serde_json::json!({"query": "q"}), &ctx)
            .unwrap_err();
        assert!(
            matches!(error, ToolError::SupplierRejected { status: 403, .. }),
            "{error:?}"
        );
        assert!(!super::super::tools::effect_uncertain(
            crate::tools::RiskClass::Egress,
            &error
        ));
        server.join().unwrap();
    }
}
