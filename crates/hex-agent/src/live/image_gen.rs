//! One separately authorized images/generations route. No turn, tool or fallback chain.
use super::*;
use AgentError::{InvalidFrame, TooLarge};
use reqwest::Url;
use serde::Deserialize;

const RAW: usize = 5 * 1024 * 1024;
const JSON: usize = 8 * 1024 * 1024;

/// Opaque, single-use binding. The host owns route/model/prompt authorization.
/// ```compile_fail,E0277
/// fn check<T:std::fmt::Debug>(){}
/// check::<hex_agent::live::ImageGenBinding>();
/// ```
/// ```compile_fail,E0277
/// fn check<T:std::fmt::Display>(){}
/// check::<hex_agent::live::ImageGenBinding>();
/// ```
/// ```compile_fail,E0277
/// fn check<T:serde::Serialize>(){}
/// check::<hex_agent::live::ImageGenBinding>();
/// ```
pub struct ImageGenBinding {
    url: Url,
    key: Zeroizing<String>,
}

impl ImageGenBinding {
    pub fn https(approved_endpoint: &str, credential: String) -> Result<Self> {
        let key = Zeroizing::new(credential);
        let (url, local) = endpoint(approved_endpoint)?;
        if local
            || key.is_empty()
            || key.len() > 4096
            || !key.bytes().all(|b| b.is_ascii_graphic())
            || approved_endpoint.contains(key.as_str())
        {
            return Err(Denied);
        }
        Ok(Self { url, key })
    }

    pub fn local_no_key(approved_endpoint: &str) -> Result<Self> {
        let (url, local) = endpoint(approved_endpoint)?;
        if !local {
            return Err(Denied);
        }
        Ok(Self {
            url,
            key: Zeroizing::default(),
        })
    }

    /// Returned bytes still require the asset layer's decode and normalization.
    pub fn generate_blocking(
        self,
        model: &str,
        prompt: &str,
        cancel: &TurnCancel,
        guard: &SecretRedactor,
    ) -> Result<Vec<u8>> {
        cancel.run_once(
            Duration::from_secs(179),
            self.generate(model, prompt, guard, cancel),
        )
    }

    async fn generate(
        &self,
        model: &str,
        prompt: &str,
        guard: &SecretRedactor,
        cancel: &TurnCancel,
    ) -> Result<Vec<u8>> {
        if !valid_id(model)
            || prompt.len() > 4096
            || prompt.trim().is_empty()
            || prompt.chars().any(char::is_control)
            || [model, prompt].iter().any(|s| {
                guard.inspect(s).is_err() || (!self.key.is_empty() && s.contains(self.key.as_str()))
            })
        {
            return Err(Denied);
        }
        let body = serde_json::json!({"model":model,"prompt":prompt,"n":1});
        let mut request = http_client(&self.url)
            .await?
            .post(self.url.clone())
            .header("content-type", "application/json")
            .body(body.to_string());
        if !self.key.is_empty() {
            request = authenticate(request, Api::OpenAiChat, &self.key, false)?
        }
        let bytes = Zeroizing::new(read(request, JSON, cancel).await?);
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| InvalidFrame)?;
        if envelope.error.is_some() {
            return Err(InvalidFrame);
        }
        let [item] = envelope.data;
        let raw = if let Some(data) = item.b64_json {
            decode(&data, cancel)?
        } else {
            let source = item.url.ok_or(InvalidFrame)?;
            if self.key.is_empty() || source.contains(self.key.as_str()) {
                return Err(Denied);
            }
            let url = download_url(&self.url, &source)?;
            let client = network::download_client(&url).await?;
            read(download(&client, url), RAW, cancel).await?
        };
        if raw.is_empty() || raw.len() > RAW {
            return Err(TooLarge);
        }
        if !self.key.is_empty()
            && raw
                .windows(self.key.len())
                .any(|w| w == self.key.as_bytes())
        {
            return Err(Denied);
        }
        if !raw.starts_with(b"\x89PNG\r\n\x1a\n")
            && !raw.starts_with(&[255, 216, 255])
            && !raw.starts_with(b"GIF87a")
            && !raw.starts_with(b"GIF89a")
            && !(raw.starts_with(b"RIFF") && raw.get(8..12) == Some(b"WEBP"))
        {
            return Err(InvalidFrame);
        }
        Ok(raw)
    }
}

#[derive(Deserialize)]
struct Envelope {
    data: [Entry; 1],
    error: Option<serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
struct Entry {
    b64_json: Option<String>,
    url: Option<String>,
}

fn endpoint(input: &str) -> Result<(Url, bool)> {
    let (url, local) = provider_loopback::parse(input)?;
    let prefix = url
        .path()
        .strip_suffix("/images/generations")
        .ok_or(Denied)?;
    if input != url.as_str()
        || [
            "/chat/completions",
            "/responses",
            "/messages",
            "/models",
            "/images/generations",
        ]
        .iter()
        .any(|s| prefix.ends_with(s))
    {
        return Err(Denied);
    }
    Ok((url, local))
}

// Only the already trusted HTTPS origin on 443. Never derive trust from a returned CDN name.
fn download_url(origin: &Url, source: &str) -> Result<Url> {
    if source.len() > 8192
        || !source.bytes().all(|b| b.is_ascii_graphic())
        || source.contains(['\\', '#'])
    {
        return Err(Denied);
    }
    let url = Url::parse(source).map_err(|_| Denied)?;
    if url.as_str() != source
        || url.scheme() != "https"
        || url.origin() != origin.origin()
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url
            .domain()
            .is_none_or(|d| !d.contains('.') || d.ends_with(".local") || d.ends_with(".internal"))
    {
        return Err(Denied);
    }
    Ok(url)
}
fn download(client: &reqwest::Client, url: Url) -> reqwest::RequestBuilder {
    client.get(url)
}

async fn read(
    request: reqwest::RequestBuilder,
    limit: usize,
    cancel: &TurnCancel,
) -> Result<Vec<u8>> {
    if cancel.is_cancelled() {
        return Err(Stale);
    }
    let mut response = request.send().await.map_err(|_| Unavailable)?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(Denied),
        _ => return Err(Unavailable),
    }
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(TooLarge);
    }
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
        if bytes.len() + chunk.len() > limit {
            return Err(TooLarge);
        }
        bytes.extend_from_slice(&chunk);
        tokio::task::yield_now().await;
    }
    Ok(bytes)
}

fn decode(s: &str, cancel: &TurnCancel) -> Result<Vec<u8>> {
    if s.is_empty() || !s.len().is_multiple_of(4) {
        return Err(InvalidFrame);
    }
    let padding = if s.ends_with("==") {
        2
    } else {
        usize::from(s.ends_with('='))
    };
    let len = s.len() / 4 * 3 - padding;
    if len > RAW {
        return Err(TooLarge);
    }
    let mut bytes = Vec::with_capacity(len);
    let mut bits = 0u32;
    let mut count = 0;
    for (i, b) in s.bytes().take(s.len() - padding).enumerate() {
        if i % 32768 == 0 && cancel.is_cancelled() {
            return Err(Stale);
        }
        let n = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(InvalidFrame),
        };
        bits = (bits << 6) | u32::from(n);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    if bits & ((1 << count) - 1) != 0 || bytes.len() != len {
        return Err(InvalidFrame);
    }
    Ok(bytes)
}

#[cfg(all(unix, test))]
mod tests;
