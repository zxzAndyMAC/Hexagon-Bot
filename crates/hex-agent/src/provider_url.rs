//! Form preview. Only the host may turn an approved pair into a transport binding.
use crate::{AgentError::Denied, Api, Result, provider_loopback::parse};

pub struct ProviderUrls {
    pub base_url: String,
    pub inference: String,
    pub models: String,
}

pub(crate) const GOOGLE_CHAT: &str =
    "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";

pub(crate) fn tail(api: Api) -> &'static str {
    match api {
        Api::OpenAiChat => "/chat/completions",
        Api::OpenAiResponses => "/responses",
        Api::AnthropicMessages => "/messages",
    }
}

pub fn preview(api: Api, input: &str) -> Result<ProviderUrls> {
    let base = input.trim().trim_end_matches('/');
    let (url, _) = parse(base)?;
    let path = url.path();
    let suffix = tail(api);
    let full = path.ends_with(suffix);
    let root = base.strip_suffix(suffix).unwrap_or(base);
    if ["/chat/completions", "/messages", "/responses", "/models"]
        .iter()
        .any(|s| root.ends_with(s))
    {
        return Err(Denied);
    }
    let versioned = path.split('/').any(|part| {
        part.strip_prefix(['v', 'V']).is_some_and(|v| {
            v.starts_with(|c: char| c.is_ascii_digit())
                && v.bytes().all(|b| b.is_ascii_alphanumeric())
        })
    });
    let root = if versioned || full {
        root.to_owned()
    } else {
        format!("{root}/v1")
    };
    let inference = format!("{root}{suffix}");
    let models = if inference == GOOGLE_CHAT {
        "https://generativelanguage.googleapis.com/v1beta/models".into()
    } else {
        format!("{root}/models")
    };
    let base_url = if full || api == Api::AnthropicMessages {
        base.into()
    } else {
        root
    };
    Ok(ProviderUrls {
        base_url,
        inference,
        models,
    })
}

/// Shortest stable form value which still produces this exact endpoint.
pub fn fit_base(api: Api, target: &str) -> Result<String> {
    if target.is_empty() {
        return Ok(String::new());
    }
    let root = target.strip_suffix(tail(api)).ok_or(Denied)?;
    for candidate in [root.strip_suffix("/v1").unwrap_or(root), root, target] {
        let urls = preview(api, candidate)?;
        if urls.base_url == candidate && urls.inference == target {
            return Ok(candidate.into());
        }
    }
    Err(Denied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Api::*;
    #[test]
    fn preview_is_stable_and_preserves_complete_endpoints() -> Result<()> {
        for (api, input, root) in [
            (
                OpenAiChat,
                "https://api.deepseek.com/",
                "https://api.deepseek.com/v1",
            ),
            (
                OpenAiChat,
                "https://api.perplexity.ai/chat/completions",
                "https://api.perplexity.ai",
            ),
            (
                OpenAiChat,
                "https://api.deepseek.com/chat/completions",
                "https://api.deepseek.com",
            ),
            (
                OpenAiResponses,
                "https://example.org/v2beta/openai",
                "https://example.org/v2beta/openai",
            ),
            (
                AnthropicMessages,
                "https://example.org/anthropic",
                "https://example.org/anthropic/v1",
            ),
            (
                AnthropicMessages,
                "https://example.org/messages",
                "https://example.org",
            ),
            (
                AnthropicMessages,
                "https://example.org/v1/messages",
                "https://example.org/v1",
            ),
        ] {
            let urls = preview(api, input)?;
            assert_eq!(urls.models, format!("{root}/models"));
            assert_eq!(urls.inference, format!("{root}{}", tail(api)));
            assert_eq!(preview(api, &urls.inference)?.inference, urls.inference);
            assert_eq!(
                preview(api, &fit_base(api, &urls.inference)?)?.inference,
                urls.inference
            );
        }
        Ok(())
    }
    #[test]
    fn rejects_ambiguous_or_untrusted_input() {
        for input in [
            "",
            "http://example.org",
            "https://a@b",
            "https://@b",
            "https://b/?x",
            "https://b/#",
            "https://b/%2e",
            "https://b/a/../v1",
            "https://b/v1/messages",
            "https://b/v1/models",
            "https://b/responses",
            "https://b/chat/completions/chat/completions",
        ] {
            assert!(preview(OpenAiChat, input).is_err());
        }
    }
}
