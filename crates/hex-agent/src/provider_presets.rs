//! Display templates only. Selecting one grants no route or capability.
use crate::{
    AgentError::InvalidFrame,
    Api::{self, *},
    Result,
    provider_catalog::registry,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetOrigin {
    Manual,
    Catalog,
}

pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    /// Default first. Empty for the dedicated Jev template.
    pub protocols: &'static [Api],
    pub base_url: String,
    pub default_model: String,
    pub brand_key: String,
    pub icon_key: String,
    pub website: String,
    pub docs: String,
    pub sample_models: Vec<String>,
    pub origin: PresetOrigin,
}

/// Neither a display name nor a URL can confer a brand on a custom gateway.
pub fn brand(preset: Option<&ProviderPreset>) -> (&str, &str) {
    preset.map_or(("neutral", "neutral"), |p| (&p.brand_key, &p.icon_key))
}

pub fn presets() -> Result<Vec<ProviderPreset>> {
    let (entries, mut extras) = registry()?;
    let mut result = manual();
    for entry in entries {
        let id = match entry.id.as_str() {
            "silicon" => "siliconflow",
            "grok" => "xai",
            "lmstudio" => "lm-studio",
            other => other,
        };
        let row = if let Some(row) = result.iter_mut().find(|p| p.id == id) {
            row
        } else if let Some((api, base)) = entry.route()? {
            let mut row = preset(id, &entry.name, Some(api), &base, "");
            row.origin = PresetOrigin::Catalog;
            result.push(row);
            result.last_mut().ok_or(InvalidFrame)?
        } else {
            continue;
        };
        let extra = extras.remove(&entry.id).ok_or(InvalidFrame)?;
        row.brand_key = extra.icon_key.clone();
        row.icon_key = extra.icon_key;
        row.sample_models = extra.sample_models;
        if let Some(meta) = entry.metadata {
            let site = &meta["website"];
            row.website = site["official"].as_str().unwrap_or_default().into();
            row.docs = site["docs"].as_str().unwrap_or_default().into();
        }
    }
    Ok(result)
}

fn preset(id: &str, name: &str, api: Option<Api>, base_url: &str, model: &str) -> ProviderPreset {
    ProviderPreset {
        id: id.into(),
        name: name.into(),
        base_url: base_url.into(),
        default_model: model.into(),
        protocols: match api {
            Some(OpenAiChat) if id == "openai" => &[OpenAiChat, OpenAiResponses],
            Some(OpenAiChat) => &[OpenAiChat],
            Some(AnthropicMessages) => &[AnthropicMessages],
            Some(OpenAiResponses) => &[OpenAiResponses],
            None => &[],
        },
        brand_key: id.into(),
        icon_key: "neutral".into(),
        website: String::new(),
        docs: String::new(),
        sample_models: vec![],
        origin: PresetOrigin::Manual,
    }
}
fn manual() -> Vec<ProviderPreset> {
    vec![
        preset(
            "anthropic",
            "Anthropic",
            Some(AnthropicMessages),
            "https://api.anthropic.com",
            "claude-opus-5-5",
        ),
        preset(
            "openai",
            "OpenAI",
            Some(OpenAiChat),
            "https://api.openai.com/v1",
            "",
        ),
        preset(
            "deepseek",
            "DeepSeek",
            Some(OpenAiChat),
            "https://api.deepseek.com",
            "",
        ),
        preset(
            "moonshot",
            "Moonshot",
            Some(OpenAiChat),
            "https://api.moonshot.cn/v1",
            "",
        ),
        preset(
            "openrouter",
            "OpenRouter",
            Some(OpenAiChat),
            "https://openrouter.ai/api/v1",
            "",
        ),
        preset(
            "gemini",
            "Gemini",
            Some(OpenAiChat),
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "",
        ),
        preset("xai", "xAI", Some(OpenAiChat), "https://api.x.ai/v1", ""),
        preset(
            "groq",
            "Groq",
            Some(OpenAiChat),
            "https://api.groq.com/openai/v1",
            "",
        ),
        preset(
            "mistral",
            "Mistral",
            Some(OpenAiChat),
            "https://api.mistral.ai/v1",
            "",
        ),
        preset(
            "siliconflow",
            "SiliconFlow",
            Some(OpenAiChat),
            "https://api.siliconflow.cn/v1",
            "",
        ),
        preset(
            "zhipu",
            "Zhipu",
            Some(OpenAiChat),
            "https://open.bigmodel.cn/api/paas/v4",
            "",
        ),
        preset(
            "ollama",
            "Ollama",
            Some(OpenAiChat),
            "http://localhost:11434/v1",
            "",
        ),
        preset(
            "lm-studio",
            "LM Studio",
            Some(OpenAiChat),
            "http://localhost:1234/v1",
            "",
        ),
        preset(
            "typesafe",
            "TypeSafe",
            None,
            "https://api.typesafe.ai",
            "jev-latest",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_priority_aliases_and_branding() -> Result<()> {
        let rows = presets()?;
        assert_eq!(rows.len(), 59);
        let map = rows
            .iter()
            .map(|p| (p.id.as_str(), p))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(map.len(), 59);
        assert_eq!(
            rows.iter()
                .filter(|p| p.origin == PresetOrigin::Manual)
                .count(),
            14
        );
        assert_eq!(
            rows.iter()
                .filter(|p| p.protocols.first() == Some(&OpenAiChat))
                .count(),
            57
        );
        assert_eq!(map["openai"].protocols, [OpenAiChat, OpenAiResponses]);
        assert_eq!(map["ollama"].protocols, [OpenAiChat]);
        assert!(map["typesafe"].protocols.is_empty());
        assert!(map["gpustack"].base_url.is_empty());
        assert!(map["deepseek"].website.starts_with("https://"));
        assert!(!map["deepseek"].sample_models.is_empty());
        for (id, icon) in [
            ("siliconflow", "silicon"),
            ("xai", "grok"),
            ("lm-studio", "lmstudio"),
            ("gemini", "google"),
            ("doubao", "volcengine"),
            ("dashscope", "bailian"),
        ] {
            assert_eq!(brand(Some(map[id])), (icon, icon));
        }
        assert_eq!(brand(None), ("neutral", "neutral"));
        assert!(
            rows.iter()
                .all(|p| !p.icon_key.is_empty() && !p.brand_key.is_empty())
        );
        Ok(())
    }
}
