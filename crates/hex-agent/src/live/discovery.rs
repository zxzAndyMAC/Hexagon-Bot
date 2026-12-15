//! One host-approved, read-only catalog operation. Never upgrades into inference.
use super::{HttpBinding, TurnCancel, authenticate, http_client};
use crate::{Api, provider_url};
use hex_core::SecretRedactor;
use reqwest::Url;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use zeroize::Zeroizing;

const TIMEOUT: Duration = Duration::from_secs(15);
const PAGES: usize = 16;
const BYTES: usize = 2 * 1024 * 1024;
const MODELS: usize = 4096;
const CURSOR: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryError {
    Denied,
    Cancelled,
    Timeout,
    Transport,
    Unauthorized,
    Forbidden,
    NotFound,
    ListingUnavailable,
    Http(u16),
    Malformed,
    InvalidCursor,
    Limit,
    UnsafeMetadata,
}
use DiscoveryError::*;
type Result<T> = std::result::Result<T, DiscoveryError>;

/// Only catalog hints. Neither a successful list nor a parameter confirms an effort level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogSource {
    OpenAi,
    Anthropic,
    Google,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogModel {
    pub id: String,
    pub prior: crate::ModelPrior,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    pub supported_parameters: Option<Vec<String>>,
    pub source: CatalogSource,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ServiceTest {
    pub model_count: usize,
    pub model_listed: Option<bool>,
}

/// Issued only by the host after authorizing both routes for this credential.
/// No URL, header, or credential override at execution time.
/// ```compile_fail,E0277
/// fn log<T: std::fmt::Debug>() {}
/// log::<hex_agent::live::CatalogBinding>();
/// ```
/// ```compile_fail,E0277
/// fn print<T: std::fmt::Display>() {}
/// print::<hex_agent::live::CatalogBinding>();
/// ```
/// ```compile_fail,E0277
/// fn save<T: serde::Serialize>() {}
/// save::<hex_agent::live::CatalogBinding>();
/// ```
pub struct CatalogBinding {
    url: Url,
    inference: String,
    api: Api,
    key: Option<Zeroizing<String>>,
    source: CatalogSource,
}

impl CatalogBinding {
    pub fn https(
        api: Api,
        approved_endpoint: &str,
        approved_models: &str,
        credential: String,
    ) -> Result<Self> {
        let binding = HttpBinding::https(api, approved_endpoint, credential).map_err(|_| Denied)?;
        Self::pair(api, approved_endpoint, approved_models, Some(binding.key))
    }

    /// Keyless, exact local pair. Pin localhost to a numeric address before any I/O.
    pub fn loopback(api: Api, approved_endpoint: &str, approved_models: &str) -> Result<Self> {
        if !crate::provider_loopback::is_loopback(approved_endpoint) {
            return Err(Denied);
        }
        Self::pair(api, approved_endpoint, approved_models, None)
    }

    fn pair(
        api: Api,
        approved_endpoint: &str,
        approved_models: &str,
        key: Option<Zeroizing<String>>,
    ) -> Result<Self> {
        let urls = provider_url::preview(api, approved_endpoint).map_err(|_| Denied)?;
        if urls.inference != approved_endpoint || urls.models != approved_models {
            return Err(Denied);
        }
        let mut url = Url::parse(&urls.models).map_err(|_| Denied)?;
        if url.host_str() == Some("localhost") {
            url.set_ip_host(std::net::Ipv4Addr::LOCALHOST.into())
                .map_err(|_| Denied)?;
        }
        let source = if approved_endpoint == provider_url::GOOGLE_CHAT {
            CatalogSource::Google
        } else if api == Api::AnthropicMessages {
            CatalogSource::Anthropic
        } else {
            CatalogSource::OpenAi
        };
        Ok(Self {
            url,
            inference: urls.inference,
            api,
            key,
            source,
        })
    }

    /// Run [Self::test_service] on a dedicated synchronous worker. Nested Tokio
    /// use returns Denied before submission. Runtime setup failure returns Transport.
    pub fn test_service_blocking(
        self,
        model: Option<&str>,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<ServiceTest> {
        super::on_worker(self.test_service(model, cancel, guard), Denied, Transport)
    }

    /// Synchronous [Self::fetch_models] with the same worker rules as [Self::test_service_blocking].
    pub fn fetch_models_blocking(
        self,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<Vec<CatalogModel>> {
        super::on_worker(self.fetch_models(cancel, guard), Denied, Transport)
    }

    /// TestService reports catalog access only, without guessing authentication state.
    pub async fn test_service(
        self,
        model: Option<&str>,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<ServiceTest> {
        let rows = self.fetch_models(cancel, guard).await?;
        Ok(ServiceTest {
            model_count: rows.len(),
            model_listed: model.map(|id| rows.iter().any(|m| m.id == id)),
        })
    }

    /// FetchModels never returns partial results after an error.
    pub async fn fetch_models(
        self,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<Vec<CatalogModel>> {
        self.bounded(cancel, guard, TIMEOUT).await
    }

    async fn bounded(
        self,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
        timeout: Duration,
    ) -> Result<Vec<CatalogModel>> {
        if !cancel.claim() {
            return Err(Denied);
        }
        tokio::select! {
            biased;
            ()=cancel.cancelled()=>Err(Cancelled),
            ()=tokio::time::sleep(timeout)=>Err(Timeout),
            result=self.pages(cancel,guard)=>result,
        }
    }

    fn request(
        &self,
        client: &reqwest::Client,
        cursor: Option<&str>,
    ) -> Result<reqwest::RequestBuilder> {
        let mut url = self.url.clone();
        if let Some(value) = cursor {
            let name = if self.source == CatalogSource::Google {
                "pageToken"
            } else {
                "after_id"
            };
            url.query_pairs_mut().append_pair(name, value);
        }
        if self.url.as_str() == "https://openrouter.ai/api/v1/models" {
            url.query_pairs_mut()
                .append_pair("output_modalities", "all");
        }
        let mut request = client.get(url);
        if self.api == Api::AnthropicMessages {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(key) = &self.key {
            request = authenticate(request, self.api, key, self.source == CatalogSource::Google)
                .map_err(|_| Denied)?;
        }
        Ok(request)
    }

    async fn pages(
        &self,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<Vec<CatalogModel>> {
        let client = http_client(&self.url).await.map_err(|_| Transport)?;
        let mut rows = BTreeMap::new();
        let mut seen = HashSet::new();
        let mut cursor = None;
        let mut remaining = BYTES;
        let mut count = 0;
        for _ in 0..PAGES {
            if cancel.is_cancelled() {
                return Err(Cancelled);
            }
            let mut response = self
                .request(&client, cursor.as_deref())?
                .send()
                .await
                .map_err(|_| Transport)?;
            match response.status().as_u16() {
                200 => {}
                401 => return Err(Unauthorized),
                403 => return Err(Forbidden),
                404 => return Err(NotFound),
                405 | 501 => return Err(ListingUnavailable),
                408 | 504 => return Err(Timeout),
                status => return Err(Http(status)),
            }
            if response
                .content_length()
                .is_some_and(|n| n > remaining as u64)
            {
                return Err(Limit);
            }
            let mut bytes = Zeroizing::new(Vec::new());
            while let Some(chunk) = response.chunk().await.map_err(|_| Transport)? {
                remaining = remaining.checked_sub(chunk.len()).ok_or(Limit)?;
                bytes.extend_from_slice(&chunk);
                tokio::task::yield_now().await;
            }
            let page: Value = serde_json::from_slice(&bytes).map_err(|_| Malformed)?;
            if page.get("error").is_some() {
                return Err(match page["error"]["code"].as_str() {
                    Some(
                        "permission_denied" | "insufficient_permissions" | "list_models_disabled",
                    ) => ListingUnavailable,
                    _ => Malformed,
                });
            }
            let field = if self.source == CatalogSource::Google {
                "models"
            } else {
                "data"
            };
            let items = page[field].as_array().ok_or(Malformed)?;
            count += items.len();
            if count > MODELS {
                return Err(Limit);
            }
            for (index, item) in items.iter().enumerate() {
                if index % 64 == 0 {
                    tokio::task::yield_now().await;
                }
                let row = self.model(item, guard)?;
                rows.entry(row.id.clone()).or_insert(row);
            }
            tokio::task::yield_now().await;
            let Some(next) = self.next(&page, guard)? else {
                // Anthropic last_id is a model id. Google page tokens are opaque.
                if self.source == CatalogSource::Google && rows.keys().any(|id| seen.contains(id)) {
                    return Err(UnsafeMetadata);
                }
                return Ok(rows.into_values().collect());
            };
            if !seen.insert(next.to_owned()) {
                return Err(InvalidCursor);
            }
            cursor = Some(next.to_owned());
        }
        Err(Limit)
    }

    fn next<'a>(&self, page: &'a Value, guard: &SecretRedactor) -> Result<Option<&'a str>> {
        let raw = match self.source {
            CatalogSource::OpenAi => return Ok(None),
            CatalogSource::Anthropic => match page.get("has_more") {
                None | Some(Value::Bool(false)) => return Ok(None),
                Some(Value::Bool(true)) => &page["last_id"],
                _ => return Err(InvalidCursor),
            },
            CatalogSource::Google => match page.get("nextPageToken") {
                Some(value) => value,
                None => return Ok(None),
            },
        };
        let next = raw.as_str().ok_or(InvalidCursor)?;
        if next.is_empty()
            || next.len() > CURSOR
            || !next.bytes().all(|b| b.is_ascii_graphic())
            || self.echo(next)
            || guard.inspect(next).is_err()
        {
            return Err(InvalidCursor);
        }
        Ok(Some(next))
    }

    fn echo(&self, text: &str) -> bool {
        self.key.as_ref().is_some_and(|k| text.contains(k.as_str()))
    }

    fn model(&self, item: &Value, guard: &SecretRedactor) -> Result<CatalogModel> {
        let id = if self.source == CatalogSource::Google {
            item["name"]
                .as_str()
                .and_then(|s| s.strip_prefix("models/"))
        } else {
            item["id"].as_str()
        }
        .ok_or(Malformed)?;
        if !valid_id(id) || self.echo(id) || guard.inspect(id).is_err() {
            return Err(UnsafeMetadata);
        }
        let limit = |names: &[&str]| {
            names.iter().find_map(|name| {
                item.pointer(name)?
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|v| *v > 0)
            })
        };
        let supported_parameters = if let Some(params) = item.get("supported_parameters") {
            let list = params.as_array().ok_or(Malformed)?;
            if list.len() > 128 {
                return Err(Limit);
            }
            let mut names = Vec::new();
            for param in list {
                let name = param.as_str().ok_or(Malformed)?;
                if self.echo(name) || guard.inspect(name).is_err() {
                    return Err(UnsafeMetadata);
                }
                if matches!(
                    name,
                    "reasoning"
                        | "reasoning_effort"
                        | "thinking"
                        | "tools"
                        | "tool_choice"
                        | "max_tokens"
                        | "temperature"
                        | "response_format"
                        | "top_p"
                        | "stop"
                        | "seed"
                ) {
                    names.push(name.to_owned());
                }
            }
            Some(names)
        } else {
            None
        };
        Ok(CatalogModel {
            id: id.into(),
            prior: crate::model_prior(self.api, &self.inference, id),
            source: self.source,
            supported_parameters,
            context_window: limit(&[
                "/inputTokenLimit",
                "/context_window",
                "/max_context_length",
                "/max_input_tokens",
                "/context_length",
            ]),
            max_output: limit(&[
                "/outputTokenLimit",
                "/max_completion_tokens",
                "/max_output_tokens",
                "/max_tokens",
                "/top_provider/max_completion_tokens",
            ]),
        })
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/:@".contains(&b))
        && !id.contains("..")
        && !id.contains("//")
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DiscoveryError {}

#[cfg(test)]
mod tests;
